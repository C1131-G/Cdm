//! The segmented downloader (issues #9 to #12, #15, #16).
//!
//! One `download` call: probe the URL, pick the target file, plan ranges, run workers that write
//! straight into a preallocated part file at their own offsets, save progress atomically, and
//! on success verify, rename and mark the file. Everything that can go wrong in the middle
//! (dropped connections, 429/503, expiring links, a full disk, Ctrl-C) leaves a state file from
//! which the next call resumes.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::{Client, Method, Response, StatusCode};
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::checksum::Checksum;
use crate::limiter::Limits;
use crate::net::{self, redact_url, NetOptions};
use crate::planner::{Planner, RangeId, Work};
use crate::sanitize::{self, Collision, SpaceError, Target, TargetError};
use crate::state::{self, LoadError, SavedRange, SavedState};
use crate::{probe_with, Probe, ProbeError};

/// Bytes a worker collects before writing.
const FLUSH_AT: usize = 256 * 1024;
/// Retries (not counting refusals) before a range, and the download, gives up if not configured.
const SOFT_RETRY_CAP: u32 = 64;

/// Finds a fresh URL when the old one stopped working (expired token). Return `None` to give up.
pub type Refresher =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Option<String>> + Send>> + Send + Sync>;
/// Receives progress and log events.
pub type EventSink = Arc<dyn Fn(Event) + Send + Sync>;

/// Something worth telling the UI. Log text never contains secrets.
#[derive(Clone, Debug)]
pub enum Event {
    /// Probe finished.
    Probed {
        /// Size if known.
        size: Option<u64>,
        /// Whether segmented download is possible.
        ranges: bool,
        /// Bytes already on disk from an earlier run.
        resumed_bytes: u64,
    },
    /// Periodic progress.
    Progress {
        /// Bytes downloaded so far, including earlier runs.
        done: u64,
        /// Total if known.
        total: Option<u64>,
        /// Bytes per second over the last interval.
        rate: f64,
        /// Connections currently allowed.
        connections: usize,
    },
    /// The file name is settled. `part` is the partial file; its state file sits beside it.
    Started {
        /// Final path of the finished file.
        target: PathBuf,
        /// Partial file used while downloading.
        part: PathBuf,
    },
    /// Human-readable note.
    Log(String),
}

/// What to do when the saved state no longer matches the server's file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum OnChanged {
    /// Stop with [`Error::Changed`] so the user can decide.
    #[default]
    Fail,
    /// Throw the partial file away and start over.
    Restart,
}

/// Positional file writes. The default writes to the part file; tests inject faults.
pub trait Sink: Send + Sync {
    /// Write all of `buf` at `offset`.
    fn write_at(&self, offset: u64, buf: &[u8]) -> io::Result<()>;
    /// Set the file length (preallocate).
    fn set_len(&self, len: u64) -> io::Result<()>;
    /// Flush to disk.
    fn sync(&self) -> io::Result<()>;
}

/// [`Sink`] over a real file.
pub struct FileSink(File);

impl Sink for FileSink {
    fn write_at(&self, mut offset: u64, mut buf: &[u8]) -> io::Result<()> {
        while !buf.is_empty() {
            #[cfg(windows)]
            let n = std::os::windows::fs::FileExt::seek_write(&self.0, buf, offset)?;
            #[cfg(unix)]
            let n = std::os::unix::fs::FileExt::write_at(&self.0, buf, offset)?;
            if n == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            offset += n as u64;
            buf = &buf[n..];
        }
        Ok(())
    }
    fn set_len(&self, len: u64) -> io::Result<()> {
        self.0.set_len(len)
    }
    fn sync(&self) -> io::Result<()> {
        self.0.sync_all()
    }
}

/// Wraps the real sink, e.g. to inject write failures in tests.
pub type SinkWrapper = Arc<dyn Fn(Arc<dyn Sink>) -> Arc<dyn Sink> + Send + Sync>;

