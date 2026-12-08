//! Versioned torrent commands at the core-api boundary, backed by core-torrent.

use crate::api::{
    ApiError, TorrentCommand, TorrentReply, TorrentRequest, TorrentSourceSpec, API_VERSION,
};
use core_torrent::{AddOptions, TorrentManager, TorrentSource};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone)]
pub struct TorrentApi {
    manager: Arc<TorrentManager>,
}

impl TorrentApi {
    pub fn new(manager: Arc<TorrentManager>) -> Self {
        Self { manager }
    }

    pub async fn request(&self, request: TorrentRequest) -> Result<TorrentReply, ApiError> {
        if request.version != API_VERSION {
            return Err(ApiError::VersionMismatch {
                expected: API_VERSION,
                got: request.version,
            });
        }
        let map_err = |e: core_torrent::Error| ApiError::InvalidArgument(e.to_string());
        match request.command {
            TorrentCommand::Add {
                source,
                output_dir,
                only_files,
                overwrite,
                download_limit_bps,
                seed_ratio,
                seed_for_secs,
                initial_peers,
            } => {
                let source = match source {
                    TorrentSourceSpec::Magnet { uri } => TorrentSource::Magnet(uri),
                    TorrentSourceSpec::Url { url } => TorrentSource::Url(url),
                    TorrentSourceSpec::File { path } => TorrentSource::File(PathBuf::from(path)),
                    TorrentSourceSpec::Bytes { data } => TorrentSource::Bytes(data),
                };
                let peers = initial_peers
                    .into_iter()
                    .map(|p| {
                        p.parse().map_err(|e: std::net::AddrParseError| {
                            ApiError::InvalidArgument(e.to_string())
                        })
                    })
                    .collect::<Result<Vec<std::net::SocketAddr>, _>>()?;
                let torrent = self
                    .manager
                    .add(
                        source,
                        AddOptions {
                            output_dir: output_dir.map(PathBuf::from),
                            only_files,
                            overwrite,
                            download_limit_bps,
                            seed_ratio,
                            seed_for: seed_for_secs.map(Duration::from_secs),
                            initial_peers: peers,
                        },
                    )
                    .await
                    .map_err(map_err)?;
                Ok(TorrentReply::Added { torrent })
            }
            TorrentCommand::SelectFiles { id, files } => {
                self.manager
                    .select_files(id, files)
                    .await
                    .map_err(map_err)?;
                Ok(TorrentReply::Ok)
            }
            TorrentCommand::Pause { id } => {
                self.manager.pause(id).await.map_err(map_err)?;
                Ok(TorrentReply::Ok)
            }
            TorrentCommand::Resume { id } => {
                self.manager.resume(id).await.map_err(map_err)?;
                Ok(TorrentReply::Ok)
            }
            TorrentCommand::Remove { id, delete_files } => {
                self.manager
                    .remove(id, delete_files)
                    .await
                    .map_err(map_err)?;
                Ok(TorrentReply::Ok)
            }
            TorrentCommand::List => Ok(TorrentReply::Torrents {
                torrents: self.manager.list().map_err(map_err)?,
            }),
            TorrentCommand::Get { id } => Ok(TorrentReply::Torrent {
                torrent: self.manager.info(id).map_err(map_err)?,
            }),
            TorrentCommand::SetSharedLimits {
                download_bps,
                upload_bps,
            } => {
                self.manager
                    .set_shared_speed_limits(download_bps, upload_bps)
                    .await;
                Ok(TorrentReply::Ok)
            }
        }
    }
}
