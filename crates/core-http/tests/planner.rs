//! Range planner and splitter (issue #8). No network.

use core_http::planner::{PlanError, Planner, RangeState, MIN_SPLIT};
use proptest::prelude::*;

const MIB: u64 = 1024 * 1024;

#[test]
fn zero_size_is_already_complete() {
    let mut p = Planner::new(0, 8);
    assert!(p.is_complete());
    assert!(p.next_work().is_none());
    p.check();
}

#[test]
fn small_file_gets_one_range() {
    let p = Planner::new(MIN_SPLIT, 8);
    assert_eq!(p.ranges().len(), 1);
    p.check();
}

#[test]
fn initial_parts_are_capped_by_min_split() {
    let p = Planner::new(3 * MIN_SPLIT, 8);
    assert_eq!(p.ranges().len(), 3);
    let p = Planner::new(100 * MIB, 8);
    assert_eq!(p.ranges().len(), 8);
    let p = Planner::new(100 * MIB, 0);
    assert_eq!(p.ranges().len(), 1, "zero parts means one");
    p.check();
}

#[test]
fn hands_out_pending_ranges_in_order() {
    let mut p = Planner::new(4 * MIN_SPLIT, 4);
    let a = p.next_work().unwrap();
    let b = p.next_work().unwrap();
    assert_eq!(a.start, 0);
    assert_eq!(b.start, a.end);
    p.check();
}

#[test]
fn splits_largest_active_range_in_half_when_pool_is_empty() {
    let mut p = Planner::new(100 * MIB, 1);
    let first = p.next_work().unwrap();
    assert_eq!((first.start, first.end), (0, 100 * MIB));
    let second = p.next_work().unwrap();
    assert_eq!(second.end, 100 * MIB);
    assert_eq!(second.start, 50 * MIB);
    // the first worker's end has shrunk
    assert_eq!(p.progress(first.id, 10).unwrap(), 50 * MIB);
    p.check();
}

#[test]
fn split_picks_the_range_with_most_remaining() {
    let mut p = Planner::new(200 * MIB, 2);
    let a = p.next_work().unwrap();
    let b = p.next_work().unwrap();
    p.progress(a.id, 90 * MIB).unwrap(); // a has 10 MiB left, b has 100 MiB
    let c = p.next_work().unwrap();
    assert!(
        c.start >= b.start && c.end == b.end,
        "split b, not a: {c:?}"
    );
    p.check();
}

#[test]
fn split_respects_minimum_size() {
    let mut p = Planner::new(2 * MIN_SPLIT - 1, 1);
    p.next_work().unwrap();
    assert!(p.next_work().is_none(), "too small to split");
    let mut p = Planner::new(2 * MIN_SPLIT, 1);
    p.next_work().unwrap();
    let second = p.next_work().unwrap();
    assert_eq!(second.end - second.start, MIN_SPLIT);
    p.check();
}

#[test]
fn split_accounts_for_bytes_already_downloaded() {
    let mut p = Planner::new(10 * MIN_SPLIT, 1);
    let a = p.next_work().unwrap();
    p.progress(a.id, 9 * MIN_SPLIT).unwrap();
    assert!(p.next_work().is_none(), "only MIN_SPLIT left, cannot split");
}

#[test]
fn split_stays_after_bytes_reserved_for_a_flush() {
    let mut planner = Planner::new(8 * MIN_SPLIT, 1);
    let work = planner.next_work().unwrap();
    let buffered = (2 * MIN_SPLIT) as usize;
    let flush_end = work.start + buffered as u64;

    let (end, take) = planner
        .reserve_flush(work.id, work.start, buffered)
        .unwrap();
    assert_eq!(end, work.end);
    assert_eq!(take, buffered);

    let split = planner.next_work().unwrap();
    assert!(split.start >= flush_end);
    assert!(planner.progress(work.id, flush_end).is_ok());
}

#[test]
fn flush_reservation_checks_bounds_and_caps_to_remaining_range() {
    let mut planner = Planner::new(MIN_SPLIT, 1);
    let work = planner.next_work().unwrap();
    assert_eq!(
        planner.reserve_flush(work.id, work.end + 1, 1),
        Err(PlanError::PastEnd)
    );

    let (end, take) = planner.reserve_flush(work.id, work.end - 1, 4).unwrap();
    assert_eq!(end, work.end);
    assert_eq!(take, 1);
    assert_eq!(
        planner.reserve_flush(work.id, work.end - 2, 1),
        Err(PlanError::Backwards)
    );
}

#[test]
fn complete_requires_reaching_the_end() {
    let mut p = Planner::new(MIN_SPLIT, 1);
    let a = p.next_work().unwrap();
    assert_eq!(p.complete(a.id), Err(PlanError::Incomplete));
    p.progress(a.id, a.end).unwrap();
    assert_eq!(p.complete(a.id), Ok(()));
    assert!(p.is_complete());
    assert_eq!(p.remaining(), 0);
    assert_eq!(p.ranges()[0].state, RangeState::Done);
}

#[test]
fn failure_returns_range_to_pool_keeping_progress() {
    let mut p = Planner::new(4 * MIN_SPLIT, 1);
    let a = p.next_work().unwrap();
    p.progress(a.id, MIN_SPLIT).unwrap();
    assert_eq!(p.fail(a.id), Ok(1));
    assert_eq!(p.ranges()[0].state, RangeState::Failed(1));
    let retry = p.next_work().unwrap();
    assert_eq!(retry.id, a.id);
    assert_eq!(retry.start, MIN_SPLIT, "resumes where it stopped");
    assert_eq!(p.fail(retry.id), Ok(2));
    p.check();
}

