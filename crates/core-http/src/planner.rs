//! Range planner and dynamic splitter (issue #8). Pure logic: no network, no clock, no I/O.
//!
//! The file `[0, size)` is always tiled exactly by ranges. Each range is a state machine:
//! `Pending -> Active -> Done`, or `Active -> Failed(n) -> Active` (retry, keeping its progress).
//! When the pool of pending work is empty and a worker is free, the active range with the
//! most bytes left is split in half, as long as both halves stay at least [`MIN_SPLIT`].

/// Smallest piece produced by a split: 512 KiB.
pub const MIN_SPLIT: u64 = 512 * 1024;

/// Identifies a range for the lifetime of a [`Planner`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RangeId(pub u32);

/// State of one range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangeState {
    /// Not started.
    Pending,
    /// A worker owns it.
    Active,
    /// Fully downloaded.
    Done,
    /// The worker failed `n` times in total; waiting to be retried.
    Failed(u32),
}

/// Snapshot of a range, for persistence and UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RangeInfo {
    /// Identity.
    pub id: RangeId,
    /// First byte of the range.
    pub start: u64,
    /// One past the last byte.
    pub end: u64,
    /// Next byte to download (`start..=end`).
    pub pos: u64,
    /// Current state.
    pub state: RangeState,
}

/// Work handed to a worker: download `start..end` and report progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Work {
    /// The range to report against.
    pub id: RangeId,
    /// Where to start (the saved position when retrying).
    pub start: u64,
    /// One past the last byte. May shrink later; [`Planner::progress`] returns the current end.
    pub end: u64,
}

/// Misuse of the planner API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanError {
    /// No such range.
    UnknownRange,
    /// The range is not `Active`.
    NotActive,
    /// Position beyond the range end.
    PastEnd,
    /// Position behind the saved one.
    Backwards,
    /// `complete` before reaching the end.
    Incomplete,
}

#[derive(Clone, Debug)]
struct Seg {
    info: RangeInfo,
    failures: u32,
    /// Bytes beyond `info.pos` that a worker has buffered or is writing.
    protected_until: u64,
}

/// Splits a file into ranges and hands them to workers.
#[derive(Clone, Debug)]
pub struct Planner {
    size: u64,
    segs: Vec<Seg>,
    next_id: u32,
}

impl Planner {
    /// Plan `size` bytes starting with up to `parts` ranges (at least one, none for an empty file).
    pub fn new(size: u64, parts: usize) -> Self {
        let mut p = Self {
            size,
            segs: Vec::new(),
            next_id: 0,
        };
        if size > 0 {
            let cap = (size / MIN_SPLIT).max(1);
            let parts = (parts as u64).clamp(1, cap);
            let chunk = size / parts;
            for i in 0..parts {
                let start = i * chunk;
                let end = if i + 1 == parts { size } else { start + chunk };
                p.push(start, end, start, RangeState::Pending);
            }
        }
        p
    }

    /// Rebuild a planner from saved `(start, end, pos)` triples. Ranges with `pos == end` are
    /// done; everything else is pending and resumes at `pos`. Returns `None` unless the triples
    /// tile `[0, size)` exactly with `start <= pos <= end`.
    pub fn restore(size: u64, saved: &[(u64, u64, u64)]) -> Option<Self> {
        let mut p = Self {
            size,
            segs: Vec::new(),
            next_id: 0,
        };
        let mut at = 0;
        for &(start, end, pos) in saved {
            if start != at || start >= end || pos < start || pos > end {
                return None;
            }
            let state = if pos == end {
                RangeState::Done
            } else {
                RangeState::Pending
            };
            p.push(start, end, pos, state);
            at = end;
        }
        (at == size).then_some(p)
    }

    fn push(&mut self, start: u64, end: u64, pos: u64, state: RangeState) -> usize {
        let id = RangeId(self.next_id);
        self.next_id += 1;
        self.segs.push(Seg {
            info: RangeInfo {
                id,
                start,
                end,
                pos,
                state,
            },
            failures: 0,
            protected_until: pos,
        });
        self.segs.len() - 1
    }

    fn index(&self, id: RangeId) -> Result<usize, PlanError> {
        self.segs
            .iter()
            .position(|s| s.info.id == id)
            .ok_or(PlanError::UnknownRange)
    }

    fn active_index(&self, id: RangeId) -> Result<usize, PlanError> {
        let i = self.index(id)?;
        if self.segs[i].info.state == RangeState::Active {
            Ok(i)
        } else {
            Err(PlanError::NotActive)
        }
    }

    /// Next piece of work for a free worker, or `None` if nothing can be started or split.
    ///
    /// Order: pending ranges, then failed ranges (fewest failures first), then a split of the
    /// active range with the most bytes left.
    pub fn next_work(&mut self) -> Option<Work> {
        if let Some(i) = self
            .segs
            .iter()
            .position(|s| s.info.state == RangeState::Pending)
        {
            return Some(self.activate(i));
        }
        let failed = self
            .segs
            .iter()
            .enumerate()
            .filter(|(_, s)| matches!(s.info.state, RangeState::Failed(_)))
            .min_by_key(|(_, s)| s.failures)
            .map(|(i, _)| i);
        if let Some(i) = failed {
            return Some(self.activate(i));
        }
        self.split_largest()
    }

