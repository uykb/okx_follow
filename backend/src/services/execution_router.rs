use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use futures::future::BoxFuture;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::RwLock;

use crate::{
    collectors::{
        binance::{format_price, format_quantity, BinanceApi, OrderExecutionResult},
        hyperliquid::{
            format_hl_price, format_hl_size, make_hl_cloid, HyperliquidAdapter,
        },
        okx::OKXExchangeAdapter,
    },
    config_store::ConfigStore,
    plugins::PluginRegistry,
};

pub const VENUE_BINANCE_FUTURES: &str = "venue.binance_futures";
pub const VENUE_OKX_SWAP: &str = "venue.okx_swap";
pub const VENUE_HYPERLIQUID: &str = "venue.hyperliquid";
pub const VENUE_ROUTER: &str = "venue.router";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExecutionRequest {
    pub symbol: String,
    pub inst_id: String,
    pub order_side: String,
    pub pos_side: String,
    pub quantity: Decimal,
    pub price: Option<Decimal>,
    #[serde(default)]
    pub reference_price: Option<Decimal>,
    pub time_in_force: Option<String>,
    pub reduce_only: bool,
    pub leverage: Option<i64>,
    pub client_order_id: Option<String>,
    pub source_exchange: String,
}

pub trait ExecutionVenuePlugin: Send + Sync {
    fn venue_id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    fn execute_order<'a>(
        &'a self,
        req: &'a ExecutionRequest,
        cfg: &'a Value,
    ) -> BoxFuture<'a, OrderExecutionResult>;
}

pub fn is_position_side_mismatch(res: &OrderExecutionResult) -> bool {
    if res.success {
        return false;
    }
    if res.raw.get("code").and_then(|c| c.as_i64()) == Some(-4061) {
        return true;
    }
    res.error
        .as_deref()
        .map(|s| s.to_ascii_lowercase().contains("position side does not match"))
        .unwrap_or(false)
}

pub struct BinanceFuturesVenue {
    binance: Arc<dyn BinanceApi>,
    dual_cache: RwLock<Option<(Instant, bool)>>,
    prefer_live_mode: AtomicBool,
}

impl BinanceFuturesVenue {
    pub fn new(binance: Arc<dyn BinanceApi>) -> Self {
        Self {
            binance,
            dual_cache: RwLock::new(None),
            prefer_live_mode: AtomicBool::new(false),
        }
    }

    pub async fn resolve_position_side(&self, cfg: &Value, pos_side: &str) -> &'static str {
        let mode = if self.prefer_live_mode.load(Ordering::Relaxed) {
            "auto"
        } else {
            cfg.get("position_mode")
                .and_then(|v| v.as_str())
                .unwrap_or("auto")
        };
        let is_hedge = match mode {
            "hedge" => true,
            "one_way" => false,
            _ => self.is_dual_position_cached().await,
        };
        Self::pos_side_label(is_hedge, pos_side)
    }

    pub async fn refresh_position_side(&self, pos_side: &str) -> &'static str {
        self.prefer_live_mode.store(true, Ordering::Relaxed);
        *self.dual_cache.write().await = None;
        let is_hedge = self.is_dual_position_cached().await;
        Self::pos_side_label(is_hedge, pos_side)
    }

    fn pos_side_label(is_hedge: bool, pos_side: &str) -> &'static str {
        if !is_hedge {
            return "BOTH";
        }
        if pos_side.eq_ignore_ascii_case("short") {
            "SHORT"
        } else {
            "LONG"
        }
    }

    async fn is_dual_position_cached(&self) -> bool {
        {
            let guard = self.dual_cache.read().await;
            if let Some((at, val)) = *guard {
                if at.elapsed() < Duration::from_secs(60) {
                    return val;
                }
            }
        }
        match self.binance.check_position_mode_dual().await {
            Ok(fetched) => {
                let mut guard = self.dual_cache.write().await;
                *guard = Some((Instant::now(), fetched));
                fetched
            }
            Err(err) => {
                tracing::warn!(error = %err, "Failed to query Binance dualSidePosition mode");
                self.dual_cache
                    .read()
                    .await
                    .map(|(_, val)| val)
                    .unwrap_or(false)
            }
        }
    }
}

