//! Contract and behaviour tests for the engine (issue #18, with #19 wired in).

use core_api::scheduler::FakeClock;
use core_api::{
    AddRequest, ApiError, Command, Engine, EngineConfig, Event, EventKind, EventStream, Query,
    Reply, Request, ScheduleSpec, TaskInfo, WindowSpec, API_VERSION,
};
use core_http::downloader::Options;
use core_http::net::{NetOptions, ProxyConfig};
use core_types::{AfterQueue, Priority, TaskId, TaskState};
use jiff::civil::date;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use testserver::{body_byte, Config, TestServer};
use tokio::time::timeout;

const MB: u64 = 1024 * 1024;

fn base() -> Options {
    Options {
        net: NetOptions {
            proxy: ProxyConfig::Direct,
            ..Default::default()
        },
        backoff_base: Duration::from_millis(5),
        backoff_max: Duration::from_millis(50),
        adapt_interval: Duration::from_millis(50),
        save_interval: Duration::from_millis(100),
        mark_of_the_web: false,
        ..Default::default()
    }
}

fn at(h: i8, m: i8) -> jiff::Timestamp {
    date(2026, 1, 1)
        .at(h, m, 0, 0)
        .to_zoned(jiff::tz::TimeZone::UTC)
        .unwrap()
        .timestamp()
}

fn cfg() -> EngineConfig {
    EngineConfig {
        base: base(),
        tick: Duration::from_millis(50),
        ..Default::default()
    }
}

