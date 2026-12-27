use std::{
    collections::HashMap,
    num::NonZeroU32,
    sync::{Arc, RwLock},
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::Utc;
use hmac::{Hmac, Mac};
use ring::pbkdf2;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use sqlx::{Row, Sqlite, SqlitePool, Transaction};
use tokio::sync::watch;

use crate::{config::Settings, db::force_fail_closed_pause, error::AppError};

type HmacSha256 = Hmac<Sha256>;

pub const PBKDF2_ITERATIONS: u32 = 210_000;
const PBKDF2_MIN_ITERATIONS: u32 = 10_000;
const PBKDF2_MAX_ITERATIONS: u32 = 2_000_000;
const PBKDF2_SALT_LEN: usize = 16;
const PBKDF2_DK_LEN: usize = 32;

pub const KEY_AUTH_CREDENTIALS: &str = "auth.credentials";
pub const KEY_EXCHANGE_OKX: &str = "exchange.okx";
pub const KEY_EXCHANGE_BINANCE: &str = "exchange.binance";
pub const KEY_COPYTRADE_STRATEGY: &str = "copytrade.strategy";
pub const KEY_SECURITY_HTTP: &str = "security.http";
pub const KEY_POLLING: &str = "polling";
pub const KEY_APP_RELEASE: &str = "app_release";

pub fn hash_password(plain: &str) -> Result<String, String> {
    let trimmed = plain.trim();
    if trimmed.is_empty() {
        return Err("Password cannot be empty".to_string());
    }
    let mut salt = [0u8; PBKDF2_SALT_LEN];
    getrandom::getrandom(&mut salt).map_err(|e| format!("OS RNG failure: {e}"))?;
    let mut dk = [0u8; PBKDF2_DK_LEN];
    let iters = NonZeroU32::new(PBKDF2_ITERATIONS).expect("non-zero iterations");
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        iters,
        &salt,
        trimmed.as_bytes(),
        &mut dk,
    );
    Ok(format!(
        "pbkdf2-sha256${PBKDF2_ITERATIONS}${}${}",
        URL_SAFE_NO_PAD.encode(salt),
        URL_SAFE_NO_PAD.encode(dk)
    ))
}

