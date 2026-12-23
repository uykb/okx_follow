use std::{net::SocketAddr, path::Path};

use okx_sentinel_backend::{
    api::build_router, config::Settings, db::create_pool, services::notifier::NotifierBackend,
    AppState,
};
use tokio_util::sync::CancellationToken;
use tower_http::services::{ServeDir, ServeFile};
use tracing_subscriber::{fmt, layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};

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

    let pool = create_pool(&settings.database_url)
        .await
        .expect("Failed to initialize SQLite database");

    let state = AppState::build(pool.clone(), settings.clone());
    let active_count = state.scheduler.sync_all_active_traders(&pool).await;
    tracing::info!(active_count, "Scheduler initialized");

    let bg_cancel = CancellationToken::new();
    state.risk.ensure_initialized().await;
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

    let mut app = build_router(state.clone());

    let index_html = Path::new(&settings.static_dir).join("index.html");
    if index_html.exists() {
        tracing::info!(dir = %settings.static_dir, "Serving React SPA static assets");
        let spa = ServeDir::new(&settings.static_dir).not_found_service(ServeFile::new(index_html));
        app = app.fallback_service(spa);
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
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            tracing::info!("Shutdown signal received, stopping scheduler and background monitors...");
            bg_cancel_for_shutdown.cancel();
            scheduler_for_shutdown.shutdown().await;
            martin_for_shutdown.graceful_shutdown().await;
        })
        .await
        .expect("Axum server exited with error");
}
