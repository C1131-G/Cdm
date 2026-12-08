//! Tests of the test server itself: one per configurable behavior.

use std::time::{Duration, Instant};
use testserver::{body_byte, Config, TestServer};

fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

fn expected(range: std::ops::Range<usize>) -> Vec<u8> {
    range.map(|i| body_byte(i as u64)).collect()
}

#[tokio::test]
async fn serves_full_body_with_headers() {
    let s = TestServer::start(Config::new(10_000)).await;
    let r = client().get(s.url()).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["accept-ranges"], "bytes");
    assert_eq!(r.headers()["etag"], "\"v1\"");
    assert_eq!(r.bytes().await.unwrap().to_vec(), expected(0..10_000));
}

#[tokio::test]
async fn head_returns_size_without_body() {
    let s = TestServer::start(Config::new(5_000)).await;
    let r = client().head(s.url()).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["content-length"], "5000");
}

#[tokio::test]
async fn serves_byte_ranges() {
    let s = TestServer::start(Config::new(10_000)).await;
    let r = client()
        .get(s.url())
        .header("Range", "bytes=100-199")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 206);
    assert_eq!(r.headers()["content-range"], "bytes 100-199/10000");
    assert_eq!(r.bytes().await.unwrap().to_vec(), expected(100..200));

    let r = client()
        .get(s.url())
        .header("Range", "bytes=9990-")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 206);
    assert_eq!(r.bytes().await.unwrap().to_vec(), expected(9990..10_000));
}

#[tokio::test]
async fn unsatisfiable_range_is_416() {
    let s = TestServer::start(Config::new(100)).await;
    let r = client()
        .get(s.url())
        .header("Range", "bytes=500-600")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 416);
}

#[tokio::test]
async fn can_ignore_range_header() {
    let s = TestServer::start(Config::new(1_000).ignore_ranges()).await;
    let r = client()
        .get(s.url())
        .header("Range", "bytes=10-19")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert!(r.headers().get("accept-ranges").is_none());
    assert_eq!(r.bytes().await.unwrap().len(), 1_000);
}

#[tokio::test]
async fn throttles_to_bytes_per_second() {
    let s = TestServer::start(Config::new(20_000).throttle(40_000)).await;
    let start = Instant::now();
    let body = client()
        .get(s.url())
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let took = start.elapsed();
    assert_eq!(body.len(), 20_000);
    assert!(took >= Duration::from_millis(400), "too fast: {took:?}");
    assert!(took < Duration::from_secs(3), "too slow: {took:?}");
}

#[tokio::test]
async fn drops_connection_at_byte() {
    let s = TestServer::start(Config::new(10_000).drop_at(4_000)).await;
    let r = client().get(s.url()).send().await.unwrap();
    assert!(r.bytes().await.is_err(), "body should be cut short");
}

#[tokio::test]
async fn etag_changes_after_n_requests() {
    let s = TestServer::start(Config::new(100).etag_change_after(2)).await;
    let etag = |r: reqwest::Response| r.headers()["etag"].to_str().unwrap().to_string();
    assert_eq!(etag(client().head(s.url()).send().await.unwrap()), "\"v1\"");
    assert_eq!(etag(client().head(s.url()).send().await.unwrap()), "\"v1\"");
    assert_eq!(etag(client().head(s.url()).send().await.unwrap()), "\"v2\"");
}

#[tokio::test]
async fn url_expires_after_duration() {
    let s = TestServer::start(Config::new(100).expire_after(Duration::from_millis(300))).await;
    assert_eq!(client().get(s.url()).send().await.unwrap().status(), 200);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(client().get(s.url()).send().await.unwrap().status(), 403);
}

#[tokio::test]
async fn caps_concurrent_connections_per_ip() {
    let s = TestServer::start(Config::new(200_000).throttle(100_000).per_ip_cap(2)).await;
    let c = client();
    let slow = |c: reqwest::Client, u: String| {
        tokio::spawn(async move {
            let r = c.get(u).send().await.unwrap();
            let status = r.status();
            r.bytes().await.unwrap();
            status
        })
    };
    let a = slow(c.clone(), s.url());
    let b = slow(c.clone(), s.url());
    tokio::time::sleep(Duration::from_millis(200)).await;
    let third = client().get(s.url()).send().await.unwrap().status();
    assert_eq!(third, 429);
    assert_eq!(a.await.unwrap(), 200);
    assert_eq!(b.await.unwrap(), 200);
}

#[tokio::test]
async fn counts_requests() {
    let s = TestServer::start(Config::new(10)).await;
    client().get(s.url()).send().await.unwrap();
    client().head(s.url()).send().await.unwrap();
    assert_eq!(s.request_count(), 2);
}

#[tokio::test]
async fn head_can_be_blocked() {
    let s = TestServer::start(Config::new(10).block_head()).await;
    assert_eq!(client().head(s.url()).send().await.unwrap().status(), 405);
    assert_eq!(client().get(s.url()).send().await.unwrap().status(), 200);
}

