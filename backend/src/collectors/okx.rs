use std::{collections::HashMap, str::FromStr, sync::Arc, time::Duration};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use chrono::Utc;
use futures::future::join_all;
use hmac::{Hmac, Mac};
use reqwest::Client;
use rust_decimal::Decimal;
use serde_json::Value;
use sha2::Sha256;
use tokio::sync::RwLock;
use tokio::time::sleep;

use crate::{
    collectors::{binance::OrderExecutionResult, limiter::AsyncRateLimiter},
    config::Settings,
    error::AppError,
    models::{StandardPositionDTO, TraderProfileDTO},
};

type HmacSha256 = Hmac<Sha256>;

pub const OKX_PUBLIC_CURRENT_SUBPOSITIONS: &str = "/api/v5/copytrading/public-current-subpositions";
pub const OKX_PUBLIC_WEEKLY_PNL: &str = "/api/v5/copytrading/public-weekly-pnl";
pub const OKX_PUBLIC_LEAD_TRADERS: &str = "/api/v5/copytrading/public-lead-traders";
pub const OKX_PUBLIC_CONFIG: &str = "/api/v5/copytrading/public-config";
pub const OKX_PUBLIC_INSTRUMENTS: &str = "/api/v5/public/instruments";

pub const OKX_ORBIT_POSITION_CURRENT: &str = "/api/v5/orbit/public/position-current";
pub const OKX_ORBIT_LEADERBOARD: &str = "/api/v5/orbit/public/leaderboard";
pub const OKX_ORBIT_TOP_TRADER_SEARCH: &str = "/api/v5/orbit/top-trader-search";

#[derive(Clone, Debug)]
pub struct OkxSwapInstrumentRules {
    pub ct_val: Decimal,
    pub lot_sz: Decimal,
    pub min_sz: Decimal,
    pub tick_sz: Decimal,
    pub max_lever: i64,
}

#[derive(Clone, Debug)]
struct LeadTraderInfo {
    nick_name: String,
    avatar_url: Option<String>,
}

pub struct OKXResponseParser;

