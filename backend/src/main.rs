use std::{net::SocketAddr, sync::Arc};

use okx_sentinel_backend::{
    api::build_router,
    config::{pack_sentinel_boot, parse_sentinel_boot, SentinelBootPayload, Settings},
    config_store::{mask_secret, BootMode, ConfigStore},
    db::{create_pool, force_fail_closed_pause, normalize_sqlite_path},
    services::{
        notifier::NotifierBackend,
        r2_backup::{restore_if_missing, RestoreOutcome},
    },
    AppState,
};
use serde_json::json;
use tracing_subscriber::{fmt, layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};

fn try_handle_cli() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        return None;
    }

    match args[1].as_str() {
        "boot" => {
            Settings::load_dotenv();
            let sub = args.get(2).map(String::as_str).unwrap_or("");
            match sub {
                "pack" => {
                    let mut ep = std::env::var("R2_ENDPOINT").unwrap_or_default();
                    let mut bk = std::env::var("R2_BUCKET").unwrap_or_default();
                    let mut ak = std::env::var("R2_ACCESS_KEY_ID").unwrap_or_default();
                    let mut sk = std::env::var("R2_SECRET_ACCESS_KEY").unwrap_or_default();
                    let mut reg = std::env::var("R2_REGION").unwrap_or_else(|_| "auto".to_string());
                    let mut obj = std::env::var("R2_OBJECT_KEY")
                        .unwrap_or_else(|_| "okx-sentinel/app.db".to_string());
                    let mut req = matches!(
                        std::env::var("R2_REQUIRE_RESTORE")
                            .unwrap_or_default()
                            .trim()
                            .to_ascii_lowercase()
                            .as_str(),
                        "1" | "true" | "yes" | "on"
                    );

                    let mut i = 3usize;
                    while i < args.len() {
                        match args[i].as_str() {
                            "--endpoint" if i + 1 < args.len() => {
                                ep = args[i + 1].clone();
                                i += 2;
                            }
                            "--bucket" if i + 1 < args.len() => {
                                bk = args[i + 1].clone();
                                i += 2;
                            }
                            "--access-key" if i + 1 < args.len() => {
                                ak = args[i + 1].clone();
                                i += 2;
                            }
                            "--secret-key" if i + 1 < args.len() => {
                                sk = args[i + 1].clone();
                                i += 2;
                            }
                            "--region" if i + 1 < args.len() => {
                                reg = args[i + 1].clone();
                                i += 2;
                            }
                            "--object-key" if i + 1 < args.len() => {
                                obj = args[i + 1].clone();
                                i += 2;
                            }
                            "--require-restore" => {
                                req = true;
                                i += 1;
                            }
                            "--no-require-restore" => {
                                req = false;
                                i += 1;
                            }
                            other => {
                                eprintln!("Unknown argument: {other}");
                                return Some(1);
                            }
                        }
                    }

                    let payload = SentinelBootPayload {
                        ep,
                        bk,
                        ak,
                        sk,
                        reg,
                        obj,
                        req,
                    };
                    match pack_sentinel_boot(&payload) {
                        Ok(packed) => {
                            println!("SENTINEL_BOOT={packed}");
                            Some(0)
                        }
                        Err(e) => {
                            eprintln!("Error packing SENTINEL_BOOT: {e}");
                            Some(1)
                        }
                    }
                }
                "inspect" => {
                    let mut show_secret = false;
                    let mut raw_opt: Option<String> = None;
                    for a in args.iter().skip(3) {
                        if a == "--show-secret" {
                            show_secret = true;
                        } else if raw_opt.is_none() {
                            raw_opt = Some(a.clone());
                        }
                    }
                    let raw = raw_opt
                        .or_else(|| std::env::var("SENTINEL_BOOT").ok())
                        .unwrap_or_default();
                    match parse_sentinel_boot(&raw) {
                        Ok(p) => {
                            let summary = json!({
                                "valid": true,
                                "endpoint": p.ep,
                                "bucket": p.bk,
                                "access_key_id": if show_secret { p.ak } else { mask_secret(&p.ak) },
                                "secret_access_key": if show_secret { p.sk } else { mask_secret(&p.sk) },
                                "region": p.reg,
                                "object_key": p.obj,
                                "require_restore": p.req,
                            });
                            println!(
                                "{}",
                                serde_json::to_string_pretty(&summary).unwrap_or_default()
                            );
                            Some(0)
                        }
                        Err(e) => {
                            eprintln!("Invalid SENTINEL_BOOT: {e}");
                            Some(1)
                        }
                    }
                }
                "keygen" => {
                    println!(
                        "MASTER_ENCRYPTION_KEY={}",
                        okx_sentinel_backend::crypto::MasterKey::generate_hex()
                    );
                    Some(0)
                }
                _ => {
                    eprintln!("Usage:\n  okx-sentinel-backend boot pack [--endpoint URL] [--bucket NAME] [--access-key AK] [--secret-key SK] [--region auto] [--object-key okx-sentinel/app.db] [--require-restore]\n  okx-sentinel-backend boot inspect [SENTINEL_BOOT] [--show-secret]\n  okx-sentinel-backend boot keygen");
                    Some(1)
                }
            }
        }
        _ => None,
    }
}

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
    if let Some(exit_code) = try_handle_cli() {
        std::process::exit(exit_code);
    }

    let settings = match Settings::from_env_checked() {
        Ok(s) => s,
        Err(err) => {
            eprintln!("FATAL configuration error: {err}");
            std::process::exit(1);
        }
    };

    let master_key = match settings.master_encryption_key.as_deref() {
        Some(raw) => match okx_sentinel_backend::crypto::MasterKey::parse(raw) {
            Ok(k) => Arc::new(k),
            Err(err) => {
                eprintln!("FATAL MASTER_ENCRYPTION_KEY error: {err}");
                std::process::exit(1);
            }
        },
        None => {
            eprintln!("FATAL configuration error: MASTER_ENCRYPTION_KEY is required (generate one with `okx-sentinel-backend boot keygen`)");
            std::process::exit(1);
        }
    };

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
        r2_boot_source = %settings.r2_boot_source,
        "Starting CoinSent Axum backend"
    );

    let db_path = normalize_sqlite_path(&settings.database_url);
    let mut restored_on_boot = false;
    let mut restored_etag: Option<String> = None;
    let mut force_safe_pause_on_boot = false;

    match restore_if_missing(&settings, &db_path).await {
        RestoreOutcome::Restored {
            bytes,
            sha256,
            etag,
        } => {
            restored_on_boot = true;
            restored_etag = etag.clone();
            tracing::info!(
                bytes,
                sha256 = %sha256,
                etag = ?etag,
                db_path = %db_path,
                "Restored SQLite snapshot from R2"
            );
        }
        RestoreOutcome::NotFound => {
            if settings.r2_require_restore {
                tracing::error!(
                    key = %settings.r2_object_key,
                    "R2 snapshot not found and R2_REQUIRE_RESTORE=true; aborting boot (fail-closed)"
                );
                std::process::exit(1);
            }
            tracing::info!(
                key = %settings.r2_object_key,
                "No existing R2 snapshot found; initializing fresh SQLite database"
            );
        }
        RestoreOutcome::Failed(err) => {
            tracing::error!(error = %err, "Failed restoring SQLite snapshot from R2");
            if settings.r2_require_restore {
                std::process::exit(1);
            }
            force_safe_pause_on_boot = true;
        }
        RestoreOutcome::Disabled => {
            tracing::info!("R2 restore disabled (missing SENTINEL_BOOT / R2_* env vars or in-memory DB)");
        }
        RestoreOutcome::LocalExists => {
            tracing::info!(db_path = %db_path, "Local SQLite database exists; skipping R2 restore");
        }
    }

    let pool = create_pool(&settings.database_url)
        .await
        .expect("Failed to initialize SQLite database");

    if let Err(err) = master_key.verify_or_init_key_check(&pool).await {
        tracing::error!(error = %err, "Master encryption key verification failed; aborting boot (fail-closed)");
        std::process::exit(1);
    }

    let migrated_legacy_secrets = match master_key
        .migrate_legacy_plaintext_secrets(&pool, "owner")
        .await
    {
        Ok(changed) => {
            if changed {
                tracing::info!("Encrypted legacy plaintext exchange credentials under owner account");
            }
            changed
        }
        Err(err) => {
            tracing::error!(error = %err, "Failed migrating legacy plaintext credentials; aborting boot (fail-closed)");
            std::process::exit(1);
        }
    };

    if force_safe_pause_on_boot {
        force_fail_closed_pause(&pool, "R2 启动恢复失败，已自动暂停跟单与马丁策略").await;
    }

    let config_store = Arc::new(ConfigStore::from_settings(settings.clone()));
    let hydrate_report = config_store
        .hydrate_from_db(&pool)
        .await
        .expect("Failed to hydrate runtime configuration from SQLite");

    if !hydrate_report.seeded_keys.is_empty() {
        tracing::info!(
            keys = ?hydrate_report.seeded_keys,
            "Seeded missing runtime_configs keys into SQLite"
        );
    }
    if hydrate_report.boot_mode == Some(BootMode::SetupRequired) {
        if let Some(code) = hydrate_report.pairing_code {
            tracing::warn!(
                pairing_code = %code,
                "FIRST-RUN DEVICE PAIRING REQUIRED: open the CoinSent app and enter this pairing_code to bind your Trusted Device. Trading is paused until pairing completes."
            );
        }
    } else if let Some(code) = hydrate_report.pairing_code {
        tracing::warn!(
            pairing_code = %code,
            expires_at = ?hydrate_report.pairing_expires_at,
            "PAIRING_MODE=1 ACTIVE (10m single-use): enter this pairing_code in the CoinSent app to replace the Trusted Device. Remember to remove PAIRING_MODE afterwards."
        );
    }
    if hydrate_report.enrollment_required {
        tracing::info!(
            "Legacy password DB detected; waiting for the currently logged-in Trusted Device to auto-enroll its hardware key."
        );
    }

    let state = AppState::build_with_config(pool.clone(), config_store.clone());
    state.plugins.load_from_db().await;
    state.notifier.load_persisted_state().await;
    state.r2_backup.mark_restored_on_boot(restored_on_boot).await;
    state.r2_backup.set_remote_etag(restored_etag).await;

    if (hydrate_report.mutated || migrated_legacy_secrets)
        && state.r2_backup.is_enabled()
        && config_store.boot_mode() == BootMode::Ready
    {
        if let Err(err) = state.r2_backup.sync_if_needed(true, "hydrate").await {
            tracing::warn!(error = %err, "Failed uploading hydrated runtime_configs snapshot to R2");
        }
    } else if restored_on_boot {
        state.r2_backup.seed_initial_fingerprint().await;
    }

    let active_count = state.scheduler.sync_all_active_traders(&pool).await;
    tracing::info!(active_count, boot_mode = ?config_store.boot_mode(), "Scheduler initialized");

    let bg_tasks = okx_sentinel_backend::lifecycle::BackgroundTaskRegistry::with_token(
        state.shutdown_token.clone(),
    );
    let bg_cancel = bg_tasks.token();
    state.risk.ensure_initialized().await;
    if let Some(h) = state.r2_backup.spawn_background(bg_cancel.clone()) {
        bg_tasks.track_handle("r2_backup", h);
    }
    bg_tasks.track_handle(
        "okx_ws",
        state
            .okx_ws
            .spawn_background(pool.clone(), state.notifier.clone(), bg_cancel.clone()),
    );
    bg_tasks.track_handle(
        "binance_user_stream",
        state.user_stream.spawn_background(
            state.binance.clone(),
            state.config.clone(),
            bg_cancel.clone(),
        ),
    );
    bg_tasks.track_handle(
        "pending_service",
        state.pending_service.spawn_background(bg_cancel.clone()),
    );
    bg_tasks.track_handle(
        "outbox",
        state.outbox.spawn_background(bg_cancel.clone()),
    );
    state
        .martin_manager
        .load_and_spawn_slots(bg_cancel.clone())
        .await;
    bg_tasks.track_handles(
        "sentinels",
        state.sentinels.spawn_background(bg_cancel.clone()),
    );

    {
        let tpsl_state = state.clone();
        let tpsl_token = bg_cancel.clone();
        bg_tasks.spawn("tpsl_monitor", async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(3));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = tpsl_token.cancelled() => break,
                    _ = interval.tick() => {
                        if tpsl_state.config.boot_mode() != BootMode::Ready {
                            continue;
                        }
                        let _ = tpsl_state.copytrade.check_local_tp_sl_triggers().await;
                        let member_ids: Vec<String> = sqlx::query_scalar(
                            r#"
                            SELECT DISTINCT u.id
                            FROM users u
                            WHERE u.status = 'active' AND u.role != 'owner'
                              AND (
                                EXISTS (
                                    SELECT 1 FROM copy_trade_positions p
                                    WHERE p.user_id = u.id AND p.status = 'open' AND p.is_deleted = 0
                                      AND (p.tp_price IS NOT NULL OR p.sl_price IS NOT NULL)
                                )
                                OR EXISTS (
                                    SELECT 1 FROM trader_copy_rules r
                                    WHERE r.user_id = u.id AND r.enabled = 1 AND r.trader_stop_loss_usd IS NOT NULL
                                )
                              )
                            "#,
                        )
                        .fetch_all(&tpsl_state.pool)
                        .await
                        .unwrap_or_default();
                        for uid in member_ids {
                            if let Some(member_ct) =
                                tpsl_state.user_runtimes.get_or_build_copytrade(&uid).await
                            {
                                let _ = member_ct.check_local_tp_sl_triggers().await;
                            }
                        }
                    }
                }
            }
        });
    }

    let binance_pos_mode = state
        .plugins
        .get_config("venue.binance_futures")
        .get("position_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("auto")
        .to_string();
    if config_store.boot_mode() == BootMode::Ready
        && state.binance.has_credentials()
        && binance_pos_mode == "one_way"
    {
        if let Ok(true) = state.binance.check_position_mode_dual().await {
            tracing::error!("Binance account is in Hedge Mode (dualSidePosition=true), but venue.binance_futures is pinned to one_way!");
            state
                .notifier
                .send_structured_alert(
                    "risk",
                    "critical",
                    "系统启动风险警告",
                    "检测到币安账户处于双向持仓模式 (Hedge Mode)，但当前通道配置固定为单向 (one_way)，可能导致下单被拒。请在「跟单配置 → 通道 → 币安合约」切换为「自动」或「双向」。",
                )
                .await;
        }
    }

    {
        let bg_state = state.clone();
        let bg_token = bg_cancel.clone();
        bg_tasks.spawn("reconcile_and_prune", async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut ticks: u64 = 0;
            loop {
                tokio::select! {
                    _ = bg_token.cancelled() => break,
                    _ = interval.tick() => {
                        ticks += 1;
                        if bg_state.config.boot_mode() != BootMode::Ready {
                            continue;
                        }
                        let _ = okx_sentinel_backend::api::copytrade::reconcile_with_binance(&bg_state).await;
                        let closed = bg_state.copytrade.reconcile_orphan_positions().await;
                        if closed > 0 {
                            tracing::info!(closed, "Orphan position safety-net closed stale Binance positions");
                        }
                        if ticks.is_multiple_of(2) {
                            let syms = bg_state.copytrade.get_active_target_symbols().await;
                            let swept = bg_state.pending_service.sweep_orphan_open_orders(&syms).await;
                            if swept > 0 {
                                tracing::info!(swept, "Swept orphan okx_ open orders on Binance");
                            }
                        }
                        let active_members: Vec<String> = sqlx::query_scalar(
                            r#"
                            SELECT DISTINCT u.id
                            FROM users u
                            WHERE u.status = 'active' AND u.role != 'owner'
                              AND (
                                EXISTS (
                                    SELECT 1 FROM copy_trade_positions p
                                    WHERE p.user_id = u.id AND p.status = 'open' AND p.is_deleted = 0
                                )
                                OR EXISTS (
                                    SELECT 1 FROM copy_trade_pending_orders o
                                    WHERE o.user_id = u.id AND o.status IN ('PENDING', 'PARTIAL') AND o.is_deleted = 0
                                )
                              )
                            "#,
                        )
                        .fetch_all(&bg_state.pool)
                        .await
                        .unwrap_or_default();
                        for uid in active_members {
                            if let Some(member_ct) =
                                bg_state.user_runtimes.get_or_build_copytrade(&uid).await
                            {
                                let closed_m = member_ct.reconcile_orphan_positions().await;
                                if closed_m > 0 {
                                    tracing::info!(user_id = %uid, closed = closed_m, "Member orphan position safety-net closed stale positions");
                                }
                                if ticks.is_multiple_of(2) {
                                    let syms = member_ct.get_active_target_symbols().await;
                                    let swept_m = bg_state
                                        .pending_service
                                        .sweep_orphan_open_orders_for_user(&uid, &syms)
                                        .await;
                                    if swept_m > 0 {
                                        tracing::info!(user_id = %uid, swept = swept_m, "Swept orphan okx_ open orders for member");
                                    }
                                }
                            }
                        }
                        if ticks.is_multiple_of(20) {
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
        let ip_cancel = bg_cancel.clone();
        bg_tasks.spawn("public_ip_resolver", async move {
            tokio::select! {
                _ = ip_cancel.cancelled() => {}
                _ = okx_sentinel_backend::api::resolve_server_public_ip(&ip_state, true) => {}
            }
        });
    }

    let listen_cfg = config_store.snapshot();
    let addr: SocketAddr = format!("{}:{}", listen_cfg.server_host, listen_cfg.server_port)
        .parse()
        .expect("Invalid SERVER_HOST / SERVER_PORT");
    tracing::info!(%addr, "HTTP server listening");

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("Failed to bind TCP listener");

    let shutdown_triggered = std::sync::Arc::new(tokio::sync::Notify::new());
    let shutdown_triggered_sig = shutdown_triggered.clone();
    let shutdown_token_for_http = state.shutdown_token.clone();
    let mut serve_handle = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                shutdown_signal().await;
                tracing::info!("Shutdown signal received, stopping HTTP streams, scheduler, and background monitors...");
                shutdown_token_for_http.cancel();
                shutdown_triggered_sig.notify_waiters();
            })
            .await
    });

    tokio::select! {
        res = &mut serve_handle => {
            match res {
                Ok(Ok(())) => {}
                Ok(Err(err)) => panic!("Axum server exited with error: {err}"),
                Err(err) => panic!("Axum server task failed: {err}"),
            }
        }
        _ = shutdown_triggered.notified() => {
            let abort_http = serve_handle.abort_handle();
            match tokio::time::timeout(std::time::Duration::from_secs(5), &mut serve_handle).await {
                Ok(Ok(Ok(()))) => {}
                Ok(Ok(Err(err))) => tracing::error!(error = %err, "Axum server exited with error during shutdown"),
                Ok(Err(err)) => tracing::error!(error = %err, "Axum server task panicked during shutdown"),
                Err(_) => {
                    tracing::warn!("HTTP server drain timed out after 5s; aborting remaining connections");
                    abort_http.abort();
                }
            }
        }
    }

    let report = okx_sentinel_backend::lifecycle::finalize_shutdown(
        &bg_tasks,
        &state.scheduler,
        &state.martin_manager,
        &state.r2_backup,
        &state.config,
        &pool,
        std::time::Duration::from_secs(10),
        std::time::Duration::from_secs(12),
    )
    .await;
    tracing::info!(?report, "Graceful shutdown complete");
}