#[tokio::test]
async fn redirect_and_missing_paths() {
    let s = TestServer::start(Config::new(10)).await;
    let c = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let r = c.get(s.url_for("/redirect")).send().await.unwrap();
    assert_eq!(r.status(), 302);
    assert_eq!(r.headers()["location"], "/file.bin");
    assert_eq!(
        client()
            .get(s.url_for("/missing"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
}

#[tokio::test]
async fn sends_content_disposition_and_hides_size() {
    let s = TestServer::start(
        Config::new(10)
            .content_disposition("attachment; filename=\"a.zip\"")
            .unknown_size(),
    )
    .await;
    let r = client().get(s.url()).send().await.unwrap();
    assert_eq!(
        r.headers()["content-disposition"],
        "attachment; filename=\"a.zip\""
    );
    assert!(r.headers().get("content-length").is_none());
    assert!(r.headers().get("accept-ranges").is_none());
    assert_eq!(r.bytes().await.unwrap().len(), 10);
}

#[tokio::test]
async fn records_requests() {
    let s = TestServer::start(Config::new(10)).await;
    client()
        .get(s.url())
        .header("Range", "bytes=0-0")
        .header("Accept-Encoding", "identity")
        .send()
        .await
        .unwrap();
    let log = s.requests();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].method, "GET");
    assert_eq!(log[0].range.as_deref(), Some("bytes=0-0"));
    assert_eq!(log[0].accept_encoding.as_deref(), Some("identity"));
}

#[tokio::test]
async fn shared_throttle_limits_all_connections_together() {
    let s = TestServer::start(Config::new(100_000).shared_throttle(100_000)).await;
    let start = Instant::now();
    let a = tokio::spawn({
        let u = s.url();
        async move {
            client()
                .get(u)
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap()
                .len()
        }
    });
    let b = tokio::spawn({
        let u = s.url();
        async move {
            client()
                .get(u)
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap()
                .len()
        }
    });
    assert_eq!(a.await.unwrap() + b.await.unwrap(), 200_000);
    let took = start.elapsed();
    assert!(took >= Duration::from_millis(1700), "too fast: {took:?}");
    assert!(took < Duration::from_secs(4), "too slow: {took:?}");
}

#[tokio::test]
async fn flaky_server_fails_some_requests_deterministically() {
    let s = TestServer::start(Config::new(20_000).flaky(0.5, 7)).await;
    let (mut ok, mut bad) = (0, 0);
    for _ in 0..30 {
        match client().get(s.url()).send().await {
            Ok(r) if r.status() == 200 => match r.bytes().await {
                Ok(b) if b.len() == 20_000 => ok += 1,
                _ => bad += 1,
            },
            _ => bad += 1,
        }
    }
    assert!(ok > 3 && bad > 3, "ok={ok} bad={bad}");
}

#[tokio::test]
async fn fail_first_answers_status_with_retry_after() {
    let s = TestServer::start(Config::new(10).fail_first(2, 503, Some(1))).await;
    for _ in 0..2 {
        let r = client().get(s.url()).send().await.unwrap();
        assert_eq!(r.status(), 503);
        assert_eq!(r.headers()["retry-after"], "1");
    }
    assert_eq!(client().get(s.url()).send().await.unwrap().status(), 200);
}

#[tokio::test]
async fn required_headers_gate_access() {
    let s = TestServer::start(
        Config::new(10)
            .require_header("Cookie", "session=abc")
            .require_header("Authorization", "Basic dTpw"),
    )
    .await;
    let r = client().get(s.url()).send().await.unwrap();
    assert_eq!(
        r.status(),
        401,
        "authorization is checked first or cookie 403"
    );
    let r = client()
        .get(s.url())
        .header("Authorization", "Basic dTpw")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403, "cookie missing");
    let r = client()
        .get(s.url())
        .header("Authorization", "Basic dTpw")
        .header("Cookie", "session=abc")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
}

#[tokio::test]
async fn stale_if_range_returns_full_body() {
    let s = TestServer::start(Config::new(1_000)).await;
    let r = client()
        .get(s.url())
        .header("Range", "bytes=10-19")
        .header("If-Range", "\"v1\"")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 206);
    let r = client()
        .get(s.url())
        .header("Range", "bytes=10-19")
        .header("If-Range", "\"old\"")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.bytes().await.unwrap().len(), 1_000);
}

#[tokio::test]
async fn redirect_target_can_be_absolute() {
    let other = TestServer::start(Config::new(5)).await;
    let s = TestServer::start(Config::new(5).redirect_target(&other.url())).await;
    let c = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let r = c.get(s.url_for("/redirect")).send().await.unwrap();
    assert_eq!(r.headers()["location"].to_str().unwrap(), other.url());
}

#[tokio::test]
async fn records_headers_and_peak_connections() {
    let s = TestServer::start(Config::new(60_000).throttle(60_000)).await;
    let c = client();
    let a = tokio::spawn({
        let (c, u) = (c.clone(), s.url());
        async move {
            c.get(u)
                .header("X-Test", "1")
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap()
        }
    });
    let b = tokio::spawn({
        let (c, u) = (c.clone(), s.url());
        async move { c.get(u).send().await.unwrap().bytes().await.unwrap() }
    });
    a.await.unwrap();
    b.await.unwrap();
    assert!(s.peak_connections() >= 2);
    assert!(s.requests().iter().any(|r| r.header("x-test") == Some("1")));
}

#[tokio::test]
async fn fail_ranged_spares_the_probe_but_fails_range_requests() {
    let s = TestServer::start(Config::new(1000).fail_ranged(2, 503, Some(1))).await;
    let probe = client()
        .get(s.url())
        .header("Range", "bytes=0-0")
        .send()
        .await
        .unwrap();
    assert_eq!(probe.status(), 206);
    for _ in 0..2 {
        let r = client()
            .get(s.url())
            .header("Range", "bytes=10-99")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 503);
        assert_eq!(r.headers()["retry-after"], "1");
    }
    let ok = client()
        .get(s.url())
        .header("Range", "bytes=10-99")
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 206);
}
