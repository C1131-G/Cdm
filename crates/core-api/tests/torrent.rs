use core_api::api::{TorrentCommand, TorrentReply, TorrentRequest, TorrentSourceSpec};
use core_api::TorrentApi;
use core_torrent::{TorrentConfig, TorrentManager};
use librqbit::{create_torrent, CreateTorrentOptions};
use std::collections::HashSet;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn core_api_downloads_a_legal_local_swarm_torrent_with_file_selection() {
    let temp = tempfile::tempdir().unwrap();
    let seed_root = temp.path().join("seed");
    let leecher_root = temp.path().join("leecher");
    let (tracker_url, tracker_task) = local_tracker().await;
    std::fs::create_dir_all(seed_root.join("payload")).unwrap();
    std::fs::write(seed_root.join("payload").join("a.bin"), payload(300_000, 7)).unwrap();
    std::fs::write(
        seed_root.join("payload").join("b.bin"),
        payload(130_000, 13),
    )
    .unwrap();
    let torrent = create_torrent(
        &seed_root.join("payload"),
        CreateTorrentOptions {
            name: Some("payload"),
            trackers: vec![tracker_url.clone()],
            piece_length: Some(16 * 1024),
        },
        &librqbit::spawn_utils::BlockingSpawner::new(2),
    )
    .await
    .unwrap();
    let bytes = torrent.as_bytes().unwrap().to_vec();
    let torrent_path = temp.path().join("legal-fixture.torrent");
    std::fs::write(&torrent_path, &bytes).unwrap();

    let mut seed_config = TorrentConfig::new(temp.path().join("seed-session"));
    seed_config.dht = false;
    seed_config.tcp = false; // UTP-only seeder exercises a mixed TCP+uTP peer.
    seed_config.upnp = false;
    let seeder = TorrentManager::new(seed_config).await.unwrap();
    let seed_api = TorrentApi::new(seeder.clone());
    let seed_reply = seed_api
        .request(TorrentRequest::new(TorrentCommand::Add {
            source: TorrentSourceSpec::File {
                path: torrent_path.to_string_lossy().into(),
            },
            output_dir: Some(seed_root.join("payload").to_string_lossy().into()),
            only_files: None,
            overwrite: true,
            download_limit_bps: None,
            seed_ratio: None,
            seed_for_secs: None,
            initial_peers: vec![],
        }))
        .await
        .unwrap();
    let seed_info = match seed_reply {
        TorrentReply::Added { torrent } => torrent,
        other => panic!("unexpected reply: {other:?}"),
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let TorrentReply::Torrent { torrent } = seed_api
                .request(TorrentRequest::new(TorrentCommand::Get {
                    id: seed_info.id,
                }))
                .await
                .unwrap()
            {
                if torrent.finished {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("seed should verify its legal fixture files");

    let mut leecher_config = TorrentConfig::new(leecher_root.clone());
    leecher_config.dht = false;
    leecher_config.utp = true;
    leecher_config.upnp = false;
    let leecher = TorrentManager::new(leecher_config).await.unwrap();
    let api = TorrentApi::new(leecher.clone());
    api.request(TorrentRequest::new(TorrentCommand::SetSharedLimits {
        download_bps: Some(1_000_000),
        upload_bps: Some(1_000_000),
    }))
    .await
    .unwrap();
    let reply = api
        .request(TorrentRequest::new(TorrentCommand::Add {
            source: TorrentSourceSpec::Magnet {
                uri: format!(
                    "magnet:?xt=urn:btih:{}&tr={tracker_url}",
                    seed_info.info_hash
                ),
            },
            output_dir: None,
            only_files: Some(vec![0]),
            overwrite: true,
            download_limit_bps: Some(32_768),
            seed_ratio: Some(0.0),
            seed_for_secs: None,
            initial_peers: vec![],
        }))
        .await
        .unwrap();
    let info = match reply {
        TorrentReply::Added { torrent } => torrent,
        other => panic!("unexpected reply: {other:?}"),
    };
    assert_eq!(info.selected_files.as_deref(), Some(&[0][..]));
    assert!(
        !info.finished,
        "streaming is exercised before the payload completes"
    );

    let stream_server = core_stream::StreamServer::bind().await.unwrap();
    let stream_url = stream_server
        .register_torrent_file(leecher, info.id, 0, 300_000, Duration::from_secs(60))
        .unwrap();
    let player = tokio::spawn(async move {
        let response = reqwest::Client::new()
            .get(stream_url.url)
            .header("Range", "bytes=65536-98303")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::PARTIAL_CONTENT);
        response.bytes().await.unwrap().to_vec()
    });

    tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            if let TorrentReply::Torrent { torrent } = api
                .request(TorrentRequest::new(TorrentCommand::Get { id: info.id }))
                .await
                .unwrap()
            {
                if torrent.finished {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("torrent should finish over the local swarm");
    let streamed = player.await.unwrap();
    assert_eq!(streamed, payload(300_000, 7)[65536..98304]);
    tracker_task.abort();

    let got = std::fs::read(leecher_root.join("a.bin")).unwrap();
    assert_eq!(got, payload(300_000, 7));
    let unselected = leecher_root.join("b.bin");
    if unselected.exists() {
        let bytes = std::fs::read(unselected).unwrap();
        assert_ne!(
            bytes,
            payload(130_000, 13),
            "unselected torrent file must not receive its payload"
        );
    }

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let TorrentReply::Torrent { torrent } = api
                .request(TorrentRequest::new(TorrentCommand::Get { id: info.id }))
                .await
                .unwrap()
            {
                if torrent.paused {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("zero ratio seeding policy should pause when finished");

    seed_api
        .request(TorrentRequest::new(TorrentCommand::Add {
            source: TorrentSourceSpec::Bytes { data: bytes },
            output_dir: Some(seed_root.join("payload").to_string_lossy().into()),
            only_files: None,
            overwrite: true,
            download_limit_bps: None,
            seed_ratio: None,
            seed_for_secs: Some(0),
            initial_peers: vec![],
        }))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let TorrentReply::Torrents { torrents } = seed_api
                .request(TorrentRequest::new(TorrentCommand::List))
                .await
                .unwrap()
            {
                if torrents.iter().any(|t| t.paused) {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("zero seed duration should pause a completed torrent");
}

#[tokio::test]
async fn accepts_an_http_torrent_file_url() {
    let temp = tempfile::tempdir().unwrap();
    let payload_path = temp.path().join("one.bin");
    std::fs::write(&payload_path, payload(2048, 42)).unwrap();
    let torrent = create_torrent(
        &payload_path,
        CreateTorrentOptions {
            name: Some("one.bin"),
            trackers: vec![],
            piece_length: Some(16 * 1024),
        },
        &librqbit::spawn_utils::BlockingSpawner::new(1),
    )
    .await
    .unwrap();
    let bytes = torrent.as_bytes().unwrap().to_vec();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let bytes = bytes.clone();
            tokio::spawn(async move {
                let mut request = [0_u8; 1024];
                let _ = socket.read(&mut request).await;
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    bytes.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&bytes).await;
            });
        }
    });

    let manager = TorrentManager::new(TorrentConfig::new(temp.path().join("downloads")))
        .await
        .unwrap();
    let reply = TorrentApi::new(manager.clone())
        .request(TorrentRequest::new(TorrentCommand::Add {
            source: TorrentSourceSpec::Url {
                url: format!("http://{addr}/fixture.torrent"),
            },
            output_dir: None,
            only_files: None,
            overwrite: false,
            download_limit_bps: None,
            seed_ratio: None,
            seed_for_secs: None,
            initial_peers: vec![],
        }))
        .await
        .unwrap();
    let TorrentReply::Added { torrent } = reply else {
        panic!("expected the HTTP .torrent URL to be added");
    };
    assert_eq!(torrent.files.len(), 1);
    manager.remove(torrent.id, true).await.unwrap();
    server.abort();
}

async fn local_tracker() -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let peers = Arc::new(Mutex::new(HashSet::<SocketAddr>::new()));
    let task = tokio::spawn(async move {
        loop {
            let Ok((socket, remote)) = listener.accept().await else {
                break;
            };
            let peers = peers.clone();
            tokio::spawn(async move {
                let _ = serve_announce(socket, remote, peers).await;
            });
        }
    });
    (format!("http://{addr}/announce"), task)
}

async fn serve_announce(
    mut socket: TcpStream,
    remote: SocketAddr,
    peers: Arc<Mutex<HashSet<SocketAddr>>>,
) -> io::Result<()> {
    let mut request = Vec::new();
    let mut buf = [0_u8; 1];
    while request.len() < 8192 {
        if socket.read_exact(&mut buf).await.is_err() {
            return Ok(());
        }
        request.push(buf[0]);
        if request.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let line = String::from_utf8_lossy(&request)
        .lines()
        .next()
        .unwrap_or("")
        .to_string();
    let target = line.split_whitespace().nth(1).unwrap_or("/");
    let port = target
        .split("port=")
        .nth(1)
        .and_then(|s| s.split('&').next())
        .and_then(|s| s.parse::<u16>().ok());
    if let Some(port) = port {
        peers
            .lock()
            .unwrap()
            .insert(SocketAddr::new(remote.ip(), port));
    }
    let compact: Vec<u8> = peers
        .lock()
        .unwrap()
        .iter()
        .filter(|p| **p != SocketAddr::new(remote.ip(), port.unwrap_or(0)))
        .filter_map(|p| match p.ip() {
            IpAddr::V4(ip) => Some(
                ip.octets()
                    .into_iter()
                    .chain(p.port().to_be_bytes())
                    .collect::<Vec<_>>(),
            ),
            IpAddr::V6(_) => None,
        })
        .flatten()
        .collect();
    let body = [
        format!("d8:intervali1e5:peers{}:", compact.len()).into_bytes(),
        compact,
        b"e".to_vec(),
    ]
    .concat();
    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    socket.write_all(head.as_bytes()).await?;
    socket.write_all(&body).await
}

fn payload(size: usize, salt: u8) -> Vec<u8> {
    (0..size)
        .map(|i| (i.wrapping_mul(17) as u8) ^ salt)
        .collect()
}

#[tokio::test]
async fn bad_interface_fails_closed_and_version_is_checked() {
    let temp = tempfile::tempdir().unwrap();
    let mut config = TorrentConfig::new(temp.path());
    // This test validates binding and API version behavior; DHT persistence is
    // unrelated and can fail independently when parallel test sessions race.
    config.dht = false;
    config.bind_interface = Some("cdm-no-such-interface".into());
    assert!(TorrentManager::new(config).await.is_err());

    let mut config = TorrentConfig::new(temp.path());
    config.dht = false;
    let manager = TorrentManager::new(config).await.unwrap();
    let api = TorrentApi::new(manager);
    let err = api
        .request(TorrentRequest {
            version: 99,
            command: TorrentCommand::List,
        })
        .await
        .unwrap_err();
    assert!(matches!(err, core_api::ApiError::VersionMismatch { .. }));
}
