//! Scheduler behaviour with a fake clock (issue #19).

use core_api::scheduler::{Clock, FakeClock, Plan, Schedule, Scheduler, Slot, Window};
use core_types::{AfterQueue, Priority, TaskId};
use jiff::civil::{date, Time};
use jiff::tz::TimeZone as Tz;
use jiff::{SignedDuration, Timestamp};

fn t(h: i8, m: i8) -> Time {
    Time::new(h, m, 0, 0).unwrap()
}
fn utc(y: i16, mo: i8, d: i8, h: i8, mi: i8) -> Timestamp {
    date(y, mo, d)
        .at(h, mi, 0, 0)
        .to_zoned(Tz::UTC)
        .unwrap()
        .timestamp()
}
fn id(n: u64) -> TaskId {
    TaskId(n)
}
fn sched(tz: Tz, windows: Vec<Window>) -> Schedule {
    Schedule { tz, windows }
}
fn zone(name: &str) -> Tz {
    Tz::get(name).unwrap()
}

// ---- queue and concurrency ----

#[test]
fn starts_up_to_the_limit_in_queue_order() {
    let mut s = Scheduler::new(2);
    for n in 1..=4 {
        s.add(id(n), Priority::Normal, false);
    }
    let p = s.plan(utc(2026, 1, 1, 12, 0));
    assert_eq!(
        p,
        Plan {
            start: vec![id(1), id(2)],
            stop: vec![]
        }
    );
    assert_eq!(
        s.plan(utc(2026, 1, 1, 12, 0)),
        Plan::default(),
        "nothing new until a slot frees"
    );
    s.finished(id(1), true);
    assert_eq!(s.plan(utc(2026, 1, 1, 12, 1)).start, vec![id(3)]);
}

#[test]
fn priority_beats_queue_position_and_ties_keep_order() {
    let mut s = Scheduler::new(1);
    s.add(id(1), Priority::Normal, false);
    s.add(id(2), Priority::Low, false);
    s.add(id(3), Priority::High, false);
    s.add(id(4), Priority::High, false);
    let now = utc(2026, 1, 1, 0, 0);
    assert_eq!(s.plan(now).start, vec![id(3)]);
    s.finished(id(3), true);
    assert_eq!(s.plan(now).start, vec![id(4)]);
    s.finished(id(4), true);
    assert_eq!(s.plan(now).start, vec![id(1)]);
}

#[test]
fn reordering_changes_who_goes_next() {
    let mut s = Scheduler::new(1);
    for n in 1..=3 {
        s.add(id(n), Priority::Normal, false);
    }
    s.move_to(id(3), 0);
    assert_eq!(s.order(), vec![id(3), id(1), id(2)]);
    s.move_to(id(3), 99);
    assert_eq!(s.order(), vec![id(1), id(2), id(3)]);
    s.move_to(id(2), 0);
    assert_eq!(s.plan(utc(2026, 1, 1, 0, 0)).start, vec![id(2)]);
}

#[test]
fn paused_tasks_never_start_and_pause_reports_running() {
    let mut s = Scheduler::new(2);
    s.add(id(1), Priority::Normal, true);
    s.add(id(2), Priority::Normal, false);
    assert_eq!(s.plan(utc(2026, 1, 1, 0, 0)).start, vec![id(2)]);
    assert!(
        s.set_paused(id(2), true),
        "was running, caller must stop it"
    );
    assert!(!s.set_paused(id(1), false));
    assert_eq!(s.plan(utc(2026, 1, 1, 0, 0)).start, vec![id(1)]);
}

#[test]
fn lowering_the_limit_stops_the_least_important_runners() {
    let mut s = Scheduler::new(3);
    s.add(id(1), Priority::High, false);
    s.add(id(2), Priority::Low, false);
    s.add(id(3), Priority::Normal, false);
    let now = utc(2026, 1, 1, 0, 0);
    assert_eq!(s.plan(now).start.len(), 3);
    s.set_max_concurrent(1);
    let p = s.plan(now);
    assert_eq!(p.stop, vec![id(2), id(3)]);
    assert_eq!(s.slot(id(1)), Some(Slot::Running));
    assert_eq!(s.slot(id(2)), Some(Slot::Queued));
}

#[test]
fn forced_tasks_ignore_the_limit_and_the_window() {
    let mut s = Scheduler::new(1);
    s.set_schedule(Some(sched(Tz::UTC, vec![Window::daily(t(1, 0), t(2, 0))])));
    s.add(id(1), Priority::Normal, false);
    s.add(id(2), Priority::Normal, false);
    s.force_start(id(2));
    let closed = utc(2026, 1, 1, 12, 0);
    assert_eq!(s.plan(closed), Plan::default());
    assert_eq!(
        s.slot(id(2)),
        Some(Slot::Running),
        "still running outside the window"
    );
}