fn sha(path: &Path) -> String {
    let mut h = Sha256::new();
    h.update(std::fs::read(path).unwrap());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn expected(size: u64) -> String {
    let mut h = Sha256::new();
    let body: Vec<u8> = (0..size).map(body_byte).collect();
    h.update(&body);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn add(e: &Engine, url: &str, dir: &Path) -> TaskId {
    match e
        .send(Command::Add(AddRequest::new(url, dir.to_string_lossy())))
        .unwrap()
    {
        Reply::Added { id } => id,
        r => panic!("{r:?}"),
    }
}

fn task(e: &Engine, id: TaskId) -> TaskInfo {
    match e
        .send(Command::Query {
            query: Query::Task { id },
        })
        .unwrap()
    {
        Reply::Task { task } => task,
        r => panic!("{r:?}"),
    }
}

fn all(e: &Engine) -> Vec<TaskInfo> {
    match e
        .send(Command::Query {
            query: Query::Tasks,
        })
        .unwrap()
    {
        Reply::Tasks { tasks } => tasks,
        r => panic!("{r:?}"),
    }
}

/// Collect events until `stop` says so (inclusive). Fails after 60 s.
async fn until(s: &mut EventStream, mut stop: impl FnMut(&Event) -> bool) -> Vec<Event> {
    let mut seen = Vec::new();
    timeout(Duration::from_secs(60), async {
        while let Some(ev) = s.recv().await {
            let done = stop(&ev);
            seen.push(ev);
            if done {
                return;
            }
        }
        panic!("event stream ended early");
    })
    .await
    .expect("timed out waiting for events");
    seen
}

fn state_is(id: TaskId, st: TaskState) -> impl FnMut(&Event) -> bool {
    move |e| matches!(&e.kind, EventKind::StateChanged { id: i, state, .. } if *i == id && *state == st)
}

// ---- the contract ----

#[tokio::test]
async fn requests_with_another_version_are_refused() {
    let e = Engine::start(cfg()).unwrap();
    let r = e.request(Request {
        version: API_VERSION + 1,
        command: Command::Query {
            query: Query::Tasks,
        },
    });
    assert_eq!(
        r,
        Err(ApiError::VersionMismatch {
            expected: API_VERSION,
            got: API_VERSION + 1
        })
    );
    let r = e.request(Request {
        version: 0,
        command: Command::Query {
            query: Query::Tasks,
        },
    });
    assert!(matches!(r, Err(ApiError::VersionMismatch { got: 0, .. })));
    assert!(e
        .request(Request::new(Command::Query {
            query: Query::Tasks
        }))
        .is_ok());
}

#[test]
fn commands_have_a_stable_json_shape() {
    let r = Request::new(Command::Pause { id: TaskId(3) });
    assert_eq!(
        serde_json::to_string(&r).unwrap(),
        r#"{"version":1,"command":{"type":"pause","id":3}}"#
    );
    let r: Request = serde_json::from_str(
        r#"{"version":1,"command":{"type":"add","url":"http://h/f","dest_dir":"d","priority":"high"}}"#,
    )
    .unwrap();
    match r.command {
        Command::Add(a) => assert_eq!(
            (a.url.as_str(), a.priority, a.paused),
            ("http://h/f", Some(Priority::High), false)
        ),
        c => panic!("{c:?}"),
    }
    assert!(
        serde_json::from_str::<Request>(r#"{"version":1,"command":{"type":"explode"}}"#).is_err()
    );
    let ev = Event {
        seq: 7,
        at: 1,
        kind: EventKind::Removed { id: TaskId(2) },
    };
    assert_eq!(
        serde_json::to_string(&ev).unwrap(),
        r#"{"seq":7,"at":1,"kind":{"type":"removed","id":2}}"#
    );
    let back: Event = serde_json::from_str(&serde_json::to_string(&ev).unwrap()).unwrap();
    assert_eq!(back, ev);
}

#[test]
fn the_api_depends_on_no_ui_crate() {
    let manifest =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).unwrap();
    for banned in [
        "gpui",
        "gpuikit",
        "app_desktop",
        "app-desktop",
        "winit",
        "egui",
        "iced",
        "tauri",
    ] {
        assert!(
            !manifest.contains(banned),
            "core-api must not depend on {banned}"
        );
    }
}

#[tokio::test]
async fn bad_requests_get_clear_errors() {
    let e = Engine::start(cfg()).unwrap();
    let bad = |c| e.send(c).unwrap_err();
    assert!(matches!(
        bad(Command::Add(AddRequest::new("ftp://h/f", "d"))),
        ApiError::InvalidArgument(_)
    ));
    assert!(matches!(
        bad(Command::Add(AddRequest::new("not a url", "d"))),
        ApiError::InvalidArgument(_)
    ));
    assert!(matches!(
        bad(Command::Add(AddRequest::new("http://h/f", " "))),
        ApiError::InvalidArgument(_)
    ));
    assert_eq!(
        bad(Command::Pause { id: TaskId(9) }),
        ApiError::NoSuchTask(TaskId(9))
    );
    assert!(matches!(
        bad(Command::SetMaxConcurrent { count: 0 }),
        ApiError::InvalidArgument(_)
    ));
    let tz = ScheduleSpec {
        timezone: "Mars/Olympus".into(),
        windows: vec![],
    };
    assert!(matches!(
        bad(Command::SetSchedule { schedule: Some(tz) }),
        ApiError::InvalidArgument(_)
    ));
    let t = ScheduleSpec {
        timezone: "UTC".into(),
        windows: vec![WindowSpec {
            days: [true; 7],
            start: "25:00".into(),
            end: "02:00".into(),
        }],
    };
    assert!(matches!(
        bad(Command::SetSchedule { schedule: Some(t) }),
        ApiError::InvalidArgument(_)
    ));
}

// ---- downloading through the API ----

#[tokio::test]
async fn a_download_runs_to_completion_with_ordered_events() {
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(3 * MB)).await;
    let e = Engine::start(cfg()).unwrap();
    let mut ev = e.subscribe();
    let id = add(&e, &s.url(), dir.path());
    let events = until(&mut ev, |x| matches!(x.kind, EventKind::Completed { .. })).await;

    for (i, x) in events.iter().enumerate() {
        assert_eq!(
            x.seq,
            i as u64 + 1,
            "sequence numbers are gapless and ordered"
        );
    }
    let pos = |f: &dyn Fn(&EventKind) -> bool| events.iter().position(|x| f(&x.kind)).unwrap();
    let added = pos(&|k| matches!(k, EventKind::Added { .. }));
    let running = pos(&|k| {
        matches!(
            k,
            EventKind::StateChanged {
                state: TaskState::Running,
                ..
            }
        )
    });
    let named = pos(&|k| matches!(k, EventKind::Named { .. }));
    let done_state = pos(&|k| {
        matches!(
            k,
            EventKind::StateChanged {
                state: TaskState::Completed,
                ..
            }
        )
    });
    let completed = pos(&|k| matches!(k, EventKind::Completed { .. }));
    assert!(added < running && running < named && named < done_state && done_state < completed);
    assert_eq!(added, 0);

    let t = task(&e, id);
    assert_eq!(
        (t.state, t.size, t.done),
        (TaskState::Completed, Some(3 * MB), 3 * MB)
    );
    let path = dir.path().join(t.filename.unwrap());
    assert_eq!(sha(&path), expected(3 * MB));
    match e
        .send(Command::Query {
            query: Query::History { limit: 10 },
        })
        .unwrap()
    {
        Reply::History { entries } => assert_eq!(
            (entries.len(), entries[0].outcome.as_str()),
            (1, "completed")
        ),
        r => panic!("{r:?}"),
    }
    e.shutdown().await;
}

#[tokio::test]
async fn pause_keeps_partial_data_and_resume_finishes_identically() {
    let dir = tempfile::tempdir().unwrap();
    let size = 10 * MB;
    let s = TestServer::start(Config::new(size).shared_throttle(2 * MB)).await;
    let e = Engine::start(cfg()).unwrap();
    let mut ev = e.subscribe();
    let id = add(&e, &s.url(), dir.path());
    until(
        &mut ev,
        |x| matches!(x.kind, EventKind::Progress { done, .. } if done > MB),
    )
    .await;

    e.send(Command::Pause { id }).unwrap();
    until(&mut ev, state_is(id, TaskState::Paused)).await;
    let t = task(&e, id);
    assert_eq!(t.state, TaskState::Paused);
    assert!(t.filename.is_some());
    assert!(
        !dir.path().join(t.filename.as_ref().unwrap()).exists(),
        "no half file under the final name"
    );
    assert!(
        matches!(e.send(Command::Pause { id }), Ok(Reply::Ok)),
        "pausing twice is harmless"
    );

    e.send(Command::Resume { id, url: None }).unwrap();
    until(&mut ev, |x| matches!(x.kind, EventKind::Completed { .. })).await;
    let t = task(&e, id);
    assert_eq!(sha(&dir.path().join(t.filename.unwrap())), expected(size));
    assert!(matches!(
        e.send(Command::Pause { id }),
        Err(ApiError::InvalidState(_))
    ));
    e.shutdown().await;
}

#[tokio::test]
async fn cancel_removes_the_task_and_optionally_its_partial_files() {
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(10 * MB).shared_throttle(2 * MB)).await;
    let e = Engine::start(cfg()).unwrap();
    let mut ev = e.subscribe();
    let id = add(&e, &s.url(), dir.path());
    until(
        &mut ev,
        |x| matches!(x.kind, EventKind::Progress { done, .. } if done > MB / 2),
    )
    .await;
    e.send(Command::Cancel {
        id,
        delete_files: true,
    })
    .unwrap();
    until(&mut ev, |x| matches!(x.kind, EventKind::Removed { .. })).await;
    assert!(all(&e).is_empty());
    let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().collect();
    assert!(left.is_empty(), "partial files deleted: {left:?}");
    match e
        .send(Command::Query {
            query: Query::History { limit: 5 },
        })
        .unwrap()
    {
        Reply::History { entries } => assert_eq!(entries[0].outcome, "cancelled"),
        r => panic!("{r:?}"),
    }
    assert_eq!(
        e.send(Command::Cancel {
            id,
            delete_files: false
        }),
        Err(ApiError::NoSuchTask(id))
    );
    e.shutdown().await;
}

