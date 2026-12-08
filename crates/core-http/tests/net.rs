//! Auth, cookies, headers, referer, proxies, credential stripping, redaction (issue #14).

use core_http::net::{build_client, redact_url, NetOptions, ProxyConfig, Secret};
use core_http::{probe_with, ProbeError};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use testserver::{Config, TestServer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

const BASIC_UP: &str = "Basic dTpw"; // u:p

fn full_opts() -> NetOptions {
    NetOptions {
        headers: vec![("X-Token".into(), Secret::new("tok-123"))],
        cookie: Some(Secret::new("session=abc")),
        referer: Some("https://origin.example/page".into()),
        basic_auth: Some(("u".into(), Secret::new("p"))),
        proxy: ProxyConfig::Direct,
        ..Default::default()
    }
}

fn gated() -> Config {
    Config::new(1_000)
        .require_header("Cookie", "session=abc")
        .require_header("Referer", "https://origin.example/page")
        .require_header("Authorization", BASIC_UP)
        .require_header("X-Token", "tok-123")
}

#[tokio::test]
async fn server_requiring_cookie_referer_basic_and_header_is_satisfied() {
    let s = TestServer::start(gated()).await;
    let opts = full_opts();
    let client = build_client(&opts).unwrap();
    let p = probe_with(&client, &opts, &s.url()).await.unwrap();
    assert_eq!(p.size, Some(1_000));
}

#[tokio::test]
async fn missing_credentials_are_rejected() {
    let s = TestServer::start(gated()).await;
    let opts = NetOptions {
        proxy: ProxyConfig::Direct,
        ..Default::default()
    };
    let client = build_client(&opts).unwrap();
    let err = probe_with(&client, &opts, &s.url()).await.unwrap_err();
    assert!(matches!(err, ProbeError::Status(401)), "{err}");
}

#[tokio::test]
async fn credentials_follow_same_origin_redirects() {
    let s = TestServer::start(gated()).await;
    let opts = full_opts();
    let client = build_client(&opts).unwrap();
    let p = probe_with(&client, &opts, &s.url_for("/redirect"))
        .await
        .unwrap();
    assert_eq!(p.final_url.path(), "/file.bin");
}

#[tokio::test]
async fn credentials_are_stripped_on_cross_origin_redirect() {
    let other = TestServer::start(Config::new(1_000)).await;
    let first = TestServer::start(Config::new(1_000).redirect_target(&other.url())).await;
    let opts = full_opts();
    let client = build_client(&opts).unwrap();
    let p = probe_with(&client, &opts, &first.url_for("/redirect"))
        .await
        .unwrap();
    assert_eq!(p.size, Some(1_000));

    let sent_first = first.requests();
    assert!(
        sent_first.iter().any(|r| r.header("cookie").is_some()),
        "origin gets credentials"
    );
    for r in other.requests() {
        for h in ["cookie", "authorization", "x-token", "referer"] {
            assert!(r.header(h).is_none(), "{h} leaked cross-origin: {r:?}");
        }
        assert_eq!(r.accept_encoding.as_deref(), Some("identity"));
    }
    assert!(!other.requests().is_empty());
}

#[test]
fn debug_output_never_contains_secrets() {
    let text = format!("{:?}", full_opts());
    for secret in ["tok-123", "session=abc", "origin.example", "\"p\""] {
        assert!(!text.contains(secret), "{secret} leaked in {text}");
    }
    assert!(text.contains("X-Token"), "header names are fine to show");
    assert_eq!(format!("{:?}", Secret::new("hunter2")), "***");
}

#[test]
fn urls_are_redacted_before_logging() {
    let u = Url::parse(
        "https://user:pw@host.example/f.zip?id=7&token=SECRET1&X-Amz-Signature=SECRET2&Key=SECRET3",
    )
    .unwrap();
    let r = redact_url(&u);
    for s in ["user", "pw@", "SECRET1", "SECRET2", "SECRET3"] {
        assert!(!r.contains(s), "{s} in {r}");
    }
    assert!(r.contains("id=7"), "{r}");
    assert_eq!(redact_url(&Url::parse("http://h/p").unwrap()), "http://h/p");
}

#[test]
fn invalid_proxy_is_an_error() {
    let o = NetOptions {
        proxy: ProxyConfig::Http("not a url".into()),
        ..Default::default()
    };
    assert!(build_client(&o).is_err());
}

/// Minimal forward proxy: rewrites the request line to origin form and pipes both ways.
async fn http_proxy(counter: Arc<AtomicUsize>) -> std::net::SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut c, _)) = l.accept().await {
            let counter = counter.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = c.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let mut lines = head.split("\r\n");
                let first = lines.next().unwrap_or("");
                let mut parts = first.split(' ');
                let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
                let Ok(u) = Url::parse(target) else { return };
                counter.fetch_add(1, Ordering::SeqCst);
                let host = format!(
                    "{}:{}",
                    u.host_str().unwrap(),
                    u.port_or_known_default().unwrap()
                );
                let Ok(mut up) = TcpStream::connect(&host).await else {
                    return;
                };
                let rest: Vec<&str> = lines.collect();
                let path = &u[url::Position::BeforePath..];
                let req = format!("{method} {path} HTTP/1.1\r\n{}", rest.join("\r\n"));
                let _ = up.write_all(req.as_bytes()).await;
                let _ = tokio::io::copy_bidirectional(&mut c, &mut up).await;
            });
        }
    });
    addr
}