/// How to run one download.
#[derive(Clone)]
pub struct Options {
    /// Folder for the finished file.
    pub dest_dir: PathBuf,
    /// Name to use instead of the server's suggestion.
    pub filename: Option<String>,
    /// What to do if the finished file already exists.
    pub collision: Collision,
    /// Headers, cookies, auth, proxy.
    pub net: NetOptions,
    /// Connections to start with (all of them when not adaptive).
    pub connections: usize,
    /// Most connections adaptive mode may use.
    pub max_connections: usize,
    /// Add connections while throughput grows; back off when a server refuses.
    pub adaptive: bool,
    /// Hard failures a single range may suffer before the download fails.
    pub max_retries: u32,
    /// First retry delay; doubles each time.
    pub backoff_base: Duration,
    /// Longest retry delay.
    pub backoff_max: Duration,
    /// How often progress is saved to disk.
    pub save_interval: Duration,
    /// How often throughput is measured and connections adjusted.
    pub adapt_interval: Duration,
    /// Speed limits.
    pub limits: Limits,
    /// Verify the finished file against this checksum.
    pub checksum: Option<Checksum>,
    /// Other URLs for the same file, tried when the main one keeps failing.
    pub mirrors: Vec<String>,
    /// Called when the link looks expired (HTTP 401/403/410).
    pub refresh: Option<Refresher>,
    /// Behaviour when the remote file changed since the partial download.
    pub on_changed: OnChanged,
    /// Progress and log callback.
    pub events: Option<EventSink>,
    /// Cancel to pause cleanly; state is saved and [`Outcome::Paused`] returned.
    pub cancel: CancellationToken,
    /// Test hook: wrap the part file's sink.
    pub sink_wrapper: Option<SinkWrapper>,
    /// Write Mark-of-the-Web on the finished file (Windows).
    pub mark_of_the_web: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            dest_dir: PathBuf::from("."),
            filename: None,
            collision: Collision::Rename,
            net: NetOptions::default(),
            connections: 8,
            max_connections: 32,
            adaptive: true,
            max_retries: 8,
            backoff_base: Duration::from_millis(250),
            backoff_max: Duration::from_secs(10),
            save_interval: Duration::from_secs(5),
            adapt_interval: Duration::from_millis(200),
            limits: Limits::default(),
            checksum: None,
            mirrors: Vec::new(),
            refresh: None,
            on_changed: OnChanged::Fail,
            events: None,
            cancel: CancellationToken::new(),
            sink_wrapper: None,
            mark_of_the_web: true,
        }
    }
}

/// How a download ended, when it did not fail.
#[derive(Debug)]
pub enum Outcome {
    /// File complete.
    Completed(Summary),
    /// Cancelled; progress saved.
    Paused,
    /// The collision policy said to skip.
    Skipped,
}

/// Facts about a finished download.
#[derive(Debug)]
pub struct Summary {
    /// Final file.
    pub path: PathBuf,
    /// Size in bytes.
    pub size: u64,
    /// Time spent in this run.
    pub elapsed: Duration,
    /// Most connections allowed at once.
    pub peak_connections: usize,
    /// Most bytes held in memory by all workers at once.
    pub peak_buffered: usize,
    /// Bytes that were already on disk when this run began.
    pub resumed_from: u64,
}