impl OKXResponseParser {
    pub(crate) fn safe_decimal(val: Option<&Value>, default: Decimal) -> Decimal {
        let Some(v) = val else {
            return default;
        };
        if v.is_null() {
            return default;
        }
        if let Some(s) = v.as_str() {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return default;
            }
            return Decimal::from_str(trimmed).unwrap_or(default);
        }
        if let Some(n) = v.as_f64() {
            return Decimal::from_f64_retain(n).unwrap_or(default);
        }
        if let Some(i) = v.as_i64() {
            return Decimal::from(i);
        }
        default
    }

    fn safe_i64(val: Option<&Value>, default: i64) -> i64 {
        let Some(v) = val else {
            return default;
        };
        if let Some(i) = v.as_i64() {
            return i;
        }
        if let Some(s) = v.as_str() {
            let head = s.split('.').next().unwrap_or("").trim();
            if let Ok(parsed) = head.parse::<i64>() {
                return parsed;
            }
        }
        default
    }

    pub fn parse_current_subpositions(raw_list: &[Value]) -> Vec<StandardPositionDTO> {
        let mut out = Vec::with_capacity(raw_list.len());
        for item in raw_list {
            let sub_pos_id = item
                .get("subPosId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let inst_id = item
                .get("instId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if sub_pos_id.is_empty() || inst_id.is_empty() {
                continue;
            }

            let raw_side = item
                .get("posSide")
                .and_then(|v| v.as_str())
                .unwrap_or("long")
                .trim()
                .to_lowercase();
            let pos_val = Self::safe_decimal(
                item.get("subPos").or_else(|| item.get("pos")),
                Decimal::ZERO,
            );
            let pos_side = match raw_side.as_str() {
                "long" | "short" => raw_side,
                "net" | "both" => {
                    if pos_val < Decimal::ZERO {
                        "short".to_string()
                    } else {
                        "long".to_string()
                    }
                }
                _ => "long".to_string(),
            };

            let open_avg_px = Self::safe_decimal(item.get("openAvgPx"), Decimal::ZERO);
            let open_time = Self::safe_i64(item.get("openTime"), 0);
            let sub_pos_status = item
                .get("subPosStatus")
                .and_then(|v| v.as_str())
                .unwrap_or("open")
                .trim()
                .to_lowercase();
            let margin_mode = item
                .get("mgnMode")
                .and_then(|v| v.as_str())
                .unwrap_or("cross")
                .trim()
                .to_lowercase();
            let leverage = Self::safe_decimal(item.get("lever"), Decimal::ONE);
            let mark_px = item
                .get("markPx")
                .map(|v| Self::safe_decimal(Some(v), Decimal::ZERO));
            let unrealized_pnl = item
                .get("pnl")
                .map(|v| Self::safe_decimal(Some(v), Decimal::ZERO));

            out.push(StandardPositionDTO {
                sub_pos_id,
                inst_id,
                pos_side,
                open_avg_px,
                open_time,
                sub_pos_status,
                margin_mode,
                leverage,
                mark_px,
                unrealized_pnl,
                pos_size: Some(pos_val.abs()),
                raw_data: item.clone(),
            });
        }
        out
    }

    pub fn parse_orbit_positions(raw_data: &Value) -> Vec<StandardPositionDTO> {
        let items: &[Value] = if let Some(arr) = raw_data.as_array() {
            if let Some(first) = arr.first() {
                if let Some(pos_data) = first.get("posData").and_then(|v| v.as_array()) {
                    pos_data.as_slice()
                } else {
                    arr.as_slice()
                }
            } else {
                &[]
            }
        } else if let Some(obj) = raw_data.as_object() {
            obj.get("posData")
                .or_else(|| obj.get("data"))
                .and_then(|v| v.as_array())
                .map(|v| v.as_slice())
                .unwrap_or(&[])
        } else {
            &[]
        };

        let mut out = Vec::with_capacity(items.len());
        for item in items {
            if !item.is_object() {
                continue;
            }
            let sub_pos_id = item
                .get("posId")
                .or_else(|| item.get("subPosId"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let inst_id = item
                .get("instId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if sub_pos_id.is_empty() || inst_id.is_empty() {
                continue;
            }

            let raw_side = item
                .get("posSide")
                .and_then(|v| v.as_str())
                .unwrap_or("net")
                .trim()
                .to_lowercase();
            let direction = item
                .get("direction")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_lowercase();
            let pos_val = Self::safe_decimal(
                item.get("pos").or_else(|| item.get("subPos")),
                Decimal::ZERO,
            );

            let pos_side = if direction == "long" || direction == "short" {
                direction
            } else if raw_side == "long" || raw_side == "short" {
                raw_side
            } else if raw_side == "net" || raw_side == "both" {
                if pos_val >= Decimal::ZERO {
                    "long".to_string()
                } else {
                    "short".to_string()
                }
            } else {
                "long".to_string()
            };

            let open_avg_px = Self::safe_decimal(
                item.get("avgPx").or_else(|| item.get("openAvgPx")),
                Decimal::ZERO,
            );
            let open_time = Self::safe_i64(item.get("cTime").or_else(|| item.get("openTime")), 0);
            let leverage = Self::safe_decimal(item.get("lever"), Decimal::ONE);
            let mark_px = Some(Self::safe_decimal(
                item.get("last").or_else(|| item.get("markPx")),
                Decimal::ZERO,
            ));
            let unrealized_pnl = Some(Self::safe_decimal(
                item.get("upl").or_else(|| item.get("pnl")),
                Decimal::ZERO,
            ));
            let margin_mode = item
                .get("mgnMode")
                .or_else(|| item.get("marginMode"))
                .and_then(|v| v.as_str())
                .unwrap_or("isolated")
                .trim()
                .to_lowercase();

            out.push(StandardPositionDTO {
                sub_pos_id,
                inst_id,
                pos_side,
                open_avg_px,
                open_time,
                sub_pos_status: "open".to_string(),
                margin_mode,
                leverage,
                mark_px,
                unrealized_pnl,
                pos_size: Some(pos_val.abs()),
                raw_data: item.clone(),
            });
        }
        out
    }
}

pub struct OKXExchangeAdapter {
    config: Arc<crate::config_store::ConfigStore>,
    client: Client,
    rate_limiter_state: std::sync::RwLock<(usize, u64, Arc<AsyncRateLimiter>)>,
    orbit_alias_cache: RwLock<HashMap<String, String>>,
    lead_traders_cache: RwLock<(i64, HashMap<String, LeadTraderInfo>)>,
    instrument_cache: RwLock<(i64, HashMap<String, OkxSwapInstrumentRules>)>,
}

impl OKXExchangeAdapter {
    pub fn new(settings: &Settings) -> Self {
        Self::with_config(Arc::new(crate::config_store::ConfigStore::from_settings(
            settings.clone(),
        )))
    }

    pub fn with_config(config: Arc<crate::config_store::ConfigStore>) -> Self {
        let cfg = config.snapshot();
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(12))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36")
            .build()
            .unwrap_or_else(|_| Client::new());

        let initial_aliases = cfg.okx_orbit_aliases.clone();

        let calls = cfg.okx_rate_limit_calls.max(1);
        let period_ms = (cfg.okx_rate_limit_period.max(0.2) * 1000.0) as u64;
        let rl = Arc::new(AsyncRateLimiter::new(calls, cfg.okx_rate_limit_period.max(0.2)));

        Self {
            config,
            client,
            rate_limiter_state: std::sync::RwLock::new((calls, period_ms, rl)),
            orbit_alias_cache: RwLock::new(initial_aliases),
            lead_traders_cache: RwLock::new((0, HashMap::new())),
            instrument_cache: RwLock::new((0, HashMap::new())),
        }
    }

    fn current_rate_limiter(&self, cfg: &Settings) -> Arc<AsyncRateLimiter> {
        let calls = cfg.okx_rate_limit_calls.max(1);
        let period_ms = (cfg.okx_rate_limit_period.max(0.2) * 1000.0) as u64;
        {
            let guard = self.rate_limiter_state.read().unwrap_or_else(|e| e.into_inner());
            if guard.0 == calls && guard.1 == period_ms {
                return Arc::clone(&guard.2);
            }
        }
        let mut guard = self.rate_limiter_state.write().unwrap_or_else(|e| e.into_inner());
        if guard.0 != calls || guard.1 != period_ms {
            let rl = Arc::new(AsyncRateLimiter::new(calls, cfg.okx_rate_limit_period.max(0.2)));
            *guard = (calls, period_ms, Arc::clone(&rl));
            rl
        } else {
            Arc::clone(&guard.2)
        }
    }

    pub fn has_credentials(&self) -> bool {
        let cfg = self.config.snapshot();
        !cfg.okx_api_key.is_empty()
            && !cfg.okx_secret_key.is_empty()
            && !cfg.okx_passphrase.is_empty()
    }

    pub async fn seed_swap_ct_val_cache(&self, entries: HashMap<String, Decimal>) {
        let mut norm = HashMap::with_capacity(entries.len());
        for (k, v) in entries {
            let key = k.trim().to_uppercase();
            if !key.is_empty() && v > Decimal::ZERO {
                norm.insert(
                    key,
                    OkxSwapInstrumentRules {
                        ct_val: v,
                        lot_sz: Decimal::from_str("1").unwrap_or(Decimal::ONE),
                        min_sz: Decimal::from_str("1").unwrap_or(Decimal::ONE),
                        tick_sz: Decimal::from_str("0.01").unwrap_or(Decimal::ONE),
                        max_lever: 100,
                    },
                );
            }
        }
        let mut guard = self.instrument_cache.write().await;
        *guard = (Utc::now().timestamp(), norm);
    }

    pub async fn seed_swap_instrument_rules(&self, entries: HashMap<String, OkxSwapInstrumentRules>) {
        let mut norm = HashMap::with_capacity(entries.len());
        for (k, v) in entries {
            let key = k.trim().to_uppercase();
            if !key.is_empty() && v.ct_val > Decimal::ZERO {
                norm.insert(key, v);
            }
        }
        let mut guard = self.instrument_cache.write().await;
        *guard = (Utc::now().timestamp(), norm);
    }

    pub async fn get_swap_instrument_rules(&self, inst_id: &str) -> Option<OkxSwapInstrumentRules> {
        let key = inst_id.trim().to_uppercase();
        if key.is_empty() {
            return None;
        }
        let now = Utc::now().timestamp();
        {
            let guard = self.instrument_cache.read().await;
            if !guard.1.is_empty() && (now - guard.0 < 21_600) {
                return guard.1.get(&key).cloned();
            }
        }

        match self
            .request_json(OKX_PUBLIC_INSTRUMENTS, &[("instType", "SWAP")], false)
            .await
        {
            Ok(payload) => {
                let mut new_map = HashMap::new();
                if let Some(items) = payload.get("data").and_then(|v| v.as_array()) {
                    for item in items {
                        let id = item
                            .get("instId")
                            .and_then(|v| v.as_str())
                            .map(|s| s.trim().to_uppercase())
                            .unwrap_or_default();
                        let ct_val = OKXResponseParser::safe_decimal(item.get("ctVal"), Decimal::ZERO);
                        if !id.is_empty() && ct_val > Decimal::ZERO {
                            let lot_sz = OKXResponseParser::safe_decimal(item.get("lotSz"), Decimal::ONE);
                            let min_sz = OKXResponseParser::safe_decimal(item.get("minSz"), Decimal::ONE);
                            let tick_sz = OKXResponseParser::safe_decimal(item.get("tickSz"), Decimal::from_str("0.01").unwrap_or(Decimal::ONE));
                            let max_lever = OKXResponseParser::safe_i64(item.get("lever"), 50).max(1);
                            new_map.insert(
                                id,
                                OkxSwapInstrumentRules {
                                    ct_val,
                                    lot_sz: if lot_sz > Decimal::ZERO { lot_sz } else { Decimal::ONE },
                                    min_sz: if min_sz > Decimal::ZERO { min_sz } else { Decimal::ONE },
                                    tick_sz: if tick_sz > Decimal::ZERO { tick_sz } else { Decimal::from_str("0.01").unwrap_or(Decimal::ONE) },
                                    max_lever,
                                },
                            );
                        }
                    }
                }
                if !new_map.is_empty() {
                    let result = new_map.get(&key).cloned();
                    let mut guard = self.instrument_cache.write().await;
                    *guard = (now, new_map);
                    return result;
                }
            }
            Err(err) => {
                tracing::warn!(inst_id = %key, error = %err, "Failed to refresh OKX SWAP instrument cache");
            }
        }

        self.instrument_cache.read().await.1.get(&key).cloned()
    }

    pub async fn get_swap_ct_val(&self, inst_id: &str) -> Option<Decimal> {
        self.get_swap_instrument_rules(inst_id)
            .await
            .map(|r| r.ct_val)
    }

    pub async fn get_account_balance(&self) -> Result<Value, String> {
        if !self.has_credentials() {
            return Err("Missing OKX API credentials".to_string());
        }
        self.request_json("/api/v5/account/balance", &[("ccy", "USDT")], true)
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn get_account_positions(&self, inst_id: Option<&str>) -> Result<Vec<Value>, String> {
        if !self.has_credentials() {
            return Err("Missing OKX API credentials".to_string());
        }
        let mut params: Vec<(&str, &str)> = vec![("instType", "SWAP")];
        if let Some(id) = inst_id.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(("instId", id));
        }
        let payload = self
            .request_json("/api/v5/account/positions", &params, true)
            .await
            .map_err(|e| e.to_string())?;
        Ok(payload
            .get("data")
            .and_then(|d| d.as_array())
            .cloned()
            .unwrap_or_default())
    }

    pub async fn set_swap_leverage(
        &self,
        inst_id: &str,
        leverage: i64,
        mgn_mode: &str,
        pos_side: Option<&str>,
    ) -> Result<Value, String> {
        let cfg = self.config.snapshot();
        if cfg.okx_api_key.is_empty()
            || cfg.okx_secret_key.is_empty()
            || cfg.okx_passphrase.is_empty()
        {
            return Err("Missing OKX API credentials".to_string());
        }
        let norm_mgn = if mgn_mode.eq_ignore_ascii_case("isolated") {
            "isolated"
        } else {
            "cross"
        };
        let mut body_map = serde_json::Map::new();
        body_map.insert("instId".to_string(), Value::String(inst_id.trim().to_uppercase()));
        body_map.insert("lever".to_string(), Value::String(leverage.max(1).to_string()));
        body_map.insert("mgnMode".to_string(), Value::String(norm_mgn.to_string()));
        if norm_mgn == "isolated" {
            if let Some(ps) = pos_side.map(|s| s.trim().to_ascii_lowercase()) {
                if matches!(ps.as_str(), "long" | "short") {
                    body_map.insert("posSide".to_string(), Value::String(ps));
                }
            }
        }
        let body_str =
            serde_json::to_string(&Value::Object(body_map)).unwrap_or_else(|_| "{}".to_string());
        let path = "/api/v5/account/set-leverage";
        let url = format!("{}{}", cfg.okx_base_url, path);
        let rl = self.current_rate_limiter(&cfg);
        rl.acquire().await;

        let timeout_dur = Duration::from_secs_f64(cfg.okx_request_timeout.max(2.0));
        let mut req = self
            .client
            .post(&url)
            .timeout(timeout_dur)
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .body(body_str.clone());
        for (k, v) in Self::generate_auth_headers_with_body(&cfg, "POST", path, &body_str) {
            req = req.header(k, v);
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        let status = resp.status();
        let payload: Value = resp.json().await.unwrap_or_else(|_| serde_json::json!({}));
        let code = payload.get("code").and_then(|c| c.as_str()).unwrap_or("");
        if status.is_success() && code == "0" {
            Ok(payload)
        } else {
            let msg = payload
                .get("msg")
                .and_then(|m| m.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("OKX set-leverage failed");
            Err(format!("OKX set-leverage error ({code}): {msg}"))
        }
    }

    pub async fn test_credentials(&self) -> Result<Value, AppError> {
        self.request_json("/api/v5/account/config", &[], true).await
    }

    pub fn is_orbit_trader(code: &str) -> bool {
        let cleaned = code.trim();
        cleaned.len() >= 15 && cleaned.chars().all(|c| c.is_ascii_digit())
    }

    fn generate_auth_headers(
        cfg: &Settings,
        method: &str,
        request_path: &str,
    ) -> Vec<(&'static str, String)> {
        Self::generate_auth_headers_with_body(cfg, method, request_path, "")
    }

    fn generate_auth_headers_with_body(
        cfg: &Settings,
        method: &str,
        request_path: &str,
        body: &str,
    ) -> Vec<(&'static str, String)> {
        if cfg.okx_api_key.is_empty() || cfg.okx_secret_key.is_empty() || cfg.okx_passphrase.is_empty()
        {
            return vec![];
        }
        let ts = Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
        let message = format!("{}{}{}{}", ts, method.to_uppercase(), request_path, body);
        let mut mac =
            HmacSha256::new_from_slice(cfg.okx_secret_key.as_bytes()).expect("HMAC accepts any key");
        mac.update(message.as_bytes());
        let sign = BASE64.encode(mac.finalize().into_bytes());
        vec![
            ("OK-ACCESS-KEY", cfg.okx_api_key.clone()),
            ("OK-ACCESS-SIGN", sign),
            ("OK-ACCESS-TIMESTAMP", ts),
            ("OK-ACCESS-PASSPHRASE", cfg.okx_passphrase.clone()),
        ]
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn place_swap_order(
        &self,
        inst_id: &str,
        side: &str,
        pos_side: &str,
        td_mode: &str,
        quantity: Decimal,
        price: Option<Decimal>,
        reduce_only: bool,
        client_order_id: Option<&str>,
    ) -> OrderExecutionResult {
        let cfg = self.config.snapshot();
        if cfg.okx_api_key.is_empty() || cfg.okx_secret_key.is_empty() || cfg.okx_passphrase.is_empty()
        {
            return OrderExecutionResult {
                success: false,
                data: serde_json::json!({}),
                error: Some("Missing OKX API credentials".to_string()),
                raw: serde_json::json!({}),
            };
        }

        let norm_inst = {
            let up = inst_id.trim().to_uppercase();
            if up.ends_with("-SWAP") {
                up
            } else if let Some(base) = up.strip_suffix("USDT") {
                format!("{base}-USDT-SWAP")
            } else if let Some(base) = up.strip_suffix("USDC") {
                format!("{base}-USDC-SWAP")
            } else {
                up
            }
        };
        let norm_td = if td_mode.eq_ignore_ascii_case("isolated") {
            "isolated"
        } else {
            "cross"
        };
        let norm_side = if side.eq_ignore_ascii_case("sell") {
            "sell"
        } else {
            "buy"
        };
        let norm_pos = pos_side.trim().to_ascii_lowercase();
        let mut body_map = serde_json::Map::new();
        body_map.insert("instId".to_string(), Value::String(norm_inst));
        body_map.insert("tdMode".to_string(), Value::String(norm_td.to_string()));
        body_map.insert("side".to_string(), Value::String(norm_side.to_string()));
        body_map.insert(
            "sz".to_string(),
            Value::String(quantity.normalize().to_string()),
        );
        if let Some(px) = price.filter(|p| *p > Decimal::ZERO) {
            body_map.insert("ordType".to_string(), Value::String("limit".to_string()));
            body_map.insert("px".to_string(), Value::String(px.normalize().to_string()));
        } else {
            body_map.insert("ordType".to_string(), Value::String("market".to_string()));
        }
        if matches!(norm_pos.as_str(), "long" | "short") {
            body_map.insert("posSide".to_string(), Value::String(norm_pos));
        } else if reduce_only {
            body_map.insert("reduceOnly".to_string(), Value::Bool(true));
        }
        if let Some(cid) = client_order_id {
            let clean: String = cid
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(32)
                .collect();
            if !clean.is_empty() {
                body_map.insert("clOrdId".to_string(), Value::String(clean));
            }
        }

        let body_str = serde_json::to_string(&Value::Object(body_map)).unwrap_or_else(|_| "{}".to_string());
        let path = "/api/v5/trade/order";
        let url = format!("{}{}", cfg.okx_base_url, path);
        let rl = self.current_rate_limiter(&cfg);
        rl.acquire().await;

        let timeout_dur = Duration::from_secs_f64(cfg.okx_request_timeout.max(2.0));
        let mut req = self
            .client
            .post(&url)
            .timeout(timeout_dur)
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .body(body_str.clone());
        for (k, v) in Self::generate_auth_headers_with_body(&cfg, "POST", path, &body_str) {
            req = req.header(k, v);
        }

        match req.send().await {
            Ok(resp) => {
                let status = resp.status();
                let payload: Value = resp.json().await.unwrap_or_else(|_| serde_json::json!({}));
                let okx_code = payload.get("code").and_then(|c| c.as_str()).unwrap_or("");
                let first = payload
                    .get("data")
                    .and_then(|d| d.as_array())
                    .and_then(|a| a.first())
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!({}));
                let item_code = first.get("sCode").and_then(|c| c.as_str()).unwrap_or("0");
                if status.is_success() && okx_code == "0" && item_code == "0" {
                    OrderExecutionResult {
                        success: true,
                        data: first,
                        error: None,
                        raw: payload,
                    }
                } else {
                    let msg = first
                        .get("sMsg")
                        .and_then(|m| m.as_str())
                        .filter(|s| !s.is_empty())
                        .or_else(|| payload.get("msg").and_then(|m| m.as_str()))
                        .unwrap_or("OKX swap order failed")
                        .to_string();
                    OrderExecutionResult {
                        success: false,
                        data: first,
                        error: Some(msg),
                        raw: payload,
                    }
                }
            }
            Err(e) => OrderExecutionResult {
                success: false,
                data: serde_json::json!({}),
                error: Some(e.to_string()),
                raw: serde_json::json!({}),
            },
        }
    }

    async fn request_json(
        &self,
        endpoint: &str,
        params: &[(&str, &str)],
        is_auth: bool,
    ) -> Result<Value, AppError> {
        let mut query = String::new();
        if !params.is_empty() {
            let encoded: Vec<String> = params
                .iter()
                .map(|(k, v)| format!("{}={}", urlencoding::encode(k), urlencoding::encode(v)))
                .collect();
            query = format!("?{}", encoded.join("&"));
        }
        let cfg = self.config.snapshot();
        let rl = self.current_rate_limiter(&cfg);
        let timeout_dur = Duration::from_secs_f64(cfg.okx_request_timeout.max(2.0));
        let path_with_query = format!("{endpoint}{query}");
        let url = format!("{}{}", cfg.okx_base_url, path_with_query);

        let backoff_ms = [500u64, 1000, 2000];
        for (attempt, delay) in backoff_ms.iter().enumerate() {
            rl.acquire().await;
            let mut req = self
                .client
                .get(&url)
                .timeout(timeout_dur)
                .header("Accept", "application/json");
            if is_auth {
                for (k, v) in Self::generate_auth_headers(&cfg, "GET", &path_with_query) {
                    req = req.header(k, v);
                }
            }

            match req.send().await {
                Ok(resp) => {
                    let status = resp.status();
                    if status.as_u16() == 429 {
                        tracing::warn!(endpoint, attempt, "OKX returned HTTP 429");
                        if attempt < backoff_ms.len() - 1 {
                            sleep(Duration::from_millis(*delay)).await;
                            continue;
                        }
                        return Err(AppError::rate_limit("OKX rate limit exceeded"));
                    }
                    if status.is_server_error() {
                        if attempt < backoff_ms.len() - 1 {
                            sleep(Duration::from_millis(*delay)).await;
                            continue;
                        }
                        return Err(AppError::upstream(status.as_u16() as i32, status.to_string()));
                    }
                    let payload: Value = resp.json().await?;
                    let okx_code = payload
                        .get("code")
                        .and_then(|c| c.as_str())
                        .unwrap_or("0");
                    if okx_code != "0" {
                        let msg = payload
                            .get("msg")
                            .and_then(|m| m.as_str())
                            .unwrap_or("Unknown OKX API error")
                            .to_string();
                        let code_num = okx_code.parse::<i32>().unwrap_or(500);
                        return Err(AppError::upstream(code_num, msg));
                    }
                    return Ok(payload);
                }
                Err(err) => {
                    tracing::warn!(endpoint, attempt, error = %err, "Network error calling OKX");
                    if attempt < backoff_ms.len() - 1 {
                        sleep(Duration::from_millis(*delay)).await;
                        continue;
                    }
                    return Err(AppError::Http(err));
                }
            }
        }
        Err(AppError::upstream(500, "Max retry attempts reached"))
    }

    pub async fn resolve_trader_code(&self, raw_input: &str) -> String {
        let mut raw = raw_input.trim().to_string();

        if raw.contains("oyidl.co") || raw.contains("okx.com/ul/") {
            if let Ok(resp) = self
                .client
                .get(&raw)
                .timeout(Duration::from_secs(5))
                .send()
                .await
            {
                raw = resp.url().to_string();
            }
        }

        if let Some(code) = extract_param_value(&raw, "uniqueName=", |c| c.is_ascii_alphanumeric())
            .or_else(|| extract_param_value(&raw, "uniqueCode=", |c| c.is_ascii_alphanumeric()))
            .or_else(|| extract_param_value(&raw, "/copy-trading/account/", |c| c.is_ascii_alphanumeric()))
            .or_else(|| extract_param_value(&raw, "authorId=", |c| c.is_ascii_digit()))
            .or_else(|| extract_param_value(&raw, "/orbit/user/", |c| c.is_ascii_digit()))
        {
            return code;
        }

        if raw.contains('/') && !raw.chars().all(|c| c.is_ascii_digit()) {
            let no_q = raw.split('?').next().unwrap_or(&raw);
            if let Some(last) = no_q.split('/').next_back() {
                raw = last.trim().to_string();
            }
        }
        raw
    }

    async fn scrape_app_state(&self, url: &str) -> Option<Value> {
        let resp = self
            .client
            .get(url)
            .timeout(Duration::from_secs(4))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let html = resp.text().await.ok()?;
        let json_str = extract_app_state_json(&html)?;
        serde_json::from_str::<Value>(json_str).ok()
    }

    pub async fn verify_orbit_trader(&self, author_id: &str) -> TraderProfileDTO {
        let cfg = self.config.snapshot();
        let url = format!("{}/orbit/user/{}", cfg.okx_base_url, author_id);
        if let Ok(resp) = self
            .client
            .get(&url)
            .timeout(Duration::from_secs(5))
            .header("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(html) = resp.text().await {
                    let avatar = extract_app_state_json(&html)
                        .and_then(|s| serde_json::from_str::<Value>(s).ok())
                        .and_then(|data| {
                            data["appContext"]["initialProps"]["orbit"]["authorDetail"]
                                .get("portrait")
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string())
                        });
                    if let Some(nick) = extract_orbit_nickname_from_html(&html) {
                        return TraderProfileDTO {
                            unique_code: author_id.to_string(),
                            nick_name: nick,
                            is_valid: true,
                            avatar_url: avatar,
                        };
                    }
                }
            }
        }

        if !cfg.okx_api_key.is_empty() {
            if let Ok(payload) = self
                .request_json(
                    OKX_ORBIT_LEADERBOARD,
                    &[("authorIds", author_id), ("sortBy", "pnl"), ("period", "90")],
                    true,
                )
                .await
            {
                if let Some(first) = payload.get("data").and_then(|d| d.as_array()).and_then(|a| a.first()) {
                    let nick = first
                        .get("nickName")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if !nick.is_empty() {
                        return TraderProfileDTO {
                            unique_code: author_id.to_string(),
                            nick_name: nick,
                            is_valid: true,
                            avatar_url: None,
                        };
                    }
                }
            }
        }

        TraderProfileDTO {
            unique_code: author_id.to_string(),
            nick_name: format!("实盘_{}", &author_id[author_id.len().saturating_sub(4)..]),
            is_valid: true,
            avatar_url: None,
        }
    }

    pub async fn get_orbit_positions(&self, author_id: &str) -> Result<Vec<StandardPositionDTO>, AppError> {
        let cfg = self.config.snapshot();
        if cfg.okx_api_key.is_empty() {
            tracing::warn!(
                author_id,
                "Cannot query Orbit positions: OKX_API_KEY is not configured"
            );
            return Err(AppError::upstream(
                401,
                "OKX_API_KEY is not configured for Orbit positions",
            ));
        }
        match self
            .request_json(OKX_ORBIT_POSITION_CURRENT, &[("authorId", author_id)], true)
            .await
        {
            Ok(payload) => Ok(OKXResponseParser::parse_orbit_positions(&payload["data"])),
            Err(err) => {
                tracing::error!(author_id, error = %err, "Error fetching orbit positions");
                Err(err)
            }
        }
    }

    pub async fn resolve_orbit_author_id(&self, code: &str) -> Option<String> {
        let cleaned = code.trim();
        if Self::is_orbit_trader(cleaned) {
            return Some(cleaned.to_string());
        }
        if let Some(aid) = self.orbit_alias_cache.read().await.get(cleaned).cloned() {
            return Some(aid);
        }

        let cfg = self.config.snapshot();
        let url = format!("{}/zh-hans/copy-trading/account/{}", cfg.okx_base_url, cleaned);
        let data = self.scrape_app_state(&url).await?;
        let nick = data["appContext"]["initialProps"]["preProcess"]["leaderAccountInfo"]["nickName"]
            .as_str()?
            .trim();
        if nick.is_empty() || cfg.okx_api_key.is_empty() {
            return None;
        }
        let search_res = self
            .request_json(OKX_ORBIT_TOP_TRADER_SEARCH, &[("keyword", nick)], true)
            .await
            .ok()?;
        let items = search_res.get("data")?.as_array()?;
        for item in items {
            let item_nick = item.get("nickName").and_then(|v| v.as_str()).unwrap_or("").trim();
            if item_nick.eq_ignore_ascii_case(nick) {
                if let Some(aid) = item.get("authorId").and_then(|v| v.as_str()) {
                    let real_aid = aid.to_string();
                    self.orbit_alias_cache
                        .write()
                        .await
                        .insert(cleaned.to_string(), real_aid.clone());
                    return Some(real_aid);
                }
            }
        }
        None
    }

    pub async fn get_current_positions(
        &self,
        unique_code: &str,
    ) -> Result<Vec<StandardPositionDTO>, AppError> {
        if Self::is_orbit_trader(unique_code) {
            return self.get_orbit_positions(unique_code).await;
        }

        if let Some(aid) = self.orbit_alias_cache.read().await.get(unique_code).cloned() {
            return self.get_orbit_positions(&aid).await;
        }

        match self
            .request_json(OKX_PUBLIC_CURRENT_SUBPOSITIONS, &[("uniqueCode", unique_code)], false)
            .await
        {
            Ok(payload) => {
                let list = payload
                    .get("data")
                    .and_then(|v| v.as_array())
                    .map(|v| v.as_slice())
                    .unwrap_or(&[]);
                Ok(OKXResponseParser::parse_current_subpositions(list))
            }
            Err(AppError::Business { code, .. }) if matches!(code, 59243 | 59269 | 60004) => {
                if let Some(aid) = self.resolve_orbit_author_id(unique_code).await {
                    return self.get_orbit_positions(&aid).await;
                }
                Err(AppError::upstream(
                    code,
                    format!("OKX error {code} and Orbit authorId resolution failed"),
                ))
            }
            Err(err) => {
                if let Some(aid) = self.resolve_orbit_author_id(unique_code).await {
                    return self.get_orbit_positions(&aid).await;
                }
                Err(err)
            }
        }
    }

    async fn get_lead_traders_directory(&self) -> HashMap<String, LeadTraderInfo> {
        let now = Utc::now().timestamp();
        {
            let guard = self.lead_traders_cache.read().await;
            if !guard.1.is_empty() && (now - guard.0 < 900) {
                return guard.1.clone();
            }
        }

        let futures_vec = (1..=15).map(|p| async move {
            let p_str = p.to_string();
            self.request_json(
                OKX_PUBLIC_LEAD_TRADERS,
                &[("instType", "SWAP"), ("page", &p_str)],
                false,
            )
            .await
        });
        let results = join_all(futures_vec).await;
        let mut new_map = HashMap::new();
        for res in results.into_iter().flatten() {
            if let Some(ranks) = res
                .get("data")
                .and_then(|d| d.as_array())
                .and_then(|a| a.first())
                .and_then(|f| f.get("ranks"))
                .and_then(|r| r.as_array())
            {
                for item in ranks {
                    if let Some(code) = item.get("uniqueCode").and_then(|v| v.as_str()) {
                        let nick = item
                            .get("nickName")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        let avatar = item
                            .get("portLink")
                            .or_else(|| item.get("portrait"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());
                        new_map.insert(
                            code.to_string(),
                            LeadTraderInfo {
                                nick_name: nick,
                                avatar_url: avatar,
                            },
                        );
                    }
                }
            }
        }

        if !new_map.is_empty() {
            let mut guard = self.lead_traders_cache.write().await;
            *guard = (now, new_map.clone());
            return new_map;
        }
        self.lead_traders_cache.read().await.1.clone()
    }

    pub async fn verify_trader(&self, raw_input: &str) -> TraderProfileDTO {
        let cleaned_code = self.resolve_trader_code(raw_input).await;
        let tail = &cleaned_code[cleaned_code.len().saturating_sub(4)..];

        // 0. Fast-path Orbit traders (avoid 15-page lead directory scan & duplicate scrapes)
        if Self::is_orbit_trader(&cleaned_code) {
            return self.verify_orbit_trader(&cleaned_code).await;
        }

        // 1. Check already-warm lead traders cache (0ms hit)
        if let Some(info) = self
            .lead_traders_cache
            .read()
            .await
            .1
            .get(&cleaned_code)
            .cloned()
        {
            let nick = if info.nick_name.is_empty() {
                format!("带单交易员_{tail}")
            } else {
                info.nick_name
            };
            return TraderProfileDTO {
                unique_code: cleaned_code,
                nick_name: nick,
                is_valid: true,
                avatar_url: info.avatar_url,
            };
        }

        // 2. Public weekly PnL
        if let Ok(payload) = self
            .request_json(OKX_PUBLIC_WEEKLY_PNL, &[("uniqueCode", &cleaned_code)], false)
            .await
        {
            if payload
                .get("data")
                .and_then(|d| d.as_array())
                .map(|a| !a.is_empty())
                .unwrap_or(false)
            {
                let (nick, avatar) = self
                    .try_lookup_lead_trader_nick(&cleaned_code, &format!("带单交易员_{tail}"))
                    .await;
                return TraderProfileDTO {
                    unique_code: cleaned_code.clone(),
                    nick_name: nick,
                    is_valid: true,
                    avatar_url: avatar,
                };
            }
        }

        // 3. Generic/Spot config endpoint
        if let Ok(payload) = self
            .request_json(OKX_PUBLIC_CONFIG, &[("uniqueCode", &cleaned_code)], false)
            .await
        {
            if payload
                .get("data")
                .and_then(|d| d.as_array())
                .map(|a| !a.is_empty())
                .unwrap_or(false)
            {
                let (nick, avatar) = self
                    .try_lookup_lead_trader_nick(&cleaned_code, &format!("现货带单_{tail}"))
                    .await;
                return TraderProfileDTO {
                    unique_code: cleaned_code.clone(),
                    nick_name: nick,
                    is_valid: true,
                    avatar_url: avatar,
                };
            }
        }

        // 4. Copy-trading account -> Orbit resolution
        if let Some(aid) = self.resolve_orbit_author_id(&cleaned_code).await {
            let profile = self.verify_orbit_trader(&aid).await;
            if profile.is_valid {
                return TraderProfileDTO {
                    unique_code: cleaned_code,
                    nick_name: profile.nick_name,
                    is_valid: true,
                    avatar_url: profile.avatar_url,
                };
            }
        }

        // 5. Fallback: refresh full lead traders directory only if still unresolved
        let dir = self.get_lead_traders_directory().await;
        if let Some(info) = dir.get(&cleaned_code) {
            let nick = if info.nick_name.is_empty() {
                format!("带单交易员_{tail}")
            } else {
                info.nick_name.clone()
            };
            return TraderProfileDTO {
                unique_code: cleaned_code,
                nick_name: nick,
                is_valid: true,
                avatar_url: info.avatar_url.clone(),
            };
        }

        TraderProfileDTO {
            unique_code: cleaned_code,
            nick_name: String::new(),
            is_valid: false,
            avatar_url: None,
        }
    }

    async fn try_lookup_lead_trader_nick(
        &self,
        code: &str,
        fallback: &str,
    ) -> (String, Option<String>) {
        if let Some(info) = self.lead_traders_cache.read().await.1.get(code).cloned() {
            let nick = if info.nick_name.is_empty() {
                fallback.to_string()
            } else {
                info.nick_name
            };
            return (nick, info.avatar_url);
        }
        if let Ok(dir) =
            tokio::time::timeout(Duration::from_secs(4), self.get_lead_traders_directory()).await
        {
            if let Some(info) = dir.get(code) {
                let nick = if info.nick_name.is_empty() {
                    fallback.to_string()
                } else {
                    info.nick_name.clone()
                };
                return (nick, info.avatar_url.clone());
            }
        }
        (fallback.to_string(), None)
    }

    pub async fn get_ticker_price(&self, inst_id: &str) -> Option<Decimal> {
        let trimmed = inst_id.trim();
        if trimmed.is_empty() {
            return None;
        }
        let payload = self
            .request_json("/api/v5/market/ticker", &[("instId", trimmed)], false)
            .await
            .ok()?;
        let item = payload.get("data")?.as_array()?.first()?;
        let last = OKXResponseParser::safe_decimal(item.get("last"), Decimal::ZERO);
        if last > Decimal::ZERO {
            return Some(last);
        }
        let mark_px = OKXResponseParser::safe_decimal(item.get("markPx"), Decimal::ZERO);
        if mark_px > Decimal::ZERO {
            Some(mark_px)
        } else {
            None
        }
    }
}

fn extract_param_value(raw: &str, prefix: &str, pred: impl Fn(char) -> bool) -> Option<String> {
    let idx = raw.find(prefix)?;
    let tail = &raw[idx + prefix.len()..];
    let val: String = tail.chars().take_while(|c| pred(*c)).collect();
    if val.is_empty() {
        None
    } else {
        Some(val)
    }
}

fn extract_app_state_json(html: &str) -> Option<&str> {
    let mut search_from = 0usize;
    while let Some(rel_start) = html[search_from..].find("<script") {
        let tag_start = search_from + rel_start;
        let tag_end_rel = html[tag_start..].find('>')?;
        let tag_end = tag_start + tag_end_rel;
        let tag = &html[tag_start..=tag_end];
        let is_app_state = tag.contains("id=\"appState\"") || tag.contains("id='appState'");
        let content_start = tag_end + 1;
        let close_rel = html[content_start..].find("</script>")?;
        let content_end = content_start + close_rel;
        if is_app_state {
            return Some(&html[content_start..content_end]);
        }
        search_from = content_end + "</script>".len();
    }
    None
}

fn decode_basic_html_entities(raw: &str) -> String {
    raw.replace("&#x27;", "'")
        .replace("&#X27;", "'")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn extract_tag_inner_ascii_ci(html: &str, open_prefix: &str, close_tag: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start_idx = lower.find(open_prefix)?;
    let gt_rel = lower[start_idx..].find('>')?;
    let content_start = start_idx + gt_rel + 1;
    let end_rel = lower[content_start..].find(close_tag)?;
    Some(html[content_start..content_start + end_rel].to_string())
}

fn extract_meta_content(html: &str, attr_needle: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut search_from = 0usize;
    while let Some(rel) = lower[search_from..].find("<meta") {
        let tag_start = search_from + rel;
        let Some(gt_rel) = lower[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + gt_rel;
        let tag_orig = &html[tag_start..=tag_end];
        let tag_low = &lower[tag_start..=tag_end];
        search_from = tag_end + 1;
        if !tag_low.contains(attr_needle) {
            continue;
        }
        let Some(c_idx) = tag_low.find("content=") else {
            continue;
        };
        let after = &tag_orig[c_idx + "content=".len()..];
        let quote = after.chars().next()?;
        if quote == '"' || quote == '\'' {
            let inner = &after[quote.len_utf8()..];
            if let Some(end) = inner.find(quote) {
                return Some(inner[..end].to_string());
            }
        }
    }
    None
}

fn parse_orbit_profile_title(raw_title: &str) -> Option<String> {
    let decoded = decode_basic_html_entities(raw_title);
    let trimmed = decoded.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let nick = if let Some(idx) = lower.find("'s profile") {
        trimmed[..idx].trim()
    } else {
        let idx = trimmed.find("的个人资料")?;
        trimmed[..idx].trim()
    };
    if nick.is_empty()
        || nick.eq_ignore_ascii_case("okx")
        || nick == "欧易"
        || nick.eq_ignore_ascii_case("trade crypto")
    {
        return None;
    }
    Some(nick.to_string())
}

fn extract_orbit_nickname_from_html(html: &str) -> Option<String> {
    // 1. Legacy appState JSON payload
    if let Some(json_str) = extract_app_state_json(html) {
        if let Ok(data) = serde_json::from_str::<Value>(json_str) {
            let orbit = &data["appContext"]["initialProps"]["orbit"];
            let detail = &orbit["authorDetail"];
            let user_info = &orbit["profileUserInfo"];
            if let Some(nick) = detail
                .get("nickName")
                .or_else(|| user_info.get("nickName"))
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                return Some(nick);
            }
        }
    }

    // 2. Modern SSR <title>, og:title, or twitter:title metadata
    for candidate in [
        extract_tag_inner_ascii_ci(html, "<title", "</title>"),
        extract_meta_content(html, "property=\"og:title\"")
            .or_else(|| extract_meta_content(html, "property='og:title'")),
        extract_meta_content(html, "name=\"twitter:title\"")
            .or_else(|| extract_meta_content(html, "name='twitter:title'")),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(nick) = parse_orbit_profile_title(&candidate) {
            return Some(nick);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{
        extract_app_state_json, extract_orbit_nickname_from_html, extract_param_value,
    };

    #[test]
    fn test_extract_param_variants() {
        assert_eq!(
            extract_param_value("https://www.okx.com/copy-trading?uniqueName=1D3C97AE1445E81F&foo=1", "uniqueName=", |c| c.is_ascii_alphanumeric()),
            Some("1D3C97AE1445E81F".to_string())
        );
        assert_eq!(
            extract_param_value("https://www.okx.com/copy-trading?uniqueCode=ABCD1234", "uniqueCode=", |c| c.is_ascii_alphanumeric()),
            Some("ABCD1234".to_string())
        );
        assert_eq!(
            extract_param_value("https://www.okx.com/copy-trading/account/XYZ789?tab=pos", "/copy-trading/account/", |c| c.is_ascii_alphanumeric()),
            Some("XYZ789".to_string())
        );
        assert_eq!(
            extract_param_value("https://www.okx.com/orbit?authorId=872859615007289344&x=2", "authorId=", |c| c.is_ascii_digit()),
            Some("872859615007289344".to_string())
        );
        assert_eq!(
            extract_param_value("https://www.okx.com/orbit/user/872859615007289344/positions", "/orbit/user/", |c| c.is_ascii_digit()),
            Some("872859615007289344".to_string())
        );
    }

    #[test]
    fn test_extract_app_state_json_quotes() {
        let h1 = r#"<html><script>var x=1;</script><script type="application/json" id="appState">{"ok":true}</script></html>"#;
        assert_eq!(extract_app_state_json(h1), Some(r#"{"ok":true}"#));

        let h2 = r#"<html><script id='appState'>{"nested":123}</script></html>"#;
        assert_eq!(extract_app_state_json(h2), Some(r#"{"nested":123}"#));

        let h3 = r#"<html><script id="other">{}</script></html>"#;
        assert_eq!(extract_app_state_json(h3), None);
    }

    #[test]
    fn test_extract_orbit_nickname_from_html_variants() {
        let en = r#"<html><head><title>逍遥散人（元婴中期）&#x27;s Profile | OKX</title></head></html>"#;
        assert_eq!(
            extract_orbit_nickname_from_html(en),
            Some("逍遥散人（元婴中期）".to_string())
        );

        let zh = r#"<html><head><title>逍遥散人（元婴中期） 的个人资料 | 欧易</title></head></html>"#;
        assert_eq!(
            extract_orbit_nickname_from_html(zh),
            Some("逍遥散人（元婴中期）".to_string())
        );

        let og = r#"<html><head><meta property="og:title" content="Alice &amp; Bob&#39;s Profile | OKX"/></head></html>"#;
        assert_eq!(
            extract_orbit_nickname_from_html(og),
            Some("Alice & Bob".to_string())
        );

        let generic = r#"<html><head><title> Trade Crypto Trading Profile | OKX</title></head></html>"#;
        assert_eq!(extract_orbit_nickname_from_html(generic), None);

        let legacy = r#"<html><script id="appState">{"appContext":{"initialProps":{"orbit":{"authorDetail":{"nickName":"LegacyNick"}}}}}</script></html>"#;
        assert_eq!(
            extract_orbit_nickname_from_html(legacy),
            Some("LegacyNick".to_string())
        );
    }
}
