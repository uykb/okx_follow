use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine as _,
};
use chrono::{DateTime, Duration, Utc};
use hmac::{Hmac, Mac};
use ring::signature::{self, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{Row, Sqlite, SqlitePool, Transaction};
use tokio::sync::watch;

use crate::{
    config::Settings,
    crypto::MasterKey,
    db::force_fail_closed_pause,
    error::AppError,
};

type HmacSha256 = Hmac<Sha256>;

pub const PAIRING_WINDOW_MINUTES: i64 = 10;
pub const CHALLENGE_MESSAGE_PREFIX: &str = "coinsent-auth-v1:";

pub const OWNER_USER_ID: &str = "owner";
pub const KEY_AUTH_TRUSTED_DEVICE: &str = "auth.trusted_device";
pub const KEY_AUTH_CREDENTIALS: &str = "auth.credentials";
pub const KEY_EXCHANGE_OKX: &str = "exchange.okx";
pub const KEY_EXCHANGE_BINANCE: &str = "exchange.binance";
pub const KEY_EXCHANGE_HYPERLIQUID: &str = "exchange.hyperliquid";
pub const KEY_COPYTRADE_STRATEGY: &str = "copytrade.strategy";
pub const KEY_SECURITY_HTTP: &str = "security.http";
pub const KEY_POLLING: &str = "polling";
pub const KEY_APP_RELEASE: &str = "app_release";
pub const KEY_PLUGINS_REGISTRY: &str = "plugins.registry";
pub const KEY_SYSTEM_GLOBAL_PAUSE: &str = "system.global_pause";
pub const KEY_SYSTEM_DEFAULT_QUOTAS: &str = "system.default_quotas";

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GlobalPauseState {
    pub paused: bool,
    pub reason: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DefaultQuotasConfig {
    #[serde(default = "default_quota_traders")]
    pub max_traders: i64,
    #[serde(default = "default_quota_martin_slots")]
    pub max_martin_slots: i64,
    #[serde(default = "default_quota_price_alerts")]
    pub max_price_alerts: i64,
    #[serde(default = "default_quota_devices")]
    pub max_devices: i64,
}

fn default_quota_traders() -> i64 {
    20
}
fn default_quota_martin_slots() -> i64 {
    5
}
fn default_quota_price_alerts() -> i64 {
    50
}
fn default_quota_devices() -> i64 {
    5
}

impl Default for DefaultQuotasConfig {
    fn default() -> Self {
        Self {
            max_traders: default_quota_traders(),
            max_martin_slots: default_quota_martin_slots(),
            max_price_alerts: default_quota_price_alerts(),
            max_devices: default_quota_devices(),
        }
    }
}

fn decode_b64_flexible(raw: &str) -> Result<Vec<u8>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Base64 value cannot be empty".to_string());
    }
    URL_SAFE_NO_PAD
        .decode(trimmed)
        .or_else(|_| STANDARD.decode(trimmed))
        .map_err(|e| format!("Invalid base64 encoding: {e}"))
}

pub fn decode_p256_public_key(b64: &str) -> Result<Vec<u8>, String> {
    let bytes = decode_b64_flexible(b64)?;
    if bytes.len() != 65 || bytes[0] != 0x04 {
        return Err("Public key must be a 65-byte uncompressed P-256 SEC1 point".to_string());
    }
    Ok(bytes)
}

pub fn compute_key_fingerprint(raw_pub: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw_pub);
    let digest = hasher.finalize();
    let hex_str = hex::encode_upper(&digest[..8]);
    format!(
        "{}-{}-{}-{}",
        &hex_str[0..4],
        &hex_str[4..8],
        &hex_str[8..12],
        &hex_str[12..16]
    )
}

pub fn verify_p256_challenge_signature(
    public_key_b64: &str,
    challenge: &str,
    signature_b64: &str,
) -> Result<(), String> {
    let pub_bytes = decode_p256_public_key(public_key_b64)?;
    let sig_bytes = decode_b64_flexible(signature_b64)?;
    let message = format!("{CHALLENGE_MESSAGE_PREFIX}{challenge}");
    if sig_bytes.len() == 64 {
        UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, &pub_bytes)
            .verify(message.as_bytes(), &sig_bytes)
            .map_err(|_| "Invalid P-256 fixed signature".to_string())
    } else {
        UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_ASN1, &pub_bytes)
            .verify(message.as_bytes(), &sig_bytes)
            .map_err(|_| "Invalid P-256 ASN.1 signature".to_string())
    }
}