/// Why a download failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Probe failed.
    #[error(transparent)]
    Probe(#[from] ProbeError),
    /// Request failed.
    #[error(transparent)]
    Fetch(#[from] net::FetchError),
    /// File system error.
    #[error("file error: {0}")]
    Io(#[from] io::Error),
    /// Could not choose the target file.
    #[error(transparent)]
    Target(#[from] TargetError),
    /// Not enough disk space.
    #[error(transparent)]
    Space(#[from] SpaceError),
    /// The remote file differs from the partial download. Restart or give up.
    #[error("the file changed on the server since the partial download")]
    Changed,
    /// The remote file changed while downloading.
    #[error("the file changed on the server during the download")]
    ChangedDuringDownload,
    /// A range failed too many times.
    #[error("range {start}-{end} failed {attempts} times: {last}")]
    RangeFailed {
        /// First byte of the range.
        start: u64,
        /// End of the range.
        end: u64,
        /// Attempts made.
        attempts: u32,
        /// Last error text.
        last: String,
    },
    /// The disk filled up. Progress is saved; free space and run again.
    #[error("the disk is full; progress was saved")]
    DiskFull,
    /// The file does not match the expected checksum.
    #[error("checksum mismatch")]
    ChecksumMismatch,
    /// The server sent something that cannot be right.
    #[error("protocol error: {0}")]
    Protocol(String),
}

struct UrlSet {
    urls: Vec<Url>,
    idx: usize,
    generation: u64,
}

struct Shared {
    opts: Options,
    client: Client,
    creds_origin: Url,
    etag: Option<String>,
    accepts_ranges: bool,
    size: u64,
    sink: Arc<dyn Sink>,
    planner: Mutex<Planner>,
    urls: Mutex<UrlSet>,
    base_done: u64,
    done: AtomicU64,
    /// Bytes received off the wire (counted per chunk; `done` only moves when a buffer is flushed).
    received: AtomicU64,
    streaming: AtomicUsize,
    target: AtomicUsize,
    cap: AtomicUsize,
    peak_target: AtomicUsize,
    buffered: AtomicUsize,
    peak_buffered: AtomicUsize,
    not_before: Mutex<tokio::time::Instant>,
    failures: Mutex<HashMap<u32, (u32, u32)>>, // range -> (hard, soft)
    fatal: Mutex<Option<Error>>,
    finished: AtomicBool,
}

impl Shared {
    fn emit(&self, e: Event) {
        if let Some(f) = &self.opts.events {
            f(e);
        }
    }
    fn log(&self, msg: String) {
        self.emit(Event::Log(msg));
    }
    fn stop(&self) -> bool {
        self.finished.load(Ordering::SeqCst) || self.opts.cancel.is_cancelled()
    }
    fn set_fatal(&self, e: Error) {
        let mut f = self.fatal.lock().unwrap();
        if f.is_none() {
            *f = Some(e);
        }
        self.finished.store(true, Ordering::SeqCst);
    }
    fn current_url(&self) -> (Url, u64) {
        let u = self.urls.lock().unwrap();
        (u.urls[u.idx].clone(), u.generation)
    }
    /// Move to the next mirror. Returns false if there is only one URL.
    fn rotate(&self) -> bool {
        let mut u = self.urls.lock().unwrap();
        if u.urls.len() < 2 {
            return false;
        }
        u.idx = (u.idx + 1) % u.urls.len();
        u.generation += 1;
        true
    }
    fn replace_url(&self, new: Url) {
        let mut u = self.urls.lock().unwrap();
        let i = u.idx;
        u.urls[i] = new;
        u.generation += 1;
    }
    fn add_buffered(&self, n: usize) {
        let now = self.buffered.fetch_add(n, Ordering::SeqCst) + n;
        self.peak_buffered.fetch_max(now, Ordering::SeqCst);
    }
    fn sub_buffered(&self, n: usize) {
        self.buffered.fetch_sub(n, Ordering::SeqCst);
    }
    fn backoff(&self, attempt: u32) -> Duration {
        let exp = attempt.saturating_sub(1).min(16);
        (self.opts.backoff_base * 2u32.saturating_pow(exp)).min(self.opts.backoff_max)
    }
    fn delay_all(&self, d: Duration) {
        let mut nb = self.not_before.lock().unwrap();
        let t = tokio::time::Instant::now() + d;
        if t > *nb {
            *nb = t;
        }
    }
    fn lower_connection_cap(&self, working: usize) {
        let cap = working.max(1);
        self.cap.fetch_min(cap, Ordering::SeqCst);
        // Stop idle workers as soon as the server reveals its limit. Waiting
        // for the next controller tick can launch multiple extra probes.
        self.target.fetch_min(cap, Ordering::SeqCst);
    }
}

struct StreamGuard<'a>(&'a AtomicUsize);
impl<'a> StreamGuard<'a> {
    fn new(c: &'a AtomicUsize) -> Self {
        c.fetch_add(1, Ordering::SeqCst);
        Self(c)
    }
}
impl Drop for StreamGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn part_path(target: &Path) -> PathBuf {
    let mut p = target.as_os_str().to_owned();
    p.push(".cdmpart");
    PathBuf::from(p)
}

fn retry_after(resp: &Response) -> Option<Duration> {
    let secs: u64 = resp
        .headers()
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(Duration::from_secs(secs.min(120)))
}

fn content_range_start(resp: &Response) -> Option<u64> {
    let v = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)?
        .to_str()
        .ok()?;
    v.strip_prefix("bytes ")?
        .split('-')
        .next()?
        .trim()
        .parse()
        .ok()
}

/// Why one attempt at a range ended.
enum Attempt {
    /// Range finished.
    Done,
    /// Pause requested.
    Cancelled,
    /// Try again later. `hard` counts toward the retry cap.
    Retry {
        hard: bool,
        wait: Duration,
        why: String,
        rotate: bool,
    },
    /// Give up on the whole download.
    Fatal(Error),
}

fn io_to_error(e: io::Error) -> Error {
    if e.kind() == io::ErrorKind::StorageFull {
        Error::DiskFull
    } else {
        Error::Io(e)
    }
}

async fn write_blocking(
    sink: &Arc<dyn Sink>,
    offset: u64,
    data: Vec<u8>,
) -> (Vec<u8>, io::Result<()>) {
    let sink = sink.clone();
    tokio::task::spawn_blocking(move || {
        let r = sink.write_at(offset, &data);
        (data, r)
    })
    .await
    .expect("blocking write task panicked")
}

/// Write the buffered bytes that still belong to this range. Returns true when the range is done.
async fn flush(sh: &Shared, id: RangeId, pos: &mut u64, buf: &mut Vec<u8>) -> Result<bool, Error> {
    let (_, take) = sh
        .planner
        .lock()
        .unwrap()
        .reserve_flush(id, *pos, buf.len())
        .map_err(|e| Error::Protocol(format!("planner: {e:?}")))?;
    let held = buf.len();
    if take > 0 {
        let mut data = std::mem::take(buf);
        data.truncate(take);
        let (data, r) = write_blocking(&sh.sink, *pos, data).await;
        *buf = data;
        if let Err(e) = r {
            let _ = sh.planner.lock().unwrap().progress(id, *pos);
            return Err(io_to_error(e));
        }
        *pos += take as u64;
        sh.done.fetch_add(take as u64, Ordering::SeqCst);
        sh.planner
            .lock()
            .unwrap()
            .progress(id, *pos)
            .map_err(|e| Error::Protocol(format!("planner: {e:?}")))?;
    }
    buf.clear();
    sh.sub_buffered(held);
    let end = sh
        .planner
        .lock()
        .unwrap()
        .progress(id, *pos)
        .map_err(|e| Error::Protocol(format!("planner: {e:?}")))?;
    Ok(*pos >= end)
}

async fn attempt_range(sh: &Shared, work: Work) -> Attempt {
    let (url, generation) = sh.current_url();
    let mut extra: Vec<(&str, String)> = Vec::new();
    if sh.accepts_ranges {
        extra.push(("Range", format!("bytes={}-{}", work.start, work.end - 1)));
        if let Some(e) = sh.etag.as_ref().filter(|e| !e.starts_with("W/")) {
            extra.push(("If-Range", e.clone()));
        }
    }
    sh.log(format!(
        "GET {} bytes {}-{}",
        redact_url(&url),
        work.start,
        work.end - 1
    ));
    let sent = net::send(
        &sh.client,
        &sh.opts.net,
        Method::GET,
        &url,
        &sh.creds_origin,
        &extra,
    )
    .await;
    let (mut resp, _) = match sent {
        Ok(r) => r,
        Err(net::FetchError::Request(e)) if e.is_connect() => {
            // refused: probably a per-IP connection limit
            let working = sh.streaming.load(Ordering::SeqCst).max(1);
            sh.lower_connection_cap(working);
            return Attempt::Retry {
                hard: false,
                wait: Duration::from_millis(50),
                why: "connection refused".into(),
                rotate: false,
            };
        }
        Err(e) => {
            return Attempt::Retry {
                hard: true,
                wait: Duration::ZERO,
                why: e.to_string(),
                rotate: true,
            }
        }
    };
    let status = resp.status();
    match status {
        StatusCode::PARTIAL_CONTENT => {
            if content_range_start(&resp) != Some(work.start) {
                return Attempt::Retry {
                    hard: true,
                    wait: Duration::ZERO,
                    why: "server returned the wrong range".into(),
                    rotate: true,
                };
            }
        }
        StatusCode::OK => {
            let whole = work.start == 0 && work.end == sh.size;
            if sh.accepts_ranges && !whole {
                // If-Range failed or the server stopped honouring ranges: the file changed.
                return Attempt::Fatal(Error::ChangedDuringDownload);
            }
        }
        StatusCode::TOO_MANY_REQUESTS => {
            let working = sh.streaming.load(Ordering::SeqCst).max(1);
            sh.lower_connection_cap(working);
            return Attempt::Retry {
                hard: false,
                wait: retry_after(&resp).unwrap_or(Duration::from_millis(100)),
                why: "HTTP 429".into(),
                rotate: false,
            };
        }
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::GONE => {
            return expired(sh, &url, generation, status).await;
        }
        s => {
            let wait = retry_after(&resp);
            if let Some(w) = wait {
                sh.delay_all(w);
            }
            let hard_error = s.is_client_error() && s != StatusCode::REQUEST_TIMEOUT;
            return Attempt::Retry {
                hard: true,
                wait: wait.unwrap_or(Duration::ZERO),
                why: format!("HTTP {}", s.as_u16()),
                rotate: hard_error || s.is_server_error(),
            };
        }
    }

    let _stream = StreamGuard::new(&sh.streaming);
    let mut pos = work.start;
    let mut buf: Vec<u8> = Vec::with_capacity(FLUSH_AT + 64 * 1024);
    let mut failure: Option<String> = None;
    loop {
        if sh.opts.cancel.is_cancelled() {
            let r = flush(sh, work.id, &mut pos, &mut buf).await;
            return match r {
                Ok(_) => Attempt::Cancelled,
                Err(e) => Attempt::Fatal(e),
            };
        }
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                sh.opts.limits.acquire(chunk.len() as u64).await;
                sh.add_buffered(chunk.len());
                sh.received.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                buf.extend_from_slice(&chunk);
                if buf.len() >= FLUSH_AT {
                    match flush(sh, work.id, &mut pos, &mut buf).await {
                        Ok(true) => break,
                        Ok(false) => {}
                        Err(e) => return Attempt::Fatal(e),
                    }
                }
            }
            Ok(None) => break,
            Err(e) => {
                failure = Some(e.to_string());
                break;
            }
        }
    }
    match flush(sh, work.id, &mut pos, &mut buf).await {
        Err(e) => return Attempt::Fatal(e),
        Ok(true) => {
            return match sh.planner.lock().unwrap().complete(work.id) {
                Ok(()) => Attempt::Done,
                Err(e) => Attempt::Fatal(Error::Protocol(format!("planner: {e:?}"))),
            }
        }
        Ok(false) => {}
    }
    Attempt::Retry {
        hard: true,
        wait: Duration::ZERO,
        why: failure.unwrap_or_else(|| "connection closed early".into()),
        rotate: false,
    }
}

