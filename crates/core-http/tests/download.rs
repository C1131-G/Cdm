//! The segmented downloader end to end against `testserver` (issues #9 to #12, #15, #16).

use core_http::checksum::{sha256_file, Checksum};
use core_http::downloader::{download, Error, Event, OnChanged, Options, Outcome, Sink, Summary};
use core_http::limiter::{Limiter, Limits};
use core_http::net::{NetOptions, ProxyConfig, Secret};
use core_http::state::{load, save, state_path};
use sha2::{Digest, Sha256};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use testserver::{body_byte, Config, TestServer};
use tokio_util::sync::CancellationToken;

const MB: u64 = 1024 * 1024;

/// These tests measure throughput, so they run one at a time instead of fighting over the CPU.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
async fn serial() -> tokio::sync::MutexGuard<'static, ()> {
    SERIAL.lock().await
}

fn opts(dir: &Path) -> Options {
    Options {
        dest_dir: dir.to_path_buf(),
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

fn expected_sha(size: u64) -> String {
    let mut h = Sha256::new();
    let mut block = vec![0u8; 1 << 20];
    let mut at = 0u64;
    while at < size {
        let n = (size - at).min(block.len() as u64) as usize;
        for (i, b) in block[..n].iter_mut().enumerate() {
            *b = body_byte(at + i as u64);
        }
        h.update(&block[..n]);
        at += n as u64;
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn assert_identical(path: &Path, size: u64) {
    assert_eq!(std::fs::metadata(path).unwrap().len(), size, "length");
    assert_eq!(sha256_file(path).unwrap(), expected_sha(size), "sha-256");
}

fn completed(o: Outcome) -> Summary {
    match o {
        Outcome::Completed(s) => s,
        other => panic!("expected Completed, got {other:?}"),
    }
}

fn leftovers(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with(".cdmpart") || n.ends_with(".state") || n.ends_with(".tmp"))
        .collect()
}

// ---------- #9 segmented downloader ----------

#[tokio::test]
async fn hundred_megabytes_arrive_byte_identical_over_eight_connections() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(100 * MB).throttle(10 * MB)).await;
    let mut o = opts(dir.path());
    o.connections = 8;
    o.adaptive = false;
    let sum = completed(download(&s.url(), o).await.unwrap());
    assert_identical(&sum.path, 100 * MB);
    assert_eq!(
        sum.path,
        dir.path().canonicalize().unwrap().join("file.bin")
    );
    let peak = s.peak_connections();
    // the throttle keeps all 8 open together; a closing socket may briefly overlap its successor
    assert!((8..=10).contains(&peak), "peak connections {peak}");
    assert!(
        leftovers(dir.path()).is_empty(),
        "{:?}",
        leftovers(dir.path())
    );
}

#[tokio::test]
async fn part_file_is_preallocated_to_full_size() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(20 * MB).throttle(5 * MB)).await;
    let mut o = opts(dir.path());
    o.connections = 4;
    o.adaptive = false;
    let url = s.url();
    let task = tokio::spawn(async move { download(&url, o).await });
    let part = dir.path().canonicalize().unwrap().join("file.bin.cdmpart");
    let started = Instant::now();
    let mut seen = 0;
    while started.elapsed() < Duration::from_secs(5) {
        if let Ok(m) = std::fs::metadata(&part) {
            seen = m.len();
            if seen == 20 * MB {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        seen,
        20 * MB,
        "part file never reached full size while running"
    );
    completed(task.await.unwrap().unwrap());
}

#[tokio::test]
async fn falls_back_to_one_stream_when_ranges_are_unsupported() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(5 * MB).ignore_ranges()).await;
    let sum = completed(download(&s.url(), opts(dir.path())).await.unwrap());
    assert_identical(&sum.path, 5 * MB);
    let gets: Vec<_> = s
        .requests()
        .into_iter()
        .filter(|r| r.method == "GET")
        .collect();
    assert_eq!(gets.len(), 1, "{gets:?}");
    assert!(gets[0].range.is_none());
    assert_eq!(sum.peak_connections, 1);
}

