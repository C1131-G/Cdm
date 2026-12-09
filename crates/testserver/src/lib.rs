//! Deterministic HTTP/1.1 test server for engine tests.
//!
//! Body byte `i` is [`body_byte`]`(i)`, so any received range can be verified without storing
//! the file. Behaviors are toggled through [`Config`]; see the crate README.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// Value of body byte at `index`.
pub fn body_byte(index: u64) -> u8 {
    (index % 251) as u8
}

/// The whole body of `size` bytes (convenience for hashing in tests).
pub fn body(size: u64) -> Vec<u8> {
    (0..size).map(body_byte).collect()
}

/// Server behavior. Build with [`Config::new`] and the chained setters.
#[derive(Clone, Debug)]
pub struct Config {
    size: u64,
    accept_ranges: bool,
    lie_about_ranges: bool,
    throttle_bps: Option<u64>,
    shared_bps: Option<u64>,
    drop_at: Option<u64>,
    etag_change_after: Option<usize>,
    expire_after: Option<Duration>,
    per_ip_cap: Option<usize>,
    block_head: bool,
    disposition: Option<String>,
    unknown_size: bool,
    flaky: Option<(f64, u64)>,
    fail_first: Option<(usize, u16, Option<u64>)>,
    fail_ranged: Option<(usize, u16, Option<u64>)>,
    require: Vec<(String, String)>,
    redirect_target: Option<String>,
}

impl Config {
    /// Serve a body of `size` bytes with range support and no faults.
    pub fn new(size: u64) -> Self {
        Self {
            size,
            accept_ranges: true,
            lie_about_ranges: false,
            throttle_bps: None,
            shared_bps: None,
            drop_at: None,
            etag_change_after: None,
            expire_after: None,
            per_ip_cap: None,
            block_head: false,
            disposition: None,
            unknown_size: false,
            flaky: None,
            fail_first: None,
            fail_ranged: None,
            require: Vec::new(),
            redirect_target: None,
        }
    }
    /// Ignore `Range` headers and do not advertise `Accept-Ranges`.
    pub fn ignore_ranges(mut self) -> Self {
        self.accept_ranges = false;
        self
    }
    /// Advertise `Accept-Ranges: bytes` but answer every `Range` request with `200` and the full body.
    pub fn lie_about_ranges(mut self) -> Self {
        self.lie_about_ranges = true;
        self
    }
    /// Limit each response body to about `bytes_per_second` (per connection).
    pub fn throttle(mut self, bytes_per_second: u64) -> Self {
        self.throttle_bps = Some(bytes_per_second);
        self
    }
    /// Limit all response bodies together to about `bytes_per_second` (a shared line).
    pub fn shared_throttle(mut self, bytes_per_second: u64) -> Self {
        self.shared_bps = Some(bytes_per_second);
        self
    }
    /// Close the connection after sending `byte` body bytes of a response.
    pub fn drop_at(mut self, byte: u64) -> Self {
        self.drop_at = Some(byte);
        self
    }
    /// ETag is `"v1"` for the first `requests` requests, then `"v2"`.
    pub fn etag_change_after(mut self, requests: usize) -> Self {
        self.etag_change_after = Some(requests);
        self
    }
    /// Answer 403 once `after` has passed since the server started.
    pub fn expire_after(mut self, after: Duration) -> Self {
        self.expire_after = Some(after);
        self
    }
    /// Answer `HEAD` with 405 (GET still works).
    pub fn block_head(mut self) -> Self {
        self.block_head = true;
        self
    }
    /// Send `Content-Disposition: <value>` on every file response.
    pub fn content_disposition(mut self, value: &str) -> Self {
        self.disposition = Some(value.to_string());
        self
    }
    /// Omit `Content-Length` and `Accept-Ranges`; ignore `Range`.
    pub fn unknown_size(mut self) -> Self {
        self.unknown_size = true;
        self.accept_ranges = false;
        self
    }
    /// Answer 429 when an IP already has `cap` requests in flight.
    pub fn per_ip_cap(mut self, cap: usize) -> Self {
        self.per_ip_cap = Some(cap);
        self
    }
    /// Each `GET` fails with probability `rate` (half answer 503, half drop mid-body).
    /// Deterministic for a given `seed`.
    pub fn flaky(mut self, rate: f64, seed: u64) -> Self {
        self.flaky = Some((rate, seed.max(1)));
        self
    }
    /// The first `n` requests (any method) answer `status`, with `Retry-After` if given.
    pub fn fail_first(mut self, n: usize, status: u16, retry_after_secs: Option<u64>) -> Self {
        self.fail_first = Some((n, status, retry_after_secs));
        self
    }
    /// The first `n` `GET` requests whose `Range` is not the probe's `bytes=0-0` answer `status`.
    pub fn fail_ranged(mut self, n: usize, status: u16, retry_after_secs: Option<u64>) -> Self {
        self.fail_ranged = Some((n, status, retry_after_secs));
        self
    }
    /// Require a request header (name is case-insensitive, value must match exactly).
    /// Missing or wrong: `401` for `authorization`, otherwise `403`.
    pub fn require_header(mut self, name: &str, value: &str) -> Self {
        self.require
            .push((name.to_ascii_lowercase(), value.to_string()));
        self
    }
    /// Make `/redirect` point at this (possibly absolute) location instead of `/file.bin`.
    pub fn redirect_target(mut self, location: &str) -> Self {
        self.redirect_target = Some(location.to_string());
        self
    }
}

