//! A loopback-only, token-gated HTTP range server for external players.
//! Each registration gets its own expiring token; clients never learn a filesystem path.

use core_torrent::TorrentManager;
use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use uuid::Uuid;

/// Crate name, used by the smoke test.
pub const CRATE: &str = "core-stream";

type Reader = Pin<Box<dyn AsyncRead + Send>>;
type OpenFuture<'a> = Pin<Box<dyn Future<Output = io::Result<Reader>> + Send + 'a>>;

/// A byte-addressable source. Opens a fresh reader at the requested offset for every request.
pub trait StreamSource: Send + Sync + 'static {
    fn len(&self) -> u64;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn content_type(&self) -> &str {
        "application/octet-stream"
    }
    fn open(&self, offset: u64) -> OpenFuture<'_>;
}

/// A normal on-disk file source.
pub struct DiskFileSource {
    path: std::path::PathBuf,
    len: u64,
    content_type: String,
}

impl DiskFileSource {
    pub async fn new(path: impl Into<std::path::PathBuf>) -> io::Result<Self> {
        let path = path.into();
        let len = tokio::fs::metadata(&path).await?.len();
        let content_type = mime_guess::from_path(&path)
            .first_or_octet_stream()
            .to_string();
        Ok(Self {
            path,
            len,
            content_type,
        })
    }
}

impl StreamSource for DiskFileSource {
    fn len(&self) -> u64 {
        self.len
    }
    fn content_type(&self) -> &str {
        &self.content_type
    }
    fn open(&self, offset: u64) -> OpenFuture<'_> {
        Box::pin(async move {
            let mut file = tokio::fs::File::open(&self.path).await?;
            file.seek(std::io::SeekFrom::Start(offset)).await?;
            Ok(Box::pin(file) as Reader)
        })
    }
}

/// Reads through librqbit's piece-aware stream, so an external player waits for missing pieces
/// instead of reading sparse-file zeroes while a torrent is still downloading.
pub struct TorrentFileSource {
    manager: Arc<TorrentManager>,
    torrent_id: usize,
    file_id: usize,
    len: u64,
    content_type: String,
}

impl TorrentFileSource {
    pub fn new(manager: Arc<TorrentManager>, torrent_id: usize, file_id: usize, len: u64) -> Self {
        let content_type = manager
            .info(torrent_id)
            .ok()
            .and_then(|i| i.files.into_iter().find(|f| f.index == file_id))
            .map(|f| {
                mime_guess::from_path(f.path)
                    .first_or_octet_stream()
                    .to_string()
            })
            .unwrap_or_else(|| "application/octet-stream".into());
        Self {
            manager,
            torrent_id,
            file_id,
            len,
            content_type,
        }
    }
}

impl StreamSource for TorrentFileSource {
    fn len(&self) -> u64 {
        self.len
    }
    fn content_type(&self) -> &str {
        &self.content_type
    }
    fn open(&self, offset: u64) -> OpenFuture<'_> {
        Box::pin(async move {
            let (_, stream) = self
                .manager
                .stream_file_at(self.torrent_id, self.file_id, offset)
                .await
                .map_err(|e| io::Error::other(e.to_string()))?;
            Ok(stream)
        })
    }
}

#[derive(Debug, Clone)]
pub struct StreamUrl {
    pub url: String,
    pub expires_at: Instant,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("stream server must bind to IPv4 loopback")]
    NonLoopback,
    #[error("stream server I/O: {0}")]
    Io(#[from] io::Error),
    #[error("token lifetime must be between one second and fifteen minutes")]
    InvalidLifetime,
    #[error("no stream registration {0}")]
    NoStream(String),
}

struct Entry {
    token: String,
    expires: Instant,
    source: Arc<dyn StreamSource>,
}

/// Running loopback HTTP server. Drop it to stop accepting requests.
pub struct StreamServer {
    addr: SocketAddr,
    entries: Arc<RwLock<HashMap<String, Entry>>>,
    shutdown: tokio_util::sync::CancellationToken,
}

impl StreamServer {
    pub async fn bind() -> Result<Arc<Self>, Error> {
        Self::bind_addr(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).await
    }