// ---- queue behaviour through the API ----

#[tokio::test]
async fn never_more_downloads_at_once_than_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(2 * MB).shared_throttle(2 * MB)).await;
    let e = Engine::start(EngineConfig {
        max_concurrent: 2,
        ..cfg()
    })
    .unwrap();
    let mut ev = e.subscribe();
    let ids: Vec<_> = (0..5)
        .map(|n| {
            let sub = dir.path().join(n.to_string());
            std::fs::create_dir(&sub).unwrap();
            add(&e, &s.url(), &sub)
        })
        .collect();
    let (mut running, mut peak, mut completed) = (0i32, 0i32, 0);
    until(&mut ev, |x| {
        match &x.kind {
            EventKind::StateChanged {
                state: TaskState::Running,
                ..
            } => running += 1,
            EventKind::StateChanged { state, .. }
                if state.is_finished() || *state == TaskState::Queued =>
            {
                running -= 1
            }
            EventKind::Completed { .. } => completed += 1,
            _ => {}
        }
        peak = peak.max(running);
        completed == 5
    })
    .await;
    assert_eq!(peak, 2, "two at a time, never three");
    assert!(ids
        .iter()
        .all(|i| task(&e, *i).state == TaskState::Completed));
    e.shutdown().await;
}

#[tokio::test]
async fn priority_and_position_decide_who_runs_first() {
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(MB)).await;
    let e = Engine::start(EngineConfig {
        max_concurrent: 1,
        ..cfg()
    })
    .unwrap();
    // paused so the order can be arranged before anything starts
    let mut ids = Vec::new();
    for n in 0..3 {
        let sub = dir.path().join(n.to_string());
        std::fs::create_dir(&sub).unwrap();
        let mut a = AddRequest::new(s.url(), sub.to_string_lossy());
        a.paused = true;
        match e.send(Command::Add(a)).unwrap() {
            Reply::Added { id } => ids.push(id),
            r => panic!("{r:?}"),
        }
    }
    e.send(Command::MoveTo {
        id: ids[2],
        index: 0,
    })
    .unwrap();
    let order: Vec<_> = all(&e).iter().map(|t| t.id).collect();
    assert_eq!(order, vec![ids[2], ids[0], ids[1]]);
    e.send(Command::SetPriority {
        id: ids[1],
        priority: Priority::High,
    })
    .unwrap();
    assert_eq!(task(&e, ids[1]).priority, Priority::High);

    let mut ev = e.subscribe();
    for id in &ids {
        e.send(Command::Resume { id: *id, url: None }).unwrap();
    }
    let mut started = Vec::new();
    until(&mut ev, |x| {
        if let EventKind::StateChanged {
            id,
            state: TaskState::Running,
            ..
        } = &x.kind
        {
            started.push(*id);
        }
        started.len() == 3
    })
    .await;
    assert_eq!(
        started,
        vec![ids[1], ids[2], ids[0]],
        "high priority first, then queue order"
    );
    e.shutdown().await;
}