impl ExecutionVenuePlugin for BinanceFuturesVenue {
    fn venue_id(&self) -> &'static str {
        VENUE_BINANCE_FUTURES
    }

    fn display_name(&self) -> &'static str {
        "币安合约"
    }

    fn execute_order<'a>(
        &'a self,
        req: &'a ExecutionRequest,
        cfg: &'a Value,
    ) -> BoxFuture<'a, OrderExecutionResult> {
        Box::pin(async move {
            let mut pos_side = self.resolve_position_side(cfg, &req.pos_side).await;
            let cid = req.client_order_id.as_deref();
            for attempt in 0..2 {
                let res = if let Some(px) = req.price.filter(|p| *p > Decimal::ZERO) {
                    let tif = req.time_in_force.as_deref().unwrap_or("GTC");
                    self.binance
                        .place_limit_order_with_cid(
                            &req.symbol,
                            &req.order_side,
                            req.quantity,
                            px,
                            pos_side,
                            tif,
                            req.reduce_only,
                            cid,
                        )
                        .await
                } else {
                    self.binance
                        .place_market_order_with_cid(
                            &req.symbol,
                            &req.order_side,
                            req.quantity,
                            pos_side,
                            req.reduce_only,
                            cid,
                        )
                        .await
                };
                if attempt == 0 && is_position_side_mismatch(&res) {
                    let refreshed = self.refresh_position_side(&req.pos_side).await;
                    if refreshed != pos_side {
                        pos_side = refreshed;
                        continue;
                    }
                }
                return res;
            }
            unreachable!()
        })
    }
}

pub struct OkxSwapVenue {
    okx: Arc<OKXExchangeAdapter>,
}

impl OkxSwapVenue {
    pub fn new(okx: Arc<OKXExchangeAdapter>) -> Self {
        Self { okx }
    }

    pub fn symbol_to_swap_inst(symbol: &str, inst_id: &str) -> String {
        let src = if !inst_id.trim().is_empty() {
            inst_id
        } else {
            symbol
        };
        crate::services::symbols::to_okx_swap_inst(src)
    }
}

impl ExecutionVenuePlugin for OkxSwapVenue {
    fn venue_id(&self) -> &'static str {
        VENUE_OKX_SWAP
    }

    fn display_name(&self) -> &'static str {
        "OKX 合约"
    }

    fn execute_order<'a>(
        &'a self,
        req: &'a ExecutionRequest,
        cfg: &'a Value,
    ) -> BoxFuture<'a, OrderExecutionResult> {
        Box::pin(async move {
            if !self.okx.has_credentials() {
                return OrderExecutionResult {
                    success: false,
                    data: json!({}),
                    error: Some("Missing OKX API credentials for live execution".to_string()),
                    raw: json!({}),
                };
            }

            let td_mode = cfg
                .get("td_mode")
                .and_then(|v| v.as_str())
                .unwrap_or("cross");
            let position_mode = cfg
                .get("position_mode")
                .and_then(|v| v.as_str())
                .unwrap_or("net");
            let inst_id = Self::symbol_to_swap_inst(&req.symbol, &req.inst_id);
            let pos_side = if position_mode == "long_short" {
                if req.pos_side.eq_ignore_ascii_case("short") {
                    "short"
                } else {
                    "long"
                }
            } else {
                "net"
            };

            let Some(inst_rules) = self.okx.get_swap_instrument_rules(&inst_id).await else {
                return OrderExecutionResult {
                    success: false,
                    data: json!({}),
                    error: Some(format!(
                        "Cannot load OKX SWAP instrument specs (ctVal/lotSz/minSz) for {inst_id}"
                    )),
                    raw: json!({}),
                };
            };

            let contracts_raw = req.quantity / inst_rules.ct_val;
            let mut contracts = format_quantity(contracts_raw, inst_rules.lot_sz);
            if contracts < inst_rules.min_sz {
                if req.reduce_only && contracts_raw > Decimal::ZERO && inst_rules.min_sz <= contracts_raw * Decimal::from(2) {
                    contracts = inst_rules.min_sz;
                } else {
                    return OrderExecutionResult {
                        success: false,
                        data: json!({}),
                        error: Some(format!(
                            "Order size ({contracts_raw} contracts) below OKX minSz ({}) for {inst_id}",
                            inst_rules.min_sz
                        )),
                        raw: json!({}),
                    };
                }
            }

            if !req.reduce_only {
                if let Some(lev) = req.leverage {
                    let target_lev = lev.clamp(1, inst_rules.max_lever.max(1));
                    let ps_opt = if td_mode.eq_ignore_ascii_case("isolated")
                        && matches!(pos_side, "long" | "short")
                    {
                        Some(pos_side)
                    } else {
                        None
                    };
                    if let Err(err) = self
                        .okx
                        .set_swap_leverage(&inst_id, target_lev, td_mode, ps_opt)
                        .await
                    {
                        tracing::warn!(inst_id = %inst_id, target_lev, error = %err, "OKX set_swap_leverage failed before live order");
                        if err.contains("401") || err.contains("50111") || err.contains("50113") {
                            return OrderExecutionResult {
                                success: false,
                                data: json!({}),
                                error: Some(err),
                                raw: json!({}),
                            };
                        }
                    }
                }
            }

            let formatted_px = req
                .price
                .filter(|p| *p > Decimal::ZERO)
                .map(|p| format_price(p, inst_rules.tick_sz));

            let mut res = self
                .okx
                .place_swap_order(
                    &inst_id,
                    &req.order_side,
                    pos_side,
                    td_mode,
                    contracts,
                    formatted_px,
                    req.reduce_only,
                    req.client_order_id.as_deref(),
                )
                .await;

            if res.success {
                let exec_base_qty = (contracts * inst_rules.ct_val).normalize();
                if let Some(obj) = res.data.as_object_mut() {
                    if let Some(oid) = obj.get("ordId").cloned() {
                        obj.insert("orderId".to_string(), oid);
                    }
                    if let Some(cid) = obj.get("clOrdId").cloned() {
                        obj.insert("clientOrderId".to_string(), cid);
                    }
                    obj.insert("contracts".to_string(), Value::String(contracts.normalize().to_string()));
                    obj.insert("ctVal".to_string(), Value::String(inst_rules.ct_val.normalize().to_string()));
                    obj.insert("executedQty".to_string(), Value::String(exec_base_qty.to_string()));
                }
            }
            res
        })
    }
}

