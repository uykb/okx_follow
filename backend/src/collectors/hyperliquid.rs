use std::{collections::HashMap, str::FromStr, sync::Arc, time::Duration};

use chrono::Utc;
use k256::ecdsa::SigningKey;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sha3::Keccak256;
use tokio::sync::RwLock;

use crate::{
    collectors::binance::OrderExecutionResult,
    error::AppError,
    models::{StandardPositionDTO, TraderProfileDTO},
    plugins::PluginRegistry,
};

pub const DEFAULT_HYPERLIQUID_INFO_URL: &str = "https://api.hyperliquid.xyz/info";
pub const DEFAULT_HYPERLIQUID_EXCHANGE_URL: &str = "https://api.hyperliquid.xyz/exchange";

#[derive(Clone, Debug)]
pub struct HlAssetMeta {
    pub asset_index: u32,
    pub sz_decimals: u32,
    pub max_leverage: u32,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct HlSignature {
    pub r: String,
    pub s: String,
    pub v: u8,
}

// Strict field order required by Hyperliquid L1 msgpack (`rmp_serde::to_vec_named`) hashing.
#[derive(Clone, Debug, Serialize)]
pub struct HlLimitTifWire {
    pub tif: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct HlOrderTypeWire {
    pub limit: HlLimitTifWire,
}

#[derive(Clone, Debug, Serialize)]
pub struct HlOrderWire {
    pub a: u32,
    pub b: bool,
    pub p: String,
    pub s: String,
    pub r: bool,
    pub t: HlOrderTypeWire,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub c: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct HlOrderAction {
    #[serde(rename = "type")]
    pub action_type: String,
    pub orders: Vec<HlOrderWire>,
    pub grouping: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct HlUpdateLeverageAction {
    #[serde(rename = "type")]
    pub action_type: String,
    pub asset: u32,
    #[serde(rename = "isCross")]
    pub is_cross: bool,
    pub leverage: u32,
}

fn keccak256(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Keccak256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

fn decode_private_key(raw: &str) -> Result<SigningKey, String> {
    let trimmed = raw.trim();
    let hex_str = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if hex_str.len() != 64 || !hex_str.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("Hyperliquid private key must be 32-byte hex (64 hex chars)".to_string());
    }
    let bytes = hex::decode(hex_str).map_err(|e| format!("Invalid private key hex: {e}"))?;
    SigningKey::from_slice(&bytes).map_err(|e| format!("Invalid secp256k1 private key: {e}"))
}

fn decode_address_20(raw: &str) -> Result<[u8; 20], String> {
    if !is_valid_hl_address(raw) {
        return Err(format!("Invalid Hyperliquid address: {raw}"));
    }
    let trimmed = raw.trim();
    let hex_str = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    let bytes = hex::decode(hex_str).map_err(|e| format!("Invalid address hex: {e}"))?;
    let mut arr = [0u8; 20];
    arr.copy_from_slice(&bytes);
    Ok(arr)
}

pub fn derive_eth_address(private_key_hex: &str) -> Result<String, String> {
    let signing_key = decode_private_key(private_key_hex)?;
    let verifying = signing_key.verifying_key();
    let encoded = verifying.to_encoded_point(false);
    let uncompressed = encoded.as_bytes();
    if uncompressed.len() != 65 || uncompressed[0] != 0x04 {
        return Err("Unexpected secp256k1 public key encoding".to_string());
    }
    let hash = keccak256(&uncompressed[1..]);
    Ok(format!("0x{}", hex::encode(&hash[12..])))
}

pub fn make_hl_cloid(seed: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(seed.as_bytes());
    let digest = hasher.finalize();
    format!("0x{}", hex::encode(&digest[..16]))
}

pub fn format_hl_size(qty: Decimal, sz_decimals: u32) -> Decimal {
    if qty <= Decimal::ZERO {
        return Decimal::ZERO;
    }
    qty.round_dp_with_strategy(sz_decimals, RoundingStrategy::ToZero)
        .normalize()
}

pub fn format_hl_price(price: Decimal, sz_decimals: u32) -> String {
    if price <= Decimal::ZERO {
        return "0".to_string();
    }
    if price.fract().is_zero() {
        return price.round().normalize().to_string();
    }
    let max_dp = 6u32.saturating_sub(sz_decimals);
    let mut exp: i32 = 0;
    let mut scaled = price;
    let ten = Decimal::from(10);
    while scaled >= ten {
        scaled /= ten;
        exp += 1;
    }
    while scaled < Decimal::ONE {
        scaled *= ten;
        exp -= 1;
    }
    let sig_dp = (4 - exp).max(0) as u32;
    let dp = sig_dp.min(max_dp);
    let rounded = price.round_dp(dp).normalize();
    if rounded.fract().is_zero() {
        rounded.round().normalize().to_string()
    } else {
        rounded.to_string()
    }
}

pub fn compute_hl_connection_id<T: Serialize>(
    action: &T,
    nonce: u64,
    vault_address: Option<&str>,
) -> Result<[u8; 32], String> {
    let mut buf = rmp_serde::to_vec_named(action)
        .map_err(|e| format!("Hyperliquid msgpack serialization failed: {e}"))?;
    buf.extend_from_slice(&nonce.to_be_bytes());
    if let Some(va) = vault_address.map(str::trim).filter(|s| !s.is_empty()) {
        buf.push(0x01);
        buf.extend_from_slice(&decode_address_20(va)?);
    } else {
        buf.push(0x00);
    }
    Ok(keccak256(&buf))
}

pub fn compute_hl_eip712_digest(connection_id: [u8; 32], is_mainnet: bool) -> [u8; 32] {
    let domain_type_hash = keccak256(
        b"EIP712Domain(string name,string version,uint256 chainId,address verifyingContract)",
    );
    let name_hash = keccak256(b"Exchange");
    let version_hash = keccak256(b"1");
    let mut chain_id_bytes = [0u8; 32];
    chain_id_bytes[24..32].copy_from_slice(&1337u64.to_be_bytes());
    let verifying_contract = [0u8; 32];

    let mut domain_buf = Vec::with_capacity(160);
    domain_buf.extend_from_slice(&domain_type_hash);
    domain_buf.extend_from_slice(&name_hash);
    domain_buf.extend_from_slice(&version_hash);
    domain_buf.extend_from_slice(&chain_id_bytes);
    domain_buf.extend_from_slice(&verifying_contract);
    let domain_separator = keccak256(&domain_buf);

    let agent_type_hash = keccak256(b"Agent(string source,bytes32 connectionId)");
    let source_hash = keccak256(if is_mainnet { b"a" } else { b"b" });

    let mut struct_buf = Vec::with_capacity(96);
    struct_buf.extend_from_slice(&agent_type_hash);
    struct_buf.extend_from_slice(&source_hash);
    struct_buf.extend_from_slice(&connection_id);
    let struct_hash = keccak256(&struct_buf);

    let mut digest_buf = Vec::with_capacity(66);
    digest_buf.push(0x19);
    digest_buf.push(0x01);
    digest_buf.extend_from_slice(&domain_separator);
    digest_buf.extend_from_slice(&struct_hash);
    keccak256(&digest_buf)
}

pub fn sign_l1_action<T: Serialize>(
    private_key_hex: &str,
    action: &T,
    nonce: u64,
    vault_address: Option<&str>,
    is_mainnet: bool,
) -> Result<HlSignature, String> {
    let signing_key = decode_private_key(private_key_hex)?;
    let connection_id = compute_hl_connection_id(action, nonce, vault_address)?;
    let digest = compute_hl_eip712_digest(connection_id, is_mainnet);
    let (sig, rec_id) = signing_key
        .sign_prehash_recoverable(&digest)
        .map_err(|e| format!("ECDSA signing failed: {e}"))?;
    let bytes = sig.to_bytes();
    Ok(HlSignature {
        r: format!("0x{}", hex::encode(&bytes[..32])),
        s: format!("0x{}", hex::encode(&bytes[32..64])),
        v: 27u8 + rec_id.to_byte(),
    })
}

pub fn hl_is_mainnet_url(exchange_url: &str) -> bool {
    !exchange_url.trim().to_ascii_lowercase().contains("testnet")
}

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
        normalize_hl_raw_data(&mut raw_data);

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

fn hl_opt_dec(v: Option<&Value>) -> Option<Decimal> {
    v.and_then(|x| {
        if let Some(s) = x.as_str() {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Decimal::from_str(trimmed).ok()
            }
        } else if let Some(n) = x.as_i64() {
            Some(Decimal::from(n))
        } else if let Some(u) = x.as_u64() {
            Some(Decimal::from(u))
        } else if x.is_number() {
            Decimal::from_str(&x.to_string()).ok()
        } else {
            None
        }
    })
}

pub fn normalize_hl_raw_data(raw_data: &mut Value) -> bool {
    let before = raw_data.clone();
    let Some(pos_obj) = raw_data.get("position").cloned() else {
        return false;
    };
    let upl = hl_opt_dec(pos_obj.get("unrealizedPnl"));
    let margin = hl_opt_dec(pos_obj.get("marginUsed"));
    let roi = hl_opt_dec(pos_obj.get("returnOnEquity"));
    let pos_val = hl_opt_dec(pos_obj.get("positionValue")).map(|d| d.abs());
    let szi = hl_opt_dec(pos_obj.get("szi")).map(|d| d.abs());

    let Some(obj) = raw_data.as_object_mut() else {
        return false;
    };
    fn is_missing(obj: &serde_json::Map<String, Value>, k: &str) -> bool {
        obj.get(k)
            .map(|v| v.is_null() || v.as_str().map(|s| s.trim().is_empty()).unwrap_or(false))
            .unwrap_or(true)
    }
    if is_missing(obj, "upl") {
        if let Some(u) = upl {
            obj.insert("upl".to_string(), Value::String(u.round_dp(4).normalize().to_string()));
        }
    }
    if is_missing(obj, "margin") {
        if let Some(m) = margin.filter(|d| *d > Decimal::ZERO) {
            obj.insert("margin".to_string(), Value::String(m.round_dp(2).to_string()));
        }
    }
    if is_missing(obj, "uplRatio") {
        if let Some(r) = roi {
            obj.insert("uplRatio".to_string(), Value::String(r.round_dp(6).normalize().to_string()));
        }
    }
    if is_missing(obj, "notionalUsd") {
        if let Some(nv) = pos_val.filter(|d| *d > Decimal::ZERO) {
            obj.insert("notionalUsd".to_string(), Value::String(nv.round_dp(2).to_string()));
        }
    }
    if is_missing(obj, "markPx") {
        if let (Some(nv), Some(qty)) = (pos_val, szi) {
            if nv > Decimal::ZERO && qty > Decimal::ZERO {
                obj.insert("markPx".to_string(), Value::String((nv / qty).round_dp(6).normalize().to_string()));
            }
        }
    }
    *raw_data != before
}

pub fn parse_clearinghouse_equity(val: &Value) -> Option<Decimal> {
    let eq = parse_dec(
        val.pointer("/marginSummary/accountValue")
            .or_else(|| val.pointer("/crossMarginSummary/accountValue")),
    );
    if eq > Decimal::ZERO {
        Some(eq)
    } else {
        None
    }
}

pub struct HyperliquidAdapter {
    http: reqwest::Client,
    plugins: Arc<PluginRegistry>,
    override_url: Option<String>,
    meta_cache: RwLock<(i64, HashMap<String, HlAssetMeta>)>,
    equity_cache: RwLock<HashMap<String, (i64, Decimal)>>,
}

impl HyperliquidAdapter {
    pub fn new(plugins: Arc<PluginRegistry>) -> Self {
        let http = crate::net::build_ipv4_http_client(|b| {
            b.connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(10))
                .user_agent("CoinSent-Hyperliquid/1.0")
        });
        Self {
            http,
            plugins,
            override_url: None,
            meta_cache: RwLock::new((0, HashMap::new())),
            equity_cache: RwLock::new(HashMap::new()),
        }
    }

