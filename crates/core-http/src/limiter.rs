//! Token-bucket speed limiter (issue #13).
//!
//! Callers reserve bytes with [`Limiter::acquire`]. A reservation is taken immediately (the
//! bucket may go into debt) and the caller sleeps for the debt, so the long-run rate is exact
//! and waiting callers are served in arrival order: nobody starves.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;

/// How much unused time the bucket may bank, as a fraction of a second.
const BURST: f64 = 0.05;

#[derive(Debug)]
struct Inner {
    /// Bytes per second; `None` means unlimited.
    rate: Option<u64>,
    /// Available bytes; negative while callers are waiting out a reservation.
    tokens: f64,
    last: Instant,
}

impl Inner {
    fn refill(&mut self, now: Instant) {
        if let Some(rate) = self.rate {
            let dt = now.duration_since(self.last).as_secs_f64();
            self.tokens = (self.tokens + dt * rate as f64).min(rate as f64 * BURST);
        }
        self.last = now;
    }
}

/// A shareable rate limiter.
#[derive(Debug)]
pub struct Limiter {
    inner: Mutex<Inner>,
}

impl Limiter {
    /// New limiter. `None` means unlimited.
    pub fn new(rate: Option<u64>) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner {
                rate,
                tokens: rate.map_or(0.0, |r| r as f64 * BURST),
                last: Instant::now(),
            }),
        })
    }

    /// Change the rate while transfers are running.
    pub fn set_rate(&self, rate: Option<u64>) {
        let mut g = self.inner.lock().unwrap();
        g.refill(Instant::now());
        g.rate = rate;
        g.tokens = g.tokens.min(rate.map_or(0.0, |r| r as f64 * BURST));
    }

    /// Current rate in bytes per second.
    pub fn rate(&self) -> Option<u64> {
        self.inner.lock().unwrap().rate
    }

    /// Reserve `n` bytes and wait until they may be used.
    pub async fn acquire(&self, n: u64) {
        let wait = {
            let mut g = self.inner.lock().unwrap();
            let Some(rate) = g.rate else { return };
            g.refill(Instant::now());
            g.tokens -= n as f64;
            if g.tokens >= 0.0 {
                return;
            }
            Duration::from_secs_f64(-g.tokens / rate as f64)
        };
        tokio::time::sleep(wait).await;
    }
}

/// The limits that apply to one download: its own and the global one.
#[derive(Clone, Debug, Default)]
pub struct Limits {
    /// Per-task limit.
    pub task: Option<Arc<Limiter>>,
    /// Limit shared by all tasks.
    pub global: Option<Arc<Limiter>>,
}

impl Limits {
    /// Wait until `n` bytes are allowed by both limiters.
    pub async fn acquire(&self, n: u64) {
        if let Some(t) = &self.task {
            t.acquire(n).await;
        }
        if let Some(g) = &self.global {
            g.acquire(n).await;
        }
    }
}
