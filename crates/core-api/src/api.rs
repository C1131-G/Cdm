//! The wire contract: versioned requests, replies and events. Plain data, serde-friendly, no UI.

use core_torrent::TorrentInfo;
use core_types::{AfterQueue, Priority, TaskId, TaskState};
use serde::{Deserialize, Serialize};

/// Version of this contract. A request carrying any other value is refused.
pub const API_VERSION: u32 = 1;

/// Versioned torrent command envelope, handled by the same core engine boundary.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TorrentRequest {
    pub version: u32,
    pub command: TorrentCommand,
}

impl TorrentRequest {
    pub fn new(command: TorrentCommand) -> Self {
        Self {
            version: API_VERSION,
            command,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TorrentSourceSpec {
    Magnet { uri: String },
    Url { url: String },
    File { path: String },
    Bytes { data: Vec<u8> },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TorrentCommand {
    Add {
        source: TorrentSourceSpec,
        #[serde(default)]
        output_dir: Option<String>,
        #[serde(default)]
        only_files: Option<Vec<usize>>,
        #[serde(default)]
        overwrite: bool,
        #[serde(default)]
        download_limit_bps: Option<u32>,
        #[serde(default)]
        seed_ratio: Option<f64>,
        #[serde(default)]
        seed_for_secs: Option<u64>,
        #[serde(default)]
        initial_peers: Vec<String>,
    },
    SelectFiles {
        id: usize,
        files: Vec<usize>,
    },
    Pause {
        id: usize,
    },
    Resume {
        id: usize,
    },
    Remove {
        id: usize,
        #[serde(default)]
        delete_files: bool,
    },
    List,
    Get {
        id: usize,
    },
    SetSharedLimits {
        download_bps: Option<u32>,
        upload_bps: Option<u32>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TorrentReply {
    Added { torrent: TorrentInfo },
    Torrent { torrent: TorrentInfo },
    Torrents { torrents: Vec<TorrentInfo> },
    Ok,
}

/// A command and the contract version the caller was written against.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    /// Must equal [`API_VERSION`].
    pub version: u32,
    /// What to do.
    pub command: Command,
}

impl Request {
    /// Wrap a command with the current version.
    pub fn new(command: Command) -> Self {
        Self {
            version: API_VERSION,
            command,
        }
    }
}

/// Add a download. Cookies and headers live in memory only and never reach the database.
#[derive(Clone, Serialize, Deserialize)]
pub struct AddRequest {
    /// Where to download from.
    pub url: String,
    /// Folder for the finished file.
    pub dest_dir: String,
    /// File name override.
    #[serde(default)]
    pub filename: Option<String>,
    /// Category label.
    #[serde(default)]
    pub category: Option<String>,
    /// Queue priority.
    #[serde(default)]
    pub priority: Option<Priority>,
    /// Add without starting.
    #[serde(default)]
    pub paused: bool,
    /// Connection count for this task.
    #[serde(default)]
    pub connections: Option<u32>,
    /// Speed limit for this task, bytes per second.
    #[serde(default)]
    pub limit_bps: Option<u64>,
    /// Extra request headers (secret).
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    /// Cookie header (secret).
    #[serde(default)]
    pub cookie: Option<String>,
    /// Referer header (secret and memory-only).
    #[serde(default)]
    pub referer: Option<String>,
}

impl AddRequest {
    /// Just a URL and a folder.
    pub fn new(url: impl Into<String>, dest_dir: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            dest_dir: dest_dir.into(),
            filename: None,
            category: None,
            priority: None,
            paused: false,
            connections: None,
            limit_bps: None,
            headers: Vec::new(),
            cookie: None,
            referer: None,
        }
    }
}

impl std::fmt::Debug for AddRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AddRequest")
            .field("url", &"<hidden>")
            .field("dest_dir", &self.dest_dir)
            .field("filename", &self.filename)
            .field(
                "headers",
                &self.headers.iter().map(|h| &h.0).collect::<Vec<_>>(),
            )
            .field("cookie", &self.cookie.as_ref().map(|_| "***"))
            .field("referer", &self.referer.as_ref().map(|_| "***"))
            .finish_non_exhaustive()
    }
}

/// A recurring allowed window, as text so it travels over JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowSpec {
    /// Days the window starts on, Monday first.
    pub days: [bool; 7],
    /// `HH:MM` local start.
    pub start: String,
    /// `HH:MM` local end; earlier than start means past midnight.
    pub end: String,
}

/// Download schedule: windows in an IANA time zone such as `Europe/London`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleSpec {
    /// IANA zone name.
    pub timezone: String,
    /// Allowed windows.
    pub windows: Vec<WindowSpec>,
}

