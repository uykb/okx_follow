pub mod api;
pub mod collectors;
pub mod config;
pub mod config_store;
pub mod crypto;
pub mod db;
pub mod error;
pub mod lifecycle;
pub mod models;
pub mod net;
pub mod plugins;
pub mod scheduler;
pub mod services;

use std::{collections::HashMap, sync::Arc};

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::SqlitePool;
use tokio::sync::{broadcast, Mutex};
use tokio_util::sync::CancellationToken;

use crate::{
    api::{
        auth::{ChallengeStore, LoginRateLimiter},
        copytrade::LiveBinanceSnapshot,
    },
    collectors::{
        binance::{BinanceApi, BinanceFuturesClient},
        binance_lead::BinanceLeadAdapter,
        binance_ws::BinanceUserStreamHub,
        hyperliquid::HyperliquidAdapter,
        okx::OKXExchangeAdapter,
        okx_ws::OkxWsClient,
    },
    config::Settings,
    config_store::ConfigStore,
    plugins::PluginRegistry,
    scheduler::Scheduler,
    services::{
        copytrade::CopyTradeService,
        execution_router::ExecutionRouter,
        locks::SymbolLockRegistry,
        martin::MartinStrategyService,
        martin_manager::MartinSlotManager,
        metrics::MetricsRegistry,
        notifier::{AppNotifier, StateDeltaEvent},
        outbox::OutboxWorker,
        pending::PendingOrderService,
        r2_backup::R2BackupService,
        risk::RiskEngine,
        rules::CopyRuleEngine,
        sentinels::SentinelsService,
        sync::SyncService,
        user_runtime::{CopyTradeRuntimeDeps, UserRuntimeManager},
    },
};

#[derive(Clone)]
pub struct AppState {
    pub pool: SqlitePool,
    pub config: Arc<ConfigStore>,
    pub okx: Arc<OKXExchangeAdapter>,
    pub okx_ws: Arc<OkxWsClient>,
    pub hyperliquid: Arc<HyperliquidAdapter>,
    pub binance_lead: Arc<BinanceLeadAdapter>,
    pub binance: Arc<dyn BinanceApi>,
    pub binance_client: Arc<BinanceFuturesClient>,
    pub notifier: Arc<AppNotifier>,
    pub symbol_locks: Arc<SymbolLockRegistry>,
    pub plugins: Arc<PluginRegistry>,
    pub user_stream: Arc<BinanceUserStreamHub>,
    pub risk: Arc<RiskEngine>,
    pub outbox: Arc<OutboxWorker>,
    pub rules: Arc<CopyRuleEngine>,
    pub metrics: Arc<MetricsRegistry>,
    pub pending_service: Arc<PendingOrderService>,
    pub r2_backup: Arc<R2BackupService>,
    pub execution_router: Arc<ExecutionRouter>,
    pub sentinels: Arc<SentinelsService>,
    pub copytrade: Arc<CopyTradeService>,
    pub martin: Arc<MartinStrategyService>,
    pub martin_manager: Arc<MartinSlotManager>,
    pub sync_service: Arc<SyncService>,
    pub scheduler: Arc<Scheduler>,
    pub login_limiter: Arc<LoginRateLimiter>,
    pub auth_challenges: Arc<ChallengeStore>,
    pub live_binance_cache: Arc<tokio::sync::RwLock<(i64, LiveBinanceSnapshot)>>,
    pub live_binance_sync_lock: Arc<tokio::sync::Mutex<()>>,
    pub public_ip_cache: Arc<tokio::sync::RwLock<(i64, Option<String>)>>,
    pub app_update_cache: Arc<tokio::sync::RwLock<(i64, Option<Value>)>>,
    pub http_client: reqwest::Client,
    pub started_at: DateTime<Utc>,
    pub kline_hub: Arc<Mutex<HashMap<String, broadcast::Sender<Value>>>>,
    pub state_delta_tx: broadcast::Sender<StateDeltaEvent>,
    pub user_runtimes: Arc<UserRuntimeManager>,
    pub shutdown_token: CancellationToken,
}

impl AppState {
    pub fn settings_snapshot(&self) -> Arc<Settings> {
        self.config.snapshot()
    }

    pub fn emit_state_delta(&self, topic: &str, action: &str, symbol: Option<&str>) {
        let _ = self.state_delta_tx.send(StateDeltaEvent::global(topic, action, symbol));
    }

    pub fn emit_user_state_delta(
        &self,
        user_id: &str,
        topic: &str,
        action: &str,
        symbol: Option<&str>,
    ) {
        let _ = self
            .state_delta_tx
            .send(StateDeltaEvent::for_user(user_id, topic, action, symbol));
    }

    pub fn build(pool: SqlitePool, settings: Settings) -> Self {
        let config = Arc::new(ConfigStore::from_settings(settings));
        Self::build_with_config(pool, config)
    }

