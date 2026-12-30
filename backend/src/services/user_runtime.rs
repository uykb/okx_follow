use std::{collections::HashMap, sync::Arc};

use sqlx::{Row, SqlitePool};
use tokio::sync::{Mutex, RwLock};

use crate::{
    api::copytrade::LiveBinanceSnapshot,
    collectors::{
        binance::{BinanceApi, BinanceFuturesClient},
        binance_lead::BinanceLeadAdapter,
        hyperliquid::HyperliquidAdapter,
        okx::OKXExchangeAdapter,
        okx_ws::OkxWsClient,
    },
    config::Settings,
    config_store::{
        ConfigStore, CopyTradeStrategyConfig, DefaultQuotasConfig, ExchangeBinanceConfig,
        ExchangeHyperliquidConfig, ExchangeOkxConfig, KEY_COPYTRADE_STRATEGY,
        KEY_EXCHANGE_BINANCE, KEY_EXCHANGE_HYPERLIQUID, KEY_EXCHANGE_OKX, OWNER_USER_ID,
    },
    crypto::MasterKey,
    plugins::PluginRegistry,
    services::{
        copytrade::CopyTradeService,
        execution_router::ExecutionRouter,
        locks::SymbolLockRegistry,
        metrics::MetricsRegistry,
        notifier::{NotifierBackend, StateDeltaEvent},
        outbox::OutboxWorker,
        pending::PendingOrderService,
        risk::RiskEngine,
        rules::CopyRuleEngine,
    },
};

pub struct CopyTradeRuntimeDeps {
    pub okx_ws: Arc<OkxWsClient>,
    pub hyperliquid: Arc<HyperliquidAdapter>,
    pub binance_lead: Arc<BinanceLeadAdapter>,
    pub plugins: Arc<PluginRegistry>,
    pub notifier: Arc<dyn NotifierBackend>,
    pub pending_service: Arc<PendingOrderService>,
    pub symbol_locks: Arc<SymbolLockRegistry>,
    pub risk: Arc<RiskEngine>,
    pub outbox: Arc<OutboxWorker>,
    pub rules: Arc<CopyRuleEngine>,
    pub metrics: Arc<MetricsRegistry>,
    pub state_delta_tx: tokio::sync::broadcast::Sender<StateDeltaEvent>,
    pub owner_copytrade: Arc<CopyTradeService>,
    pub owner_execution_router: Arc<ExecutionRouter>,
}

pub struct UserRuntimeEntry {
    pub binance_client: Option<Arc<BinanceFuturesClient>>,
    pub binance_api: Option<Arc<dyn BinanceApi>>,
    pub has_binance_creds: bool,
    pub execution_router: Option<Arc<ExecutionRouter>>,
    pub copytrade: Option<Arc<CopyTradeService>>,
    pub live_cache: Arc<RwLock<(i64, LiveBinanceSnapshot)>>,
    pub sync_lock: Arc<Mutex<()>>,
}

impl UserRuntimeEntry {
    fn new(
        binance_client: Option<Arc<BinanceFuturesClient>>,
        binance_api: Option<Arc<dyn BinanceApi>>,
        has_binance_creds: bool,
        execution_router: Option<Arc<ExecutionRouter>>,
        copytrade: Option<Arc<CopyTradeService>>,
    ) -> Self {
        Self {
            binance_client,
            binance_api,
            has_binance_creds,
            execution_router,
            copytrade,
            live_cache: Arc::new(RwLock::new((0, LiveBinanceSnapshot::default()))),
            sync_lock: Arc::new(Mutex::new(())),
        }
    }
}

/// Manages per-user isolated runtime resources (exchange clients, live account caches, sync locks, copytrade engines).
pub struct UserRuntimeManager {
    pool: SqlitePool,
    config: Arc<ConfigStore>,
    deps: Option<Arc<CopyTradeRuntimeDeps>>,
    entries: RwLock<HashMap<String, Arc<UserRuntimeEntry>>>,
    test_binance_overrides: RwLock<HashMap<String, Arc<dyn BinanceApi>>>,
}

impl UserRuntimeManager {
    pub fn new(pool: SqlitePool, config: Arc<ConfigStore>) -> Self {
        Self {
            pool,
            config,
            deps: None,
            entries: RwLock::new(HashMap::new()),
            test_binance_overrides: RwLock::new(HashMap::new()),
        }
    }