async fn expired(sh: &Shared, url: &Url, generation: u64, status: StatusCode) -> Attempt {
    let why = format!("HTTP {} (link expired?)", status.as_u16());
    let changed_meanwhile = sh.current_url().1 != generation;
    if changed_meanwhile {
        return Attempt::Retry {
            hard: false,
            wait: Duration::ZERO,
            why,
            rotate: false,
        };
    }
    if let Some(refresh) = &sh.opts.refresh {
        sh.log(format!("refreshing link {}", redact_url(url)));
        if let Some(new) = refresh(url.to_string()).await {
            if let Ok(new) = Url::parse(&new) {
                sh.replace_url(new);
                return Attempt::Retry {
                    hard: false,
                    wait: Duration::ZERO,
                    why,
                    rotate: false,
                };
            }
        }
    }
    Attempt::Retry {
        hard: true,
        wait: Duration::ZERO,
        why,
        rotate: true,
    }
}

async fn worker(sh: Arc<Shared>, idx: usize) {
    loop {
        if sh.stop() {
            return;
        }
        if idx >= sh.target.load(Ordering::SeqCst) {
            sleep(Duration::from_millis(20)).await;
            continue;
        }
        let wait = {
            let nb = *sh.not_before.lock().unwrap();
            nb.saturating_duration_since(tokio::time::Instant::now())
        };
        if !wait.is_zero() {
            sleep(wait.min(Duration::from_millis(100))).await;
            continue;
        }
        let work = sh.planner.lock().unwrap().next_work();
        let Some(work) = work else {
            if sh.planner.lock().unwrap().is_complete() {
                sh.finished.store(true, Ordering::SeqCst);
                return;
            }
            sleep(Duration::from_millis(25)).await;
            continue;
        };
        match attempt_range(&sh, work).await {
            Attempt::Done => {}
            Attempt::Cancelled => {
                let _ = sh.planner.lock().unwrap().fail(work.id);
                return;
            }
            Attempt::Fatal(e) => {
                let _ = sh.planner.lock().unwrap().fail(work.id);
                sh.set_fatal(e);
                return;
            }
            Attempt::Retry {
                hard,
                wait,
                why,
                rotate,
            } => {
                let (hard_n, soft_n) = {
                    let mut f = sh.failures.lock().unwrap();
                    let e = f.entry(work.id.0).or_insert((0, 0));
                    if hard {
                        e.0 += 1;
                    } else {
                        e.1 += 1;
                    }
                    *e
                };
                sh.log(format!(
                    "range {}-{} failed ({why}), attempt {}",
                    work.start,
                    work.end - 1,
                    hard_n + soft_n
                ));
                if hard_n > sh.opts.max_retries || soft_n > SOFT_RETRY_CAP {
                    let _ = sh.planner.lock().unwrap().fail(work.id);
                    sh.set_fatal(Error::RangeFailed {
                        start: work.start,
                        end: work.end,
                        attempts: hard_n + soft_n,
                        last: why,
                    });
                    return;
                }
                if rotate && sh.rotate() {
                    sh.log("switching to another mirror".to_string());
                } else if hard && hard_n >= 2 {
                    sh.rotate();
                }
                let pause = if hard {
                    sh.backoff(hard_n).max(wait)
                } else {
                    wait
                };
                if !pause.is_zero() {
                    // keep the range while backing off so nobody retries it early
                    tokio::select! {
                        _ = sleep(pause) => {}
                        _ = sh.opts.cancel.cancelled() => {}
                    }
                }
                let _ = sh.planner.lock().unwrap().fail(work.id);
            }
        }
    }
}

