//! Token-bucket limiter (issue #13). Virtual time makes these exact and fast.

use core_http::limiter::{Limiter, Limits};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

const CHUNK: u64 = 16 * 1024;

/// Consume as fast as allowed for `secs`, return bytes taken.
async fn consume(limits: Limits, secs: u64) -> u64 {
    let end = Instant::now() + Duration::from_secs(secs);
    let mut total = 0;
    while Instant::now() < end {
        limits.acquire(CHUNK).await;
        total += CHUNK;
    }
    total
}

fn within(actual: u64, expected: u64, pct: f64) -> bool {
    let diff = (actual as f64 - expected as f64).abs();
    diff <= expected as f64 * pct
}

#[tokio::test(start_paused = true)]
async fn unlimited_never_waits() {
    let l = Limiter::new(None);
    let t = Instant::now();
    for _ in 0..1000 {
        l.acquire(CHUNK).await;
    }
    assert_eq!(t.elapsed(), Duration::ZERO);
}

#[tokio::test(start_paused = true)]
async fn rate_is_within_five_percent_over_ten_seconds() {
    let rate = 1_000_000;
    let limits = Limits {
        task: Some(Limiter::new(Some(rate))),
        global: None,
    };
    let got = consume(limits, 10).await;
    assert!(within(got, rate * 10, 0.05), "got {got}");
}

#[tokio::test(start_paused = true)]
async fn rate_can_change_while_running() {
    let l = Limiter::new(Some(1_000_000));
    let limits = Limits {
        task: Some(l.clone()),
        global: None,
    };
    let first = consume(limits.clone(), 5).await;
    l.set_rate(Some(2_000_000));
    assert_eq!(l.rate(), Some(2_000_000));
    let second = consume(limits.clone(), 5).await;
    assert!(within(first, 5_000_000, 0.05), "first {first}");
    assert!(within(second, 10_000_000, 0.05), "second {second}");
    l.set_rate(None);
    let t = Instant::now();
    limits.acquire(100 * CHUNK).await;
    assert_eq!(
        t.elapsed(),
        Duration::ZERO,
        "unlimited after set_rate(None)"
    );
}

#[tokio::test(start_paused = true)]
async fn global_limit_is_shared_and_nobody_starves() {
    let global = Limiter::new(Some(3_000_000));
    let totals: Vec<Arc<AtomicU64>> = (0..3).map(|_| Arc::new(AtomicU64::new(0))).collect();
    let mut tasks = Vec::new();
    for t in &totals {
        let limits = Limits {
            task: None,
            global: Some(global.clone()),
        };
        let t = t.clone();
        tasks.push(tokio::spawn(async move {
            t.store(consume(limits, 10).await, Ordering::SeqCst);
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    let sum: u64 = totals.iter().map(|t| t.load(Ordering::SeqCst)).sum();
    assert!(within(sum, 30_000_000, 0.05), "sum {sum}");
    for t in &totals {
        let v = t.load(Ordering::SeqCst);
        assert!(within(v, 10_000_000, 0.15), "unfair share {v}");
    }
}

#[tokio::test(start_paused = true)]
async fn per_task_limit_applies_below_the_global_one() {
    let global = Limiter::new(Some(10_000_000));
    let slow = Limits {
        task: Some(Limiter::new(Some(1_000_000))),
        global: Some(global.clone()),
    };
    let fast = Limits {
        task: None,
        global: Some(global),
    };
    let (a, b) = tokio::join!(consume(slow, 10), consume(fast, 10));
    assert!(within(a, 10_000_000, 0.05), "slow {a}");
    assert!(
        b > 50_000_000,
        "fast task should use the remaining global budget: {b}"
    );
}
