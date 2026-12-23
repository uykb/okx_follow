use std::{collections::VecDeque, time::Duration};
use tokio::sync::Mutex;
use tokio::time::{sleep, Instant};

#[derive(Debug)]
pub struct AsyncRateLimiter {
    max_calls: usize,
    period: Duration,
    timestamps: Mutex<VecDeque<Instant>>,
}

impl AsyncRateLimiter {
    pub fn new(max_calls: usize, period_secs: f64) -> Self {
        let period_ms = (period_secs.max(0.1) * 1000.0).round() as u64;
        Self {
            max_calls: max_calls.max(1),
            period: Duration::from_millis(period_ms),
            timestamps: Mutex::new(VecDeque::with_capacity(max_calls.max(1) + 1)),
        }
    }

    pub async fn acquire(&self) {
        loop {
            let wait_dur = {
                let mut q = self.timestamps.lock().await;
                let now = Instant::now();
                while let Some(&front) = q.front() {
                    if now.duration_since(front) >= self.period {
                        q.pop_front();
                    } else {
                        break;
                    }
                }
                if q.len() < self.max_calls {
                    q.push_back(now);
                    return;
                }
                let oldest = q.front().copied().unwrap_or(now);
                self.period
                    .checked_sub(now.duration_since(oldest))
                    .unwrap_or_else(|| Duration::from_millis(10))
            };
            sleep(wait_dur + Duration::from_millis(5)).await;
        }
    }
}
