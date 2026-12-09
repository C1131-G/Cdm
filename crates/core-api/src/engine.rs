//! The engine: runs the queue, drives `core_http`, keeps `core_store` current, emits events.
//!
//! Every state change goes out as an [`Event`]; callers never poll. Commands and events share
//! one lock so events are emitted in the order the changes happened.

use crate::api::*;
use crate::power::{NoPower, PowerActions};
use crate::scheduler::{Clock, Plan, Schedule, Scheduler, SystemClock, Window};
use core_http::downloader::{download, Error as DownloadError, Event as DlEvent, Options, Outcome};
use core_http::limiter::{Limiter, Limits};
use core_http::net::Secret;
use core_http::state::{load as load_state, state_path};
use core_store::{HostRule, NewTask, Segment, Store, TaskRow};
use core_types::{AfterQueue, Priority, TaskId, TaskState};
use jiff::civil::Time;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, Notify};
use tokio_util::sync::CancellationToken;

/// How to build an engine.
#[derive(Clone)]
pub struct EngineConfig {
    /// Database file; `None` keeps everything in memory.
    pub store_path: Option<PathBuf>,
    /// Starting concurrency limit (a saved setting wins).
    pub max_concurrent: usize,
    /// Time source (fake in tests).
    pub clock: Arc<dyn Clock>,
    /// Template for every download's options.
    pub base: Options,
    /// How often the queue is re-evaluated even if nothing happened.
    pub tick: Duration,
    /// Performs the sleep and shutdown after-queue actions. Defaults to doing nothing.
    pub power: Arc<dyn PowerActions>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            store_path: None,
            max_concurrent: 3,
            clock: Arc::new(SystemClock),
            base: Options::default(),
            tick: Duration::from_millis(500),
            power: Arc::new(NoPower),
        }
    }
}

/// Receives events in order. The only way a front end learns what changed.
pub struct EventStream {
    rx: mpsc::UnboundedReceiver<Event>,
}