    pub async fn bind_addr(addr: SocketAddr) -> Result<Arc<Self>, Error> {
        if addr.ip() != IpAddr::V4(Ipv4Addr::LOCALHOST) {
            return Err(Error::NonLoopback);
        }
        let listener = TcpListener::bind(addr).await?;
        let addr = listener.local_addr()?;
        let entries = Arc::new(RwLock::new(HashMap::new()));
        let shutdown = tokio_util::sync::CancellationToken::new();
        let service = Arc::new(Self {
            addr,
            entries: entries.clone(),
            shutdown: shutdown.clone(),
        });
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    accepted = listener.accept() => match accepted {
                        Ok((socket, _)) => { let entries = entries.clone(); tokio::spawn(async move { let _ = serve(socket, addr, entries).await; }); }
                        Err(_) => break,
                    }
                }
            }
        });
        Ok(service)
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn register_torrent_file(
        &self,
        manager: Arc<TorrentManager>,
        torrent_id: usize,
        file_id: usize,
        len: u64,
        lifetime: Duration,
    ) -> Result<StreamUrl, Error> {
        self.register(
            Arc::new(TorrentFileSource::new(manager, torrent_id, file_id, len)),
            lifetime,
        )
    }

    pub fn register(
        &self,
        source: Arc<dyn StreamSource>,
        lifetime: Duration,
    ) -> Result<StreamUrl, Error> {
        if lifetime < Duration::from_secs(1) || lifetime > Duration::from_secs(900) {
            return Err(Error::InvalidLifetime);
        }
        let id = Uuid::new_v4().simple().to_string();
        let token = Uuid::new_v4().simple().to_string();
        let expires_at = Instant::now() + lifetime;
        let mut entries = self.entries.write().unwrap();
        entries.retain(|_, entry| entry.expires > Instant::now());
        entries.insert(
            id.clone(),
            Entry {
                token: token.clone(),
                expires: expires_at,
                source,
            },
        );
        Ok(StreamUrl {
            url: format!("http://{}/{id}/{token}", self.addr),
            expires_at,
        })
    }

    pub fn revoke(&self, url: &str) -> bool {
        let Some(id) = registration_id_from_url(url) else {
            return false;
        };
        self.entries.write().unwrap().remove(&id).is_some()
    }

    pub fn rotate(&self, url: &str, lifetime: Duration) -> Result<StreamUrl, Error> {
        if lifetime < Duration::from_secs(1) || lifetime > Duration::from_secs(900) {
            return Err(Error::InvalidLifetime);
        }
        let id = registration_id_from_url(url).ok_or_else(|| Error::NoStream(url.to_string()))?;
        let source = self
            .entries
            .write()
            .unwrap()
            .remove(&id)
            .map(|e| e.source)
            .ok_or_else(|| Error::NoStream(id.clone()))?;
        self.register(source, lifetime)
    }
}

impl Drop for StreamServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

fn registration_id_from_url(url: &str) -> Option<String> {
    let path = url.split_once("//")?.1.split_once('/')?.1;
    Some(path.split('/').next()?.to_string())
}

fn parse_path(path: &str) -> Option<(&str, &str)> {
    let path = path.split('?').next()?.strip_prefix('/')?;
    let (id, token) = path.split_once('/')?;
    if id.is_empty() || token.is_empty() || token.contains('/') {
        None
    } else {
        Some((id, token))
    }
}

