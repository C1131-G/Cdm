//! Deterministic HTTP/1.1 test server for engine tests.
//!
//! Body byte `i` is [`body_byte`]`(i)`, so any received range can be verified without storing
//! the file. Behaviors are toggled through [`Config`]; see the crate README.

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// Value of body byte at `index`.
pub fn body_byte(index: u64) -> u8 {
    (index % 251) as u8
}

/// Server behavior. Build with [`Config::new`] and the chained setters.
#[derive(Clone, Debug)]
pub struct Config {
    size: u64,
    accept_ranges: bool,
    throttle_bps: Option<u64>,
    drop_at: Option<u64>,
    etag_change_after: Option<usize>,
    expire_after: Option<Duration>,
    per_ip_cap: Option<usize>,
    block_head: bool,
    lie_about_ranges: bool,
    disposition: Option<String>,
    unknown_size: bool,
}

impl Config {
    /// Serve a body of `size` bytes with range support and no faults.
    pub fn new(size: u64) -> Self {
        Self {
            size,
            accept_ranges: true,
            throttle_bps: None,
            drop_at: None,
            etag_change_after: None,
            expire_after: None,
            per_ip_cap: None,
            block_head: false,
            lie_about_ranges: false,
            disposition: None,
            unknown_size: false,
        }
    }
    /// Ignore `Range` headers and do not advertise `Accept-Ranges`.
    pub fn ignore_ranges(mut self) -> Self {
        self.accept_ranges = false;
        self
    }
    /// Limit each response body to about `bytes_per_second`.
    pub fn throttle(mut self, bytes_per_second: u64) -> Self {
        self.throttle_bps = Some(bytes_per_second);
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
    /// Advertise `Accept-Ranges: bytes` but answer every `Range` request with `200` and the full body.
    pub fn lie_about_ranges(mut self) -> Self {
        self.lie_about_ranges = true;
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
}

struct State {
    log: Mutex<Vec<RequestRecord>>,
    config: Config,
    started: Instant,
    requests: AtomicUsize,
    in_flight: Mutex<std::collections::HashMap<IpAddr, usize>>,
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
        let state = Arc::new(State {
            log: Mutex::new(Vec::new()),
            config,
            started: Instant::now(),
            requests: AtomicUsize::new(0),
            in_flight: Mutex::new(Default::default()),
        });
        let st = state.clone();
        let task = tokio::spawn(async move {
            while let Ok((sock, peer)) = listener.accept().await {
                let st = st.clone();
                tokio::spawn(async move {
                    let _ = handle(sock, peer.ip(), st).await;
                });
            }
        });
        Self { addr, state, task }
    }

    /// URL of the served file.
    pub fn url(&self) -> String {
        format!("http://{}/file.bin", self.addr)
    }

    /// URL of another path on this server (`/redirect` redirects to the file, `/missing` is 404).
    pub fn url_for(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    /// Every request received so far, oldest first.
    pub fn requests(&self) -> Vec<RequestRecord> {
        self.state.log.lock().unwrap().clone()
    }

    /// Requests received so far (HEAD and GET).
    pub fn request_count(&self) -> usize {
        self.state.requests.load(Ordering::SeqCst)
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

async fn status_only(sock: &mut TcpStream, code: u16, reason: &str) -> std::io::Result<()> {
    let head =
        format!("HTTP/1.1 {code} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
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

async fn handle(mut sock: TcpStream, ip: IpAddr, st: Arc<State>) -> std::io::Result<()> {
    let (read, _) = sock.split();
    let mut reader = BufReader::new(read);
    let mut line = String::new();
    reader.read_line(&mut line).await?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("/").to_string();
    let mut range = None;
    let mut accept_encoding = None;
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).await? == 0 || h == "\r\n" || h == "\n" {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            if k.eq_ignore_ascii_case("range") {
                range = Some(v.trim().to_string());
            } else if k.eq_ignore_ascii_case("accept-encoding") {
                accept_encoding = Some(v.trim().to_string());
            }
        }
    }
    drop(reader);

    let n = st.requests.fetch_add(1, Ordering::SeqCst);
    let cfg = &st.config;
    st.log.lock().unwrap().push(RequestRecord {
        method: method.clone(),
        path: path.clone(),
        range: range.clone(),
        accept_encoding,
    });
    if path == "/redirect" {
        let h = "HTTP/1.1 302 Found
Location: /file.bin
Content-Length: 0
Connection: close

";
        return sock.write_all(h.as_bytes()).await;
    }
    if path == "/missing" {
        return status_only(&mut sock, 404, "Not Found").await;
    }
    if method == "HEAD" && cfg.block_head {
        return status_only(&mut sock, 405, "Method Not Allowed").await;
    }

    if let Some(after) = cfg.expire_after {
        if st.started.elapsed() >= after {
            return status_only(&mut sock, 403, "Forbidden").await;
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
        return status_only(&mut sock, 429, "Too Many Requests").await;
    }
    let _guard = FlightGuard(&st, ip);

    let etag = match cfg.etag_change_after {
        Some(limit) if n >= limit => "\"v2\"",
        _ => "\"v1\"",
    };
    let size = cfg.size;
    let mut head = String::new();
    let (start, end);
    match range
        .as_deref()
        .filter(|_| cfg.accept_ranges && !cfg.lie_about_ranges)
    {
        Some(r) => match parse_range(r, size) {
            Some((s, e)) => {
                (start, end) = (s, e);
                head.push_str("HTTP/1.1 206 Partial Content\r\n");
                head.push_str(&format!("Content-Range: bytes {s}-{e}/{size}\r\n"));
            }
            None => {
                let h = format!(
                    "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{size}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                return sock.write_all(h.as_bytes()).await;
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
        "ETag: {etag}
Content-Type: application/octet-stream
"
    ));
    if !cfg.unknown_size {
        head.push_str(&format!(
            "Content-Length: {len}
"
        ));
    }
    if let Some(d) = &cfg.disposition {
        head.push_str(&format!(
            "Content-Disposition: {d}
"
        ));
    }
    head.push_str(
        "Connection: close

",
    );
    sock.write_all(head.as_bytes()).await?;
    if method == "HEAD" {
        return Ok(());
    }

    const CHUNK: u64 = 8 * 1024;
    let mut sent = 0u64;
    while sent < len {
        let mut n = CHUNK.min(len - sent);
        if let Some(d) = cfg.drop_at {
            if sent >= d {
                return Ok(()); // close mid-body
            }
            n = n.min(d - sent);
        }
        let buf: Vec<u8> = (0..n).map(|i| body_byte(start + sent + i)).collect();
        sock.write_all(&buf).await?;
        sent += n;
        if let Some(bps) = cfg.throttle_bps {
            tokio::time::sleep(Duration::from_secs_f64(n as f64 / bps as f64)).await;
        }
    }
    sock.shutdown().await
}
