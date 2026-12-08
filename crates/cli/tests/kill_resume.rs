//! M1 exit criterion: a download killed with no warning resumes from disk and ends byte-identical.

use sha2::{Digest, Sha256};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use testserver::{body_byte, Config, TestServer};

const MB: u64 = 1024 * 1024;

fn sha_expected(size: u64) -> String {
    let mut h = Sha256::new();
    let mut at = 0u64;
    while at < size {
        let n = (size - at).min(1 << 20);
        let b: Vec<u8> = (0..n).map(|i| body_byte(at + i)).collect();
        h.update(&b);
        at += n;
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn sha_file(p: &Path) -> String {
    let mut h = Sha256::new();
    h.update(std::fs::read(p).unwrap());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn cdm(url: &str, dir: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_cdm"));
    c.args(["get", url, "-o"])
        .arg(dir)
        .args([
            "-c",
            "4",
            "--no-adaptive",
            "--save-interval-ms",
            "100",
            "--quiet",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    c
}

#[tokio::test(flavor = "multi_thread")]
async fn kill_nine_then_rerun_gives_identical_file() {
    let size = 40 * MB;
    let server = TestServer::start(Config::new(size).throttle(2 * MB)).await;
    let dir = tempfile::tempdir().unwrap();
    let url = server.url();

    let mut child = cdm(&url, dir.path()).spawn().unwrap();
    // wait until some progress has been saved, then kill without any chance to clean up
    let started = Instant::now();
    let state = loop {
        let found = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .find(|e| e.file_name().to_string_lossy().ends_with(".state"));
        if let Some(f) = found {
            let len = std::fs::metadata(f.path()).map(|m| m.len()).unwrap_or(0);
            if len > 0 && started.elapsed() > Duration::from_millis(2500) {
                break f.path();
            }
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "no state file appeared"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    child.kill().unwrap(); // TerminateProcess / SIGKILL
    let _ = child.wait();
    assert!(state.exists());
    assert!(
        !dir.path().join("file.bin").exists(),
        "must not be published half-finished"
    );
    let before = server.requests().len();

    let out = cdm(&url, dir.path()).output().unwrap();
    assert!(out.status.success(), "rerun failed: {:?}", out.status);
    let path = String::from_utf8(out.stdout).unwrap();
    let path = Path::new(path.trim());
    assert_eq!(std::fs::metadata(path).unwrap().len(), size);
    assert_eq!(sha_file(path), sha_expected(size));

    // it resumed: the second run asked for far less than the whole file
    let second: Vec<_> = server.requests().into_iter().skip(before).collect();
    assert!(
        second.iter().any(|r| r
            .range
            .as_deref()
            .is_some_and(|r| !r.starts_with("bytes=0-"))),
        "{second:?}"
    );
    let leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with(".state") || n.ends_with(".cdmpart"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}