pub fn generate_pairing_code() -> String {
    let mut buf = [0u8; 4];
    getrandom::getrandom(&mut buf).expect("OS RNG failure");
    hex::encode_upper(buf)
}

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let mut diff: u8 = if ab.len() == bb.len() { 0 } else { 1 };
    let max_len = ab.len().max(bb.len());
    for i in 0..max_len {
        let x = ab.get(i).copied().unwrap_or(0);
        let y = bb.get(i).copied().unwrap_or(0);
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

pub fn mask_secret(val: &str) -> String {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return "••••".to_string();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}••••{tail}")
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrustedDeviceConfig {
    pub public_key: String,
    pub fingerprint: String,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub device_name: Option<String>,
    #[serde(default)]
    pub platform: Option<String>,
    #[serde(default)]
    pub app_version: Option<String>,
    pub bound_at: String,
}

#[derive(Clone, Debug)]
pub struct PairingWindowState {
    pub code: String,
    pub opened_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub is_bootstrap: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ExchangeOkxConfig {
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub secret_key: String,
    #[serde(default)]
    pub passphrase: String,
    #[serde(default = "default_okx_base_url")]
    pub base_url: String,
    #[serde(default = "default_okx_timeout")]
    pub request_timeout: f64,
    #[serde(default = "default_okx_rl_calls")]
    pub rate_limit_calls: usize,
    #[serde(default = "default_okx_rl_period")]
    pub rate_limit_period: f64,
    #[serde(default = "default_okx_ws_url")]
    pub ws_url: String,
    #[serde(default = "default_true")]
    pub ws_auto_subscribe: bool,
    #[serde(default = "default_okx_orbit_aliases")]
    pub orbit_aliases: HashMap<String, String>,
}

pub fn default_okx_orbit_aliases() -> HashMap<String, String> {
    let mut m = HashMap::new();
    m.insert("1D3C97AE1445E81F".to_string(), "872859615007289344".to_string());
    m
}

pub fn default_stock_token_aliases() -> HashMap<String, String> {
    let mut m = HashMap::new();
    m.insert("ANTHROPIC".to_string(), "ANTUSDT".to_string());
    m.insert("ANT".to_string(), "ANTUSDT".to_string());
    m.insert("SOXL".to_string(), "SOXLUSDT".to_string());
    m.insert("SNDK".to_string(), "SNDKUSDT".to_string());
    m
}

fn default_okx_base_url() -> String {
    "https://www.okx.com".to_string()
}
fn default_okx_timeout() -> f64 {
    10.0
}
fn default_okx_rl_calls() -> usize {
    4
}
fn default_okx_rl_period() -> f64 {
    2.0
}
fn default_okx_ws_url() -> String {
    "wss://ws.okx.com:8443/ws/v5/public".to_string()
}
fn default_true() -> bool {
    true
}

impl ExchangeOkxConfig {
    pub fn from_settings(s: &Settings) -> Self {
        Self {
            api_key: s.okx_api_key.clone(),
            secret_key: s.okx_secret_key.clone(),
            passphrase: s.okx_passphrase.clone(),
            base_url: s.okx_base_url.clone(),
            request_timeout: s.okx_request_timeout,
            rate_limit_calls: s.okx_rate_limit_calls.max(1),
            rate_limit_period: s.okx_rate_limit_period.max(0.2),
            ws_url: s.okx_ws_url.clone(),
            ws_auto_subscribe: s.okx_ws_auto_subscribe,
            orbit_aliases: s.okx_orbit_aliases.clone(),
        }
    }

    pub fn apply_to(&self, s: &mut Settings) {
        s.okx_api_key = self.api_key.trim().to_string();
        s.okx_secret_key = self.secret_key.trim().to_string();
        s.okx_passphrase = self.passphrase.trim().to_string();
        let base = self.base_url.trim().trim_end_matches('/');
        if !base.is_empty() {
            s.okx_base_url = base.to_string();
        }
        s.okx_request_timeout = self.request_timeout.clamp(2.0, 60.0);
        s.okx_rate_limit_calls = self.rate_limit_calls.clamp(1, 50);
        s.okx_rate_limit_period = self.rate_limit_period.clamp(0.2, 60.0);
        let ws = self.ws_url.trim();
        if !ws.is_empty() {
            s.okx_ws_url = ws.to_string();
        }
        s.okx_ws_auto_subscribe = self.ws_auto_subscribe;
        if !self.orbit_aliases.is_empty() {
            s.okx_orbit_aliases = self.orbit_aliases.clone();
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExchangeBinanceConfig {
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub secret_key: String,
    #[serde(default = "default_binance_base_url")]
    pub futures_base_url: String,
}

fn default_binance_base_url() -> String {
    "https://fapi.binance.com".to_string()
}

impl ExchangeBinanceConfig {
    pub fn from_settings(s: &Settings) -> Self {
        Self {
            api_key: s.binance_api_key.clone(),
            secret_key: s.binance_secret_key.clone(),
            futures_base_url: s.binance_futures_base_url.clone(),
        }
    }

    pub fn apply_to(&self, s: &mut Settings) {
        s.binance_api_key = self.api_key.trim().to_string();
        s.binance_secret_key = self.secret_key.trim().to_string();
        let base = self.futures_base_url.trim().trim_end_matches('/');
        if !base.is_empty() {
            s.binance_futures_base_url = base.to_string();
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExchangeHyperliquidConfig {
    #[serde(default)]
    pub wallet_address: String,
    #[serde(default)]
    pub private_key: String,
    #[serde(default)]
    pub vault_address: String,
    #[serde(default = "default_hl_exchange_url")]
    pub exchange_url: String,
    #[serde(default = "default_hl_info_url")]
    pub info_url: String,
}

fn default_hl_exchange_url() -> String {
    "https://api.hyperliquid.xyz/exchange".to_string()
}

fn default_hl_info_url() -> String {
    "https://api.hyperliquid.xyz/info".to_string()
}

impl ExchangeHyperliquidConfig {
    pub fn from_settings(s: &Settings) -> Self {
        Self {
            wallet_address: s.hyperliquid_wallet_address.clone(),
            private_key: s.hyperliquid_private_key.clone(),
            vault_address: s.hyperliquid_vault_address.clone(),
            exchange_url: if s.hyperliquid_exchange_url.trim().is_empty() {
                default_hl_exchange_url()
            } else {
                s.hyperliquid_exchange_url.clone()
            },
            info_url: if s.hyperliquid_info_url.trim().is_empty() {
                default_hl_info_url()
            } else {
                s.hyperliquid_info_url.clone()
            },
        }
    }

    pub fn apply_to(&self, s: &mut Settings) {
        s.hyperliquid_wallet_address = self.wallet_address.trim().to_ascii_lowercase();
        s.hyperliquid_private_key = self.private_key.trim().to_string();
        s.hyperliquid_vault_address = self.vault_address.trim().to_ascii_lowercase();
        let ex_url = self.exchange_url.trim().trim_end_matches('/');
        if !ex_url.is_empty() {
            s.hyperliquid_exchange_url = ex_url.to_string();
        }
        let info_url = self.info_url.trim().trim_end_matches('/');
        if !info_url.is_empty() {
            s.hyperliquid_info_url = info_url.to_string();
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CopyTradeStrategyConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub target_trader_codes: Vec<String>,
    #[serde(default = "default_mult")]
    pub notional_multiplier: f64,
    #[serde(default = "default_margin_type")]
    pub margin_type: String,
    #[serde(default = "default_open_age")]
    pub max_open_age_sec: i64,
    #[serde(default = "default_add_mult")]
    pub max_add_multiplier: f64,
    #[serde(default = "default_drift")]
    pub avg_px_drift_warn_pct: f64,
    #[serde(default)]
    pub symbol_leverage_caps: HashMap<String, i64>,
    #[serde(default = "default_stock_token_aliases")]
    pub stock_token_aliases: HashMap<String, String>,
    #[serde(default = "default_half_ratio")]
    pub unfavorable_half_ratio: f64,
    #[serde(default = "default_tif")]
    pub limit_time_in_force: String,
    #[serde(default = "default_max_wait")]
    pub limit_max_wait_sec: i64,
    #[serde(default)]
    pub limit_move_price_ticks: i64,
    #[serde(default)]
    pub limit_expire_fallback_market: bool,
    #[serde(default = "default_limit_poll")]
    pub limit_poll_interval_sec: u64,
    #[serde(default = "default_sizing_mode")]
    pub sizing_mode: String,
    #[serde(default = "default_fixed_notional_usd")]
    pub fixed_notional_usd: f64,
    #[serde(default = "default_copy_ratio")]
    pub copy_ratio: f64,
    #[serde(default)]
    pub max_order_notional_usd: Option<f64>,
    #[serde(default = "default_below_min_action")]
    pub below_min_action: String,
    #[serde(default = "default_leverage_mode")]
    pub leverage_mode: String,
    #[serde(default = "default_fixed_leverage")]
    pub fixed_leverage: i64,
    #[serde(default = "default_invest_amount_usd")]
    pub invest_amount_usd: f64,
    #[serde(default = "default_smart_scale")]
    pub smart_scale: f64,
}

fn default_mult() -> f64 {
    10.0
}
fn default_margin_type() -> String {
    "CROSSED".to_string()
}
fn default_open_age() -> i64 {
    60
}
fn default_add_mult() -> f64 {
    5.0
}
fn default_drift() -> f64 {
    0.01
}
fn default_half_ratio() -> f64 {
    0.5
}
fn default_tif() -> String {
    "GTC".to_string()
}
fn default_max_wait() -> i64 {
    1800
}
fn default_limit_poll() -> u64 {
    5
}
fn default_sizing_mode() -> String {
    "min_notional_mult".to_string()
}
fn default_fixed_notional_usd() -> f64 {
    50.0
}
fn default_copy_ratio() -> f64 {
    0.1
}
fn default_below_min_action() -> String {
    "CLAMP_MIN".to_string()
}
fn default_leverage_mode() -> String {
    "MAX_CAP".to_string()
}
fn default_fixed_leverage() -> i64 {
    10
}
fn default_invest_amount_usd() -> f64 {
    500.0
}
fn default_smart_scale() -> f64 {
    1.0
}

impl CopyTradeStrategyConfig {
    pub fn from_settings(s: &Settings) -> Self {
        Self {
            enabled: s.binance_copy_trade_enabled,
            target_trader_codes: s.binance_target_trader_codes.clone(),
            notional_multiplier: s.binance_notional_multiplier,
            margin_type: s.binance_margin_type.clone(),
            max_open_age_sec: s.binance_max_open_age_sec,
            max_add_multiplier: s.binance_max_add_multiplier,
            avg_px_drift_warn_pct: s.binance_avg_px_drift_warn_pct,
            symbol_leverage_caps: s.binance_symbol_leverage_caps.clone(),
            stock_token_aliases: s.stock_token_aliases.clone(),
            unfavorable_half_ratio: s.copy_unfavorable_half_ratio,
            limit_time_in_force: s.copy_limit_time_in_force.clone(),
            limit_max_wait_sec: s.copy_limit_max_wait_sec,
            limit_move_price_ticks: s.copy_limit_move_price_ticks,
            limit_expire_fallback_market: s.copy_limit_expire_fallback_market,
            limit_poll_interval_sec: s.copy_limit_poll_interval_sec,
            sizing_mode: s.copy_sizing_mode.clone(),
            fixed_notional_usd: s.copy_fixed_notional_usd,
            copy_ratio: s.copy_ratio,
            max_order_notional_usd: s.copy_max_order_notional_usd,
            below_min_action: s.copy_below_min_action.clone(),
            leverage_mode: s.copy_leverage_mode.clone(),
            fixed_leverage: s.copy_fixed_leverage,
            invest_amount_usd: s.copy_invest_amount_usd,
            smart_scale: s.copy_smart_scale,
        }
    }

    pub fn normalized(&self) -> Self {
        let codes = self
            .target_trader_codes
            .iter()
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty())
            .collect();
        let mut caps = HashMap::new();
        for (k, &v) in &self.symbol_leverage_caps {
            let sym = k.trim().to_uppercase();
            if !sym.is_empty() && v > 0 {
                caps.insert(sym, v);
            }
        }
        let mt = {
            let u = self.margin_type.trim().to_uppercase();
            if u == "ISOLATED" {
                "ISOLATED".to_string()
            } else {
                "CROSSED".to_string()
            }
        };
        let tif = {
            let u = self.limit_time_in_force.trim().to_uppercase();
            if u.is_empty() {
                "GTC".to_string()
            } else {
                u
            }
        };
        Self {
            enabled: self.enabled,
            target_trader_codes: codes,
            notional_multiplier: self.notional_multiplier.max(0.01),
            margin_type: mt,
            max_open_age_sec: self.max_open_age_sec.clamp(5, 3600),
            max_add_multiplier: self.max_add_multiplier.max(1.0),
            avg_px_drift_warn_pct: self.avg_px_drift_warn_pct.clamp(0.001, 0.5),
            symbol_leverage_caps: caps,
            stock_token_aliases: if self.stock_token_aliases.is_empty() {
                default_stock_token_aliases()
            } else {
                self.stock_token_aliases.clone()
            },
            unfavorable_half_ratio: self.unfavorable_half_ratio.clamp(0.05, 0.95),
            limit_time_in_force: tif,
            limit_max_wait_sec: self.limit_max_wait_sec.max(30),
            limit_move_price_ticks: self.limit_move_price_ticks.max(0),
            limit_expire_fallback_market: self.limit_expire_fallback_market,
            limit_poll_interval_sec: self.limit_poll_interval_sec.clamp(2, 60),
            sizing_mode: {
                let m = self.sizing_mode.trim().to_ascii_lowercase();
                if matches!(
                    m.as_str(),
                    "min_notional_mult" | "fixed_notional" | "proportional" | "smart_ratio"
                ) {
                    m
                } else {
                    "min_notional_mult".to_string()
                }
            },
            fixed_notional_usd: if self.fixed_notional_usd.is_finite() {
                self.fixed_notional_usd.clamp(1.0, 1_000_000.0)
            } else {
                50.0
            },
            copy_ratio: if self.copy_ratio.is_finite() {
                self.copy_ratio.clamp(0.0001, 100.0)
            } else {
                0.1
            },
            max_order_notional_usd: self
                .max_order_notional_usd
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|v| v.clamp(1.0, 10_000_000.0)),
            below_min_action: {
                let a = self.below_min_action.trim().to_ascii_uppercase();
                if matches!(a.as_str(), "SKIP" | "CLAMP_MIN") {
                    a
                } else {
                    "CLAMP_MIN".to_string()
                }
            },
            leverage_mode: {
                let lm = self.leverage_mode.trim().to_ascii_uppercase();
                if matches!(lm.as_str(), "MAX_CAP" | "FOLLOW_TRADER" | "FIXED") {
                    lm
                } else {
                    "MAX_CAP".to_string()
                }
            },
            fixed_leverage: self.fixed_leverage.clamp(1, 125),
            invest_amount_usd: if self.invest_amount_usd.is_finite() {
                self.invest_amount_usd.clamp(1.0, 10_000_000.0)
            } else {
                500.0
            },
            smart_scale: if self.smart_scale.is_finite() {
                self.smart_scale.clamp(0.1, 10.0)
            } else {
                1.0
            },
        }
    }

    pub fn apply_to(&self, s: &mut Settings) {
        let n = self.normalized();
        s.binance_copy_trade_enabled = n.enabled;
        s.binance_target_trader_codes = n.target_trader_codes;
        s.binance_notional_multiplier = n.notional_multiplier;
        s.binance_margin_type = n.margin_type;
        s.binance_max_open_age_sec = n.max_open_age_sec;
        s.binance_max_add_multiplier = n.max_add_multiplier;
        s.binance_avg_px_drift_warn_pct = n.avg_px_drift_warn_pct;
        s.binance_symbol_leverage_caps = n.symbol_leverage_caps;
        s.stock_token_aliases = n.stock_token_aliases;
        s.copy_unfavorable_half_ratio = n.unfavorable_half_ratio;
        s.copy_limit_time_in_force = n.limit_time_in_force;
        s.copy_limit_max_wait_sec = n.limit_max_wait_sec;
        s.copy_limit_move_price_ticks = n.limit_move_price_ticks;
        s.copy_limit_expire_fallback_market = n.limit_expire_fallback_market;
        s.copy_limit_poll_interval_sec = n.limit_poll_interval_sec;
        s.copy_sizing_mode = n.sizing_mode;
        s.copy_fixed_notional_usd = n.fixed_notional_usd;
        s.copy_ratio = n.copy_ratio;
        s.copy_max_order_notional_usd = n.max_order_notional_usd;
        s.copy_below_min_action = n.below_min_action;
        s.copy_leverage_mode = n.leverage_mode;
        s.copy_fixed_leverage = n.fixed_leverage;
        s.copy_invest_amount_usd = n.invest_amount_usd;
        s.copy_smart_scale = n.smart_scale;
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SecurityHttpConfig {
    #[serde(default)]
    pub allowed_origins: Vec<String>,
    #[serde(default = "default_session_ttl_days")]
    pub session_ttl_days: i64,
}

fn default_session_ttl_days() -> i64 {
    1
}

impl SecurityHttpConfig {
    pub fn from_settings(s: &Settings) -> Self {
        Self {
            allowed_origins: s.allowed_origins.clone(),
            session_ttl_days: s.session_ttl_days.clamp(1, 90),
        }
    }

    pub fn apply_to(&self, s: &mut Settings) {
        s.allowed_origins = self
            .allowed_origins
            .iter()
            .map(|o| o.trim().to_string())
            .filter(|o| !o.is_empty())
            .collect();
        s.session_ttl_days = self.session_ttl_days.clamp(1, 90);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PollingRuntimeConfig {
    #[serde(default = "default_poll_interval")]
    pub default_poll_interval: i64,
    #[serde(default = "default_r2_sync_interval")]
    pub r2_sync_interval_sec: u64,
    #[serde(default = "default_r2_max_backup_age")]
    pub r2_max_backup_age_sec: u64,
}

fn default_poll_interval() -> i64 {
    3
}
fn default_r2_sync_interval() -> u64 {
    15
}
fn default_r2_max_backup_age() -> u64 {
    3600
}

impl PollingRuntimeConfig {
    pub fn from_settings(s: &Settings) -> Self {
        Self {
            default_poll_interval: s.default_poll_interval.clamp(1, 60),
            r2_sync_interval_sec: s.r2_sync_interval_sec.clamp(5, 300),
            r2_max_backup_age_sec: s.r2_max_backup_age_sec.clamp(60, 86400),
        }
    }

    pub fn apply_to(&self, s: &mut Settings) {
        s.default_poll_interval = self.default_poll_interval.clamp(1, 60);
        s.r2_sync_interval_sec = self.r2_sync_interval_sec.clamp(5, 300);
        s.r2_max_backup_age_sec = self.r2_max_backup_age_sec.clamp(60, 86400);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppReleaseRuntimeConfig {
    pub min_app_version: String,
    pub latest_app_version: String,
    pub release_url: String,
}

impl AppReleaseRuntimeConfig {
    pub fn from_settings(s: &Settings) -> Self {
        Self {
            min_app_version: s.min_app_version.clone(),
            latest_app_version: s.latest_app_version.clone(),
            release_url: s.app_release_url.clone(),
        }
    }

    pub fn apply_to(&self, s: &mut Settings) {
        if !self.min_app_version.trim().is_empty() {
            s.min_app_version = self.min_app_version.trim().to_string();
        }
        if !self.latest_app_version.trim().is_empty() {
            s.latest_app_version = self.latest_app_version.trim().to_string();
        }
        if !self.release_url.trim().is_empty() {
            s.app_release_url = self.release_url.trim().to_string();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BootMode {
    Ready,
    SetupRequired,
}

#[derive(Clone, Debug, Default)]
pub struct HydrationReport {
    pub boot_mode: Option<BootMode>,
    pub mutated: bool,
    pub enrollment_required: bool,
    pub pairing_code: Option<String>,
    pub pairing_expires_at: Option<DateTime<Utc>>,
    pub seeded_keys: Vec<String>,
}

pub async fn upsert_pretty_config(
    pool: &SqlitePool,
    key: &str,
    value: &impl Serialize,
    is_secret: bool,
    updated_by: &str,
) -> Result<(), AppError> {
    let value_json = serde_json::to_string_pretty(value)
        .map_err(|e| AppError::Internal(format!("序列化配置失败: {e}")))?;
    let now_str = Utc::now().to_rfc3339();
    sqlx::query(
        r#"
        INSERT INTO runtime_configs (key, value_json, is_secret, version, updated_by, updated_at)
        VALUES (?1, ?2, ?3, 1, ?4, ?5)
        ON CONFLICT(key) DO UPDATE SET
            value_json = excluded.value_json,
            is_secret = excluded.is_secret,
            version = runtime_configs.version + 1,
            updated_by = excluded.updated_by,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(key)
    .bind(&value_json)
    .bind(if is_secret { 1i64 } else { 0i64 })
    .bind(updated_by)
    .bind(&now_str)
    .execute(pool)
    .await?;
    Ok(())
}

async fn upsert_pretty_config_tx(
    tx: &mut Transaction<'_, Sqlite>,
    key: &str,
    value: &impl Serialize,
    is_secret: bool,
    updated_by: &str,
) -> Result<(), String> {
    let value_json =
        serde_json::to_string_pretty(value).map_err(|e| format!("serialize {key} failed: {e}"))?;
    let now_str = Utc::now().to_rfc3339();
    sqlx::query(
        r#"
        INSERT INTO runtime_configs (key, value_json, is_secret, version, updated_by, updated_at)
        VALUES (?1, ?2, ?3, 1, ?4, ?5)
        ON CONFLICT(key) DO UPDATE SET
            value_json = excluded.value_json,
            is_secret = excluded.is_secret,
            version = runtime_configs.version + 1,
            updated_by = excluded.updated_by,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(key)
    .bind(&value_json)
    .bind(if is_secret { 1i64 } else { 0i64 })
    .bind(updated_by)
    .bind(&now_str)
    .execute(&mut **tx)
    .await
    .map_err(|e| format!("upsert {key} failed: {e}"))?;
    Ok(())
}

fn derive_setup_code(settings: &Settings) -> String {
    if settings.r2_enabled() {
        let mut mac = HmacSha256::new_from_slice(settings.r2_secret_access_key.as_bytes())
            .expect("HMAC accepts any key");
        mac.update(b"okx-sentinel-setup-pin-v1");
        let digest = mac.finalize().into_bytes();
        return hex::encode_upper(&digest[..4]);
    }
    generate_pairing_code()
}

pub struct ConfigStore {
    settings: RwLock<Arc<Settings>>,
    master_key: Option<Arc<MasterKey>>,
    trusted_device: RwLock<Option<TrustedDeviceConfig>>,
    enrollment_required: RwLock<bool>,
    boot_mode: RwLock<BootMode>,
    pairing_window: RwLock<Option<PairingWindowState>>,
    global_pause: RwLock<GlobalPauseState>,
    default_quotas: RwLock<DefaultQuotasConfig>,
    reload_tx: watch::Sender<u64>,
}

impl ConfigStore {
    pub fn from_settings(settings: Settings) -> Self {
        let master_key = settings
            .master_encryption_key
            .as_deref()
            .and_then(|raw| MasterKey::parse(raw).ok())
            .map(Arc::new);
        let (reload_tx, _rx) = watch::channel(0u64);
        Self {
            settings: RwLock::new(Arc::new(settings)),
            master_key,
            trusted_device: RwLock::new(None),
            enrollment_required: RwLock::new(false),
            boot_mode: RwLock::new(BootMode::Ready),
            pairing_window: RwLock::new(None),
            global_pause: RwLock::new(GlobalPauseState::default()),
            default_quotas: RwLock::new(DefaultQuotasConfig::default()),
            reload_tx,
        }
    }

    pub fn global_pause(&self) -> GlobalPauseState {
        self.global_pause
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_global_pause(&self, state: GlobalPauseState) {
        *self.global_pause.write().unwrap_or_else(|e| e.into_inner()) = state;
    }

    pub fn default_quotas(&self) -> DefaultQuotasConfig {
        self.default_quotas
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_default_quotas(&self, quotas: DefaultQuotasConfig) {
        *self
            .default_quotas
            .write()
            .unwrap_or_else(|e| e.into_inner()) = quotas;
    }

    pub fn master_key(&self) -> Option<Arc<MasterKey>> {
        self.master_key.clone()
    }

    fn decrypt_secret_field(&self, aad_key: &str, value: &str) -> Result<String, String> {
        if !MasterKey::is_encrypted(value) {
            return Ok(value.to_string());
        }
        let mk = self
            .master_key
            .as_ref()
            .ok_or_else(|| "MASTER_ENCRYPTION_KEY missing while decrypting config secret".to_string())?;
        mk.decrypt_or_legacy_plaintext("owner", aad_key, value)
    }

    fn decrypt_okx_config(&self, mut cfg: ExchangeOkxConfig) -> Result<ExchangeOkxConfig, String> {
        cfg.api_key = self.decrypt_secret_field(KEY_EXCHANGE_OKX, &cfg.api_key)?;
        cfg.secret_key = self.decrypt_secret_field(KEY_EXCHANGE_OKX, &cfg.secret_key)?;
        cfg.passphrase = self.decrypt_secret_field(KEY_EXCHANGE_OKX, &cfg.passphrase)?;
        Ok(cfg)
    }

    fn decrypt_binance_config(
        &self,
        mut cfg: ExchangeBinanceConfig,
    ) -> Result<ExchangeBinanceConfig, String> {
        cfg.api_key = self.decrypt_secret_field(KEY_EXCHANGE_BINANCE, &cfg.api_key)?;
        cfg.secret_key = self.decrypt_secret_field(KEY_EXCHANGE_BINANCE, &cfg.secret_key)?;
        Ok(cfg)
    }

    fn decrypt_hyperliquid_config(
        &self,
        mut cfg: ExchangeHyperliquidConfig,
    ) -> Result<ExchangeHyperliquidConfig, String> {
        cfg.private_key = self.decrypt_secret_field(KEY_EXCHANGE_HYPERLIQUID, &cfg.private_key)?;
        Ok(cfg)
    }

    pub fn snapshot(&self) -> Arc<Settings> {
        self.settings
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.reload_tx.subscribe()
    }

    pub fn generation(&self) -> u64 {
        *self.reload_tx.borrow()
    }

    pub fn notify_reload(&self) {
        let next = self.generation().wrapping_add(1);
        let _ = self.reload_tx.send(next);
    }

    pub fn boot_mode(&self) -> BootMode {
        *self.boot_mode.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_boot_mode(&self, mode: BootMode) {
        *self.boot_mode.write().unwrap_or_else(|e| e.into_inner()) = mode;
    }

    pub fn trusted_device(&self) -> Option<TrustedDeviceConfig> {
        self.trusted_device
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_trusted_device(&self, dev: Option<TrustedDeviceConfig>) {
        *self
            .trusted_device
            .write()
            .unwrap_or_else(|e| e.into_inner()) = dev;
    }

    pub fn enrollment_required(&self) -> bool {
        *self
            .enrollment_required
            .read()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_enrollment_required(&self, val: bool) {
        *self
            .enrollment_required
            .write()
            .unwrap_or_else(|e| e.into_inner()) = val;
    }

    pub fn pairing_mode_env_active(&self) -> bool {
        self.snapshot().pairing_mode
    }

    pub fn active_pairing_window(&self) -> Option<PairingWindowState> {
        let mut guard = self
            .pairing_window
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(ref w) = *guard {
            if let Some(exp) = w.expires_at {
                if Utc::now() >= exp {
                    *guard = None;
                    return None;
                }
            }
            return Some(w.clone());
        }
        None
    }

    pub fn open_pairing_window(&self, window: PairingWindowState) {
        *self
            .pairing_window
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(window);
    }

    pub fn close_pairing_window(&self) {
        *self
            .pairing_window
            .write()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn apply_settings_snapshot(&self, next: Settings) {
        *self.settings.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(next);
        self.notify_reload();
    }

    async fn read_all_rows(pool: &SqlitePool) -> Result<HashMap<String, String>, String> {
        let rows = sqlx::query("SELECT key, value_json FROM runtime_configs")
            .fetch_all(pool)
            .await
            .map_err(|e| format!("Failed reading runtime_configs: {e}"))?;
        let mut map = HashMap::new();
        for r in rows {
            if let (Ok(k), Ok(v)) = (
                r.try_get::<String, _>("key"),
                r.try_get::<String, _>("value_json"),
            ) {
                map.insert(k, v);
            }
        }
        Ok(map)
    }

    async fn load_or_seed_non_auth_tx(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        rows: &HashMap<String, String>,
        next: &mut Settings,
        report: &mut HydrationReport,
    ) -> Result<(), String> {
        match rows.get(KEY_EXCHANGE_OKX) {
            Some(raw) => {
                let cfg: ExchangeOkxConfig = serde_json::from_str(raw)
                    .map_err(|e| format!("Invalid {KEY_EXCHANGE_OKX} JSON: {e}"))?;
                self.decrypt_okx_config(cfg)?.apply_to(next);
            }
            None => {
                let cfg = ExchangeOkxConfig::from_settings(next);
                upsert_pretty_config_tx(tx, KEY_EXCHANGE_OKX, &cfg, false, "seed").await?;
                report.mutated = true;
                report.seeded_keys.push(KEY_EXCHANGE_OKX.to_string());
            }
        }
        match rows.get(KEY_EXCHANGE_BINANCE) {
            Some(raw) => {
                let cfg: ExchangeBinanceConfig = serde_json::from_str(raw)
                    .map_err(|e| format!("Invalid {KEY_EXCHANGE_BINANCE} JSON: {e}"))?;
                self.decrypt_binance_config(cfg)?.apply_to(next);
            }
            None => {
                let cfg = ExchangeBinanceConfig::from_settings(next);
                upsert_pretty_config_tx(tx, KEY_EXCHANGE_BINANCE, &cfg, false, "seed").await?;
                report.mutated = true;
                report.seeded_keys.push(KEY_EXCHANGE_BINANCE.to_string());
            }
        }
        match rows.get(KEY_EXCHANGE_HYPERLIQUID) {
            Some(raw) => {
                let cfg: ExchangeHyperliquidConfig = serde_json::from_str(raw)
                    .map_err(|e| format!("Invalid {KEY_EXCHANGE_HYPERLIQUID} JSON: {e}"))?;
                self.decrypt_hyperliquid_config(cfg)?.apply_to(next);
            }
            None => {
                let cfg = ExchangeHyperliquidConfig::from_settings(next);
                upsert_pretty_config_tx(tx, KEY_EXCHANGE_HYPERLIQUID, &cfg, false, "seed").await?;
                report.mutated = true;
                report.seeded_keys.push(KEY_EXCHANGE_HYPERLIQUID.to_string());
            }
        }
        match rows.get(KEY_COPYTRADE_STRATEGY) {
            Some(raw) => {
                let cfg: CopyTradeStrategyConfig = serde_json::from_str(raw)
                    .map_err(|e| format!("Invalid {KEY_COPYTRADE_STRATEGY} JSON: {e}"))?;
                cfg.apply_to(next);
            }
            None => {
                let cfg = CopyTradeStrategyConfig::from_settings(next);
                upsert_pretty_config_tx(tx, KEY_COPYTRADE_STRATEGY, &cfg, false, "seed").await?;
                report.mutated = true;
                report.seeded_keys.push(KEY_COPYTRADE_STRATEGY.to_string());
            }
        }
        match rows.get(KEY_SECURITY_HTTP) {
            Some(raw) => {
                let cfg: SecurityHttpConfig = serde_json::from_str(raw)
                    .map_err(|e| format!("Invalid {KEY_SECURITY_HTTP} JSON: {e}"))?;
                cfg.apply_to(next);
            }
            None => {
                let cfg = SecurityHttpConfig::from_settings(next);
                upsert_pretty_config_tx(tx, KEY_SECURITY_HTTP, &cfg, false, "seed").await?;
                report.mutated = true;
                report.seeded_keys.push(KEY_SECURITY_HTTP.to_string());
            }
        }
        match rows.get(KEY_POLLING) {
            Some(raw) => {
                let cfg: PollingRuntimeConfig = serde_json::from_str(raw)
                    .map_err(|e| format!("Invalid {KEY_POLLING} JSON: {e}"))?;
                cfg.apply_to(next);
            }
            None => {
                let cfg = PollingRuntimeConfig::from_settings(next);
                upsert_pretty_config_tx(tx, KEY_POLLING, &cfg, false, "seed").await?;
                report.mutated = true;
                report.seeded_keys.push(KEY_POLLING.to_string());
            }
        }
        match rows.get(KEY_APP_RELEASE) {
            Some(raw) => {
                let cfg: AppReleaseRuntimeConfig = serde_json::from_str(raw)
                    .map_err(|e| format!("Invalid {KEY_APP_RELEASE} JSON: {e}"))?;
                cfg.apply_to(next);
            }
            None => {
                let cfg = AppReleaseRuntimeConfig::from_settings(next);
                upsert_pretty_config_tx(tx, KEY_APP_RELEASE, &cfg, false, "seed").await?;
                report.mutated = true;
                report.seeded_keys.push(KEY_APP_RELEASE.to_string());
            }
        }
        Ok(())
    }

    pub async fn reload_from_db(&self, pool: &SqlitePool) -> Result<(), String> {
        let rows = Self::read_all_rows(pool).await?;
        let mut next = (*self.snapshot()).clone();

        let trusted = rows
            .get(KEY_AUTH_TRUSTED_DEVICE)
            .and_then(|raw| serde_json::from_str::<TrustedDeviceConfig>(raw).ok());
        let enrollment = trusted.is_none() && rows.contains_key(KEY_AUTH_CREDENTIALS);
        self.set_trusted_device(trusted);
        self.set_enrollment_required(enrollment);

        if let Some(raw) = rows.get(KEY_EXCHANGE_OKX) {
            if let Ok(cfg) = serde_json::from_str::<ExchangeOkxConfig>(raw) {
                if let Ok(dec) = self.decrypt_okx_config(cfg) {
                    dec.apply_to(&mut next);
                }
            }
        }
        if let Some(raw) = rows.get(KEY_EXCHANGE_BINANCE) {
            if let Ok(cfg) = serde_json::from_str::<ExchangeBinanceConfig>(raw) {
                if let Ok(dec) = self.decrypt_binance_config(cfg) {
                    dec.apply_to(&mut next);
                }
            }
        }
        if let Some(raw) = rows.get(KEY_EXCHANGE_HYPERLIQUID) {
            if let Ok(cfg) = serde_json::from_str::<ExchangeHyperliquidConfig>(raw) {
                if let Ok(dec) = self.decrypt_hyperliquid_config(cfg) {
                    dec.apply_to(&mut next);
                }
            }
        }
        if let Some(raw) = rows.get(KEY_COPYTRADE_STRATEGY) {
            if let Ok(cfg) = serde_json::from_str::<CopyTradeStrategyConfig>(raw) {
                cfg.apply_to(&mut next);
            }
        }
        if let Some(raw) = rows.get(KEY_SECURITY_HTTP) {
            if let Ok(cfg) = serde_json::from_str::<SecurityHttpConfig>(raw) {
                cfg.apply_to(&mut next);
            }
        }
        if let Some(raw) = rows.get(KEY_POLLING) {
            if let Ok(cfg) = serde_json::from_str::<PollingRuntimeConfig>(raw) {
                cfg.apply_to(&mut next);
            }
        }
        if let Some(raw) = rows.get(KEY_APP_RELEASE) {
            if let Ok(cfg) = serde_json::from_str::<AppReleaseRuntimeConfig>(raw) {
                cfg.apply_to(&mut next);
            }
        }
        if let Some(raw) = rows.get(KEY_SYSTEM_GLOBAL_PAUSE) {
            if let Ok(gp) = serde_json::from_str::<GlobalPauseState>(raw) {
                self.set_global_pause(gp);
            }
        }
        if let Some(raw) = rows.get(KEY_SYSTEM_DEFAULT_QUOTAS) {
            if let Ok(dq) = serde_json::from_str::<DefaultQuotasConfig>(raw) {
                self.set_default_quotas(dq);
            }
        }

        self.apply_settings_snapshot(next);
        Ok(())
    }

    pub async fn hydrate_from_db(&self, pool: &SqlitePool) -> Result<HydrationReport, String> {
        let base = (*self.snapshot()).clone();
        let rows = Self::read_all_rows(pool).await?;
        let mut report = HydrationReport::default();

        // Case 1: Trusted Device already bound
        if let Some(raw_dev) = rows.get(KEY_AUTH_TRUSTED_DEVICE) {
            let dev: TrustedDeviceConfig = serde_json::from_str(raw_dev)
                .map_err(|e| format!("Invalid {KEY_AUTH_TRUSTED_DEVICE} JSON: {e}"))?;
            let mut next = base.clone();
            let mut tx = pool
                .begin()
                .await
                .map_err(|e| format!("Failed starting config hydrate txn: {e}"))?;

            let now_str = Utc::now().to_rfc3339();
            sqlx::query(
                r#"
                INSERT OR IGNORE INTO users (id, display_name, role, status, created_at, updated_at)
                VALUES (?1, 'Owner', 'owner', 'active', ?2, ?2)
                "#,
            )
            .bind(OWNER_USER_ID)
            .bind(&now_str)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("Failed ensuring owner user: {e}"))?;

            let dev_cnt: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM user_devices WHERE user_id = ?1 AND revoked_at IS NULL",
            )
            .bind(OWNER_USER_ID)
            .fetch_one(&mut *tx)
            .await
            .unwrap_or(0);
            if dev_cnt == 0 {
                let mut id_buf = [0u8; 8];
                let _ = getrandom::getrandom(&mut id_buf);
                let dev_row_id = format!("dev_{}", hex::encode(id_buf));
                sqlx::query(
                    r#"
                    INSERT OR IGNORE INTO user_devices (
                        id, user_id, public_key, fingerprint, device_id, device_name,
                        platform, app_version, bound_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                    "#,
                )
                .bind(&dev_row_id)
                .bind(OWNER_USER_ID)
                .bind(&dev.public_key)
                .bind(&dev.fingerprint)
                .bind(&dev.device_id)
                .bind(&dev.device_name)
                .bind(&dev.platform)
                .bind(&dev.app_version)
                .bind(&dev.bound_at)
                .execute(&mut *tx)
                .await
                .map_err(|e| format!("Failed seeding owner device into user_devices: {e}"))?;
            }

            if rows.contains_key(KEY_AUTH_CREDENTIALS) {
                sqlx::query("DELETE FROM runtime_configs WHERE key = ?1")
                    .bind(KEY_AUTH_CREDENTIALS)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| format!("Failed deleting legacy {KEY_AUTH_CREDENTIALS}: {e}"))?;
                report.mutated = true;
            }

            Self::apply_optional_platform_state(&rows, self);
            self.load_or_seed_non_auth_tx(&mut tx, &rows, &mut next, &mut report)
                .await?;
            tx.commit()
                .await
                .map_err(|e| format!("Failed committing config hydrate txn: {e}"))?;

            self.set_trusted_device(Some(dev));
            self.set_enrollment_required(false);
            self.set_boot_mode(BootMode::Ready);
            if base.pairing_mode {
                let now = Utc::now();
                let exp = now + Duration::minutes(PAIRING_WINDOW_MINUTES);
                let code = generate_pairing_code();
                self.open_pairing_window(PairingWindowState {
                    code: code.clone(),
                    opened_at: now,
                    expires_at: Some(exp),
                    is_bootstrap: false,
                });
                report.pairing_code = Some(code);
                report.pairing_expires_at = Some(exp);
            } else {
                self.close_pairing_window();
            }
            self.apply_settings_snapshot(next);
            report.boot_mode = Some(BootMode::Ready);
            return Ok(report);
        }

        // Case 2: Smooth upgrade from legacy password DB (auth.credentials exists, no trusted device yet)
        if rows.contains_key(KEY_AUTH_CREDENTIALS) {
            let mut next = base.clone();
            let mut tx = pool
                .begin()
                .await
                .map_err(|e| format!("Failed starting legacy hydrate txn: {e}"))?;
            self.load_or_seed_non_auth_tx(&mut tx, &rows, &mut next, &mut report)
                .await?;
            tx.commit()
                .await
                .map_err(|e| format!("Failed committing legacy hydrate txn: {e}"))?;

            self.set_trusted_device(None);
            self.set_enrollment_required(true);
            self.set_boot_mode(BootMode::Ready);
            if base.pairing_mode {
                let now = Utc::now();
                let exp = now + Duration::minutes(PAIRING_WINDOW_MINUTES);
                let code = generate_pairing_code();
                self.open_pairing_window(PairingWindowState {
                    code: code.clone(),
                    opened_at: now,
                    expires_at: Some(exp),
                    is_bootstrap: false,
                });
                report.pairing_code = Some(code);
                report.pairing_expires_at = Some(exp);
            } else {
                self.close_pairing_window();
            }
            self.apply_settings_snapshot(next);
            report.boot_mode = Some(BootMode::Ready);
            report.enrollment_required = true;
            return Ok(report);
        }

        // Case 3: Fresh uninitialized DB -> automatic bootstrap Pairing Window (fail-closed trading pause)
        let code = derive_setup_code(&base);
        let now = Utc::now();
        self.set_trusted_device(None);
        self.set_enrollment_required(false);
        self.set_boot_mode(BootMode::SetupRequired);
        self.open_pairing_window(PairingWindowState {
            code: code.clone(),
            opened_at: now,
            expires_at: None,
            is_bootstrap: true,
        });
        self.notify_reload();
        force_fail_closed_pause(pool, "等待首次设备配对").await;

        report.boot_mode = Some(BootMode::SetupRequired);
        report.pairing_code = Some(code);
        Ok(report)
    }

    fn apply_optional_platform_state(rows: &HashMap<String, String>, store: &ConfigStore) {
        if let Some(raw) = rows.get(KEY_SYSTEM_GLOBAL_PAUSE) {
            if let Ok(gp) = serde_json::from_str::<GlobalPauseState>(raw) {
                store.set_global_pause(gp);
            }
        }
        if let Some(raw) = rows.get(KEY_SYSTEM_DEFAULT_QUOTAS) {
            if let Ok(dq) = serde_json::from_str::<DefaultQuotasConfig>(raw) {
                store.set_default_quotas(dq);
            }
        }
    }

    pub async fn bind_trusted_device(
        &self,
        pool: &SqlitePool,
        dev: TrustedDeviceConfig,
        seed_defaults: bool,
    ) -> Result<(TrustedDeviceConfig, String), AppError> {
        let mut tx = pool.begin().await?;
        let dev_json = serde_json::to_string_pretty(&dev)
            .map_err(|e| AppError::Internal(format!("序列化受信任设备配置失败: {e}")))?;
        let now_str = Utc::now().to_rfc3339();

        sqlx::query(
            r#"
            INSERT OR IGNORE INTO users (id, display_name, role, status, created_at, updated_at)
            VALUES (?1, 'Owner', 'owner', 'active', ?2, ?2)
            "#,
        )
        .bind(OWNER_USER_ID)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "UPDATE user_devices SET revoked_at = ?1 WHERE user_id = ?2 AND revoked_at IS NULL",
        )
        .bind(&now_str)
        .bind(OWNER_USER_ID)
        .execute(&mut *tx)
        .await?;

        let mut id_buf = [0u8; 8];
        getrandom::getrandom(&mut id_buf).expect("OS RNG failure");
        let dev_row_id = format!("dev_{}", hex::encode(id_buf));
        let existing_dev_id: Option<String> = sqlx::query_scalar(
            "SELECT id FROM user_devices WHERE public_key = ?1 AND user_id = ?2 LIMIT 1",
        )
        .bind(&dev.public_key)
        .bind(OWNER_USER_ID)
        .fetch_optional(&mut *tx)
        .await?;
        let active_dev_id = if let Some(eid) = existing_dev_id {
            sqlx::query(
                r#"
                UPDATE user_devices
                SET device_id = ?1, device_name = ?2, platform = ?3, app_version = ?4,
                    bound_at = ?5, revoked_at = NULL
                WHERE id = ?6
                "#,
            )
            .bind(&dev.device_id)
            .bind(&dev.device_name)
            .bind(&dev.platform)
            .bind(&dev.app_version)
            .bind(&dev.bound_at)
            .bind(&eid)
            .execute(&mut *tx)
            .await?;
            eid
        } else {
            sqlx::query(
                r#"
                INSERT INTO user_devices (
                    id, user_id, public_key, fingerprint, device_id, device_name,
                    platform, app_version, bound_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                "#,
            )
            .bind(&dev_row_id)
            .bind(OWNER_USER_ID)
            .bind(&dev.public_key)
            .bind(&dev.fingerprint)
            .bind(&dev.device_id)
            .bind(&dev.device_name)
            .bind(&dev.platform)
            .bind(&dev.app_version)
            .bind(&dev.bound_at)
            .execute(&mut *tx)
            .await?;
            dev_row_id
        };

        sqlx::query(
            r#"
            INSERT INTO runtime_configs (key, value_json, is_secret, version, updated_by, updated_at)
            VALUES (?1, ?2, 0, 1, 'device_bind', ?3)
            ON CONFLICT(key) DO UPDATE SET
                value_json = excluded.value_json,
                is_secret = 0,
                version = runtime_configs.version + 1,
                updated_by = excluded.updated_by,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(KEY_AUTH_TRUSTED_DEVICE)
        .bind(&dev_json)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        sqlx::query("DELETE FROM runtime_configs WHERE key = ?1")
            .bind(KEY_AUTH_CREDENTIALS)
            .execute(&mut *tx)
            .await?;

        if seed_defaults {
            let snap = self.snapshot();
            let seed_items: Vec<(&str, String)> = vec![
                (
                    KEY_EXCHANGE_OKX,
                    serde_json::to_string_pretty(&ExchangeOkxConfig::from_settings(&snap))
                        .map_err(|e| AppError::Internal(e.to_string()))?,
                ),
                (
                    KEY_EXCHANGE_BINANCE,
                    serde_json::to_string_pretty(&ExchangeBinanceConfig::from_settings(&snap))
                        .map_err(|e| AppError::Internal(e.to_string()))?,
                ),
                (
                    KEY_EXCHANGE_HYPERLIQUID,
                    serde_json::to_string_pretty(&ExchangeHyperliquidConfig::from_settings(&snap))
                        .map_err(|e| AppError::Internal(e.to_string()))?,
                ),
                (
                    KEY_COPYTRADE_STRATEGY,
                    serde_json::to_string_pretty(&CopyTradeStrategyConfig::from_settings(&snap))
                        .map_err(|e| AppError::Internal(e.to_string()))?,
                ),
                (
                    KEY_SECURITY_HTTP,
                    serde_json::to_string_pretty(&SecurityHttpConfig::from_settings(&snap))
                        .map_err(|e| AppError::Internal(e.to_string()))?,
                ),
                (
                    KEY_POLLING,
                    serde_json::to_string_pretty(&PollingRuntimeConfig::from_settings(&snap))
                        .map_err(|e| AppError::Internal(e.to_string()))?,
                ),
                (
                    KEY_APP_RELEASE,
                    serde_json::to_string_pretty(&AppReleaseRuntimeConfig::from_settings(&snap))
                        .map_err(|e| AppError::Internal(e.to_string()))?,
                ),
            ];
            for (k, val_json) in seed_items {
                sqlx::query(
                    r#"
                    INSERT OR IGNORE INTO runtime_configs (key, value_json, is_secret, version, updated_by, updated_at)
                    VALUES (?1, ?2, 0, 1, 'pair_seed', ?3)
                    "#,
                )
                .bind(k)
                .bind(&val_json)
                .bind(&now_str)
                .execute(&mut *tx)
                .await?;
            }
        }

        // Scoped to Owner ONLY so PAIRING_MODE=1 recovery never disrupts Member sessions (ADR 0012).
        sqlx::query("DELETE FROM auth_sessions WHERE user_id = ?1")
            .bind(OWNER_USER_ID)
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;

        self.set_trusted_device(Some(dev.clone()));
        self.set_enrollment_required(false);
        self.set_boot_mode(BootMode::Ready);
        self.close_pairing_window();
        if let Err(err) = self.reload_from_db(pool).await {
            tracing::warn!(error = %err, "Failed reloading settings after binding trusted device");
        } else {
            self.notify_reload();
        }
        Ok((dev, active_dev_id))
    }

    pub async fn unbind_trusted_device(&self, pool: &SqlitePool) -> Result<String, AppError> {
        let now_str = Utc::now().to_rfc3339();
        let mut tx = pool.begin().await?;
        sqlx::query("DELETE FROM runtime_configs WHERE key IN (?1, ?2)")
            .bind(KEY_AUTH_TRUSTED_DEVICE)
            .bind(KEY_AUTH_CREDENTIALS)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE user_devices SET revoked_at = ?1 WHERE user_id = ?2 AND revoked_at IS NULL",
        )
        .bind(&now_str)
        .bind(OWNER_USER_ID)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM auth_sessions WHERE user_id = ?1")
            .bind(OWNER_USER_ID)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;

        let code = generate_pairing_code();
        self.set_trusted_device(None);
        self.set_enrollment_required(false);
        self.set_boot_mode(BootMode::SetupRequired);
        self.open_pairing_window(PairingWindowState {
            code: code.clone(),
            opened_at: Utc::now(),
            expires_at: None,
            is_bootstrap: true,
        });
        self.notify_reload();
        force_fail_closed_pause(pool, "已解除设备绑定，等待重新配对").await;
        tracing::warn!(
            pairing_code = %code,
            "TRUSTED DEVICE UNBOUND: enter this pairing_code on the CoinSent app to bind a new device. Trading is paused until pairing completes."
        );
        Ok(code)
    }
}
