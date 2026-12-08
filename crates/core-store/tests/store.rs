//! Store behaviour (issue #17).

use core_store::{migrate_to, HostRule, NewTask, Segment, Store, SCHEMA_VERSION};
use core_types::{Priority, TaskId, TaskState};
use rusqlite::Connection;

fn task(url: &str) -> NewTask {
    NewTask::new(url, "C:/dl")
}

// ---- migrations ----

#[test]
fn empty_database_migrates_to_latest() {
    let s = Store::open_memory().unwrap();
    assert_eq!(s.version().unwrap(), SCHEMA_VERSION);
}

#[test]
fn every_older_version_upgrades_and_keeps_its_data() {
    for from in 1..SCHEMA_VERSION {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate_to(&mut conn, from).unwrap();
        // data written by an old build
        conn.execute(
            "INSERT INTO tasks (url, dest_dir, state, created_at) VALUES ('http://a/f', 'd', 'paused', 5)",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO settings VALUES ('k', 'v')", [])
            .unwrap();
        let s = Store::from_connection(conn).unwrap();
        assert_eq!(s.version().unwrap(), SCHEMA_VERSION, "from v{from}");
        let t = s.task(TaskId(1)).unwrap();
        assert_eq!((t.state, t.created_at), (TaskState::Paused, 5));
        assert_eq!(t.priority, Priority::Normal, "new columns get defaults");
        assert_eq!(s.setting("k").unwrap().as_deref(), Some("v"));
    }
}

#[test]
fn database_from_the_future_is_refused() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(&format!("PRAGMA user_version = {}", SCHEMA_VERSION + 1))
        .unwrap();
    let r = Store::from_connection(conn);
    assert!(matches!(r, Err(core_store::Error::TooNew { .. })));
}

#[test]
fn failed_migration_step_leaves_the_old_version_intact() {
    let mut conn = Connection::open_in_memory().unwrap();
    migrate_to(&mut conn, 1).unwrap();
    // a stray table makes the v2 CREATE INDEX collide, so the whole step must roll back
    conn.execute_batch("CREATE INDEX tasks_state ON tasks(state)")
        .unwrap();
    assert!(migrate_to(&mut conn, SCHEMA_VERSION).is_err());
    let v: u32 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, 1);
    let cols: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('tasks')")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(
        !cols.contains(&"priority".to_string()),
        "ALTERs rolled back: {cols:?}"
    );
}

// ---- tasks ----

#[test]
fn tasks_round_trip_and_keep_queue_order() {
    let mut s = Store::open_memory().unwrap();
    let a = s.add_task(&task("http://h/a"), 10).unwrap();
    let b = s.add_task(&task("http://h/b"), 11).unwrap();
    let c = s.add_task(&task("http://h/c"), 12).unwrap();
    let ids: Vec<_> = s.tasks().unwrap().iter().map(|t| t.id).collect();
    assert_eq!(ids, [a, b, c]);
    s.reorder(&[c, a]).unwrap();
    let ids: Vec<_> = s.tasks().unwrap().iter().map(|t| t.id).collect();
    assert_eq!(ids, [c, a, b]);

    s.set_state(a, TaskState::Completed, None, 99).unwrap();
    s.set_progress(a, Some(1000), 1000).unwrap();
    let t = s.task(a).unwrap();
    assert_eq!(
        (t.state, t.finished_at, t.size, t.done),
        (TaskState::Completed, Some(99), Some(1000), 1000)
    );
    assert!(matches!(
        s.task(TaskId(77)),
        Err(core_store::Error::NoTask(_))
    ));
}

#[test]
fn urls_never_keep_secrets() {
    let mut s = Store::open_memory().unwrap();
    let id = s
        .add_task(
            &task("https://user:hunter2@cdn.example/f.bin?token=SECRET&id=5"),
            1,
        )
        .unwrap();
    let t = s.task(id).unwrap();
    assert!(
        !t.url.contains("hunter2") && !t.url.contains("SECRET"),
        "{}",
        t.url
    );
    assert!(t.url.contains("id=5"));
    assert!(t.url_redacted);
    let plain = s
        .add_task(&task("https://cdn.example/f.bin?id=5"), 1)
        .unwrap();
    assert!(!s.task(plain).unwrap().url_redacted);
}

// ---- segments ----

#[test]
fn segments_are_saved_whole_or_not_at_all() {
    let mut s = Store::open_memory().unwrap();
    let id = s.add_task(&task("http://h/a"), 1).unwrap();
    let old = [
        Segment {
            start: 0,
            end: 50,
            pos: 50,
        },
        Segment {
            start: 50,
            end: 100,
            pos: 70,
        },
    ];
    s.save_segments(id, &old).unwrap();
    assert_eq!(s.segments(id).unwrap(), old);

    // invalid set: rejected before touching anything
    let bad = [Segment {
        start: 0,
        end: 50,
        pos: 60,
    }];
    assert!(s.save_segments(id, &bad).is_err());
    assert_eq!(s.segments(id).unwrap(), old);

    // a failure half way through the write (duplicate key) rolls the delete back too
    let dup = [
        Segment {
            start: 0,
            end: 10,
            pos: 0,
        },
        Segment {
            start: 0,
            end: 20,
            pos: 0,
        },
    ];
    assert!(s.save_segments(id, &dup).is_err());
    assert_eq!(
        s.segments(id).unwrap(),
        old,
        "old set survives a failed write"
    );
}