pub fn verify_password(plain: &str, encoded: &str) -> bool {
    let trimmed = plain.trim();
    if trimmed.is_empty() || encoded.trim().is_empty() {
        return false;
    }
    let parts: Vec<&str> = encoded.trim().split('$').collect();
    if parts.len() != 4 || parts[0] != "pbkdf2-sha256" {
        return false;
    }
    let Ok(iters_raw) = parts[1].parse::<u32>() else {
        return false;
    };
    if !(PBKDF2_MIN_ITERATIONS..=PBKDF2_MAX_ITERATIONS).contains(&iters_raw) {
        return false;
    }
    let Some(iters) = NonZeroU32::new(iters_raw) else {
        return false;
    };
    let Ok(salt) = URL_SAFE_NO_PAD.decode(parts[2]) else {
        return false;
    };
    let Ok(expected) = URL_SAFE_NO_PAD.decode(parts[3]) else {
        return false;
    };
    if salt.is_empty() || expected.is_empty() {
        return false;
    }
    pbkdf2::verify(
        pbkdf2::PBKDF2_HMAC_SHA256,
        iters,
        &salt,
        trimmed.as_bytes(),
        &expected,
    )
    .is_ok()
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
pub struct AuthCredentialsConfig {
    #[serde(default)]
    pub admin_password_hash: String,
    #[serde(default)]
    pub viewer_password_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_password_plain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewer_password_plain: Option<String>,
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
    #[serde(default = "default_slippage")]
    pub max_slippage_pct: f64,
    #[serde(default = "default_open_age")]
    pub max_open_age_sec: i64,
    #[serde(default = "default_add_mult")]
    pub max_add_multiplier: f64,
    #[serde(default = "default_drift")]
    pub avg_px_drift_warn_pct: f64,
    #[serde(default)]
    pub symbol_leverage_caps: HashMap<String, i64>,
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
}

fn default_mult() -> f64 {
    10.0
}
fn default_margin_type() -> String {
    "CROSSED".to_string()
}
fn default_slippage() -> f64 {
    0.015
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

impl CopyTradeStrategyConfig {
    pub fn from_settings(s: &Settings) -> Self {
        Self {
            enabled: s.binance_copy_trade_enabled,
            target_trader_codes: s.binance_target_trader_codes.clone(),
            notional_multiplier: s.binance_notional_multiplier,
            margin_type: s.binance_margin_type.clone(),
            max_slippage_pct: s.binance_max_slippage_pct,
            max_open_age_sec: s.binance_max_open_age_sec,
            max_add_multiplier: s.binance_max_add_multiplier,
            avg_px_drift_warn_pct: s.binance_avg_px_drift_warn_pct,
            symbol_leverage_caps: s.binance_symbol_leverage_caps.clone(),
            unfavorable_half_ratio: s.copy_unfavorable_half_ratio,
            limit_time_in_force: s.copy_limit_time_in_force.clone(),
            limit_max_wait_sec: s.copy_limit_max_wait_sec,
            limit_move_price_ticks: s.copy_limit_move_price_ticks,
            limit_expire_fallback_market: s.copy_limit_expire_fallback_market,
            limit_poll_interval_sec: s.copy_limit_poll_interval_sec,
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
            max_slippage_pct: self.max_slippage_pct.clamp(0.0005, 0.5),
            max_open_age_sec: self.max_open_age_sec.clamp(5, 3600),
            max_add_multiplier: self.max_add_multiplier.max(1.0),
            avg_px_drift_warn_pct: self.avg_px_drift_warn_pct.clamp(0.001, 0.5),
            symbol_leverage_caps: caps,
            unfavorable_half_ratio: self.unfavorable_half_ratio.clamp(0.05, 0.95),
            limit_time_in_force: tif,
            limit_max_wait_sec: self.limit_max_wait_sec.max(30),
            limit_move_price_ticks: self.limit_move_price_ticks.max(0),
            limit_expire_fallback_market: self.limit_expire_fallback_market,
            limit_poll_interval_sec: self.limit_poll_interval_sec.clamp(2, 60),
        }
    }

    pub fn apply_to(&self, s: &mut Settings) {
        let n = self.normalized();
        s.binance_copy_trade_enabled = n.enabled;
        s.binance_target_trader_codes = n.target_trader_codes;
        s.binance_notional_multiplier = n.notional_multiplier;
        s.binance_margin_type = n.margin_type;
        s.binance_max_slippage_pct = n.max_slippage_pct;
        s.binance_max_open_age_sec = n.max_open_age_sec;
        s.binance_max_add_multiplier = n.max_add_multiplier;
        s.binance_avg_px_drift_warn_pct = n.avg_px_drift_warn_pct;
        s.binance_symbol_leverage_caps = n.symbol_leverage_caps;
        s.copy_unfavorable_half_ratio = n.unfavorable_half_ratio;
        s.copy_limit_time_in_force = n.limit_time_in_force;
        s.copy_limit_max_wait_sec = n.limit_max_wait_sec;
        s.copy_limit_move_price_ticks = n.limit_move_price_ticks;
        s.copy_limit_expire_fallback_market = n.limit_expire_fallback_market;
        s.copy_limit_poll_interval_sec = n.limit_poll_interval_sec;
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SecurityHttpConfig {
    #[serde(default)]
    pub allowed_origins: Vec<String>,
    #[serde(default)]
    pub cookie_secure: bool,
    #[serde(default = "default_session_ttl_days")]
    pub session_ttl_days: i64,
}

fn default_session_ttl_days() -> i64 {
    7
}

impl SecurityHttpConfig {
    pub fn from_settings(s: &Settings) -> Self {
        Self {
            allowed_origins: s.allowed_origins.clone(),
            cookie_secure: s.cookie_secure,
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
        s.cookie_secure = self.cookie_secure;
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
    pub migrated_from_env: bool,
    pub mutated: bool,
    pub password_reset_applied: bool,
    pub setup_code: Option<String>,
    pub seeded_keys: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct BootstrapInput {
    pub setup_code: String,
    pub admin_password: String,
    pub viewer_password: Option<String>,
    pub okx_api_key: Option<String>,
    pub okx_secret_key: Option<String>,
    pub okx_passphrase: Option<String>,
    pub binance_api_key: Option<String>,
    pub binance_secret_key: Option<String>,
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
    let mut buf = [0u8; 4];
    getrandom::getrandom(&mut buf).expect("OS RNG failure");
    hex::encode_upper(buf)
}

pub struct ConfigStore {
    settings: RwLock<Arc<Settings>>,
    auth: RwLock<Option<AuthCredentialsConfig>>,
    boot_mode: RwLock<BootMode>,
    setup_code: RwLock<Option<String>>,
    reload_tx: watch::Sender<u64>,
}

impl ConfigStore {
    pub fn from_settings(settings: Settings) -> Self {
        let (reload_tx, _rx) = watch::channel(0u64);
        Self {
            settings: RwLock::new(Arc::new(settings)),
            auth: RwLock::new(None),
            boot_mode: RwLock::new(BootMode::Ready),
            setup_code: RwLock::new(None),
            reload_tx,
        }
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

    pub fn setup_code(&self) -> Option<String> {
        self.setup_code
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn has_admin_password(&self) -> bool {
        let auth_guard = self.auth.read().unwrap_or_else(|e| e.into_inner());
        if let Some(ref creds) = *auth_guard {
            !creds.admin_password_hash.trim().is_empty()
        } else {
            !self.snapshot().admin_password.trim().is_empty()
        }
    }

    pub fn has_viewer_password(&self) -> bool {
        let auth_guard = self.auth.read().unwrap_or_else(|e| e.into_inner());
        if let Some(ref creds) = *auth_guard {
            !creds.viewer_password_hash.trim().is_empty()
        } else {
            !self.snapshot().viewer_password.trim().is_empty()
        }
    }

    pub fn verify_login_password(&self, candidate: &str) -> Option<(&'static str, &'static str)> {
        if self.boot_mode() != BootMode::Ready {
            return None;
        }
        let trimmed = candidate.trim();
        if trimmed.is_empty() {
            return None;
        }
        let auth_opt = self
            .auth
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(creds) = auth_opt {
            if !creds.admin_password_hash.is_empty()
                && verify_password(trimmed, &creds.admin_password_hash)
            {
                return Some(("admin", "admin"));
            }
            if !creds.viewer_password_hash.is_empty()
                && verify_password(trimmed, &creds.viewer_password_hash)
            {
                return Some(("viewer", "viewer"));
            }
            return None;
        }

        // Fallback for direct unit tests using AppState::build without DB hydration
        let snap = self.snapshot();
        if !snap.admin_password.trim().is_empty()
            && constant_time_eq(trimmed, snap.admin_password.trim())
        {
            return Some(("admin", "admin"));
        }
        if !snap.viewer_password.trim().is_empty()
            && constant_time_eq(trimmed, snap.viewer_password.trim())
        {
            return Some(("viewer", "viewer"));
        }
        None
    }

    pub fn apply_settings_snapshot(&self, next: Settings) {
        *self.settings.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(next);
        self.notify_reload();
    }

    pub fn auth_credentials(&self) -> Option<AuthCredentialsConfig> {
        self.auth
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_auth_credentials(&self, creds: AuthCredentialsConfig) {
        *self.auth.write().unwrap_or_else(|e| e.into_inner()) = Some(creds);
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

    pub async fn reload_from_db(&self, pool: &SqlitePool) -> Result<(), String> {
        let rows = Self::read_all_rows(pool).await?;
        let mut next = (*self.snapshot()).clone();

        if let Some(raw) = rows.get(KEY_AUTH_CREDENTIALS) {
            if let Ok(creds) = serde_json::from_str::<AuthCredentialsConfig>(raw) {
                self.set_auth_credentials(creds);
            }
        }
        if let Some(raw) = rows.get(KEY_EXCHANGE_OKX) {
            if let Ok(cfg) = serde_json::from_str::<ExchangeOkxConfig>(raw) {
                cfg.apply_to(&mut next);
            }
        }
        if let Some(raw) = rows.get(KEY_EXCHANGE_BINANCE) {
            if let Ok(cfg) = serde_json::from_str::<ExchangeBinanceConfig>(raw) {
                cfg.apply_to(&mut next);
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

        self.apply_settings_snapshot(next);
        Ok(())
    }

    pub async fn hydrate_from_db(&self, pool: &SqlitePool) -> Result<HydrationReport, String> {
        let base = (*self.snapshot()).clone();
        let rows = Self::read_all_rows(pool).await?;
        let mut report = HydrationReport::default();

        if let Some(raw_auth) = rows.get(KEY_AUTH_CREDENTIALS) {
            let mut creds: AuthCredentialsConfig = serde_json::from_str(raw_auth)
                .map_err(|e| format!("Invalid {KEY_AUTH_CREDENTIALS} JSON: {e}"))?;
            let mut auth_dirty = false;

            if let Some(plain) = creds.admin_password_plain.take() {
                let trimmed = plain.trim();
                if !trimmed.is_empty() {
                    creds.admin_password_hash = hash_password(trimmed)?;
                    auth_dirty = true;
                    report.password_reset_applied = true;
                    tracing::info!("Hashed SQL-provided admin_password_plain and stripped plaintext field");
                }
            }
            if let Some(plain) = creds.viewer_password_plain.take() {
                let trimmed = plain.trim();
                if !trimmed.is_empty() {
                    creds.viewer_password_hash = hash_password(trimmed)?;
                    auth_dirty = true;
                }
            }
            if let Some(ref reset_pwd) = base.env_reset_admin_password {
                creds.admin_password_hash = hash_password(reset_pwd)?;
                auth_dirty = true;
                report.password_reset_applied = true;
                tracing::info!("Applied RESET_ADMIN_PASSWORD override into runtime_configs");
            }

            let mut tx = pool
                .begin()
                .await
                .map_err(|e| format!("Failed starting config hydrate txn: {e}"))?;

            if auth_dirty {
                upsert_pretty_config_tx(&mut tx, KEY_AUTH_CREDENTIALS, &creds, true, "system")
                    .await?;
                report.mutated = true;
            }

            let mut next = base.clone();

            // Merge or seed each runtime config key
            match rows.get(KEY_EXCHANGE_OKX) {
                Some(raw) => {
                    let cfg: ExchangeOkxConfig = serde_json::from_str(raw)
                        .map_err(|e| format!("Invalid {KEY_EXCHANGE_OKX} JSON: {e}"))?;
                    cfg.apply_to(&mut next);
                }
                None => {
                    let cfg = ExchangeOkxConfig::from_settings(&next);
                    upsert_pretty_config_tx(&mut tx, KEY_EXCHANGE_OKX, &cfg, false, "seed").await?;
                    report.mutated = true;
                    report.seeded_keys.push(KEY_EXCHANGE_OKX.to_string());
                }
            }
            match rows.get(KEY_EXCHANGE_BINANCE) {
                Some(raw) => {
                    let cfg: ExchangeBinanceConfig = serde_json::from_str(raw)
                        .map_err(|e| format!("Invalid {KEY_EXCHANGE_BINANCE} JSON: {e}"))?;
                    cfg.apply_to(&mut next);
                }
                None => {
                    let cfg = ExchangeBinanceConfig::from_settings(&next);
                    upsert_pretty_config_tx(&mut tx, KEY_EXCHANGE_BINANCE, &cfg, false, "seed")
                        .await?;
                    report.mutated = true;
                    report.seeded_keys.push(KEY_EXCHANGE_BINANCE.to_string());
                }
            }
            match rows.get(KEY_COPYTRADE_STRATEGY) {
                Some(raw) => {
                    let cfg: CopyTradeStrategyConfig = serde_json::from_str(raw)
                        .map_err(|e| format!("Invalid {KEY_COPYTRADE_STRATEGY} JSON: {e}"))?;
                    cfg.apply_to(&mut next);
                }
                None => {
                    let cfg = CopyTradeStrategyConfig::from_settings(&next);
                    upsert_pretty_config_tx(&mut tx, KEY_COPYTRADE_STRATEGY, &cfg, false, "seed")
                        .await?;
                    report.mutated = true;
                    report.seeded_keys.push(KEY_COPYTRADE_STRATEGY.to_string());
                }
            }
            match rows.get(KEY_SECURITY_HTTP) {
                Some(raw) => {
                    let cfg: SecurityHttpConfig = serde_json::from_str(raw)
                        .map_err(|e| format!("Invalid {KEY_SECURITY_HTTP} JSON: {e}"))?;
                    cfg.apply_to(&mut next);
                }
                None => {
                    let cfg = SecurityHttpConfig::from_settings(&next);
                    upsert_pretty_config_tx(&mut tx, KEY_SECURITY_HTTP, &cfg, false, "seed").await?;
                    report.mutated = true;
                    report.seeded_keys.push(KEY_SECURITY_HTTP.to_string());
                }
            }
            match rows.get(KEY_POLLING) {
                Some(raw) => {
                    let cfg: PollingRuntimeConfig = serde_json::from_str(raw)
                        .map_err(|e| format!("Invalid {KEY_POLLING} JSON: {e}"))?;
                    cfg.apply_to(&mut next);
                }
                None => {
                    let cfg = PollingRuntimeConfig::from_settings(&next);
                    upsert_pretty_config_tx(&mut tx, KEY_POLLING, &cfg, false, "seed").await?;
                    report.mutated = true;
                    report.seeded_keys.push(KEY_POLLING.to_string());
                }
            }
            match rows.get(KEY_APP_RELEASE) {
                Some(raw) => {
                    let cfg: AppReleaseRuntimeConfig = serde_json::from_str(raw)
                        .map_err(|e| format!("Invalid {KEY_APP_RELEASE} JSON: {e}"))?;
                    cfg.apply_to(&mut next);
                }
                None => {
                    let cfg = AppReleaseRuntimeConfig::from_settings(&next);
                    upsert_pretty_config_tx(&mut tx, KEY_APP_RELEASE, &cfg, false, "seed").await?;
                    report.mutated = true;
                    report.seeded_keys.push(KEY_APP_RELEASE.to_string());
                }
            }

            tx.commit()
                .await
                .map_err(|e| format!("Failed committing config hydrate txn: {e}"))?;

            self.set_auth_credentials(creds);
            *self.boot_mode.write().unwrap_or_else(|e| e.into_inner()) = BootMode::Ready;
            *self.setup_code.write().unwrap_or_else(|e| e.into_inner()) = None;
            self.apply_settings_snapshot(next);
            report.boot_mode = Some(BootMode::Ready);
            return Ok(report);
        }

        // Case B: auth.credentials not yet in DB -> check legacy env auto-migration
        let is_prod = base.app_env.eq_ignore_ascii_case("production");
        let has_valid_env_pwd = if is_prod {
            base.env_admin_password_explicit && base.admin_password != "okx2026admin"
        } else {
            !base.admin_password.trim().is_empty()
        };

        if has_valid_env_pwd || base.env_reset_admin_password.is_some() {
            let admin_plain = base
                .env_reset_admin_password
                .as_deref()
                .unwrap_or(base.admin_password.as_str());
            let admin_hash = hash_password(admin_plain)?;
            let viewer_hash = if !base.viewer_password.trim().is_empty() {
                hash_password(&base.viewer_password)?
            } else {
                String::new()
            };
            let creds = AuthCredentialsConfig {
                admin_password_hash: admin_hash,
                viewer_password_hash: viewer_hash,
                admin_password_plain: None,
                viewer_password_plain: None,
            };

            let mut next = base.clone();
            let mut tx = pool
                .begin()
                .await
                .map_err(|e| format!("Failed starting env migration txn: {e}"))?;

            upsert_pretty_config_tx(&mut tx, KEY_AUTH_CREDENTIALS, &creds, true, "env_migration")
                .await?;

            // Preserve any existing partial rows (e.g. polling/app_release saved in earlier version)
            let okx_cfg = rows
                .get(KEY_EXCHANGE_OKX)
                .and_then(|r| serde_json::from_str::<ExchangeOkxConfig>(r).ok())
                .unwrap_or_else(|| ExchangeOkxConfig::from_settings(&next));
            okx_cfg.apply_to(&mut next);
            upsert_pretty_config_tx(&mut tx, KEY_EXCHANGE_OKX, &okx_cfg, false, "env_migration")
                .await?;

            let binance_cfg = rows
                .get(KEY_EXCHANGE_BINANCE)
                .and_then(|r| serde_json::from_str::<ExchangeBinanceConfig>(r).ok())
                .unwrap_or_else(|| ExchangeBinanceConfig::from_settings(&next));
            binance_cfg.apply_to(&mut next);
            upsert_pretty_config_tx(
                &mut tx,
                KEY_EXCHANGE_BINANCE,
                &binance_cfg,
                false,
                "env_migration",
            )
            .await?;

            let copy_cfg = rows
                .get(KEY_COPYTRADE_STRATEGY)
                .and_then(|r| serde_json::from_str::<CopyTradeStrategyConfig>(r).ok())
                .unwrap_or_else(|| CopyTradeStrategyConfig::from_settings(&next));
            copy_cfg.apply_to(&mut next);
            upsert_pretty_config_tx(
                &mut tx,
                KEY_COPYTRADE_STRATEGY,
                &copy_cfg,
                false,
                "env_migration",
            )
            .await?;

            let sec_cfg = rows
                .get(KEY_SECURITY_HTTP)
                .and_then(|r| serde_json::from_str::<SecurityHttpConfig>(r).ok())
                .unwrap_or_else(|| SecurityHttpConfig::from_settings(&next));
            sec_cfg.apply_to(&mut next);
            upsert_pretty_config_tx(&mut tx, KEY_SECURITY_HTTP, &sec_cfg, false, "env_migration")
                .await?;

            let poll_cfg = rows
                .get(KEY_POLLING)
                .and_then(|r| serde_json::from_str::<PollingRuntimeConfig>(r).ok())
                .unwrap_or_else(|| PollingRuntimeConfig::from_settings(&next));
            poll_cfg.apply_to(&mut next);
            upsert_pretty_config_tx(&mut tx, KEY_POLLING, &poll_cfg, false, "env_migration").await?;

            let rel_cfg = rows
                .get(KEY_APP_RELEASE)
                .and_then(|r| serde_json::from_str::<AppReleaseRuntimeConfig>(r).ok())
                .unwrap_or_else(|| AppReleaseRuntimeConfig::from_settings(&next));
            rel_cfg.apply_to(&mut next);
            upsert_pretty_config_tx(&mut tx, KEY_APP_RELEASE, &rel_cfg, false, "env_migration")
                .await?;

            tx.commit()
                .await
                .map_err(|e| format!("Failed committing env migration txn: {e}"))?;

            self.set_auth_credentials(creds);
            *self.boot_mode.write().unwrap_or_else(|e| e.into_inner()) = BootMode::Ready;
            *self.setup_code.write().unwrap_or_else(|e| e.into_inner()) = None;
            self.apply_settings_snapshot(next);

            report.boot_mode = Some(BootMode::Ready);
            report.migrated_from_env = true;
            report.mutated = true;
            return Ok(report);
        }

        // Subcase B2: Fresh uninitialized DB in production with no legacy ADMIN_PASSWORD
        let code = derive_setup_code(&base);
        *self.boot_mode.write().unwrap_or_else(|e| e.into_inner()) = BootMode::SetupRequired;
        *self.setup_code.write().unwrap_or_else(|e| e.into_inner()) = Some(code.clone());
        self.notify_reload();
        force_fail_closed_pause(pool, "等待首次初始化配置").await;

        report.boot_mode = Some(BootMode::SetupRequired);
        report.setup_code = Some(code);
        Ok(report)
    }

    pub async fn complete_bootstrap(
        &self,
        pool: &SqlitePool,
        input: BootstrapInput,
    ) -> Result<(), AppError> {
        if self.boot_mode() != BootMode::SetupRequired {
            return Err(AppError::conflict("系统已完成初始化，请直接登录"));
        }
        let expected_code = self
            .setup_code()
            .ok_or_else(|| AppError::conflict("系统当前不处于待初始化状态"))?;
        let provided_code = input.setup_code.trim().to_ascii_uppercase();
        if !constant_time_eq(&provided_code, &expected_code.to_ascii_uppercase()) {
            return Err(AppError::unauthorized(40102, "初始化校验码错误"));
        }

        let admin_pwd = input.admin_password.trim();
        if admin_pwd.len() < 8 {
            return Err(AppError::bad_request(42200, "管理员密码长度至少为 8 位"));
        }
        let admin_hash =
            hash_password(admin_pwd).map_err(|e| AppError::Internal(format!("哈希密码失败: {e}")))?;
        let viewer_hash = match input.viewer_password.as_deref().map(str::trim) {
            Some(vp) if !vp.is_empty() => {
                if vp.len() < 6 {
                    return Err(AppError::bad_request(42200, "只读密码长度至少为 6 位"));
                }
                hash_password(vp).map_err(|e| AppError::Internal(format!("哈希密码失败: {e}")))?
            }
            _ => String::new(),
        };

        let creds = AuthCredentialsConfig {
            admin_password_hash: admin_hash,
            viewer_password_hash: viewer_hash,
            admin_password_plain: None,
            viewer_password_plain: None,
        };

        let mut next = (*self.snapshot()).clone();
        if let Some(v) = input.okx_api_key.as_deref().map(str::trim) {
            if !v.is_empty() {
                next.okx_api_key = v.to_string();
            }
        }
        if let Some(v) = input.okx_secret_key.as_deref().map(str::trim) {
            if !v.is_empty() {
                next.okx_secret_key = v.to_string();
            }
        }
        if let Some(v) = input.okx_passphrase.as_deref().map(str::trim) {
            if !v.is_empty() {
                next.okx_passphrase = v.to_string();
            }
        }
        if let Some(v) = input.binance_api_key.as_deref().map(str::trim) {
            if !v.is_empty() {
                next.binance_api_key = v.to_string();
            }
        }
        if let Some(v) = input.binance_secret_key.as_deref().map(str::trim) {
            if !v.is_empty() {
                next.binance_secret_key = v.to_string();
            }
        }

        let auth_json = serde_json::to_string_pretty(&creds)
            .map_err(|e| AppError::Internal(format!("序列化配置失败: {e}")))?;
        let now_str = Utc::now().to_rfc3339();

        let mut tx = pool.begin().await?;
        let inserted = sqlx::query(
            r#"
            INSERT OR IGNORE INTO runtime_configs (key, value_json, is_secret, version, updated_by, updated_at)
            VALUES (?1, ?2, 1, 1, 'bootstrap', ?3)
            "#,
        )
        .bind(KEY_AUTH_CREDENTIALS)
        .bind(&auth_json)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        if inserted.rows_affected() != 1 {
            let _ = tx.rollback().await;
            return Err(AppError::conflict("系统已完成初始化，禁止重复执行"));
        }

        upsert_pretty_config_tx(
            &mut tx,
            KEY_EXCHANGE_OKX,
            &ExchangeOkxConfig::from_settings(&next),
            false,
            "bootstrap",
        )
        .await
        .map_err(AppError::Internal)?;
        upsert_pretty_config_tx(
            &mut tx,
            KEY_EXCHANGE_BINANCE,
            &ExchangeBinanceConfig::from_settings(&next),
            false,
            "bootstrap",
        )
        .await
        .map_err(AppError::Internal)?;
        upsert_pretty_config_tx(
            &mut tx,
            KEY_COPYTRADE_STRATEGY,
            &CopyTradeStrategyConfig::from_settings(&next),
            false,
            "bootstrap",
        )
        .await
        .map_err(AppError::Internal)?;
        upsert_pretty_config_tx(
            &mut tx,
            KEY_SECURITY_HTTP,
            &SecurityHttpConfig::from_settings(&next),
            false,
            "bootstrap",
        )
        .await
        .map_err(AppError::Internal)?;
        upsert_pretty_config_tx(
            &mut tx,
            KEY_POLLING,
            &PollingRuntimeConfig::from_settings(&next),
            false,
            "bootstrap",
        )
        .await
        .map_err(AppError::Internal)?;
        upsert_pretty_config_tx(
            &mut tx,
            KEY_APP_RELEASE,
            &AppReleaseRuntimeConfig::from_settings(&next),
            false,
            "bootstrap",
        )
        .await
        .map_err(AppError::Internal)?;

        tx.commit().await?;

        self.set_auth_credentials(creds);
        *self.boot_mode.write().unwrap_or_else(|e| e.into_inner()) = BootMode::Ready;
        *self.setup_code.write().unwrap_or_else(|e| e.into_inner()) = None;
        self.apply_settings_snapshot(next);
        Ok(())
    }
}
