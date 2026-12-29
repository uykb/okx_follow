use std::{collections::HashMap, env, path::Path};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};

pub const SENTINEL_BOOT_PREFIX: &str = "okxs1:";

#[derive(Clone, Debug)]
pub struct Settings {
    pub app_name: String,
    pub app_env: String,
    pub log_level: String,

    pub database_url: String,

    pub okx_base_url: String,
    pub okx_request_timeout: f64,
    pub default_poll_interval: i64,
    pub okx_rate_limit_calls: usize,
    pub okx_rate_limit_period: f64,
    pub okx_api_key: String,
    pub okx_secret_key: String,
    pub okx_passphrase: String,
    pub okx_ws_url: String,
    pub okx_ws_auto_subscribe: bool,
    pub okx_orbit_aliases: HashMap<String, String>,

    pub binance_api_key: String,
    pub binance_secret_key: String,
    pub binance_futures_base_url: String,
    pub hyperliquid_wallet_address: String,
    pub hyperliquid_private_key: String,
    pub hyperliquid_vault_address: String,
    pub hyperliquid_exchange_url: String,
    pub hyperliquid_info_url: String,
    pub binance_copy_trade_enabled: bool,
    pub binance_target_trader_codes: Vec<String>,
    pub binance_notional_multiplier: f64,
    pub binance_margin_type: String,
    pub binance_max_open_age_sec: i64,
    pub binance_max_add_multiplier: f64,
    pub binance_avg_px_drift_warn_pct: f64,
    pub binance_symbol_leverage_caps: HashMap<String, i64>,
    pub stock_token_aliases: HashMap<String, String>,
    pub copy_unfavorable_half_ratio: f64,
    pub copy_limit_time_in_force: String,
    pub copy_limit_max_wait_sec: i64,
    pub copy_limit_move_price_ticks: i64,
    pub copy_limit_expire_fallback_market: bool,
    pub copy_limit_poll_interval_sec: u64,
    pub copy_sizing_mode: String,
    pub copy_fixed_notional_usd: f64,
    pub copy_ratio: f64,
    pub copy_max_order_notional_usd: Option<f64>,
    pub copy_below_min_action: String,
    pub copy_leverage_mode: String,
    pub copy_fixed_leverage: i64,
    pub copy_invest_amount_usd: f64,
    pub copy_smart_scale: f64,

    pub server_host: String,
    pub server_port: u16,
    pub pairing_mode: bool,
    pub allowed_origins: Vec<String>,
    pub session_ttl_days: i64,

    pub r2_endpoint: String,
    pub r2_bucket: String,
    pub r2_access_key_id: String,
    pub r2_secret_access_key: String,
    pub r2_region: String,
    pub r2_object_key: String,
    pub r2_sync_interval_sec: u64,
    pub r2_max_backup_age_sec: u64,
    pub r2_require_restore: bool,
    pub r2_boot_source: String,
    pub master_encryption_key: Option<String>,