pub struct HyperliquidVenue {
    config: Arc<ConfigStore>,
    hyperliquid: Arc<HyperliquidAdapter>,
}

impl HyperliquidVenue {
    pub fn new(config: Arc<ConfigStore>, hyperliquid: Arc<HyperliquidAdapter>) -> Self {
        Self {
            config,
            hyperliquid,
        }
    }

    pub fn symbol_to_coin(symbol: &str) -> String {
        crate::services::symbols::to_hyperliquid_coin(symbol)
    }
}

impl ExecutionVenuePlugin for HyperliquidVenue {
    fn venue_id(&self) -> &'static str {
        VENUE_HYPERLIQUID
    }

    fn display_name(&self) -> &'static str {
        "Hyperliquid 合约"
    }

    fn execute_order<'a>(
        &'a self,
        req: &'a ExecutionRequest,
        cfg: &'a Value,
    ) -> BoxFuture<'a, OrderExecutionResult> {
        Box::pin(async move {
            let snap = self.config.snapshot();
            let private_key = snap.hyperliquid_private_key.trim().to_string();
            if private_key.is_empty() {
                return OrderExecutionResult {
                    success: false,
                    data: json!({}),
                    error: Some("Missing Hyperliquid API private key for live execution".to_string()),
                    raw: json!({}),
                };
            }

            let exchange_url = cfg
                .get("exchange_url")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| snap.hyperliquid_exchange_url.trim())
                .trim_end_matches('/')
                .to_string();
            let info_url = snap.hyperliquid_info_url.trim().trim_end_matches('/').to_string();
            let vault_opt = {
                let v = snap.hyperliquid_vault_address.trim();
                if v.is_empty() { None } else { Some(v.to_string()) }
            };
            let margin_mode = cfg
                .get("margin_mode")
                .and_then(|v| v.as_str())
                .unwrap_or("cross");
            let is_cross = !margin_mode.eq_ignore_ascii_case("isolated");
            let slippage_bps = cfg
                .get("slippage_bps")
                .and_then(|v| v.as_u64())
                .unwrap_or(50)
                .clamp(1, 1000);

            let coin = Self::symbol_to_coin(&req.symbol);
            let Some(meta) = self.hyperliquid.get_asset_meta_at(&info_url, &coin).await else {
                return OrderExecutionResult {
                    success: false,
                    data: json!({}),
                    error: Some(format!("Hyperliquid asset metadata not found for {coin}")),
                    raw: json!({}),
                };
            };

            let is_buy = req.order_side.eq_ignore_ascii_case("BUY");
            let (raw_px, tif) = if let Some(px) = req.price.filter(|p| *p > Decimal::ZERO) {
                let mapped_tif = req.time_in_force.as_deref().unwrap_or("Gtc");
                (px, mapped_tif)
            } else {
                let mid_opt = self
                    .hyperliquid
                    .get_mid_price_at(&info_url, &coin)
                    .await
                    .or_else(|| req.reference_price.filter(|p| *p > Decimal::ZERO));
                let Some(mid) = mid_opt else {
                    return OrderExecutionResult {
                        success: false,
                        data: json!({}),
                        error: Some(format!(
                            "Cannot determine Hyperliquid mid/reference price for {coin}"
                        )),
                        raw: json!({}),
                    };
                };
                let slip = Decimal::from(slippage_bps) / Decimal::from(10_000);
                let slipped = if is_buy {
                    mid * (Decimal::ONE + slip)
                } else {
                    mid * (Decimal::ONE - slip)
                };
                (slipped, "Ioc")
            };

            let size_dec = format_hl_size(req.quantity, meta.sz_decimals);
            if size_dec <= Decimal::ZERO {
                return OrderExecutionResult {
                    success: false,
                    data: json!({}),
                    error: Some(format!(
                        "Order size rounds to 0 on Hyperliquid for {coin} (szDecimals={})",
                        meta.sz_decimals
                    )),
                    raw: json!({}),
                };
            }
            let price_str = format_hl_price(raw_px, meta.sz_decimals);

            if !req.reduce_only {
                if let Some(lev) = req.leverage {
                    let target_lev = (lev.max(1) as u32).min(meta.max_leverage.max(1));
                    if let Err(err) = self
                        .hyperliquid
                        .update_leverage_live(
                            &exchange_url,
                            &private_key,
                            vault_opt.as_deref(),
                            meta.asset_index,
                            is_cross,
                            target_lev,
                        )
                        .await
                    {
                        tracing::warn!(coin = %coin, target_lev, error = %err, "Hyperliquid updateLeverage failed before live order");
                    }
                }
            }

            let cloid = req
                .client_order_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(make_hl_cloid);

            self.hyperliquid
                .place_order_live(
                    &exchange_url,
                    &private_key,
                    vault_opt.as_deref(),
                    meta.asset_index,
                    is_buy,
                    price_str,
                    size_dec,
                    req.reduce_only,
                    tif,
                    cloid,
                )
                .await
        })
    }
}