    pub async fn seed_equity_cache(&self, address: &str, equity_usd: Decimal) {
        let addr = normalize_hl_address(address);
        if is_valid_hl_address(&addr) && equity_usd > Decimal::ZERO {
            self.equity_cache
                .write()
                .await
                .insert(addr, (Utc::now().timestamp(), equity_usd));
        }
    }

    pub async fn get_cached_equity(&self, address: &str) -> Option<Decimal> {
        let addr = normalize_hl_address(address);
        let now = Utc::now().timestamp();
        let guard = self.equity_cache.read().await;
        let (ts, eq) = guard.get(&addr).copied()?;
        if now - ts <= 600 && eq > Decimal::ZERO {
            Some(eq)
        } else {
            None
        }
    }

    pub async fn get_all_cached_equities(&self) -> HashMap<String, Decimal> {
        let now = Utc::now().timestamp();
        self.equity_cache
            .read()
            .await
            .iter()
            .filter(|(_, (ts, eq))| now - *ts <= 600 && *eq > Decimal::ZERO)
            .map(|(k, (_, eq))| (k.clone(), *eq))
            .collect()
    }

    pub async fn get_or_fetch_equity(&self, address: &str) -> Option<Decimal> {
        let addr = normalize_hl_address(address);
        if !is_valid_hl_address(&addr) {
            return None;
        }
        if let Some(cached) = self.get_cached_equity(&addr).await {
            return Some(cached);
        }
        let val = self.get_account_state(&addr).await.ok()?;
        let eq = parse_clearinghouse_equity(&val)?;
        self.seed_equity_cache(&addr, eq).await;
        Some(eq)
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

    pub async fn seed_meta_cache(&self, entries: HashMap<String, HlAssetMeta>) {
        let mut norm = HashMap::with_capacity(entries.len());
        for (k, v) in entries {
            let key = k.trim().to_uppercase();
            if !key.is_empty() {
                norm.insert(key, v);
            }
        }
        *self.meta_cache.write().await = (Utc::now().timestamp(), norm);
    }

    async fn post_info_url(&self, info_url: &str, body: Value) -> Result<Value, AppError> {
        let resp = self
            .http
            .post(info_url)
            .json(&body)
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

        resp.json()
            .await
            .map_err(|e| AppError::Internal(format!("Hyperliquid invalid JSON: {e}")))
    }

    pub async fn get_asset_meta_at(&self, info_url: &str, coin: &str) -> Option<HlAssetMeta> {
        let key = coin.trim().to_uppercase();
        if key.is_empty() {
            return None;
        }
        let now = Utc::now().timestamp();
        {
            let guard = self.meta_cache.read().await;
            if !guard.1.is_empty() && (now - guard.0 < 3600) {
                return guard.1.get(&key).cloned();
            }
        }

        match self.post_info_url(info_url, json!({ "type": "meta" })).await {
            Ok(val) => {
                let mut new_map = HashMap::new();
                if let Some(arr) = val.get("universe").and_then(|v| v.as_array()) {
                    for (idx, item) in arr.iter().enumerate() {
                        let name = item
                            .get("name")
                            .and_then(|v| v.as_str())
                            .map(|s| s.trim().to_uppercase())
                            .unwrap_or_default();
                        if name.is_empty() {
                            continue;
                        }
                        let sz_decimals = item
                            .get("szDecimals")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(3) as u32;
                        let max_leverage = item
                            .get("maxLeverage")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(20)
                            .max(1) as u32;
                        new_map.insert(
                            name,
                            HlAssetMeta {
                                asset_index: idx as u32,
                                sz_decimals,
                                max_leverage,
                            },
                        );
                    }
                }
                if !new_map.is_empty() {
                    let hit = new_map.get(&key).cloned();
                    *self.meta_cache.write().await = (now, new_map);
                    return hit;
                }
            }
            Err(err) => {
                tracing::warn!(coin = %key, error = %err, "Failed to refresh Hyperliquid meta cache");
            }
        }

        self.meta_cache.read().await.1.get(&key).cloned()
    }

    pub async fn get_asset_meta(&self, coin: &str) -> Option<HlAssetMeta> {
        let url = self.info_url();
        self.get_asset_meta_at(&url, coin).await
    }

    pub async fn get_mid_price_at(&self, info_url: &str, coin: &str) -> Option<Decimal> {
        let key = coin.trim().to_uppercase();
        if key.is_empty() {
            return None;
        }
        let val = self
            .post_info_url(info_url, json!({ "type": "allMids" }))
            .await
            .ok()?;
        let px = parse_dec(val.get(&key));
        if px > Decimal::ZERO { Some(px) } else { None }
    }

    pub async fn get_account_state_at(
        &self,
        info_url: &str,
        address: &str,
    ) -> Result<Value, AppError> {
        let addr = normalize_hl_address(address);
        if !is_valid_hl_address(&addr) {
            return Err(AppError::bad_request(
                42200,
                format!("Invalid Hyperliquid wallet address: {address}"),
            ));
        }
        self.post_info_url(
            info_url,
            json!({
                "type": "clearinghouseState",
                "user": addr,
            }),
        )
        .await
    }

    pub async fn get_account_state(&self, address: &str) -> Result<Value, AppError> {
        let url = self.info_url();
        self.get_account_state_at(&url, address).await
    }

    pub async fn get_extra_agents_at(
        &self,
        info_url: &str,
        address: &str,
    ) -> Result<Vec<Value>, AppError> {
        let addr = normalize_hl_address(address);
        if !is_valid_hl_address(&addr) {
            return Err(AppError::bad_request(
                42200,
                format!("Invalid Hyperliquid wallet address: {address}"),
            ));
        }
        let val = self
            .post_info_url(
                info_url,
                json!({
                    "type": "extraAgents",
                    "user": addr,
                }),
            )
            .await?;
        Ok(val.as_array().cloned().unwrap_or_default())
    }

    pub async fn update_leverage_live(
        &self,
        exchange_url: &str,
        private_key: &str,
        vault_address: Option<&str>,
        asset_index: u32,
        is_cross: bool,
        leverage: u32,
    ) -> Result<Value, String> {
        let clean_vault = vault_address.map(str::trim).filter(|s| !s.is_empty());
        let nonce = Utc::now().timestamp_millis().max(1) as u64;
        let action = HlUpdateLeverageAction {
            action_type: "updateLeverage".to_string(),
            asset: asset_index,
            is_cross,
            leverage: leverage.max(1),
        };
        let is_mainnet = hl_is_mainnet_url(exchange_url);
        let signature = sign_l1_action(private_key, &action, nonce, clean_vault, is_mainnet)?;
        let payload = json!({
            "action": action,
            "nonce": nonce,
            "signature": signature,
            "vaultAddress": clean_vault.map(normalize_hl_address),
        });
        let resp = self
            .http
            .post(exchange_url)
            .timeout(Duration::from_secs(10))
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("Hyperliquid updateLeverage HTTP error: {e}"))?;
        let status = resp.status();
        let val: Value = resp.json().await.unwrap_or_else(|_| json!({}));
        let ok = status.is_success()
            && val
                .get("status")
                .and_then(|s| s.as_str())
                .map(|s| s.eq_ignore_ascii_case("ok"))
                .unwrap_or(false);
        if ok {
            Ok(val)
        } else {
            let msg = val
                .get("response")
                .or_else(|| val.get("error"))
                .map(|v| v.to_string())
                .unwrap_or_else(|| format!("Hyperliquid HTTP {status}"));
            Err(msg)
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn place_order_live(
        &self,
        exchange_url: &str,
        private_key: &str,
        vault_address: Option<&str>,
        asset_index: u32,
        is_buy: bool,
        price_str: String,
        size_dec: Decimal,
        reduce_only: bool,
        tif: &str,
        cloid: Option<String>,
    ) -> OrderExecutionResult {
        let clean_vault = vault_address.map(str::trim).filter(|s| !s.is_empty());
        let nonce = Utc::now().timestamp_millis().max(1) as u64;
        let norm_tif = match tif.trim().to_ascii_lowercase().as_str() {
            "ioc" => "Ioc",
            "alo" | "post_only" | "gtx" => "Alo",
            _ => "Gtc",
        };
        let action = HlOrderAction {
            action_type: "order".to_string(),
            orders: vec![HlOrderWire {
                a: asset_index,
                b: is_buy,
                p: price_str,
                s: size_dec.normalize().to_string(),
                r: reduce_only,
                t: HlOrderTypeWire {
                    limit: HlLimitTifWire {
                        tif: norm_tif.to_string(),
                    },
                },
                c: cloid.clone(),
            }],
            grouping: "na".to_string(),
        };
        let is_mainnet = hl_is_mainnet_url(exchange_url);
        let signature = match sign_l1_action(private_key, &action, nonce, clean_vault, is_mainnet) {
            Ok(sig) => sig,
            Err(e) => {
                return OrderExecutionResult {
                    success: false,
                    data: json!({}),
                    error: Some(e),
                    raw: json!({}),
                };
            }
        };
        let payload = json!({
            "action": action,
            "nonce": nonce,
            "signature": signature,
            "vaultAddress": clean_vault.map(normalize_hl_address),
        });

        match self
            .http
            .post(exchange_url)
            .timeout(Duration::from_secs(10))
            .json(&payload)
            .send()
            .await
        {
            Ok(resp) => {
                let status = resp.status();
                let val: Value = resp.json().await.unwrap_or_else(|_| json!({}));
                let top_ok = status.is_success()
                    && val
                        .get("status")
                        .and_then(|s| s.as_str())
                        .map(|s| s.eq_ignore_ascii_case("ok"))
                        .unwrap_or(false);
                if !top_ok {
                    let msg = val
                        .get("response")
                        .or_else(|| val.get("error"))
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| format!("Hyperliquid HTTP {status}"));
                    return OrderExecutionResult {
                        success: false,
                        data: json!({}),
                        error: Some(msg),
                        raw: val,
                    };
                }
                let first_status = val
                    .pointer("/response/data/statuses/0")
                    .cloned()
                    .unwrap_or(Value::Null);
                if let Some(err_val) = first_status.get("error") {
                    return OrderExecutionResult {
                        success: false,
                        data: first_status.clone(),
                        error: Some(
                            err_val
                                .as_str()
                                .map(|s| s.to_string())
                                .unwrap_or_else(|| err_val.to_string()),
                        ),
                        raw: val,
                    };
                }
                let mut norm_data = first_status.clone();
                if !norm_data.is_object() {
                    norm_data = json!({});
                }
                if let Some(obj) = norm_data.as_object_mut() {
                    if let Some(filled) = first_status.get("filled") {
                        if let Some(oid) = filled.get("oid") {
                            obj.insert("orderId".to_string(), json!(oid.to_string()));
                        }
                        if let Some(avg_px) = filled.get("avgPx") {
                            obj.insert("avgPrice".to_string(), avg_px.clone());
                        }
                        if let Some(total_sz) = filled.get("totalSz") {
                            obj.insert("executedQty".to_string(), total_sz.clone());
                        }
                    } else if let Some(resting) = first_status.get("resting") {
                        if let Some(oid) = resting.get("oid") {
                            obj.insert("orderId".to_string(), json!(oid.to_string()));
                        }
                    }
                    if let Some(c) = cloid {
                        obj.insert("clientOrderId".to_string(), Value::String(c));
                    }
                }
                OrderExecutionResult {
                    success: true,
                    data: norm_data,
                    error: None,
                    raw: val,
                }
            }
            Err(e) => OrderExecutionResult {
                success: false,
                data: json!({}),
                error: Some(e.to_string()),
                raw: json!({}),
            },
        }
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

        let val = self.get_account_state(&addr).await?;
        if let Some(eq) = parse_clearinghouse_equity(&val) {
            self.seed_equity_cache(&addr, eq).await;
        }
        Ok(parse_clearinghouse_positions(&val))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use k256::ecdsa::{RecoveryId, Signature, VerifyingKey};

    // Well-known Hardhat/Anvil account #0 test private key (DO NOT use in production)
    const TEST_PK: &str = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
    const TEST_ADDR: &str = "0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266";

    #[test]
    fn test_parse_clearinghouse_equity_extracts_account_value() {
        let main = json!({ "marginSummary": { "accountValue": "48210.55" } });
        assert_eq!(
            parse_clearinghouse_equity(&main),
            Some(Decimal::from_str("48210.55").unwrap())
        );

        let cross = json!({ "crossMarginSummary": { "accountValue": "9900" } });
        assert_eq!(parse_clearinghouse_equity(&cross), Some(Decimal::from(9900)));

        let empty = json!({ "marginSummary": { "accountValue": "0" } });
        assert_eq!(parse_clearinghouse_equity(&empty), None);
    }

    #[test]
    fn test_derive_eth_address_known_vector() {
        assert_eq!(derive_eth_address(TEST_PK).unwrap(), TEST_ADDR);
        assert_eq!(
            derive_eth_address(TEST_PK.strip_prefix("0x").unwrap()).unwrap(),
            TEST_ADDR
        );
        assert!(derive_eth_address("not_a_key").is_err());
    }

    #[test]
    fn test_format_hl_price_and_size_rules() {
        assert_eq!(format_hl_price(Decimal::from(123456), 3), "123456");
        assert_eq!(
            format_hl_price(Decimal::from_str("12345.6").unwrap(), 0),
            "12346"
        );
        assert_eq!(
            format_hl_price(Decimal::from_str("1630.74").unwrap(), 2),
            "1630.7"
        );
        assert_eq!(
            format_hl_price(Decimal::from_str("0.00123456").unwrap(), 0),
            "0.001235"
        );
        assert_eq!(
            format_hl_price(Decimal::from_str("100.00").unwrap(), 1),
            "100"
        );
        assert_eq!(
            format_hl_size(Decimal::from_str("1.23456").unwrap(), 3),
            Decimal::from_str("1.234").unwrap()
        );
        assert_eq!(
            format_hl_size(Decimal::from_str("0.099").unwrap(), 1),
            Decimal::ZERO
        );
    }

    #[test]
    fn test_sign_l1_action_recovers_expected_signer() {
        let action = HlOrderAction {
            action_type: "order".to_string(),
            orders: vec![HlOrderWire {
                a: 4,
                b: true,
                p: "1630.7".to_string(),
                s: "0.02".to_string(),
                r: false,
                t: HlOrderTypeWire {
                    limit: HlLimitTifWire {
                        tif: "Ioc".to_string(),
                    },
                },
                c: Some(make_hl_cloid("order_seed_1")),
            }],
            grouping: "na".to_string(),
        };
        let nonce = 1_700_000_000_123u64;

        for (vault, is_mainnet) in [(None, true), (Some("0x70997970C51812dc3A010C7d01b50e0d17dc79C8"), false)] {
            let sig = sign_l1_action(TEST_PK, &action, nonce, vault, is_mainnet).unwrap();
            assert!(sig.r.starts_with("0x") && sig.r.len() == 66);
            assert!(sig.s.starts_with("0x") && sig.s.len() == 66);
            assert!(sig.v == 27 || sig.v == 28);

            let mut rs = [0u8; 64];
            rs[..32].copy_from_slice(&hex::decode(&sig.r[2..]).unwrap());
            rs[32..].copy_from_slice(&hex::decode(&sig.s[2..]).unwrap());
            let k_sig = Signature::from_slice(&rs).unwrap();
            let rec_id = RecoveryId::try_from(sig.v - 27).unwrap();
            let conn = compute_hl_connection_id(&action, nonce, vault).unwrap();
            let digest = compute_hl_eip712_digest(conn, is_mainnet);
            let recovered = VerifyingKey::recover_from_prehash(&digest, &k_sig, rec_id).unwrap();
            let encoded = recovered.to_encoded_point(false);
            let hash = keccak256(&encoded.as_bytes()[1..]);
            let recovered_addr = format!("0x{}", hex::encode(&hash[12..]));
            assert_eq!(recovered_addr, TEST_ADDR);
        }
    }
}