    pub fn with_copytrade_deps(mut self, deps: CopyTradeRuntimeDeps) -> Self {
        self.deps = Some(Arc::new(deps));
        self
    }

    pub async fn register_test_binance_client(&self, user_id: &str, client: Arc<dyn BinanceApi>) {
        self.test_binance_overrides
            .write()
            .await
            .insert(user_id.to_string(), client);
        self.invalidate_user(user_id).await;
    }

    pub async fn invalidate_user(&self, user_id: &str) {
        self.entries.write().await.remove(user_id);
    }

    async fn load_user_config_json(&self, user_id: &str, key: &str) -> Option<String> {
        sqlx::query_scalar::<_, String>(
            "SELECT value_json FROM user_configs WHERE user_id = ?1 AND key = ?2 LIMIT 1",
        )
        .bind(user_id)
        .bind(key)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
    }

    fn decrypt_field(
        mk: Option<&MasterKey>,
        user_id: &str,
        key: &str,
        val: &str,
    ) -> Result<String, String> {
        if !MasterKey::is_encrypted(val) {
            return Ok(val.to_string());
        }
        let k = mk.ok_or_else(|| "MASTER_ENCRYPTION_KEY 未配置".to_string())?;
        k.decrypt_or_legacy_plaintext(user_id, key, val)
    }

    pub async fn load_user_binance_plain(
        &self,
        user_id: &str,
    ) -> Result<ExchangeBinanceConfig, String> {
        let mk = self.config.master_key();
        if let Some(raw) = self
            .load_user_config_json(user_id, KEY_EXCHANGE_BINANCE)
            .await
        {
            if let Ok(mut cfg) = serde_json::from_str::<ExchangeBinanceConfig>(&raw) {
                cfg.api_key = Self::decrypt_field(
                    mk.as_deref(),
                    user_id,
                    KEY_EXCHANGE_BINANCE,
                    &cfg.api_key,
                )?;
                cfg.secret_key = Self::decrypt_field(
                    mk.as_deref(),
                    user_id,
                    KEY_EXCHANGE_BINANCE,
                    &cfg.secret_key,
                )?;
                return Ok(cfg);
            }
        }
        if user_id == OWNER_USER_ID {
            return Ok(ExchangeBinanceConfig::from_settings(&self.config.snapshot()));
        }
        Ok(ExchangeBinanceConfig::from_settings(&Settings {
            binance_api_key: String::new(),
            binance_secret_key: String::new(),
            ..(*self.config.snapshot()).clone()
        }))
    }

    pub async fn load_user_okx_plain(&self, user_id: &str) -> Result<ExchangeOkxConfig, String> {
        let mk = self.config.master_key();
        if let Some(raw) = self.load_user_config_json(user_id, KEY_EXCHANGE_OKX).await {
            if let Ok(mut cfg) = serde_json::from_str::<ExchangeOkxConfig>(&raw) {
                cfg.api_key =
                    Self::decrypt_field(mk.as_deref(), user_id, KEY_EXCHANGE_OKX, &cfg.api_key)?;
                cfg.secret_key = Self::decrypt_field(
                    mk.as_deref(),
                    user_id,
                    KEY_EXCHANGE_OKX,
                    &cfg.secret_key,
                )?;
                cfg.passphrase = Self::decrypt_field(
                    mk.as_deref(),
                    user_id,
                    KEY_EXCHANGE_OKX,
                    &cfg.passphrase,
                )?;
                return Ok(cfg);
            }
        }
        if user_id == OWNER_USER_ID {
            return Ok(ExchangeOkxConfig::from_settings(&self.config.snapshot()));
        }
        Ok(ExchangeOkxConfig::from_settings(&Settings {
            okx_api_key: String::new(),
            okx_secret_key: String::new(),
            okx_passphrase: String::new(),
            ..(*self.config.snapshot()).clone()
        }))
    }

