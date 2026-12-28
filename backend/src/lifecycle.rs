use std::{
    future::Future,
    sync::Mutex,
    time::Duration,
};

use sqlx::SqlitePool;
use tokio::task::{AbortHandle, JoinHandle};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    config_store::{BootMode, ConfigStore},
    scheduler::Scheduler,
    services::{martin_manager::MartinSlotManager, r2_backup::R2BackupService},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrainOutcome {
    Drained,
    TimedOut { timed_out_tasks: Vec<String> },
}

#[derive(Debug, Clone)]
pub struct ShutdownReport {
    pub bg_drain: DrainOutcome,
    pub scheduler_timed_out: usize,
    pub martin_timed_out: usize,
    pub checkpoint_ok: bool,
    pub r2_uploaded: Option<bool>,
    pub r2_error: Option<String>,
}

/// Tracks every spawned background task so shutdown drains in-flight work deterministically
/// before SQLite checkpointing, final R2 snapshot upload, and pool closure.
pub struct BackgroundTaskRegistry {
    cancel: CancellationToken,
    tracker: TaskTracker,
    handles: Mutex<Vec<(&'static str, AbortHandle)>>,
}

impl Default for BackgroundTaskRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl BackgroundTaskRegistry {
    pub fn new() -> Self {
        Self::with_token(CancellationToken::new())
    }

    pub fn with_token(cancel: CancellationToken) -> Self {
        Self {
            cancel,
            tracker: TaskTracker::new(),
            handles: Mutex::new(Vec::new()),
        }
    }

    pub fn token(&self) -> CancellationToken {
        self.cancel.clone()
    }

