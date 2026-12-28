use std::{collections::HashMap, sync::Arc, time::Duration};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::SqlitePool;
use tokio::sync::{Mutex, Notify, RwLock};
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

use crate::{plugins::PluginRegistry, services::sync::SyncService};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AdaptivePollingParams {
    pub burst_interval_sec: u64,
    pub burst_hold_sec: i64,
    pub eco_idle_after_sec: i64,
    pub eco_multiplier: u64,
    pub eco_max_interval_sec: u64,
    pub volatility_trigger_bps: i64,
}

impl AdaptivePollingParams {
    pub fn from_config(enabled: bool, cfg: &Value) -> (bool, Self) {
        let vol_pct = cfg
            .get("volatility_trigger_pct")
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(1.5);
        (
            enabled,
            Self {
                burst_interval_sec: cfg
                    .get("burst_interval_sec")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(1)
                    .clamp(1, 10),
                burst_hold_sec: cfg
                    .get("burst_hold_sec")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(60)
                    .clamp(10, 600),
                eco_idle_after_sec: cfg
                    .get("eco_idle_after_sec")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(300)
                    .clamp(30, 7200),
                eco_multiplier: cfg
                    .get("eco_multiplier")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(3)
                    .clamp(1, 10),
                eco_max_interval_sec: cfg
                    .get("eco_max_interval_sec")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(30)
                    .clamp(5, 120),
                volatility_trigger_bps: (vol_pct * 100.0).round() as i64,
            },
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TraderPollRuntime {
    pub tier: String,
    pub effective_interval_sec: u64,
    pub base_interval_sec: u64,
    pub burst_until_ts: Option<i64>,
    pub last_event_ts: i64,
}

/// Pure state transition function for adaptive 3-tier polling (`burst` / `normal` / `eco` / `fixed`).
#[allow(clippy::too_many_arguments)]
pub fn compute_next_poll_state(
    adaptive_enabled: bool,
    params: &AdaptivePollingParams,
    base_interval_sec: u64,
    now_ts: i64,
    prev_burst_until_ts: Option<i64>,
    prev_last_event_ts: i64,
    had_events: bool,
    open_positions_count: usize,
    max_volatility_pct: f64,
) -> TraderPollRuntime {
    let base_sec = base_interval_sec.clamp(2, 60);
    if !adaptive_enabled {
        return TraderPollRuntime {
            tier: "fixed".to_string(),
            effective_interval_sec: base_sec,
            base_interval_sec: base_sec,
            burst_until_ts: None,
            last_event_ts: if had_events {
                now_ts
            } else {
                prev_last_event_ts
            },
        };
    }

    let vol_trigger_pct = (params.volatility_trigger_bps as f64) / 100.0;
    let should_burst = had_events || max_volatility_pct >= vol_trigger_pct;
    let last_event_ts = if had_events {
        now_ts
    } else {
        prev_last_event_ts
    };
    let burst_until_ts = if should_burst {
        Some(now_ts + params.burst_hold_sec)
    } else {
        prev_burst_until_ts.filter(|&until| until > now_ts)
    };

    if burst_until_ts.is_some() {
        let eff = params.burst_interval_sec.clamp(1, base_sec);
        return TraderPollRuntime {
            tier: "burst".to_string(),
            effective_interval_sec: eff,
            base_interval_sec: base_sec,
            burst_until_ts,
            last_event_ts,
        };
    }

    let idle_sec = (now_ts - last_event_ts).max(0);
    if open_positions_count == 0 && idle_sec >= params.eco_idle_after_sec {
        let max_cap = params.eco_max_interval_sec.max(base_sec);
        let eff = base_sec
            .saturating_mul(params.eco_multiplier)
            .clamp(base_sec, max_cap);
        return TraderPollRuntime {
            tier: "eco".to_string(),
            effective_interval_sec: eff,
            base_interval_sec: base_sec,
            burst_until_ts: None,
            last_event_ts,
        };
    }

    TraderPollRuntime {
        tier: "normal".to_string(),
        effective_interval_sec: base_sec,
        base_interval_sec: base_sec,
        burst_until_ts: None,
        last_event_ts,
    }
}

struct TraderTaskHandle {
    cancel: CancellationToken,
    wake: Arc<Notify>,
    join_handle: tokio::task::JoinHandle<()>,
}

pub struct Scheduler {
    sync_service: Arc<SyncService>,
    plugins: Option<Arc<PluginRegistry>>,
    jobs: Mutex<HashMap<i64, TraderTaskHandle>>,
    runtimes: Arc<RwLock<HashMap<i64, TraderPollRuntime>>>,
}

impl Scheduler {
    pub fn new(sync_service: Arc<SyncService>) -> Self {
        Self {
            sync_service,
            plugins: None,
            jobs: Mutex::new(HashMap::new()),
            runtimes: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub fn with_plugins(sync_service: Arc<SyncService>, plugins: Arc<PluginRegistry>) -> Self {
        Self {
            sync_service,
            plugins: Some(plugins),
            jobs: Mutex::new(HashMap::new()),
            runtimes: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub async fn get_all_runtimes(&self) -> HashMap<i64, TraderPollRuntime> {
        self.runtimes.read().await.clone()
    }

    pub async fn trigger_burst_wake(&self, trader_id: i64) {
        if let Some(handle) = self.jobs.lock().await.get(&trader_id) {
            handle.wake.notify_one();
        }
    }

    pub async fn add_trader_job(&self, trader_id: i64, interval_seconds: i64) {
        self.remove_trader_job(trader_id).await;

        let clamped_sec = interval_seconds.clamp(2, 60) as u64;
        let cancel = CancellationToken::new();
        let child_token = cancel.clone();
        let wake = Arc::new(Notify::new());
        let child_wake = Arc::clone(&wake);
        let sync = Arc::clone(&self.sync_service);
        let plugins_opt = self.plugins.clone();
        let runtimes = Arc::clone(&self.runtimes);

        let now_ts = Utc::now().timestamp();
        runtimes.write().await.insert(
            trader_id,
            TraderPollRuntime {
                tier: if plugins_opt
                    .as_ref()
                    .map(|p| p.is_enabled("scheduler.adaptive_polling"))
                    .unwrap_or(false)
                {
                    "normal".to_string()
                } else {
                    "fixed".to_string()
                },
                effective_interval_sec: clamped_sec,
                base_interval_sec: clamped_sec,
                burst_until_ts: None,
                last_event_ts: now_ts,
            },
        );

        let join_handle = tokio::spawn(async move {
            let mut burst_until_ts: Option<i64> = None;
            let mut last_event_ts = Utc::now().timestamp();

            loop {
                let outcome = sync.sync_trader_positions_detailed(trader_id).await;
                let had_events = !outcome.events.is_empty();
                if had_events {
                    tracing::info!(
                        trader_id,
                        count = outcome.events.len(),
                        "Generated new position events"
                    );
                }

                let (adaptive_enabled, params) = if let Some(ref reg) = plugins_opt {
                    let en = reg.is_enabled("scheduler.adaptive_polling");
                    let cfg = reg.get_config("scheduler.adaptive_polling");
                    AdaptivePollingParams::from_config(en, &cfg)
                } else {
                    AdaptivePollingParams::from_config(false, &Value::Null)
                };

                let now_ts = Utc::now().timestamp();
                let next_state = compute_next_poll_state(
                    adaptive_enabled,
                    &params,
                    clamped_sec,
                    now_ts,
                    burst_until_ts,
                    last_event_ts,
                    had_events,
                    outcome.open_positions_count,
                    outcome.max_volatility_pct,
                );
                burst_until_ts = next_state.burst_until_ts;
                last_event_ts = next_state.last_event_ts;
                let sleep_sec = next_state.effective_interval_sec.max(1);
                if child_token.is_cancelled() {
                    tracing::info!(trader_id, "Stopped polling job");
                    break;
                }
                runtimes.write().await.insert(trader_id, next_state);

                tokio::select! {
                    _ = child_token.cancelled() => {
                        tracing::info!(trader_id, "Stopped polling job");
                        break;
                    }
                    _ = child_wake.notified() => {
                        tracing::debug!(trader_id, "Woken polling job manually");
                    }
                    _ = sleep(Duration::from_secs(sleep_sec)) => {}
                }
            }
        });

        self.jobs
            .lock()
            .await
            .insert(trader_id, TraderTaskHandle { cancel, wake, join_handle });
        tracing::info!(
            trader_id,
            interval_seconds = clamped_sec,
            "Registered adaptive polling job"
        );
    }

    pub async fn remove_trader_job(&self, trader_id: i64) {
        if let Some(handle) = self.jobs.lock().await.remove(&trader_id) {
            handle.cancel.cancel();
        }
        self.runtimes.write().await.remove(&trader_id);
    }

    pub async fn modify_trader_job(&self, trader_id: i64, interval_seconds: i64) {
        self.add_trader_job(trader_id, interval_seconds).await;
    }

    pub async fn sync_all_active_traders(&self, pool: &SqlitePool) -> usize {
        let rows: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT id, poll_interval FROM monitored_traders WHERE is_active = 1 AND is_deleted = 0",
        )
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        let count = rows.len();
        for (id, poll_interval) in rows {
            self.add_trader_job(id, poll_interval).await;
        }
        tracing::info!(count, "Loaded active traders into Tokio scheduler");
        count
    }

    pub async fn shutdown_with_timeout(&self, timeout: Duration) -> usize {
        let mut drained = Vec::new();
        {
            let mut guard = self.jobs.lock().await;
            for (trader_id, handle) in guard.drain() {
                handle.cancel.cancel();
                drained.push((trader_id, handle.join_handle));
            }
        }
        if drained.is_empty() {
            self.runtimes.write().await.clear();
            return 0;
        }

        let mut abort_handles = Vec::with_capacity(drained.len());
        let mut join_handles = Vec::with_capacity(drained.len());
        for (trader_id, jh) in drained {
            abort_handles.push((trader_id, jh.abort_handle()));
            join_handles.push(jh);
        }

        let mut timed_out = 0usize;
        if tokio::time::timeout(timeout, futures::future::join_all(join_handles))
            .await
            .is_err()
        {
            for (trader_id, ah) in abort_handles {
                if !ah.is_finished() {
                    tracing::warn!(trader_id, "Scheduler polling job timed out during shutdown; aborting");
                    ah.abort();
                    timed_out += 1;
                }
            }
        }
        self.runtimes.write().await.clear();
        timed_out
    }

    pub async fn shutdown(&self) {
        let _ = self.shutdown_with_timeout(Duration::from_secs(10)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Settings;

    #[tokio::test]
    async fn test_scheduler_shutdown_with_timeout_drains_jobs() {
        let tmp_dir = tempfile::tempdir().unwrap();
        let db_url = format!(
            "sqlite://{}",
            tmp_dir.path().join("scheduler_test.db").to_string_lossy()
        );
        let pool = crate::db::create_pool(&db_url).await.unwrap();
        let mut settings = Settings::from_env();
        settings.database_url = db_url;
        settings.r2_endpoint.clear();
        settings.r2_bucket.clear();
        settings.r2_access_key_id.clear();
        settings.r2_secret_access_key.clear();
        settings.okx_api_key.clear();
        settings.okx_secret_key.clear();
        settings.okx_passphrase.clear();
        settings.binance_api_key.clear();
        settings.binance_secret_key.clear();
        let state = crate::AppState::build(pool.clone(), settings);
        let scheduler = &state.scheduler;

        scheduler.add_trader_job(999, 60).await;
        assert_eq!(scheduler.get_all_runtimes().await.len(), 1);

        let timed_out = scheduler
            .shutdown_with_timeout(Duration::from_secs(2))
            .await;
        assert_eq!(timed_out, 0);
        assert!(scheduler.get_all_runtimes().await.is_empty());
        pool.close().await;
    }
}
