use std::{collections::HashMap, sync::Arc, time::Duration};

use sqlx::SqlitePool;
use tokio::sync::Mutex;
use tokio::time::{interval, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use crate::services::sync::SyncService;

struct TraderTaskHandle {
    _interval_seconds: i64,
    cancel: CancellationToken,
}

pub struct Scheduler {
    sync_service: Arc<SyncService>,
    jobs: Mutex<HashMap<i64, TraderTaskHandle>>,
}

impl Scheduler {
    pub fn new(sync_service: Arc<SyncService>) -> Self {
        Self {
            sync_service,
            jobs: Mutex::new(HashMap::new()),
        }
    }

    pub async fn add_trader_job(&self, trader_id: i64, interval_seconds: i64) {
        self.remove_trader_job(trader_id).await;

        let clamped_sec = interval_seconds.clamp(2, 60);
        let cancel = CancellationToken::new();
        let child_token = cancel.clone();
        let sync = Arc::clone(&self.sync_service);

        tokio::spawn(async move {
            let mut ticker = interval(Duration::from_secs(clamped_sec as u64));
            ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = child_token.cancelled() => {
                        tracing::info!(trader_id, "Stopped polling job");
                        break;
                    }
                    _ = ticker.tick() => {
                        let events = sync.sync_trader_positions(trader_id).await;
                        if !events.is_empty() {
                            tracing::info!(trader_id, count = events.len(), "Generated new position events");
                        }
                    }
                }
            }
        });

        self.jobs.lock().await.insert(
            trader_id,
            TraderTaskHandle {
                _interval_seconds: clamped_sec,
                cancel,
            },
        );
        tracing::info!(trader_id, interval_seconds = clamped_sec, "Registered polling job");
    }

    pub async fn remove_trader_job(&self, trader_id: i64) {
        if let Some(handle) = self.jobs.lock().await.remove(&trader_id) {
            handle.cancel.cancel();
        }
    }

    pub async fn modify_trader_job(&self, trader_id: i64, interval_seconds: i64) {
        self.add_trader_job(trader_id, interval_seconds).await;
    }

    pub async fn get_active_job_ids(&self) -> Vec<String> {
        let guard = self.jobs.lock().await;
        guard.keys().map(|id| format!("poll_trader_{id}")).collect()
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

    pub async fn shutdown(&self) {
        let mut guard = self.jobs.lock().await;
        for (_, handle) in guard.drain() {
            handle.cancel.cancel();
        }
    }
}