    fn activate(&mut self, i: usize) -> Work {
        let info = &mut self.segs[i].info;
        info.state = RangeState::Active;
        Work {
            id: info.id,
            start: info.pos,
            end: info.end,
        }
    }

    fn split_largest(&mut self) -> Option<Work> {
        let (i, remaining) = self
            .segs
            .iter()
            .enumerate()
            .filter(|(_, s)| s.info.state == RangeState::Active)
            .map(|(i, s)| (i, s.info.end - s.protected_until.max(s.info.pos)))
            .max_by_key(|&(_, rem)| rem)?;
        if remaining < 2 * MIN_SPLIT {
            return None;
        }
        let end = self.segs[i].info.end;
        let mid = self.segs[i].protected_until.max(self.segs[i].info.pos) + remaining / 2;
        self.segs[i].info.end = mid;
        let new = self.push(mid, end, mid, RangeState::Active);
        // keep segments ordered by start: move the new one right after the original
        let seg = self.segs.remove(new);
        self.segs.insert(i + 1, seg);
        Some(Work {
            id: self.segs[i + 1].info.id,
            start: mid,
            end,
        })
    }

    /// Record that the worker has downloaded everything before `pos`. Returns the range's
    /// current end, which shrinks if another worker took the tail by splitting.
    pub fn progress(&mut self, id: RangeId, pos: u64) -> Result<u64, PlanError> {
        let i = self.active_index(id)?;
        let seg = &mut self.segs[i];
        let info = &mut seg.info;
        if pos > info.end {
            return Err(PlanError::PastEnd);
        }
        if pos < info.pos {
            return Err(PlanError::Backwards);
        }
        info.pos = pos;
        seg.protected_until = pos;
        Ok(info.end)
    }

    /// Reserve buffered bytes for a flush so a concurrent split stays beyond them.
    pub(crate) fn reserve_flush(
        &mut self,
        id: RangeId,
        pos: u64,
        buffered: usize,
    ) -> Result<(u64, usize), PlanError> {
        let i = self.active_index(id)?;
        let seg = &mut self.segs[i];
        if pos > seg.info.end {
            return Err(PlanError::PastEnd);
        }
        if pos < seg.info.pos {
            return Err(PlanError::Backwards);
        }
        seg.info.pos = pos;
        seg.protected_until = pos;
        let end = seg.info.end;
        let buffered = u64::try_from(buffered).unwrap_or(u64::MAX);
        let take = (end - pos).min(buffered) as usize;
        seg.protected_until = pos + take as u64;
        Ok((end, take))
    }

    /// Mark an active range done. It must have reached its end.
    pub fn complete(&mut self, id: RangeId) -> Result<(), PlanError> {
        let i = self.active_index(id)?;
        let info = &mut self.segs[i].info;
        if info.pos != info.end {
            return Err(PlanError::Incomplete);
        }
        info.state = RangeState::Done;
        Ok(())
    }

    /// Return an active range to the pool, keeping its progress. Returns its failure count.
    pub fn fail(&mut self, id: RangeId) -> Result<u32, PlanError> {
        let i = self.active_index(id)?;
        let seg = &mut self.segs[i];
        seg.failures += 1;
        seg.info.state = RangeState::Failed(seg.failures);
        Ok(seg.failures)
    }

    /// True when every byte has been downloaded.
    pub fn is_complete(&self) -> bool {
        self.segs.iter().all(|s| s.info.state == RangeState::Done)
    }

    /// Bytes not yet downloaded.
    pub fn remaining(&self) -> u64 {
        self.segs.iter().map(|s| s.info.end - s.info.pos).sum()
    }

    /// All ranges ordered by start.
    pub fn ranges(&self) -> Vec<RangeInfo> {
        self.segs.iter().map(|s| s.info).collect()
    }

    /// Panic if an invariant is broken: ranges are ordered, non-empty, contiguous, cover
    /// `[0, size)` exactly, and positions and `Done` states are consistent.
    pub fn check(&self) {
        let mut at = 0;
        for s in &self.segs {
            let r = s.info;
            assert_eq!(r.start, at, "gap or overlap before {r:?}");
            assert!(r.start < r.end, "empty range {r:?}");
            assert!(r.start <= r.pos && r.pos <= r.end, "bad position {r:?}");
            if r.state == RangeState::Done {
                assert_eq!(r.pos, r.end, "done but not finished {r:?}");
            }
            at = r.end;
        }
        assert_eq!(at, self.size, "ranges do not cover the file");
    }
}

#[cfg(test)]
mod tests {
    use super::{MIN_SPLIT, Planner};

    #[test]
    fn split_stays_after_bytes_reserved_for_a_flush() {
        let mut planner = Planner::new(8 * MIN_SPLIT, 1);
        let work = planner.next_work().unwrap();
        let buffered = (2 * MIN_SPLIT) as usize;
        let flush_end = work.start + buffered as u64;

        let (end, take) = planner.reserve_flush(work.id, work.start, buffered).unwrap();
        assert_eq!(end, work.end);
        assert_eq!(take, buffered);

        let split = planner.next_work().unwrap();
        assert!(split.start >= flush_end);
        assert!(planner.progress(work.id, flush_end).is_ok());
    }
}