pub struct ExecutionRouter {
    user_id: String,
    plugins: Arc<PluginRegistry>,
    binance_venue: Arc<BinanceFuturesVenue>,
    venues: RwLock<HashMap<String, Arc<dyn ExecutionVenuePlugin>>>,
}

impl ExecutionRouter {
    pub fn new(
        plugins: Arc<PluginRegistry>,
        config: Arc<ConfigStore>,
        binance: Arc<dyn BinanceApi>,
        okx: Arc<OKXExchangeAdapter>,
        hyperliquid: Arc<HyperliquidAdapter>,
    ) -> Arc<Self> {
        Self::new_for_user(
            crate::config_store::OWNER_USER_ID,
            plugins,
            config,
            binance,
            okx,
            hyperliquid,
        )
    }

    pub fn new_for_user(
        user_id: impl Into<String>,
        plugins: Arc<PluginRegistry>,
        config: Arc<ConfigStore>,
        binance: Arc<dyn BinanceApi>,
        okx: Arc<OKXExchangeAdapter>,
        hyperliquid: Arc<HyperliquidAdapter>,
    ) -> Arc<Self> {
        let binance_venue = Arc::new(BinanceFuturesVenue::new(binance));
        let okx_venue: Arc<dyn ExecutionVenuePlugin> = Arc::new(OkxSwapVenue::new(okx));
        let hl_venue: Arc<dyn ExecutionVenuePlugin> =
            Arc::new(HyperliquidVenue::new(config, hyperliquid));

        let mut map: HashMap<String, Arc<dyn ExecutionVenuePlugin>> = HashMap::new();
        map.insert(VENUE_BINANCE_FUTURES.to_string(), binance_venue.clone());
        map.insert(VENUE_OKX_SWAP.to_string(), okx_venue);
        map.insert(VENUE_HYPERLIQUID.to_string(), hl_venue);

        Arc::new(Self {
            user_id: user_id.into(),
            plugins,
            binance_venue,
            venues: RwLock::new(map),
        })
    }

