//! Token-bucket rate limiter (port of src/main/engine/limiter.js). A rate of 0 means unlimited.

use std::sync::Mutex;
use std::time::{Duration, Instant};

pub struct RateLimiter {
    inner: Mutex<Bucket>,
}

struct Bucket {
    rate: f64, // bytes per second
    tokens: f64,
    last: Instant,
}

impl RateLimiter {
    pub fn new(bytes_per_sec: u64) -> Self {
        RateLimiter {
            inner: Mutex::new(Bucket { rate: bytes_per_sec as f64, tokens: bytes_per_sec as f64, last: Instant::now() }),
        }
    }

    pub fn set_rate(&self, bytes_per_sec: u64) {
        let mut b = self.inner.lock().unwrap();
        b.rate = bytes_per_sec as f64;
        b.tokens = b.rate;
        b.last = Instant::now();
    }

    /// Consume `n` bytes; returns how long the caller should wait before reading more.
    pub fn take(&self, n: usize) -> Duration {
        let mut b = self.inner.lock().unwrap();
        if b.rate <= 0.0 {
            return Duration::ZERO;
        }
        let now = Instant::now();
        let elapsed = now.duration_since(b.last).as_secs_f64();
        b.tokens = (b.tokens + elapsed * b.rate).min(b.rate);
        b.last = now;
        b.tokens -= n as f64;
        if b.tokens >= 0.0 {
            Duration::ZERO
        } else {
            Duration::from_secs_f64(-b.tokens / b.rate)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlimited_never_waits() {
        let l = RateLimiter::new(0);
        assert_eq!(l.take(10_000_000), Duration::ZERO);
    }

    #[test]
    fn over_budget_waits_in_proportion() {
        let l = RateLimiter::new(1000);
        assert_eq!(l.take(1000), Duration::ZERO);
        let w = l.take(500);
        assert!(w >= Duration::from_millis(450) && w <= Duration::from_millis(550), "{w:?}");
    }
}
