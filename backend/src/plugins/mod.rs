pub mod risk_guards;

use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

use chrono::Utc;
use futures::future::BoxFuture;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{Row, SqlitePool};

use crate::config_store::KEY_PLUGINS_REGISTRY;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginKind {
    RiskGuard,
    SignalSource,
    ExecutionVenue,
    Strategy,
    Scheduler,
    Sentinel,
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginUiScope {
    HiddenCore,
    CopytradeRisk,
    ExchangeVenue,
    Diagnostics,
    Extension,
}

fn default_ui_scope() -> PluginUiScope {
    PluginUiScope::Extension
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginMeta {
    pub id: String,
    pub kind: PluginKind,
    pub name: String,
    pub version: String,
    pub default_enabled: bool,
    pub configurable: bool,
    #[serde(default)]
    pub core: bool,
    #[serde(default = "default_ui_scope")]
    pub ui_scope: PluginUiScope,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginStateEntry {
    pub enabled: bool,
    #[serde(default = "default_empty_object")]
    pub config: Value,
}

fn default_empty_object() -> Value {
    json!({})
}

pub fn plugin_scope(plugin_id: &str) -> &'static str {
    match plugin_id {
        "scheduler.adaptive_polling"
        | "source.okx"
        | "source.hyperliquid"
        | "source.binance_lead"
        | "backup.r2_pitr"
        | "risk.local_tpsl_monitor" => "platform",
        _ => "user",
    }
}

pub fn is_owner_only_plugin(plugin_id: &str) -> bool {
    plugin_scope(plugin_id) == "platform" || plugin_id == "risk.martin_conflict"
}

pub fn mask_plugin_config(cfg: Value) -> Value {
    match cfg {
        Value::Object(mut map) => {
            for (k, v) in map.iter_mut() {
                let low = k.to_ascii_lowercase();
                if low == "secret"
                    || low == "private_key"
                    || low == "api_key"
                    || low == "secret_key"
                    || low == "passphrase"
                {
                    if let Value::String(s) = v {
                        if !s.is_empty() {
                            *s = crate::config_store::mask_secret(s);
                        }
                    }
                } else if v.is_object() {
                    let owned = std::mem::take(v);
                    *v = mask_plugin_config(owned);
                }
            }
            Value::Object(map)
        }
        other => other,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginView {
    pub id: String,
    pub kind: PluginKind,
    pub name: String,
    pub version: String,
    pub enabled: bool,
    pub configurable: bool,
    #[serde(default)]
    pub core: bool,
    #[serde(default = "default_ui_scope")]
    pub ui_scope: PluginUiScope,
    #[serde(default = "default_plugin_scope")]
    pub scope: String,
    pub config: Value,
}

fn default_plugin_scope() -> String {
    "user".to_string()
}

#[derive(Clone, Debug)]
pub struct RiskCheckContext {
    pub trader_id: i64,
    pub binance_symbol: String,
    pub pos_side: String,
    pub order_side: String,
    pub order_notional_usd: Decimal,
    pub reduce_only: bool,
    pub event_type: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuardVerdict {
    Approve,
    Reject {
        code: String,
        reason: String,
        trip_circuit: bool,
    },
}

pub trait RiskGuardPlugin: Send + Sync {
    fn meta(&self) -> PluginMeta;
    fn default_config(&self) -> Value {
        json!({})
    }
    fn validate_config(&self, _cfg: &Value) -> Result<(), String> {
        Ok(())
    }
    fn evaluate<'a>(
        &'a self,
        ctx: &'a RiskCheckContext,
        config: &'a Value,
    ) -> BoxFuture<'a, GuardVerdict>;
    fn evaluate_for_user<'a>(
        &'a self,
        _user_id: &'a str,
        ctx: &'a RiskCheckContext,
        config: &'a Value,
    ) -> BoxFuture<'a, GuardVerdict> {
        self.evaluate(ctx, config)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActiveStrategyPosition {
    pub strategy_id: String,
    pub symbol: String,
    pub side: String,
    pub has_active_position: bool,
    pub reserved: bool,
}

pub trait StrategyPositionProvider: Send + Sync {
    fn strategy_id(&self) -> &'static str;
    fn active_positions(&self) -> BoxFuture<'_, Vec<ActiveStrategyPosition>>;
}

pub type ConfigValidator = fn(&Value) -> Result<(), String>;

pub struct DescriptorPlugin {
    pub meta: PluginMeta,
    pub default_config: Value,
    pub validator: Option<ConfigValidator>,
}

pub struct PluginRegistry {
    pool: SqlitePool,
    states: RwLock<HashMap<String, PluginStateEntry>>,
    metas: RwLock<HashMap<String, PluginMeta>>,
    defaults: RwLock<HashMap<String, Value>>,
    validators: RwLock<HashMap<String, ConfigValidator>>,
    risk_guards: RwLock<Vec<Arc<dyn RiskGuardPlugin>>>,
    strategy_providers: RwLock<Vec<Arc<dyn StrategyPositionProvider>>>,
    owner_execution_router:
        RwLock<Option<std::sync::Weak<crate::services::execution_router::ExecutionRouter>>>,
}

fn validate_hyperliquid_config(cfg: &Value) -> Result<(), String> {
    let Some(obj) = cfg.as_object() else {
        return Err("config must be a JSON object".to_string());
    };
    if let Some(u) = obj.get("info_url") {
        let s = u
            .as_str()
            .ok_or_else(|| "info_url must be a string".to_string())?
            .trim();
        if !s.starts_with("http://") && !s.starts_with("https://") {
            return Err("info_url must start with http:// or https://".to_string());
        }
    }
    Ok(())
}

fn validate_binance_lead_config(cfg: &Value) -> Result<(), String> {
    let Some(obj) = cfg.as_object() else {
        return Err("config must be a JSON object".to_string());
    };
    if let Some(u) = obj.get("base_url") {
        let s = u
            .as_str()
            .ok_or_else(|| "base_url must be a string".to_string())?
            .trim();
        if !s.starts_with("http://") && !s.starts_with("https://") {
            return Err("base_url must start with http:// or https://".to_string());
        }
    }
    if let Some(m) = obj.get("mode") {
        let s = m
            .as_str()
            .ok_or_else(|| "mode must be a string".to_string())?;
        if !matches!(s, "auto" | "positions" | "shadow_ledger") {
            return Err("mode must be 'auto', 'positions', or 'shadow_ledger'".to_string());
        }
    }
    if let Some(f) = obj.get("fail_closed_on_drift") {
        if !f.is_boolean() {
            return Err("fail_closed_on_drift must be a boolean".to_string());
        }
    }
    if let Some(v) = obj.get("min_poll_interval_sec") {
        let n = v
            .as_u64()
            .ok_or_else(|| "min_poll_interval_sec must be an integer".to_string())?;
        if n > 120 {
            return Err("min_poll_interval_sec must be in 0..=120".to_string());
        }
    }
    Ok(())
}

fn validate_webhook_config(cfg: &Value) -> Result<(), String> {
    let Some(obj) = cfg.as_object() else {
        return Err("config must be a JSON object".to_string());
    };
    if let Some(s) = obj.get("secret") {
        if !s.is_string() {
            return Err("secret must be a string".to_string());
        }
    }
    if let Some(a) = obj.get("auto_copytrade") {
        if !a.is_boolean() {
            return Err("auto_copytrade must be a boolean".to_string());
        }
    }
    Ok(())
}

fn validate_binance_venue_config(cfg: &Value) -> Result<(), String> {
    let Some(obj) = cfg.as_object() else {
        return Err("config must be a JSON object".to_string());
    };
    if let Some(m) = obj.get("position_mode") {
        let s = m
            .as_str()
            .ok_or_else(|| "position_mode must be a string".to_string())?;
        if !matches!(s, "one_way" | "hedge" | "auto") {
            return Err("position_mode must be 'one_way', 'hedge', or 'auto'".to_string());
        }
    }
    if let Some(b) = obj.get("allow_hedge_coexistence") {
        if !b.is_boolean() {
            return Err("allow_hedge_coexistence must be a boolean".to_string());
        }
    }
    Ok(())
}

fn validate_venue_router_config(cfg: &Value) -> Result<(), String> {
    let Some(obj) = cfg.as_object() else {
        return Err("config must be a JSON object".to_string());
    };
    if let Some(d) = obj.get("default_venue") {
        let s = d
            .as_str()
            .ok_or_else(|| "default_venue must be a string".to_string())?;
        if s.trim().is_empty() {
            return Err("default_venue must not be empty".to_string());
        }
    }
    if let Some(b) = obj.get("same_exchange_copy") {
        if !b.is_boolean() {
            return Err("same_exchange_copy must be a boolean".to_string());
        }
    }
    if let Some(routes) = obj.get("symbol_routes") {
        let map = routes
            .as_object()
            .ok_or_else(|| "symbol_routes must be a JSON object".to_string())?;
        if map.values().any(|v| !v.is_string()) {
            return Err("symbol_routes values must be strings".to_string());
        }
    }
    Ok(())
}

fn validate_okx_swap_venue_config(cfg: &Value) -> Result<(), String> {
    let Some(obj) = cfg.as_object() else {
        return Err("config must be a JSON object".to_string());
    };
    if let Some(m) = obj.get("td_mode") {
        let s = m
            .as_str()
            .ok_or_else(|| "td_mode must be a string".to_string())?;
        if !matches!(s, "cross" | "isolated") {
            return Err("td_mode must be 'cross' or 'isolated'".to_string());
        }
    }
    if let Some(p) = obj.get("position_mode") {
        let s = p
            .as_str()
            .ok_or_else(|| "position_mode must be a string".to_string())?;
        if !matches!(s, "net" | "long_short") {
            return Err("position_mode must be 'net' or 'long_short'".to_string());
        }
    }
    if let Some(d) = obj.get("dry_run") {
        if d.as_bool() == Some(true) {
            return Err("dry_run simulation mode has been removed; live execution only".to_string());
        }
    }
    Ok(())
}

fn validate_hyperliquid_venue_config(cfg: &Value) -> Result<(), String> {
    let Some(obj) = cfg.as_object() else {
        return Err("config must be a JSON object".to_string());
    };
    if let Some(m) = obj.get("margin_mode") {
        let s = m
            .as_str()
            .ok_or_else(|| "margin_mode must be a string".to_string())?;
        if !matches!(s, "cross" | "isolated") {
            return Err("margin_mode must be 'cross' or 'isolated'".to_string());
        }
    }
    if let Some(u) = obj.get("exchange_url") {
        let s = u
            .as_str()
            .ok_or_else(|| "exchange_url must be a string".to_string())?
            .trim();
        if !s.is_empty() && !s.starts_with("http://") && !s.starts_with("https://") {
            return Err("exchange_url must start with http:// or https://".to_string());
        }
    }
    if let Some(s) = obj.get("slippage_bps") {
        let n = s
            .as_u64()
            .ok_or_else(|| "slippage_bps must be an integer".to_string())?;
        if !(1..=1000).contains(&n) {
            return Err("slippage_bps must be in 1..=1000".to_string());
        }
    }
    if let Some(d) = obj.get("dry_run") {
        if d.as_bool() == Some(true) {
            return Err("dry_run simulation mode has been removed; live execution only".to_string());
        }
    }
    Ok(())
}

fn validate_funding_radar_config(cfg: &Value) -> Result<(), String> {
    let Some(obj) = cfg.as_object() else {
        return Err("config must be a JSON object".to_string());
    };
    if let Some(v) = obj.get("abs_rate_warn_pct") {
        let f = v
            .as_f64()
            .ok_or_else(|| "abs_rate_warn_pct must be a number".to_string())?;
        if !f.is_finite() || !(0.01..=5.0).contains(&f) {
            return Err("abs_rate_warn_pct must be in 0.01..=5.0".to_string());
        }
    }
    if let Some(v) = obj.get("poll_interval_sec") {
        let n = v
            .as_u64()
            .ok_or_else(|| "poll_interval_sec must be an integer".to_string())?;
        if !(30..=3600).contains(&n) {
            return Err("poll_interval_sec must be in 30..=3600".to_string());
        }
    }
    if let Some(v) = obj.get("cooldown_sec") {
        let n = v
            .as_u64()
            .ok_or_else(|| "cooldown_sec must be an integer".to_string())?;
        if !(60..=86400).contains(&n) {
            return Err("cooldown_sec must be in 60..=86400".to_string());
        }
    }
    Ok(())
}

fn validate_r2_pitr_config(cfg: &Value) -> Result<(), String> {
    let Some(obj) = cfg.as_object() else {
        return Err("config must be a JSON object".to_string());
    };
    if let Some(v) = obj.get("min_interval_sec") {
        let n = v
            .as_u64()
            .ok_or_else(|| "min_interval_sec must be an integer".to_string())?;
        if n > 86400 {
            return Err("min_interval_sec must be in 0..=86400".to_string());
        }
    }
    if let Some(v) = obj.get("max_versions") {
        let n = v
            .as_u64()
            .ok_or_else(|| "max_versions must be an integer".to_string())?;
        if !(1..=200).contains(&n) {
            return Err("max_versions must be in 1..=200".to_string());
        }
    }
    Ok(())
}

fn validate_adaptive_polling_config(cfg: &Value) -> Result<(), String> {
    let Some(obj) = cfg.as_object() else {
        return Err("config must be a JSON object".to_string());
    };
    if let Some(v) = obj.get("burst_interval_sec") {
        let n = v
            .as_u64()
            .ok_or_else(|| "burst_interval_sec must be an integer".to_string())?;
        if !(1..=10).contains(&n) {
            return Err("burst_interval_sec must be in 1..=10".to_string());
        }
    }
    if let Some(v) = obj.get("burst_hold_sec") {
        let n = v
            .as_u64()
            .ok_or_else(|| "burst_hold_sec must be an integer".to_string())?;
        if !(10..=600).contains(&n) {
            return Err("burst_hold_sec must be in 10..=600".to_string());
        }
    }
    if let Some(v) = obj.get("eco_idle_after_sec") {
        let n = v
            .as_u64()
            .ok_or_else(|| "eco_idle_after_sec must be an integer".to_string())?;
        if !(30..=7200).contains(&n) {
            return Err("eco_idle_after_sec must be in 30..=7200".to_string());
        }
    }
    if let Some(v) = obj.get("eco_multiplier") {
        let n = v
            .as_u64()
            .ok_or_else(|| "eco_multiplier must be an integer".to_string())?;
        if !(1..=10).contains(&n) {
            return Err("eco_multiplier must be in 1..=10".to_string());
        }
    }
    if let Some(v) = obj.get("eco_max_interval_sec") {
        let n = v
            .as_u64()
            .ok_or_else(|| "eco_max_interval_sec must be an integer".to_string())?;
        if !(5..=120).contains(&n) {
            return Err("eco_max_interval_sec must be in 5..=120".to_string());
        }
    }
    if let Some(v) = obj.get("volatility_trigger_pct") {
        let f = v
            .as_f64()
            .ok_or_else(|| "volatility_trigger_pct must be a number".to_string())?;
        if !f.is_finite() || !(0.1..=50.0).contains(&f) {
            return Err("volatility_trigger_pct must be in 0.1..=50.0".to_string());
        }
    }
    Ok(())
}

impl PluginRegistry {
    pub fn new(pool: SqlitePool) -> Arc<Self> {
        let reg = Arc::new(Self {
            pool: pool.clone(),
            states: RwLock::new(HashMap::new()),
            metas: RwLock::new(HashMap::new()),
            defaults: RwLock::new(HashMap::new()),
            validators: RwLock::new(HashMap::new()),
            risk_guards: RwLock::new(Vec::new()),
            strategy_providers: RwLock::new(Vec::new()),
            owner_execution_router: RwLock::new(None),
        });

        // Register built-in 3D risk guards
        reg.register_risk_guard(Arc::new(risk_guards::MartinConflictGuard::new(
            pool.clone(),
            Arc::downgrade(&reg),
        )));
        reg.register_risk_guard(Arc::new(risk_guards::ExposureGuard::new(pool.clone())));
        reg.register_risk_guard(Arc::new(risk_guards::DailyLossGuard::new(pool)));

        // Register built-in modular descriptors for future Phase 2-4 extension
        reg.register_descriptor(DescriptorPlugin {
            meta: PluginMeta {
                id: "scheduler.adaptive_polling".to_string(),
                kind: PluginKind::Scheduler,
                name: "弹性轮询".to_string(),
                version: "1.0.0".to_string(),
                default_enabled: true,
                configurable: true,
                core: true,
                ui_scope: PluginUiScope::HiddenCore,
            },
            default_config: json!({
                "burst_interval_sec": 1,
                "burst_hold_sec": 60,
                "eco_idle_after_sec": 300,
                "eco_multiplier": 3,
                "eco_max_interval_sec": 30,
                "volatility_trigger_pct": 1.5,
            }),
            validator: Some(validate_adaptive_polling_config),
        });

        reg.register_descriptor(DescriptorPlugin {
            meta: PluginMeta {
                id: "source.okx".to_string(),
                kind: PluginKind::SignalSource,
                name: "OKX 信号源".to_string(),
                version: "1.0.0".to_string(),
                default_enabled: true,
                configurable: false,
                core: true,
                ui_scope: PluginUiScope::HiddenCore,
            },
            default_config: json!({}),
            validator: None,
        });

        reg.register_descriptor(DescriptorPlugin {
            meta: PluginMeta {
                id: "source.hyperliquid".to_string(),
                kind: PluginKind::SignalSource,
                name: "Hyperliquid 巨鲸".to_string(),
                version: "1.0.0".to_string(),
                default_enabled: true,
                configurable: true,
                core: true,
                ui_scope: PluginUiScope::HiddenCore,
            },
            default_config: json!({
                "info_url": "https://api.hyperliquid.xyz/info",
            }),
            validator: Some(validate_hyperliquid_config),
        });

        reg.register_descriptor(DescriptorPlugin {
            meta: PluginMeta {
                id: "source.binance_lead".to_string(),
                kind: PluginKind::SignalSource,
                name: "币安带单".to_string(),
                version: "1.0.0".to_string(),
                default_enabled: true,
                configurable: true,
                core: true,
                ui_scope: PluginUiScope::HiddenCore,
            },
            default_config: json!({
                "base_url": "https://www.binance.com",
                "mode": "auto",
                "fail_closed_on_drift": true,
                "min_poll_interval_sec": 12,
            }),
            validator: Some(validate_binance_lead_config),
        });

        reg.register_descriptor(DescriptorPlugin {
            meta: PluginMeta {
                id: "source.webhook".to_string(),
                kind: PluginKind::SignalSource,
                name: "Webhook 信号".to_string(),
                version: "1.0.0".to_string(),
                default_enabled: true,
                configurable: true,
                core: false,
                ui_scope: PluginUiScope::Extension,
            },
            default_config: json!({
                "secret": "",
                "auto_copytrade": true,
            }),
            validator: Some(validate_webhook_config),
        });

        reg.register_descriptor(DescriptorPlugin {
            meta: PluginMeta {
                id: "venue.binance_futures".to_string(),
                kind: PluginKind::ExecutionVenue,
                name: "币安合约".to_string(),
                version: "1.1.0".to_string(),
                default_enabled: true,
                configurable: true,
                core: true,
                ui_scope: PluginUiScope::ExchangeVenue,
            },
            default_config: json!({
                "position_mode": "auto",
                "allow_hedge_coexistence": true,
            }),
            validator: Some(validate_binance_venue_config),
        });

        reg.register_descriptor(DescriptorPlugin {
            meta: PluginMeta {
                id: "venue.router".to_string(),
                kind: PluginKind::ExecutionVenue,
                name: "执行路由".to_string(),
                version: "1.0.0".to_string(),
                default_enabled: true,
                configurable: true,
                core: false,
                ui_scope: PluginUiScope::Extension,
            },
            default_config: json!({
                "default_venue": "venue.binance_futures",
                "same_exchange_copy": false,
                "symbol_routes": {},
            }),
            validator: Some(validate_venue_router_config),
        });

        reg.register_descriptor(DescriptorPlugin {
            meta: PluginMeta {
                id: "venue.okx_swap".to_string(),
                kind: PluginKind::ExecutionVenue,
                name: "OKX 合约".to_string(),
                version: "1.0.0".to_string(),
                default_enabled: false,
                configurable: true,
                core: false,
                ui_scope: PluginUiScope::Extension,
            },
            default_config: json!({
                "td_mode": "cross",
                "position_mode": "net",
            }),
            validator: Some(validate_okx_swap_venue_config),
        });

        reg.register_descriptor(DescriptorPlugin {
            meta: PluginMeta {
                id: "venue.hyperliquid".to_string(),
                kind: PluginKind::ExecutionVenue,
                name: "Hyperliquid 合约".to_string(),
                version: "2.0.0".to_string(),
                default_enabled: false,
                configurable: true,
                core: false,
                ui_scope: PluginUiScope::Extension,
            },
            default_config: json!({
                "margin_mode": "cross",
                "slippage_bps": 50,
            }),
            validator: Some(validate_hyperliquid_venue_config),
        });

        reg.register_descriptor(DescriptorPlugin {
            meta: PluginMeta {
                id: "sentinel.price_alerts".to_string(),
                kind: PluginKind::Sentinel,
                name: "价格警报".to_string(),
                version: "1.0.0".to_string(),
                default_enabled: true,
                configurable: false,
                core: false,
                ui_scope: PluginUiScope::Extension,
            },
            default_config: json!({}),
            validator: None,
        });

        reg.register_descriptor(DescriptorPlugin {
            meta: PluginMeta {
                id: "sentinel.funding_radar".to_string(),
                kind: PluginKind::Sentinel,
                name: "资金费率哨兵".to_string(),
                version: "1.0.0".to_string(),
                default_enabled: true,
                configurable: true,
                core: false,
                ui_scope: PluginUiScope::Extension,
            },
            default_config: json!({
                "abs_rate_warn_pct": 0.08,
                "poll_interval_sec": 300,
                "cooldown_sec": 3600,
            }),
            validator: Some(validate_funding_radar_config),
        });

        reg.register_descriptor(DescriptorPlugin {
            meta: PluginMeta {
                id: "backup.r2_pitr".to_string(),
                kind: PluginKind::System,
                name: "R2 版本快照".to_string(),
                version: "1.0.0".to_string(),
                default_enabled: true,
                configurable: true,
                core: false,
                ui_scope: PluginUiScope::Diagnostics,
            },
            default_config: json!({
                "min_interval_sec": 300,
                "max_versions": 24,
            }),
            validator: Some(validate_r2_pitr_config),
        });

        reg.register_descriptor(DescriptorPlugin {
            meta: PluginMeta {
                id: "risk.local_tpsl_monitor".to_string(),
                kind: PluginKind::RiskGuard,
                name: "本地止盈止损".to_string(),
                version: "1.0.0".to_string(),
                default_enabled: true,
                configurable: false,
                core: true,
                ui_scope: PluginUiScope::HiddenCore,
            },
            default_config: json!({}),
            validator: None,
        });

        reg
    }

    pub fn register_descriptor(&self, plugin: DescriptorPlugin) {
        let id = plugin.meta.id.clone();
        let default_enabled = plugin.meta.default_enabled;
        let default_cfg = plugin.default_config;
        self.metas
            .write()
            .unwrap()
            .insert(id.clone(), plugin.meta);
        self.defaults
            .write()
            .unwrap()
            .insert(id.clone(), default_cfg.clone());
        if let Some(v) = plugin.validator {
            self.validators.write().unwrap().insert(id.clone(), v);
        }
        self.states
            .write()
            .unwrap()
            .entry(id)
            .or_insert_with(|| PluginStateEntry {
                enabled: default_enabled,
                config: default_cfg,
            });
    }

    pub fn register_risk_guard(&self, guard: Arc<dyn RiskGuardPlugin>) {
        let meta = guard.meta();
        let id = meta.id.clone();
        let default_enabled = meta.default_enabled;
        let default_cfg = guard.default_config();
        self.metas.write().unwrap().insert(id.clone(), meta);
        self.defaults
            .write()
            .unwrap()
            .insert(id.clone(), default_cfg.clone());
        self.states
            .write()
            .unwrap()
            .entry(id.clone())
            .or_insert_with(|| PluginStateEntry {
                enabled: default_enabled,
                config: default_cfg,
            });
        let mut guards = self.risk_guards.write().unwrap();
        guards.retain(|g| g.meta().id != id);
        guards.push(guard);
    }

    pub fn register_strategy_provider(&self, provider: Arc<dyn StrategyPositionProvider>) {
        let sid = provider.strategy_id();
        let mut providers = self.strategy_providers.write().unwrap();
        providers.retain(|p| p.strategy_id() != sid);
        providers.push(provider);
    }

    pub fn bind_owner_execution_router(
        &self,
        router: &Arc<crate::services::execution_router::ExecutionRouter>,
    ) {
        *self.owner_execution_router.write().unwrap() = Some(Arc::downgrade(router));
    }

    pub async fn is_owner_binance_hedge_mode(&self) -> bool {
        let router_opt = self
            .owner_execution_router
            .read()
            .unwrap()
            .as_ref()
            .and_then(|w| w.upgrade());
        if let Some(router) = router_opt {
            router.resolve_binance_position_side("long").await == "LONG"
        } else {
            false
        }
    }

    /// Read-only load from SQLite `runtime_configs` (never writes on boot to preserve R2 fingerprint).
    pub async fn load_from_db(&self) {
        let row = sqlx::query(
            "SELECT value_json FROM runtime_configs WHERE key = ?1 LIMIT 1",
        )
        .bind(KEY_PLUGINS_REGISTRY)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();

        let Some(r) = row else {
            return;
        };
        let raw: String = r.try_get("value_json").unwrap_or_default();
        let Ok(persisted) = serde_json::from_str::<HashMap<String, PluginStateEntry>>(&raw) else {
            tracing::warn!("Failed parsing plugins.registry JSON; keeping defaults");
            return;
        };

        let defaults = self.defaults.read().unwrap().clone();
        let metas = self.metas.read().unwrap().clone();
        let mut states = self.states.write().unwrap();
        for (id, entry) in persisted {
            let mut merged_cfg = defaults.get(&id).cloned().unwrap_or_else(|| json!({}));
            merge_json(&mut merged_cfg, &entry.config);
            let is_core = metas.get(&id).map(|m| m.core).unwrap_or(false);
            states.insert(
                id,
                PluginStateEntry {
                    enabled: if is_core { true } else { entry.enabled },
                    config: merged_cfg,
                },
            );
        }
    }

    pub fn is_enabled(&self, id: &str) -> bool {
        if self.metas.read().unwrap().get(id).map(|m| m.core).unwrap_or(false) {
            return true;
        }
        self.states
            .read()
            .unwrap()
            .get(id)
            .map(|e| e.enabled)
            .unwrap_or_else(|| {
                self.metas
                    .read()
                    .unwrap()
                    .get(id)
                    .map(|m| m.default_enabled)
                    .unwrap_or(false)
            })
    }

    pub fn get_config(&self, id: &str) -> Value {
        self.states
            .read()
            .unwrap()
            .get(id)
            .map(|e| e.config.clone())
            .unwrap_or_else(|| {
                self.defaults
                    .read()
                    .unwrap()
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| json!({}))
            })
    }

    pub fn list_plugins(&self) -> Vec<PluginView> {
        let metas = self.metas.read().unwrap();
        let states = self.states.read().unwrap();
        let defaults = self.defaults.read().unwrap();

        let mut list: Vec<PluginView> = metas
            .values()
            .map(|m| {
                let st = states.get(&m.id);
                PluginView {
                    id: m.id.clone(),
                    kind: m.kind,
                    name: m.name.clone(),
                    version: m.version.clone(),
                    enabled: if m.core {
                        true
                    } else {
                        st.map(|e| e.enabled).unwrap_or(m.default_enabled)
                    },
                    configurable: m.configurable,
                    core: m.core,
                    ui_scope: m.ui_scope,
                    scope: plugin_scope(&m.id).to_string(),
                    config: mask_plugin_config(
                        st.map(|e| e.config.clone())
                            .or_else(|| defaults.get(&m.id).cloned())
                            .unwrap_or_else(|| json!({})),
                    ),
                }
            })
            .collect();

        list.sort_by(|a, b| {
            let order = |k: PluginKind| match k {
                PluginKind::RiskGuard => 0,
                PluginKind::Scheduler => 1,
                PluginKind::Strategy => 2,
                PluginKind::SignalSource => 3,
                PluginKind::ExecutionVenue => 4,
                PluginKind::Sentinel => 5,
                PluginKind::System => 6,
            };
            order(a.kind).cmp(&order(b.kind)).then_with(|| a.id.cmp(&b.id))
        });
        list
    }

    pub fn list_plugins_by_scope(&self, scope: &str) -> Vec<PluginView> {
        self.list_plugins()
            .into_iter()
            .filter(|p| p.scope == scope)
            .collect()
    }

    pub async fn list_user_plugins(&self, user_id: &str) -> Vec<PluginView> {
        let user_map: HashMap<String, PluginStateEntry> = sqlx::query_scalar::<_, String>(
            "SELECT value_json FROM user_configs WHERE user_id = ?1 AND key = 'plugins.user_registry' LIMIT 1",
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();

        let metas = self.metas.read().unwrap();
        let global_states = self.states.read().unwrap();
        let defaults = self.defaults.read().unwrap();
        let mut list: Vec<PluginView> = metas
            .values()
            .filter(|m| {
                plugin_scope(&m.id) == "user"
                    && (user_id == crate::config_store::OWNER_USER_ID
                        || !is_owner_only_plugin(&m.id))
            })
            .map(|m| {
                let st = user_map.get(&m.id).or_else(|| {
                    if user_id == crate::config_store::OWNER_USER_ID {
                        global_states.get(&m.id)
                    } else {
                        None
                    }
                });
                let cfg = st
                    .map(|e| e.config.clone())
                    .or_else(|| defaults.get(&m.id).cloned())
                    .unwrap_or_else(|| json!({}));
                PluginView {
                    id: m.id.clone(),
                    kind: m.kind,
                    name: m.name.clone(),
                    version: m.version.clone(),
                    enabled: if m.core {
                        true
                    } else {
                        st.map(|e| e.enabled).unwrap_or(m.default_enabled)
                    },
                    configurable: m.configurable,
                    core: m.core,
                    ui_scope: m.ui_scope,
                    scope: "user".to_string(),
                    config: mask_plugin_config(cfg),
                }
            })
            .collect();
        list.sort_by(|a, b| a.id.cmp(&b.id));
        list
    }

    pub async fn update_user_plugin(
        &self,
        user_id: &str,
        id: &str,
        enabled: Option<bool>,
        config_patch: Option<Value>,
        master_key: Option<&crate::crypto::MasterKey>,
        updated_by: &str,
    ) -> Result<PluginView, String> {
        let meta = self
            .metas
            .read()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| format!("Plugin '{id}' not found"))?;
        if plugin_scope(id) != "user" {
            return Err(format!("Platform plugin '{id}' requires Instance Owner"));
        }
        if meta.core && enabled == Some(false) {
            return Err(format!("Core module '{id}' cannot be disabled"));
        }

        let mut user_map: HashMap<String, PluginStateEntry> = sqlx::query_scalar::<_, String>(
            "SELECT value_json FROM user_configs WHERE user_id = ?1 AND key = 'plugins.user_registry' LIMIT 1",
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();

        let current = user_map
            .get(id)
            .cloned()
            .or_else(|| {
                if user_id == crate::config_store::OWNER_USER_ID {
                    self.states.read().unwrap().get(id).cloned()
                } else {
                    None
                }
            })
            .unwrap_or_else(|| PluginStateEntry {
                enabled: meta.default_enabled,
                config: self
                    .defaults
                    .read()
                    .unwrap()
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| json!({})),
            });

        let mut next_cfg = current.config.clone();
        let mut raw_patch_for_owner = None;
        if let Some(patch) = config_patch {
            if !meta.configurable {
                return Err(format!("Plugin '{id}' is not configurable"));
            }
            if !patch.is_object() {
                return Err("config must be a JSON object".to_string());
            }
            // Strip blank/masked secret fields so existing ciphertext is preserved.
            let mut clean_patch = patch.clone();
            if let Some(obj) = clean_patch.as_object_mut() {
                for key in ["secret", "private_key", "api_key", "secret_key", "passphrase"] {
                    if let Some(Value::String(s)) = obj.get(key) {
                        let t = s.trim();
                        if t.is_empty() || t.contains("****") || t == "***" {
                            obj.remove(key);
                        }
                    }
                }
            }
            raw_patch_for_owner = Some(clean_patch.clone());
            merge_json(&mut next_cfg, &clean_patch);
            self.validate_plugin_config(id, &next_cfg)?;

            if let Some(mk) = master_key {
                if let Some(obj) = next_cfg.as_object_mut() {
                    for key in ["secret", "private_key", "api_key", "secret_key", "passphrase"] {
                        if let Some(Value::String(s)) = obj.get(key) {
                            if !s.is_empty() && !crate::crypto::MasterKey::is_encrypted(s) {
                                let enc = mk.encrypt_str(user_id, "plugins.user_registry", s)?;
                                obj.insert(key.to_string(), Value::String(enc));
                            }
                        }
                    }
                }
            }
        }

        let next_entry = PluginStateEntry {
            enabled: if meta.core {
                true
            } else {
                enabled.unwrap_or(current.enabled)
            },
            config: next_cfg.clone(),
        };
        user_map.insert(id.to_string(), next_entry.clone());

        let serialized = serde_json::to_string(&user_map)
            .map_err(|e| format!("Failed serializing user plugins: {e}"))?;
        let now_str = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            INSERT INTO user_configs (user_id, key, value_json, is_encrypted, version, updated_at)
            VALUES (?1, 'plugins.user_registry', ?2, 1, 1, ?3)
            ON CONFLICT(user_id, key) DO UPDATE SET
                value_json = excluded.value_json,
                is_encrypted = 1,
                version = user_configs.version + 1,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(user_id)
        .bind(&serialized)
        .bind(&now_str)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("Failed persisting user plugins: {e}"))?;

        if user_id == crate::config_store::OWNER_USER_ID {
            let _ = self
                .update_plugin(id, enabled, raw_patch_for_owner, updated_by)
                .await;
        }

        Ok(PluginView {
            id: meta.id,
            kind: meta.kind,
            name: meta.name,
            version: meta.version,
            enabled: next_entry.enabled,
            configurable: meta.configurable,
            core: meta.core,
            ui_scope: meta.ui_scope,
            scope: "user".to_string(),
            config: mask_plugin_config(next_entry.config),
        })
    }

    async fn load_user_plugin_map(&self, user_id: &str) -> HashMap<String, PluginStateEntry> {
        sqlx::query_scalar::<_, String>(
            "SELECT value_json FROM user_configs WHERE user_id = ?1 AND key = 'plugins.user_registry' LIMIT 1",
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
    }

    pub async fn is_enabled_for_user(&self, user_id: &str, id: &str) -> bool {
        if user_id == crate::config_store::OWNER_USER_ID
            || user_id == "default"
            || plugin_scope(id) == "platform"
        {
            return self.is_enabled(id);
        }
        if is_owner_only_plugin(id) {
            return false;
        }
        let user_map = self.load_user_plugin_map(user_id).await;
        let metas = self.metas.read().unwrap();
        let Some(meta) = metas.get(id) else {
            return false;
        };
        if meta.core {
            return true;
        }
        user_map
            .get(id)
            .map(|e| e.enabled)
            .unwrap_or(meta.default_enabled)
    }

    pub async fn get_config_for_user(&self, user_id: &str, id: &str) -> Value {
        if user_id == crate::config_store::OWNER_USER_ID
            || user_id == "default"
            || plugin_scope(id) == "platform"
        {
            return self.get_config(id);
        }
        let user_map = self.load_user_plugin_map(user_id).await;
        if let Some(entry) = user_map.get(id) {
            return entry.config.clone();
        }
        self.defaults
            .read()
            .unwrap()
            .get(id)
            .cloned()
            .unwrap_or_else(|| json!({}))
    }

    pub async fn enabled_guard_ids_for_user(&self, user_id: &str) -> Vec<String> {
        let guard_ids: Vec<String> = self
            .risk_guards
            .read()
            .unwrap()
            .iter()
            .map(|g| g.meta().id)
            .collect();
        let mut out = Vec::new();
        for id in guard_ids {
            if self.is_enabled_for_user(user_id, &id).await {
                out.push(id);
            }
        }
        out
    }

    pub fn enabled_guard_ids(&self) -> Vec<String> {
        let guards = self.risk_guards.read().unwrap();
        guards
            .iter()
            .map(|g| g.meta().id)
            .filter(|id| self.is_enabled(id))
            .collect()
    }

    pub fn enabled_plugins_count(&self) -> usize {
        self.list_plugins().into_iter().filter(|p| p.enabled).count()
    }

    pub async fn update_plugin(
        &self,
        id: &str,
        enabled: Option<bool>,
        config_patch: Option<Value>,
        updated_by: &str,
    ) -> Result<PluginView, String> {
        let meta = self
            .metas
            .read()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| format!("Plugin '{id}' not found"))?;

        if meta.core && enabled == Some(false) {
            return Err(format!("Core module '{id}' cannot be disabled"));
        }

        let current = self
            .states
            .read()
            .unwrap()
            .get(id)
            .cloned()
            .unwrap_or_else(|| PluginStateEntry {
                enabled: meta.default_enabled,
                config: self
                    .defaults
                    .read()
                    .unwrap()
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| json!({})),
            });

        let mut next_cfg = current.config.clone();
        if let Some(patch) = config_patch {
            if !meta.configurable {
                return Err(format!("Plugin '{id}' is not configurable"));
            }
            if !patch.is_object() {
                return Err("config must be a JSON object".to_string());
            }
            merge_json(&mut next_cfg, &patch);
            self.validate_plugin_config(id, &next_cfg)?;
        }

        let next_entry = PluginStateEntry {
            enabled: if meta.core {
                true
            } else {
                enabled.unwrap_or(current.enabled)
            },
            config: next_cfg,
        };

        let snapshot_to_save = {
            let mut states = self.states.write().unwrap();
            states.insert(id.to_string(), next_entry.clone());
            states.clone()
        };

        let serialized = serde_json::to_string(&snapshot_to_save)
            .map_err(|e| format!("Failed serializing plugins registry: {e}"))?;
        let now_str = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            INSERT INTO runtime_configs (key, value_json, is_secret, version, updated_by, updated_at)
            VALUES (?1, ?2, 0, 1, ?3, ?4)
            ON CONFLICT(key) DO UPDATE SET
                value_json = excluded.value_json,
                version = runtime_configs.version + 1,
                updated_by = excluded.updated_by,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(KEY_PLUGINS_REGISTRY)
        .bind(&serialized)
        .bind(updated_by)
        .bind(&now_str)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("Failed persisting plugins registry: {e}"))?;

        Ok(PluginView {
            id: meta.id.clone(),
            kind: meta.kind,
            name: meta.name,
            version: meta.version,
            enabled: next_entry.enabled,
            configurable: meta.configurable,
            core: meta.core,
            ui_scope: meta.ui_scope,
            scope: plugin_scope(&meta.id).to_string(),
            config: mask_plugin_config(next_entry.config),
        })
    }

    fn validate_plugin_config(&self, id: &str, cfg: &Value) -> Result<(), String> {
        let guard_opt = self
            .risk_guards
            .read()
            .unwrap()
            .iter()
            .find(|g| g.meta().id == id)
            .cloned();
        if let Some(guard) = guard_opt {
            return guard.validate_config(cfg);
        }
        let validator = self.validators.read().unwrap().get(id).copied();
        if let Some(v) = validator {
            return v(cfg);
        }
        Ok(())
    }

    pub async fn evaluate_risk_guards(&self, ctx: &RiskCheckContext) -> GuardVerdict {
        self.evaluate_risk_guards_for_user(crate::config_store::OWNER_USER_ID, ctx)
            .await
    }

    pub async fn evaluate_risk_guards_for_user(
        &self,
        user_id: &str,
        ctx: &RiskCheckContext,
    ) -> GuardVerdict {
        // CLOSE / REDUCE orders are ALWAYS exempt from risk guards
        if ctx.reduce_only {
            return GuardVerdict::Approve;
        }

        let guards: Vec<Arc<dyn RiskGuardPlugin>> = self.risk_guards.read().unwrap().clone();
        for guard in guards {
            let id = guard.meta().id;
            if !self.is_enabled_for_user(user_id, &id).await {
                continue;
            }
            let cfg = self.get_config_for_user(user_id, &id).await;
            match guard.evaluate_for_user(user_id, ctx, &cfg).await {
                GuardVerdict::Approve => {}
                reject => return reject,
            }
        }
        GuardVerdict::Approve
    }

    pub async fn strategy_positions(&self) -> Vec<ActiveStrategyPosition> {
        let providers: Vec<Arc<dyn StrategyPositionProvider>> =
            self.strategy_providers.read().unwrap().clone();
        if providers.is_empty() {
            return fallback_martin_positions(&self.pool).await;
        }
        let mut out = Vec::new();
        for p in providers {
            out.extend(p.active_positions().await);
        }
        out
    }

    pub async fn is_strategy_reserved_symbol(&self, symbol: &str) -> bool {
        let sym_up = symbol.trim().to_uppercase();
        if sym_up.is_empty() {
            return false;
        }
        let positions = self.strategy_positions().await;
        if positions
            .iter()
            .any(|p| p.reserved && p.symbol.eq_ignore_ascii_case(&sym_up))
        {
            return true;
        }
        if self.is_enabled("risk.martin_conflict") {
            let cfg = self.get_config("risk.martin_conflict");
            if let Some(arr) = cfg.get("reserved_symbols").and_then(|v| v.as_array()) {
                if arr.iter().any(|item| {
                    item.as_str()
                        .map(|s| s.trim().eq_ignore_ascii_case(&sym_up))
                        .unwrap_or(false)
                }) {
                    return true;
                }
            }
        }
        false
    }
}

async fn fallback_martin_positions(pool: &SqlitePool) -> Vec<ActiveStrategyPosition> {
    let row = sqlx::query("SELECT state, grid_placed FROM martin_state WHERE id = 1 LIMIT 1")
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
    let has_active = row
        .map(|r| {
            let st: String = r.try_get("state").unwrap_or_default();
            let grid_placed: bool = r.try_get("grid_placed").unwrap_or(false);
            grid_placed || !st.trim().is_empty() && !st.eq_ignore_ascii_case("IDLE")
        })
        .unwrap_or(false);

    vec![ActiveStrategyPosition {
        strategy_id: "martin".to_string(),
        symbol: crate::services::martin::MARTIN_SYMBOL.to_string(),
        side: "long".to_string(),
        has_active_position: has_active,
        reserved: true,
    }]
}

fn merge_json(base: &mut Value, patch: &Value) {
    match (base, patch) {
        (Value::Object(base_map), Value::Object(patch_map)) => {
            for (k, v) in patch_map {
                merge_json(base_map.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (base_slot, patch_val) => {
            *base_slot = patch_val.clone();
        }
    }
}