/// Measures throughput, reports progress, grows or shrinks the connection count.
async fn controller(sh: Arc<Shared>) {
    let dt = sh.opts.adapt_interval;
    let mut tick = tokio::time::interval(dt);
    tick.tick().await;
    let mut last = 0u64;
    let mut history: Vec<f64> = Vec::new();
    // Some(tick, baseline) while we wait to see what the newest connection added.
    let mut pending: Option<(u32, f64)> = None;
    let mut strikes = 0u32;
    let (mut fine, mut fine_wait) = (false, 0u32);
    const FINE: usize = 12;
    let (mut settled, mut ticks, mut settled_at) = (!sh.opts.adaptive, 0u32, 0u32);
    let can_grow = sh.opts.adaptive;
    let recent = |h: &[f64], n: usize| -> f64 {
        let n = n.min(h.len()).max(1);
        h[h.len() - n..].iter().sum::<f64>() / n as f64
    };
    loop {
        tick.tick().await;
        if sh.stop() {
            return;
        }
        let now = sh.done.load(Ordering::SeqCst);
        let got = sh.received.load(Ordering::Relaxed);
        let rate = (got - last) as f64 / dt.as_secs_f64();
        last = got;
        ticks += 1;
        history.push(rate);

        let cap = sh.cap.load(Ordering::SeqCst);
        let mut target = sh.target.load(Ordering::SeqCst).min(cap);
        if cap < usize::MAX {
            settled = true;
            pending = None;
            fine = false;
        }
        // Conditions change (other downloads end, shaping relaxes): look again now and then.
        if can_grow && settled && cap == usize::MAX && ticks - settled_at >= 40 {
            settled = false;
            pending = None;
            fine = false;
        }
        if !settled && fine {
            // Slow, careful phase: long windows tell a real 10% gain from noise.
            match pending {
                Some((at, base)) if ticks >= at => {
                    let cur = recent(&history, FINE);
                    let k = (target - 1).max(1) as f64;
                    pending = None;
                    if cur - base < 0.05 * base / k {
                        target -= 1;
                        settled = true;
                        settled_at = ticks;
                        fine = false;
                        sh.log(format!(
                            "throughput stopped growing at {target} connections"
                        ));
                    } else {
                        fine_wait = ticks + 2;
                    }
                }
                Some(_) => {}
                None if ticks >= fine_wait && history.len() >= FINE => {
                    if target < sh.opts.max_connections.min(cap) {
                        pending = Some((ticks + 1 + FINE as u32, recent(&history, FINE)));
                        target += 1;
                    } else {
                        settled = true;
                        settled_at = ticks;
                        fine = false;
                    }
                }
                None => {}
            }
        } else if !settled {
            match pending {
                // one tick for the new connection to start, then average four ticks
                Some((at, base)) if ticks >= at => {
                    let cur = recent(&history, 4);
                    let k = (target - 1).max(1) as f64;
                    // the extra connection should have added at least 8% of an average share
                    if cur - base < 0.08 * base / k && strikes == 0 {
                        // Measurements are noisy: look once more before giving up on it.
                        strikes = 1;
                        pending = Some((ticks + 4, base));
                    } else if cur - base < 0.08 * base / k {
                        // Probably the plateau, but only a long measurement can be sure.
                        strikes = 0;
                        target -= 1;
                        pending = None;
                        fine = true;
                        fine_wait = ticks + 3;
                    } else if target < sh.opts.max_connections.min(cap) {
                        strikes = 0;
                        target += 1;
                        pending = Some((ticks + 5, cur));
                    } else {
                        settled = true;
                        settled_at = ticks;
                        pending = None;
                    }
                }
                Some(_) => {}
                None if ticks >= 3 => {
                    if target < sh.opts.max_connections.min(cap) {
                        pending = Some((ticks + 5, recent(&history, 4)));
                        target += 1;
                    } else {
                        settled = true;
                        settled_at = ticks;
                    }
                }
                None => {}
            }
        }
        sh.target.store(target, Ordering::SeqCst);
        // A refusal/429 may race the controller's measurement above. Clamp
        // again after storing so an older measurement cannot reopen workers.
        let cap = sh.cap.load(Ordering::SeqCst);
        target = target.min(cap);
        sh.target.fetch_min(cap, Ordering::SeqCst);
        sh.peak_target.fetch_max(target, Ordering::SeqCst);
        sh.emit(Event::Progress {
            done: sh.base_done + now,
            total: Some(sh.size),
            rate,
            connections: target,
        });
    }
}