#[tokio::test]
async fn schedule_windows_hold_and_release_the_queue() {
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(MB)).await;
    let clock = Arc::new(FakeClock::new(at(0, 0)));
    let e = Engine::start(EngineConfig {
        clock: clock.clone(),
        ..cfg()
    })
    .unwrap();
    let spec = ScheduleSpec {
        timezone: "UTC".into(),
        windows: vec![WindowSpec {
            days: [true; 7],
            start: "01:00".into(),
            end: "02:00".into(),
        }],
    };
    e.send(Command::SetSchedule {
        schedule: Some(spec),
    })
    .unwrap();
    let mut ev = e.subscribe();
    let id = add(&e, &s.url(), dir.path());
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(task(&e, id).state, TaskState::Queued, "window closed");
    assert_eq!(s.request_count(), 0, "nothing touched the network");

    clock.set(
        date(2026, 1, 1)
            .at(1, 10, 0, 0)
            .to_zoned(jiff::tz::TimeZone::UTC)
            .unwrap()
            .timestamp(),
    );
    until(&mut ev, |x| matches!(x.kind, EventKind::Completed { .. })).await;
    e.shutdown().await;
}

#[tokio::test]
async fn emptying_the_queue_reports_the_after_queue_action() {
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(MB)).await;
    let e = Engine::start(cfg()).unwrap();
    e.send(Command::SetAfterQueue {
        action: AfterQueue::Sleep,
    })
    .unwrap();
    let mut ev = e.subscribe();
    add(&e, &s.url(), dir.path());
    let events = until(&mut ev, |x| matches!(x.kind, EventKind::QueueEmpty { .. })).await;
    let last = events.last().unwrap();
    assert_eq!(
        last.kind,
        EventKind::QueueEmpty {
            action: AfterQueue::Sleep
        }
    );
    assert!(
        events
            .iter()
            .any(|x| matches!(x.kind, EventKind::Completed { .. })),
        "after the last task finished"
    );
    e.shutdown().await;
}

#[tokio::test]
async fn global_and_task_limits_slow_downloads() {
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(4 * MB)).await;
    let e = Engine::start(cfg()).unwrap();
    e.send(Command::SetLimits {
        id: None,
        limit_bps: Some(MB),
        connections: None,
    })
    .unwrap();
    let mut ev = e.subscribe();
    let t = std::time::Instant::now();
    add(&e, &s.url(), dir.path());
    until(&mut ev, |x| matches!(x.kind, EventKind::Completed { .. })).await;
    assert!(
        t.elapsed() >= Duration::from_secs(2),
        "4 MB at 1 MB/s took {:?}",
        t.elapsed()
    );
    e.shutdown().await;
}