#[test]
fn pending_is_served_before_failed_and_lowest_failures_first() {
    let mut p = Planner::new(4 * MIN_SPLIT, 2);
    let a = p.next_work().unwrap();
    let b = p.next_work().unwrap();
    p.fail(a.id).unwrap();
    p.fail(b.id).unwrap();
    let again = p.next_work().unwrap();
    p.fail(again.id).unwrap(); // this one now has 2 failures
    let next = p.next_work().unwrap();
    assert_ne!(next.id, again.id, "range with fewer failures first");
}

#[test]
fn invalid_operations_are_errors() {
    let mut p = Planner::new(2 * MIN_SPLIT, 2);
    let a = p.next_work().unwrap();
    let bogus = core_http::planner::RangeId(999);
    assert_eq!(p.progress(bogus, 0), Err(PlanError::UnknownRange));
    assert_eq!(p.complete(bogus), Err(PlanError::UnknownRange));
    assert_eq!(p.fail(bogus), Err(PlanError::UnknownRange));
    assert_eq!(p.progress(a.id, a.end + 1), Err(PlanError::PastEnd));
    p.progress(a.id, a.end).unwrap();
    p.complete(a.id).unwrap();
    assert_eq!(p.progress(a.id, a.end), Err(PlanError::NotActive));
    assert_eq!(p.complete(a.id), Err(PlanError::NotActive));
    assert_eq!(p.fail(a.id), Err(PlanError::NotActive));
}

#[test]
fn progress_cannot_go_backwards() {
    let mut p = Planner::new(2 * MIN_SPLIT, 1);
    let a = p.next_work().unwrap();
    p.progress(a.id, 100).unwrap();
    assert_eq!(p.progress(a.id, 50), Err(PlanError::Backwards));
}

#[derive(Clone, Debug)]
enum Op {
    Next,
    Advance(usize, u64),
    Finish(usize),
    Fail(usize),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        Just(Op::Next),
        (0usize..8, 0u64..(3 * MIB)).prop_map(|(w, n)| Op::Advance(w, n)),
        (0usize..8).prop_map(Op::Finish),
        (0usize..8).prop_map(Op::Fail),
    ]
}

proptest! {
    /// Whatever the workers do, ranges never overlap, never leave gaps, and cover the file.
    #[test]
    fn ranges_always_tile_the_file(
        size in 0u64..(64 * MIB),
        parts in 0usize..12,
        ops in proptest::collection::vec(op(), 0..200),
    ) {
        let mut p = Planner::new(size, parts);
        let mut workers: Vec<Option<(core_http::planner::RangeId, u64)>> = vec![None; 8];
        for o in ops {
            match o {
                Op::Next => {
                    if let Some(slot) = workers.iter().position(Option::is_none) {
                        if let Some(w) = p.next_work() {
                            workers[slot] = Some((w.id, w.start));
                        }
                    }
                }
                Op::Advance(i, n) => {
                    if let Some((id, pos)) = workers[i] {
                        let end = p.progress(id, pos).unwrap();
                        let np = (pos + n).min(end);
                        p.progress(id, np).unwrap();
                        workers[i] = Some((id, np));
                    }
                }
                Op::Finish(i) => {
                    if let Some((id, _)) = workers[i] {
                        let end = p.progress(id, workers[i].unwrap().1).unwrap();
                        p.progress(id, end).unwrap();
                        p.complete(id).unwrap();
                        workers[i] = None;
                    }
                }
                Op::Fail(i) => {
                    if let Some((id, _)) = workers[i] {
                        p.fail(id).unwrap();
                        workers[i] = None;
                    }
                }
            }
            p.check();
        }
        // drive to completion: always terminates and ends fully Done
        for w in workers.iter_mut() {
            if let Some((id, pos)) = w.take() {
                let end = p.progress(id, pos).unwrap();
                p.progress(id, end).unwrap();
                p.complete(id).unwrap();
            }
        }
        let mut guard = 0;
        while let Some(w) = p.next_work() {
            let end = p.progress(w.id, w.start).unwrap();
            p.progress(w.id, end).unwrap();
            p.complete(w.id).unwrap();
            p.check();
            guard += 1;
            prop_assert!(guard < 10_000);
        }
        prop_assert!(p.is_complete());
        prop_assert_eq!(p.remaining(), 0);
        let total: u64 = p.ranges().iter().map(|r| r.end - r.start).sum();
        prop_assert_eq!(total, size);
    }
}

#[test]
fn restore_rebuilds_progress_and_rejects_bad_tilings() {
    let mut p = Planner::restore(100, &[(0, 40, 40), (40, 100, 70)]).expect("valid");
    p.check();
    assert_eq!(p.remaining(), 30);
    let w = p.next_work().expect("the unfinished range resumes");
    assert_eq!((w.start, w.end), (70, 100));

    // gap, overlap, empty range, position outside the range, and short coverage
    assert!(Planner::restore(100, &[(0, 40, 0), (50, 100, 50)]).is_none());
    assert!(Planner::restore(100, &[(0, 60, 0), (40, 100, 40)]).is_none());
    assert!(Planner::restore(100, &[(0, 0, 0), (0, 100, 0)]).is_none());
    assert!(Planner::restore(100, &[(0, 100, 101)]).is_none());
    assert!(Planner::restore(100, &[(10, 100, 10)]).is_none());
    assert!(Planner::restore(100, &[(0, 90, 0)]).is_none());
}