/// What the server saw for one request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestRecord {
    /// HTTP method.
    pub method: String,
    /// Request path.
    pub path: String,
    /// `Range` header, if any.
    pub range: Option<String>,
    /// `Accept-Encoding` header, if any.
    pub accept_encoding: Option<String>,
    /// All headers, names lowercased.
    pub headers: Vec<(String, String)>,
}

impl RequestRecord {
    /// Value of a header (name case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.as_str())
    }
}

struct State {
    log: Mutex<Vec<RequestRecord>>,
    config: Config,
    started: Instant,
    requests: AtomicUsize,
    in_flight: Mutex<HashMap<IpAddr, usize>>,
    ranged_failures: AtomicUsize,
    connections: AtomicUsize,
    peak_connections: AtomicUsize,
    shared_next: Mutex<Option<tokio::time::Instant>>,
    rng: AtomicU64,
}

impl State {
    /// xorshift64*, deterministic from the configured seed.
    fn random(&self) -> f64 {
        let mut x = self.rng.load(Ordering::SeqCst);
        loop {
            let mut n = x;
            n ^= n >> 12;
            n ^= n << 25;
            n ^= n >> 27;
            match self
                .rng
                .compare_exchange(x, n, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => {
                    let v = n.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11;
                    return v as f64 / (1u64 << 53) as f64;
                }
                Err(cur) => x = cur,
            }
        }
    }
}

/// A running server bound to a random local port. Stops when dropped.
pub struct TestServer {
    addr: SocketAddr,
    state: Arc<State>,
    task: JoinHandle<()>,
}