    pub async fn load_user_hyperliquid_plain(
        &self,
        user_id: &str,
    ) -> Result<ExchangeHyperliquidConfig, String> {
        let mk = self.config.master_key();
        if let Some(raw) = self
            .load_user_config_json(user_id, KEY_EXCHANGE_HYPERLIQUID)
            .await
        {
            if let Ok(mut cfg) = serde_json::from_str::<ExchangeHyperliquidConfig>(&raw) {
                cfg.private_key = Self::decrypt_field(
                    mk.as_deref(),
                    user_id,
                    KEY_EXCHANGE_HYPERLIQUID,
                    &cfg.private_key,
                )?;
                return Ok(cfg);
            }
        }
        if user_id == OWNER_USER_ID {
            return Ok(ExchangeHyperliquidConfig::from_settings(
                &self.config.snapshot(),
            ));
        }
        Ok(ExchangeHyperliquidConfig::from_settings(&Settings {
            hyperliquid_wallet_address: String::new(),
            hyperliquid_private_key: String::new(),
            hyperliquid_vault_address: String::new(),
            ..(*self.config.snapshot()).clone()
        }))
    }

    pub async fn load_user_copytrade_strategy(&self, user_id: &str) -> CopyTradeStrategyConfig {
        if let Some(raw) = self
            .load_user_config_json(user_id, KEY_COPYTRADE_STRATEGY)
            .await
        {
            if let Ok(cfg) = serde_json::from_str::<CopyTradeStrategyConfig>(&raw) {
                return cfg.normalized();
            }
        }
        if user_id == OWNER_USER_ID {
            return CopyTradeStrategyConfig::from_settings(&self.config.snapshot());
        }
        let mut base = CopyTradeStrategyConfig::from_settings(&self.config.snapshot());
        base.enabled = false;
        base.target_trader_codes.clear();
        base.normalized()
    }

    pub async fn user_has_binance_credentials(&self, user_id: &str) -> bool {
        match self.load_user_binance_plain(user_id).await {
            Ok(cfg) => !cfg.api_key.trim().is_empty() && !cfg.secret_key.trim().is_empty(),
            Err(_) => false,
        }
    }

    pub async fn get_or_build_entry(&self, user_id: &str) -> Arc<UserRuntimeEntry> {
        if let Some(existing) = self.entries.read().await.get(user_id).cloned() {
            return existing;
        }

        // Start from platform settings, then zero out ALL owner credentials & copytrade flags/targets
        // so member runtimes can NEVER inherit or leak owner keys or copytrade selections.
        let mut temp = (*self.config.snapshot()).clone();
        temp.binance_api_key.clear();
        temp.binance_secret_key.clear();
        temp.okx_api_key.clear();
        temp.okx_secret_key.clear();
        temp.okx_passphrase.clear();
        temp.hyperliquid_wallet_address.clear();
        temp.hyperliquid_private_key.clear();
        temp.hyperliquid_vault_address.clear();
        temp.binance_copy_trade_enabled = false;
        temp.binance_target_trader_codes.clear();

        let mut has_bn_creds = false;
        if let Ok(bn) = self.load_user_binance_plain(user_id).await {
            has_bn_creds = !bn.api_key.trim().is_empty() && !bn.secret_key.trim().is_empty();
            temp.binance_api_key = bn.api_key;
            temp.binance_secret_key = bn.secret_key;
            if !bn.futures_base_url.trim().is_empty() {
                temp.binance_futures_base_url = bn.futures_base_url;
            }
        }
        if let Ok(okx) = self.load_user_okx_plain(user_id).await {
            temp.okx_api_key = okx.api_key;
            temp.okx_secret_key = okx.secret_key;
            temp.okx_passphrase = okx.passphrase;
            if !okx.base_url.trim().is_empty() {
                temp.okx_base_url = okx.base_url;
            }
        }
        if let Ok(hl) = self.load_user_hyperliquid_plain(user_id).await {
            temp.hyperliquid_wallet_address = hl.wallet_address;
            temp.hyperliquid_private_key = hl.private_key;
            temp.hyperliquid_vault_address = hl.vault_address;
            if !hl.info_url.trim().is_empty() {
                temp.hyperliquid_info_url = hl.info_url;
            }
            if !hl.exchange_url.trim().is_empty() {
                temp.hyperliquid_exchange_url = hl.exchange_url;
            }
        }
        let strat = self.load_user_copytrade_strategy(user_id).await;
        strat.apply_to(&mut temp);

        let member_cfg = Arc::new(ConfigStore::from_settings(temp));
        let real_bn_client = Arc::new(BinanceFuturesClient::with_config(member_cfg.clone()));
        let binance_client = has_bn_creds.then(|| real_bn_client.clone());

        let test_override = self.test_binance_overrides.read().await.get(user_id).cloned();
        let has_override = test_override.is_some();
        let member_bn_api: Arc<dyn BinanceApi> =
            test_override.unwrap_or_else(|| real_bn_client as Arc<dyn BinanceApi>);
        let binance_api = (has_bn_creds || has_override).then(|| member_bn_api.clone());

        let (execution_router, copytrade) = if let Some(ref deps) = self.deps {
            let member_okx = Arc::new(OKXExchangeAdapter::with_config(member_cfg.clone()));
            let member_router = ExecutionRouter::new_for_user(
                user_id,
                deps.plugins.clone(),
                member_cfg.clone(),
                member_bn_api.clone(),
                member_okx.clone(),
                deps.hyperliquid.clone(),
            );
            let member_ct = Arc::new(
                CopyTradeService::with_config(
                    self.pool.clone(),
                    member_cfg,
                    member_okx,
                    deps.okx_ws.clone(),
                    member_bn_api,
                    deps.notifier.clone(),
                    deps.pending_service.clone(),
                    deps.symbol_locks.clone(),
                    deps.risk.clone(),
                    deps.outbox.clone(),
                    deps.rules.clone(),
                    deps.metrics.clone(),
                )
                .with_user_id(user_id)
                .with_execution_router(member_router.clone())
                .with_signal_sources(deps.hyperliquid.clone(), deps.binance_lead.clone())
                .with_state_delta_tx(deps.state_delta_tx.clone()),
            );
            (Some(member_router), Some(member_ct))
        } else {
            (None, None)
        };

        let entry = Arc::new(UserRuntimeEntry::new(
            binance_client,
            binance_api,
            has_bn_creds || has_override,
            execution_router,
            copytrade,
        ));
        let mut guard = self.entries.write().await;
        let stored = guard
            .entry(user_id.to_string())
            .or_insert_with(|| entry.clone());
        stored.clone()
    }