fn snapshot(sh: &Shared) -> SavedState {
    let mut st = SavedState::new(sh.size, sh.etag.clone(), None);
    st.ranges = sh
        .planner
        .lock()
        .unwrap()
        .ranges()
        .iter()
        .map(|r| SavedRange {
            start: r.start,
            end: r.end,
            pos: r.pos,
        })
        .collect();
    st
}

async fn save_state(sh: &Arc<Shared>, path: &Path, last_modified: &Option<String>) {
    let mut st = snapshot(sh);
    st.last_modified = last_modified.clone();
    let (sink, path) = (sh.sink.clone(), path.to_path_buf());
    let _ = tokio::task::spawn_blocking(move || {
        // data first, so the state never claims bytes that are not on disk
        sink.sync()?;
        state::save(&path, &st)
    })
    .await;
}

async fn saver(sh: Arc<Shared>, path: PathBuf, last_modified: Option<String>) {
    let mut last = Instant::now();
    loop {
        sleep(Duration::from_millis(25)).await;
        if sh.stop() {
            return;
        }
        if last.elapsed() >= sh.opts.save_interval {
            save_state(&sh, &path, &last_modified).await;
            last = Instant::now();
        }
    }
}

async fn probe_with_retries(
    client: &Client,
    opts: &Options,
    urls: &[String],
) -> Result<Probe, Error> {
    let mut last: Option<ProbeError> = None;
    for attempt in 0..=opts.max_retries.min(6) {
        for url in urls {
            match probe_with(client, &opts.net, url).await {
                Ok(p) => return Ok(p),
                Err(ProbeError::Status(c)) if (400..500).contains(&c) && c != 429 => {
                    last = Some(ProbeError::Status(c));
                }
                Err(e) => last = Some(e),
            }
        }
        let permanent = matches!(&last, Some(ProbeError::Status(c)) if (400..500).contains(c) && *c != 429)
            || matches!(
                &last,
                Some(ProbeError::InvalidUrl(_) | ProbeError::UnsupportedScheme(_))
            );
        if permanent || opts.cancel.is_cancelled() {
            break;
        }
        let d = (opts.backoff_base * 2u32.saturating_pow(attempt)).min(opts.backoff_max);
        sleep(d).await;
    }
    Err(last.expect("at least one attempt").into())
}

/// Download `url` into `opts.dest_dir`. Safe to call again after a pause, crash or failure:
/// it picks up where the saved state says.
pub async fn download(url: &str, opts: Options) -> Result<Outcome, Error> {
    let started = Instant::now();
    let client = net::build_client(&opts.net)?;
    let mut all_urls = vec![url.to_string()];
    all_urls.extend(opts.mirrors.iter().cloned());
    let probe = probe_with_retries(&client, &opts, &all_urls).await?;
    let creds_origin = Url::parse(url).map_err(ProbeError::from)?;

    let name = opts
        .filename
        .clone()
        .unwrap_or_else(|| probe.filename.clone());
    let target = match sanitize::resolve_target(&opts.dest_dir, &name, opts.collision)? {
        Target::Path(p) => p,
        Target::Skip => return Ok(Outcome::Skipped),
    };
    let part = part_path(&target);
    let state_file = state::state_path(&part);
    let dir = target.parent().expect("target has a parent").to_path_buf();
    if let Some(ev) = &opts.events {
        ev(Event::Started {
            target: target.clone(),
            part: part.clone(),
        });
    }

    let ranged = probe.accepts_ranges && probe.size.is_some();
    match (probe.size, ranged) {
        (Some(size), true) => {
            segmented(
                url,
                opts,
                client,
                probe,
                creds_origin,
                size,
                target,
                part,
                state_file,
                dir,
                started,
            )
            .await
        }
        _ => {
            single_stream(
                opts,
                client,
                probe,
                creds_origin,
                target,
                part,
                state_file,
                dir,
                started,
            )
            .await
        }
    }
}