impl TestServer {
    /// Start listening on `127.0.0.1:0`.
    pub async fn start(config: Config) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let seed = config.flaky.map(|f| f.1).unwrap_or(1);
        let state = Arc::new(State {
            log: Mutex::new(Vec::new()),
            config,
            started: Instant::now(),
            requests: AtomicUsize::new(0),
            in_flight: Mutex::new(Default::default()),
            ranged_failures: AtomicUsize::new(0),
            connections: AtomicUsize::new(0),
            peak_connections: AtomicUsize::new(0),
            shared_next: Mutex::new(None),
            rng: AtomicU64::new(seed),
        });
        let st = state.clone();
        let task = tokio::spawn(async move {
            while let Ok((sock, peer)) = listener.accept().await {
                let st = st.clone();
                let now = st.connections.fetch_add(1, Ordering::SeqCst) + 1;
                st.peak_connections.fetch_max(now, Ordering::SeqCst);
                tokio::spawn(async move {
                    let _ = handle(sock, peer.ip(), st.clone()).await;
                    st.connections.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        Self { addr, state, task }
    }

    /// URL of the served file.
    pub fn url(&self) -> String {
        format!("http://{}/file.bin", self.addr)
    }

    /// URL of another path on this server (`/redirect` redirects, `/missing` is 404).
    pub fn url_for(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    /// `host:port` the server listens on.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Every request received so far, oldest first.
    pub fn requests(&self) -> Vec<RequestRecord> {
        self.state.log.lock().unwrap().clone()
    }

    /// Requests received so far (HEAD and GET).
    pub fn request_count(&self) -> usize {
        self.state.requests.load(Ordering::SeqCst)
    }

    /// Most TCP connections open at the same moment.
    pub fn peak_connections(&self) -> usize {
        self.state.peak_connections.load(Ordering::SeqCst)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct FlightGuard<'a>(&'a State, IpAddr);
impl Drop for FlightGuard<'_> {
    fn drop(&mut self) {
        let mut m = self.0.in_flight.lock().unwrap();
        if let Some(n) = m.get_mut(&self.1) {
            *n = n.saturating_sub(1);
        }
    }
}

async fn respond(
    sock: &mut TcpStream,
    code: u16,
    reason: &str,
    extra: &[(&str, String)],
) -> std::io::Result<()> {
    let mut head =
        format!("HTTP/1.1 {code} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n");
    for (k, v) in extra {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    sock.write_all(head.as_bytes()).await
}

fn parse_range(value: &str, size: u64) -> Option<(u64, u64)> {
    let spec = value.trim().strip_prefix("bytes=")?;
    let (a, b) = spec.split_once('-')?;
    let start: u64 = a.trim().parse().ok()?;
    let end: u64 = if b.trim().is_empty() {
        size.checked_sub(1)?
    } else {
        b.trim().parse::<u64>().ok()?.min(size.checked_sub(1)?)
    };
    (start <= end && start < size).then_some((start, end))
}

/// Wait until the shared line has room for `n` more bytes.
async fn shared_pace(st: &State, bps: u64, n: u64) {
    let dur = Duration::from_secs_f64(n as f64 / bps as f64);
    let done_at = {
        let mut next = st.shared_next.lock().unwrap();
        let now = tokio::time::Instant::now();
        // Keep the line's absolute schedule. If the runtime wakes late, restarting
        // from `now` makes scheduler delay look like a slower network forever.
        let start = next.unwrap_or(now);
        *next = Some(start + dur);
        start + dur
    };
    tokio::time::sleep_until(done_at).await;
}

async fn handle(mut sock: TcpStream, ip: IpAddr, st: Arc<State>) -> std::io::Result<()> {
    let (read, _) = sock.split();
    let mut reader = BufReader::new(read);
    let mut line = String::new();
    reader.read_line(&mut line).await?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("/").to_string();
    let mut headers: Vec<(String, String)> = Vec::new();
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).await? == 0 || h == "\r\n" || h == "\n" {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    drop(reader);
    let hdr = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    };
    let range = hdr("range");
    let if_range = hdr("if-range");

    let n = st.requests.fetch_add(1, Ordering::SeqCst);
    let cfg = &st.config;
    st.log.lock().unwrap().push(RequestRecord {
        method: method.clone(),
        path: path.clone(),
        range: range.clone(),
        accept_encoding: hdr("accept-encoding"),
        headers: headers.clone(),
    });
    if path == "/redirect" {
        let target = cfg.redirect_target.clone().unwrap_or("/file.bin".into());
        return respond(&mut sock, 302, "Found", &[("Location", target)]).await;
    }
    if path == "/missing" {
        return respond(&mut sock, 404, "Not Found", &[]).await;
    }
    if method == "HEAD" && cfg.block_head {
        return respond(&mut sock, 405, "Method Not Allowed", &[]).await;
    }
    if let Some(after) = cfg.expire_after {
        if st.started.elapsed() >= after {
            return respond(&mut sock, 403, "Forbidden", &[]).await;
        }
    }
    let mut required = cfg.require.clone();
    required.sort_by_key(|(n, _)| n != "authorization"); // credentials are checked first
    for (name, want) in &required {
        if hdr(name).as_deref() != Some(want.as_str()) {
            return if name == "authorization" {
                respond(
                    &mut sock,
                    401,
                    "Unauthorized",
                    &[("WWW-Authenticate", "Basic realm=\"test\"".into())],
                )
                .await
            } else {
                respond(&mut sock, 403, "Forbidden", &[]).await
            };
        }
    }
    if let Some((count, status, retry)) = cfg.fail_first {
        if n < count {
            let extra: Vec<(&str, String)> = retry
                .map(|s| vec![("Retry-After", s.to_string())])
                .unwrap_or_default();
            return respond(&mut sock, status, "Injected Failure", &extra).await;
        }
    }
    if let Some((count, status, retry)) = cfg.fail_ranged {
        let ranged = method == "GET" && range.as_deref().is_some_and(|r| r != "bytes=0-0");
        if ranged && st.ranged_failures.fetch_add(1, Ordering::SeqCst) < count {
            let extra: Vec<(&str, String)> = retry
                .map(|s| vec![("Retry-After", s.to_string())])
                .unwrap_or_default();
            return respond(&mut sock, status, "Injected Failure", &extra).await;
        }
    }
    let admitted = {
        let mut m = st.in_flight.lock().unwrap();
        let cur = m.entry(ip).or_insert(0);
        if cfg.per_ip_cap.is_some_and(|cap| *cur >= cap) {
            false
        } else {
            *cur += 1;
            true
        }
    };
    if !admitted {
        return respond(&mut sock, 429, "Too Many Requests", &[]).await;
    }
    let _guard = FlightGuard(&st, ip);

    // Flaky: decide this request's fate up front.
    let mut flaky_drop_at: Option<f64> = None;
    if let Some((rate, _)) = cfg.flaky {
        if method == "GET" && st.random() < rate {
            if st.random() < 0.5 {
                return respond(&mut sock, 503, "Service Unavailable", &[]).await;
            }
            flaky_drop_at = Some(st.random());
        }
    }

    let etag = match cfg.etag_change_after {
        Some(limit) if n >= limit => "\"v2\"",
        _ => "\"v1\"",
    };
    // If-Range: a stale validator means "send the whole thing".
    let range_ok = if_range.as_deref().is_none_or(|v| v == etag);
    let size = cfg.size;
    let mut head = String::new();
    let (start, end);
    match range
        .as_deref()
        .filter(|_| cfg.accept_ranges && !cfg.lie_about_ranges && range_ok)
    {
        Some(r) => match parse_range(r, size) {
            Some((s, e)) => {
                (start, end) = (s, e);
                head.push_str("HTTP/1.1 206 Partial Content\r\n");
                head.push_str(&format!("Content-Range: bytes {s}-{e}/{size}\r\n"));
            }
            None => {
                return respond(
                    &mut sock,
                    416,
                    "Range Not Satisfiable",
                    &[("Content-Range", format!("bytes */{size}"))],
                )
                .await;
            }
        },
        None => {
            (start, end) = (0, size.saturating_sub(1));
            head.push_str("HTTP/1.1 200 OK\r\n");
        }
    }
    let len = if size == 0 { 0 } else { end - start + 1 };
    if cfg.accept_ranges {
        head.push_str("Accept-Ranges: bytes\r\n");
    }
    head.push_str(&format!(
        "ETag: {etag}\r\nContent-Type: application/octet-stream\r\n"
    ));
    if !cfg.unknown_size {
        head.push_str(&format!("Content-Length: {len}\r\n"));
    }
    if let Some(d) = &cfg.disposition {
        head.push_str(&format!("Content-Disposition: {d}\r\n"));
    }
    head.push_str("Connection: close\r\n\r\n");
    sock.write_all(head.as_bytes()).await?;
    if method == "HEAD" {
        return Ok(());
    }

    let fastest = [cfg.throttle_bps, cfg.shared_bps]
        .into_iter()
        .flatten()
        .max();
    // Aim for about 20 ms of data at the fastest configured rate. Small chunks
    // make shared pacing sensitive to Windows timer granularity when many
    // per-connection-limited workers also share a faster aggregate line.
    let chunk: u64 = fastest.map_or(64 * 1024, |r| (r / 50).clamp(1024, 1024 * 1024));
    let drop_at = cfg
        .drop_at
        .or(flaky_drop_at.map(|f| ((len as f64) * f) as u64));
    let mut sent = 0u64;
    let began = tokio::time::Instant::now();
    while sent < len {
        let mut n = chunk.min(len - sent);
        if let Some(d) = drop_at {
            if sent >= d {
                return Ok(()); // close mid-body
            }
            n = n.min(d - sent);
        }
        let buf: Vec<u8> = (0..n).map(|i| body_byte(start + sent + i)).collect();
        sock.write_all(&buf).await?;
        sent += n;
        if let Some(bps) = cfg.shared_bps {
            shared_pace(&st, bps, n).await;
        }
        if let Some(bps) = cfg.throttle_bps {
            // Pace against the schedule, not per chunk, so generation time and timer
            // granularity do not slow the connection below its configured rate.
            tokio::time::sleep_until(began + Duration::from_secs_f64(sent as f64 / bps as f64))
                .await;
        }
    }
    sock.shutdown().await
}
