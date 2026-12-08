//! Queue, concurrency limit and schedule windows (issue #19).
//!
//! Everything here is pure: the caller passes the current time in and acts on the returned
//! [`Plan`]. Nothing sleeps, spawns or reads a clock, so tests drive it with a [`FakeClock`].

use core_types::{AfterQueue, Priority, TaskId};
use jiff::civil::{Time, Weekday};
use jiff::tz::TimeZone as Zone;
use jiff::{SignedDuration, Timestamp};
use std::sync::Mutex;

/// Source of the current time.
pub trait Clock: Send + Sync {
    /// Now.
    fn now(&self) -> Timestamp;
}

/// The real clock.
pub struct SystemClock;
impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

/// A clock tests move by hand, forwards or backwards.
pub struct FakeClock(Mutex<Timestamp>);
impl FakeClock {
    /// Start at `t`.
    pub fn new(t: Timestamp) -> Self {
        Self(Mutex::new(t))
    }
    /// Jump to `t`.
    pub fn set(&self, t: Timestamp) {
        *self.0.lock().unwrap() = t;
    }
    /// Move by `d` (negative goes back).
    pub fn advance(&self, d: SignedDuration) {
        let mut g = self.0.lock().unwrap();
        *g = g.checked_add(d).unwrap_or(*g);
    }
}
impl Clock for FakeClock {
    fn now(&self) -> Timestamp {
        *self.0.lock().unwrap()
    }
}

/// A recurring span of allowed download time, in local wall-clock terms.
///
/// `end <= start` means the window runs past midnight into the next day. `start == end` is a
/// whole day. The day mask names the day the window *starts* on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    /// Days the window starts on, Monday first.
    pub days: [bool; 7],
    /// Local start time.
    pub start: Time,
    /// Local end time (exclusive).
    pub end: Time,
}

impl Window {
    /// Every day from `start` to `end`.
    pub fn daily(start: Time, end: Time) -> Self {
        Self {
            days: [true; 7],
            start,
            end,
        }
    }

    fn day(&self, d: Weekday) -> bool {
        self.days[d.to_monday_zero_offset() as usize]
    }

    fn contains(&self, wd: Weekday, t: Time) -> bool {
        if self.start == self.end {
            return self.day(wd);
        }
        if self.start < self.end {
            return self.day(wd) && t >= self.start && t < self.end;
        }
        (self.day(wd) && t >= self.start) || (self.day(wd.previous()) && t < self.end)
    }
}

/// When downloads may run. Windows use the wall clock of `tz`, so a window follows daylight
/// saving: "01:00 to 03:00" on a spring-forward night lasts one real hour, and on a fall-back
/// night 01:30 happens twice and is inside the window both times.
#[derive(Debug, Clone)]
pub struct Schedule {
    /// Time zone the windows are written in.
    pub tz: Zone,
    /// Allowed windows; open if any contains the moment.
    pub windows: Vec<Window>,
}

impl Schedule {
    /// Is downloading allowed at `now`?
    pub fn is_open(&self, now: Timestamp) -> bool {
        let local = now.to_zoned(self.tz.clone());
        let (wd, t) = (local.weekday(), local.time());
        self.windows.iter().any(|w| w.contains(wd, t))
    }

    /// The next moment after `now` when [`Schedule::is_open`] changes, looking a week ahead.
    /// Found by stepping minute by minute, which stays correct across any daylight-saving jump.
    pub fn next_change(&self, now: Timestamp) -> Option<Timestamp> {
        let open = self.is_open(now);
        let secs = now.as_second();
        let mut t = Timestamp::from_second(secs - secs.rem_euclid(60) + 60).ok()?;
        for _ in 0..(8 * 24 * 60) {
            if self.is_open(t) != open {
                return Some(t);
            }
            t = t.checked_add(SignedDuration::from_secs(60)).ok()?;
        }
        None
    }
}

/// What the scheduler thinks a task is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    /// Waiting to be started.
    Queued,
    /// Told to start.
    Running,
    /// Held by the user.
    Paused,
}

#[derive(Debug, Clone)]
struct Entry {
    id: TaskId,
    priority: Priority,
    slot: Slot,
    /// Ignores the schedule and the concurrency limit (user pressed "start now").
    forced: bool,
}

/// What to do now.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan {
    /// Start these (they are already marked running).
    pub start: Vec<TaskId>,
    /// Stop these and put them back in the queue (they are already marked queued).
    pub stop: Vec<TaskId>,
}

/// Decides which tasks run.
pub struct Scheduler {
    max_concurrent: usize,
    entries: Vec<Entry>,
    schedule: Option<Schedule>,
    after_queue: AfterQueue,
    finished_since_idle: usize,
}

impl Scheduler {
    /// New scheduler allowing `max_concurrent` simultaneous downloads (at least 1).
    pub fn new(max_concurrent: usize) -> Self {
        Self {
            max_concurrent: max_concurrent.max(1),
            entries: Vec::new(),
            schedule: None,
            after_queue: AfterQueue::Nothing,
            finished_since_idle: 0,
        }
    }