// ---- persistence and secrets ----

#[tokio::test]
async fn a_restart_picks_unfinished_downloads_up_again() {
    let dir = tempfile::tempdir().unwrap();
    let db = tempfile::tempdir().unwrap().keep().join("cdm.db");
    let size = 10 * MB;
    let s = TestServer::start(Config::new(size).shared_throttle(2 * MB)).await;
    let c = EngineConfig {
        store_path: Some(db.clone()),
        ..cfg()
    };

    let first = Engine::start(c.clone()).unwrap();
    let mut ev = first.subscribe();
    let id = add(&first, &s.url(), dir.path());
    until(
        &mut ev,
        |x| matches!(x.kind, EventKind::Progress { done, .. } if done > MB),
    )
    .await;
    first.shutdown().await;
    drop(first);

    let second = Engine::start(c).unwrap();
    let t = task(&second, id);
    assert!(
        matches!(t.state, TaskState::Queued | TaskState::Running),
        "{:?}",
        t.state
    );
    let mut ev = second.subscribe();
    until(&mut ev, |x| matches!(x.kind, EventKind::Completed { .. })).await;
    let t = task(&second, id);
    assert_eq!(sha(&dir.path().join(t.filename.unwrap())), expected(size));
    match second
        .send(Command::Query {
            query: Query::Segments { id },
        })
        .unwrap()
    {
        Reply::Segments { .. } => {}
        r => panic!("{r:?}"),
    }
    second.shutdown().await;
}

#[tokio::test]
async fn secrets_are_used_but_never_stored_or_announced() {
    let dir = tempfile::tempdir().unwrap();
    let dbdir = tempfile::tempdir().unwrap();
    let db = dbdir.path().join("cdm.db");
    let s = TestServer::start(
        Config::new(MB)
            .require_header("Cookie", "session=SECRETCOOKIE")
            .require_header("X-Api-Key", "SECRETHEADER")
            .require_header("Referer", "https://origin.example/path?token=SECRETREFERER"),
    )
    .await;
    let e = Engine::start(EngineConfig {
        store_path: Some(db.clone()),
        ..cfg()
    })
    .unwrap();
    let mut ev = e.subscribe();
    let mut a = AddRequest::new(
        format!("{}?token=SECRETTOKEN&id=5", s.url()),
        dir.path().to_string_lossy(),
    );
    a.cookie = Some("session=SECRETCOOKIE".into());
    a.headers = vec![("X-Api-Key".into(), "SECRETHEADER".into())];
    a.referer = Some("https://origin.example/path?token=SECRETREFERER".into());
    assert!(!format!("{a:?}").contains("SECRET"), "Debug hides secrets");
    e.send(Command::Add(a)).unwrap();
    let events = until(&mut ev, |x| matches!(x.kind, EventKind::Completed { .. })).await;

    let dump = format!("{events:?} {:?}", all(&e));
    e.shutdown().await;
    drop(e);
    let mut files = String::new();
    for entry in std::fs::read_dir(dbdir.path()).unwrap().flatten() {
        files.push_str(&String::from_utf8_lossy(
            &std::fs::read(entry.path()).unwrap(),
        ));
    }
    for secret in [
        "SECRETCOOKIE",
        "SECRETHEADER",
        "SECRETTOKEN",
        "SECRETREFERER",
    ] {
        assert!(
            !dump.contains(secret),
            "{secret} leaked into events or task info"
        );
        assert!(
            !files.contains(secret),
            "{secret} leaked into the database files"
        );
    }
    assert!(
        files.contains("id=5"),
        "the non-secret part of the URL is kept"
    );
}

