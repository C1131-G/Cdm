//! Probe behavior against `testserver` (issue #7).

use core_http::{check_redirect, filename_from_disposition, probe, probe_client, Warning};
use testserver::{Config, TestServer};
use url::Url;

async fn run(cfg: Config) -> (TestServer, core_http::Probe) {
    let s = TestServer::start(cfg).await;
    let p = probe(&probe_client(), &s.url()).await.unwrap();
    (s, p)
}

#[tokio::test]
async fn head_ok_reports_size_ranges_and_validators() {
    let (_s, p) = run(Config::new(12_345)).await;
    assert_eq!(p.size, Some(12_345));
    assert!(p.accepts_ranges);
    assert_eq!(p.etag.as_deref(), Some("\"v1\""));
    assert_eq!(p.filename, "file.bin");
}

#[tokio::test]
async fn head_blocked_falls_back_to_ranged_get() {
    let (s, p) = run(Config::new(5_000).block_head()).await;
    assert_eq!(p.size, Some(5_000));
    assert!(p.accepts_ranges);
    let log = s.requests();
    assert_eq!(log[0].method, "HEAD");
    assert_eq!(log[1].method, "GET");
    assert_eq!(log[1].range.as_deref(), Some("bytes=0-0"));
}

#[tokio::test]
async fn no_accept_ranges_means_single_stream() {
    let (_s, p) = run(Config::new(1_000).ignore_ranges()).await;
    assert_eq!(p.size, Some(1_000));
    assert!(!p.accepts_ranges);
}

#[tokio::test]
async fn server_answering_200_to_range_is_detected() {
    let (_s, p) = run(Config::new(1_000).lie_about_ranges()).await;
    assert!(
        !p.accepts_ranges,
        "Accept-Ranges header alone must not be trusted"
    );
    assert_eq!(p.size, Some(1_000));
}

#[tokio::test]
async fn follows_redirects_and_reports_final_url() {
    let s = TestServer::start(Config::new(100)).await;
    let p = probe(&probe_client(), &s.url_for("/redirect"))
        .await
        .unwrap();
    assert_eq!(p.final_url.path(), "/file.bin");
    assert_eq!(p.filename, "file.bin");
}

#[tokio::test]
async fn filename_from_content_disposition() {
    let (_s, p) =
        run(Config::new(10).content_disposition("attachment; filename=\"report 1.zip\"")).await;
    assert_eq!(p.filename, "report 1.zip");
}

#[tokio::test]
async fn unknown_size_is_none() {
    let (_s, p) = run(Config::new(10).unknown_size()).await;
    assert_eq!(p.size, None);
    assert!(!p.accepts_ranges);
}

#[tokio::test]
async fn never_asks_for_gzip() {
    let s = TestServer::start(Config::new(100).block_head()).await;
    probe(&probe_client(), &s.url()).await.unwrap();
    for r in s.requests() {
        assert_eq!(r.accept_encoding.as_deref(), Some("identity"), "{r:?}");
    }
}

#[tokio::test]
async fn http_error_status_is_an_error() {
    let s = TestServer::start(Config::new(10)).await;
    let e = probe(&probe_client(), &s.url_for("/missing"))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("404"), "{e}");
}

#[tokio::test]
async fn rejects_non_http_schemes() {
    assert!(probe(&probe_client(), "ftp://example.com/a").await.is_err());
    assert!(probe(&probe_client(), "file:///c:/a").await.is_err());
}

#[tokio::test]
async fn warns_on_loopback_target() {
    let (_s, p) = run(Config::new(10)).await;
    assert!(p.warnings.contains(&Warning::PrivateTarget));
}

#[test]
fn redirect_policy() {
    let u = |s: &str| Url::parse(s).unwrap();
    assert!(check_redirect(&u("https://a.com/x"), &u("https://b.com/y")).is_ok());
    assert!(check_redirect(&u("http://a.com/x"), &u("https://a.com/y")).is_ok());
    assert!(
        check_redirect(&u("https://a.com/x"), &u("http://a.com/y")).is_err(),
        "downgrade"
    );
    assert!(check_redirect(&u("https://a.com/x"), &u("ftp://a.com/y")).is_err());
    assert!(check_redirect(&u("https://a.com/x"), &u("file:///c:/y")).is_err());
}

#[test]
fn content_disposition_parsing() {
    assert_eq!(
        filename_from_disposition("attachment; filename=\"a b.zip\"").as_deref(),
        Some("a b.zip")
    );
    assert_eq!(
        filename_from_disposition("attachment; filename=a.zip").as_deref(),
        Some("a.zip")
    );
    assert_eq!(
        filename_from_disposition("attachment; filename*=UTF-8''na%C3%AFve%20file.txt").as_deref(),
        Some("naïve file.txt")
    );
    assert_eq!(
        filename_from_disposition("attachment; filename=\"..\\..\\evil.exe\"").as_deref(),
        Some("evil.exe"),
        "directory parts are stripped"
    );
    assert_eq!(filename_from_disposition("inline"), None);
}