    pub fn child_token(&self) -> CancellationToken {
        self.cancel.child_token()
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    pub fn spawn<F>(&self, name: &'static str, fut: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let handle = self.tracker.spawn(fut);
        self.handles
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((name, handle.abort_handle()));
    }

    pub fn track_handle(&self, name: &'static str, handle: JoinHandle<()>) {
        self.handles
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((name, handle.abort_handle()));
        self.tracker.spawn(async move {
            if let Err(err) = handle.await {
                if err.is_panic() {
                    tracing::warn!(task = name, error = %err, "Background task panicked");
                }
            }
        });
    }

    pub fn track_handles<I>(&self, name: &'static str, handles: I)
    where
        I: IntoIterator<Item = JoinHandle<()>>,
    {
        for handle in handles {
            self.track_handle(name, handle);
        }
    }

    pub async fn drain(&self, timeout: Duration) -> DrainOutcome {
        self.cancel.cancel();
        self.tracker.close();

        if tokio::time::timeout(timeout, self.tracker.wait())
            .await
            .is_ok()
        {
            return DrainOutcome::Drained;
        }

        let timed_out_tasks: Vec<String> = {
            let guard = self.handles.lock().unwrap_or_else(|p| p.into_inner());
            let mut names = Vec::new();
            for (name, handle) in guard.iter() {
                if !handle.is_finished() {
                    names.push((*name).to_string());
                    handle.abort();
                }
            }
            names
        };

        tracing::warn!(
            ?timed_out_tasks,
            "Background tasks timed out during shutdown; aborted stragglers"
        );
        // Give aborted futures a brief window to release held locks and DB connections.
        let _ = tokio::time::timeout(Duration::from_millis(200), self.tracker.wait()).await;

        DrainOutcome::TimedOut { timed_out_tasks }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn finalize_shutdown(
    bg_tasks: &BackgroundTaskRegistry,
    scheduler: &Scheduler,
    martin_manager: &MartinSlotManager,
    r2_backup: &R2BackupService,
    config: &ConfigStore,
    pool: &SqlitePool,
    drain_timeout: Duration,
    r2_timeout: Duration,
) -> ShutdownReport {
    bg_tasks.cancel();
    let (bg_drain, scheduler_timed_out, martin_timed_out) = tokio::join!(
        bg_tasks.drain(drain_timeout),
        scheduler.shutdown_with_timeout(drain_timeout),
        martin_manager.graceful_shutdown_with_timeout(drain_timeout),
    );

    let checkpoint_ok = match sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(pool)
        .await
    {
        Ok(_) => true,
        Err(err) => {
            tracing::warn!(error = %err, "WAL checkpoint failed during shutdown");
            false
        }
    };

    let mut r2_uploaded = None;
    let mut r2_error = None;
    if r2_backup.is_enabled()
        && config.boot_mode() == BootMode::Ready
        && !r2_backup.status().await.conflict_detected
    {
        match tokio::time::timeout(r2_timeout, r2_backup.sync_if_needed(false, "shutdown")).await {
            Ok(Ok(uploaded)) => {
                tracing::info!(uploaded, "Final R2 backup snapshot finished on shutdown");
                r2_uploaded = Some(uploaded);
            }
            Ok(Err(err)) => {
                tracing::error!(error = %err, "Final R2 backup snapshot failed on shutdown");
                r2_error = Some(err);
            }
            Err(_) => {
                tracing::error!("Final R2 backup snapshot timed out on shutdown");
                r2_error = Some("timeout".to_string());
            }
        }
    }

    pool.close().await;

    ShutdownReport {
        bg_drain,
        scheduler_timed_out,
        martin_timed_out,
        checkpoint_ok,
        r2_uploaded,
        r2_error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    #[tokio::test]
    async fn test_registry_drains_in_flight_tasks_deterministically() {
        let reg = BackgroundTaskRegistry::new();
        let finished = Arc::new(AtomicBool::new(false));
        let token = reg.token();
        let finished_bg = Arc::clone(&finished);

        reg.spawn("cooperative", async move {
            token.cancelled().await;
            tokio::time::sleep(Duration::from_millis(60)).await;
            finished_bg.store(true, Ordering::SeqCst);
        });

        let outcome = reg.drain(Duration::from_secs(2)).await;
        assert_eq!(outcome, DrainOutcome::Drained);
        assert!(finished.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn test_registry_timeout_reports_and_aborts_stragglers() {
        let reg = BackgroundTaskRegistry::new();
        let coop_done = Arc::new(AtomicBool::new(false));
        let token = reg.token();
        let coop_done_bg = Arc::clone(&coop_done);

        reg.spawn("coop", async move {
            token.cancelled().await;
            coop_done_bg.store(true, Ordering::SeqCst);
        });
        reg.spawn("hung", async move {
            std::future::pending::<()>().await;
        });

        let outcome = reg.drain(Duration::from_millis(80)).await;
        assert!(coop_done.load(Ordering::SeqCst));
        assert_eq!(
            outcome,
            DrainOutcome::TimedOut {
                timed_out_tasks: vec!["hung".to_string()],
            }
        );
    }

    #[tokio::test]
    async fn test_registry_tracks_external_join_handles() {
        let reg = BackgroundTaskRegistry::new();
        let flag1 = Arc::new(AtomicBool::new(false));
        let flag2 = Arc::new(AtomicBool::new(false));
        let flag3 = Arc::new(AtomicBool::new(false));

        let t1 = reg.token();
        let f1 = Arc::clone(&flag1);
        let h1 = tokio::spawn(async move {
            t1.cancelled().await;
            tokio::time::sleep(Duration::from_millis(30)).await;
            f1.store(true, Ordering::SeqCst);
        });

        let t2 = reg.token();
        let f2 = Arc::clone(&flag2);
        let h2 = tokio::spawn(async move {
            t2.cancelled().await;
            f2.store(true, Ordering::SeqCst);
        });

        let t3 = reg.token();
        let f3 = Arc::clone(&flag3);
        let h3 = tokio::spawn(async move {
            t3.cancelled().await;
            f3.store(true, Ordering::SeqCst);
        });

        reg.track_handle("single", h1);
        reg.track_handles("group", vec![h2, h3]);

        assert_eq!(reg.drain(Duration::from_secs(2)).await, DrainOutcome::Drained);
        assert!(flag1.load(Ordering::SeqCst));
        assert!(flag2.load(Ordering::SeqCst));
        assert!(flag3.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn test_finalize_shutdown_drains_db_writer_before_checkpoint_and_pool_close() {
        let tmp_dir = tempfile::tempdir().unwrap();
        let db_path = tmp_dir.path().join("shutdown.db");
        let db_url = format!("sqlite://{}", db_path.to_string_lossy());
        let pool = crate::db::create_pool(&db_url).await.unwrap();
        sqlx::query("CREATE TABLE shutdown_probe (id INTEGER PRIMARY KEY, label TEXT NOT NULL)")
            .execute(&pool)
            .await
            .unwrap();

        let mut settings = crate::config::Settings::from_env();
        settings.database_url = db_url.clone();
        settings.r2_endpoint.clear();
        settings.r2_bucket.clear();
        settings.r2_access_key_id.clear();
        settings.r2_secret_access_key.clear();
        settings.binance_api_key.clear();
        settings.binance_secret_key.clear();
        let state = crate::AppState::build(pool.clone(), settings);
        let bg = BackgroundTaskRegistry::with_token(state.shutdown_token.clone());
        let writer_pool = pool.clone();
        let writer_tok = bg.token();
        bg.spawn("db_writer", async move {
            writer_tok.cancelled().await;
            tokio::time::sleep(Duration::from_millis(80)).await;
            sqlx::query("INSERT INTO shutdown_probe (label) VALUES ('committed_on_drain')")
                .execute(&writer_pool)
                .await
                .unwrap();
        });

        let report = finalize_shutdown(
            &bg,
            &state.scheduler,
            &state.martin_manager,
            &state.r2_backup,
            &state.config,
            &pool,
            Duration::from_secs(2),
            Duration::from_secs(2),
        )
        .await;

        assert_eq!(report.bg_drain, DrainOutcome::Drained);
        assert_eq!(report.scheduler_timed_out, 0);
        assert_eq!(report.martin_timed_out, 0);
        assert!(report.checkpoint_ok);
        assert!(pool.is_closed());

        let reopen = crate::db::create_pool(&db_url).await.unwrap();
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM shutdown_probe WHERE label = 'committed_on_drain'")
                .fetch_one(&reopen)
                .await
                .unwrap();
        assert_eq!(count, 1);
        reopen.close().await;
    }
}