async fn serve(
    mut socket: TcpStream,
    addr: SocketAddr,
    entries: Arc<RwLock<HashMap<String, Entry>>>,
) -> io::Result<()> {
    let mut request = Vec::with_capacity(1024);
    let mut byte = [0_u8; 1];
    while request.len() < 8192 {
        if socket.read_exact(&mut byte).await.is_err() {
            return Ok(());
        }
        request.push(byte[0]);
        if request.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    if request.len() >= 8192 {
        return response(
            &mut socket,
            431,
            "Request Header Fields Too Large",
            "",
            0,
            None,
            None,
        )
        .await;
    }
    let text = String::from_utf8_lossy(&request);
    let mut lines = text.split("\r\n");
    let Some(first) = lines.next() else {
        return Ok(());
    };
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    let mut host = None;
    let mut range = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("host") {
                host = Some(v.trim());
            }
            if k.eq_ignore_ascii_case("range") {
                range = Some(v.trim());
            }
        }
    }
    if host != Some(&addr.to_string()) {
        return response(&mut socket, 403, "Forbidden", "", 0, None, None).await;
    }
    if method != "GET" && method != "HEAD" {
        return response(&mut socket, 405, "Method Not Allowed", "", 0, None, None).await;
    }
    let Some((id, token)) = parse_path(path) else {
        return response(&mut socket, 403, "Forbidden", "", 0, None, None).await;
    };
    let (registration, expired) = {
        let mut entries = entries.write().unwrap();
        match entries.get(id) {
            Some(e) if e.expires <= Instant::now() => {
                entries.remove(id);
                (None, true)
            }
            Some(e) if constant_time_equal(&e.token, token) => {
                (Some((e.source.clone(), e.expires)), false)
            }
            _ => (None, false),
        }
    };
    let Some((source, _expires)) = registration else {
        if expired {
            return response(&mut socket, 410, "Gone", "", 0, None, None).await;
        }
        return response(&mut socket, 403, "Forbidden", "", 0, None, None).await;
    };
    let total = source.len();
    let (start, end, partial) = match parse_range(range, total) {
        Ok(v) => v,
        Err(()) => {
            return response(
                &mut socket,
                416,
                "Range Not Satisfiable",
                "",
                0,
                None,
                Some(total),
            )
            .await
        }
    };
    let length = end.saturating_sub(start);
    let code = if partial { 206 } else { 200 };
    let status = if partial { "Partial Content" } else { "OK" };
    let content_range = partial.then(|| format!("bytes {start}-{}/{total}", end.saturating_sub(1)));
    if method == "HEAD" {
        return write_headers(
            &mut socket,
            code,
            status,
            length,
            source.content_type(),
            content_range.as_deref(),
            None,
        )
        .await;
    }
    write_headers(
        &mut socket,
        code,
        status,
        length,
        source.content_type(),
        content_range.as_deref(),
        None,
    )
    .await?;
    let reader = source.open(start).await?;
    tokio::io::copy(&mut reader.take(length), &mut socket).await?;
    Ok(())
}