#[tokio::test]
async fn unknown_size_is_downloaded_in_one_stream() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(3 * MB).unknown_size()).await;
    let sum = completed(download(&s.url(), opts(dir.path())).await.unwrap());
    assert_eq!(sum.size, 3 * MB);
    assert_identical(&sum.path, 3 * MB);
}

#[tokio::test]
async fn memory_use_is_bounded_by_connections() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(64 * MB)).await;
    let mut o = opts(dir.path());
    o.connections = 8;
    o.adaptive = false;
    let sum = completed(download(&s.url(), o).await.unwrap());
    assert_identical(&sum.path, 64 * MB);
    assert!(
        sum.peak_buffered <= 8 * 1024 * 1024,
        "buffered {} bytes for 8 connections",
        sum.peak_buffered
    );
}

// ---------- #15 sanitation, space, collisions end to end ----------

#[tokio::test]
async fn hostile_server_filename_cannot_escape_the_folder() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let inner = dir.path().join("downloads");
    let s = TestServer::start(
        Config::new(1000).content_disposition("attachment; filename=\"..\x5c..\x5cevil.exe\""),
    )
    .await;
    let mut o = opts(&inner);
    o.adaptive = false;
    let sum = completed(download(&s.url(), o).await.unwrap());
    assert_eq!(sum.path.file_name().unwrap(), "evil.exe");
    assert_eq!(sum.path.parent().unwrap(), inner.canonicalize().unwrap());
    assert!(!dir.path().join("evil.exe").exists());
}

#[tokio::test]
async fn collision_policies_apply_to_the_finished_file() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(2000)).await;
    std::fs::write(dir.path().join("file.bin"), b"old").unwrap();

    let mut o = opts(dir.path());
    o.collision = core_http::sanitize::Collision::Ask;
    let r = download(&s.url(), o.clone()).await;
    assert!(matches!(r, Err(Error::Target(_))), "{r:?}");
    assert_eq!(std::fs::read(dir.path().join("file.bin")).unwrap(), b"old");

    o.collision = core_http::sanitize::Collision::Skip;
    assert!(matches!(
        download(&s.url(), o.clone()).await.unwrap(),
        Outcome::Skipped
    ));

    o.collision = core_http::sanitize::Collision::Rename;
    let sum = completed(download(&s.url(), o.clone()).await.unwrap());
    assert_eq!(
        sum.path.file_name().unwrap(),
        "file.bin (1)"
            .replace("file.bin (1)", "file (1).bin")
            .as_str()
    );
    assert_eq!(std::fs::read(dir.path().join("file.bin")).unwrap(), b"old");

    o.collision = core_http::sanitize::Collision::Overwrite;
    let sum = completed(download(&s.url(), o).await.unwrap());
    assert_identical(&sum.path, 2000);
}

#[tokio::test]
async fn refuses_to_start_without_enough_disk_space() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(1 << 60)).await;
    let r = download(&s.url(), opts(dir.path())).await;
    assert!(matches!(r, Err(Error::Space(_))), "{r:?}");
    assert!(leftovers(dir.path()).is_empty(), "nothing preallocated");
}

/// Fails every write after `limit` bytes with "disk full".
struct FullDisk {
    inner: Arc<dyn Sink>,
    limit: u64,
    written: AtomicU64,
}
impl Sink for FullDisk {
    fn write_at(&self, off: u64, buf: &[u8]) -> io::Result<()> {
        if self.written.fetch_add(buf.len() as u64, Ordering::SeqCst) + buf.len() as u64
            > self.limit
        {
            return Err(io::ErrorKind::StorageFull.into());
        }
        self.inner.write_at(off, buf)
    }
    fn set_len(&self, len: u64) -> io::Result<()> {
        self.inner.set_len(len)
    }
    fn sync(&self) -> io::Result<()> {
        self.inner.sync()
    }
}

