use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use futures::future::BoxFuture;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::RwLock;

use crate::{
    collectors::{
        binance::{BinanceApi, OrderExecutionResult},
        okx::OKXExchangeAdapter,
    },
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

pub struct BinanceFuturesVenue {
    binance: Arc<dyn BinanceApi>,
    dual_cache: RwLock<Option<(Instant, bool)>>,
}

impl BinanceFuturesVenue {
    pub fn new(binance: Arc<dyn BinanceApi>) -> Self {
        Self {
            binance,
            dual_cache: RwLock::new(None),
        }
    }

    pub async fn resolve_position_side(&self, cfg: &Value, pos_side: &str) -> &'static str {
        let mode = cfg
            .get("position_mode")
            .and_then(|v| v.as_str())
            .unwrap_or("one_way");
        let is_hedge = match mode {
            "hedge" => true,
            "auto" => self.is_dual_position_cached().await,
            _ => false,
        };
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
        let fetched = self
            .binance
            .check_position_mode_dual()
            .await
            .unwrap_or(false);
        let mut guard = self.dual_cache.write().await;
        *guard = Some((Instant::now(), fetched));
        fetched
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
            let pos_side = self.resolve_position_side(cfg, &req.pos_side).await;
            let cid = req.client_order_id.as_deref();
            if let Some(px) = req.price.filter(|p| *p > Decimal::ZERO) {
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
            }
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
        let up_inst = inst_id.trim().to_uppercase();
        if up_inst.ends_with("-SWAP") {
            return up_inst;
        }
        let up_sym = symbol.trim().to_uppercase();
        if let Some(base) = up_sym.strip_suffix("USDT") {
            format!("{base}-USDT-SWAP")
        } else if let Some(base) = up_sym.strip_suffix("USDC") {
            format!("{base}-USDC-SWAP")
        } else {
            up_sym
        }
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
            let td_mode = cfg
                .get("td_mode")
                .and_then(|v| v.as_str())
                .unwrap_or("cross");
            let position_mode = cfg
                .get("position_mode")
                .and_then(|v| v.as_str())
                .unwrap_or("net");
            let dry_run = cfg
                .get("dry_run")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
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

            if dry_run {
                return OrderExecutionResult {
                    success: true,
                    data: json!({
                        "venue": VENUE_OKX_SWAP,
                        "dry_run": true,
                        "instId": inst_id,
                        "tdMode": td_mode,
                        "side": req.order_side.to_ascii_lowercase(),
                        "posSide": pos_side,
                        "sz": req.quantity.normalize().to_string(),
                        "px": req.price.map(|p| p.normalize().to_string()),
                        "reduceOnly": req.reduce_only,
                        "clOrdId": req.client_order_id,
                    }),
                    error: None,
                    raw: json!({}),
                };
            }

            self.okx
                .place_swap_order(
                    &inst_id,
                    &req.order_side,
                    pos_side,
                    td_mode,
                    req.quantity,
                    req.price,
                    req.reduce_only,
                    req.client_order_id.as_deref(),
                )
                .await
        })
    }
}

pub struct HyperliquidVenue {
    client: reqwest::Client,
}

impl HyperliquidVenue {
    pub fn new(client: reqwest::Client) -> Self {
        Self { client }
    }

    pub fn symbol_to_coin(symbol: &str) -> String {
        let up = symbol.trim().to_uppercase();
        up.strip_suffix("USDT")
            .or_else(|| up.strip_suffix("USDC"))
            .or_else(|| up.strip_suffix("USD"))
            .unwrap_or(&up)
            .to_string()
    }
}