#[test]
fn queue_empty_triggers_the_after_queue_action_once() {
    let mut s = Scheduler::new(2);
    s.set_after_queue(AfterQueue::Shutdown);
    s.add(id(1), Priority::Normal, false);
    s.add(id(2), Priority::Normal, false);
    s.plan(utc(2026, 1, 1, 0, 0));
    assert_eq!(s.finished(id(1), true), None, "one task still running");
    assert_eq!(s.finished(id(2), true), Some(AfterQueue::Shutdown));
    // a later removal on an idle queue does not repeat it
    s.add(id(3), Priority::Normal, false);
    assert_eq!(
        s.finished(id(3), false),
        None,
        "nothing succeeded this round"
    );
}

#[test]
fn paused_leftovers_do_not_block_the_after_queue_action() {
    let mut s = Scheduler::new(1);
    s.set_after_queue(AfterQueue::Sleep);
    s.add(id(1), Priority::Normal, false);
    s.add(id(2), Priority::Normal, true);
    s.plan(utc(2026, 1, 1, 0, 0));
    assert_eq!(s.finished(id(1), true), Some(AfterQueue::Sleep));
}

// ---- windows ----

#[test]
fn simple_window_and_weekday_mask() {
    let mut w = Window::daily(t(9, 0), t(17, 0));
    w.days = [true, true, true, true, true, false, false]; // Mon to Fri
    let s = sched(Tz::UTC, vec![w]);
    assert!(
        s.is_open(utc(2026, 1, 5, 9, 0)),
        "Monday 09:00 (start inclusive)"
    );
    assert!(!s.is_open(utc(2026, 1, 5, 17, 0)), "end exclusive");
    assert!(!s.is_open(utc(2026, 1, 5, 8, 59)));
    assert!(!s.is_open(utc(2026, 1, 10, 12, 0)), "Saturday");
}

#[test]
fn window_crossing_midnight() {
    let mut w = Window::daily(t(22, 0), t(6, 0));
    w.days = [true, false, false, false, false, false, false]; // starts Mondays only
    let s = sched(Tz::UTC, vec![w]);
    assert!(s.is_open(utc(2026, 1, 5, 23, 0)), "Mon 23:00");
    assert!(
        s.is_open(utc(2026, 1, 6, 5, 59)),
        "Tue 05:59 still Monday's window"
    );
    assert!(!s.is_open(utc(2026, 1, 6, 6, 0)));
    assert!(
        !s.is_open(utc(2026, 1, 5, 5, 0)),
        "Mon 05:00 belongs to Sunday's window, which is off"
    );
    assert!(
        !s.is_open(utc(2026, 1, 6, 23, 0)),
        "Tue 23:00 not a start day"
    );
    assert_eq!(
        s.next_change(utc(2026, 1, 5, 23, 0)),
        Some(utc(2026, 1, 6, 6, 0))
    );
    assert_eq!(
        s.next_change(utc(2026, 1, 6, 6, 0)),
        Some(utc(2026, 1, 12, 22, 0))
    );
}

#[test]
fn windows_join_without_a_gap() {
    let s = sched(
        Tz::UTC,
        vec![
            Window::daily(t(1, 0), t(2, 0)),
            Window::daily(t(2, 0), t(3, 0)),
        ],
    );
    assert_eq!(
        s.next_change(utc(2026, 1, 1, 1, 30)),
        Some(utc(2026, 1, 1, 3, 0))
    );
}

#[test]
fn schedule_changes_the_plan_when_the_clock_moves() {
    let clock = FakeClock::new(utc(2026, 1, 1, 0, 30));
    let mut s = Scheduler::new(2);
    s.set_schedule(Some(sched(Tz::UTC, vec![Window::daily(t(1, 0), t(2, 0))])));
    s.add(id(1), Priority::Normal, false);
    s.add(id(2), Priority::Normal, false);
    assert_eq!(s.plan(clock.now()), Plan::default(), "closed");
    clock.advance(SignedDuration::from_mins(31));
    assert_eq!(
        s.plan(clock.now()).start,
        vec![id(1), id(2)],
        "window opened"
    );
    clock.advance(SignedDuration::from_mins(60));
    assert_eq!(
        s.plan(clock.now()).stop,
        vec![id(1), id(2)],
        "window closed, tasks go back to the queue"
    );
    assert_eq!(s.slot(id(1)), Some(Slot::Queued));
    clock.advance(SignedDuration::from_hours(23));
    assert_eq!(s.plan(clock.now()).start.len(), 2, "next day");
}

// ---- clock changes ----