/// What to ask the engine.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
    /// Add a download.
    Add(AddRequest),
    /// Stop a task and keep its partial data.
    Pause {
        /// Task.
        id: TaskId,
    },
    /// Queue a paused or failed task again, optionally with a fresh link.
    Resume {
        /// Task.
        id: TaskId,
        /// Replacement URL (needed when the stored one lost a secret).
        #[serde(default)]
        url: Option<String>,
    },
    /// Remove a task.
    Cancel {
        /// Task.
        id: TaskId,
        /// Also delete the partial file.
        #[serde(default)]
        delete_files: bool,
    },
    /// Set the speed limit and connection count of one task, or the global limit when `id` is absent.
    SetLimits {
        /// Task, or `None` for the global limit.
        #[serde(default)]
        id: Option<TaskId>,
        /// Bytes per second; `None` is unlimited.
        #[serde(default)]
        limit_bps: Option<u64>,
        /// Connection count (tasks only).
        #[serde(default)]
        connections: Option<u32>,
    },
    /// Change a task's priority.
    SetPriority {
        /// Task.
        id: TaskId,
        /// New priority.
        priority: Priority,
    },
    /// Move a task to a queue position.
    MoveTo {
        /// Task.
        id: TaskId,
        /// Zero-based position.
        index: usize,
    },
    /// Most downloads at once.
    SetMaxConcurrent {
        /// At least 1.
        count: usize,
    },
    /// Allowed windows, or `None` for always.
    SetSchedule {
        /// The schedule.
        schedule: Option<ScheduleSpec>,
    },
    /// What to do when the queue runs dry.
    SetAfterQueue {
        /// Action.
        action: AfterQueue,
    },
    /// Read state. The only way to get a snapshot; changes arrive as events.
    Query {
        /// What to read.
        query: Query,
    },
}

/// Read-only questions.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Query {
    /// All tasks in queue order.
    Tasks,
    /// One task.
    Task {
        /// Task.
        id: TaskId,
    },
    /// Newest history first.
    History {
        /// Most rows.
        limit: usize,
    },
    /// Byte ranges of a task.
    Segments {
        /// Task.
        id: TaskId,
    },
}

/// A task as the outside world sees it. The URL never contains secrets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskInfo {
    /// Id.
    pub id: TaskId,
    /// Redacted URL.
    pub url: String,
    /// File name once known.
    pub filename: Option<String>,
    /// Destination folder.
    pub dest_dir: String,
    /// State.
    pub state: TaskState,
    /// Error text for failed tasks.
    pub error: Option<String>,
    /// Total bytes if known.
    pub size: Option<u64>,
    /// Bytes done.
    pub done: u64,
    /// Priority.
    pub priority: Priority,
    /// Per-task speed limit.
    pub limit_bps: Option<u64>,
    /// Per-task connection count.
    pub connections: Option<u32>,
    /// Creation time, Unix seconds.
    pub created_at: i64,
}

/// One byte range of a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentInfo {
    /// First byte.
    pub start: u64,
    /// One past the last byte.
    pub end: u64,
    /// Next byte to fetch.
    pub pos: u64,
}

/// A finished download kept in history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryInfo {
    /// Task it came from.
    pub task_id: Option<TaskId>,
    /// Redacted URL.
    pub url: String,
    /// File name.
    pub filename: Option<String>,
    /// Size.
    pub size: Option<u64>,
    /// `completed`, `failed` or `cancelled`.
    pub outcome: String,
    /// Unix seconds.
    pub finished_at: i64,
}

/// Answer to a command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    /// Done.
    Ok,
    /// A task was added.
    Added {
        /// Its id.
        id: TaskId,
    },
    /// All tasks.
    Tasks {
        /// Rows.
        tasks: Vec<TaskInfo>,
    },
    /// One task.
    Task {
        /// Row.
        task: TaskInfo,
    },
    /// History rows.
    History {
        /// Rows.
        entries: Vec<HistoryInfo>,
    },
    /// Ranges.
    Segments {
        /// Rows.
        segments: Vec<SegmentInfo>,
    },
}

/// Why a command was refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ApiError {
    /// The caller speaks a different contract version.
    #[error("API version mismatch: engine speaks {expected}, request was {got}")]
    VersionMismatch {
        /// What the engine speaks.
        expected: u32,
        /// What the request carried.
        got: u32,
    },
    /// No such task.
    #[error("no task {0}")]
    NoSuchTask(TaskId),
    /// The task cannot do that right now.
    #[error("{0}")]
    InvalidState(String),
    /// Bad input.
    #[error("{0}")]
    InvalidArgument(String),
    /// The database failed.
    #[error("store error: {0}")]
    Store(String),
}

/// Something that happened. `seq` rises by one for each event the engine emits, so a consumer
/// can detect gaps and replay order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Position in the engine's event order, starting at 1.
    pub seq: u64,
    /// Unix seconds.
    pub at: i64,
    /// What happened.
    pub kind: EventKind,
}

/// The kinds of event. Updating a screen from anything else is a bug.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EventKind {
    /// A task was added.
    Added {
        /// The new task.
        task: TaskInfo,
    },
    /// A task changed state.
    StateChanged {
        /// Task.
        id: TaskId,
        /// New state.
        state: TaskState,
        /// Error text when failed (or a note when paused for a reason).
        error: Option<String>,
    },
    /// Periodic progress of a running task.
    Progress {
        /// Task.
        id: TaskId,
        /// Bytes done.
        done: u64,
        /// Total if known.
        total: Option<u64>,
        /// Bytes per second.
        rate: f64,
        /// Connections in use.
        connections: usize,
    },
    /// A task's file name became known.
    Named {
        /// Task.
        id: TaskId,
        /// File name.
        filename: String,
    },
    /// A task finished and its file is in place.
    Completed {
        /// Task.
        id: TaskId,
        /// Final path.
        path: String,
    },
    /// A task was removed.
    Removed {
        /// Task.
        id: TaskId,
    },
    /// Settings changed (concurrency, schedule, limits).
    SettingsChanged,
    /// The queue ran dry after finishing work; the host should perform `action`.
    QueueEmpty {
        /// Requested action.
        action: AfterQueue,
    },
    /// A note for the task's log. Never contains secrets.
    Log {
        /// Task.
        id: TaskId,
        /// Text.
        message: String,
    },
}