    pub async fn load_user_binance_client(
        &self,
        user_id: &str,
    ) -> Option<Arc<BinanceFuturesClient>> {
        self.get_or_build_entry(user_id)
            .await
            .binance_client
            .clone()
    }

    pub async fn load_user_binance_api(&self, user_id: &str) -> Option<Arc<dyn BinanceApi>> {
        self.get_or_build_entry(user_id).await.binance_api.clone()
    }

    pub async fn get_or_build_copytrade(&self, user_id: &str) -> Option<Arc<CopyTradeService>> {
        if user_id == OWNER_USER_ID || user_id == "default" {
            return self.deps.as_ref().map(|d| d.owner_copytrade.clone());
        }
        self.get_or_build_entry(user_id).await.copytrade.clone()
    }

    pub async fn get_or_build_execution_router(
        &self,
        user_id: &str,
    ) -> Option<Arc<ExecutionRouter>> {
        if user_id == OWNER_USER_ID || user_id == "default" {
            return self.deps.as_ref().map(|d| d.owner_execution_router.clone());
        }
        self.get_or_build_entry(user_id)
            .await
            .execution_router
            .clone()
    }

    pub async fn user_effective_quotas(&self, user_id: &str) -> DefaultQuotasConfig {
        let defaults = self.config.default_quotas();
        let row = sqlx::query(
            r#"
            SELECT quota_max_traders, quota_max_martin_slots, quota_max_price_alerts, quota_max_devices
            FROM users
            WHERE id = ?1
            LIMIT 1
            "#,
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        let Some(r) = row else {
            return defaults;
        };
        DefaultQuotasConfig {
            max_traders: r
                .try_get::<Option<i64>, _>("quota_max_traders")
                .ok()
                .flatten()
                .unwrap_or(defaults.max_traders),
            max_martin_slots: r
                .try_get::<Option<i64>, _>("quota_max_martin_slots")
                .ok()
                .flatten()
                .unwrap_or(defaults.max_martin_slots),
            max_price_alerts: r
                .try_get::<Option<i64>, _>("quota_max_price_alerts")
                .ok()
                .flatten()
                .unwrap_or(defaults.max_price_alerts),
            max_devices: r
                .try_get::<Option<i64>, _>("quota_max_devices")
                .ok()
                .flatten()
                .unwrap_or(defaults.max_devices),
        }
    }
}