fn constant_time_equal(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes()
        .zip(b.bytes())
        .fold(0_u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

fn parse_range(range: Option<&str>, total: u64) -> Result<(u64, u64, bool), ()> {
    let Some(range) = range else {
        return Ok((0, total, false));
    };
    let Some(value) = range.strip_prefix("bytes=") else {
        return Err(());
    };
    if value.contains(',') {
        return Err(());
    }
    let (left, right) = value.split_once('-').ok_or(())?;
    if left.is_empty() {
        let suffix: u64 = right.parse().map_err(|_| ())?;
        if suffix == 0 || total == 0 {
            return Err(());
        }
        let start = total.saturating_sub(suffix);
        return Ok((start, total, true));
    }
    let start: u64 = left.parse().map_err(|_| ())?;
    if start >= total {
        return Err(());
    }
    let inclusive_end = if right.is_empty() {
        total - 1
    } else {
        right.parse::<u64>().map_err(|_| ())?.min(total - 1)
    };
    if inclusive_end < start {
        return Err(());
    }
    Ok((start, inclusive_end + 1, true))
}

async fn response(
    socket: &mut TcpStream,
    code: u16,
    status: &str,
    body: &str,
    length: u64,
    content_range: Option<&str>,
    unsatisfied_total: Option<u64>,
) -> io::Result<()> {
    write_headers(
        socket,
        code,
        status,
        length,
        "text/plain; charset=utf-8",
        content_range,
        unsatisfied_total,
    )
    .await?;
    if !body.is_empty() {
        socket.write_all(body.as_bytes()).await?;
    }
    Ok(())
}

async fn write_headers(
    socket: &mut TcpStream,
    code: u16,
    status: &str,
    length: u64,
    content_type: &str,
    content_range: Option<&str>,
    unsatisfied_total: Option<u64>,
) -> io::Result<()> {
    let mut headers = format!("HTTP/1.1 {code} {status}\r\nContent-Length: {length}\r\nContent-Type: {content_type}\r\nAccept-Ranges: bytes\r\nCache-Control: no-store\r\nConnection: close\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\n");
    if let Some(value) = content_range {
        headers.push_str(&format!("Content-Range: {value}\r\n"));
    }
    if let Some(total) = unsatisfied_total {
        headers.push_str(&format!("Content-Range: bytes */{total}\r\n"));
    }
    headers.push_str("\r\n");
    socket.write_all(headers.as_bytes()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    struct BytesSource(Vec<u8>);
    impl StreamSource for BytesSource {
        fn len(&self) -> u64 {
            self.0.len() as u64
        }
        fn open(&self, offset: u64) -> OpenFuture<'_> {
            Box::pin(async move {
                Ok(Box::pin(std::io::Cursor::new(self.0[offset as usize..].to_vec())) as Reader)
            })
        }
    }

    #[tokio::test]
    async fn requires_token_rejects_host_and_serves_ranges() {
        let server = StreamServer::bind().await.unwrap();
        let handle = server
            .register(
                Arc::new(BytesSource(b"abcdefghij".to_vec())),
                Duration::from_secs(10),
            )
            .unwrap();
        let response = reqwest::get(&handle.url).await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert_eq!(response.headers().get("access-control-allow-origin"), None);
        assert_eq!(
            response.headers().get("referrer-policy").unwrap(),
            "no-referrer"
        );
        assert_eq!(response.headers().get("cache-control").unwrap(), "no-store");
        assert_eq!(
            response.headers().get("content-type").unwrap(),
            "application/octet-stream"
        );
        assert_eq!(response.bytes().await.unwrap().as_ref(), b"abcdefghij");

        let client = reqwest::Client::new();
        let response = client
            .get(&handle.url)
            .header("Range", "bytes=3-6")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.bytes().await.unwrap().as_ref(), b"defg");

        let response = client
            .get(&handle.url)
            .header("Range", "bytes=-3")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.bytes().await.unwrap().as_ref(), b"hij");

        let response = client
            .get(&handle.url)
            .header("Range", "bytes=99-100")
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            reqwest::StatusCode::RANGE_NOT_SATISFIABLE
        );
        assert_eq!(
            response.headers().get("content-range").unwrap(),
            "bytes */10"
        );

        let response = client
            .get(&handle.url)
            .header("Host", "evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::FORBIDDEN);

        let bad_token = handle.url.rsplit_once('/').unwrap().0.to_string() + "/invalidtoken";
        let response = client.get(bad_token).send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::FORBIDDEN);

        let no_token = handle.url.rsplit_once('/').unwrap().0.to_string();
        let response = client.get(no_token).send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn tokens_expire_rotate_and_revoke() {
        let server = StreamServer::bind().await.unwrap();
        let a = server
            .register(Arc::new(BytesSource(vec![1, 2, 3])), Duration::from_secs(2))
            .unwrap();
        let b = server.rotate(&a.url, Duration::from_secs(3)).unwrap();
        let response = reqwest::get(a.url).await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::FORBIDDEN);
        assert!(server.revoke(&b.url));
        assert!(!server.revoke(&b.url));
        let expiring = server
            .register(Arc::new(BytesSource(vec![4, 5, 6])), Duration::from_secs(1))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert_eq!(
            reqwest::get(expiring.url).await.unwrap().status(),
            reqwest::StatusCode::GONE
        );
    }

    #[tokio::test]
    async fn refuses_non_loopback_binding() {
        assert!(matches!(
            StreamServer::bind_addr("0.0.0.0:0".parse().unwrap()).await,
            Err(Error::NonLoopback)
        ));
        assert!(matches!(
            StreamServer::bind_addr("127.0.0.2:0".parse().unwrap()).await,
            Err(Error::NonLoopback)
        ));
    }
}
