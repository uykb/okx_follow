use std::{collections::HashMap, str::FromStr, sync::Arc, time::Duration};

use chrono::Utc;
use futures::future::BoxFuture;
use hmac::{Hmac, Mac};
use reqwest::Client;
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::{json, Value};
use sha2::Sha256;
use tokio::sync::{Mutex, RwLock};
use tokio::time::sleep;

use crate::{
    collectors::limiter::AsyncRateLimiter,
    config::Settings,
    config_store::ConfigStore,
};

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone, Debug)]
pub struct SymbolRules {
    pub min_qty: Decimal,
    pub step_size: Decimal,
    pub min_notional: Decimal,
    pub tick_size: Decimal,
}

#[derive(Clone, Debug)]
pub struct OrderExecutionResult {
    pub success: bool,
    pub data: Value,
    pub error: Option<String>,
    pub raw: Value,
}

pub trait BinanceApi: Send + Sync {
    fn has_credentials(&self) -> bool;
    fn get_exchange_info(&self) -> BoxFuture<'_, HashMap<String, Value>>;
    fn get_symbol_rules(&self, symbol: &str) -> BoxFuture<'_, Option<SymbolRules>>;
    fn get_symbol_price(&self, symbol: &str) -> BoxFuture<'_, Option<Decimal>>;
    fn get_symbol_max_leverage(&self, symbol: &str) -> BoxFuture<'_, i64>;
    fn set_margin_type(&self, symbol: &str, margin_type: &str) -> BoxFuture<'_, bool>;
    fn set_leverage(&self, symbol: &str, leverage: i64) -> BoxFuture<'_, i64>;
    fn place_market_order(
        &self,
        symbol: &str,
        side: &str,
        quantity: Decimal,
        position_side: &str,
        reduce_only: bool,
    ) -> BoxFuture<'_, OrderExecutionResult>;
    fn place_limit_order(
        &self,
        symbol: &str,
        side: &str,
        quantity: Decimal,
        price: Decimal,
        position_side: &str,
        time_in_force: &str,
        reduce_only: bool,
    ) -> BoxFuture<'_, OrderExecutionResult>;
    fn query_order(
        &self,
        symbol: &str,
        order_id: Option<&str>,
        client_order_id: Option<&str>,
    ) -> BoxFuture<'_, OrderExecutionResult>;
    fn query_open_orders(&self, symbol: Option<&str>) -> BoxFuture<'_, Vec<Value>>;
    fn cancel_order(
        &self,
        symbol: &str,
        order_id: Option<&str>,
        client_order_id: Option<&str>,
    ) -> BoxFuture<'_, OrderExecutionResult>;
    fn get_position_risk(&self, symbol: Option<&str>) -> BoxFuture<'_, Result<Vec<Value>, String>>;
    fn get_account_summary(&self) -> BoxFuture<'_, Result<Value, String>>;
    fn get_realized_pnl_income(&self, limit: usize) -> BoxFuture<'_, Result<Vec<Value>, String>>;
    fn place_market_order_with_cid(
        &self,
        symbol: &str,
        side: &str,
        quantity: Decimal,
        position_side: &str,
        reduce_only: bool,
        _client_order_id: Option<&str>,
    ) -> BoxFuture<'_, OrderExecutionResult> {
        self.place_market_order(symbol, side, quantity, position_side, reduce_only)
    }
    fn place_limit_order_with_cid(
        &self,
        symbol: &str,
        side: &str,
        quantity: Decimal,
        price: Decimal,
        position_side: &str,
        time_in_force: &str,
        reduce_only: bool,
        _client_order_id: Option<&str>,
    ) -> BoxFuture<'_, OrderExecutionResult> {
        self.place_limit_order(
            symbol,
            side,
            quantity,
            price,
            position_side,
            time_in_force,
            reduce_only,
        )
    }
    fn check_position_mode_dual(&self) -> BoxFuture<'_, Result<bool, String>> {
        Box::pin(async move { Ok(false) })
    }
    fn modify_limit_order(
        &self,
        _symbol: &str,
        _order_id: &str,
        _side: &str,
        _quantity: Decimal,
        _price: Decimal,
    ) -> BoxFuture<'_, OrderExecutionResult> {
        Box::pin(async move {
            OrderExecutionResult {
                success: false,
                data: json!({}),
                error: Some("modify_limit_order not supported".to_string()),
                raw: json!({}),
            }
        })
    }
    fn get_klines(
        &self,
        _symbol: &str,
        _interval: &str,
        _limit: usize,
    ) -> BoxFuture<'_, Result<Vec<Value>, String>> {
        Box::pin(async move { Ok(vec![]) })
    }
    fn get_user_trades(
        &self,
        _symbol: &str,
        _limit: usize,
    ) -> BoxFuture<'_, Result<Vec<Value>, String>> {
        Box::pin(async move { Ok(vec![]) })
    }
    fn get_mark_price(&self, symbol: &str) -> BoxFuture<'_, Option<Decimal>> {
        self.get_symbol_price(symbol)
    }
    fn create_listen_key(&self) -> BoxFuture<'_, Result<String, String>> {
        Box::pin(async move { Err("User stream not supported".to_string()) })
    }
    fn keepalive_listen_key(&self, _listen_key: &str) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move { Ok(()) })
    }
    fn ws_stream_base_url(&self) -> String {
        "wss://fstream.binance.com/private".to_string()
    }
}

