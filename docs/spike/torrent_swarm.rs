use librqbit::{
    create_torrent, AddTorrent, AddTorrentOptions, AddTorrentResponse, CreateTorrentOptions,
    ListenerMode, ListenerOptions, Session, SessionOptions,
};
use std::{net::SocketAddr, path::PathBuf, time::{Duration, Instant}};

async fn run(label: &str, mode: ListenerMode, port: u16, sequential_files: Option<Vec<usize>>) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let root = std::env::temp_dir().join(format!("cdm-spike-{label}"));
    let _ = std::fs::remove_dir_all(&root);
    let seed_dir = root.join("seed");
    let dl_dir = root.join("dl");
    std::fs::create_dir_all(seed_dir.join("pack"))?;
    std::fs::create_dir_all(&dl_dir)?;
    let data: Vec<u8> = (0..6_000_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(seed_dir.join("pack/a.bin"), &data)?;
    std::fs::write(seed_dir.join("pack/b.bin"), &data[..500_000])?;

    let t = create_torrent(&seed_dir.join("pack"), CreateTorrentOptions { name: Some("pack"), trackers: vec![], piece_length: Some(65536) }, &librqbit::spawn_utils::BlockingSpawner::new(4)).await?;
    println!("{label}: torrent created, output_folder={:?}", t.output_folder);
    let bytes = t.as_bytes()?; let ofold = t.output_folder.clone();
    let mk = |p: u16| SessionOptions {
        dht: None, disable_trackers: true, persistence: None, disable_local_service_discovery: true,
        listen: Some(ListenerOptions { mode, listen_addr: SocketAddr::from(([127,0,0,1], p)), ..Default::default() }),
        ..Default::default()
    };
    let seeder = Session::new_with_opts(seed_dir.clone(), mk(port)).await?;
    println!("{label}: seeder session up");
    let r = seeder.add_torrent(AddTorrent::from_bytes(bytes.clone()), Some(AddTorrentOptions { output_folder: Some(t.output_folder.to_string_lossy().into()), overwrite: true, ..Default::default() })).await?;
    match r { AddTorrentResponse::Added(_, h) => { println!("{label}: seeder added"); for _ in 0..20 { let st=h.stats(); println!("{label}: seeder state {} {}/{} fin={}", st.state, st.progress_bytes, st.total_bytes, st.finished); if st.finished {break;} tokio::time::sleep(Duration::from_millis(500)).await; } } AddTorrentResponse::AlreadyManaged(..) => println!("already"), AddTorrentResponse::ListOnly(_) => println!("listonly") }
    println!("{label}: seeder complete");
    let leecher = Session::new_with_opts(dl_dir.clone(), mk(port + 1)).await?;
    let start = Instant::now();
    let r = leecher.add_torrent(AddTorrent::from_bytes(bytes), Some(AddTorrentOptions {
        initial_peers: Some(vec![SocketAddr::from(([127,0,0,1], port))]),
        only_files: sequential_files.clone(), ..Default::default() })).await?;
    println!("{label}: leecher added");
    let h = r.into_handle().expect("handle");
    tokio::time::timeout(Duration::from_secs(60), h.wait_until_completed()).await??;
    let s = h.stats();
    println!("{label}: OK in {:?}, progress {}/{} bytes", start.elapsed(), s.progress_bytes, s.total_bytes);
    let got = std::fs::read_dir(dl_dir.join("pack")).map(|d| d.count()).unwrap_or(0);
    println!("{label}: files on disk = {got}");
    Ok(())
}

#[tokio::main]
async fn main() {
    let _ = PathBuf::new();
    for (label, mode, port, sel) in [
        ("tcp", ListenerMode::TcpOnly, 41000, None),
        ("utp", ListenerMode::UtpOnly, 41010, None),
        ("select-a-only", ListenerMode::TcpOnly, 41020, Some(vec![0usize])),
    ] {
        if let Err(e) = run(label, mode, port, sel).await { println!("{label}: FAILED {e}"); }
    }
}