    pub min_app_version: String,
    pub latest_app_version: String,
    pub app_release_url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SentinelBootPayload {
    #[serde(alias = "endpoint")]
    pub ep: String,
    #[serde(alias = "bucket")]
    pub bk: String,
    #[serde(alias = "access_key_id")]
    pub ak: String,
    #[serde(alias = "secret_access_key")]
    pub sk: String,
    #[serde(default = "default_r2_region", alias = "region")]
    pub reg: String,
    #[serde(default = "default_r2_object_key", alias = "object_key")]
    pub obj: String,
    #[serde(default, alias = "require_restore")]
    pub req: bool,
}

fn default_r2_region() -> String {
    "auto".to_string()
}

fn default_r2_object_key() -> String {
    "okx-sentinel/app.db".to_string()
}

impl SentinelBootPayload {
    pub fn normalized(&self) -> Result<Self, String> {
        let ep = self.ep.trim().trim_end_matches('/').to_string();
        let bk = self.bk.trim().to_string();
        let ak = self.ak.trim().to_string();
        let sk = self.sk.trim().to_string();
        let reg = {
            let r = self.reg.trim();
            if r.is_empty() {
                default_r2_region()
            } else {
                r.to_string()
            }
        };
        let obj = {
            let o = self.obj.trim().trim_start_matches('/');
            if o.is_empty() {
                default_r2_object_key()
            } else {
                o.to_string()
            }
        };
        if ep.is_empty() || bk.is_empty() || ak.is_empty() || sk.is_empty() {
            return Err("SENTINEL_BOOT missing required R2 field(s): ep, bk, ak, sk".to_string());
        }
        Ok(Self {
            ep,
            bk,
            ak,
            sk,
            reg,
            obj,
            req: self.req,
        })
    }
}

/// Standard IEEE 802.3 CRC-32 (reflected polynomial 0xEDB88320).
pub fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

pub fn pack_sentinel_boot(payload: &SentinelBootPayload) -> Result<String, String> {
    let norm = payload.normalized()?;
    let mut bytes = serde_json::to_vec(&norm)
        .map_err(|e| format!("Failed to serialize SENTINEL_BOOT payload: {e}"))?;
    let crc = crc32_ieee(&bytes);
    bytes.extend_from_slice(&crc.to_be_bytes());
    let encoded = URL_SAFE_NO_PAD.encode(&bytes);
    Ok(format!("{SENTINEL_BOOT_PREFIX}{encoded}"))
}

pub fn parse_sentinel_boot(raw: &str) -> Result<SentinelBootPayload, String> {
    let trimmed = raw.trim();
    let Some(b64) = trimmed.strip_prefix(SENTINEL_BOOT_PREFIX) else {
        return Err(format!(
            "SENTINEL_BOOT must start with '{SENTINEL_BOOT_PREFIX}'"
        ));
    };
    let decoded = URL_SAFE_NO_PAD
        .decode(b64)
        .map_err(|e| format!("SENTINEL_BOOT base64 decode failed: {e}"))?;
    if decoded.len() <= 4 {
        return Err("SENTINEL_BOOT payload is too short".to_string());
    }
    let split_at = decoded.len() - 4;
    let (json_bytes, crc_bytes) = decoded.split_at(split_at);
    let expected_crc = u32::from_be_bytes([crc_bytes[0], crc_bytes[1], crc_bytes[2], crc_bytes[3]]);
    let actual_crc = crc32_ieee(json_bytes);
    if expected_crc != actual_crc {
        return Err(format!(
            "SENTINEL_BOOT checksum invalid (expected {expected_crc:#010x}, got {actual_crc:#010x})"
        ));
    }
    let parsed: SentinelBootPayload = serde_json::from_slice(json_bytes)
        .map_err(|e| format!("SENTINEL_BOOT JSON invalid: {e}"))?;
    parsed.normalized()
}

impl Settings {
    pub fn r2_enabled(&self) -> bool {
        !self.r2_endpoint.is_empty()
            && !self.r2_bucket.is_empty()
            && !self.r2_access_key_id.is_empty()
            && !self.r2_secret_access_key.is_empty()
    }

    pub fn load_dotenv() {
        let candidates = [".env", "../.env"];
        for p in candidates {
            if Path::new(p).exists() {
                let _ = dotenvy::from_filename(p);
                break;
            }
        }
    }

