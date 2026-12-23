use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};

use serde::{Deserialize, Serialize};

const MAX_RING_SAMPLES: usize = 200;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MetricsSnapshot {
    pub signal_latency_p50_ms: Option<u64>,
    pub signal_latency_p95_ms: Option<u64>,
    pub signal_latency_samples: usize,
    pub avg_slippage_bps: Option<f64>,
    pub slippage_samples: usize,
    pub orders_filled: u64,
    pub orders_failed: u64,
    pub orders_skipped: u64,
    pub risk_rejected: u64,
    pub okx_poll_errors: u64,
    pub order_success_rate_pct: Option<f64>,
}

#[derive(Default)]
pub struct MetricsRegistry {
    signal_latency_ms: Mutex<VecDeque<u64>>,
    slippage_bps: Mutex<VecDeque<f64>>,
    orders_filled: AtomicU64,
    orders_failed: AtomicU64,
    orders_skipped: AtomicU64,
    risk_rejected: AtomicU64,
    okx_poll_errors: AtomicU64,
}

impl MetricsRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_signal_latency_ms(&self, ms: u64) {
        let mut q = self.signal_latency_ms.lock().unwrap_or_else(|p| p.into_inner());
        if q.len() >= MAX_RING_SAMPLES {
            q.pop_front();
        }
        q.push_back(ms);
    }

    pub fn record_slippage_bps(&self, bps: f64) {
        if !bps.is_finite() {
            return;
        }
        let mut q = self.slippage_bps.lock().unwrap_or_else(|p| p.into_inner());
        if q.len() >= MAX_RING_SAMPLES {
            q.pop_front();
        }
        q.push_back(bps);
    }

    pub fn inc_order_filled(&self) {
        self.orders_filled.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_order_failed(&self) {
        self.orders_failed.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_order_skipped(&self) {
        self.orders_skipped.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_risk_rejected(&self) {
        self.risk_rejected.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_okx_poll_error(&self) {
        self.okx_poll_errors.fetch_add(1, Ordering::Relaxed);
    }

    fn compute_percentile(sorted: &[u64], p: f64) -> Option<u64> {
        if sorted.is_empty() {
            return None;
        }
        let idx = ((p * (sorted.len() - 1) as f64).round() as usize).min(sorted.len() - 1);
        Some(sorted[idx])
    }

    pub fn snapshot(&self) -> MetricsSnapshot {
        let mut lat: Vec<u64> = {
            let q = self.signal_latency_ms.lock().unwrap_or_else(|p| p.into_inner());
            q.iter().copied().collect()
        };
        let signal_latency_samples = lat.len();
        lat.sort_unstable();
        let signal_latency_p50_ms = Self::compute_percentile(&lat, 0.50);
        let signal_latency_p95_ms = Self::compute_percentile(&lat, 0.95);

        let (avg_slippage_bps, slippage_samples) = {
            let q = self.slippage_bps.lock().unwrap_or_else(|p| p.into_inner());
            let count = q.len();
            if count == 0 {
                (None, 0)
            } else {
                let sum: f64 = q.iter().sum();
                let avg = (sum / count as f64 * 100.0).round() / 100.0;
                (Some(avg), count)
            }
        };

        let orders_filled = self.orders_filled.load(Ordering::Relaxed);
        let orders_failed = self.orders_failed.load(Ordering::Relaxed);
        let orders_skipped = self.orders_skipped.load(Ordering::Relaxed);
        let risk_rejected = self.risk_rejected.load(Ordering::Relaxed);
        let okx_poll_errors = self.okx_poll_errors.load(Ordering::Relaxed);

        let denom = orders_filled + orders_failed;
        let order_success_rate_pct = if denom > 0 {
            Some(((orders_filled as f64 / denom as f64) * 10_000.0).round() / 100.0)
        } else {
            None
        };

        MetricsSnapshot {
            signal_latency_p50_ms,
            signal_latency_p95_ms,
            signal_latency_samples,
            avg_slippage_bps,
            slippage_samples,
            orders_filled,
            orders_failed,
            orders_skipped,
            risk_rejected,
            okx_poll_errors,
            order_success_rate_pct,
        }
    }
}
