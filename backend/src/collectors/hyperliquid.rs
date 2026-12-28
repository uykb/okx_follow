use std::{str::FromStr, sync::Arc, time::Duration};

use chrono::Utc;
use rust_decimal::Decimal;
use serde_json::{json, Value};

use crate::{
    error::AppError,
    models::{StandardPositionDTO, TraderProfileDTO},
    plugins::PluginRegistry,
};

pub const DEFAULT_HYPERLIQUID_INFO_URL: &str = "https://api.hyperliquid.xyz/info";

pub fn normalize_hl_address(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

pub fn is_valid_hl_address(raw: &str) -> bool {
    let s = raw.trim();
    if s.len() != 42 {
        return false;
    }
    let Some(hex_part) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) else {
        return false;
    };
    hex_part.chars().all(|c| c.is_ascii_hexdigit())
}

fn parse_dec(v: Option<&Value>) -> Decimal {
    v.and_then(|x| {
        x.as_str()
            .and_then(|s| Decimal::from_str(s.trim()).ok())
            .or_else(|| x.as_f64().and_then(Decimal::from_f64_retain))
            .or_else(|| x.as_i64().map(Decimal::from))
    })
    .unwrap_or(Decimal::ZERO)
}

/// Pure parser for Hyperliquid `clearinghouseState` API response.
pub fn parse_clearinghouse_positions(val: &Value) -> Vec<StandardPositionDTO> {
    let Some(items) = val.get("assetPositions").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let now_ms = Utc::now().timestamp_millis();
    let mut out = Vec::new();

    for entry in items {
        let Some(pos) = entry.get("position") else {
            continue;
        };
        let coin = pos
            .get("coin")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_uppercase())
            .unwrap_or_default();
        if coin.is_empty() {
            continue;
        }
        let szi = parse_dec(pos.get("szi"));
        if szi == Decimal::ZERO {
            continue;
        }

        let pos_side = if szi > Decimal::ZERO { "long" } else { "short" };
        let open_avg_px = parse_dec(pos.get("entryPx"));
        let unrealized_pnl = Some(parse_dec(pos.get("unrealizedPnl")));
        let lev_obj = pos.get("leverage");
        let leverage = lev_obj
            .and_then(|l| l.get("value"))
            .map(|v| parse_dec(Some(v)))
            .filter(|&d| d > Decimal::ZERO)
            .unwrap_or(Decimal::ONE);
        let margin_mode = lev_obj
            .and_then(|l| l.get("type"))
            .and_then(|v| v.as_str())
            .unwrap_or("cross")
            .to_ascii_lowercase();

        let mut raw_data = entry.clone();
        if let Some(obj) = raw_data.as_object_mut() {
            obj.insert(
                "pos".to_string(),
                Value::String(szi.abs().normalize().to_string()),
            );
        }

        out.push(StandardPositionDTO {
            sub_pos_id: format!("hl_{coin}_{pos_side}"),
            inst_id: format!("{coin}-USDT-SWAP"),
            pos_side: pos_side.to_string(),
            open_avg_px,
            open_time: now_ms,
            sub_pos_status: "open".to_string(),
            margin_mode,
            leverage,
            mark_px: None,
            unrealized_pnl,
            pos_size: Some(szi.abs()),
            raw_data,
        });
    }

    out
}

pub struct HyperliquidAdapter {
    http: reqwest::Client,
    plugins: Arc<PluginRegistry>,
    override_url: Option<String>,
}

impl HyperliquidAdapter {
    pub fn new(plugins: Arc<PluginRegistry>) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            .user_agent("OKX-Sentinel-Hyperliquid/1.0")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            plugins,
            override_url: None,
        }
    }

    pub fn with_base_url(mut self, url: impl Into<String>) -> Self {
        self.override_url = Some(url.into());
        self
    }

    fn info_url(&self) -> String {
        if let Some(ref u) = self.override_url {
            return u.clone();
        }
        let cfg = self.plugins.get_config("source.hyperliquid");
        cfg.get("info_url")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
            .unwrap_or(DEFAULT_HYPERLIQUID_INFO_URL)
            .to_string()
    }

    pub async fn verify_address(&self, raw: &str) -> TraderProfileDTO {
        if !is_valid_hl_address(raw) {
            return TraderProfileDTO {
                unique_code: raw.trim().to_string(),
                nick_name: String::new(),
                is_valid: false,
                avatar_url: None,
            };
        }
        let addr = normalize_hl_address(raw);
        let nick_name = format!("HL_{}", &addr[addr.len().saturating_sub(4)..]);
        TraderProfileDTO {
            unique_code: addr,
            nick_name,
            is_valid: true,
            avatar_url: None,
        }
    }

    pub async fn get_current_positions(
        &self,
        address: &str,
    ) -> Result<Vec<StandardPositionDTO>, AppError> {
        let addr = normalize_hl_address(address);
        if !is_valid_hl_address(&addr) {
            return Err(AppError::bad_request(
                42200,
                format!("Invalid Hyperliquid wallet address: {address}"),
            ));
        }

        let url = self.info_url();
        let resp = self
            .http
            .post(&url)
            .json(&json!({
                "type": "clearinghouseState",
                "user": addr,
            }))
            .send()
            .await
            .map_err(|e| AppError::Internal(format!("Hyperliquid request failed: {e}")))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(AppError::Internal(format!(
                "Hyperliquid HTTP {status}: {text}"
            )));
        }

        let val: Value = resp
            .json()
            .await
            .map_err(|e| AppError::Internal(format!("Hyperliquid invalid JSON: {e}")))?;

        Ok(parse_clearinghouse_positions(&val))
    }
}
