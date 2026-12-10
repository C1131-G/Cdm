//! Torrent engine boundary around librqbit. URLs are validated here and torrent paths are
//! checked before they are exposed to the rest of the application.

use librqbit::dht::DhtPersistenceConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, ListOnlyResponse,
    ListenerMode, ListenerOptions, ManagedTorrent, Session, SessionOptions,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::{Component, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// Crate name, used by the smoke test.
pub const CRATE: &str = "core-torrent";

pub mod nat_pmp;

/// Network behavior for a torrent session.
#[derive(Debug, Clone)]
pub struct TorrentConfig {
    pub output_dir: PathBuf,
    pub dht: bool,
    /// Where the DHT routing table is saved. `None` uses the OS cache directory, which
    /// does not exist on Android.
    pub dht_state_file: Option<PathBuf>,
    pub tcp: bool,
    pub utp: bool,
    pub upnp: bool,
    /// Optional router IPv4/IPv6 address for NAT-PMP mapping (port 5351).
    pub nat_pmp_gateway: Option<std::net::IpAddr>,
    /// Local TCP/uTP port. Zero asks the OS for an available port.
    pub listen_port: u16,
    pub bind_interface: Option<String>,
    pub download_limit_bps: Option<u32>,
    pub upload_limit_bps: Option<u32>,
    pub peer_limit: Option<usize>,
}

impl TorrentConfig {
    pub fn new(output_dir: impl Into<PathBuf>) -> Self {
        Self {
            output_dir: output_dir.into(),
            dht: true,
            dht_state_file: None,
            tcp: true,
            utp: true,
            upnp: false,
            nat_pmp_gateway: None,
            listen_port: 0,
            bind_interface: None,
            download_limit_bps: None,
            upload_limit_bps: None,
            peer_limit: Some(200),
        }
    }
}

/// Accepted torrent source. Local `.torrent` files are read as bytes before entering librqbit.
#[derive(Debug, Clone)]
pub enum TorrentSource {
    Magnet(String),
    Url(String),
    File(PathBuf),
    Bytes(Vec<u8>),
}

/// Add-time controls. librqbit's sequential behavior is its only download mode.
#[derive(Debug, Clone, Default)]
pub struct AddOptions {
    pub output_dir: Option<PathBuf>,
    pub only_files: Option<Vec<usize>>,
    pub overwrite: bool,
    pub download_limit_bps: Option<u32>,
    pub seed_ratio: Option<f64>,
    pub seed_for: Option<Duration>,
    /// Explicit peers, useful for private trackers and deterministic local swarm tests.
    pub initial_peers: Vec<SocketAddr>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TorrentFile {
    pub index: usize,
    pub path: PathBuf,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TorrentInfo {
    pub id: usize,
    pub name: Option<String>,
    pub info_hash: String,
    pub files: Vec<TorrentFile>,
    pub selected_files: Option<Vec<usize>>,
    pub progress_bytes: u64,
    pub uploaded_bytes: u64,
    pub total_bytes: u64,
    pub finished: bool,
    pub paused: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid torrent source: {0}")]
    InvalidSource(String),
    #[error("invalid file selection: {0}")]
    InvalidSelection(String),
    #[error("torrent engine: {0}")]
    Engine(String),
    #[error("no torrent {0}")]
    NoTorrent(usize),
    #[error("unsafe torrent path: {0}")]
    UnsafePath(PathBuf),
    #[error("torrent metadata has not arrived yet")]
    MetadataPending,
}

/// One isolated librqbit session and its managed torrents.
pub struct TorrentManager {
    session: Arc<Session>,
    handles: RwLock<HashMap<usize, Arc<ManagedTorrent>>>,
    output_dir: PathBuf,
    seed_watchers: RwLock<HashMap<usize, CancellationToken>>,
}

impl TorrentManager {
    pub async fn new(config: TorrentConfig) -> Result<Arc<Self>, Error> {
        tokio::fs::create_dir_all(&config.output_dir)
            .await
            .map_err(engine_err)?;
        let listen = ListenerOptions {
            mode: match (config.tcp, config.utp) {
                (true, true) => ListenerMode::TcpAndUtp,
                (true, false) => ListenerMode::TcpOnly,
                (false, true) => ListenerMode::UtpOnly,
                (false, false) => {
                    return Err(Error::InvalidSelection(
                        "enable TCP or uTP listening".into(),
                    ))
                }
            },
            enable_upnp_port_forwarding: config.upnp,
            listen_addr: SocketAddr::new(
                std::net::IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED),
                config.listen_port,
            ),
            announce_port: (config.listen_port != 0).then_some(config.listen_port),
            ..ListenerOptions::default()
        };
        let options = SessionOptions {
            dht: config.dht.then(|| DhtSessionConfig {
                persistence: Some(DhtPersistenceConfig {
                    config_filename: config.dht_state_file.clone(),
                    ..DhtPersistenceConfig::default()
                }),
                ..DhtSessionConfig::default()
            }),
            bind_device_name: config.bind_interface.clone(),
            listen: Some(listen),
            peer_limit: config.peer_limit,
            ratelimits: librqbit::limits::LimitsConfig {
                download_bps: config.download_limit_bps.and_then(NonZeroU32::new),
                upload_bps: config.upload_limit_bps.and_then(NonZeroU32::new),
            },
            ..SessionOptions::default()
        };
        let session = Session::new_with_opts(config.output_dir.clone(), options)
            .await
            .map_err(engine_err)?;
        if let Some(gateway) = config.nat_pmp_gateway {
            let addr = session.listen_addr().ok_or_else(|| {
                Error::Engine("NAT-PMP requested but the torrent session has no listener".into())
            })?;
            let port = if config.listen_port == 0 {
                addr.port()
            } else {
                config.listen_port
            };
            let mapper =
                nat_pmp::NatPmpClient::new(SocketAddr::new(gateway, 5351), Duration::from_secs(3));
            if config.tcp {
                mapper.map_tcp(port, port, 3600).await.map_err(engine_err)?;
            }
            if config.utp {
                mapper.map_udp(port, port, 3600).await.map_err(engine_err)?;
            }
            let cancel = session.cancellation_token().clone();
            let renew = mapper.clone();
            let (use_tcp, use_utp) = (config.tcp, config.utp);
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = cancel.cancelled() => break,
                        _ = tokio::time::sleep(Duration::from_secs(1800)) => {
                            if use_tcp && renew.map_tcp(port, port, 3600).await.is_err() { continue; }
                            if use_utp { let _ = renew.map_udp(port, port, 3600).await; }
                        }
                    }
                }
            });
        }
        Ok(Arc::new(Self {
            session,
            handles: RwLock::new(HashMap::new()),
            output_dir: config.output_dir,
            seed_watchers: RwLock::new(HashMap::new()),
        }))
    }

    /// Add a magnet, HTTP(S) torrent URL, local torrent file, or raw metainfo bytes.
    pub async fn add(
        self: &Arc<Self>,
        source: TorrentSource,
        options: AddOptions,
    ) -> Result<TorrentInfo, Error> {
        if options
            .seed_ratio
            .is_some_and(|v| !v.is_finite() || v < 0.0)
        {
            return Err(Error::InvalidSelection(
                "seed ratio must be a finite non-negative number".into(),
            ));
        }
        let (preflight_add, add) = match source {
            TorrentSource::Magnet(magnet) => {
                let parsed = librqbit::Magnet::parse(&magnet)
                    .map_err(|e| Error::InvalidSource(e.to_string()))?;
                if parsed.as_id20().is_none() {
                    return Err(Error::InvalidSource(
                        "v2-only torrents are not supported; use a v1 or hybrid magnet".into(),
                    ));
                }
                (
                    AddTorrent::from_url(magnet.clone()),
                    AddTorrent::from_url(magnet),
                )
            }
            TorrentSource::Url(url) => {
                let parsed =
                    url::Url::parse(&url).map_err(|e| Error::InvalidSource(e.to_string()))?;
                if !matches!(parsed.scheme(), "http" | "https") {
                    return Err(Error::InvalidSource(
                        "torrent URL must use HTTP or HTTPS".into(),
                    ));
                }
                (AddTorrent::from_url(url.clone()), AddTorrent::from_url(url))
            }
            TorrentSource::File(path) => {
                let bytes = tokio::fs::read(path).await.map_err(engine_err)?;
                (
                    AddTorrent::from_bytes(bytes.clone()),
                    AddTorrent::from_bytes(bytes),
                )
            }
            TorrentSource::Bytes(bytes) => (
                AddTorrent::from_bytes(bytes.clone()),
                AddTorrent::from_bytes(bytes),
            ),
        };
        if let Some(selection) = &options.only_files {
            if selection.is_empty() {
                return Err(Error::InvalidSelection("select at least one file".into()));
            }
            let unique: HashSet<_> = selection.iter().copied().collect();
            if unique.len() != selection.len() {
                return Err(Error::InvalidSelection("duplicate file index".into()));
            }
        }
        let mut opts = AddTorrentOptions {
            output_folder: Some(
                options
                    .output_dir
                    .clone()
                    .unwrap_or_else(|| self.output_dir.clone())
                    .to_string_lossy()
                    .into_owned(),
            ),
            overwrite: options.overwrite,
            only_files: options.only_files.clone(),
            ratelimits: librqbit::limits::LimitsConfig {
                download_bps: options.download_limit_bps.and_then(NonZeroU32::new),
                ..Default::default()
            },
            initial_peers: (!options.initial_peers.is_empty())
                .then_some(options.initial_peers.clone()),
            ..Default::default()
        };
        if let Some(dir) = &opts.output_folder {
            tokio::fs::create_dir_all(dir).await.map_err(engine_err)?;
        }
        let mut preflight = AddTorrentOptions {
            list_only: true,
            only_files: options.only_files.clone(),
            initial_peers: (!options.initial_peers.is_empty())
                .then_some(options.initial_peers.clone()),
            ..Default::default()
        };
        let metadata = self
            .session
            .add_torrent(preflight_add, Some(std::mem::take(&mut preflight)))
            .await
            .map_err(engine_err)?;
        let AddTorrentResponse::ListOnly(metadata) = metadata else {
            return Err(Error::Engine(
                "metadata preflight returned an unexpected response".into(),
            ));
        };
        validate_metadata(&metadata)?;
        let response = self
            .session
            .add_torrent(add, Some(std::mem::take(&mut opts)))
            .await
            .map_err(engine_err)?;
        let handle = match response {
            AddTorrentResponse::Added(_, h) | AddTorrentResponse::AlreadyManaged(_, h) => h,
            AddTorrentResponse::ListOnly(_) => {
                return Err(Error::Engine("unexpected metadata-only response".into()))
            }
        };
        let id = handle.id();
        match validate_metadata_paths(&handle) {
            Ok(()) => {}
            Err(Error::MetadataPending) => {
                let watched = handle.clone();
                let session = self.session.clone();
                tokio::spawn(async move {
                    if watched.wait_until_initialized().await.is_ok()
                        && matches!(validate_metadata_paths(&watched), Err(Error::UnsafePath(_)))
                    {
                        let _ = session.pause(&watched).await;
                    }
                });
            }
            Err(e) => {
                let _ = self
                    .session
                    .delete(librqbit::api::TorrentIdOrHash::Id(id), true)
                    .await;
                return Err(e);
            }
        }
        self.handles.write().unwrap().insert(id, handle.clone());
        let info = self.info_from(&handle)?;
        if options.seed_ratio.is_some() || options.seed_for.is_some() {
            self.start_seed_limit(handle, options.seed_ratio, options.seed_for);
        }
        Ok(info)
    }

    pub fn list(&self) -> Result<Vec<TorrentInfo>, Error> {
        self.handles
            .read()
            .unwrap()
            .values()
            .map(|h| self.info_from(h))
            .collect()
    }

    pub fn info(&self, id: usize) -> Result<TorrentInfo, Error> {
        let handle = self
            .handles
            .read()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or(Error::NoTorrent(id))?;
        self.info_from(&handle)
    }

    /// Replace selected file indices. Empty selection is rejected to avoid downloading metadata only.
    pub async fn select_files(&self, id: usize, files: Vec<usize>) -> Result<(), Error> {
        if files.is_empty() {
            return Err(Error::InvalidSelection("select at least one file".into()));
        }
        let unique: HashSet<_> = files.iter().copied().collect();
        if unique.len() != files.len() {
            return Err(Error::InvalidSelection("duplicate file index".into()));
        }
        let h = self
            .handles
            .read()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or(Error::NoTorrent(id))?;
        let count = h
            .with_metadata(|m| m.file_infos.len())
            .map_err(engine_err)?;
        if let Some(index) = files.iter().find(|&&i| i >= count) {
            return Err(Error::InvalidSelection(format!(
                "file index {index} is out of range"
            )));
        }
        self.session
            .update_only_files(&h, &unique)
            .await
            .map_err(engine_err)
    }

    pub async fn pause(&self, id: usize) -> Result<(), Error> {
        let h = self
            .handles
            .read()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or(Error::NoTorrent(id))?;
        self.session.pause(&h).await.map_err(engine_err)
    }

    pub async fn resume(&self, id: usize) -> Result<(), Error> {
        let h = self
            .handles
            .read()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or(Error::NoTorrent(id))?;
        self.session.unpause(&h).await.map_err(engine_err)
    }

    pub async fn remove(&self, id: usize, delete_files: bool) -> Result<(), Error> {
        if let Some(token) = self.seed_watchers.write().unwrap().remove(&id) {
            token.cancel();
        }
        self.handles
            .write()
            .unwrap()
            .remove(&id)
            .ok_or(Error::NoTorrent(id))?;
        self.session
            .delete(librqbit::api::TorrentIdOrHash::Id(id), delete_files)
            .await
            .map_err(engine_err)
    }

    pub async fn set_shared_speed_limits(
        &self,
        download_bps: Option<u32>,
        upload_bps: Option<u32>,
    ) {
        self.session
            .ratelimits
            .set_download_bps(download_bps.and_then(NonZeroU32::new));
        self.session
            .ratelimits
            .set_upload_bps(upload_bps.and_then(NonZeroU32::new));
    }

    /// Bound TCP listener address, if listening is enabled. Exposed for diagnostics and direct
    /// peer connections; applications should avoid persisting it as a stable identity.
    pub fn listen_addr(&self) -> Option<SocketAddr> {
        self.session.listen_addr()
    }

    pub async fn stream_file(
        &self,
        id: usize,
        file_id: usize,
    ) -> Result<(u64, Pin<Box<dyn tokio::io::AsyncRead + Send>>), Error> {
        self.stream_file_at(id, file_id, 0).await
    }

    pub async fn stream_file_at(
        &self,
        id: usize,
        file_id: usize,
        offset: u64,
    ) -> Result<(u64, Pin<Box<dyn tokio::io::AsyncRead + Send>>), Error> {
        let h = self
            .handles
            .read()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or(Error::NoTorrent(id))?;
        let size = h
            .with_metadata(|m| m.file_infos.get(file_id).map(|f| f.len))
            .map_err(engine_err)?
            .ok_or_else(|| Error::InvalidSelection("file index is out of range".into()))?;
        let mut stream = h.stream(file_id).await.map_err(engine_err)?;
        tokio::io::AsyncSeekExt::seek(&mut stream, std::io::SeekFrom::Start(offset))
            .await
            .map_err(engine_err)?;
        Ok((size, Box::pin(stream)))
    }

    fn info_from(&self, handle: &Arc<ManagedTorrent>) -> Result<TorrentInfo, Error> {
        let mut files = Vec::new();
        if handle
            .with_metadata(|m| {
                files.extend(
                    m.file_infos
                        .iter()
                        .enumerate()
                        .map(|(index, f)| TorrentFile {
                            index,
                            path: f.relative_filename.clone(),
                            size: f.len,
                        }),
                );
            })
            .is_err()
        {
            files.clear();
        }
        let stats = handle.stats();
        Ok(TorrentInfo {
            id: handle.id(),
            name: handle.name(),
            info_hash: hex::encode(handle.info_hash().0),
            files,
            selected_files: handle.only_files(),
            progress_bytes: stats.progress_bytes,
            uploaded_bytes: stats.uploaded_bytes,
            total_bytes: stats.total_bytes,
            finished: stats.finished,
            paused: handle.is_paused(),
        })
    }

    fn start_seed_limit(
        self: &Arc<Self>,
        handle: Arc<ManagedTorrent>,
        ratio: Option<f64>,
        duration: Option<Duration>,
    ) {
        let id = handle.id();
        let session = self.session.clone();
        let token = CancellationToken::new();
        if let Some(old) = self
            .seed_watchers
            .write()
            .unwrap()
            .insert(id, token.clone())
        {
            old.cancel();
        }
        tokio::spawn(async move {
            let mut finished_at = None;
            let mut downloaded_at_finish = None;
            loop {
                tokio::select! {
                    _ = token.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                }
                let stats = handle.stats();
                if stats.finished && downloaded_at_finish.is_none() {
                    downloaded_at_finish = Some(stats.progress_bytes);
                    finished_at = Some(Instant::now());
                }
                let ratio_reached = ratio
                    .zip(downloaded_at_finish)
                    .is_some_and(|(limit, down)| {
                        down == 0 || stats.uploaded_bytes as f64 >= down as f64 * limit
                    });
                let time_reached = duration
                    .zip(finished_at)
                    .is_some_and(|(limit, at)| at.elapsed() >= limit);
                if ratio_reached || time_reached {
                    let _ = session.pause(&handle).await;
                    break;
                }
            }
        });
    }
}