/// Minimal SOCKS5 server: no auth, CONNECT only.
async fn socks5_proxy(counter: Arc<AtomicUsize>) -> std::net::SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut c, _)) = l.accept().await {
            let counter = counter.clone();
            tokio::spawn(async move {
                let mut b = [0u8; 2];
                if c.read_exact(&mut b).await.is_err() {
                    return;
                }
                let mut methods = vec![0u8; b[1] as usize];
                let _ = c.read_exact(&mut methods).await;
                let _ = c.write_all(&[5, 0]).await;
                let mut req = [0u8; 4];
                if c.read_exact(&mut req).await.is_err() {
                    return;
                }
                let host = match req[3] {
                    1 => {
                        let mut ip = [0u8; 4];
                        let _ = c.read_exact(&mut ip).await;
                        std::net::Ipv4Addr::from(ip).to_string()
                    }
                    3 => {
                        let mut len = [0u8; 1];
                        let _ = c.read_exact(&mut len).await;
                        let mut name = vec![0u8; len[0] as usize];
                        let _ = c.read_exact(&mut name).await;
                        String::from_utf8_lossy(&name).to_string()
                    }
                    _ => return,
                };
                let mut port = [0u8; 2];
                let _ = c.read_exact(&mut port).await;
                let port = u16::from_be_bytes(port);
                counter.fetch_add(1, Ordering::SeqCst);
                let Ok(mut up) = TcpStream::connect((host.as_str(), port)).await else {
                    return;
                };
                let _ = c.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await;
                let _ = tokio::io::copy_bidirectional(&mut c, &mut up).await;
            });
        }
    });
    addr
}

#[tokio::test]
async fn http_proxy_is_used() {
    let s = TestServer::start(Config::new(500)).await;
    let hits = Arc::new(AtomicUsize::new(0));
    let proxy = http_proxy(hits.clone()).await;
    let opts = NetOptions {
        proxy: ProxyConfig::Http(format!("http://{proxy}")),
        ..Default::default()
    };
    let client = build_client(&opts).unwrap();
    let p = probe_with(&client, &opts, &s.url()).await.unwrap();
    assert_eq!(p.size, Some(500));
    assert!(
        hits.load(Ordering::SeqCst) >= 1,
        "request did not go through the proxy"
    );
}

#[tokio::test]
async fn socks5_proxy_is_used() {
    let s = TestServer::start(Config::new(500)).await;
    let hits = Arc::new(AtomicUsize::new(0));
    let proxy = socks5_proxy(hits.clone()).await;
    let opts = NetOptions {
        proxy: ProxyConfig::Socks5(format!("socks5://{proxy}")),
        ..Default::default()
    };
    let client = build_client(&opts).unwrap();
    let p = probe_with(&client, &opts, &s.url()).await.unwrap();
    assert_eq!(p.size, Some(500));
    assert!(
        hits.load(Ordering::SeqCst) >= 1,
        "request did not go through SOCKS5"
    );
}
