//! Saturation benchmark: one connection vs the engine on a shaped test line.
//! `cargo run --release -p core_http --example bench` prints a markdown table.

use core_http::downloader::{download, Options, Outcome};
use core_http::net::{NetOptions, ProxyConfig};
use std::time::Duration;
use testserver::{Config, TestServer};

const MB: u64 = 1024 * 1024;

async fn run(url: &str, connections: usize, adaptive: bool) -> (f64, usize) {
    let dir = tempfile_dir();
    let o = Options {
        dest_dir: dir.clone(),
        net: NetOptions {
            proxy: ProxyConfig::Direct,
            ..Default::default()
        },
        connections,
        adaptive,
        mark_of_the_web: false,
        save_interval: Duration::from_secs(5),
        adapt_interval: Duration::from_millis(50),
        ..Default::default()
    };
    let Outcome::Completed(s) = download(url, o).await.expect("download") else {
        panic!("not completed")
    };
    let _ = std::fs::remove_dir_all(&dir);
    (s.size as f64 / s.elapsed.as_secs_f64(), s.peak_connections)
}

fn tempfile_dir() -> std::path::PathBuf {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let d = std::env::temp_dir().join(format!("cdm-bench-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Run aria2c (path in `CDM_ARIA2`, else `aria2c` on PATH) and return MB/s, if it is available.
fn aria2(url: &str, size: u64, connections: usize) -> Option<f64> {
    let exe = std::env::var("CDM_ARIA2").unwrap_or_else(|_| "aria2c".into());
    let dir = tempfile_dir();
    let t = std::time::Instant::now();
    let ok = std::process::Command::new(exe)
        .args([
            "-q",
            "--allow-overwrite=true",
            "--file-allocation=none",
            "--min-split-size=1M",
        ])
        .arg(format!("-x{connections}"))
        .arg(format!("-s{connections}"))
        .arg("-d")
        .arg(&dir)
        .arg("-o")
        .arg("f.bin")
        .arg(url)
        .status()
        .ok()?
        .success();
    let rate = size as f64 / t.elapsed().as_secs_f64();
    let right_size = std::fs::metadata(dir.join("f.bin")).is_ok_and(|m| m.len() == size);
    let _ = std::fs::remove_dir_all(&dir);
    (ok && right_size).then_some(rate)
}

#[tokio::main]
async fn main() {
    let size = 200 * MB;
    println!("| line | per-connection cap | strategy | MB/s | % of line | connections |");
    println!("|---|---|---|---|---|---|");
    for (line, per) in [(20 * MB, 2 * MB), (50 * MB, 4 * MB), (10 * MB, 10 * MB)] {
        let s = TestServer::start(Config::new(size).throttle(per).shared_throttle(line)).await;
        for (name, c, a) in [
            ("single connection", 1, false),
            ("engine (8, adaptive)", 8, true),
        ] {
            let (rate, peak) = run(&s.url(), c, a).await;
            println!(
                "| {} MB/s | {} MB/s | {name} | {:.1} | {:.0}% | {peak} |",
                line / MB,
                per / MB,
                rate / MB as f64,
                rate / line as f64 * 100.0
            );
        }
        for n in [8, 16] {
            if let Some(rate) = aria2(&s.url(), size, n) {
                println!(
                    "| {} MB/s | {} MB/s | aria2 1.37 (-x{n}) | {:.1} | {:.0}% | {n} |",
                    line / MB,
                    per / MB,
                    rate / MB as f64,
                    rate / line as f64 * 100.0
                );
            }
        }
    }
}