    /// Change the concurrency limit.
    pub fn set_max_concurrent(&mut self, n: usize) {
        self.max_concurrent = n.max(1);
    }
    /// Current concurrency limit.
    pub fn max_concurrent(&self) -> usize {
        self.max_concurrent
    }
    /// Set or clear the schedule.
    pub fn set_schedule(&mut self, s: Option<Schedule>) {
        self.schedule = s;
    }
    /// The schedule, if any.
    pub fn schedule(&self) -> Option<&Schedule> {
        self.schedule.as_ref()
    }
    /// Choose what happens when the queue empties.
    pub fn set_after_queue(&mut self, a: AfterQueue) {
        self.after_queue = a;
    }

    /// Add a task at the end of the queue (ignored if already known).
    pub fn add(&mut self, id: TaskId, priority: Priority, paused: bool) {
        if self.entries.iter().any(|e| e.id == id) {
            return;
        }
        self.entries.push(Entry {
            id,
            priority,
            slot: if paused { Slot::Paused } else { Slot::Queued },
            forced: false,
        });
    }

    /// Forget a task.
    pub fn remove(&mut self, id: TaskId) {
        self.entries.retain(|e| e.id != id);
    }

    fn entry(&mut self, id: TaskId) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|e| e.id == id)
    }

    /// Change priority.
    pub fn set_priority(&mut self, id: TaskId, p: Priority) {
        if let Some(e) = self.entry(id) {
            e.priority = p;
        }
    }

    /// Hold or release a task. Returns true if it was running (the caller must stop it).
    pub fn set_paused(&mut self, id: TaskId, paused: bool) -> bool {
        let Some(e) = self.entry(id) else {
            return false;
        };
        let was_running = e.slot == Slot::Running;
        e.slot = if paused { Slot::Paused } else { Slot::Queued };
        e.forced = false;
        was_running
    }

    /// Start a task now, ignoring the schedule and the limit.
    pub fn force_start(&mut self, id: TaskId) {
        if let Some(e) = self.entry(id) {
            e.slot = Slot::Running;
            e.forced = true;
        }
    }

    /// Move a task to `index` in the queue (clamped).
    pub fn move_to(&mut self, id: TaskId, index: usize) {
        if let Some(from) = self.entries.iter().position(|e| e.id == id) {
            let e = self.entries.remove(from);
            self.entries.insert(index.min(self.entries.len()), e);
        }
    }

    /// Queue order, front first.
    pub fn order(&self) -> Vec<TaskId> {
        self.entries.iter().map(|e| e.id).collect()
    }

    /// State the scheduler holds for a task.
    pub fn slot(&self, id: TaskId) -> Option<Slot> {
        self.entries.iter().find(|e| e.id == id).map(|e| e.slot)
    }

    /// Number of tasks it believes are running.
    pub fn running(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.slot == Slot::Running)
            .count()
    }

    /// A running task ended (done, failed or removed). Returns the after-queue action when this
    /// emptied the queue after at least one success.
    pub fn finished(&mut self, id: TaskId, success: bool) -> Option<AfterQueue> {
        self.entries.retain(|e| e.id != id);
        if success {
            self.finished_since_idle += 1;
        }
        let busy = self
            .entries
            .iter()
            .any(|e| matches!(e.slot, Slot::Queued | Slot::Running));
        if busy {
            return None;
        }
        let ran = std::mem::take(&mut self.finished_since_idle);
        (ran > 0 && self.after_queue != AfterQueue::Nothing).then_some(self.after_queue)
    }

    /// Work out what to start and stop at `now`, and record it.
    pub fn plan(&mut self, now: Timestamp) -> Plan {
        let open = self.schedule.as_ref().is_none_or(|s| s.is_open(now));
        let mut plan = Plan::default();

        if !open {
            for e in &mut self.entries {
                if e.slot == Slot::Running && !e.forced {
                    e.slot = Slot::Queued;
                    plan.stop.push(e.id);
                }
            }
            return plan;
        }

        // Over the limit (it was lowered): stop the least important unforced runners.
        let mut running: Vec<usize> = (0..self.entries.len())
            .filter(|&i| self.entries[i].slot == Slot::Running && !self.entries[i].forced)
            .collect();
        let forced = self
            .entries
            .iter()
            .filter(|e| e.slot == Slot::Running && e.forced)
            .count();
        let allowed = self.max_concurrent.saturating_sub(forced);
        if running.len() > allowed {
            // lowest priority first, then furthest back in the queue
            running.sort_by_key(|&i| (self.entries[i].priority, std::cmp::Reverse(i)));
            for &i in running.iter().take(running.len() - allowed) {
                self.entries[i].slot = Slot::Queued;
                plan.stop.push(self.entries[i].id);
            }
        }

        let active = self
            .entries
            .iter()
            .filter(|e| e.slot == Slot::Running)
            .count();
        let free = self.max_concurrent.saturating_sub(active);
        let mut waiting: Vec<usize> = (0..self.entries.len())
            .filter(|&i| {
                self.entries[i].slot == Slot::Queued && !plan.stop.contains(&self.entries[i].id)
            })
            .collect();
        // higher priority first; queue position breaks ties (sort is stable)
        waiting.sort_by_key(|&i| std::cmp::Reverse(self.entries[i].priority));
        for &i in waiting.iter().take(free) {
            self.entries[i].slot = Slot::Running;
            plan.start.push(self.entries[i].id);
        }
        plan
    }
}