    pub fn from_env_checked() -> Result<Self, String> {
        Self::load_dotenv();

        let target_codes = env_str("BINANCE_TARGET_TRADER_CODES", "")
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        let caps = parse_symbol_caps(&env_str(
            "BINANCE_SYMBOL_LEVERAGE_CAPS",
            "ANTUSDT:20,SOXLUSDT:20,SNDKUSDT:20",
        ));

        let allowed_origins = env_str("ALLOWED_ORIGINS", "")
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        let pairing_mode = env_bool("PAIRING_MODE", false);
        let master_encryption_key = env_opt_str("MASTER_ENCRYPTION_KEY");
        if let Some(ref raw) = master_encryption_key {
            crate::crypto::MasterKey::parse(raw)?;
        }

        // Parse optional single-var SENTINEL_BOOT first; allow individual R2_* env vars to override.
        let boot_opt = env_opt_str("SENTINEL_BOOT");
        let (
            mut r2_endpoint,
            mut r2_bucket,
            mut r2_access_key_id,
            mut r2_secret_access_key,
            mut r2_region,
            mut r2_object_key,
            mut r2_require_restore,
            mut r2_boot_source,
        ) = if let Some(raw_boot) = boot_opt {
            let boot = parse_sentinel_boot(&raw_boot)?;
            (
                boot.ep,
                boot.bk,
                boot.ak,
                boot.sk,
                boot.reg,
                boot.obj,
                boot.req,
                "sentinel_boot".to_string(),
            )
        } else {
            (
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                default_r2_region(),
                default_r2_object_key(),
                false,
                "none".to_string(),
            )
        };

        let mut env_overrode_r2 = false;
        if let Some(v) = env_opt_str("R2_ENDPOINT") {
            r2_endpoint = v.trim_end_matches('/').to_string();
            env_overrode_r2 = true;
        }
        if let Some(v) = env_opt_str("R2_BUCKET") {
            r2_bucket = v;
            env_overrode_r2 = true;
        }
        if let Some(v) = env_opt_str("R2_ACCESS_KEY_ID") {
            r2_access_key_id = v;
            env_overrode_r2 = true;
        }
        if let Some(v) = env_opt_str("R2_SECRET_ACCESS_KEY") {
            r2_secret_access_key = v;
            env_overrode_r2 = true;
        }
        if let Some(v) = env_opt_str("R2_REGION") {
            r2_region = v;
        }
        if let Some(v) = env_opt_str("R2_OBJECT_KEY") {
            let trimmed = v.trim_start_matches('/').to_string();
            if !trimmed.is_empty() {
                r2_object_key = trimmed;
            }
        }
        if let Some(v) = env_opt_bool("R2_REQUIRE_RESTORE") {
            r2_require_restore = v;
        }

        if r2_boot_source == "none"
            && env_overrode_r2
            && !r2_endpoint.is_empty()
            && !r2_bucket.is_empty()
            && !r2_access_key_id.is_empty()
            && !r2_secret_access_key.is_empty()
        {
            r2_boot_source = "env".to_string();
        }

        Ok(Self {
            app_name: env_str("APP_NAME", "OKX-CopyTrading-Monitor"),
            app_env: env_str("APP_ENV", "development"),
            log_level: env_str("LOG_LEVEL", "INFO"),
            database_url: env_str("DATABASE_URL", "sqlite://./data/app.db"),
            okx_base_url: env_str("OKX_BASE_URL", "https://www.okx.com")
                .trim_end_matches('/')
                .to_string(),
            okx_request_timeout: env_f64("OKX_REQUEST_TIMEOUT", 10.0),
            default_poll_interval: env_i64("DEFAULT_POLL_INTERVAL", 3),
            okx_rate_limit_calls: env_i64("OKX_RATE_LIMIT_CALLS", 4).max(1) as usize,
            okx_rate_limit_period: env_f64("OKX_RATE_LIMIT_PERIOD", 2.0),
            okx_api_key: env_str("OKX_API_KEY", ""),
            okx_secret_key: env_str("OKX_SECRET_KEY", ""),
            okx_passphrase: env_str("OKX_PASSPHRASE", ""),
            okx_ws_url: env_str("OKX_WS_URL", "wss://ws.okx.com:8443/ws/v5/public"),
            okx_ws_auto_subscribe: env_bool("OKX_WS_AUTO_SUBSCRIBE", true),
            okx_orbit_aliases: crate::config_store::default_okx_orbit_aliases(),
            binance_api_key: env_str("BINANCE_API_KEY", ""),
            binance_secret_key: env_str("BINANCE_SECRET_KEY", ""),
            binance_futures_base_url: env_str(
                "BINANCE_FUTURES_BASE_URL",
                "https://fapi.binance.com",
            )
            .trim_end_matches('/')
            .to_string(),
            hyperliquid_wallet_address: env_str("HYPERLIQUID_WALLET_ADDRESS", "")
                .trim()
                .to_ascii_lowercase(),
            hyperliquid_private_key: env_str("HYPERLIQUID_PRIVATE_KEY", "").trim().to_string(),
            hyperliquid_vault_address: env_str("HYPERLIQUID_VAULT_ADDRESS", "")
                .trim()
                .to_ascii_lowercase(),
            hyperliquid_exchange_url: env_str(
                "HYPERLIQUID_EXCHANGE_URL",
                "https://api.hyperliquid.xyz/exchange",
            )
            .trim_end_matches('/')
            .to_string(),
            hyperliquid_info_url: env_str(
                "HYPERLIQUID_INFO_URL",
                "https://api.hyperliquid.xyz/info",
            )
            .trim_end_matches('/')
            .to_string(),
            binance_copy_trade_enabled: env_bool("BINANCE_COPY_TRADE_ENABLED", false),
            binance_target_trader_codes: target_codes,
            binance_notional_multiplier: env_f64("BINANCE_NOTIONAL_MULTIPLIER", 10.0),
            binance_margin_type: env_str("BINANCE_MARGIN_TYPE", "CROSSED").to_uppercase(),
            binance_max_open_age_sec: env_i64("BINANCE_MAX_OPEN_AGE_SEC", 60),
            binance_max_add_multiplier: env_f64("BINANCE_MAX_ADD_MULTIPLIER", 5.0),
            binance_avg_px_drift_warn_pct: env_f64("BINANCE_AVG_PX_DRIFT_WARN_PCT", 0.01),
            binance_symbol_leverage_caps: caps,
            stock_token_aliases: crate::config_store::default_stock_token_aliases(),
            copy_unfavorable_half_ratio: env_f64("COPY_UNFAVORABLE_HALF_RATIO", 0.5)
                .clamp(0.05, 0.95),
            copy_limit_time_in_force: env_str("COPY_LIMIT_TIME_IN_FORCE", "GTC").to_uppercase(),
            copy_limit_max_wait_sec: env_i64("COPY_LIMIT_MAX_WAIT_SEC", 1800).max(30),
            copy_limit_move_price_ticks: env_i64("COPY_LIMIT_MOVE_PRICE_TICKS", 0).max(0),
            copy_limit_expire_fallback_market: env_bool("COPY_LIMIT_EXPIRE_FALLBACK_MARKET", false),
            copy_limit_poll_interval_sec: env_i64("COPY_LIMIT_POLL_INTERVAL_SEC", 5).clamp(2, 60)
                as u64,
            copy_sizing_mode: {
                let m = env_str("COPY_SIZING_MODE", "min_notional_mult").to_lowercase();
                if matches!(
                    m.as_str(),
                    "min_notional_mult" | "fixed_notional" | "proportional" | "smart_ratio"
                ) {
                    m
                } else {
                    "min_notional_mult".to_string()
                }
            },
            copy_fixed_notional_usd: env_f64("COPY_FIXED_NOTIONAL_USD", 50.0).clamp(1.0, 1_000_000.0),
            copy_ratio: env_f64("COPY_RATIO", 0.1).clamp(0.0001, 100.0),
            copy_max_order_notional_usd: env_opt_str("COPY_MAX_ORDER_NOTIONAL_USD")
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|v| v.clamp(1.0, 10_000_000.0)),
            copy_below_min_action: {
                let a = env_str("COPY_BELOW_MIN_ACTION", "CLAMP_MIN").to_uppercase();
                if matches!(a.as_str(), "SKIP" | "CLAMP_MIN") {
                    a
                } else {
                    "CLAMP_MIN".to_string()
                }
            },
            copy_leverage_mode: {
                let lm = env_str("COPY_LEVERAGE_MODE", "MAX_CAP").to_uppercase();
                if matches!(lm.as_str(), "MAX_CAP" | "FOLLOW_TRADER" | "FIXED") {
                    lm
                } else {
                    "MAX_CAP".to_string()
                }
            },
            copy_fixed_leverage: env_i64("COPY_FIXED_LEVERAGE", 10).clamp(1, 125),
            copy_invest_amount_usd: env_f64("COPY_INVEST_AMOUNT_USD", 500.0)
                .clamp(1.0, 10_000_000.0),
            copy_smart_scale: env_f64("COPY_SMART_SCALE", 1.0).clamp(0.1, 10.0),
            server_host: env_str("SERVER_HOST", "0.0.0.0"),
            server_port: env::var("SERVER_PORT")
                .ok()
                .and_then(|v| v.trim().parse::<i64>().ok())
                .or_else(|| {
                    env::var("PORT")
                        .ok()
                        .and_then(|v| v.trim().parse::<i64>().ok())
                })
                .unwrap_or(8000)
                .clamp(1, 65535) as u16,
            pairing_mode,
            allowed_origins,
            session_ttl_days: env_i64("SESSION_TTL_DAYS", 1).clamp(1, 90),
            r2_endpoint,
            r2_bucket,
            r2_access_key_id,
            r2_secret_access_key,
            r2_region,
            r2_object_key,
            r2_sync_interval_sec: env_i64("R2_SYNC_INTERVAL_SEC", 15).clamp(5, 300) as u64,
            r2_max_backup_age_sec: env_i64("R2_MAX_BACKUP_AGE_SEC", 3600).clamp(60, 86400) as u64,
            r2_require_restore,
            r2_boot_source,
            master_encryption_key,
            min_app_version: env_str("MIN_APP_VERSION", env!("CARGO_PKG_VERSION")),
            latest_app_version: env_str("LATEST_APP_VERSION", env!("CARGO_PKG_VERSION")),
            app_release_url: env_str(
                "APP_RELEASE_URL",
                "https://github.com/uykb/okx_follow/releases/latest",
            ),
        })
    }

