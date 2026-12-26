use std::net::SocketAddr;

use okx_sentinel_backend::{
    api::build_router,
    config::Settings,
    db::{create_pool, force_fail_closed_pause, normalize_sqlite_path},
    services::{
        notifier::{AppNotifier, NotifierBackend},
        r2_backup::{restore_if_missing, RestoreOutcome},
    },
    AppState,
};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::{fmt, layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(e) => {
                tracing::warn!(error = %e, "Failed to install SIGTERM handler");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => tracing::info!("SIGINT received"),
        _ = terminate => tracing::info!("SIGTERM received"),
    }
}

#[tokio::main]
async fn main() {
    let settings = Settings::from_env();

    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(settings.log_level.to_lowercase()));
    tracing_subscriber::registry()
        .with(filter)
        .with(fmt::layer().json())
        .init();

    tracing::info!(
        app = %settings.app_name,
        env = %settings.app_env,
        database_url = %settings.database_url,
        "Starting OKX Sentinel Axum backend"
    );

    if settings.app_env.eq_ignore_ascii_case("production")
        && settings.admin_password == "okx2026admin"
    {
        tracing::error!(
            "Refusing to boot in production with default ADMIN_PASSWORD; set a strong ADMIN_PASSWORD env var"
        );
        std::process::exit(1);
    }

    let db_path = normalize_sqlite_path(&settings.database_url);
    let mut restored_on_boot = false;
    let mut force_safe_pause_on_boot = false;
    let boot_notifier = AppNotifier::new();

    match restore_if_missing(&settings, &db_path).await {
        RestoreOutcome::Restored { bytes, sha256 } => {
            restored_on_boot = true;
            tracing::info!(bytes, sha256 = %sha256, db_path = %db_path, "Restored SQLite snapshot from R2");
        }
        RestoreOutcome::NotFound => {
            if settings.r2_require_restore {
                tracing::error!(
                    key = %settings.r2_object_key,
                    "R2 snapshot not found and R2_REQUIRE_RESTORE=true; aborting boot (fail-closed)"
                );
                boot_notifier
                    .send_html_message(
                        "🚨 <b>【启动中止 - R2 快照缺失】</b>\n已开启 <code>R2_REQUIRE_RESTORE=true</code>，但远端未找到快照文件，系统已拒绝以空库启动。",
                    )
                    .await;
                std::process::exit(1);
            }
            tracing::info!(key = %settings.r2_object_key, "No existing R2 snapshot found; initializing fresh SQLite database");
        }
        RestoreOutcome::Failed(err) => {
            tracing::error!(error = %err, "Failed restoring SQLite snapshot from R2");
            boot_notifier
                .send_html_message(&format!(
                    "🚨 <b>【启动告警 - R2 快照恢复失败】</b>\n原因: <code>{err}</code>\n策略: {}",
                    if settings.r2_require_restore {
                        "已拒绝启动 (Fail-Closed)"
                    } else {
                        "已自动暂停跟单与马丁策略"
                    }
                ))
                .await;
            if settings.r2_require_restore {
                std::process::exit(1);
            }
            force_safe_pause_on_boot = true;
        }
        RestoreOutcome::Disabled => {
            tracing::info!("R2 restore disabled (missing R2_* env vars or in-memory DB)");
        }
        RestoreOutcome::LocalExists => {
            tracing::info!(db_path = %db_path, "Local SQLite database exists; skipping R2 restore");
        }
    }

    let pool = create_pool(&settings.database_url)
        .await
        .expect("Failed to initialize SQLite database");

    if force_safe_pause_on_boot {
        force_fail_closed_pause(&pool, "R2 启动恢复失败，已自动暂停跟单与马丁策略").await;
    }

    let state = AppState::build(pool.clone(), settings.clone());
    state.notifier.load_persisted_state().await;
    state.r2_backup.mark_restored_on_boot(restored_on_boot).await;
    let active_count = state.scheduler.sync_all_active_traders(&pool).await;
    tracing::info!(active_count, "Scheduler initialized");

    let bg_cancel = CancellationToken::new();
    state.risk.ensure_initialized().await;
    state.r2_backup.spawn_background(bg_cancel.clone());
    state
        .okx_ws
        .spawn_background(pool.clone(), state.notifier.clone(), bg_cancel.clone());
    state.pending_service.spawn_background(bg_cancel.clone());
    state.outbox.spawn_background(bg_cancel.clone());
    state.martin.spawn_background(bg_cancel.clone());

    if let Ok(true) = state.binance.check_position_mode_dual().await {
        tracing::error!("Binance account is in Hedge Mode (dualSidePosition=true), but engine uses BOTH one-way mode!");
        state
            .notifier
            .send_html_message(
                "🚨 <b>【系统启动风险警告】</b>\n检测到币安账户处于<b>双向持仓模式 (Hedge Mode)</b>，而当前跟单引擎采用单向持仓 (BOTH)，可能导致下单被拒，请及时切换为单向持仓！",
            )
            .await;
    }

    {
        let bg_state = state.clone();
        let bg_token = bg_cancel.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut ticks: u64 = 0;
            loop {
                tokio::select! {
                    _ = bg_token.cancelled() => break,
                    _ = interval.tick() => {
                        ticks += 1;
                        let _ = okx_sentinel_backend::api::copytrade::reconcile_with_binance(&bg_state).await;
                        let closed = bg_state.copytrade.reconcile_orphan_positions().await;
                        if closed > 0 {
                            tracing::info!(closed, "Orphan position safety-net closed stale Binance positions");
                        }
                        if ticks % 2 == 0 {
                            let syms = bg_state.copytrade.get_active_target_symbols().await;
                            let swept = bg_state.pending_service.sweep_orphan_open_orders(&syms).await;
                            if swept > 0 {
                                tracing::info!(swept, "Swept orphan okx_ open orders on Binance");
                            }
                        }
                        if ticks % 20 == 0 {
                            okx_sentinel_backend::db::prune_historical_tables(&bg_state.pool).await;
                        }
                    }
                }
            }
        });
    }

    let app = build_router(state.clone());

    {
        let ip_state = state.clone();
        tokio::spawn(async move {
            let _ = okx_sentinel_backend::api::resolve_server_public_ip(&ip_state, true).await;
        });
    }

    let addr: SocketAddr = format!("{}:{}", settings.server_host, settings.server_port)
        .parse()
        .expect("Invalid SERVER_HOST / SERVER_PORT");
    tracing::info!(%addr, "HTTP server listening");

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("Failed to bind TCP listener");

    let scheduler_for_shutdown = state.scheduler.clone();
    let martin_for_shutdown = state.martin.clone();
    let bg_cancel_for_shutdown = bg_cancel.clone();
    let r2_for_shutdown = state.r2_backup.clone();
    let pool_for_shutdown = pool.clone();
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            tracing::info!("Shutdown signal received, stopping scheduler and background monitors...");
            bg_cancel_for_shutdown.cancel();
            scheduler_for_shutdown.shutdown().await;
            martin_for_shutdown.graceful_shutdown().await;
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let _ = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
                .execute(&pool_for_shutdown)
                .await;
            if r2_for_shutdown.is_enabled() {
                match tokio::time::timeout(
                    std::time::Duration::from_secs(12),
                    r2_for_shutdown.sync_if_needed(true, "shutdown"),
                )
                .await
                {
                    Ok(Ok(uploaded)) => {
                        tracing::info!(uploaded, "Final R2 backup snapshot finished on shutdown");
                    }
                    Ok(Err(err)) => {
                        tracing::error!(error = %err, "Final R2 backup snapshot failed on shutdown");
                    }
                    Err(_) => {
                        tracing::error!("Final R2 backup snapshot timed out on shutdown");
                    }
                }
            }
            pool_for_shutdown.close().await;
        })
        .await
        .expect("Axum server exited with error");
}