    pub fn build_with_config(pool: SqlitePool, config: Arc<ConfigStore>) -> Self {
        let okx = Arc::new(OKXExchangeAdapter::with_config(config.clone()));
        let okx_ws = OkxWsClient::with_config(config.clone());
        let binance_client = Arc::new(BinanceFuturesClient::with_config(config.clone()));
        let binance: Arc<dyn BinanceApi> = binance_client.clone();
        let notifier = Arc::new(AppNotifier::with_pool(pool.clone()));
        let symbol_locks = Arc::new(SymbolLockRegistry::new());
        let plugins = PluginRegistry::new(pool.clone());
        let hyperliquid = Arc::new(HyperliquidAdapter::new(plugins.clone()));
        let binance_lead = Arc::new(BinanceLeadAdapter::new(pool.clone(), plugins.clone()));
        let user_stream = BinanceUserStreamHub::new();
        let risk = Arc::new(
            RiskEngine::with_plugins(pool.clone(), plugins.clone()).with_config(config.clone()),
        );
        let rules = Arc::new(CopyRuleEngine::new(pool.clone()));
        let metrics = Arc::new(MetricsRegistry::new());
        let (state_delta_tx, _) = broadcast::channel(256);
        let outbox = Arc::new(
            OutboxWorker::new(
                pool.clone(),
                binance.clone(),
                notifier.clone(),
                symbol_locks.clone(),
            )
            .with_state_delta_tx(state_delta_tx.clone()),
        );
        let pending_service = Arc::new(
            PendingOrderService::with_config(
                pool.clone(),
                config.clone(),
                binance.clone(),
                notifier.clone(),
                symbol_locks.clone(),
                outbox.clone(),
            )
            .with_user_stream(user_stream.clone())
            .with_state_delta_tx(state_delta_tx.clone()),
        );
        let http_client = crate::net::build_ipv4_http_client(|b| {
            b.connect_timeout(std::time::Duration::from_secs(5))
                .user_agent("CoinSent-Backend/1.0")
        });

        let r2_backup = Arc::new(
            R2BackupService::with_config(pool.clone(), config.clone(), Some(notifier.clone()))
                .with_plugins(plugins.clone()),
        );
        let execution_router = ExecutionRouter::new(
            plugins.clone(),
            config.clone(),
            binance.clone(),
            okx.clone(),
            hyperliquid.clone(),
        );
        let sentinels = SentinelsService::new(
            pool.clone(),
            config.clone(),
            okx_ws.clone(),
            binance.clone(),
            notifier.clone(),
            plugins.clone(),
            r2_backup.clone(),
            state_delta_tx.clone(),
            http_client.clone(),
        );
        let copytrade = Arc::new(
            CopyTradeService::with_config(
                pool.clone(),
                config.clone(),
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
            )
            .with_execution_router(execution_router.clone())
            .with_signal_sources(hyperliquid.clone(), binance_lead.clone())
            .with_state_delta_tx(state_delta_tx.clone()),
        );
        let martin = Arc::new(
            MartinStrategyService::with_config(
                pool.clone(),
                config.clone(),
                binance.clone(),
                notifier.clone(),
            )
            .with_user_stream(user_stream.clone())
            .with_state_delta_tx(state_delta_tx.clone()),
        );
        let martin_manager = MartinSlotManager::new(
            pool.clone(),
            config.clone(),
            binance.clone(),
            notifier.clone(),
            user_stream.clone(),
            martin.clone(),
        )
        .with_state_delta_tx(state_delta_tx.clone());
        plugins.register_strategy_provider(martin_manager.clone());
        plugins.bind_owner_execution_router(&execution_router);
        let user_runtimes = Arc::new(
            UserRuntimeManager::new(pool.clone(), config.clone()).with_copytrade_deps(
                CopyTradeRuntimeDeps {
                    okx_ws: okx_ws.clone(),
                    hyperliquid: hyperliquid.clone(),
                    binance_lead: binance_lead.clone(),
                    plugins: plugins.clone(),
                    notifier: notifier.clone(),
                    pending_service: pending_service.clone(),
                    symbol_locks: symbol_locks.clone(),
                    risk: risk.clone(),
                    outbox: outbox.clone(),
                    rules: rules.clone(),
                    metrics: metrics.clone(),
                    state_delta_tx: state_delta_tx.clone(),
                    owner_copytrade: copytrade.clone(),
                    owner_execution_router: execution_router.clone(),
                },
            ),
        );
        pending_service.bind_user_runtimes(&user_runtimes);
        outbox.bind_user_runtimes(&user_runtimes);

        let sync_service = Arc::new(
            SyncService::with_config(
                pool.clone(),
                config.clone(),
                okx.clone(),
                okx_ws.clone(),
                copytrade.clone(),
                notifier.clone(),
                metrics.clone(),
            )
            .with_hyperliquid(hyperliquid.clone(), plugins.clone())
            .with_binance_lead(binance_lead.clone())
            .with_state_delta_tx(state_delta_tx.clone())
            .with_user_runtimes(user_runtimes.clone()),
        );
        let scheduler = Arc::new(Scheduler::with_plugins(
            sync_service.clone(),
            plugins.clone(),
        ));

        Self {
            pool,
            config,
            okx,
            okx_ws,
            hyperliquid,
            binance_lead,
            binance,
            binance_client,
            notifier,
            symbol_locks,
            plugins,
            user_stream,
            risk,
            outbox,
            rules,
            metrics,
            pending_service,
            r2_backup,
            execution_router,
            sentinels,
            copytrade,
            martin,
            martin_manager,
            sync_service,
            scheduler,
            login_limiter: Arc::new(LoginRateLimiter::default()),
            auth_challenges: Arc::new(ChallengeStore::default()),
            live_binance_cache: Arc::new(tokio::sync::RwLock::new((
                0,
                LiveBinanceSnapshot::default(),
            ))),
            live_binance_sync_lock: Arc::new(tokio::sync::Mutex::new(())),
            public_ip_cache: Arc::new(tokio::sync::RwLock::new((0, None))),
            app_update_cache: Arc::new(tokio::sync::RwLock::new((0, None))),
            http_client,
            started_at: Utc::now(),
            kline_hub: Arc::new(Mutex::new(HashMap::new())),
            state_delta_tx,
            user_runtimes,
            shutdown_token: CancellationToken::new(),
        }
    }
}