    pub async fn register_venue(&self, venue: Arc<dyn ExecutionVenuePlugin>) {
        self.venues
            .write()
            .await
            .insert(venue.venue_id().to_string(), venue);
    }

    pub async fn resolve_venue_id(&self, symbol: &str, source_exchange: &str) -> String {
        if !self
            .plugins
            .is_enabled_for_user(&self.user_id, VENUE_ROUTER)
            .await
        {
            return VENUE_BINANCE_FUTURES.to_string();
        }
        let router_cfg = self
            .plugins
            .get_config_for_user(&self.user_id, VENUE_ROUTER)
            .await;
        let venues = self.venues.read().await;
        let sym_up = symbol.trim().to_uppercase();

        if let Some(routes) = router_cfg.get("symbol_routes").and_then(|v| v.as_object()) {
            if let Some(target) = routes.get(&sym_up).and_then(|v| v.as_str()) {
                if venues.contains_key(target)
                    && self.plugins.is_enabled_for_user(&self.user_id, target).await
                {
                    return target.to_string();
                }
            }
        }

        let same_exchange = router_cfg
            .get("same_exchange_copy")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if same_exchange {
            let mapped = match source_exchange.trim().to_ascii_lowercase().as_str() {
                "okx" => Some(VENUE_OKX_SWAP),
                "hyperliquid" => Some(VENUE_HYPERLIQUID),
                "binance" | "binance_lead" => Some(VENUE_BINANCE_FUTURES),
                _ => None,
            };
            if let Some(v) = mapped {
                if venues.contains_key(v)
                    && self.plugins.is_enabled_for_user(&self.user_id, v).await
                {
                    return v.to_string();
                }
            }
        }

        if let Some(default_v) = router_cfg.get("default_venue").and_then(|v| v.as_str()) {
            if venues.contains_key(default_v)
                && self
                    .plugins
                    .is_enabled_for_user(&self.user_id, default_v)
                    .await
            {
                return default_v.to_string();
            }
        }

        VENUE_BINANCE_FUTURES.to_string()
    }

    pub async fn resolve_binance_position_side(&self, pos_side: &str) -> &'static str {
        let cfg = self
            .plugins
            .get_config_for_user(&self.user_id, VENUE_BINANCE_FUTURES)
            .await;
        self.binance_venue
            .resolve_position_side(&cfg, pos_side)
            .await
    }

    pub async fn refresh_binance_position_side(&self, pos_side: &str) -> &'static str {
        self.binance_venue.refresh_position_side(pos_side).await
    }

    pub async fn execute(&self, venue_id: &str, req: &ExecutionRequest) -> OrderExecutionResult {
        let venue = {
            let guard = self.venues.read().await;
            guard.get(venue_id).cloned()
        };
        let Some(v) = venue else {
            return OrderExecutionResult {
                success: false,
                data: json!({}),
                error: Some(format!("Execution venue '{venue_id}' not registered")),
                raw: json!({}),
            };
        };
        let cfg = self
            .plugins
            .get_config_for_user(&self.user_id, venue_id)
            .await;
        v.execute_order(req, &cfg).await
    }

    pub async fn list_venues(&self) -> Value {
        let venue_list: Vec<(String, String)> = {
            let venues = self.venues.read().await;
            let mut list: Vec<(String, String)> = venues
                .values()
                .map(|v| (v.venue_id().to_string(), v.display_name().to_string()))
                .collect();
            list.sort_by(|a, b| a.0.cmp(&b.0));
            list
        };
        let mut items: Vec<Value> = Vec::with_capacity(venue_list.len());
        for (id, name) in venue_list {
            let enabled = self.plugins.is_enabled_for_user(&self.user_id, &id).await;
            let config = self.plugins.get_config_for_user(&self.user_id, &id).await;
            items.push(json!({
                "id": id,
                "name": name,
                "enabled": enabled,
                "config": config,
            }));
        }
        let router_cfg = self
            .plugins
            .get_config_for_user(&self.user_id, VENUE_ROUTER)
            .await;
        json!({
            "router": router_cfg,
            "venues": items,
        })
    }
}
