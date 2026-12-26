pub mod api;
pub mod collectors;
pub mod config;
pub mod db;
pub mod error;
pub mod models;
pub mod scheduler;
pub mod services;

use std::{collections::HashMap, sync::Arc};

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::SqlitePool;
use tokio::sync::{broadcast, Mutex};

use crate::{
    api::{auth::LoginRateLimiter, copytrade::LiveBinanceSnapshot},
    collectors::{
        binance::{BinanceApi, BinanceFuturesClient},
        okx::OKXExchangeAdapter,
        okx_ws::OkxWsClient,
    },
    config::Settings,
    scheduler::Scheduler,
    services::{
        copytrade::CopyTradeService,
        locks::SymbolLockRegistry,
        martin::MartinStrategyService,
        metrics::MetricsRegistry,
        notifier::AppNotifier,
        outbox::OutboxWorker,
        pending::PendingOrderService,
        r2_backup::R2BackupService,
        risk::RiskEngine,
        rules::CopyRuleEngine,
        sync::SyncService,
    },
};

#[derive(Clone)]
pub struct AppState {
    pub pool: SqlitePool,
    pub settings: Settings,
    pub okx: Arc<OKXExchangeAdapter>,
    pub okx_ws: Arc<OkxWsClient>,
    pub binance: Arc<dyn BinanceApi>,
    pub notifier: Arc<AppNotifier>,
    pub symbol_locks: Arc<SymbolLockRegistry>,
    pub risk: Arc<RiskEngine>,
    pub outbox: Arc<OutboxWorker>,
    pub rules: Arc<CopyRuleEngine>,
    pub metrics: Arc<MetricsRegistry>,
    pub pending_service: Arc<PendingOrderService>,
    pub r2_backup: Arc<R2BackupService>,
    pub copytrade: Arc<CopyTradeService>,
    pub martin: Arc<MartinStrategyService>,
    pub sync_service: Arc<SyncService>,
    pub scheduler: Arc<Scheduler>,
    pub login_limiter: Arc<LoginRateLimiter>,
    pub live_binance_cache: Arc<tokio::sync::RwLock<(i64, LiveBinanceSnapshot)>>,
    pub live_binance_sync_lock: Arc<tokio::sync::Mutex<()>>,
    pub public_ip_cache: Arc<tokio::sync::RwLock<(i64, Option<String>)>>,
    pub started_at: DateTime<Utc>,
    pub kline_hub: Arc<Mutex<HashMap<String, broadcast::Sender<Value>>>>,
}

impl AppState {
    pub fn build(pool: SqlitePool, settings: Settings) -> Self {
        let okx = Arc::new(OKXExchangeAdapter::new(&settings));
        let okx_ws = OkxWsClient::new(settings.okx_ws_url.clone(), settings.okx_ws_auto_subscribe);
        let binance: Arc<dyn BinanceApi> = Arc::new(BinanceFuturesClient::new(&settings));
        let notifier = Arc::new(AppNotifier::with_pool(pool.clone()));
        let symbol_locks = Arc::new(SymbolLockRegistry::new());
        let risk = Arc::new(RiskEngine::new(pool.clone()));
        let rules = Arc::new(CopyRuleEngine::new(pool.clone()));
        let metrics = Arc::new(MetricsRegistry::new());
        let outbox = Arc::new(OutboxWorker::new(
            pool.clone(),
            binance.clone(),
            notifier.clone(),
            symbol_locks.clone(),
        ));
        let pending_service = Arc::new(PendingOrderService::new(
            pool.clone(),
            settings.clone(),
            binance.clone(),
            notifier.clone(),
            symbol_locks.clone(),
            outbox.clone(),
        ));
        let r2_backup = Arc::new(R2BackupService::new(pool.clone(), settings.clone()));
        let copytrade = Arc::new(CopyTradeService::new(
            pool.clone(),
            settings.clone(),
            okx.clone(),
            okx_ws.clone(),
            binance.clone(),
            notifier.clone(),
            pending_service.clone(),
            symbol_locks.clone(),
            risk.clone(),
            outbox.clone(),
            rules.clone(),
            metrics.clone(),
        ));
        let martin = Arc::new(MartinStrategyService::new(
            pool.clone(),
            binance.clone(),
            notifier.clone(),
        ));
        let sync_service = Arc::new(SyncService::new(
            pool.clone(),
            okx.clone(),
            okx_ws.clone(),
            copytrade.clone(),
            notifier.clone(),
            metrics.clone(),
        ));
        let scheduler = Arc::new(Scheduler::new(sync_service.clone()));

        Self {
            pool,
            settings,
            okx,
            okx_ws,
            binance,
            notifier,
            symbol_locks,
            risk,
            outbox,
            rules,
            metrics,
            pending_service,
            r2_backup,
            copytrade,
            martin,
            sync_service,
            scheduler,
            login_limiter: Arc::new(LoginRateLimiter::default()),
            live_binance_cache: Arc::new(tokio::sync::RwLock::new((
                0,
                LiveBinanceSnapshot::default(),
            ))),
            live_binance_sync_lock: Arc::new(tokio::sync::Mutex::new(())),
            public_ip_cache: Arc::new(tokio::sync::RwLock::new((0, None))),
            started_at: Utc::now(),
            kline_hub: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}