pub fn make_client_order_id(leg: &str, seed: &str) -> String {
    let leg_clean: String = leg
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(4)
        .collect();
    let leg_part = if leg_clean.is_empty() {
        "x".to_string()
    } else {
        leg_clean.to_ascii_lowercase()
    };
    let seed_clean: String = seed
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(18)
        .collect();
    let tail = if seed_clean.is_empty() {
        Utc::now().timestamp_millis().to_string()
    } else {
        seed_clean
    };
    format!("okx_{leg_part}_{tail}")
}

pub fn format_price(price: Decimal, tick_size: Decimal) -> Decimal {
    if price <= Decimal::ZERO || tick_size <= Decimal::ZERO {
        return price;
    }
    let norm = tick_size.normalize();
    let decimals = norm.scale();
    let steps = (price / tick_size).round();
    let rounded = (steps * tick_size).round_dp(decimals);
    if rounded <= Decimal::ZERO {
        tick_size.normalize()
    } else {
        rounded.normalize()
    }
}

pub fn format_quantity(qty: Decimal, step_size: Decimal) -> Decimal {
    if qty <= Decimal::ZERO {
        return Decimal::ZERO;
    }
    if step_size <= Decimal::ZERO {
        return qty;
    }
    let norm = step_size.normalize();
    let decimals = norm.scale();
    let steps = (qty / norm).floor();
    (steps * norm).round_dp(decimals).normalize()
}

pub fn calculate_order_quantity(
    target_notional: Decimal,
    current_price: Decimal,
    min_qty: Decimal,
    step_size: Decimal,
    min_notional: Decimal,
) -> Decimal {
    if current_price <= Decimal::ZERO {
        return min_qty;
    }
    let raw_qty = target_notional / current_price;
    let mut formatted = format_quantity(raw_qty, step_size);
    if formatted < min_qty {
        formatted = min_qty;
    }

    if formatted * current_price < min_notional {
        let padded = if step_size > Decimal::ZERO {
            let steps = ((min_notional / current_price) / step_size)
                .round_dp_with_strategy(0, RoundingStrategy::AwayFromZero);
            format_quantity(steps * step_size, step_size)
        } else {
            min_notional / current_price
        };
        formatted = formatted.max(min_qty).max(padded);
        if formatted * current_price < min_notional && step_size > Decimal::ZERO {
            formatted = format_quantity(formatted + step_size, step_size);
        }
    }
    formatted
}

pub struct BinanceFuturesClient {
    config: Arc<ConfigStore>,
    client: Client,
    rate_limiter: Arc<AsyncRateLimiter>,
    time_state: Mutex<(i64, i64)>, // (offset_ms, last_synced_epoch_sec)
    exchange_info_cache: RwLock<(i64, HashMap<String, Value>)>,
    exchange_info_lock: Mutex<()>,
    leverage_bracket_cache: RwLock<HashMap<String, i64>>,
    leverage_bracket_lock: Mutex<()>,
}

impl BinanceFuturesClient {
    pub fn new(settings: &Settings) -> Self {
        Self::with_config(Arc::new(ConfigStore::from_settings(settings.clone())))
    }