#[test]
fn crash_in_the_middle_of_a_write_recovers_the_last_commit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cdm.db");
    let id;
    {
        let mut s = Store::open(&path).unwrap();
        id = s.add_task(&task("http://h/a"), 1).unwrap();
        s.save_segments(
            id,
            &[Segment {
                start: 0,
                end: 100,
                pos: 40,
            }],
        )
        .unwrap();
        // start a bigger write and "crash": the transaction is never committed
        let conn = s.connection_mut();
        let tx = conn.transaction().unwrap();
        tx.execute("DELETE FROM segments", []).unwrap();
        tx.execute("INSERT INTO segments VALUES (1, 0, 100, 99)", [])
            .unwrap();
        std::mem::forget(tx); // no commit, no rollback: as if the process died here
        std::mem::forget(s);
    }
    // a new process opens the same file
    let s = Store::open(&path).unwrap();
    assert_eq!(
        s.segments(id).unwrap(),
        [Segment {
            start: 0,
            end: 100,
            pos: 40
        }]
    );
}

#[test]
fn deleting_a_task_removes_its_segments() {
    let mut s = Store::open_memory().unwrap();
    let id = s.add_task(&task("http://h/a"), 1).unwrap();
    s.save_segments(
        id,
        &[Segment {
            start: 0,
            end: 10,
            pos: 0,
        }],
    )
    .unwrap();
    s.delete_task(id).unwrap();
    assert!(s.segments(id).unwrap().is_empty());
}

// ---- history ----

#[test]
fn history_cleanup_and_csv_export() {
    let mut s = Store::open_memory().unwrap();
    s.add_history(
        None,
        "http://h/old",
        Some("old.bin"),
        Some(1),
        "completed",
        100,
    )
    .unwrap();
    s.add_history(
        None,
        "https://h/new?token=SECRET&a=1",
        Some("=cmd|' /C calc'!A0"),
        Some(2),
        "failed",
        200,
    )
    .unwrap();
    s.add_history(
        None,
        "http://h/comma",
        Some("a,\"b\".bin"),
        None,
        "cancelled",
        300,
    )
    .unwrap();

    let csv = s.export_history_csv().unwrap();
    assert!(csv.starts_with("id,finished_at,outcome,filename,size,url\r\n"));
    assert!(!csv.contains("SECRET"), "secrets stay out of exports");
    assert!(
        csv.contains("'=cmd"),
        "formula cells are neutralised: {csv}"
    );
    assert!(
        csv.contains("\"a,\"\"b\"\".bin\""),
        "commas and quotes are escaped: {csv}"
    );
    let lines: Vec<_> = csv.trim_end().split("\r\n").collect();
    assert_eq!(lines.len(), 4);
    assert!(lines[1].contains("comma"), "newest first");

    assert_eq!(s.cleanup_history(250).unwrap(), 2);
    assert_eq!(s.history(10).unwrap().len(), 1);
    assert_eq!(s.clear_history().unwrap(), 1);
    assert!(s.history(10).unwrap().is_empty());
}

// ---- settings and host rules ----

#[test]
fn settings_and_host_rules() {
    let mut s = Store::open_memory().unwrap();
    assert_eq!(s.setting("max_concurrent").unwrap(), None);
    s.set_setting("max_concurrent", "3").unwrap();
    s.set_setting("max_concurrent", "5").unwrap();
    assert_eq!(s.setting("max_concurrent").unwrap().as_deref(), Some("5"));

    let rule = HostRule {
        host: "Example.COM".into(),
        max_connections: Some(2),
        user_agent: None,
        referer: Some("https://example.com/".into()),
    };
    s.set_host_rule(&rule).unwrap();
    let got = s.host_rule("example.com").unwrap().unwrap();
    assert_eq!(
        (got.max_connections, got.referer.as_deref()),
        (Some(2), Some("https://example.com/"))
    );
    s.set_host_rule(&HostRule {
        max_connections: Some(4),
        ..rule
    })
    .unwrap();
    assert_eq!(
        s.host_rule("EXAMPLE.com").unwrap().unwrap().max_connections,
        Some(4)
    );
    s.remove_host_rule("example.com").unwrap();
    assert!(s.host_rule("example.com").unwrap().is_none());
}

#[test]
fn data_survives_reopening_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cdm.db");
    let id = {
        let mut s = Store::open(&path).unwrap();
        let id = s.add_task(&task("http://h/a"), 1).unwrap();
        s.set_priority(id, Priority::High).unwrap();
        id
    };
    let s = Store::open(&path).unwrap();
    assert_eq!(s.task(id).unwrap().priority, Priority::High);
}
