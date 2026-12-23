use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

/// Thread-safe async token-bucket rate limiter.
/// Rate `0` means unlimited throughput.
#[derive(Clone)]
pub struct RateLimiter {
    rate_bps: Arc<AtomicU64>,
    state: Arc<Mutex<BucketState>>,
}

struct BucketState {
    tokens: f64,
    last_refill: Instant,
}

impl RateLimiter {
    pub fn new(bytes_per_sec: u64) -> Self {
        Self {
            rate_bps: Arc::new(AtomicU64::new(bytes_per_sec)),
            state: Arc::new(Mutex::new(BucketState {
                tokens: bytes_per_sec as f64,
                last_refill: Instant::now(),
            })),
        }
    }

    pub fn set_rate(&self, bytes_per_sec: u64) {
        self.rate_bps.store(bytes_per_sec, Ordering::Relaxed);
    }

    pub fn rate(&self) -> u64 {
        self.rate_bps.load(Ordering::Relaxed)
    }

    /// Waits until `bytes` tokens are available under the current rate limit.
    pub async fn acquire(&self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        loop {
            let rate = self.rate_bps.load(Ordering::Relaxed);
            if rate == 0 {
                return;
            }
            let wait_dur = {
                let mut st = self.state.lock().await;
                let now = Instant::now();
                let elapsed = now.duration_since(st.last_refill).as_secs_f64();
                st.last_refill = now;

                let capacity = (rate as f64).max(16_384.0);
                st.tokens = (st.tokens + elapsed * rate as f64).min(capacity);

                let needed = bytes as f64;
                if st.tokens >= needed {
                    st.tokens -= needed;
                    None
                } else {
                    let deficit = needed - st.tokens;
                    st.tokens = 0.0;
                    Some(Duration::from_secs_f64((deficit / rate as f64).min(0.5)))
                }
            };
            match wait_dur {
                None => return,
                Some(d) => tokio::time::sleep(d).await,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unlimited_does_not_block() {
        let rl = RateLimiter::new(0);
        let t0 = Instant::now();
        rl.acquire(1_000_000).await;
        assert!(t0.elapsed() < Duration::from_millis(50));
    }

    #[tokio::test]
    async fn throttles_when_rate_set() {
        // 100 KB/s, drain initial burst then measure next acquire
        let rl = RateLimiter::new(100_000);
        rl.acquire(100_000).await;
        let t0 = Instant::now();
        rl.acquire(20_000).await;
        assert!(t0.elapsed() >= Duration::from_millis(120));
    }
}