fn validate_metadata_paths(handle: &Arc<ManagedTorrent>) -> Result<(), Error> {
    match handle.with_metadata(|meta| {
        for file in &meta.file_infos {
            let p = &file.relative_filename;
            if file.attrs.symlink
                || p.as_os_str().is_empty()
                || p.components()
                    .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
                || p.components()
                    .any(|c| matches!(c, Component::Normal(v) if is_reserved_windows_name(v)))
            {
                return Err(Error::UnsafePath(p.clone()));
            }
        }
        Ok(())
    }) {
        Ok(result) => result,
        Err(_) => Err(Error::MetadataPending),
    }
}

fn validate_metadata(metadata: &ListOnlyResponse) -> Result<(), Error> {
    for file in metadata.info.iter_file_details() {
        let path = file.filename.to_pathbuf();
        if file.attrs().symlink
            || path.as_os_str().is_empty()
            || path
                .components()
                .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
            || path
                .components()
                .any(|c| matches!(c, Component::Normal(v) if is_reserved_windows_name(v)))
        {
            return Err(Error::UnsafePath(path));
        }
    }
    Ok(())
}

fn is_reserved_windows_name(s: &std::ffi::OsStr) -> bool {
    let Some(name) = s.to_str() else {
        return true;
    };
    if name.contains(':')
        || name.ends_with(' ')
        || name.ends_with('.')
        || name.chars().any(char::is_control)
    {
        return true;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches([' ', '.'])
        .to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|n| {
                matches!(
                    n,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        })
}

fn engine_err(e: impl std::fmt::Display) -> Error {
    Error::Engine(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn safe_paths_reject_traversal_and_windows_devices() {
        assert!(matches!(
            validate_rel(Path::new("../escape")),
            Err(Error::UnsafePath(_))
        ));
        assert!(matches!(
            validate_rel(Path::new("NUL.txt")),
            Err(Error::UnsafePath(_))
        ));
        assert!(matches!(
            validate_rel(Path::new("video.mp4:Zone.Identifier")),
            Err(Error::UnsafePath(_))
        ));
        assert!(matches!(
            validate_rel(Path::new("trailing. ")),
            Err(Error::UnsafePath(_))
        ));
        assert!(validate_rel(Path::new("nested/good.bin")).is_ok());
    }

    fn validate_rel(path: &Path) -> Result<(), Error> {
        if path.as_os_str().is_empty()
            || path
                .components()
                .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
            || path
                .components()
                .any(|c| matches!(c, Component::Normal(v) if is_reserved_windows_name(v)))
        {
            Err(Error::UnsafePath(path.to_path_buf()))
        } else {
            Ok(())
        }
    }

    #[tokio::test]
    async fn rejects_v2_only_magnets_and_bad_sources() {
        let dir = tempfile::tempdir().unwrap();
        let manager = TorrentManager::new(TorrentConfig::new(dir.path()))
            .await
            .unwrap();
        assert!(matches!(
            manager
                .add(
                    TorrentSource::Magnet("magnet:?xt=urn:btmh:1220abc".into()),
                    AddOptions::default()
                )
                .await,
            Err(Error::InvalidSource(_))
        ));
        assert!(matches!(
            manager
                .add(
                    TorrentSource::Url("file:///etc/passwd".into()),
                    AddOptions::default()
                )
                .await,
            Err(Error::InvalidSource(_))
        ));
        assert!(matches!(
            manager
                .add(TorrentSource::Bytes(vec![1, 2, 3]), AddOptions::default())
                .await,
            Err(Error::Engine(_))
        ));
    }
}
