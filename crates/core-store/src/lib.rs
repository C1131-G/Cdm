//! SQLite store: tasks, segments, history, settings, host rules (issue #17).
//!
//! Secrets policy (threat T21): cookies, auth headers and token-bearing URLs are never written
//! here. URLs are stored through `redact_url`, so a link whose query carried a token comes back
//! with `***` and `url_redacted = true`; the engine then asks for a fresh link instead of
//! resuming from it. Nothing is encrypted because nothing secret is kept.

use core_http::net::redact_url;
use core_types::{Priority, TaskId, TaskState};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

/// Crate name, used by the smoke test.
pub const CRATE: &str = "core-store";

/// Store failures.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// SQLite said no.
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    /// The database was written by a newer version of the app.
    #[error("database schema {found} is newer than this build supports ({supported})")]
    TooNew {
        /// Version in the file.
        found: u32,
        /// Newest version this build understands.
        supported: u32,
    },
    /// No such task.
    #[error("no task {0}")]
    NoTask(TaskId),
    /// Segments do not describe a valid set of ranges.
    #[error("bad segments: {0}")]
    BadSegments(&'static str),
}

type Result<T> = std::result::Result<T, Error>;

/// One schema change. Index `i` upgrades version `i` to `i + 1`.
const MIGRATIONS: &[&str] = &[
    // v1
    "CREATE TABLE tasks (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        url TEXT NOT NULL,
        url_redacted INTEGER NOT NULL DEFAULT 0,
        dest_dir TEXT NOT NULL,
        filename TEXT,
        category TEXT NOT NULL DEFAULT 'general',
        state TEXT NOT NULL,
        error TEXT,
        size INTEGER,
        done INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL,
        finished_at INTEGER
     );
     CREATE TABLE segments (
        task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
        start INTEGER NOT NULL,
        end INTEGER NOT NULL,
        pos INTEGER NOT NULL,
        PRIMARY KEY (task_id, start)
     );
     CREATE TABLE history (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        task_id INTEGER,
        url TEXT NOT NULL,
        filename TEXT,
        size INTEGER,
        outcome TEXT NOT NULL,
        finished_at INTEGER NOT NULL
     );
     CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
     CREATE TABLE host_rules (
        host TEXT PRIMARY KEY,
        max_connections INTEGER,
        user_agent TEXT,
        referer TEXT
     );",
    // v2: queue order, priority and per-task limits
    "ALTER TABLE tasks ADD COLUMN priority INTEGER NOT NULL DEFAULT 1;
     ALTER TABLE tasks ADD COLUMN queue_pos INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE tasks ADD COLUMN limit_bps INTEGER;
     ALTER TABLE tasks ADD COLUMN connections INTEGER;
     UPDATE tasks SET queue_pos = id;
     CREATE INDEX tasks_state ON tasks(state);",
];

/// Newest schema version this build writes.
pub const SCHEMA_VERSION: u32 = MIGRATIONS.len() as u32;

/// A download to add.
#[derive(Debug, Clone)]
pub struct NewTask {
    /// Source URL (secrets are removed before it is stored).
    pub url: String,
    /// Destination folder.
    pub dest_dir: String,
    /// Chosen file name, if any.
    pub filename: Option<String>,
    /// Category label.
    pub category: String,
    /// Queue priority.
    pub priority: Priority,
    /// Per-task connection count override.
    pub connections: Option<u32>,
    /// Per-task speed limit in bytes per second.
    pub limit_bps: Option<u64>,
}

impl NewTask {
    /// A task with defaults for everything but the URL and folder.
    pub fn new(url: impl Into<String>, dest_dir: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            dest_dir: dest_dir.into(),
            filename: None,
            category: "general".into(),
            priority: Priority::Normal,
            connections: None,
            limit_bps: None,
        }
    }
}

/// A task as stored.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskRow {
    /// Id.
    pub id: TaskId,
    /// Redacted URL.
    pub url: String,
    /// True when the stored URL lost a secret and cannot be used to resume.
    pub url_redacted: bool,
    /// Destination folder.
    pub dest_dir: String,
    /// File name once known.
    pub filename: Option<String>,
    /// Category label.
    pub category: String,
    /// State.
    pub state: TaskState,
    /// Last error text.
    pub error: Option<String>,
    /// Total size if known.
    pub size: Option<u64>,
    /// Bytes done.
    pub done: u64,
    /// Priority.
    pub priority: Priority,
    /// Position in the queue (lower first).
    pub queue_pos: i64,
    /// Speed limit.
    pub limit_bps: Option<u64>,
    /// Connection override.
    pub connections: Option<u32>,
    /// Creation time, seconds since the Unix epoch.
    pub created_at: i64,
    /// Finish time, seconds since the Unix epoch.
    pub finished_at: Option<i64>,
}