    pub fn with_config(config: Arc<ConfigStore>) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(10))
            .connect_timeout(Duration::from_secs(5))
            .user_agent("OKX-CopyTrader/2.0")
            .build()
            .unwrap_or_else(|_| Client::new());

        Self {
            config,
            client,
            rate_limiter: Arc::new(AsyncRateLimiter::new(20, 1.0)),
            time_state: Mutex::new((0, 0)),
            exchange_info_cache: RwLock::new((0, HashMap::new())),
            exchange_info_lock: Mutex::new(()),
            leverage_bracket_cache: RwLock::new(HashMap::new()),
            leverage_bracket_lock: Mutex::new(()),
        }
    }

    pub async fn invalidate_caches(&self) {
        *self.time_state.lock().await = (0, 0);
        *self.exchange_info_cache.write().await = (0, HashMap::new());
        self.leverage_bracket_cache.write().await.clear();
    }

    pub async fn sync_server_time(&self, force: bool) -> i64 {
        let mut guard = self.time_state.lock().await;
        let now_sec = Utc::now().timestamp();
        if !force && guard.1 > 0 && (now_sec - guard.1 < 120) {
            return guard.0;
        }
        let local_before = Utc::now().timestamp_millis();
        let base_url = self.config.snapshot().binance_futures_base_url.clone();
        let url = format!("{base_url}/fapi/v1/time");
        if let Ok(resp) = self.client.get(&url).send().await {
            let local_after = Utc::now().timestamp_millis();
            if resp.status().is_success() {
                if let Ok(val) = resp.json::<Value>().await {
                    let server_time = val
                        .get("serverTime")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(local_after);
                    let local_mid = (local_before + local_after) / 2;
                    guard.0 = server_time - local_mid;
                    guard.1 = now_sec;
                    tracing::info!(offset_ms = guard.0, "Binance server time synced");
                }
            }
        }
        guard.0
    }

    async fn sign_params(&self, params: &[(&str, String)]) -> Vec<(String, String)> {
        let need_sync = {
            let g = self.time_state.lock().await;
            g.1 == 0 || (Utc::now().timestamp() - g.1 > 300)
        };
        let offset_ms = if need_sync {
            self.sync_server_time(false).await
        } else {
            self.time_state.lock().await.0
        };

        let safe_ts = Utc::now().timestamp_millis() + offset_ms - 1000;
        let mut pairs: Vec<(String, String)> = params
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        pairs.push(("timestamp".to_string(), safe_ts.to_string()));
        pairs.push(("recvWindow".to_string(), "60000".to_string()));

        let query_string: String = pairs
            .iter()
            .map(|(k, v)| format!("{}={}", urlencoding::encode(k), urlencoding::encode(v)))
            .collect::<Vec<_>>()
            .join("&");

        let secret_key = self.config.snapshot().binance_secret_key.clone();
        let mut mac =
            HmacSha256::new_from_slice(secret_key.as_bytes()).expect("HMAC accepts any key");
        mac.update(query_string.as_bytes());
        let signature = hex::encode(mac.finalize().into_bytes());
        pairs.push(("signature".to_string(), signature));
        pairs
    }

    fn is_timestamp_error(val: &Value) -> bool {
        val.get("code").and_then(|c| c.as_i64()) == Some(-1021)
            || val.to_string().contains("Timestamp")
    }

    fn parse_retry_after_secs(resp: &reqwest::Response) -> u64 {
        resp.headers()
            .get("Retry-After")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(1)
            .clamp(1, 5)
    }

    async fn signed_get(&self, path: &str, params: &[(&str, String)]) -> Result<Value, String> {
        let cfg = self.config.snapshot();
        let url = format!("{}{}", cfg.binance_futures_base_url, path);
        self.rate_limiter.acquire().await;
        let signed = self.sign_params(params).await;
        let mut resp = self
            .client
            .get(&url)
            .header("X-MBX-APIKEY", &cfg.binance_api_key)
            .query(&signed)
            .send()
            .await
            .map_err(|e| e.to_string())?;

        if resp.status().as_u16() == 418 {
            tracing::error!(path, "Binance IP banned (HTTP 418) on GET");
        } else if resp.status().as_u16() == 429 {
            let wait_s = Self::parse_retry_after_secs(&resp);
            tracing::warn!(path, wait_s, "Binance rate limited (HTTP 429) on GET; retrying");
            sleep(Duration::from_secs(wait_s)).await;
            self.rate_limiter.acquire().await;
            let retry_signed = self.sign_params(params).await;
            resp = self
                .client
                .get(&url)
                .header("X-MBX-APIKEY", &cfg.binance_api_key)
                .query(&retry_signed)
                .send()
                .await
                .map_err(|e| e.to_string())?;
        }

        let status = resp.status();
        let val: Value = resp.json().await.map_err(|e| e.to_string())?;
        if status.is_success() {
            return Ok(val);
        }
        if Self::is_timestamp_error(&val) {
            self.sync_server_time(true).await;
            self.rate_limiter.acquire().await;
            let retry_signed = self.sign_params(params).await;
            let retry_resp = self
                .client
                .get(&url)
                .header("X-MBX-APIKEY", &cfg.binance_api_key)
                .query(&retry_signed)
                .send()
                .await
                .map_err(|e| e.to_string())?;
            let retry_status = retry_resp.status();
            let retry_val: Value = retry_resp.json().await.map_err(|e| e.to_string())?;
            if retry_status.is_success() {
                return Ok(retry_val);
            }
            return Err(retry_val.to_string());
        }
        Err(val.to_string())
    }

    async fn signed_post(
        &self,
        path: &str,
        params: &[(&str, String)],
    ) -> Result<Value, (String, Value)> {
        let cfg = self.config.snapshot();
        let url = format!("{}{}", cfg.binance_futures_base_url, path);
        self.rate_limiter.acquire().await;
        let signed = self.sign_params(params).await;
        let mut resp = self
            .client
            .post(&url)
            .header("X-MBX-APIKEY", &cfg.binance_api_key)
            .form(&signed)
            .send()
            .await
            .map_err(|e| (e.to_string(), json!({})))?;

        if resp.status().as_u16() == 418 {
            tracing::error!(path, "Binance IP banned (HTTP 418) on POST");
        } else if resp.status().as_u16() == 429 {
            let wait_s = Self::parse_retry_after_secs(&resp);
            tracing::warn!(path, wait_s, "Binance rate limited (HTTP 429) on POST; retrying");
            sleep(Duration::from_secs(wait_s)).await;
            self.rate_limiter.acquire().await;
            let retry_signed = self.sign_params(params).await;
            resp = self
                .client
                .post(&url)
                .header("X-MBX-APIKEY", &cfg.binance_api_key)
                .form(&retry_signed)
                .send()
                .await
                .map_err(|e| (e.to_string(), json!({})))?;
        }

        let status = resp.status();
        let val: Value = resp.json().await.map_err(|e| (e.to_string(), json!({})))?;
        if status.is_success() {
            return Ok(val);
        }
        if Self::is_timestamp_error(&val) {
            self.sync_server_time(true).await;
            self.rate_limiter.acquire().await;
            let retry_signed = self.sign_params(params).await;
            let retry_resp = self
                .client
                .post(&url)
                .header("X-MBX-APIKEY", &cfg.binance_api_key)
                .form(&retry_signed)
                .send()
                .await
                .map_err(|e| (e.to_string(), json!({})))?;
            let retry_status = retry_resp.status();
            let retry_val: Value = retry_resp.json().await.map_err(|e| (e.to_string(), json!({})))?;
            if retry_status.is_success() {
                return Ok(retry_val);
            }
            let msg = retry_val
                .get("msg")
                .and_then(|m| m.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| retry_val.to_string());
            return Err((msg, retry_val));
        }
        let msg = val
            .get("msg")
            .and_then(|m| m.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| val.to_string());
        Err((msg, val))
    }

    async fn signed_delete(
        &self,
        path: &str,
        params: &[(&str, String)],
    ) -> Result<Value, (String, Value)> {
        let cfg = self.config.snapshot();
        let url = format!("{}{}", cfg.binance_futures_base_url, path);
        self.rate_limiter.acquire().await;
        let signed = self.sign_params(params).await;
        let mut resp = self
            .client
            .delete(&url)
            .header("X-MBX-APIKEY", &cfg.binance_api_key)
            .query(&signed)
            .send()
            .await
            .map_err(|e| (e.to_string(), json!({})))?;

        if resp.status().as_u16() == 418 {
            tracing::error!(path, "Binance IP banned (HTTP 418) on DELETE");
        } else if resp.status().as_u16() == 429 {
            let wait_s = Self::parse_retry_after_secs(&resp);
            tracing::warn!(path, wait_s, "Binance rate limited (HTTP 429) on DELETE; retrying");
            sleep(Duration::from_secs(wait_s)).await;
            self.rate_limiter.acquire().await;
            let retry_signed = self.sign_params(params).await;
            resp = self
                .client
                .delete(&url)
                .header("X-MBX-APIKEY", &cfg.binance_api_key)
                .query(&retry_signed)
                .send()
                .await
                .map_err(|e| (e.to_string(), json!({})))?;
        }

        let status = resp.status();
        let val: Value = resp.json().await.map_err(|e| (e.to_string(), json!({})))?;
        if status.is_success() {
            return Ok(val);
        }
        if Self::is_timestamp_error(&val) {
            self.sync_server_time(true).await;
            self.rate_limiter.acquire().await;
            let retry_signed = self.sign_params(params).await;
            let retry_resp = self
                .client
                .delete(&url)
                .header("X-MBX-APIKEY", &cfg.binance_api_key)
                .query(&retry_signed)
                .send()
                .await
                .map_err(|e| (e.to_string(), json!({})))?;
            let retry_status = retry_resp.status();
            let retry_val: Value = retry_resp.json().await.map_err(|e| (e.to_string(), json!({})))?;
            if retry_status.is_success() {
                return Ok(retry_val);
            }
            let msg = retry_val
                .get("msg")
                .and_then(|m| m.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| retry_val.to_string());
            return Err((msg, retry_val));
        }
        let msg = val
            .get("msg")
            .and_then(|m| m.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| val.to_string());
        Err((msg, val))
    }

    async fn signed_put(
        &self,
        path: &str,
        params: &[(&str, String)],
    ) -> Result<Value, (String, Value)> {
        let cfg = self.config.snapshot();
        let url = format!("{}{}", cfg.binance_futures_base_url, path);
        self.rate_limiter.acquire().await;
        let signed = self.sign_params(params).await;
        let mut resp = self
            .client
            .put(&url)
            .header("X-MBX-APIKEY", &cfg.binance_api_key)
            .form(&signed)
            .send()
            .await
            .map_err(|e| (e.to_string(), json!({})))?;

        if resp.status().as_u16() == 418 {
            tracing::error!(path, "Binance IP banned (HTTP 418) on PUT");
        } else if resp.status().as_u16() == 429 {
            let wait_s = Self::parse_retry_after_secs(&resp);
            tracing::warn!(path, wait_s, "Binance rate limited (HTTP 429) on PUT; retrying");
            sleep(Duration::from_secs(wait_s)).await;
            self.rate_limiter.acquire().await;
            let retry_signed = self.sign_params(params).await;
            resp = self
                .client
                .put(&url)
                .header("X-MBX-APIKEY", &cfg.binance_api_key)
                .form(&retry_signed)
                .send()
                .await
                .map_err(|e| (e.to_string(), json!({})))?;
        }

        let status = resp.status();
        let val: Value = resp.json().await.map_err(|e| (e.to_string(), json!({})))?;
        if status.is_success() {
            return Ok(val);
        }
        if Self::is_timestamp_error(&val) {
            self.sync_server_time(true).await;
            self.rate_limiter.acquire().await;
            let retry_signed = self.sign_params(params).await;
            let retry_resp = self
                .client
                .put(&url)
                .header("X-MBX-APIKEY", &cfg.binance_api_key)
                .form(&retry_signed)
                .send()
                .await
                .map_err(|e| (e.to_string(), json!({})))?;
            let retry_status = retry_resp.status();
            let retry_val: Value = retry_resp.json().await.map_err(|e| (e.to_string(), json!({})))?;
            if retry_status.is_success() {
                return Ok(retry_val);
            }
            let msg = retry_val
                .get("msg")
                .and_then(|m| m.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| retry_val.to_string());
            return Err((msg, retry_val));
        }
        let msg = val
            .get("msg")
            .and_then(|m| m.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| val.to_string());
        Err((msg, val))
    }

    pub fn has_credentials(&self) -> bool {
        let cfg = self.config.snapshot();
        !cfg.binance_api_key.is_empty() && !cfg.binance_secret_key.is_empty()
    }

    pub async fn get_account_balance(&self) -> Vec<Value> {
        if !self.has_credentials() {
            return vec![];
        }
        match self.signed_get("/fapi/v2/balance", &[]).await {
            Ok(val) => val.as_array().cloned().unwrap_or_default(),
            Err(_) => vec![],
        }
    }

    pub async fn get_account_summary(&self) -> Result<Value, String> {
        if !self.has_credentials() {
            return Err("Missing Binance API credentials".to_string());
        }
        self.signed_get("/fapi/v2/account", &[]).await
    }

    pub async fn get_position_risk_checked(
        &self,
        symbol: Option<&str>,
    ) -> Result<Vec<Value>, String> {
        if !self.has_credentials() {
            return Err("Missing Binance API credentials".to_string());
        }
        let params: Vec<(&str, String)> = match symbol {
            Some(s) => vec![("symbol", s.to_string())],
            None => vec![],
        };
        self.signed_get("/fapi/v2/positionRisk", &params)
            .await
            .map(|val| val.as_array().cloned().unwrap_or_default())
    }

    pub async fn get_realized_pnl_income(&self, limit: usize) -> Result<Vec<Value>, String> {
        if !self.has_credentials() {
            return Err("Missing Binance API credentials".to_string());
        }
        let params = vec![
            ("incomeType", "REALIZED_PNL".to_string()),
            ("limit", limit.clamp(1, 1000).to_string()),
        ];
        self.signed_get("/fapi/v1/income", &params)
            .await
            .map(|val| val.as_array().cloned().unwrap_or_default())
    }
}