fn open_sink(part: &Path, wrapper: &Option<SinkWrapper>) -> io::Result<Arc<dyn Sink>> {
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(part)?;
    let sink: Arc<dyn Sink> = Arc::new(FileSink(f));
    Ok(match wrapper {
        Some(w) => w(sink),
        None => sink,
    })
}

#[allow(clippy::too_many_arguments)]
async fn segmented(
    url: &str,
    opts: Options,
    client: Client,
    probe: Probe,
    creds_origin: Url,
    size: u64,
    target: PathBuf,
    part: PathBuf,
    state_file: PathBuf,
    dir: PathBuf,
    started: Instant,
) -> Result<Outcome, Error> {
    // Decide: resume or start fresh.
    let part_len = std::fs::metadata(&part).map(|m| m.len()).ok();
    let mut resume: Option<SavedState> = None;
    match state::load(&state_file) {
        Ok(saved) if part_len == Some(size) => {
            if saved.size == size && saved.same_file(&probe.etag, &probe.last_modified) {
                resume = Some(saved);
            } else if opts.on_changed == OnChanged::Fail {
                return Err(Error::Changed);
            }
        }
        Ok(_) | Err(LoadError::Corrupt(_)) => {}
        Err(LoadError::Missing) => {}
    }
    let planner;
    let base_done;
    if let Some(saved) = &resume {
        let p = Planner::restore(size, &saved.triples()).expect("validated on load");
        base_done = size - p.remaining();
        planner = p;
    } else {
        let _ = std::fs::remove_file(&state_file);
        let _ = std::fs::remove_file(&part);
        sanitize::check_space(&dir, size)?;
        planner = Planner::new(size, opts.connections.max(1));
        base_done = 0;
    }
    let sink = open_sink(&part, &opts.sink_wrapper)?;
    if resume.is_none() {
        sink.set_len(size).map_err(io_to_error)?;
    }

    let mut urls = vec![probe.final_url.clone()];
    for m in &opts.mirrors {
        if let Ok(u) = Url::parse(m) {
            urls.push(u);
        }
    }
    let start_conns = opts.connections.clamp(1, opts.max_connections.max(1));
    let (ramp_start, max_workers) = if opts.adaptive {
        (start_conns, opts.max_connections.max(start_conns))
    } else {
        (start_conns, start_conns)
    };
    let sh = Arc::new(Shared {
        client,
        creds_origin,
        etag: probe.etag.clone(),
        accepts_ranges: true,
        size,
        sink,
        planner: Mutex::new(planner),
        urls: Mutex::new(UrlSet {
            urls,
            idx: 0,
            generation: 0,
        }),
        base_done,
        done: AtomicU64::new(0),
        received: AtomicU64::new(0),
        streaming: AtomicUsize::new(0),
        target: AtomicUsize::new(ramp_start),
        cap: AtomicUsize::new(usize::MAX),
        peak_target: AtomicUsize::new(ramp_start),
        buffered: AtomicUsize::new(0),
        peak_buffered: AtomicUsize::new(0),
        not_before: Mutex::new(tokio::time::Instant::now()),
        failures: Mutex::new(HashMap::new()),
        fatal: Mutex::new(None),
        finished: AtomicBool::new(false),
        opts,
    });
    sh.emit(Event::Probed {
        size: Some(size),
        ranges: true,
        resumed_bytes: base_done,
    });
    sh.log(format!("downloading {}", redact_url(&sh.current_url().0)));
    let _ = url;

    let already_complete = sh.planner.lock().unwrap().is_complete();
    if !already_complete {
        let mut tasks = tokio::task::JoinSet::new();
        for i in 0..max_workers {
            tasks.spawn(worker(sh.clone(), i));
        }
        let ctl = tokio::spawn(controller(sh.clone()));
        let sav = tokio::spawn(saver(
            sh.clone(),
            state_file.clone(),
            probe.last_modified.clone(),
        ));
        while tasks.join_next().await.is_some() {}
        sh.finished.store(true, Ordering::SeqCst);
        let _ = ctl.await;
        let _ = sav.await;
    }

    let fatal = sh.fatal.lock().unwrap().take();
    let complete = sh.planner.lock().unwrap().is_complete();
    if let Some(e) = fatal {
        save_state(&sh, &state_file, &probe.last_modified).await;
        return Err(e);
    }
    if !complete {
        // cancelled
        save_state(&sh, &state_file, &probe.last_modified).await;
        return Ok(Outcome::Paused);
    }

    let sink = sh.sink.clone();
    tokio::task::spawn_blocking(move || sink.sync())
        .await
        .expect("sync task")?;
    finish_file(
        &sh.opts,
        &part,
        &state_file,
        &target,
        &probe.final_url,
        size,
    )
    .await?;
    Ok(Outcome::Completed(Summary {
        path: target,
        size,
        elapsed: started.elapsed(),
        peak_connections: sh.peak_target.load(Ordering::SeqCst),
        peak_buffered: sh.peak_buffered.load(Ordering::SeqCst),
        resumed_from: base_done,
    }))
}