/// A byte range of a task and how far it got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    /// First byte.
    pub start: u64,
    /// One past the last byte.
    pub end: u64,
    /// Next byte to fetch.
    pub pos: u64,
}

/// One finished (or failed) download, kept after the task is removed.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryEntry {
    /// Row id.
    pub id: i64,
    /// Task it came from.
    pub task_id: Option<TaskId>,
    /// Redacted URL.
    pub url: String,
    /// File name.
    pub filename: Option<String>,
    /// Size in bytes.
    pub size: Option<u64>,
    /// `completed`, `failed` or `cancelled`.
    pub outcome: String,
    /// Seconds since the Unix epoch.
    pub finished_at: i64,
}

/// Per-site overrides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostRule {
    /// Host name the rule applies to.
    pub host: String,
    /// Connection cap for this host.
    pub max_connections: Option<u32>,
    /// User-Agent to send.
    pub user_agent: Option<String>,
    /// Referer to send.
    pub referer: Option<String>,
}

/// The database.
pub struct Store {
    conn: Connection,
}

/// Bring `conn` up to `target` (for tests: stop part-way). Returns the new version.
pub fn migrate_to(conn: &mut Connection, target: u32) -> Result<u32> {
    let current: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if current > SCHEMA_VERSION {
        return Err(Error::TooNew {
            found: current,
            supported: SCHEMA_VERSION,
        });
    }
    for v in current..target.min(SCHEMA_VERSION) {
        // each step and its version bump commit together, so a crash never half-migrates
        let tx = conn.transaction()?;
        tx.execute_batch(MIGRATIONS[v as usize])?;
        tx.execute_batch(&format!("PRAGMA user_version = {}", v + 1))?;
        tx.commit()?;
    }
    Ok(current.max(target.min(SCHEMA_VERSION)))
}

fn redact(url: &str) -> (String, bool) {
    match url::Url::parse(url) {
        Ok(u) => {
            let r = redact_url(&u);
            // Lost user info or a hidden query value: this URL alone cannot resume the task.
            let lost = !u.username().is_empty() || u.password().is_some() || r.contains("***");
            (r, lost)
        }
        Err(_) => ("invalid-url".into(), true),
    }
}

fn row_to_task(r: &rusqlite::Row<'_>) -> rusqlite::Result<TaskRow> {
    let state: String = r.get("state")?;
    Ok(TaskRow {
        id: TaskId(r.get::<_, i64>("id")? as u64),
        url: r.get("url")?,
        url_redacted: r.get::<_, i64>("url_redacted")? != 0,
        dest_dir: r.get("dest_dir")?,
        filename: r.get("filename")?,
        category: r.get("category")?,
        state: TaskState::parse(&state).unwrap_or(TaskState::Failed),
        error: r.get("error")?,
        size: r.get::<_, Option<i64>>("size")?.map(|v| v as u64),
        done: r.get::<_, i64>("done")? as u64,
        priority: Priority::from_i64(r.get("priority")?),
        queue_pos: r.get("queue_pos")?,
        limit_bps: r.get::<_, Option<i64>>("limit_bps")?.map(|v| v as u64),
        connections: r.get::<_, Option<i64>>("connections")?.map(|v| v as u32),
        created_at: r.get("created_at")?,
        finished_at: r.get("finished_at")?,
    })
}