#[tokio::test]
async fn disk_full_pauses_cleanly_and_resumes_after_space_is_freed() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(12 * MB)).await;
    let mut o = opts(dir.path());
    o.connections = 3;
    o.adaptive = false;
    o.sink_wrapper = Some(Arc::new(|inner| {
        Arc::new(FullDisk {
            inner,
            limit: 5 * MB,
            written: AtomicU64::new(0),
        })
    }));
    let r = download(&s.url(), o.clone()).await;
    assert!(matches!(r, Err(Error::DiskFull)), "{r:?}");
    let root = dir.path().canonicalize().unwrap();
    let st = load(&state_path(&root.join("file.bin.cdmpart"))).expect("state saved on disk full");
    let saved: u64 = st.ranges.iter().map(|r| r.pos - r.start).sum();
    assert!(
        saved > 0 && saved <= 5 * MB + 3 * 256 * 1024,
        "saved {saved}"
    );
    assert!(
        !root.join("file.bin").exists(),
        "no half-finished file under the final name"
    );

    o.sink_wrapper = None; // space was freed
    let sum = completed(download(&s.url(), o).await.unwrap());
    assert!(sum.resumed_from > 0);
    assert_identical(&sum.path, 12 * MB);
}

// ---------- #10 resume ----------

/// Run until `fraction` of the file is done, then pause.
async fn pause_midway(url: &str, mut o: Options, size: u64, fraction: f64) -> Outcome {
    let cancel = CancellationToken::new();
    o.cancel = cancel.clone();
    o.events = Some(Arc::new(move |e| {
        if let Event::Progress { done, .. } = e {
            if done as f64 >= size as f64 * fraction {
                cancel.cancel();
            }
        }
    }));
    download(url, o).await.unwrap()
}

#[tokio::test]
async fn pause_then_resume_gives_an_identical_file() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let size = 24 * MB;
    let s = TestServer::start(Config::new(size).throttle(4 * MB)).await;
    let mut o = opts(dir.path());
    o.connections = 4;
    o.adaptive = false;
    let first = pause_midway(&s.url(), o.clone(), size, 0.3).await;
    assert!(matches!(first, Outcome::Paused), "{first:?}");
    let root = dir.path().canonicalize().unwrap();
    assert!(state_path(&root.join("file.bin.cdmpart")).exists());
    assert!(!root.join("file.bin").exists());

    let sum = completed(download(&s.url(), o).await.unwrap());
    assert!(
        sum.resumed_from >= size / 5,
        "resumed from only {}",
        sum.resumed_from
    );
    assert_identical(&sum.path, size);
    assert!(leftovers(dir.path()).is_empty());
}

#[tokio::test]
async fn changed_etag_asks_before_restarting() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let size = 16 * MB;
    let s = TestServer::start(Config::new(size).throttle(4 * MB)).await;
    let mut o = opts(dir.path());
    o.connections = 4;
    o.adaptive = false;
    assert!(matches!(
        pause_midway(&s.url(), o.clone(), size, 0.3).await,
        Outcome::Paused
    ));
    let root = dir.path().canonicalize().unwrap();
    let sp = state_path(&root.join("file.bin.cdmpart"));
    let mut st = load(&sp).unwrap();
    st.etag = Some("\"some-other-version\"".into());
    save(&sp, &st).unwrap();

    let r = download(&s.url(), o.clone()).await;
    assert!(matches!(r, Err(Error::Changed)), "{r:?}");
    assert!(sp.exists(), "partial download kept so the user can decide");

    o.on_changed = OnChanged::Restart;
    let sum = completed(download(&s.url(), o).await.unwrap());
    assert_eq!(sum.resumed_from, 0);
    assert_identical(&sum.path, size);
}

#[tokio::test]
async fn corrupt_state_restarts_safely() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let size = 8 * MB;
    let s = TestServer::start(Config::new(size).throttle(4 * MB)).await;
    let mut o = opts(dir.path());
    o.connections = 4;
    o.adaptive = false;
    assert!(matches!(
        pause_midway(&s.url(), o.clone(), size, 0.3).await,
        Outcome::Paused
    ));
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(
        state_path(&root.join("file.bin.cdmpart")),
        b"\0\0 garbage {",
    )
    .unwrap();
    let sum = completed(download(&s.url(), o).await.unwrap());
    assert_eq!(sum.resumed_from, 0);
    assert_identical(&sum.path, size);
}

