//! System/environment proxy selection (issue #14). Own binary: it sets process environment.

use core_http::net::{build_client, NetOptions, ProxyConfig};
use core_http::probe_with;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use testserver::{Config, TestServer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

#[tokio::test]
async fn system_proxy_from_environment_is_honoured() {
    let s = TestServer::start(Config::new(321)).await;
    let hits = Arc::new(AtomicUsize::new(0));
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = l.local_addr().unwrap();
    let h = hits.clone();
    tokio::spawn(async move {
        while let Ok((mut c, _)) = l.accept().await {
            let h = h.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = c.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let mut lines = head.split("\r\n");
                let mut first = lines.next().unwrap_or("").split(' ');
                let (method, target) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
                let Ok(u) = Url::parse(target) else { return };
                h.fetch_add(1, Ordering::SeqCst);
                let host = format!(
                    "{}:{}",
                    u.host_str().unwrap(),
                    u.port_or_known_default().unwrap()
                );
                let Ok(mut up) = TcpStream::connect(&host).await else {
                    return;
                };
                let rest: Vec<&str> = lines.collect();
                let req = format!(
                    "{method} {} HTTP/1.1\r\n{}",
                    &u[url::Position::BeforePath..],
                    rest.join("\r\n")
                );
                let _ = up.write_all(req.as_bytes()).await;
                let _ = tokio::io::copy_bidirectional(&mut c, &mut up).await;
            });
        }
    });

    std::env::set_var("HTTP_PROXY", format!("http://{proxy}"));
    std::env::set_var("http_proxy", format!("http://{proxy}"));
    std::env::remove_var("NO_PROXY");
    std::env::remove_var("no_proxy");

    let opts = NetOptions {
        proxy: ProxyConfig::System,
        ..Default::default()
    };
    let client = build_client(&opts).unwrap();
    let p = probe_with(&client, &opts, &s.url()).await.unwrap();
    assert_eq!(p.size, Some(321));
    assert!(hits.load(Ordering::SeqCst) >= 1, "system proxy was ignored");

    // Direct must bypass it.
    let before = hits.load(Ordering::SeqCst);
    let direct = NetOptions {
        proxy: ProxyConfig::Direct,
        ..Default::default()
    };
    let client = build_client(&direct).unwrap();
    probe_with(&client, &direct, &s.url()).await.unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), before);
}