fn parse_dec_str(v: Option<&Value>, default: &str) -> Decimal {
    v.and_then(|x| x.as_str())
        .and_then(|s| Decimal::from_str(s).ok())
        .or_else(|| Decimal::from_str(default).ok())
        .unwrap_or(Decimal::ZERO)
}

impl BinanceApi for BinanceFuturesClient {
    fn has_credentials(&self) -> bool {
        BinanceFuturesClient::has_credentials(self)
    }

    fn get_exchange_info(&self) -> BoxFuture<'_, HashMap<String, Value>> {
        Box::pin(async move {
            let now = Utc::now().timestamp();
            {
                let cache = self.exchange_info_cache.read().await;
                if !cache.1.is_empty() && (now - cache.0 < 3600) {
                    return cache.1.clone();
                }
            }
            let _lock = self.exchange_info_lock.lock().await;
            {
                let cache = self.exchange_info_cache.read().await;
                if !cache.1.is_empty() && (Utc::now().timestamp() - cache.0 < 3600) {
                    return cache.1.clone();
                }
            }

            let base_url = self.config.snapshot().binance_futures_base_url.clone();
            let url = format!("{base_url}/fapi/v1/exchangeInfo");
            if let Ok(resp) = self.client.get(&url).send().await {
                if resp.status().is_success() {
                    if let Ok(data) = resp.json::<Value>().await {
                        let mut symbol_map = HashMap::new();
                        if let Some(symbols) = data.get("symbols").and_then(|s| s.as_array()) {
                            for s in symbols {
                                if s.get("status").and_then(|st| st.as_str()) == Some("TRADING") {
                                    if let Some(sym) = s.get("symbol").and_then(|v| v.as_str()) {
                                        symbol_map.insert(sym.to_string(), s.clone());
                                    }
                                }
                            }
                        }
                        if !symbol_map.is_empty() {
                            let mut guard = self.exchange_info_cache.write().await;
                            *guard = (Utc::now().timestamp(), symbol_map.clone());
                            return symbol_map;
                        }
                    }
                }
            }
            self.exchange_info_cache.read().await.1.clone()
        })
    }

    fn get_symbol_rules(&self, symbol: &str) -> BoxFuture<'_, Option<SymbolRules>> {
        let sym = symbol.to_string();
        Box::pin(async move {
            let info = self.get_exchange_info().await;
            let meta = info.get(&sym)?;
            let filters = meta.get("filters")?.as_array()?;
            let mut min_qty = Decimal::from_str("0.001").unwrap();
            let mut step_size = Decimal::from_str("0.001").unwrap();
            let mut min_notional = Decimal::from_str("5.0").unwrap();
            let mut tick_size = Decimal::from_str("0.01").unwrap();

            for f in filters {
                match f.get("filterType").and_then(|v| v.as_str()) {
                    Some("LOT_SIZE") => {
                        min_qty = parse_dec_str(f.get("minQty"), "0.001");
                        step_size = parse_dec_str(f.get("stepSize"), "0.001");
                    }
                    Some("MARKET_LOT_SIZE") => {
                        let mkt_min = parse_dec_str(f.get("minQty"), "0");
                        let mkt_step = parse_dec_str(f.get("stepSize"), "0");
                        if mkt_min > min_qty {
                            min_qty = mkt_min;
                        }
                        if mkt_step > step_size {
                            step_size = mkt_step;
                        }
                    }
                    Some("MIN_NOTIONAL") => {
                        min_notional = parse_dec_str(f.get("notional"), "5.0");
                    }
                    Some("PRICE_FILTER") => {
                        tick_size = parse_dec_str(f.get("tickSize"), "0.01");
                    }
                    _ => {}
                }
            }

            Some(SymbolRules {
                min_qty,
                step_size,
                min_notional,
                tick_size,
            })
        })
    }

    fn get_symbol_price(&self, symbol: &str) -> BoxFuture<'_, Option<Decimal>> {
        let sym = symbol.to_string();
        Box::pin(async move {
            let base_url = self.config.snapshot().binance_futures_base_url.clone();
            let url = format!("{base_url}/fapi/v1/ticker/price");
            let resp = self
                .client
                .get(&url)
                .query(&[("symbol", &sym)])
                .send()
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let val: Value = resp.json().await.ok()?;
            val.get("price")
                .and_then(|p| p.as_str())
                .and_then(|s| Decimal::from_str(s).ok())
        })
    }

    fn get_symbol_max_leverage(&self, symbol: &str) -> BoxFuture<'_, i64> {
        let sym = symbol.to_string();
        Box::pin(async move {
            if let Some(&lev) = self.leverage_bracket_cache.read().await.get(&sym) {
                return lev;
            }
            let _lock = self.leverage_bracket_lock.lock().await;
            if let Some(&lev) = self.leverage_bracket_cache.read().await.get(&sym) {
                return lev;
            }

            if let Ok(val) = self
                .signed_get("/fapi/v1/leverageBracket", &[("symbol", sym.clone())])
                .await
            {
                if let Some(max_lev) = val
                    .as_array()
                    .and_then(|a| a.first())
                    .and_then(|x| x.get("brackets"))
                    .and_then(|b| b.as_array())
                    .and_then(|b| b.first())
                    .and_then(|b0| b0.get("initialLeverage"))
                    .and_then(|l| l.as_i64())
                {
                    self.leverage_bracket_cache
                        .write()
                        .await
                        .insert(sym, max_lev);
                    return max_lev;
                }
            }
            20
        })
    }

    fn set_margin_type(&self, symbol: &str, margin_type: &str) -> BoxFuture<'_, bool> {
        let sym = symbol.to_string();
        let mtype = margin_type.to_uppercase();
        Box::pin(async move {
            match self
                .signed_post(
                    "/fapi/v1/marginType",
                    &[("symbol", sym.clone()), ("marginType", mtype)],
                )
                .await
            {
                Ok(_) => true,
                Err((_, raw)) => {
                    if raw.get("code").and_then(|c| c.as_i64()) == Some(-4046) {
                        true
                    } else {
                        tracing::warn!(symbol = %sym, error = %raw, "Binance set_margin_type failed");
                        false
                    }
                }
            }
        })
    }

    fn set_leverage(&self, symbol: &str, leverage: i64) -> BoxFuture<'_, i64> {
        let sym = symbol.to_string();
        Box::pin(async move {
            match self
                .signed_post(
                    "/fapi/v1/leverage",
                    &[("symbol", sym.clone()), ("leverage", leverage.to_string())],
                )
                .await
            {
                Ok(val) => val.get("leverage").and_then(|v| v.as_i64()).unwrap_or(leverage),
                Err((msg, _)) => {
                    tracing::warn!(symbol = %sym, error = %msg, "Binance set_leverage failed");
                    leverage
                }
            }
        })
    }

    fn place_market_order(
        &self,
        symbol: &str,
        side: &str,
        quantity: Decimal,
        position_side: &str,
        reduce_only: bool,
    ) -> BoxFuture<'_, OrderExecutionResult> {
        self.place_market_order_with_cid(symbol, side, quantity, position_side, reduce_only, None)
    }

    fn place_market_order_with_cid(
        &self,
        symbol: &str,
        side: &str,
        quantity: Decimal,
        position_side: &str,
        reduce_only: bool,
        client_order_id: Option<&str>,
    ) -> BoxFuture<'_, OrderExecutionResult> {
        let sym = symbol.to_string();
        let side_up = side.to_uppercase();
        let pos_side_up = position_side.to_uppercase();
        let cid_opt = client_order_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Box::pin(async move {
            let mut params = vec![
                ("symbol", sym.clone()),
                ("side", side_up.clone()),
                ("type", "MARKET".to_string()),
                ("quantity", quantity.normalize().to_string()),
                ("positionSide", pos_side_up),
            ];
            if reduce_only {
                params.push(("reduceOnly", "true".to_string()));
            }
            if let Some(cid) = cid_opt {
                params.push(("newClientOrderId", cid));
            }
            match self.signed_post("/fapi/v1/order", &params).await {
                Ok(data) => OrderExecutionResult {
                    success: true,
                    data,
                    error: None,
                    raw: json!({}),
                },
                Err((msg, raw)) => OrderExecutionResult {
                    success: false,
                    data: json!({}),
                    error: Some(msg),
                    raw,
                },
            }
        })
    }

    fn place_limit_order(
        &self,
        symbol: &str,
        side: &str,
        quantity: Decimal,
        price: Decimal,
        position_side: &str,
        time_in_force: &str,
        reduce_only: bool,
    ) -> BoxFuture<'_, OrderExecutionResult> {
        self.place_limit_order_with_cid(
            symbol,
            side,
            quantity,
            price,
            position_side,
            time_in_force,
            reduce_only,
            None,
        )
    }

    fn place_limit_order_with_cid(
        &self,
        symbol: &str,
        side: &str,
        quantity: Decimal,
        price: Decimal,
        position_side: &str,
        time_in_force: &str,
        reduce_only: bool,
        client_order_id: Option<&str>,
    ) -> BoxFuture<'_, OrderExecutionResult> {
        let sym = symbol.to_string();
        let side_up = side.to_uppercase();
        let pos_side_up = position_side.to_uppercase();
        let tif_up = match time_in_force.trim().to_uppercase().as_str() {
            "POST_ONLY" | "GTX" => "GTX".to_string(),
            "IOC" => "IOC".to_string(),
            "FOK" => "FOK".to_string(),
            _ => "GTC".to_string(),
        };
        let cid_opt = client_order_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Box::pin(async move {
            let mut params = vec![
                ("symbol", sym),
                ("side", side_up),
                ("type", "LIMIT".to_string()),
                ("timeInForce", tif_up),
                ("quantity", quantity.normalize().to_string()),
                ("price", price.normalize().to_string()),
                ("positionSide", pos_side_up),
            ];
            if reduce_only {
                params.push(("reduceOnly", "true".to_string()));
            }
            if let Some(cid) = cid_opt {
                params.push(("newClientOrderId", cid));
            }
            match self.signed_post("/fapi/v1/order", &params).await {
                Ok(data) => OrderExecutionResult {
                    success: true,
                    data,
                    error: None,
                    raw: json!({}),
                },
                Err((msg, raw)) => OrderExecutionResult {
                    success: false,
                    data: json!({}),
                    error: Some(msg),
                    raw,
                },
            }
        })
    }

    fn query_order(
        &self,
        symbol: &str,
        order_id: Option<&str>,
        client_order_id: Option<&str>,
    ) -> BoxFuture<'_, OrderExecutionResult> {
        let sym = symbol.to_string();
        let oid = order_id.map(|s| s.to_string());
        let cid = client_order_id.map(|s| s.to_string());
        Box::pin(async move {
            let mut params = vec![("symbol", sym)];
            if let Some(id) = oid.filter(|s| !s.is_empty()) {
                params.push(("orderId", id));
            }
            if let Some(c) = cid.filter(|s| !s.is_empty()) {
                params.push(("origClientOrderId", c));
            }
            match self.signed_get("/fapi/v1/order", &params).await {
                Ok(data) => OrderExecutionResult {
                    success: true,
                    data,
                    error: None,
                    raw: json!({}),
                },
                Err(msg) => OrderExecutionResult {
                    success: false,
                    data: json!({}),
                    error: Some(msg),
                    raw: json!({}),
                },
            }
        })
    }

    fn query_open_orders(&self, symbol: Option<&str>) -> BoxFuture<'_, Vec<Value>> {
        let sym_opt = symbol.map(|s| s.to_string());
        Box::pin(async move {
            let params: Vec<(&str, String)> = match sym_opt {
                Some(s) => vec![("symbol", s)],
                None => vec![],
            };
            match self.signed_get("/fapi/v1/openOrders", &params).await {
                Ok(val) => val.as_array().cloned().unwrap_or_default(),
                Err(_) => vec![],
            }
        })
    }

    fn cancel_order(
        &self,
        symbol: &str,
        order_id: Option<&str>,
        client_order_id: Option<&str>,
    ) -> BoxFuture<'_, OrderExecutionResult> {
        let sym = symbol.to_string();
        let oid = order_id.map(|s| s.to_string());
        let cid = client_order_id.map(|s| s.to_string());
        Box::pin(async move {
            let mut params = vec![("symbol", sym)];
            if let Some(id) = oid.filter(|s| !s.is_empty()) {
                params.push(("orderId", id));
            }
            if let Some(c) = cid.filter(|s| !s.is_empty()) {
                params.push(("origClientOrderId", c));
            }
            match self.signed_delete("/fapi/v1/order", &params).await {
                Ok(data) => OrderExecutionResult {
                    success: true,
                    data,
                    error: None,
                    raw: json!({}),
                },
                Err((msg, raw)) => OrderExecutionResult {
                    success: false,
                    data: json!({}),
                    error: Some(msg),
                    raw,
                },
            }
        })
    }

    fn get_position_risk(&self, symbol: Option<&str>) -> BoxFuture<'_, Result<Vec<Value>, String>> {
        let sym_opt = symbol.map(|s| s.to_string());
        Box::pin(async move { self.get_position_risk_checked(sym_opt.as_deref()).await })
    }

    fn get_account_summary(&self) -> BoxFuture<'_, Result<Value, String>> {
        Box::pin(async move { BinanceFuturesClient::get_account_summary(self).await })
    }

    fn get_realized_pnl_income(&self, limit: usize) -> BoxFuture<'_, Result<Vec<Value>, String>> {
        Box::pin(async move { BinanceFuturesClient::get_realized_pnl_income(self, limit).await })
    }

    fn check_position_mode_dual(&self) -> BoxFuture<'_, Result<bool, String>> {
        Box::pin(async move {
            if !self.has_credentials() {
                return Ok(false);
            }
            let val = self.signed_get("/fapi/v1/positionSide/dual", &[]).await?;
            Ok(val
                .get("dualSidePosition")
                .and_then(|v| v.as_bool())
                .unwrap_or(false))
        })
    }

    fn modify_limit_order(
        &self,
        symbol: &str,
        order_id: &str,
        side: &str,
        quantity: Decimal,
        price: Decimal,
    ) -> BoxFuture<'_, OrderExecutionResult> {
        let sym = symbol.trim().to_uppercase();
        let oid = order_id.trim().to_string();
        let side_up = side.trim().to_uppercase();
        Box::pin(async move {
            let params = vec![
                ("symbol", sym),
                ("orderId", oid),
                ("side", side_up),
                ("quantity", quantity.normalize().to_string()),
                ("price", price.normalize().to_string()),
            ];
            match self.signed_put("/fapi/v1/order", &params).await {
                Ok(data) => OrderExecutionResult {
                    success: true,
                    data,
                    error: None,
                    raw: json!({}),
                },
                Err((msg, raw)) => OrderExecutionResult {
                    success: false,
                    data: json!({}),
                    error: Some(msg),
                    raw,
                },
            }
        })
    }

    fn get_klines(
        &self,
        symbol: &str,
        interval: &str,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<Value>, String>> {
        let sym = symbol.trim().to_uppercase();
        let iv = interval.trim().to_string();
        let lim = limit.clamp(1, 1000);
        Box::pin(async move {
            let base_url = self.config.snapshot().binance_futures_base_url.clone();
            let url = format!("{base_url}/fapi/v1/klines");
            let resp = self
                .client
                .get(&url)
                .query(&[
                    ("symbol", sym),
                    ("interval", iv),
                    ("limit", lim.to_string()),
                ])
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                let body = resp.text().await.unwrap_or_default();
                return Err(format!("Binance klines failed: {body}"));
            }
            let val: Value = resp.json().await.map_err(|e| e.to_string())?;
            Ok(val.as_array().cloned().unwrap_or_default())
        })
    }

    fn get_user_trades(
        &self,
        symbol: &str,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<Value>, String>> {
        let sym = symbol.trim().to_uppercase();
        let lim = limit.clamp(1, 100);
        Box::pin(async move {
            if !self.has_credentials() {
                return Err("Missing Binance API credentials".to_string());
            }
            let val = self
                .signed_get(
                    "/fapi/v1/userTrades",
                    &[("symbol", sym), ("limit", lim.to_string())],
                )
                .await?;
            Ok(val.as_array().cloned().unwrap_or_default())
        })
    }

    fn get_mark_price(&self, symbol: &str) -> BoxFuture<'_, Option<Decimal>> {
        let sym = symbol.trim().to_uppercase();
        Box::pin(async move {
            let base_url = self.config.snapshot().binance_futures_base_url.clone();
            let url = format!("{base_url}/fapi/v1/premiumIndex");
            let resp = self
                .client
                .get(&url)
                .query(&[("symbol", &sym)])
                .send()
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let val: Value = resp.json().await.ok()?;
            val.get("markPrice")
                .and_then(|p| p.as_str())
                .and_then(|s| Decimal::from_str(s.trim()).ok())
        })
    }

    fn create_listen_key(&self) -> BoxFuture<'_, Result<String, String>> {
        Box::pin(async move {
            let cfg = self.config.snapshot();
            if cfg.binance_api_key.is_empty() || cfg.binance_secret_key.is_empty() {
                return Err("Missing Binance API credentials".to_string());
            }
            self.rate_limiter.acquire().await;
            let url = format!("{}/fapi/v1/listenKey", cfg.binance_futures_base_url);
            let resp = self
                .client
                .post(&url)
                .header("X-MBX-APIKEY", &cfg.binance_api_key)
                .send()
                .await
                .map_err(|e| e.to_string())?;
            let status = resp.status();
            let val: Value = resp.json().await.map_err(|e| e.to_string())?;
            if !status.is_success() {
                return Err(val.to_string());
            }
            val.get("listenKey")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .ok_or_else(|| "listenKey missing in response".to_string())
        })
    }

    fn keepalive_listen_key(&self, listen_key: &str) -> BoxFuture<'_, Result<(), String>> {
        let lk = listen_key.to_string();
        Box::pin(async move {
            let cfg = self.config.snapshot();
            if cfg.binance_api_key.is_empty() || cfg.binance_secret_key.is_empty() || lk.is_empty() {
                return Ok(());
            }
            self.rate_limiter.acquire().await;
            let url = format!("{}/fapi/v1/listenKey", cfg.binance_futures_base_url);
            let resp = self
                .client
                .put(&url)
                .header("X-MBX-APIKEY", &cfg.binance_api_key)
                .query(&[("listenKey", &lk)])
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if resp.status().is_success() {
                Ok(())
            } else {
                let body = resp.text().await.unwrap_or_default();
                Err(format!("keepalive listenKey failed: {body}"))
            }
        })
    }

    fn ws_stream_base_url(&self) -> String {
        let base = self.config.snapshot().binance_futures_base_url.to_ascii_lowercase();
        if base.contains("testnet") || base.contains("binancefuture.com") {
            "wss://stream.binancefuture.com".to_string()
        } else {
            "wss://fstream.binance.com/private".to_string()
        }
    }
}