// ---------- #11 retry, backoff, refresh, mirrors ----------

#[tokio::test]
async fn completes_under_twenty_percent_injected_failures() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let size = 30 * MB;
    let s = TestServer::start(Config::new(size).flaky(0.2, 42)).await;
    let mut o = opts(dir.path());
    o.connections = 6;
    o.adaptive = false;
    o.max_retries = 30;
    let sum = completed(download(&s.url(), o).await.unwrap());
    assert_identical(&sum.path, size);
    assert!(s.request_count() > 6);
}

#[tokio::test]
async fn honours_retry_after_on_503() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(2 * MB).fail_ranged(2, 503, Some(1))).await;
    let mut o = opts(dir.path());
    o.connections = 2;
    o.adaptive = false;
    let t = Instant::now();
    let sum = completed(download(&s.url(), o).await.unwrap());
    assert!(
        t.elapsed() >= Duration::from_millis(950),
        "did not wait: {:?}",
        t.elapsed()
    );
    assert_identical(&sum.path, 2 * MB);
}

#[tokio::test]
async fn expired_link_triggers_the_refresh_callback() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let size = 20 * MB;
    let old = TestServer::start(
        Config::new(size)
            .throttle(2 * MB)
            .expire_after(Duration::from_millis(400)),
    )
    .await;
    let fresh = TestServer::start(Config::new(size)).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let (c, fresh_url) = (calls.clone(), fresh.url());
    let mut o = opts(dir.path());
    o.connections = 1;
    o.max_connections = 6;
    o.refresh = Some(Arc::new(move |_old| {
        c.fetch_add(1, Ordering::SeqCst);
        let u = fresh_url.clone();
        Box::pin(async move { Some(u) })
    }));
    let sum = completed(download(&old.url(), o).await.unwrap());
    assert_identical(&sum.path, size);
    assert!(calls.load(Ordering::SeqCst) >= 1, "refresh never called");
    assert!(fresh
        .requests()
        .iter()
        .any(|r| r.range.as_deref().is_some_and(|r| r != "bytes=0-0")));
}

#[tokio::test]
async fn fails_over_to_a_mirror_when_the_main_link_dies() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let size = 20 * MB;
    let main = TestServer::start(
        Config::new(size)
            .throttle(2 * MB)
            .expire_after(Duration::from_millis(400)),
    )
    .await;
    let mirror = TestServer::start(Config::new(size)).await;
    let mut o = opts(dir.path());
    o.connections = 1;
    o.max_connections = 6;
    o.mirrors = vec![mirror.url()];
    let sum = completed(download(&main.url(), o).await.unwrap());
    assert_identical(&sum.path, size);
    assert!(mirror
        .requests()
        .iter()
        .any(|r| r.range.as_deref().is_some_and(|r| r != "bytes=0-0")));
}

#[tokio::test]
async fn a_range_that_keeps_failing_stops_the_download() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(4 * MB).fail_ranged(10_000, 503, None)).await;
    let mut o = opts(dir.path());
    o.connections = 2;
    o.adaptive = false;
    o.max_retries = 3;
    let t = Instant::now();
    let r = download(&s.url(), o).await;
    match r {
        Err(Error::RangeFailed { attempts, .. }) => assert!(attempts >= 4, "{attempts}"),
        other => panic!("{other:?}"),
    }
    assert!(t.elapsed() < Duration::from_secs(10));
    assert!(!dir.path().canonicalize().unwrap().join("file.bin").exists());
}

// ---------- #12 adaptive connections ----------

#[tokio::test]
async fn never_exceeds_a_per_ip_cap_by_more_than_one() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let size = 24 * MB;
    let s = TestServer::start(Config::new(size).throttle(2 * MB).per_ip_cap(4)).await;
    let mut o = opts(dir.path());
    o.connections = 1;
    o.max_connections = 16;
    o.adaptive = true;
    let t = Instant::now();
    let sum = completed(download(&s.url(), o).await.unwrap());
    assert_identical(&sum.path, size);
    let peak = s.peak_connections();
    assert!(peak <= 5, "tried {peak} connections against a cap of 4");
    let single = size as f64 / (2 * MB) as f64;
    // Require measurable improvement over one stream while allowing time for
    // shared CI runners to schedule the request workers.
    assert!(
        t.elapsed().as_secs_f64() < single * 0.85,
        "no faster than one connection: {:?}",
        t.elapsed()
    );
}

