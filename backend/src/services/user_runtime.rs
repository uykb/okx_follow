use std::{collections::HashMap, sync::Arc};

use sqlx::{Row, SqlitePool};
use tokio::sync::{Mutex, RwLock};

use crate::{
    api::copytrade::LiveBinanceSnapshot,
    collectors::binance::BinanceFuturesClient,
    config::Settings,
    config_store::{
        ConfigStore, CopyTradeStrategyConfig, DefaultQuotasConfig, ExchangeBinanceConfig,
        ExchangeHyperliquidConfig, ExchangeOkxConfig, KEY_COPYTRADE_STRATEGY,
        KEY_EXCHANGE_BINANCE, KEY_EXCHANGE_HYPERLIQUID, KEY_EXCHANGE_OKX, OWNER_USER_ID,
    },
    crypto::MasterKey,
};

pub struct UserRuntimeEntry {
    pub binance_client: Option<Arc<BinanceFuturesClient>>,
    pub has_binance_creds: bool,
    pub live_cache: Arc<RwLock<(i64, LiveBinanceSnapshot)>>,
    pub sync_lock: Arc<Mutex<()>>,
}

impl UserRuntimeEntry {
    fn new(binance_client: Option<Arc<BinanceFuturesClient>>, has_binance_creds: bool) -> Self {
        Self {
            binance_client,
            has_binance_creds,
            live_cache: Arc::new(RwLock::new((0, LiveBinanceSnapshot::default()))),
            sync_lock: Arc::new(Mutex::new(())),
        }
    }
}

/// Manages per-user isolated runtime resources (exchange clients, live account caches, sync locks).
pub struct UserRuntimeManager {
    pool: SqlitePool,
    config: Arc<ConfigStore>,
    entries: RwLock<HashMap<String, Arc<UserRuntimeEntry>>>,
}

impl UserRuntimeManager {
    pub fn new(pool: SqlitePool, config: Arc<ConfigStore>) -> Self {
        Self {
            pool,
            config,
            entries: RwLock::new(HashMap::new()),
        }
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
        let entry = match self.load_user_binance_plain(user_id).await {
            Ok(bn) if !bn.api_key.trim().is_empty() && !bn.secret_key.trim().is_empty() => {
                let mut temp = (*self.config.snapshot()).clone();
                temp.binance_api_key = bn.api_key;
                temp.binance_secret_key = bn.secret_key;
                if !bn.futures_base_url.trim().is_empty() {
                    temp.binance_futures_base_url = bn.futures_base_url;
                }
                let cfg_store = Arc::new(ConfigStore::from_settings(temp));
                Arc::new(UserRuntimeEntry::new(
                    Some(Arc::new(BinanceFuturesClient::with_config(cfg_store))),
                    true,
                ))
            }
            _ => Arc::new(UserRuntimeEntry::new(None, false)),
        };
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