async fn finish_file(
    opts: &Options,
    part: &Path,
    state_file: &Path,
    target: &Path,
    source: &Url,
    _size: u64,
) -> Result<(), Error> {
    if let Some(sum) = &opts.checksum {
        let (p, s) = (part.to_path_buf(), sum.clone());
        let ok = tokio::task::spawn_blocking(move || s.verify(&p))
            .await
            .expect("checksum task")?;
        if !ok {
            let _ = std::fs::remove_file(state_file);
            return Err(Error::ChecksumMismatch);
        }
    }
    if target.exists() {
        std::fs::remove_file(target)?; // Overwrite policy
    }
    std::fs::rename(part, target)?;
    let _ = std::fs::remove_file(state_file);
    if opts.mark_of_the_web {
        let _ = sanitize::write_motw(target, &redact_url(source));
    }
    Ok(())
}

/// Servers that cannot do ranges (or do not know the size): one plain GET, no resume.
#[allow(clippy::too_many_arguments)]
async fn single_stream(
    opts: Options,
    client: Client,
    probe: Probe,
    creds_origin: Url,
    target: PathBuf,
    part: PathBuf,
    state_file: PathBuf,
    dir: PathBuf,
    started: Instant,
) -> Result<Outcome, Error> {
    let _ = std::fs::remove_file(&state_file);
    let _ = std::fs::remove_file(&part);
    if let Some(size) = probe.size {
        sanitize::check_space(&dir, size)?;
    }
    let sink = open_sink(&part, &opts.sink_wrapper)?;
    if let Some(size) = probe.size {
        sink.set_len(size).map_err(io_to_error)?;
    }
    let emit = |e: Event| {
        if let Some(f) = &opts.events {
            f(e)
        }
    };
    emit(Event::Probed {
        size: probe.size,
        ranges: false,
        resumed_bytes: 0,
    });
    let mut attempt = 0u32;
    let total = loop {
        let sent = net::send(
            &client,
            &opts.net,
            Method::GET,
            &probe.final_url,
            &creds_origin,
            &[],
        )
        .await;
        let result: Result<u64, String> = match sent {
            Ok((mut resp, _)) if resp.status().is_success() => {
                let mut pos = 0u64;
                let mut buf = Vec::with_capacity(FLUSH_AT + 64 * 1024);
                let mut failure = None;
                loop {
                    if opts.cancel.is_cancelled() {
                        return Ok(Outcome::Paused);
                    }
                    match resp.chunk().await {
                        Ok(Some(c)) => {
                            opts.limits.acquire(c.len() as u64).await;
                            buf.extend_from_slice(&c);
                            if buf.len() >= FLUSH_AT {
                                let n = buf.len() as u64;
                                let (b, r) =
                                    write_blocking(&sink, pos, std::mem::take(&mut buf)).await;
                                buf = b;
                                r.map_err(io_to_error)?;
                                buf.clear();
                                pos += n;
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            failure = Some(e.to_string());
                            break;
                        }
                    }
                }
                if failure.is_none() {
                    let n = buf.len() as u64;
                    let (_, r) = write_blocking(&sink, pos, buf).await;
                    r.map_err(io_to_error)?;
                    pos += n;
                    match probe.size {
                        Some(s) if s != pos => Err(format!("got {pos} of {s} bytes")),
                        _ => Ok(pos),
                    }
                } else {
                    Err(failure.unwrap_or_default())
                }
            }
            Ok((resp, _)) => Err(format!("HTTP {}", resp.status().as_u16())),
            Err(e) => Err(e.to_string()),
        };
        match result {
            Ok(n) => break n,
            Err(why) => {
                attempt += 1;
                if attempt > opts.max_retries {
                    return Err(Error::RangeFailed {
                        start: 0,
                        end: probe.size.unwrap_or(0),
                        attempts: attempt,
                        last: why,
                    });
                }
                let d =
                    (opts.backoff_base * 2u32.saturating_pow(attempt - 1)).min(opts.backoff_max);
                sleep(d).await;
            }
        }
    };
    {
        let sink = sink.clone();
        tokio::task::spawn_blocking(move || {
            sink.set_len(total)?;
            sink.sync()
        })
        .await
        .expect("sync task")?;
    }
    emit(Event::Progress {
        done: total,
        total: Some(total),
        rate: 0.0,
        connections: 1,
    });
    finish_file(&opts, &part, &state_file, &target, &probe.final_url, total).await?;
    Ok(Outcome::Completed(Summary {
        path: target,
        size: total,
        elapsed: started.elapsed(),
        peak_connections: 1,
        peak_buffered: FLUSH_AT,
        resumed_from: 0,
    }))
}
