use std::{collections::HashMap, env, path::Path};

#[derive(Clone, Debug)]
pub struct Settings {
    pub app_name: String,
    pub app_env: String,
    pub debug: bool,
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

    pub telegram_bot_token: String,
    pub telegram_chat_id: String,

    pub binance_api_key: String,
    pub binance_secret_key: String,
    pub binance_futures_base_url: String,
    pub binance_copy_trade_enabled: bool,
    pub binance_target_trader_codes: Vec<String>,
    pub binance_notional_multiplier: f64,
    pub binance_margin_type: String,
    pub binance_max_slippage_pct: f64,
    pub binance_max_open_age_sec: i64,
    pub binance_max_add_multiplier: f64,
    pub binance_avg_px_drift_warn_pct: f64,
    pub binance_symbol_leverage_caps: HashMap<String, i64>,
    pub copy_unfavorable_half_ratio: f64,
    pub copy_limit_time_in_force: String,
    pub copy_limit_max_wait_sec: i64,
    pub copy_limit_move_price_ticks: i64,
    pub copy_limit_expire_fallback_market: bool,
    pub copy_limit_poll_interval_sec: u64,

    pub server_host: String,
    pub server_port: u16,
    pub admin_password: String,
    pub viewer_password: String,
    pub allowed_origins: Vec<String>,
    pub cookie_secure: bool,
    pub session_ttl_days: i64,
    pub static_dir: String,

    pub r2_endpoint: String,
    pub r2_bucket: String,
    pub r2_access_key_id: String,
    pub r2_secret_access_key: String,
    pub r2_region: String,
    pub r2_object_key: String,
    pub r2_sync_interval_sec: u64,
    pub r2_max_backup_age_sec: u64,
    pub r2_require_restore: bool,

    pub min_app_version: String,
    pub latest_app_version: String,
    pub app_release_url: String,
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

    pub fn from_env() -> Self {
        Self::load_dotenv();

        let target_codes = env_str("BINANCE_TARGET_TRADER_CODES", "1D3C97AE1445E81F")
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        let caps = parse_symbol_caps(&env_str(
            "BINANCE_SYMBOL_LEVERAGE_CAPS",
            "ANTUSDT:20,SOXLUSDT:20,SNDKUSDT:20",
        ));

        let static_dir = env::var("STATIC_DIR").unwrap_or_else(|_| {
            if Path::new("frontend/dist").exists() {
                "frontend/dist".to_string()
            } else if Path::new("../frontend/dist").exists() {
                "../frontend/dist".to_string()
            } else {
                "frontend/dist".to_string()
            }
        });

        let allowed_origins = env_str("ALLOWED_ORIGINS", "")
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        Self {
            app_name: env_str("APP_NAME", "OKX-CopyTrading-Monitor"),
            app_env: env_str("APP_ENV", "development"),
            debug: env_bool("DEBUG", false),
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
            telegram_bot_token: env_str("TELEGRAM_BOT_TOKEN", ""),
            telegram_chat_id: env_str("TELEGRAM_CHAT_ID", ""),
            binance_api_key: env_str("BINANCE_API_KEY", ""),
            binance_secret_key: env_str("BINANCE_SECRET_KEY", ""),
            binance_futures_base_url: env_str(
                "BINANCE_FUTURES_BASE_URL",
                "https://fapi.binance.com",
            )
            .trim_end_matches('/')
            .to_string(),
            binance_copy_trade_enabled: env_bool("BINANCE_COPY_TRADE_ENABLED", false),
            binance_target_trader_codes: target_codes,
            binance_notional_multiplier: env_f64("BINANCE_NOTIONAL_MULTIPLIER", 10.0),
            binance_margin_type: env_str("BINANCE_MARGIN_TYPE", "CROSSED").to_uppercase(),
            binance_max_slippage_pct: env_f64("BINANCE_MAX_SLIPPAGE_PCT", 0.015),
            binance_max_open_age_sec: env_i64("BINANCE_MAX_OPEN_AGE_SEC", 60),
            binance_max_add_multiplier: env_f64("BINANCE_MAX_ADD_MULTIPLIER", 5.0),
            binance_avg_px_drift_warn_pct: env_f64("BINANCE_AVG_PX_DRIFT_WARN_PCT", 0.01),
            binance_symbol_leverage_caps: caps,
            copy_unfavorable_half_ratio: env_f64("COPY_UNFAVORABLE_HALF_RATIO", 0.5).clamp(0.05, 0.95),
            copy_limit_time_in_force: env_str("COPY_LIMIT_TIME_IN_FORCE", "GTC").to_uppercase(),
            copy_limit_max_wait_sec: env_i64("COPY_LIMIT_MAX_WAIT_SEC", 1800).max(30),
            copy_limit_move_price_ticks: env_i64("COPY_LIMIT_MOVE_PRICE_TICKS", 0).max(0),
            copy_limit_expire_fallback_market: env_bool("COPY_LIMIT_EXPIRE_FALLBACK_MARKET", false),
            copy_limit_poll_interval_sec: env_i64("COPY_LIMIT_POLL_INTERVAL_SEC", 5).clamp(2, 60)
                as u64,
            server_host: env_str("SERVER_HOST", "0.0.0.0"),
            server_port: env::var("SERVER_PORT")
                .ok()
                .and_then(|v| v.trim().parse::<i64>().ok())
                .or_else(|| env::var("PORT").ok().and_then(|v| v.trim().parse::<i64>().ok()))
                .unwrap_or(8000)
                .clamp(1, 65535) as u16,
            admin_password: env_str("ADMIN_PASSWORD", "okx2026admin"),
            viewer_password: env_str("VIEWER_PASSWORD", ""),
            allowed_origins,
            cookie_secure: env_bool("COOKIE_SECURE", false),
            session_ttl_days: env_i64("SESSION_TTL_DAYS", 7).clamp(1, 90),
            static_dir,
            r2_endpoint: env_str("R2_ENDPOINT", "").trim_end_matches('/').to_string(),
            r2_bucket: env_str("R2_BUCKET", ""),
            r2_access_key_id: env_str("R2_ACCESS_KEY_ID", ""),
            r2_secret_access_key: env_str("R2_SECRET_ACCESS_KEY", ""),
            r2_region: env_str("R2_REGION", "auto"),
            r2_object_key: env_str("R2_OBJECT_KEY", "okx-sentinel/app.db")
                .trim_start_matches('/')
                .to_string(),
            r2_sync_interval_sec: env_i64("R2_SYNC_INTERVAL_SEC", 15).clamp(5, 300) as u64,
            r2_max_backup_age_sec: env_i64("R2_MAX_BACKUP_AGE_SEC", 3600).clamp(60, 86400) as u64,
            r2_require_restore: env_bool("R2_REQUIRE_RESTORE", false),
            min_app_version: env_str("MIN_APP_VERSION", env!("CARGO_PKG_VERSION")),
            latest_app_version: env_str("LATEST_APP_VERSION", env!("CARGO_PKG_VERSION")),
            app_release_url: env_str(
                "APP_RELEASE_URL",
                "https://github.com/uykb/okx_follow/releases/latest",
            ),
        }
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

fn env_str(key: &str, default: &str) -> String {
    env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn env_bool(key: &str, default: bool) -> bool {
    env::var(key)
        .ok()
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(default)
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