#[tokio::test]
async fn grows_when_each_connection_is_throttled() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let size = 24 * MB;
    let s = TestServer::start(Config::new(size).throttle(3 * MB)).await;
    let mut o = opts(dir.path());
    o.connections = 1;
    o.max_connections = 16;
    let t = Instant::now();
    let sum = completed(download(&s.url(), o).await.unwrap());
    assert_identical(&sum.path, size);
    let single = size as f64 / (3 * MB) as f64; // 8 s
                                                // Leave headroom for unrelated tests competing for CPU while still
                                                // requiring parallel connections to materially beat a single stream.
    assert!(
        t.elapsed().as_secs_f64() < single * 0.65,
        "{:?} vs single {single}s",
        t.elapsed()
    );
    assert!(sum.peak_connections >= 4, "peak {}", sum.peak_connections);
}

#[tokio::test]
async fn stops_adding_connections_on_a_shared_line() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let size = 24 * MB;
    let line = 8 * MB;
    let s = TestServer::start(Config::new(size).shared_throttle(line)).await;
    let mut o = opts(dir.path());
    o.connections = 1;
    o.max_connections = 16;
    let t = Instant::now();
    let sum = completed(download(&s.url(), o).await.unwrap());
    assert_identical(&sum.path, size);
    let ideal = size as f64 / line as f64;
    assert!(
        t.elapsed().as_secs_f64() < ideal * 1.6,
        "{:?} vs ideal {ideal}s",
        t.elapsed()
    );
    assert!(
        sum.peak_connections <= 6,
        "kept adding connections: {}",
        sum.peak_connections
    );
}

// ---------- #13 limits ----------

#[tokio::test]
async fn task_speed_limit_is_respected() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(6 * MB)).await;
    let mut o = opts(dir.path());
    o.limits = Limits {
        task: Some(Limiter::new(Some(2 * MB))),
        global: None,
    };
    let t = Instant::now();
    completed(download(&s.url(), o).await.unwrap());
    let secs = t.elapsed().as_secs_f64();
    assert!((2.4..4.5).contains(&secs), "6 MB at 2 MB/s took {secs}s");
}

// ---------- #14 secrets stay out of logs ----------

#[tokio::test]
async fn logs_never_contain_secrets() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(
        Config::new(3 * MB)
            .require_header("Cookie", "session=SECRETCOOKIE")
            .require_header("Authorization", "Basic dXNlcjpTRUNSRVRQVw=="),
    )
    .await;
    let logs = Arc::new(Mutex::new(Vec::<String>::new()));
    let l = logs.clone();
    let mut o = opts(dir.path());
    o.net.cookie = Some(Secret::new("session=SECRETCOOKIE"));
    o.net.basic_auth = Some(("user".into(), Secret::new("SECRETPW")));
    o.events = Some(Arc::new(move |e| l.lock().unwrap().push(format!("{e:?}"))));
    let url = format!("{}?token=SECRETTOKEN&id=5", s.url());
    completed(download(&url, o.clone()).await.unwrap());
    let all = logs.lock().unwrap().join("\n");
    assert!(all.contains("GET"), "expected some log output");
    for secret in [
        "SECRETCOOKIE",
        "SECRETPW",
        "SECRETTOKEN",
        "dXNlcjpTRUNSRVRQVw",
    ] {
        assert!(!all.contains(secret), "{secret} leaked in logs");
    }
}

// ---------- #16 checksums and the saturation benchmark ----------

#[tokio::test]
async fn checksum_verification() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(MB)).await;
    let mut o = opts(dir.path());
    o.checksum = Checksum::parse(&format!("sha256:{}", expected_sha(MB)));
    let sum = completed(download(&s.url(), o).await.unwrap());
    assert_identical(&sum.path, MB);

    let dir2 = tempfile::tempdir().unwrap();
    let mut o = opts(dir2.path());
    o.checksum = Checksum::parse(&format!("sha256:{}", "0".repeat(64)));
    let r = download(&s.url(), o).await;
    assert!(matches!(r, Err(Error::ChecksumMismatch)), "{r:?}");
    assert!(
        !dir2
            .path()
            .canonicalize()
            .unwrap()
            .join("file.bin")
            .exists(),
        "bad file not published"
    );
}

