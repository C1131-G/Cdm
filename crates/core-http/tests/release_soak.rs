//! Explicit M7 release workloads. The 50 GB test is opt-in in the dedicated release gate.

use core_http::net::{NetOptions, ProxyConfig};
use core_http::{
    checksum::sha256_file,
    downloader::{download, Options, Outcome},
};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    time::Duration,
};
use testserver::{body_byte, Config, TestServer};
use tokio::task::JoinSet;

const MB: u64 = 1024 * 1024;

fn output_root(name: &str) -> tempfile::TempDir {
    let parent = std::env::var_os("CDM_SOAK_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("target")
                .join("release-soak")
        });
    std::fs::create_dir_all(&parent).expect("create soak output parent");
    tempfile::Builder::new()
        .prefix(&format!("{name}-{}-", std::process::id()))
        .tempdir_in(parent)
        .expect("create isolated soak output directory")
}

fn options(directory: PathBuf, connections: usize) -> Options {
    Options {
        dest_dir: directory,
        net: NetOptions {
            proxy: ProxyConfig::Direct,
            ..Default::default()
        },
        connections,
        adaptive: false,
        backoff_base: Duration::from_millis(10),
        backoff_max: Duration::from_millis(100),
        save_interval: Duration::from_secs(1),
        mark_of_the_web: false,
        ..Default::default()
    }
}

fn expected_hash(size: u64) -> String {
    let mut hasher = Sha256::new();
    // Keep full blocks aligned to the 251-byte deterministic server pattern, then expand each
    // block by copying its initialized prefix instead of calculating 50 billion modulo values.
    const BLOCK_SIZE: usize = 251 * 260;
    let mut buffer = vec![0u8; BLOCK_SIZE];
    for (index, byte) in buffer[..251].iter_mut().enumerate() {
        *byte = body_byte(index as u64);
    }
    let mut initialized = 251;
    while initialized < buffer.len() {
        let copy_length = initialized.min(buffer.len() - initialized);
        buffer.copy_within(..copy_length, initialized);
        initialized += copy_length;
    }
    let mut offset = 0u64;
    while offset < size {
        let length = (size - offset).min(buffer.len() as u64) as usize;
        hasher.update(&buffer[..length]);
        offset += length as u64;
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn expected_hash_matches_the_test_server_pattern_across_block_edges() {
    let size = 80_000;
    let bytes: Vec<u8> = (0..size).map(body_byte).collect();
    let expected = Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    assert_eq!(expected_hash(size), expected);
}

#[tokio::test]
async fn one_hundred_simultaneous_downloads_complete_and_match_the_server() {
    let count = 100;
    let size = 2 * MB;
    let server = TestServer::start(Config::new(size).shared_throttle(25 * MB)).await;
    let root = output_root("concurrent");
    let mut jobs = JoinSet::new();
    for index in 0..count {
        let url = server.url();
        let destination = root.path().join(format!("{index:03}"));
        std::fs::create_dir_all(&destination).unwrap();
        jobs.spawn(async move { download(&url, options(destination, 1)).await });
    }
    while let Some(result) = jobs.join_next().await {
        let outcome = result
            .expect("download task did not panic")
            .expect("download failed");
        let Outcome::Completed(summary) = outcome else {
            panic!("download did not complete: {outcome:?}")
        };
        assert_eq!(summary.size, size);
        let bytes = std::fs::read(summary.path).unwrap();
        assert!(bytes
            .iter()
            .enumerate()
            .all(|(i, byte)| *byte == body_byte(i as u64)));
    }
    let peak = server.peak_connections();
    assert!(
        peak >= 80,
        "expected sustained high concurrency, saw {peak} active requests"
    );
    println!("release soak: {count} simultaneous 2 MiB downloads, peak connections {peak}");
}

#[tokio::test]
#[ignore = "50 GB release gate; run explicitly on a runner with at least 60 GB free disk"]
async fn fifty_gigabyte_download_completes_with_correct_edges() {
    const SIZE: u64 = 50_000_000_000;
    let server = TestServer::start(Config::new(SIZE)).await;
    let root = output_root("fifty-gb");
    let outcome = download(&server.url(), options(root.path().to_path_buf(), 16))
        .await
        .expect("50 GB download failed");
    let Outcome::Completed(summary) = outcome else {
        panic!("download did not complete: {outcome:?}")
    };
    assert_eq!(summary.size, SIZE);
    assert_eq!(std::fs::metadata(&summary.path).unwrap().len(), SIZE);
    assert_eq!(sha256_file(&summary.path).unwrap(), expected_hash(SIZE));

    let mut file = std::fs::File::open(&summary.path).unwrap();
    for offset in [0, 1, SIZE / 2, SIZE - 2, SIZE - 1] {
        file.seek(SeekFrom::Start(offset)).unwrap();
        let mut byte = [0];
        file.read_exact(&mut byte).unwrap();
        assert_eq!(byte[0], body_byte(offset), "byte at {offset}");
    }

    let seconds = summary.elapsed.as_secs_f64();
    println!(
        "release soak: 50 GB completed in {seconds:.1}s ({:.1} MB/s), {} connections",
        SIZE as f64 / seconds / MB as f64,
        summary.peak_connections
    );
}