#[tokio::test]
async fn a_link_that_lost_its_token_must_be_refreshed_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = tempfile::tempdir().unwrap().keep().join("cdm.db");
    let s = TestServer::start(Config::new(MB)).await;
    let c = EngineConfig {
        store_path: Some(db),
        ..cfg()
    };
    let first = Engine::start(c.clone()).unwrap();
    let mut a = AddRequest::new(
        format!("{}?token=SECRETTOKEN", s.url()),
        dir.path().to_string_lossy(),
    );
    a.paused = true;
    let id = match first.send(Command::Add(a)).unwrap() {
        Reply::Added { id } => id,
        r => panic!("{r:?}"),
    };
    first.shutdown().await;
    drop(first);

    let second = Engine::start(c).unwrap();
    let mut ev = second.subscribe();
    second.send(Command::Resume { id, url: None }).unwrap();
    let events = until(&mut ev, |x| {
        matches!(
            &x.kind,
            EventKind::StateChanged {
                state: TaskState::Paused,
                error: Some(_),
                ..
            }
        )
    })
    .await;
    match &events.last().unwrap().kind {
        EventKind::StateChanged { error: Some(m), .. } => assert!(m.contains("refresh"), "{m}"),
        k => panic!("{k:?}"),
    }
    assert_eq!(s.request_count(), 0);
    second
        .send(Command::Resume {
            id,
            url: Some(s.url()),
        })
        .unwrap();
    until(&mut ev, |x| matches!(x.kind, EventKind::Completed { .. })).await;
    second.shutdown().await;
}

#[tokio::test]
async fn failures_are_reported_not_swallowed() {
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(MB)).await;
    let e = Engine::start(cfg()).unwrap();
    let mut ev = e.subscribe();
    let id = add(
        &e,
        &format!("{}missing", s.url().trim_end_matches("file.bin")),
        dir.path(),
    );
    until(&mut ev, state_is(id, TaskState::Failed)).await;
    let t = task(&e, id);
    assert!(
        t.error.is_some_and(|m| m.contains("404")),
        "error names the cause"
    );
    match e
        .send(Command::Query {
            query: Query::History { limit: 5 },
        })
        .unwrap()
    {
        Reply::History { entries } => assert_eq!(entries[0].outcome, "failed"),
        r => panic!("{r:?}"),
    }
    // a failed task can be tried again
    e.send(Command::Resume {
        id,
        url: Some(s.url()),
    })
    .unwrap();
    until(&mut ev, |x| matches!(x.kind, EventKind::Completed { .. })).await;
    e.shutdown().await;
}

#[derive(Default)]
struct Recorder(std::sync::Mutex<Vec<&'static str>>);
impl core_api::power::PowerActions for Recorder {
    fn sleep(&self) {
        self.0.lock().unwrap().push("sleep");
    }
    fn shutdown(&self) {
        self.0.lock().unwrap().push("shutdown");
    }
}

#[tokio::test]
async fn sleep_and_shutdown_actions_are_performed_once_and_quit_is_left_to_the_host() {
    for (action, want) in [
        (AfterQueue::Sleep, vec!["sleep"]),
        (AfterQueue::Shutdown, vec!["shutdown"]),
        (AfterQueue::Quit, vec![]),
        (AfterQueue::Nothing, vec![]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let s = TestServer::start(Config::new(MB)).await;
        let power = Arc::new(Recorder::default());
        let e = Engine::start(EngineConfig {
            power: power.clone(),
            ..cfg()
        })
        .unwrap();
        e.send(Command::SetAfterQueue { action }).unwrap();
        let mut ev = e.subscribe();
        add(&e, &s.url(), dir.path());
        until(&mut ev, |x| matches!(x.kind, EventKind::Completed { .. })).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(*power.0.lock().unwrap(), want, "{action:?}");
        e.shutdown().await;
    }
}

#[tokio::test]
async fn power_actions_wait_until_every_queued_task_is_done() {
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(2 * MB).shared_throttle(2 * MB)).await;
    let power = Arc::new(Recorder::default());
    let e = Engine::start(EngineConfig {
        max_concurrent: 1,
        power: power.clone(),
        ..cfg()
    })
    .unwrap();
    e.send(Command::SetAfterQueue {
        action: AfterQueue::Shutdown,
    })
    .unwrap();
    let mut ev = e.subscribe();
    for n in 0..2 {
        let sub = dir.path().join(n.to_string());
        std::fs::create_dir(&sub).unwrap();
        add(&e, &s.url(), &sub);
    }
    let mut completed = 0;
    until(&mut ev, |x| {
        if matches!(x.kind, EventKind::Completed { .. }) {
            completed += 1;
            if completed == 1 {
                assert!(power.0.lock().unwrap().is_empty(), "one task still queued");
            }
        }
        completed == 2
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(*power.0.lock().unwrap(), vec!["shutdown"]);
    e.shutdown().await;
}