    pub fn from_env() -> Self {
        Self::from_env_checked().unwrap_or_else(|e| panic!("Invalid configuration: {e}"))
    }
}

pub fn parse_symbol_caps(raw: &str) -> HashMap<String, i64> {
    let mut map = HashMap::new();
    for item in raw.split(',') {
        let entry = item.trim();
        if let Some((sym, lev_str)) = entry.split_once(':') {
            let sym_clean = sym.trim().to_uppercase();
            if let Ok(lev) = lev_str.trim().parse::<i64>() {
                if !sym_clean.is_empty() && lev > 0 {
                    map.insert(sym_clean, lev);
                }
            }
        }
    }
    map
}

pub fn format_symbol_caps(caps: &HashMap<String, i64>) -> String {
    let mut pairs: Vec<(&String, &i64)> = caps.iter().collect();
    pairs.sort_by(|a, b| a.0.cmp(b.0));
    pairs
        .into_iter()
        .map(|(k, v)| format!("{k}:{v}"))
        .collect::<Vec<_>>()
        .join(",")
}

fn env_opt_str(key: &str) -> Option<String> {
    env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn env_opt_bool(key: &str) -> Option<bool> {
    env::var(key).ok().and_then(|v| {
        let low = v.trim().to_ascii_lowercase();
        if low.is_empty() {
            None
        } else {
            Some(matches!(low.as_str(), "1" | "true" | "yes" | "on"))
        }
    })
}

fn env_str(key: &str, default: &str) -> String {
    env_opt_str(key).unwrap_or_else(|| default.to_string())
}

fn env_bool(key: &str, default: bool) -> bool {
    env_opt_bool(key).unwrap_or(default)
}

fn env_f64(key: &str, default: f64) -> f64 {
    env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .unwrap_or(default)
}

fn env_i64(key: &str, default: i64) -> i64 {
    env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(default)
}