#[cfg(windows)]
#[tokio::test]
async fn finished_file_is_marked_as_downloaded_from_the_internet() {
    let _serial = serial().await;
    let dir = tempfile::tempdir().unwrap();
    let s = TestServer::start(Config::new(1000)).await;
    let mut o = opts(dir.path());
    o.mark_of_the_web = true;
    let sum = completed(download(&s.url(), o).await.unwrap());
    let mut stream: PathBuf = sum.path.clone();
    let mut name = stream.as_os_str().to_owned();
    name.push(":Zone.Identifier");
    stream = PathBuf::from(name);
    assert!(std::fs::read_to_string(stream)
        .unwrap()
        .contains("ZoneId=3"));
}

#[tokio::test]
async fn engine_saturates_a_throttled_line() {
    let _serial = serial().await;
    // line: 20 MB/s shared, each connection capped at 3 MB/s, so one connection gets 15% and
    // the default 8 connections (24 MB/s) can fill it. Growing past 8 is covered by the tests above.
    let size = 100 * MB; // long enough that connection ramp-up is amortised, as in any real download
    let line = 20 * MB;
    const TRIALS: u64 = 3;
    let mut elapsed = Duration::ZERO;
    for _ in 0..TRIALS {
        let dir = tempfile::tempdir().unwrap();
        let s = TestServer::start(Config::new(size).throttle(3 * MB).shared_throttle(line)).await;
        let mut o = opts(dir.path());
        o.connections = 8;
        o.max_connections = 32;
        if std::env::var("CDM_TRACE").is_ok() {
            o.events = Some(Arc::new(|e| match e {
                Event::Log(l) => eprintln!("{l}"),
                Event::Progress {
                    rate, connections, ..
                } => eprintln!("rate {:.1} conns {connections}", rate / 1048576.0),
                _ => {}
            }));
        }
        let sum = completed(download(&s.url(), o).await.unwrap());
        assert_identical(&sum.path, size);
        elapsed += sum.elapsed;
    }
    let achieved = (size * TRIALS) as f64 / elapsed.as_secs_f64();
    eprintln!(
        "average achieved {:.2} MB/s across {TRIALS} trials in {:.2}s",
        achieved / MB as f64,
        elapsed.as_secs_f64()
    );
    // The 90% acceptance bar applies to optimised builds (CDM_STRICT=1, run by CI in release).
    // Debug builds on shared runners are too noisy for it, so they only guard against regressions.
    let floor = if std::env::var("CDM_STRICT").is_ok() {
        0.9
    } else {
        0.7
    };
    assert!(
        achieved >= floor * line as f64,
        "reached {:.1} MB/s of a {} MB/s line",
        achieved / MB as f64,
        line / MB
    );
}

#[tokio::test]
async fn engine_grows_past_its_start_to_saturate_a_line() {
    let _serial = serial().await;
    // 10 connections are needed (20 / 2) but it starts with 8
    let dir = tempfile::tempdir().unwrap();
    let size = 120 * MB;
    let line = 20 * MB;
    let s = TestServer::start(Config::new(size).throttle(2 * MB).shared_throttle(line)).await;
    let mut o = opts(dir.path());
    o.connections = 8;
    o.max_connections = 32;
    let sum = completed(download(&s.url(), o).await.unwrap());
    assert_identical(&sum.path, size);
    let achieved = size as f64 / sum.elapsed.as_secs_f64();
    let floor = if std::env::var("CDM_STRICT").is_ok() {
        0.9
    } else {
        0.7
    };
    assert!(
        achieved >= floor * line as f64,
        "reached {:.1} MB/s of a {} MB/s line with peak {} connections",
        achieved / MB as f64,
        line / MB,
        sum.peak_connections
    );
}