impl Store {
    /// Open (creating and migrating) the database file at `path`.
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    /// A private in-memory database.
    pub fn open_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    /// Use an existing connection (tests that stage an old schema).
    pub fn from_connection(conn: Connection) -> Result<Self> {
        Self::init(conn)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;",
        )?;
        migrate_to(&mut conn, SCHEMA_VERSION)?;
        Ok(Self { conn })
    }

    /// Schema version of the open database.
    pub fn version(&self) -> Result<u32> {
        Ok(self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?)
    }

    /// Raw connection for tests that inject faults.
    pub fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    // ---- tasks ----

    /// Add a task in the `queued` state, at the end of the queue.
    pub fn add_task(&mut self, t: &NewTask, now: i64) -> Result<TaskId> {
        let (url, redacted) = redact(&t.url);
        let tx = self.conn.transaction()?;
        let next: i64 = tx.query_row(
            "SELECT COALESCE(MAX(queue_pos), 0) + 1 FROM tasks",
            [],
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO tasks (url, url_redacted, dest_dir, filename, category, state, created_at,
                                priority, queue_pos, limit_bps, connections)
             VALUES (?1, ?2, ?3, ?4, ?5, 'queued', ?6, ?7, ?8, ?9, ?10)",
            params![
                url,
                redacted,
                t.dest_dir,
                t.filename,
                t.category,
                now,
                t.priority.as_i64(),
                next,
                t.limit_bps.map(|v| v as i64),
                t.connections.map(|v| v as i64)
            ],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(TaskId(id as u64))
    }

    /// One task.
    pub fn task(&self, id: TaskId) -> Result<TaskRow> {
        self.conn
            .query_row(
                "SELECT * FROM tasks WHERE id = ?1",
                [id.0 as i64],
                row_to_task,
            )
            .optional()?
            .ok_or(Error::NoTask(id))
    }

    /// Every task in queue order.
    pub fn tasks(&self) -> Result<Vec<TaskRow>> {
        let mut st = self
            .conn
            .prepare("SELECT * FROM tasks ORDER BY queue_pos, id")?;
        let rows = st.query_map([], row_to_task)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Change state (and error text), stamping the finish time for terminal states.
    pub fn set_state(
        &mut self,
        id: TaskId,
        state: TaskState,
        error: Option<&str>,
        now: i64,
    ) -> Result<()> {
        let finished = state.is_finished().then_some(now);
        let n = self.conn.execute(
            "UPDATE tasks SET state = ?2, error = ?3, finished_at = ?4 WHERE id = ?1",
            params![id.0 as i64, state.as_str(), error, finished],
        )?;
        if n == 0 {
            return Err(Error::NoTask(id));
        }
        Ok(())
    }

    /// Record size and progress.
    pub fn set_progress(&mut self, id: TaskId, size: Option<u64>, done: u64) -> Result<()> {
        self.conn.execute(
            "UPDATE tasks SET size = COALESCE(?2, size), done = ?3 WHERE id = ?1",
            params![id.0 as i64, size.map(|v| v as i64), done as i64],
        )?;
        Ok(())
    }

    /// Record the file name once the engine knows it.
    pub fn set_filename(&mut self, id: TaskId, name: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE tasks SET filename = ?2 WHERE id = ?1",
            params![id.0 as i64, name],
        )?;
        Ok(())
    }

    /// Replace the task's URL (a refreshed link). Secrets are removed as in `add_task`.
    pub fn set_url(&mut self, id: TaskId, url: &str) -> Result<()> {
        let (url, redacted) = redact(url);
        self.conn.execute(
            "UPDATE tasks SET url = ?2, url_redacted = ?3 WHERE id = ?1",
            params![id.0 as i64, url, redacted],
        )?;
        Ok(())
    }

    /// Change priority.
    pub fn set_priority(&mut self, id: TaskId, p: Priority) -> Result<()> {
        self.conn.execute(
            "UPDATE tasks SET priority = ?2 WHERE id = ?1",
            params![id.0 as i64, p.as_i64()],
        )?;
        Ok(())
    }

    /// Change per-task limits.
    pub fn set_limits(
        &mut self,
        id: TaskId,
        limit_bps: Option<u64>,
        connections: Option<u32>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE tasks SET limit_bps = ?2, connections = ?3 WHERE id = ?1",
            params![
                id.0 as i64,
                limit_bps.map(|v| v as i64),
                connections.map(|v| v as i64)
            ],
        )?;
        Ok(())
    }

    /// Put the listed tasks first, in that order; the rest follow in their old order.
    pub fn reorder(&mut self, order: &[TaskId]) -> Result<()> {
        let tx = self.conn.transaction()?;
        let mut rest: Vec<i64> = {
            let mut st = tx.prepare("SELECT id FROM tasks ORDER BY queue_pos, id")?;
            let ids = st.query_map([], |r| r.get::<_, i64>(0))?;
            ids.collect::<std::result::Result<_, _>>()?
        };
        rest.retain(|i| !order.iter().any(|o| o.0 as i64 == *i));
        let all = order.iter().map(|o| o.0 as i64).chain(rest);
        for (pos, id) in all.enumerate() {
            tx.execute(
                "UPDATE tasks SET queue_pos = ?2 WHERE id = ?1",
                params![id, pos as i64 + 1],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Delete a task and its segments.
    pub fn delete_task(&mut self, id: TaskId) -> Result<()> {
        self.conn
            .execute("DELETE FROM tasks WHERE id = ?1", [id.0 as i64])?;
        Ok(())
    }

    // ---- segments ----

    /// Replace a task's segments atomically: either all of the new set is stored or none is.
    pub fn save_segments(&mut self, id: TaskId, segs: &[Segment]) -> Result<()> {
        for s in segs {
            if s.start >= s.end || s.pos < s.start || s.pos > s.end {
                return Err(Error::BadSegments("position outside its range"));
            }
        }
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM segments WHERE task_id = ?1", [id.0 as i64])?;
        for s in segs {
            tx.execute(
                "INSERT INTO segments (task_id, start, end, pos) VALUES (?1, ?2, ?3, ?4)",
                params![id.0 as i64, s.start as i64, s.end as i64, s.pos as i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// A task's segments in byte order.
    pub fn segments(&self, id: TaskId) -> Result<Vec<Segment>> {
        let mut st = self
            .conn
            .prepare("SELECT start, end, pos FROM segments WHERE task_id = ?1 ORDER BY start")?;
        let rows = st.query_map([id.0 as i64], |r| {
            Ok(Segment {
                start: r.get::<_, i64>(0)? as u64,
                end: r.get::<_, i64>(1)? as u64,
                pos: r.get::<_, i64>(2)? as u64,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // ---- history ----

    /// Append a history row. The URL is redacted again here so no caller can leak a secret.
    pub fn add_history(
        &mut self,
        task: Option<TaskId>,
        url: &str,
        filename: Option<&str>,
        size: Option<u64>,
        outcome: &str,
        now: i64,
    ) -> Result<()> {
        let (url, _) = redact(url);
        self.conn.execute(
            "INSERT INTO history (task_id, url, filename, size, outcome, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                task.map(|t| t.0 as i64),
                url,
                filename,
                size.map(|v| v as i64),
                outcome,
                now
            ],
        )?;
        Ok(())
    }

    /// Newest first.
    pub fn history(&self, limit: usize) -> Result<Vec<HistoryEntry>> {
        let mut st = self.conn.prepare(
            "SELECT id, task_id, url, filename, size, outcome, finished_at
             FROM history ORDER BY finished_at DESC, id DESC LIMIT ?1",
        )?;
        let rows = st.query_map([limit as i64], |r| {
            Ok(HistoryEntry {
                id: r.get(0)?,
                task_id: r.get::<_, Option<i64>>(1)?.map(|v| TaskId(v as u64)),
                url: r.get(2)?,
                filename: r.get(3)?,
                size: r.get::<_, Option<i64>>(4)?.map(|v| v as u64),
                outcome: r.get(5)?,
                finished_at: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Delete history older than `before` (seconds since the epoch). Returns rows removed.
    pub fn cleanup_history(&mut self, before: i64) -> Result<usize> {
        Ok(self
            .conn
            .execute("DELETE FROM history WHERE finished_at < ?1", [before])?)
    }

    /// Delete all history. Returns rows removed.
    pub fn clear_history(&mut self) -> Result<usize> {
        Ok(self.conn.execute("DELETE FROM history", [])?)
    }

    /// History as CSV (header, then newest first). Cells that a spreadsheet would run as a
    /// formula get a leading apostrophe; URLs were redacted when stored.
    pub fn export_history_csv(&self) -> Result<String> {
        let mut out = String::from("id,finished_at,outcome,filename,size,url\r\n");
        for h in self.history(usize::MAX >> 1)? {
            let cells = [
                h.id.to_string(),
                h.finished_at.to_string(),
                h.outcome,
                h.filename.unwrap_or_default(),
                h.size.map(|s| s.to_string()).unwrap_or_default(),
                h.url,
            ];
            let line: Vec<String> = cells.iter().map(|c| csv_cell(c)).collect();
            out.push_str(&line.join(","));
            out.push_str("\r\n");
        }
        Ok(out)
    }

    // ---- settings ----

    /// Read a setting.
    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    /// Write a setting.
    pub fn set_setting(&mut self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    // ---- host rules ----

    /// Create or replace the rule for a host.
    pub fn set_host_rule(&mut self, rule: &HostRule) -> Result<()> {
        self.conn.execute(
            "INSERT INTO host_rules (host, max_connections, user_agent, referer)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(host) DO UPDATE SET max_connections = excluded.max_connections,
                user_agent = excluded.user_agent, referer = excluded.referer",
            params![
                rule.host.to_ascii_lowercase(),
                rule.max_connections.map(|v| v as i64),
                rule.user_agent,
                rule.referer
            ],
        )?;
        Ok(())
    }

    /// The rule for a host, if any.
    pub fn host_rule(&self, host: &str) -> Result<Option<HostRule>> {
        Ok(self
            .conn
            .query_row(
                "SELECT host, max_connections, user_agent, referer FROM host_rules WHERE host = ?1",
                [host.to_ascii_lowercase()],
                |r| {
                    Ok(HostRule {
                        host: r.get(0)?,
                        max_connections: r.get::<_, Option<i64>>(1)?.map(|v| v as u32),
                        user_agent: r.get(2)?,
                        referer: r.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    /// Remove a host's rule.
    pub fn remove_host_rule(&mut self, host: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM host_rules WHERE host = ?1",
            [host.to_ascii_lowercase()],
        )?;
        Ok(())
    }
}

fn csv_cell(raw: &str) -> String {
    let mut s = raw.to_string();
    if s.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        s.insert(0, '\'');
    }
    if s.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn crate_name_is_set() {
        assert_eq!(super::CRATE, "core-store");
    }
}