#[test]
fn the_user_changing_the_system_clock_is_handled() {
    let clock = FakeClock::new(utc(2026, 1, 1, 1, 30));
    let mut s = Scheduler::new(1);
    s.set_schedule(Some(sched(Tz::UTC, vec![Window::daily(t(1, 0), t(2, 0))])));
    s.add(id(1), Priority::Normal, false);
    assert_eq!(s.plan(clock.now()).start, vec![id(1)]);
    // clock set back by a day to a closed moment: stop
    clock.set(utc(2025, 12, 31, 12, 0));
    assert_eq!(s.plan(clock.now()).stop, vec![id(1)]);
    // set forward by a year to an open moment: start again, no stuck state
    clock.set(utc(2027, 6, 1, 1, 10));
    assert_eq!(s.plan(clock.now()).start, vec![id(1)]);
    // and backwards inside the same window changes nothing
    clock.set(utc(2027, 6, 1, 1, 0));
    assert_eq!(s.plan(clock.now()), Plan::default());
}

// ---- daylight saving ----

#[test]
fn spring_forward_window_lasts_one_real_hour() {
    // New York 2026-03-08: 02:00 EST jumps to 03:00 EDT. Window 01:00 to 03:00 local.
    let s = sched(
        zone("America/New_York"),
        vec![Window::daily(t(1, 0), t(3, 0))],
    );
    let open = utc(2026, 3, 8, 6, 0); // 01:00 EST
    assert!(s.is_open(open));
    assert!(s.is_open(utc(2026, 3, 8, 6, 59)), "01:59 EST");
    assert!(
        !s.is_open(utc(2026, 3, 8, 7, 0)),
        "03:00 EDT already past the end"
    );
    assert_eq!(s.next_change(open), Some(utc(2026, 3, 8, 7, 0)));
}

#[test]
fn window_starting_inside_the_skipped_hour_opens_at_the_jump() {
    let s = sched(
        zone("America/New_York"),
        vec![Window::daily(t(2, 30), t(4, 0))],
    );
    assert!(!s.is_open(utc(2026, 3, 8, 6, 59)), "01:59 EST");
    assert!(
        s.is_open(utc(2026, 3, 8, 7, 0)),
        "03:00 EDT is past 02:30 local"
    );
    assert_eq!(
        s.next_change(utc(2026, 3, 8, 6, 0)),
        Some(utc(2026, 3, 8, 7, 0))
    );
    assert_eq!(
        s.next_change(utc(2026, 3, 8, 7, 0)),
        Some(utc(2026, 3, 8, 8, 0)),
        "04:00 EDT"
    );
}

#[test]
fn fall_back_repeats_the_hour_and_the_window_follows_the_wall_clock() {
    // New York 2026-11-01: 02:00 EDT falls back to 01:00 EST. Window 00:30 to 01:30.
    let s = sched(
        zone("America/New_York"),
        vec![Window::daily(t(0, 30), t(1, 30))],
    );
    assert!(s.is_open(utc(2026, 11, 1, 5, 15)), "01:15 EDT, first time");
    assert!(!s.is_open(utc(2026, 11, 1, 5, 45)), "01:45 EDT");
    assert!(s.is_open(utc(2026, 11, 1, 6, 15)), "01:15 EST, second time");
    assert!(!s.is_open(utc(2026, 11, 1, 6, 45)), "01:45 EST");
    assert_eq!(
        s.next_change(utc(2026, 11, 1, 5, 40)),
        Some(utc(2026, 11, 1, 6, 0)),
        "reopens at the repeated 01:00"
    );
}

#[test]
fn midnight_window_across_a_dst_change_in_london() {
    // London 2026-03-29: 01:00 GMT jumps to 02:00 BST. Window 23:00 to 07:00 starting Saturday.
    let mut w = Window::daily(t(23, 0), t(7, 0));
    w.days = [false, false, false, false, false, true, false];
    let s = sched(zone("Europe/London"), vec![w]);
    assert!(s.is_open(utc(2026, 3, 28, 23, 30)), "Sat 23:30 GMT");
    assert!(s.is_open(utc(2026, 3, 29, 5, 59)), "Sun 06:59 BST");
    assert!(
        !s.is_open(utc(2026, 3, 29, 6, 0)),
        "07:00 BST, one real hour earlier than 07:00 GMT"
    );
    assert_eq!(
        s.next_change(utc(2026, 3, 28, 23, 30)),
        Some(utc(2026, 3, 29, 6, 0))
    );
}

#[test]
fn no_schedule_or_no_windows_never_changes() {
    let s = sched(Tz::UTC, vec![]);
    assert!(!s.is_open(utc(2026, 1, 1, 0, 0)));
    assert_eq!(s.next_change(utc(2026, 1, 1, 0, 0)), None);
    let all_day = sched(Tz::UTC, vec![Window::daily(t(0, 0), t(0, 0))]);
    assert!(all_day.is_open(utc(2026, 6, 6, 13, 0)));
    assert_eq!(all_day.next_change(utc(2026, 6, 6, 13, 0)), None);
}