impl ExecutionVenuePlugin for HyperliquidVenue {
    fn venue_id(&self) -> &'static str {
        VENUE_HYPERLIQUID
    }

    fn display_name(&self) -> &'static str {
        "Hyperliquid 执行"
    }

    fn execute_order<'a>(
        &'a self,
        req: &'a ExecutionRequest,
        cfg: &'a Value,
    ) -> BoxFuture<'a, OrderExecutionResult> {
        Box::pin(async move {
            let exchange_url = cfg
                .get("exchange_url")
                .and_then(|v| v.as_str())
                .unwrap_or("https://api.hyperliquid.xyz/exchange")
                .trim()
                .to_string();
            let wallet = cfg
                .get("wallet_address")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let slippage_bps = cfg
                .get("slippage_bps")
                .and_then(|v| v.as_u64())
                .unwrap_or(50);
            let dry_run = cfg
                .get("dry_run")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);

            let coin = Self::symbol_to_coin(&req.symbol);
            let is_buy = req.order_side.eq_ignore_ascii_case("BUY");
            let payload = json!({
                "action": {
                    "type": "order",
                    "orders": [{
                        "coin": coin,
                        "is_buy": is_buy,
                        "sz": req.quantity.normalize().to_string(),
                        "limit_px": req.price.map(|p| p.normalize().to_string()),
                        "reduce_only": req.reduce_only,
                        "slippage_bps": slippage_bps,
                        "cloid": req.client_order_id,
                    }],
                    "grouping": "na",
                },
                "vaultAddress": if wallet.is_empty() { Value::Null } else { Value::String(wallet.clone()) },
            });

            if dry_run {
                return OrderExecutionResult {
                    success: true,
                    data: json!({
                        "venue": VENUE_HYPERLIQUID,
                        "dry_run": true,
                        "coin": coin,
                        "action": payload["action"],
                    }),
                    error: None,
                    raw: json!({}),
                };
            }

            if wallet.is_empty() {
                return OrderExecutionResult {
                    success: false,
                    data: json!({}),
                    error: Some("Missing Hyperliquid wallet_address for live execution".to_string()),
                    raw: json!({}),
                };
            }

            match self
                .client
                .post(&exchange_url)
                .timeout(Duration::from_secs(10))
                .json(&payload)
                .send()
                .await
            {
                Ok(resp) => {
                    let status = resp.status();
                    let val: Value = resp.json().await.unwrap_or_else(|_| json!({}));
                    let ok = status.is_success()
                        && val
                            .get("status")
                            .and_then(|s| s.as_str())
                            .map(|s| s.eq_ignore_ascii_case("ok"))
                            .unwrap_or(false);
                    if ok {
                        OrderExecutionResult {
                            success: true,
                            data: val,
                            error: None,
                            raw: json!({}),
                        }
                    } else {
                        let msg = val
                            .get("response")
                            .or_else(|| val.get("error"))
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| format!("Hyperliquid HTTP {status}"));
                        OrderExecutionResult {
                            success: false,
                            data: json!({}),
                            error: Some(msg),
                            raw: val,
                        }
                    }
                }
                Err(e) => OrderExecutionResult {
                    success: false,
                    data: json!({}),
                    error: Some(e.to_string()),
                    raw: json!({}),
                },
            }
        })
    }
}

pub struct ExecutionRouter {
    plugins: Arc<PluginRegistry>,
    binance_venue: Arc<BinanceFuturesVenue>,
    venues: RwLock<HashMap<String, Arc<dyn ExecutionVenuePlugin>>>,
}

impl ExecutionRouter {
    pub fn new(
        plugins: Arc<PluginRegistry>,
        binance: Arc<dyn BinanceApi>,
        okx: Arc<OKXExchangeAdapter>,
        http_client: reqwest::Client,
    ) -> Arc<Self> {
        let binance_venue = Arc::new(BinanceFuturesVenue::new(binance));
        let okx_venue: Arc<dyn ExecutionVenuePlugin> = Arc::new(OkxSwapVenue::new(okx));
        let hl_venue: Arc<dyn ExecutionVenuePlugin> = Arc::new(HyperliquidVenue::new(http_client));

        let mut map: HashMap<String, Arc<dyn ExecutionVenuePlugin>> = HashMap::new();
        map.insert(VENUE_BINANCE_FUTURES.to_string(), binance_venue.clone());
        map.insert(VENUE_OKX_SWAP.to_string(), okx_venue);
        map.insert(VENUE_HYPERLIQUID.to_string(), hl_venue);

        Arc::new(Self {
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
        let router_cfg = self.plugins.get_config(VENUE_ROUTER);
        let venues = self.venues.read().await;
        let sym_up = symbol.trim().to_uppercase();

        if let Some(routes) = router_cfg.get("symbol_routes").and_then(|v| v.as_object()) {
            if let Some(target) = routes.get(&sym_up).and_then(|v| v.as_str()) {
                if venues.contains_key(target) && self.plugins.is_enabled(target) {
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
                if venues.contains_key(v) && self.plugins.is_enabled(v) {
                    return v.to_string();
                }
            }
        }

        if let Some(default_v) = router_cfg.get("default_venue").and_then(|v| v.as_str()) {
            if venues.contains_key(default_v) && self.plugins.is_enabled(default_v) {
                return default_v.to_string();
            }
        }

        VENUE_BINANCE_FUTURES.to_string()
    }

    pub async fn resolve_binance_position_side(&self, pos_side: &str) -> &'static str {
        let cfg = self.plugins.get_config(VENUE_BINANCE_FUTURES);
        self.binance_venue
            .resolve_position_side(&cfg, pos_side)
            .await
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
        let cfg = self.plugins.get_config(venue_id);
        v.execute_order(req, &cfg).await
    }

    pub async fn list_venues(&self) -> Value {
        let venues = self.venues.read().await;
        let mut items: Vec<Value> = venues
            .values()
            .map(|v| {
                let id = v.venue_id();
                json!({
                    "id": id,
                    "name": v.display_name(),
                    "enabled": self.plugins.is_enabled(id),
                    "config": self.plugins.get_config(id),
                })
            })
            .collect();
        items.sort_by(|a, b| {
            let ka = a.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let kb = b.get("id").and_then(|v| v.as_str()).unwrap_or("");
            ka.cmp(kb)
        });
        json!({
            "router": self.plugins.get_config(VENUE_ROUTER),
            "venues": items,
        })
    }
}