impl EventStream {
    /// Wait for the next event; `None` once the engine is gone.
    pub async fn recv(&mut self) -> Option<Event> {
        self.rx.recv().await
    }
    /// Next event if one is ready.
    pub fn try_recv(&mut self) -> Option<Event> {
        self.rx.try_recv().ok()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    Requeue,
    Pause,
    Cancel { delete: bool },
}

struct Running {
    cancel: CancellationToken,
    reason: Stop,
    limiter: Arc<Limiter>,
    last_db: Instant,
    last_segments: Instant,
}

/// What stays in memory only.
#[derive(Default, Clone)]
struct Secrets {
    url: String,
    headers: Vec<(String, String)>,
    cookie: Option<String>,
    referer: Option<String>,
}

struct State {
    store: Store,
    sched: Scheduler,
    running: HashMap<TaskId, Running>,
    handles: HashMap<TaskId, tokio::task::JoinHandle<()>>,
    secrets: HashMap<TaskId, Secrets>,
    paths: HashMap<TaskId, (PathBuf, PathBuf)>,
    global: Arc<Limiter>,
    subscribers: Vec<mpsc::UnboundedSender<Event>>,
}

struct Inner {
    cfg: EngineConfig,
    state: Mutex<State>,
    seq: AtomicU64,
    wake: Notify,
    closed: AtomicBool,
    shutdown: CancellationToken,
}

/// Handle to a running engine. Cheap to clone.
#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

fn info(r: &TaskRow) -> TaskInfo {
    TaskInfo {
        id: r.id,
        url: r.url.clone(),
        filename: r.filename.clone(),
        dest_dir: r.dest_dir.clone(),
        state: r.state,
        error: r.error.clone(),
        size: r.size,
        done: r.done,
        priority: r.priority,
        limit_bps: r.limit_bps,
        connections: r.connections,
        created_at: r.created_at,
    }
}

fn store_err(e: core_store::Error) -> ApiError {
    match e {
        core_store::Error::NoTask(id) => ApiError::NoSuchTask(id),
        e => ApiError::Store(e.to_string()),
    }
}

fn parse_time(s: &str) -> Result<Time, ApiError> {
    let bad = || ApiError::InvalidArgument(format!("bad time {s:?}, expected HH:MM"));
    let (h, m) = s.split_once(':').ok_or_else(bad)?;
    let (h, m): (i8, i8) = (h.parse().map_err(|_| bad())?, m.parse().map_err(|_| bad())?);
    Time::new(h, m, 0, 0).map_err(|_| bad())
}

fn build_schedule(spec: &ScheduleSpec) -> Result<Schedule, ApiError> {
    let tz = jiff::tz::TimeZone::get(&spec.timezone)
        .map_err(|_| ApiError::InvalidArgument(format!("unknown time zone {:?}", spec.timezone)))?;
    let windows = spec
        .windows
        .iter()
        .map(|w| {
            Ok(Window {
                days: w.days,
                start: parse_time(&w.start)?,
                end: parse_time(&w.end)?,
            })
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    Ok(Schedule { tz, windows })
}

impl Inner {
    fn now_secs(&self) -> i64 {
        self.cfg.clock.now().as_second()
    }

    fn emit(&self, st: &mut State, kind: EventKind) {
        let ev = Event {
            seq: self.seq.fetch_add(1, Ordering::SeqCst) + 1,
            at: self.now_secs(),
            kind,
        };
        st.subscribers.retain(|s| s.send(ev.clone()).is_ok());
    }

    fn set_state(&self, st: &mut State, id: TaskId, state: TaskState, error: Option<&str>) {
        if st
            .store
            .set_state(id, state, error, self.now_secs())
            .is_ok()
        {
            self.emit(
                st,
                EventKind::StateChanged {
                    id,
                    state,
                    error: error.map(str::to_string),
                },
            );
        }
    }

    fn task_info(st: &State, id: TaskId) -> Result<TaskInfo, ApiError> {
        st.store.task(id).map(|r| info(&r)).map_err(store_err)
    }

    // ---- scheduling ----

    fn schedule(self: &Arc<Self>) {
        let mut st = self.state.lock().unwrap();
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        let plan = st.sched.plan(self.cfg.clock.now());
        self.apply(&mut st, plan);
    }

    fn apply(self: &Arc<Self>, st: &mut State, plan: Plan) {
        for id in plan.stop {
            if let Some(r) = st.running.get_mut(&id) {
                r.reason = Stop::Requeue;
                r.cancel.cancel();
            }
        }
        for id in plan.start {
            if st.running.contains_key(&id) {
                // still winding down from a stop; try again once it has finished
                st.sched.set_paused(id, false);
                continue;
            }
            self.spawn(st, id);
        }
    }

    fn spawn(self: &Arc<Self>, st: &mut State, id: TaskId) {
        let Ok(row) = st.store.task(id) else {
            st.sched.remove(id);
            return;
        };
        let secrets = match st.secrets.get(&id) {
            Some(s) => s.clone(),
            None if !row.url_redacted => Secrets {
                url: row.url.clone(),
                ..Default::default()
            },
            None => {
                st.sched.set_paused(id, true);
                self.set_state(
                    st,
                    id,
                    TaskState::Paused,
                    Some("link needs refreshing: resume with a new URL"),
                );
                return;
            }
        };

        let mut o = self.cfg.base.clone();
        o.dest_dir = PathBuf::from(&row.dest_dir);
        o.filename = row.filename.clone();
        if let Some(n) = row.connections {
            o.connections = n.max(1) as usize;
            o.max_connections = o.max_connections.max(o.connections);
        }
        if let Ok(u) = url::Url::parse(&secrets.url) {
            if let Some(rule) = u
                .host_str()
                .and_then(|h| st.store.host_rule(h).ok().flatten())
            {
                apply_rule(&mut o, &rule);
            }
        }
        o.net.headers.extend(
            secrets
                .headers
                .iter()
                .map(|(k, v)| (k.clone(), Secret::new(v.clone()))),
        );
        if let Some(c) = &secrets.cookie {
            o.net.cookie = Some(Secret::new(c.clone()));
        }
        if secrets.referer.is_some() {
            o.net.referer.clone_from(&secrets.referer);
        }
        let limiter = Limiter::new(row.limit_bps);
        o.limits = Limits {
            task: Some(limiter.clone()),
            global: Some(st.global.clone()),
        };
        let cancel = CancellationToken::new();
        o.cancel = cancel.clone();
        let this = self.clone();
        o.events = Some(Arc::new(move |ev| this.on_download_event(id, ev)));

        st.running.insert(
            id,
            Running {
                cancel,
                reason: Stop::Requeue,
                limiter,
                last_db: Instant::now(),
                last_segments: Instant::now(),
            },
        );
        self.set_state(st, id, TaskState::Running, None);

        let this = self.clone();
        let url = secrets.url;
        let handle = tokio::spawn(async move {
            let result = download(&url, o).await;
            this.on_done(id, result);
        });
        st.handles.insert(id, handle);
    }

    fn on_download_event(self: &Arc<Self>, id: TaskId, ev: DlEvent) {
        let mut st = self.state.lock().unwrap();
        match ev {
            DlEvent::Started { target, part } => {
                if let Some(name) = target.file_name().map(|n| n.to_string_lossy().to_string()) {
                    if st.store.set_filename(id, &name).is_ok() {
                        self.emit(&mut st, EventKind::Named { id, filename: name });
                    }
                }
                st.paths.insert(id, (target, part));
            }
            DlEvent::Probed {
                size,
                resumed_bytes,
                ..
            } => {
                let _ = st.store.set_progress(id, size, resumed_bytes);
            }
            DlEvent::Progress {
                done,
                total,
                rate,
                connections,
            } => {
                let (save_db, save_seg) = match st.running.get_mut(&id) {
                    Some(r) => {
                        let db = r.last_db.elapsed() >= Duration::from_secs(1);
                        let seg = r.last_segments.elapsed() >= Duration::from_secs(2);
                        if db {
                            r.last_db = Instant::now();
                        }
                        if seg {
                            r.last_segments = Instant::now();
                        }
                        (db, seg)
                    }
                    None => (false, false),
                };
                if save_db {
                    let _ = st.store.set_progress(id, total, done);
                }
                if save_seg {
                    if let Some((_, part)) = st.paths.get(&id).cloned() {
                        if let Ok(s) = load_state(&state_path(&part)) {
                            let segs: Vec<Segment> = s
                                .ranges
                                .iter()
                                .map(|r| Segment {
                                    start: r.start,
                                    end: r.end,
                                    pos: r.pos,
                                })
                                .collect();
                            let _ = st.store.save_segments(id, &segs);
                        }
                    }
                }
                self.emit(
                    &mut st,
                    EventKind::Progress {
                        id,
                        done,
                        total,
                        rate,
                        connections,
                    },
                );
            }
            DlEvent::Log(message) => self.emit(&mut st, EventKind::Log { id, message }),
        }
    }

    fn on_done(self: &Arc<Self>, id: TaskId, result: Result<Outcome, DownloadError>) {
        let mut st = self.state.lock().unwrap();
        let reason = st
            .running
            .remove(&id)
            .map(|r| r.reason)
            .unwrap_or(Stop::Requeue);
        st.handles.remove(&id);
        let paths = st.paths.remove(&id);
        let url = st.store.task(id).map(|r| r.url).unwrap_or_default();

        match result {
            Ok(Outcome::Completed(sum)) => {
                let _ = st.store.set_progress(id, Some(sum.size), sum.size);
                let name = sum
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string());
                let _ = st.store.add_history(
                    Some(id),
                    &url,
                    name.as_deref(),
                    Some(sum.size),
                    "completed",
                    self.now_secs(),
                );
                let _ = st.store.save_segments(id, &[]);
                self.set_state(&mut st, id, TaskState::Completed, None);
                self.emit(
                    &mut st,
                    EventKind::Completed {
                        id,
                        path: sum.path.display().to_string(),
                    },
                );
                st.secrets.remove(&id);
                self.after_finish(&mut st, id, true);
            }
            Ok(Outcome::Paused) => match reason {
                Stop::Pause => self.set_state(&mut st, id, TaskState::Paused, None),
                Stop::Requeue => self.set_state(&mut st, id, TaskState::Queued, None),
                Stop::Cancel { delete } => {
                    if delete {
                        remove_partial(paths.as_ref());
                    }
                    self.remove_task(&mut st, id, &url);
                }
            },
            Ok(Outcome::Skipped) => {
                self.fail(
                    &mut st,
                    id,
                    &url,
                    "file already exists and the collision policy is skip",
                );
            }
            Err(e) => {
                let msg = e.to_string();
                self.fail(&mut st, id, &url, &msg);
            }
        }
        drop(st);
        self.wake.notify_one();
    }

    fn fail(&self, st: &mut State, id: TaskId, url: &str, msg: &str) {
        let name = st.store.task(id).ok().and_then(|r| r.filename);
        let _ = st.store.add_history(
            Some(id),
            url,
            name.as_deref(),
            None,
            "failed",
            self.now_secs(),
        );
        self.set_state(st, id, TaskState::Failed, Some(msg));
        self.after_finish(st, id, false);
    }

    fn after_finish(&self, st: &mut State, id: TaskId, success: bool) {
        if let Some(action) = st.sched.finished(id, success) {
            self.emit(st, EventKind::QueueEmpty { action });
            // `Quit` is the host's to do; sleep and shutdown are done here, after the event so
            // front ends can show a notice first.
            let power = self.cfg.power.clone();
            match action {
                AfterQueue::Sleep => {
                    std::thread::spawn(move || power.sleep());
                }
                AfterQueue::Shutdown => {
                    std::thread::spawn(move || power.shutdown());
                }
                AfterQueue::Quit | AfterQueue::Nothing => {}
            }
        }
    }

    fn remove_task(&self, st: &mut State, id: TaskId, url: &str) {
        let name = st.store.task(id).ok().and_then(|r| r.filename);
        let _ = st.store.add_history(
            Some(id),
            url,
            name.as_deref(),
            None,
            "cancelled",
            self.now_secs(),
        );
        let _ = st.store.delete_task(id);
        st.secrets.remove(&id);
        self.after_finish(st, id, false);
        self.emit(st, EventKind::Removed { id });
    }

    // ---- commands ----

    fn handle(self: &Arc<Self>, cmd: Command) -> Result<Reply, ApiError> {
        let mut st = self.state.lock().unwrap();
        let reply = match cmd {
            Command::Add(a) => self.add(&mut st, a)?,
            Command::Pause { id } => {
                let row = st.store.task(id).map_err(store_err)?;
                match row.state {
                    TaskState::Running => {
                        st.sched.set_paused(id, true);
                        if let Some(r) = st.running.get_mut(&id) {
                            r.reason = Stop::Pause;
                            r.cancel.cancel();
                        }
                    }
                    TaskState::Queued => {
                        st.sched.set_paused(id, true);
                        self.set_state(&mut st, id, TaskState::Paused, None);
                    }
                    TaskState::Paused => {}
                    s => {
                        return Err(ApiError::InvalidState(format!(
                            "cannot pause a {} task",
                            s.as_str()
                        )))
                    }
                }
                Reply::Ok
            }
            Command::Resume { id, url } => {
                let row = st.store.task(id).map_err(store_err)?;
                if !matches!(row.state, TaskState::Paused | TaskState::Failed) {
                    return Err(ApiError::InvalidState(format!(
                        "cannot resume a {} task",
                        row.state.as_str()
                    )));
                }
                if let Some(u) = url {
                    url::Url::parse(&u).map_err(|e| ApiError::InvalidArgument(e.to_string()))?;
                    st.store.set_url(id, &u).map_err(store_err)?;
                    st.secrets.entry(id).or_default().url = u;
                }
                if st.running.contains_key(&id) {
                    return Err(ApiError::InvalidState("task is still stopping".into()));
                }
                st.sched.add(id, row.priority, false);
                st.sched.set_paused(id, false);
                self.set_state(&mut st, id, TaskState::Queued, None);
                Reply::Ok
            }
            Command::Cancel { id, delete_files } => {
                let row = st.store.task(id).map_err(store_err)?;
                st.sched.remove(id);
                if let Some(r) = st.running.get_mut(&id) {
                    r.reason = Stop::Cancel {
                        delete: delete_files,
                    };
                    r.cancel.cancel();
                } else {
                    if delete_files {
                        let guess = row.filename.as_ref().map(|n| {
                            let t = PathBuf::from(&row.dest_dir).join(n);
                            let mut part = t.clone().into_os_string();
                            part.push(".cdmpart");
                            (t, PathBuf::from(part))
                        });
                        remove_partial(st.paths.get(&id).or(guess.as_ref()));
                    }
                    self.remove_task(&mut st, id, &row.url);
                }
                Reply::Ok
            }
            Command::SetLimits {
                id,
                limit_bps,
                connections,
            } => {
                match id {
                    None => {
                        st.global.set_rate(limit_bps);
                        let _ = st.store.set_setting(
                            "global_limit_bps",
                            &limit_bps.map(|v| v.to_string()).unwrap_or_default(),
                        );
                        self.emit(&mut st, EventKind::SettingsChanged);
                    }
                    Some(id) => {
                        st.store
                            .set_limits(id, limit_bps, connections)
                            .map_err(store_err)?;
                        if let Some(r) = st.running.get(&id) {
                            r.limiter.set_rate(limit_bps);
                        }
                    }
                }
                Reply::Ok
            }
            Command::SetPriority { id, priority } => {
                st.store.task(id).map_err(store_err)?;
                st.store.set_priority(id, priority).map_err(store_err)?;
                st.sched.set_priority(id, priority);
                Reply::Ok
            }
            Command::MoveTo { id, index } => {
                st.store.task(id).map_err(store_err)?;
                st.sched.move_to(id, index);
                let order = st.sched.order();
                st.store.reorder(&order).map_err(store_err)?;
                Reply::Ok
            }
            Command::SetMaxConcurrent { count } => {
                if count == 0 {
                    return Err(ApiError::InvalidArgument("count must be at least 1".into()));
                }
                st.sched.set_max_concurrent(count);
                let _ = st.store.set_setting("max_concurrent", &count.to_string());
                self.emit(&mut st, EventKind::SettingsChanged);
                Reply::Ok
            }
            Command::SetSchedule { schedule } => {
                let built = schedule.as_ref().map(build_schedule).transpose()?;
                st.sched.set_schedule(built);
                let json = schedule
                    .map(|s| serde_json::to_string(&s).unwrap_or_default())
                    .unwrap_or_default();
                let _ = st.store.set_setting("schedule", &json);
                self.emit(&mut st, EventKind::SettingsChanged);
                Reply::Ok
            }
            Command::SetAfterQueue { action } => {
                st.sched.set_after_queue(action);
                let _ = st.store.set_setting(
                    "after_queue",
                    &serde_json::to_string(&action).unwrap_or_default(),
                );
                self.emit(&mut st, EventKind::SettingsChanged);
                Reply::Ok
            }
            Command::Query { query } => match query {
                Query::Tasks => Reply::Tasks {
                    tasks: st
                        .store
                        .tasks()
                        .map_err(store_err)?
                        .iter()
                        .map(info)
                        .collect(),
                },
                Query::Task { id } => Reply::Task {
                    task: Self::task_info(&st, id)?,
                },
                Query::History { limit } => Reply::History {
                    entries: st
                        .store
                        .history(limit)
                        .map_err(store_err)?
                        .into_iter()
                        .map(|h| HistoryInfo {
                            task_id: h.task_id,
                            url: h.url,
                            filename: h.filename,
                            size: h.size,
                            outcome: h.outcome,
                            finished_at: h.finished_at,
                        })
                        .collect(),
                },
                Query::Segments { id } => {
                    st.store.task(id).map_err(store_err)?;
                    Reply::Segments {
                        segments: st
                            .store
                            .segments(id)
                            .map_err(store_err)?
                            .into_iter()
                            .map(|s| SegmentInfo {
                                start: s.start,
                                end: s.end,
                                pos: s.pos,
                            })
                            .collect(),
                    }
                }
            },
        };
        drop(st);
        self.wake.notify_one();
        Ok(reply)
    }

    fn add(&self, st: &mut State, a: AddRequest) -> Result<Reply, ApiError> {
        let parsed = url::Url::parse(&a.url)
            .map_err(|e| ApiError::InvalidArgument(format!("bad URL: {e}")))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(ApiError::InvalidArgument(format!(
                "unsupported scheme {:?}",
                parsed.scheme()
            )));
        }
        if a.dest_dir.trim().is_empty() {
            return Err(ApiError::InvalidArgument("dest_dir is empty".into()));
        }
        let mut nt = NewTask::new(a.url.clone(), a.dest_dir.clone());
        nt.filename = a.filename.clone();
        if let Some(c) = &a.category {
            nt.category = c.clone();
        }
        nt.priority = a.priority.unwrap_or(Priority::Normal);
        nt.connections = a.connections;
        nt.limit_bps = a.limit_bps;
        let id = st.store.add_task(&nt, self.now_secs()).map_err(store_err)?;
        if a.paused {
            st.store
                .set_state(id, TaskState::Paused, None, self.now_secs())
                .map_err(store_err)?;
        }
        st.secrets.insert(
            id,
            Secrets {
                url: a.url,
                headers: a.headers,
                cookie: a.cookie,
                referer: a.referer,
            },
        );
        st.sched.add(id, nt.priority, a.paused);
        let task = Self::task_info(st, id)?;
        self.emit(st, EventKind::Added { task });
        Ok(Reply::Added { id })
    }
}

fn apply_rule(o: &mut Options, rule: &HostRule) {
    if let Some(n) = rule.max_connections {
        let n = n.max(1) as usize;
        o.connections = o.connections.min(n);
        o.max_connections = o.max_connections.min(n);
    }
    if o.net.user_agent.is_none() {
        o.net.user_agent = rule.user_agent.clone();
    }
    if o.net.referer.is_none() {
        o.net.referer = rule.referer.clone();
    }
}

fn remove_partial(paths: Option<&(PathBuf, PathBuf)>) {
    if let Some((_, part)) = paths {
        let _ = std::fs::remove_file(part);
        let _ = std::fs::remove_file(state_path(part));
    }
}

impl Engine {
    /// Open the store, recover unfinished tasks and start the scheduler.
    /// Must be called inside a Tokio runtime.
    pub fn start(cfg: EngineConfig) -> Result<Engine, ApiError> {
        let store = match &cfg.store_path {
            Some(p) => Store::open(p),
            None => Store::open_memory(),
        }
        .map_err(store_err)?;

        let mut sched = Scheduler::new(cfg.max_concurrent);
        if let Some(n) = store
            .setting("max_concurrent")
            .ok()
            .flatten()
            .and_then(|v| v.parse().ok())
        {
            sched.set_max_concurrent(n);
        }
        if let Some(spec) = store
            .setting("schedule")
            .ok()
            .flatten()
            .and_then(|j| serde_json::from_str::<ScheduleSpec>(&j).ok())
        {
            sched.set_schedule(build_schedule(&spec).ok());
        }
        if let Some(a) = store
            .setting("after_queue")
            .ok()
            .flatten()
            .and_then(|j| serde_json::from_str::<AfterQueue>(&j).ok())
        {
            sched.set_after_queue(a);
        }
        let global = Limiter::new(
            store
                .setting("global_limit_bps")
                .ok()
                .flatten()
                .and_then(|v| v.parse().ok()),
        );

        let mut st = State {
            store,
            sched,
            running: HashMap::new(),
            handles: HashMap::new(),
            secrets: HashMap::new(),
            paths: HashMap::new(),
            global,
            subscribers: Vec::new(),
        };

        // Anything that was running or waiting when the last process ended goes back in the queue.
        for row in st.store.tasks().map_err(store_err)? {
            match row.state {
                TaskState::Running | TaskState::Queued => {
                    let _ = st.store.set_state(row.id, TaskState::Queued, None, 0);
                    st.sched.add(row.id, row.priority, false);
                }
                TaskState::Paused => st.sched.add(row.id, row.priority, true),
                _ => {}
            }
        }

        let inner = Arc::new(Inner {
            cfg: cfg.clone(),
            state: Mutex::new(st),
            seq: AtomicU64::new(0),
            wake: Notify::new(),
            closed: AtomicBool::new(false),
            shutdown: CancellationToken::new(),
        });

        let ticker = inner.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(ticker.cfg.tick) => {}
                    _ = ticker.wake.notified() => {}
                    _ = ticker.shutdown.cancelled() => return,
                }
                ticker.schedule();
            }
        });
        inner.wake.notify_one();
        Ok(Engine { inner })
    }

    /// Run a versioned request.
    pub fn request(&self, req: Request) -> Result<Reply, ApiError> {
        if req.version != API_VERSION {
            return Err(ApiError::VersionMismatch {
                expected: API_VERSION,
                got: req.version,
            });
        }
        self.inner.handle(req.command)
    }

    /// Run a command at the current version.
    pub fn send(&self, command: Command) -> Result<Reply, ApiError> {
        self.request(Request::new(command))
    }

    /// Start receiving events from now on. Use a [`Query`] for the current picture first, or
    /// subscribe before sending commands.
    pub fn subscribe(&self) -> EventStream {
        let (tx, rx) = mpsc::unbounded_channel();
        self.inner.state.lock().unwrap().subscribers.push(tx);
        EventStream { rx }
    }

    /// Stop everything cleanly: running downloads save their state and return to the queue, so
    /// the next engine over the same store carries on.
    pub async fn shutdown(&self) {
        let handles: Vec<_> = {
            let mut st = self.inner.state.lock().unwrap();
            self.inner.closed.store(true, Ordering::SeqCst);
            for r in st.running.values_mut() {
                r.reason = Stop::Requeue;
                r.cancel.cancel();
            }
            st.handles.drain().map(|(_, h)| h).collect()
        };
        for h in handles {
            let _ = h.await;
        }
        self.inner.shutdown.cancel();
    }
}
