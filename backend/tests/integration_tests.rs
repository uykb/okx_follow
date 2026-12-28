use std::{
    collections::{HashMap, HashSet},
    str::FromStr,
    sync::Arc,
};

use axum::{
    body::Body,
    http::{header, Request, StatusCode},
};
use chrono::Utc;
use futures::future::BoxFuture;
use http_body_util::BodyExt;
use okx_sentinel_backend::{
    api::build_router,
    collectors::{
        binance::{
            calculate_order_quantity, format_price, format_quantity, BinanceApi,
            OrderExecutionResult, SymbolRules,
        },
        binance_ws::UserOrderUpdate,
        okx::OKXExchangeAdapter,
        okx_ws::OkxWsClient,
    },
    config::{parse_symbol_caps, Settings},
    db::{create_pool, row_to_copy_position, row_to_pending_order},
    models::{PositionEvent, StandardPositionDTO, TraderPosition},
    services::{
        copytrade::CopyTradeService,
        detector::ChangeDetector,
        locks::SymbolLockRegistry,
        martin::{MartinStrategyService, GRID_PCTS, MARTIN_SYMBOL, SAFETY_ORDER_ALLOCATIONS},
        metrics::MetricsRegistry,
        notifier::{format_gmt8, AppNotifier, NotifierBackend},
        outbox::OutboxWorker,
        pending::PendingOrderService,
        risk::{RiskEngine, RiskVerdict},
        rules::CopyRuleEngine,
    },
    AppState,
};
use rust_decimal::Decimal;
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tower::ServiceExt;

#[derive(Default)]
struct FakeNotifier {
    html_messages: Mutex<Vec<String>>,
}

impl NotifierBackend for FakeNotifier {
    fn send_position_event(
        &self,
        _event: &PositionEvent,
        _trader_name: &str,
        _exchange: &str,
    ) -> BoxFuture<'_, bool> {
        Box::pin(async { true })
    }

    fn send_html_message(&self, html_text: &str) -> BoxFuture<'_, bool> {
        let msg = html_text.to_string();
        Box::pin(async move {
            self.html_messages.lock().await.push(msg);
            true
        })
    }
}

struct FakeBinance {
    prices: Mutex<HashMap<String, Decimal>>,
    max_leverages: HashMap<String, i64>,
    rules: HashMap<String, SymbolRules>,
    margin_calls: Mutex<Vec<(String, String)>>,
    leverage_calls: Mutex<Vec<(String, i64)>>,
    orders: Mutex<Vec<(String, String, Decimal, bool)>>,
    #[allow(clippy::type_complexity)]
    limit_orders: Mutex<Vec<(String, String, Decimal, Decimal, String)>>,
    order_states: Mutex<HashMap<String, Value>>,
    cancelled_orders: Mutex<Vec<String>>,
    live_positions: Mutex<HashMap<String, Decimal>>,
    user_trades: Mutex<Vec<Value>>,
    klines: Mutex<Vec<Value>>,
    next_fill_price: Mutex<Option<Decimal>>,
    fail_position_risk_remaining: Mutex<usize>,
    fail_market_order_remaining: Mutex<usize>,
    seq: Mutex<i64>,
}

impl FakeBinance {
    fn new() -> Self {
        let mut prices = HashMap::new();
        prices.insert("BTCUSDT".into(), Decimal::from(60000));
        prices.insert("ETHUSDT".into(), Decimal::from(2000));
        prices.insert("ANTUSDT".into(), Decimal::from(10));
        prices.insert("HYPEUSDT".into(), Decimal::from(20));

        let mut max_leverages = HashMap::new();
        max_leverages.insert("BTCUSDT".into(), 150);
        max_leverages.insert("ETHUSDT".into(), 100);
        max_leverages.insert("ANTUSDT".into(), 50);
        max_leverages.insert("HYPEUSDT".into(), 20);

        let mut rules = HashMap::new();
        rules.insert(
            "BTCUSDT".into(),
            SymbolRules {
                min_qty: Decimal::from_str("0.001").unwrap(),
                step_size: Decimal::from_str("0.001").unwrap(),
                min_notional: Decimal::from(5),
                tick_size: Decimal::from_str("0.1").unwrap(),
            },
        );
        rules.insert(
            "ETHUSDT".into(),
            SymbolRules {
                min_qty: Decimal::from_str("0.001").unwrap(),
                step_size: Decimal::from_str("0.001").unwrap(),
                min_notional: Decimal::from(5),
                tick_size: Decimal::from_str("0.01").unwrap(),
            },
        );
        rules.insert(
            "ANTUSDT".into(),
            SymbolRules {
                min_qty: Decimal::from_str("0.1").unwrap(),
                step_size: Decimal::from_str("0.1").unwrap(),
                min_notional: Decimal::from(5),
                tick_size: Decimal::from_str("0.001").unwrap(),
            },
        );
        rules.insert(
            "HYPEUSDT".into(),
            SymbolRules {
                min_qty: Decimal::from_str("0.01").unwrap(),
                step_size: Decimal::from_str("0.01").unwrap(),
                min_notional: Decimal::from(5),
                tick_size: Decimal::from_str("0.001").unwrap(),
            },
        );

        Self {
            prices: Mutex::new(prices),
            max_leverages,
            rules,
            margin_calls: Mutex::new(vec![]),
            leverage_calls: Mutex::new(vec![]),
            orders: Mutex::new(vec![]),
            limit_orders: Mutex::new(vec![]),
            order_states: Mutex::new(HashMap::new()),
            cancelled_orders: Mutex::new(vec![]),
            live_positions: Mutex::new(HashMap::new()),
            user_trades: Mutex::new(vec![]),
            klines: Mutex::new(vec![]),
            next_fill_price: Mutex::new(None),
            fail_position_risk_remaining: Mutex::new(0),
            fail_market_order_remaining: Mutex::new(0),
            seq: Mutex::new(1000),
        }
    }
}

impl BinanceApi for FakeBinance {
    fn has_credentials(&self) -> bool {
        true
    }

    fn get_exchange_info(&self) -> BoxFuture<'_, HashMap<String, Value>> {
        let map: HashMap<String, Value> = self
            .rules
            .keys()
            .map(|k| (k.clone(), json!({ "symbol": k, "status": "TRADING" })))
            .collect();
        Box::pin(async move { map })
    }

    fn get_symbol_rules(&self, symbol: &str) -> BoxFuture<'_, Option<SymbolRules>> {
        let r = self.rules.get(symbol).cloned();
        Box::pin(async move { r })
    }

    fn get_symbol_price(&self, symbol: &str) -> BoxFuture<'_, Option<Decimal>> {
        let sym = symbol.to_string();
        Box::pin(async move { self.prices.lock().await.get(&sym).copied() })
    }

    fn get_symbol_max_leverage(&self, symbol: &str) -> BoxFuture<'_, i64> {
        let lev = self.max_leverages.get(symbol).copied().unwrap_or(20);
        Box::pin(async move { lev })
    }

    fn set_margin_type(&self, symbol: &str, margin_type: &str) -> BoxFuture<'_, bool> {
        let s = symbol.to_string();
        let m = margin_type.to_string();
        Box::pin(async move {
            self.margin_calls.lock().await.push((s, m));
            true
        })
    }

    fn set_leverage(&self, symbol: &str, leverage: i64) -> BoxFuture<'_, i64> {
        let s = symbol.to_string();
        Box::pin(async move {
            self.leverage_calls.lock().await.push((s, leverage));
            leverage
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
        _position_side: &str,
        reduce_only: bool,
        client_order_id: Option<&str>,
    ) -> BoxFuture<'_, OrderExecutionResult> {
        let sym = symbol.to_string();
        let side_s = side.to_string();
        let cid_opt = client_order_id.map(|s| s.to_string());
        Box::pin(async move {
            {
                let mut fail_cnt = self.fail_market_order_remaining.lock().await;
                if *fail_cnt > 0 {
                    *fail_cnt -= 1;
                    return OrderExecutionResult {
                        success: false,
                        data: json!({}),
                        error: Some("simulated transient error".into()),
                        raw: json!({ "code": -1001, "msg": "simulated transient error" }),
                    };
                }
            }
            let mut seq = self.seq.lock().await;
            *seq += 1;
            let oid = *seq;
            let cid = cid_opt.unwrap_or_else(|| format!("cid_{oid}"));

            let fill_px = self
                .next_fill_price
                .lock()
                .await
                .unwrap_or_else(|| Decimal::ZERO);
            let px = if fill_px > Decimal::ZERO {
                fill_px
            } else {
                self.prices
                    .lock()
                    .await
                    .get(&sym)
                    .copied()
                    .unwrap_or(Decimal::ONE)
            };

            let delta = if side_s == "BUY" { quantity } else { -quantity };
            {
                let mut lp = self.live_positions.lock().await;
                let entry = lp.entry(sym.clone()).or_insert(Decimal::ZERO);
                *entry += delta;
            }
            self.orders
                .lock()
                .await
                .push((sym.clone(), side_s.clone(), quantity, reduce_only));

            OrderExecutionResult {
                success: true,
                data: json!({
                    "orderId": oid,
                    "clientOrderId": cid,
                    "symbol": sym,
                    "side": side_s,
                    "executedQty": quantity.to_string(),
                    "avgPrice": px.to_string(),
                }),
                error: None,
                raw: json!({}),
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
        _position_side: &str,
        time_in_force: &str,
        reduce_only: bool,
        client_order_id: Option<&str>,
    ) -> BoxFuture<'_, OrderExecutionResult> {
        let sym = symbol.to_string();
        let side_s = side.to_string();
        let tif = time_in_force.to_string();
        let cid_opt = client_order_id.map(|s| s.to_string());
        Box::pin(async move {
            let mut seq = self.seq.lock().await;
            *seq += 1;
            let oid = *seq;
            let oid_str = oid.to_string();
            let cid = cid_opt.unwrap_or_else(|| format!("cid_lim_{oid}"));
            self.limit_orders.lock().await.push((
                sym.clone(),
                side_s.clone(),
                quantity,
                price,
                tif.clone(),
            ));
            let order_val = json!({
                "orderId": oid,
                "clientOrderId": cid,
                "symbol": sym,
                "side": side_s,
                "type": "LIMIT",
                "reduceOnly": reduce_only,
                "status": "NEW",
                "price": price.to_string(),
                "origQty": quantity.to_string(),
                "executedQty": "0",
                "avgPrice": "0",
                "timeInForce": tif,
            });
            self.order_states.lock().await.insert(oid_str, order_val.clone());
            OrderExecutionResult {
                success: true,
                data: order_val,
                error: None,
                raw: json!({}),
            }
        })
    }

    fn query_order(
        &self,
        _symbol: &str,
        order_id: Option<&str>,
        client_order_id: Option<&str>,
    ) -> BoxFuture<'_, OrderExecutionResult> {
        let oid = order_id.unwrap_or("").to_string();
        let cid = client_order_id.unwrap_or("").to_string();
        Box::pin(async move {
            let states = self.order_states.lock().await;
            let found = if !oid.is_empty() {
                states.get(&oid).cloned()
            } else {
                None
            }
            .or_else(|| {
                if cid.is_empty() {
                    None
                } else {
                    states
                        .values()
                        .find(|v| v.get("clientOrderId").and_then(|c| c.as_str()) == Some(cid.as_str()))
                        .cloned()
                }
            });
            if let Some(val) = found {
                OrderExecutionResult {
                    success: true,
                    data: val,
                    error: None,
                    raw: json!({}),
                }
            } else {
                OrderExecutionResult {
                    success: false,
                    data: json!({}),
                    error: Some("-2013 Order does not exist".into()),
                    raw: json!({ "code": -2013 }),
                }
            }
        })
    }

    fn query_open_orders(&self, _symbol: Option<&str>) -> BoxFuture<'_, Vec<Value>> {
        Box::pin(async move {
            self.order_states
                .lock()
                .await
                .values()
                .filter(|v| matches!(v.get("status").and_then(|s| s.as_str()), Some("NEW" | "PARTIALLY_FILLED")))
                .cloned()
                .collect()
        })
    }

    fn cancel_order(
        &self,
        _symbol: &str,
        order_id: Option<&str>,
        client_order_id: Option<&str>,
    ) -> BoxFuture<'_, OrderExecutionResult> {
        let oid = order_id.unwrap_or("").to_string();
        let cid = client_order_id.unwrap_or("").to_string();
        Box::pin(async move {
            let mut states = self.order_states.lock().await;
            let key = if !oid.is_empty() && states.contains_key(&oid) {
                oid.clone()
            } else if !cid.is_empty() {
                states
                    .iter()
                    .find(|(_, v)| v.get("clientOrderId").and_then(|c| c.as_str()) == Some(cid.as_str()))
                    .map(|(k, _)| k.clone())
                    .unwrap_or_else(|| oid.clone())
            } else {
                oid.clone()
            };
            self.cancelled_orders.lock().await.push(if !oid.is_empty() { oid } else { cid });
            let entry = states.entry(key).or_insert_with(|| json!({"executedQty": "0"}));
            if let Some(obj) = entry.as_object_mut() {
                obj.insert("status".into(), json!("CANCELED"));
            }
            OrderExecutionResult {
                success: true,
                data: entry.clone(),
                error: None,
                raw: json!({}),
            }
        })
    }

    fn get_position_risk(&self, symbol: Option<&str>) -> BoxFuture<'_, Result<Vec<Value>, String>> {
        let sym = symbol.unwrap_or("").to_string();
        Box::pin(async move {
            {
                let mut fail_cnt = self.fail_position_risk_remaining.lock().await;
                if *fail_cnt > 0 {
                    *fail_cnt -= 1;
                    return Err("simulated binance timeout".into());
                }
            }
            if sym.is_empty() {
                let lp = self.live_positions.lock().await.clone();
                let prices = self.prices.lock().await.clone();
                let list = lp
                    .into_iter()
                    .filter(|(_, a)| *a != Decimal::ZERO)
                    .map(|(s, a)| {
                        let px = prices.get(&s).copied().unwrap_or(Decimal::ZERO);
                        json!({
                            "symbol": s,
                            "positionAmt": a.to_string(),
                            "entryPrice": px.to_string(),
                        })
                    })
                    .collect();
                return Ok(list);
            }
            let amt = self
                .live_positions
                .lock()
                .await
                .get(&sym)
                .copied()
                .unwrap_or(Decimal::ZERO);
            if amt == Decimal::ZERO {
                return Ok(vec![]);
            }
            let px = self
                .prices
                .lock()
                .await
                .get(&sym)
                .copied()
                .unwrap_or(Decimal::ZERO);
            Ok(vec![json!({
                "symbol": sym,
                "positionAmt": amt.to_string(),
                "entryPrice": px.to_string(),
            })])
        })
    }

    fn get_account_summary(&self) -> BoxFuture<'_, Result<Value, String>> {
        Box::pin(async move {
            Ok(json!({
                "totalWalletBalance": "1000",
                "totalUnrealizedProfit": "0",
                "availableBalance": "1000",
                "totalMarginBalance": "1000",
            }))
        })
    }

    fn get_realized_pnl_income(&self, _limit: usize) -> BoxFuture<'_, Result<Vec<Value>, String>> {
        Box::pin(async move { Ok(vec![]) })
    }

    fn get_user_trades(
        &self,
        _symbol: &str,
        _limit: usize,
    ) -> BoxFuture<'_, Result<Vec<Value>, String>> {
        Box::pin(async move { Ok(self.user_trades.lock().await.clone()) })
    }

    fn get_klines(
        &self,
        _symbol: &str,
        _interval: &str,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<Value>, String>> {
        Box::pin(async move {
            let mut out = self.klines.lock().await.clone();
            if out.len() > limit {
                out.truncate(limit);
            }
            Ok(out)
        })
    }

    fn modify_limit_order(
        &self,
        _symbol: &str,
        order_id: &str,
        side: &str,
        quantity: Decimal,
        price: Decimal,
    ) -> BoxFuture<'_, OrderExecutionResult> {
        let oid = order_id.to_string();
        let side_s = side.to_string();
        Box::pin(async move {
            let mut states = self.order_states.lock().await;
            let Some(val) = states.get_mut(&oid) else {
                return OrderExecutionResult {
                    success: false,
                    data: json!({}),
                    error: Some("-2013 Order does not exist".into()),
                    raw: json!({ "code": -2013 }),
                };
            };
            if let Some(obj) = val.as_object_mut() {
                obj.insert("side".into(), json!(side_s));
                obj.insert("origQty".into(), json!(quantity.to_string()));
                obj.insert("price".into(), json!(price.to_string()));
            }
            OrderExecutionResult {
                success: true,
                data: val.clone(),
                error: None,
                raw: json!({}),
            }
        })
    }
}

fn test_settings(db_path: &str) -> Settings {
    let mut s = Settings::from_env();
    s.database_url = db_path.to_string();
    s.binance_copy_trade_enabled = true;
    s.binance_target_trader_codes = vec!["TRADER_TEST_1".to_string()];
    s.binance_notional_multiplier = 10.0;
    s.binance_max_open_age_sec = 60;
    s.binance_max_open_age_sec = 60;
    s.binance_max_add_multiplier = 5.0;
    s.binance_avg_px_drift_warn_pct = 0.01;
    s.binance_symbol_leverage_caps = parse_symbol_caps("ANTUSDT:20,SOXLUSDT:20");
    s.admin_password = "test_password".to_string();
    s.binance_api_key = String::new();
    s.binance_secret_key = String::new();
    s.okx_api_key = String::new();
    s.okx_secret_key = String::new();
    s.okx_passphrase = String::new();
    s.okx_ws_auto_subscribe = false;
    s
}

fn make_event(
    event_type: &str,
    inst_id: &str,
    pos_side: &str,
    trigger_price: Decimal,
    sub_pos_id: &str,
    pos_size: Option<Decimal>,
    raw_data: Option<Value>,
) -> PositionEvent {
    let now_ms = Utc::now().timestamp_millis();
    PositionEvent {
        id: 1,
        dedup_id: format!("dedup_{event_type}_{sub_pos_id}_{now_ms}"),
        trader_id: 1,
        sub_pos_id: sub_pos_id.to_string(),
        event_type: event_type.to_string(),
        inst_id: inst_id.to_string(),
        pos_side: pos_side.to_string(),
        trigger_price,
        current_price: None,
        pos_size,
        raw_data: raw_data.or_else(|| Some(json!({ "signal_time_ms": now_ms }))),
        notify_status: "PENDING".to_string(),
        notify_error: None,
        sent_at: None,
        created_at: Utc::now(),
    }
}

async fn setup_trader_in_db(pool: &sqlx::SqlitePool) {
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        r#"
        INSERT INTO monitored_traders (id, user_id, exchange, unique_code, nick_name, is_active, poll_interval, created_at, updated_at, is_deleted)
        VALUES (1, 'default', 'okx', 'TRADER_TEST_1', 'YANGMING.C', 1, 3, ?1, ?1, 0)
        "#,
    )
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
}

#[test]
fn test_calculate_order_quantity_exact_ceil_padding() {
    let qty = calculate_order_quantity(
        Decimal::from(1),
        Decimal::from(10),
        Decimal::from_str("0.001").unwrap(),
        Decimal::from_str("0.001").unwrap(),
        Decimal::from(5),
    );
    assert_eq!(qty, Decimal::from_str("0.500").unwrap());
    assert!(qty * Decimal::from(10) >= Decimal::from(5));
}

#[test]
fn test_change_detector_open_add_reduce_close() {
    let old_ms = Utc::now().timestamp_millis() - 7_200_000;
    let dto1 = StandardPositionDTO {
        sub_pos_id: "S1".into(),
        inst_id: "ETH-USDT-SWAP".into(),
        pos_side: "short".into(),
        open_avg_px: Decimal::from(2000),
        open_time: old_ms,
        sub_pos_status: "open".into(),
        margin_mode: "cross".into(),
        leverage: Decimal::from(10),
        mark_px: None,
        unrealized_pnl: None,
        pos_size: Some(Decimal::from(10)),
        raw_data: json!({ "subPos": "10" }),
    };

    let (evs, closed) = ChangeDetector::detect_changes(1, &HashMap::new(), &[dto1]);
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].event_type, "OPEN");
    assert!(closed.is_empty());

    let mut prev = HashMap::new();
    prev.insert(
        "S1".into(),
        TraderPosition {
            id: 1,
            trader_id: 1,
            sub_pos_id: "S1".into(),
            inst_id: "ETH-USDT-SWAP".into(),
            pos_side: "short".into(),
            open_avg_px: Decimal::from(2000),
            open_time: old_ms,
            sub_pos_status: "open".into(),
            margin_mode: "cross".into(),
            leverage: Decimal::from(10),
            raw_data: json!({ "subPos": "10" }),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        },
    );

    let dto_add = StandardPositionDTO {
        sub_pos_id: "S1".into(),
        inst_id: "ETH-USDT-SWAP".into(),
        pos_side: "short".into(),
        open_avg_px: Decimal::from(2050),
        open_time: old_ms,
        sub_pos_status: "open".into(),
        margin_mode: "cross".into(),
        leverage: Decimal::from(10),
        mark_px: None,
        unrealized_pnl: None,
        pos_size: Some(Decimal::from(30)),
        raw_data: json!({ "subPos": "30" }),
    };
    let (add_evs, _) = ChangeDetector::detect_changes(1, &prev, &[dto_add]);
    assert_eq!(add_evs.len(), 1);
    assert_eq!(add_evs[0].event_type, "ADD");
    assert!(add_evs[0].raw_data["signal_time_ms"].as_i64().unwrap() > old_ms);

    let (close_evs, closed_ids) = ChangeDetector::detect_changes(1, &prev, &[]);
    assert_eq!(close_evs.len(), 1);
    assert_eq!(close_evs[0].event_type, "CLOSE");
    assert_eq!(closed_ids, vec!["S1".to_string()]);
}

#[tokio::test]
async fn test_copytrade_stale_dynamic_add_cap_drift_reduce_and_concurrency() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let settings = test_settings(&db_path);
    let pool = create_pool(&db_path).await.unwrap();
    setup_trader_in_db(&pool).await;

    let okx = Arc::new(OKXExchangeAdapter::new(&settings));
    let okx_ws = OkxWsClient::new(settings.okx_ws_url.clone(), false);
    let binance = Arc::new(FakeBinance::new());
    let notifier = Arc::new(FakeNotifier::default());
    let symbol_locks = Arc::new(SymbolLockRegistry::new());
    let risk = Arc::new(RiskEngine::new(pool.clone()));
    let outbox = Arc::new(OutboxWorker::new(
        pool.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
    ));
    let pending_service = Arc::new(PendingOrderService::new(
        pool.clone(),
        settings.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
        outbox.clone(),
    ));
    let svc = Arc::new(CopyTradeService::new(
        pool.clone(),
        settings,
        okx,
        okx_ws.clone(),
        binance.clone(),
        notifier.clone(),
        pending_service,
        symbol_locks,
        risk,
        outbox,
        Arc::new(CopyRuleEngine::new(pool.clone())),
        Arc::new(MetricsRegistry::new()),
    ));

    // 1. Stale OPEN (120s old > 60s) should be rejected
    let stale_ms = Utc::now().timestamp_millis() - 120_000;
    let stale_ev = make_event(
        "OPEN",
        "ETH-USDT-SWAP",
        "short",
        Decimal::from(2000),
        "SUB_STALE",
        Some(Decimal::from(10)),
        Some(json!({ "openTime": stale_ms.to_string() })),
    );
    svc.process_event(&stale_ev, "TRADER_TEST_1", "YANGMING.C")
        .await;
    assert_eq!(binance.orders.lock().await.len(), 0);
    assert!(notifier
        .html_messages
        .lock()
        .await
        .iter()
        .any(|m| m.contains("信号超时拦截")));

    // 2. Fresh OPEN on ETH short @ 2000 (50U -> 0.025 ETH)
    okx_ws
        .seed_ticker("ETH-USDT-SWAP", Decimal::from(2000), None)
        .await;
    let open_ev = make_event(
        "OPEN",
        "ETH-USDT-SWAP",
        "short",
        Decimal::from(2000),
        "SUB_1",
        Some(Decimal::from(10)),
        None,
    );
    svc.process_event(&open_ev, "TRADER_TEST_1", "YANGMING.C")
        .await;
    assert_eq!(binance.orders.lock().await.len(), 1);
    assert_eq!(binance.orders.lock().await[0].2, Decimal::from_str("0.025").unwrap());
    assert_eq!(binance.leverage_calls.lock().await.len(), 1);

    // 3. In-place ADD: 10 -> 30 (+200% -> 0.050 ETH), no repeat leverage call
    okx_ws
        .seed_ticker("ETH-USDT-SWAP", Decimal::from(2040), None)
        .await;
    binance
        .prices
        .lock()
        .await
        .insert("ETHUSDT".into(), Decimal::from(2040));
    let add_ev = make_event(
        "ADD",
        "ETH-USDT-SWAP",
        "short",
        Decimal::from(2040),
        "SUB_1",
        Some(Decimal::from(30)),
        Some(json!({
            "prev_size": "10",
            "cur_size": "30",
            "openTime": (Utc::now().timestamp_millis() - 3_600_000).to_string(),
            "signal_time_ms": Utc::now().timestamp_millis(),
        })),
    );
    svc.process_event(&add_ev, "TRADER_TEST_1", "YANGMING.C").await;
    assert_eq!(binance.orders.lock().await.len(), 2);
    assert_eq!(binance.orders.lock().await[1].2, Decimal::from_str("0.050").unwrap());
    assert_eq!(binance.leverage_calls.lock().await.len(), 1);

    // 4. Partial REDUCE by 40% (30 -> 18) -> closes 0.030 ETH, keeps 0.045 ETH open
    binance
        .prices
        .lock()
        .await
        .insert("ETHUSDT".into(), Decimal::from(1950));
    let reduce_ev = make_event(
        "REDUCE",
        "ETH-USDT-SWAP",
        "short",
        Decimal::from(1950),
        "SUB_1",
        Some(Decimal::from(18)),
        Some(json!({ "prev_size": "30", "cur_size": "18" })),
    );
    svc.process_event(&reduce_ev, "TRADER_TEST_1", "YANGMING.C")
        .await;
    let row = sqlx::query(
        "SELECT * FROM copy_trade_positions WHERE sub_pos_id = 'SUB_1' LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let pos = row_to_copy_position(&row);
    assert_eq!(pos.status, "open");
    assert_eq!(pos.binance_qty, Decimal::from_str("0.045").unwrap());

    // 5. Final CLOSE -> closes remaining 0.045
    let close_ev = make_event(
        "CLOSE",
        "ETH-USDT-SWAP",
        "short",
        Decimal::from(1950),
        "SUB_1",
        Some(Decimal::from(18)),
        None,
    );
    svc.process_event(&close_ev, "TRADER_TEST_1", "YANGMING.C")
        .await;
    let row_closed = sqlx::query(
        "SELECT * FROM copy_trade_positions WHERE sub_pos_id = 'SUB_1' LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let pos_closed = row_to_copy_position(&row_closed);
    assert_eq!(pos_closed.status, "closed");

    // 6. Special symbol leverage cap + drift warning on ANTHROPIC-USDT-SWAP -> ANTUSDT (capped at 20x)
    okx_ws
        .seed_ticker("ANTHROPIC-USDT-SWAP", Decimal::from(10), None)
        .await;
    binance
        .prices
        .lock()
        .await
        .insert("ANTUSDT".into(), Decimal::from_str("9.8").unwrap());
    let ant_ev = make_event(
        "OPEN",
        "ANTHROPIC-USDT-SWAP",
        "short",
        Decimal::from(10),
        "SUB_ANT",
        Some(Decimal::from(10)),
        None,
    );
    svc.process_event(&ant_ev, "TRADER_TEST_1", "YANGMING.C").await;
    assert!(binance
        .leverage_calls
        .lock()
        .await
        .iter()
        .any(|(s, l)| s == "ANTUSDT" && *l == 20));
    assert!(notifier
        .html_messages
        .lock()
        .await
        .iter()
        .any(|m| m.contains("均价偏离预警")));

    // 7. Concurrent same-symbol events serialized cleanly
    okx_ws
        .seed_ticker("BTC-USDT-SWAP", Decimal::from(60000), None)
        .await;
    let btc_open = make_event(
        "OPEN",
        "BTC-USDT-SWAP",
        "long",
        Decimal::from(60000),
        "BTC_1",
        Some(Decimal::from(10)),
        None,
    );
    svc.process_event(&btc_open, "TRADER_TEST_1", "YANGMING.C")
        .await;

    let btc_add_1 = make_event(
        "ADD",
        "BTC-USDT-SWAP",
        "long",
        Decimal::from(60000),
        "BTC_1",
        Some(Decimal::from(20)),
        Some(json!({ "prev_size": "10", "cur_size": "20", "signal_time_ms": Utc::now().timestamp_millis() })),
    );
    let btc_add_2 = make_event(
        "ADD",
        "BTC-USDT-SWAP",
        "long",
        Decimal::from(60000),
        "BTC_1",
        Some(Decimal::from(40)),
        Some(json!({ "prev_size": "20", "cur_size": "40", "signal_time_ms": Utc::now().timestamp_millis() })),
    );
    tokio::join!(
        svc.process_event(&btc_add_1, "TRADER_TEST_1", "YANGMING.C"),
        svc.process_event(&btc_add_2, "TRADER_TEST_1", "YANGMING.C"),
    );
    let btc_row = sqlx::query("SELECT * FROM copy_trade_positions WHERE sub_pos_id = 'BTC_1'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let btc_pos = row_to_copy_position(&btc_row);
    assert_eq!(btc_pos.binance_qty, Decimal::from_str("0.004").unwrap());
}

#[tokio::test]
async fn test_axum_router_auth_and_endpoints() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let settings = test_settings(&db_path);
    let pool = create_pool(&db_path).await.unwrap();
    setup_trader_in_db(&pool).await;

    let state = AppState::build(pool, settings);
    let app = build_router(state);

    // 1. /health public
    let health_resp = app
        .clone()
        .oneshot(Request::builder().uri("/health").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(health_resp.status(), StatusCode::OK);

    // 2. Unauthenticated /api/v1/traders returns 401
    let unauth_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/traders")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);

    // 3. Login returns Bearer token
    let login_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"password":"test_password"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login_resp.status(), StatusCode::OK);
    let login_body: Value =
        serde_json::from_slice(&login_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let token = login_body["data"]["token"].as_str().unwrap().to_string();

    // 4. Authenticated /api/v1/traders & /api/v1/copytrade/status
    let traders_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/traders")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(traders_resp.status(), StatusCode::OK);
    let body_bytes = traders_resp.into_body().collect().await.unwrap().to_bytes();
    let json_body: Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(json_body["code"], 0);
    assert_eq!(json_body["data"]["total"], 1);

    let ct_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/copytrade/status")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ct_resp.status(), StatusCode::OK);
    let ct_bytes = ct_resp.into_body().collect().await.unwrap().to_bytes();
    let ct_json: Value = serde_json::from_slice(&ct_bytes).unwrap();
    assert!(ct_json["data"]["okx_ws"].is_object());
    assert!(ct_json["data"]["pending_orders_count"].is_number());

    let po_resp = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/copytrade/pending-orders")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(po_resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_okx_ws_price_parser_and_cache() {
    let ws = OkxWsClient::new("wss://ws.okx.com:8443/ws/v5/public", true);
    ws.handle_text_frame("pong").await;
    ws.handle_text_frame(r#"{"event":"subscribe","arg":{"channel":"tickers","instId":"ETH-USDT-SWAP"}}"#)
        .await;
    ws.handle_text_frame(
        r#"{"arg":{"channel":"tickers","instId":"ETH-USDT-SWAP"},"data":[{"instId":"ETH-USDT-SWAP","last":"2055.5","markPx":"2054.2"}]}"#,
    )
    .await;

    let px = ws.get_price("eth-usdt-swap").await.unwrap();
    assert_eq!(px, Decimal::from_str("2055.5").unwrap());

    let ticker = ws.get_ticker("ETH-USDT-SWAP").await.unwrap();
    assert_eq!(ticker.mark_px, Some(Decimal::from_str("2054.2").unwrap()));
}

#[test]
fn test_format_price_and_favorable_check() {
    assert_eq!(
        format_price(Decimal::from_str("10.1234").unwrap(), Decimal::from_str("0.05").unwrap()),
        Decimal::from_str("10.1").unwrap()
    );
    assert!(CopyTradeService::is_favorable_price("BUY", Decimal::from(1990), Decimal::from(2000)));
    assert!(!CopyTradeService::is_favorable_price("BUY", Decimal::from(2010), Decimal::from(2000)));
    assert!(CopyTradeService::is_favorable_price("SELL", Decimal::from(2010), Decimal::from(2000)));
    assert!(!CopyTradeService::is_favorable_price("SELL", Decimal::from(1990), Decimal::from(2000)));
}

#[tokio::test]
async fn test_copytrade_favorable_unfavorable_split_and_pending_lifecycle() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let settings = test_settings(&db_path);
    // spread does NOT block copy-trade
    let pool = create_pool(&db_path).await.unwrap();
    setup_trader_in_db(&pool).await;

    let okx = Arc::new(OKXExchangeAdapter::new(&settings));
    let okx_ws = OkxWsClient::new(settings.okx_ws_url.clone(), false);
    let binance = Arc::new(FakeBinance::new());
    let notifier = Arc::new(FakeNotifier::default());
    let symbol_locks = Arc::new(SymbolLockRegistry::new());
    let risk = Arc::new(RiskEngine::new(pool.clone()));
    let outbox = Arc::new(OutboxWorker::new(
        pool.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
    ));
    let pending_service = Arc::new(PendingOrderService::new(
        pool.clone(),
        settings.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
        outbox.clone(),
    ));
    let svc = Arc::new(CopyTradeService::new(
        pool.clone(),
        settings,
        okx,
        okx_ws.clone(),
        binance.clone(),
        notifier.clone(),
        pending_service.clone(),
        symbol_locks,
        risk,
        outbox,
        Arc::new(CopyRuleEngine::new(pool.clone())),
        Arc::new(MetricsRegistry::new()),
    ));

    // 1. Favorable BUY even with huge OKX vs Binance spread (should execute 100% market, 0 limit)
    okx_ws
        .seed_ticker("ETH-USDT-SWAP", Decimal::from(1950), None)
        .await;
    binance
        .prices
        .lock()
        .await
        .insert("ETHUSDT".into(), Decimal::from(2200)); // >10% spread vs 1950/2000
    let fav_buy = make_event(
        "OPEN",
        "ETH-USDT-SWAP",
        "long",
        Decimal::from(2000),
        "SUB_FAV_LONG",
        Some(Decimal::from(5)),
        None,
    );
    svc.process_event(&fav_buy, "TRADER_TEST_1", "YANGMING.C").await;
    assert_eq!(binance.orders.lock().await.len(), 1);
    assert_eq!(binance.limit_orders.lock().await.len(), 0);

    // 2. Unfavorable BUY (OKX 2060 > trigger 2000): 50% market + 50% limit @ 2000
    okx_ws
        .seed_ticker("ETH-USDT-SWAP", Decimal::from(2060), None)
        .await;
    binance
        .prices
        .lock()
        .await
        .insert("ETHUSDT".into(), Decimal::from(2000));
    let unfav_buy = make_event(
        "OPEN",
        "ETH-USDT-SWAP",
        "long",
        Decimal::from(2000),
        "SUB_UNFAV_LONG",
        Some(Decimal::from(5)),
        None,
    );
    svc.process_event(&unfav_buy, "TRADER_TEST_1", "YANGMING.C").await;
    assert_eq!(binance.orders.lock().await.len(), 2);
    assert_eq!(binance.orders.lock().await[1].2, Decimal::from_str("0.012").unwrap());
    assert_eq!(binance.limit_orders.lock().await.len(), 1);
    assert_eq!(binance.limit_orders.lock().await[0].2, Decimal::from_str("0.013").unwrap());
    assert_eq!(binance.limit_orders.lock().await[0].3, Decimal::from(2000));

    let po_row = sqlx::query(
        "SELECT * FROM copy_trade_pending_orders WHERE sub_pos_id = 'SUB_UNFAV_LONG' LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let po = row_to_pending_order(&po_row);
    assert_eq!(po.status, "PENDING");
    let oid = po.binance_order_id.clone().unwrap();

    // 3. Simulate partial fill (0.005) -> poll_once updates position & status PARTIAL
    {
        let mut states = binance.order_states.lock().await;
        let st = states.get_mut(&oid).unwrap().as_object_mut().unwrap();
        st.insert("status".into(), json!("PARTIALLY_FILLED"));
        st.insert("executedQty".into(), json!("0.005"));
        st.insert("avgPrice".into(), json!("2000"));
    }
    pending_service.poll_once().await;

    let pos_after_partial = row_to_copy_position(
        &sqlx::query("SELECT * FROM copy_trade_positions WHERE sub_pos_id = 'SUB_UNFAV_LONG'")
            .fetch_one(&pool)
            .await
            .unwrap(),
    );
    assert_eq!(pos_after_partial.binance_qty, Decimal::from_str("0.017").unwrap());
    assert_eq!(pos_after_partial.pending_status.as_deref(), Some("PARTIAL"));

    // 4. Simulate complete fill (0.013) -> poll_once completes position & publishes alert
    {
        let mut states = binance.order_states.lock().await;
        let st = states.get_mut(&oid).unwrap().as_object_mut().unwrap();
        st.insert("status".into(), json!("FILLED"));
        st.insert("executedQty".into(), json!("0.013"));
        st.insert("avgPrice".into(), json!("2000"));
    }
    pending_service.poll_once().await;

    let pos_after_fill = row_to_copy_position(
        &sqlx::query("SELECT * FROM copy_trade_positions WHERE sub_pos_id = 'SUB_UNFAV_LONG'")
            .fetch_one(&pool)
            .await
            .unwrap(),
    );
    assert_eq!(pos_after_fill.binance_qty, Decimal::from_str("0.025").unwrap());
    assert_eq!(pos_after_fill.pending_status.as_deref(), Some("FILLED"));
    assert!(notifier
        .html_messages
        .lock()
        .await
        .iter()
        .any(|m| m.contains("挂单补齐成交")));

    // 5. Unfavorable SELL on ANTUSDT (OKX 9.5 < trigger 10.0) -> splits + CANCEL on CLOSE
    okx_ws
        .seed_ticker("ANT-USDT-SWAP", Decimal::from_str("9.5").unwrap(), None)
        .await;
    let unfav_sell = make_event(
        "OPEN",
        "ANT-USDT-SWAP",
        "short",
        Decimal::from(10),
        "SUB_UNFAV_SHORT",
        Some(Decimal::from(10)),
        None,
    );
    svc.process_event(&unfav_sell, "TRADER_TEST_1", "YANGMING.C").await;
    assert_eq!(binance.limit_orders.lock().await.len(), 2);

    let short_po = row_to_pending_order(
        &sqlx::query("SELECT * FROM copy_trade_pending_orders WHERE sub_pos_id = 'SUB_UNFAV_SHORT'")
            .fetch_one(&pool)
            .await
            .unwrap(),
    );
    let short_oid = short_po.binance_order_id.clone().unwrap();

    // CLOSE triggers cancel of remaining limit order before market close
    let close_short = make_event(
        "CLOSE",
        "ANT-USDT-SWAP",
        "short",
        Decimal::from_str("9.5").unwrap(),
        "SUB_UNFAV_SHORT",
        Some(Decimal::from(10)),
        None,
    );
    svc.process_event(&close_short, "TRADER_TEST_1", "YANGMING.C").await;
    assert!(binance.cancelled_orders.lock().await.contains(&short_oid));
    let short_po_after = row_to_pending_order(
        &sqlx::query("SELECT * FROM copy_trade_pending_orders WHERE id = ?1")
            .bind(short_po.id)
            .fetch_one(&pool)
            .await
            .unwrap(),
    );
    assert_eq!(short_po_after.status, "CANCELLED");

    // 6. Expiration test: force pending row expire_at into the past and run poll_once
    okx_ws
        .seed_ticker("ANT-USDT-SWAP", Decimal::from_str("9.5").unwrap(), None)
        .await;
    let exp_sell = make_event(
        "OPEN",
        "ANT-USDT-SWAP",
        "short",
        Decimal::from(10),
        "SUB_EXPIRE_SHORT",
        Some(Decimal::from(10)),
        None,
    );
    svc.process_event(&exp_sell, "TRADER_TEST_1", "YANGMING.C").await;
    let past_str = (Utc::now() - chrono::Duration::seconds(60)).to_rfc3339();
    sqlx::query("UPDATE copy_trade_pending_orders SET expire_at = ?1 WHERE sub_pos_id = 'SUB_EXPIRE_SHORT'")
        .bind(&past_str)
        .execute(&pool)
        .await
        .unwrap();
    pending_service.poll_once().await;

    let exp_po = row_to_pending_order(
        &sqlx::query("SELECT * FROM copy_trade_pending_orders WHERE sub_pos_id = 'SUB_EXPIRE_SHORT'")
            .fetch_one(&pool)
            .await
            .unwrap(),
    );
    assert_eq!(exp_po.status, "EXPIRED");
    assert!(notifier
        .html_messages
        .lock()
        .await
        .iter()
        .any(|m| m.contains("挂单超时已撤单")));
}

#[tokio::test]
async fn test_prune_position_events_caps_at_20() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let pool = create_pool(&db_path).await.unwrap();

    sqlx::query(
        "INSERT INTO monitored_traders (user_id, exchange, unique_code, nick_name, is_active, poll_interval, is_deleted) VALUES ('default', 'okx', 'T_PRUNE', 'PruneTrader', 1, 3, 0)",
    )
    .execute(&pool)
    .await
    .unwrap();

    for i in 1..=30 {
        let is_del = if i <= 5 { 1 } else { 0 };
        sqlx::query(
            r#"
            INSERT INTO position_events (
                user_id, dedup_id, trader_id, sub_pos_id, event_type,
                inst_id, pos_side, trigger_price, notify_status, is_deleted
            ) VALUES ('default', ?1, 1, 'SP1', 'OPEN', 'BTC-USDT-SWAP', 'long', '60000', 'SENT', ?2)
            "#,
        )
        .bind(format!("dedup_{i}"))
        .bind(is_del)
        .execute(&pool)
        .await
        .unwrap();
    }

    okx_sentinel_backend::db::prune_position_events(&pool, 20).await;

    let (total_cnt,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM position_events")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(total_cnt, 20);

    let (min_id,): (i64,) = sqlx::query_as("SELECT MIN(id) FROM position_events")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(min_id, 11);
}

#[tokio::test]
async fn test_partial_reduce_never_full_closes_and_sibling_close_partial() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let settings = test_settings(&db_path);
    let pool = create_pool(&db_path).await.unwrap();
    setup_trader_in_db(&pool).await;

    let okx = Arc::new(OKXExchangeAdapter::new(&settings));
    let okx_ws = OkxWsClient::new(settings.okx_ws_url.clone(), false);
    let binance = Arc::new(FakeBinance::new());
    let notifier = Arc::new(FakeNotifier::default());
    let symbol_locks = Arc::new(SymbolLockRegistry::new());
    let risk = Arc::new(RiskEngine::new(pool.clone()));
    let outbox = Arc::new(OutboxWorker::new(
        pool.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
    ));
    let pending_service = Arc::new(PendingOrderService::new(
        pool.clone(),
        settings.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
        outbox.clone(),
    ));
    let svc = Arc::new(CopyTradeService::new(
        pool.clone(),
        settings,
        okx,
        okx_ws.clone(),
        binance.clone(),
        notifier.clone(),
        pending_service,
        symbol_locks,
        risk,
        outbox,
        Arc::new(CopyRuleEngine::new(pool.clone())),
        Arc::new(MetricsRegistry::new()),
    ));

    // Open ANTUSDT long @ 10 -> 50U => 5.0 ANT
    okx_ws
        .seed_ticker("ANT-USDT-SWAP", Decimal::from(10), None)
        .await;
    let open_ev = make_event(
        "OPEN",
        "ANT-USDT-SWAP",
        "long",
        Decimal::from(10),
        "ANT_SUB_1",
        Some(Decimal::from(100)),
        None,
    );
    svc.process_event(&open_ev, "TRADER_TEST_1", "YANGMING.C")
        .await;
    assert_eq!(binance.orders.lock().await.len(), 1);
    assert_eq!(
        *binance.live_positions.lock().await.get("ANTUSDT").unwrap(),
        Decimal::from(5)
    );

    // 1) Tiny 1% REDUCE (100 -> 99) => desired 0.05 ANT (< min_qty 0.1 and < min_notional $5).
    // Must SKIP rather than bumping/falling back to full close!
    let tiny_reduce = make_event(
        "REDUCE",
        "ANT-USDT-SWAP",
        "long",
        Decimal::from(10),
        "ANT_SUB_1",
        Some(Decimal::from(99)),
        Some(json!({ "prev_size": "100", "cur_size": "99" })),
    );
    svc.process_event(&tiny_reduce, "TRADER_TEST_1", "YANGMING.C")
        .await;
    assert_eq!(binance.orders.lock().await.len(), 1);
    assert_eq!(
        *binance.live_positions.lock().await.get("ANTUSDT").unwrap(),
        Decimal::from(5)
    );

    // 2) REDUCE missing valid prev_size must ALSO SKIP (never full close)
    let invalid_reduce = make_event(
        "REDUCE",
        "ANT-USDT-SWAP",
        "long",
        Decimal::from(10),
        "ANT_SUB_1",
        Some(Decimal::from(50)),
        Some(json!({})),
    );
    svc.process_event(&invalid_reduce, "TRADER_TEST_1", "YANGMING.C")
        .await;
    assert_eq!(binance.orders.lock().await.len(), 1);
    assert_eq!(
        *binance.live_positions.lock().await.get("ANTUSDT").unwrap(),
        Decimal::from(5)
    );

    // 3) Valid 40% REDUCE (100 -> 60) => closes 2.0 ANT, keeps 3.0 ANT open
    let valid_reduce = make_event(
        "REDUCE",
        "ANT-USDT-SWAP",
        "long",
        Decimal::from(10),
        "ANT_SUB_1",
        Some(Decimal::from(60)),
        Some(json!({ "prev_size": "100", "cur_size": "60" })),
    );
    svc.process_event(&valid_reduce, "TRADER_TEST_1", "YANGMING.C")
        .await;
    assert_eq!(binance.orders.lock().await.len(), 2);
    assert_eq!(
        *binance.live_positions.lock().await.get("ANTUSDT").unwrap(),
        Decimal::from(3)
    );

    // 4) Simulate sibling OKX sub-position still open (60 closed vs 120 still open => close 1/3 = 1.0 ANT, keep 2.0 ANT)
    sqlx::query(
        r#"
        INSERT INTO trader_positions (
            user_id, trader_id, sub_pos_id, inst_id, pos_side,
            open_avg_px, open_time, sub_pos_status, margin_mode, leverage, raw_data, is_deleted
        ) VALUES ('default', 1, 'ANT_SUB_2', 'ANT-USDT-SWAP', 'long', '10', 1000, 'open', 'cross', '10', '{"pos":"120"}', 0)
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();

    let close_one = make_event(
        "CLOSE",
        "ANT-USDT-SWAP",
        "long",
        Decimal::from(10),
        "ANT_SUB_1",
        Some(Decimal::from(60)),
        None,
    );
    svc.process_event(&close_one, "TRADER_TEST_1", "YANGMING.C")
        .await;
    assert_eq!(binance.orders.lock().await.len(), 3);
    assert_eq!(
        *binance.live_positions.lock().await.get("ANTUSDT").unwrap(),
        Decimal::from(2)
    );
}

#[tokio::test]
async fn test_prune_historical_tables_preserves_open_and_caps_closed() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let pool = create_pool(&db_path).await.unwrap();
    setup_trader_in_db(&pool).await;

    for _ in 1..=220 {
        sqlx::query(
            "INSERT INTO copy_trade_orders (trader_id, sub_pos_id, action, binance_symbol, side, quantity, status, is_deleted) VALUES (1, 'SP', 'OPEN', 'BTCUSDT', 'BUY', '0.01', 'FILLED', 0)",
        )
        .execute(&pool)
        .await
        .unwrap();
    }

    for i in 1..=2 {
        sqlx::query(
            "INSERT INTO trader_positions (user_id, trader_id, sub_pos_id, inst_id, pos_side, open_avg_px, open_time, sub_pos_status, margin_mode, leverage, raw_data, is_deleted) VALUES ('default', 1, ?1, 'BTC-USDT-SWAP', 'long', '60000', 1000, 'open', 'cross', '10', '{}', 0)",
        )
        .bind(format!("OPEN_TP_{i}"))
        .execute(&pool)
        .await
        .unwrap();
    }
    for i in 1..=65 {
        sqlx::query(
            "INSERT INTO trader_positions (user_id, trader_id, sub_pos_id, inst_id, pos_side, open_avg_px, open_time, sub_pos_status, margin_mode, leverage, raw_data, is_deleted) VALUES ('default', 1, ?1, 'BTC-USDT-SWAP', 'long', '60000', 1000, 'closed', 'cross', '10', '{}', 0)",
        )
        .bind(format!("CLOSED_TP_{i}"))
        .execute(&pool)
        .await
        .unwrap();
    }

    okx_sentinel_backend::db::prune_historical_tables(&pool).await;

    let (orders_cnt,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM copy_trade_orders")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(orders_cnt, 200);

    let (open_tp_cnt,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM trader_positions WHERE sub_pos_status = 'open'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(open_tp_cnt, 2);

    let (closed_tp_cnt,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM trader_positions WHERE sub_pos_status != 'open'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(closed_tp_cnt, 50);
}

#[test]
fn test_close_dedup_id_changes_across_reopen_cycles() {
    let open_ms = 1_700_000_000_000i64;
    let t1 = Utc::now() - chrono::Duration::hours(2);
    let t2 = Utc::now();

    let mut prev1 = HashMap::new();
    prev1.insert(
        "S_REOPEN".into(),
        TraderPosition {
            id: 1,
            trader_id: 1,
            sub_pos_id: "S_REOPEN".into(),
            inst_id: "BTC-USDT-SWAP".into(),
            pos_side: "short".into(),
            open_avg_px: Decimal::from(50000),
            open_time: open_ms,
            sub_pos_status: "open".into(),
            margin_mode: "cross".into(),
            leverage: Decimal::from(10),
            raw_data: json!({ "pos": "10" }),
            created_at: t1,
            updated_at: t1,
        },
    );

    let mut prev2 = HashMap::new();
    prev2.insert(
        "S_REOPEN".into(),
        TraderPosition {
            id: 1,
            trader_id: 1,
            sub_pos_id: "S_REOPEN".into(),
            inst_id: "BTC-USDT-SWAP".into(),
            pos_side: "short".into(),
            open_avg_px: Decimal::from(50000),
            open_time: open_ms,
            sub_pos_status: "open".into(),
            margin_mode: "cross".into(),
            leverage: Decimal::from(10),
            raw_data: json!({ "pos": "8" }),
            created_at: t1,
            updated_at: t2,
        },
    );

    let (ev1, _) = ChangeDetector::detect_changes(1, &prev1, &[]);
    let (ev2, _) = ChangeDetector::detect_changes(1, &prev2, &[]);
    assert_eq!(ev1.len(), 1);
    assert_eq!(ev2.len(), 1);
    assert_ne!(ev1[0].dedup_id, ev2[0].dedup_id);
}

#[tokio::test]
async fn test_orbit_positions_returns_err_without_api_key() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let mut settings = test_settings(&db_path);
    settings.okx_api_key = String::new();
    settings.okx_secret_key = String::new();
    settings.okx_passphrase = String::new();

    let okx = OKXExchangeAdapter::new(&settings);
    let res = okx.get_orbit_positions("872859615007289344").await;
    assert!(res.is_err());
}

#[tokio::test]
async fn test_close_binance_risk_error_never_marks_closed_and_retries_market_order() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let settings = test_settings(&db_path);
    let pool = create_pool(&db_path).await.unwrap();
    setup_trader_in_db(&pool).await;

    let okx = Arc::new(OKXExchangeAdapter::new(&settings));
    let okx_ws = OkxWsClient::new(settings.okx_ws_url.clone(), false);
    let binance = Arc::new(FakeBinance::new());
    let notifier = Arc::new(FakeNotifier::default());
    let symbol_locks = Arc::new(SymbolLockRegistry::new());
    let risk = Arc::new(RiskEngine::new(pool.clone()));
    let outbox = Arc::new(OutboxWorker::new(
        pool.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
    ));
    let pending_service = Arc::new(PendingOrderService::new(
        pool.clone(),
        settings.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
        outbox.clone(),
    ));
    let svc = Arc::new(CopyTradeService::new(
        pool.clone(),
        settings,
        okx,
        okx_ws.clone(),
        binance.clone(),
        notifier.clone(),
        pending_service,
        symbol_locks,
        risk,
        outbox,
        Arc::new(CopyRuleEngine::new(pool.clone())),
        Arc::new(MetricsRegistry::new()),
    ));

    // Open ETH short (0.025 ETH)
    okx_ws
        .seed_ticker("ETH-USDT-SWAP", Decimal::from(2000), None)
        .await;
    let open_ev = make_event(
        "OPEN",
        "ETH-USDT-SWAP",
        "short",
        Decimal::from(2000),
        "SUB_RETRY",
        Some(Decimal::from(10)),
        None,
    );
    svc.process_event(&open_ev, "TRADER_TEST_1", "YANGMING.C")
        .await;

    // Case A: all 3 get_position_risk attempts fail -> DB stays 'open', live position preserved, alert sent
    *binance.fail_position_risk_remaining.lock().await = 3;
    let close_ev = make_event(
        "CLOSE",
        "ETH-USDT-SWAP",
        "short",
        Decimal::from(1980),
        "SUB_RETRY",
        Some(Decimal::from(10)),
        None,
    );
    svc.process_event(&close_ev, "TRADER_TEST_1", "YANGMING.C")
        .await;

    let pos_still_open = row_to_copy_position(
        &sqlx::query("SELECT * FROM copy_trade_positions WHERE sub_pos_id = 'SUB_RETRY'")
            .fetch_one(&pool)
            .await
            .unwrap(),
    );
    assert_eq!(pos_still_open.status, "open");
    assert_ne!(
        *binance.live_positions.lock().await.get("ETHUSDT").unwrap(),
        Decimal::ZERO
    );
    assert!(notifier
        .html_messages
        .lock()
        .await
        .iter()
        .any(|m| m.contains("平仓前查仓失败")));

    // Case B: first reduceOnly market order fails, second attempt succeeds via retry
    *binance.fail_market_order_remaining.lock().await = 1;
    svc.process_event(&close_ev, "TRADER_TEST_1", "YANGMING.C")
        .await;

    let pos_closed = row_to_copy_position(
        &sqlx::query("SELECT * FROM copy_trade_positions WHERE sub_pos_id = 'SUB_RETRY'")
            .fetch_one(&pool)
            .await
            .unwrap(),
    );
    assert_eq!(pos_closed.status, "closed");
    assert_eq!(
        *binance.live_positions.lock().await.get("ETHUSDT").unwrap(),
        Decimal::ZERO
    );
}

#[tokio::test]
async fn test_full_close_converges_full_live_qty_and_closes_all_rows() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let settings = test_settings(&db_path);
    let pool = create_pool(&db_path).await.unwrap();
    setup_trader_in_db(&pool).await;

    let okx = Arc::new(OKXExchangeAdapter::new(&settings));
    let okx_ws = OkxWsClient::new(settings.okx_ws_url.clone(), false);
    let binance = Arc::new(FakeBinance::new());
    let notifier = Arc::new(FakeNotifier::default());
    let symbol_locks = Arc::new(SymbolLockRegistry::new());
    let risk = Arc::new(RiskEngine::new(pool.clone()));
    let outbox = Arc::new(OutboxWorker::new(
        pool.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
    ));
    let pending_service = Arc::new(PendingOrderService::new(
        pool.clone(),
        settings.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
        outbox.clone(),
    ));
    let svc = Arc::new(CopyTradeService::new(
        pool.clone(),
        settings,
        okx,
        okx_ws,
        binance.clone(),
        notifier,
        pending_service,
        symbol_locks,
        risk,
        outbox,
        Arc::new(CopyRuleEngine::new(pool.clone())),
        Arc::new(MetricsRegistry::new()),
    ));

    // Seed two DB open rows for BTCUSDT totaling 0.010 while live Binance holds -0.015 (drift/manual add)
    let now = Utc::now().to_rfc3339();
    for (sub_id, qty) in [("BTC_A", "0.006"), ("BTC_B", "0.004")] {
        sqlx::query(
            r#"
            INSERT INTO copy_trade_positions (
                user_id, trader_id, sub_pos_id, inst_id, binance_symbol,
                side, binance_qty, open_price, leverage, notional_usd,
                status, created_at, updated_at, is_deleted
            ) VALUES ('default', 1, ?1, 'BTC-USDT-SWAP', 'BTCUSDT', 'short', ?2, '60000', 20, '300', 'open', ?3, ?3, 0)
            "#,
        )
        .bind(sub_id)
        .bind(qty)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    binance
        .live_positions
        .lock()
        .await
        .insert("BTCUSDT".into(), Decimal::from_str("-0.015").unwrap());

    let close_ev = make_event(
        "CLOSE",
        "BTC-USDT-SWAP",
        "short",
        Decimal::from(59000),
        "BTC_A",
        Some(Decimal::from(10)),
        None,
    );
    svc.process_event(&close_ev, "TRADER_TEST_1", "YANGMING.C")
        .await;

    assert_eq!(
        *binance.live_positions.lock().await.get("BTCUSDT").unwrap(),
        Decimal::ZERO
    );
    let (open_cnt,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM copy_trade_positions WHERE binance_symbol = 'BTCUSDT' AND status = 'open'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(open_cnt, 0);
}

#[tokio::test]
async fn test_orphan_position_reconciler_two_strikes_and_guards() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let settings = test_settings(&db_path);
    let pool = create_pool(&db_path).await.unwrap();
    setup_trader_in_db(&pool).await;

    let okx = Arc::new(OKXExchangeAdapter::new(&settings));
    let okx_ws = OkxWsClient::new(settings.okx_ws_url.clone(), false);
    let binance = Arc::new(FakeBinance::new());
    let notifier = Arc::new(FakeNotifier::default());
    let symbol_locks = Arc::new(SymbolLockRegistry::new());
    let risk = Arc::new(RiskEngine::new(pool.clone()));
    let outbox = Arc::new(OutboxWorker::new(
        pool.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
    ));
    let pending_service = Arc::new(PendingOrderService::new(
        pool.clone(),
        settings.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
        outbox.clone(),
    ));
    let svc = Arc::new(CopyTradeService::new(
        pool.clone(),
        settings,
        okx,
        okx_ws,
        binance.clone(),
        notifier.clone(),
        pending_service,
        symbol_locks,
        risk,
        outbox,
        Arc::new(CopyRuleEngine::new(pool.clone())),
        Arc::new(MetricsRegistry::new()),
    ));

    let old_created = (Utc::now() - chrono::Duration::seconds(60)).to_rfc3339();
    // 1. Non-target / manual trader position (trader_id = 2, not in target_trader_codes) -> must NEVER be touched
    sqlx::query(
        r#"
        INSERT INTO monitored_traders (id, user_id, exchange, unique_code, nick_name, is_active, poll_interval, created_at, updated_at, is_deleted)
        VALUES (2, 'default', 'okx', 'NON_TARGET_TRADER', 'Manual', 1, 3, ?1, ?1, 0)
        "#,
    )
    .bind(&old_created)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO copy_trade_positions (
            user_id, trader_id, sub_pos_id, inst_id, binance_symbol,
            side, binance_qty, open_price, leverage, notional_usd,
            status, created_at, updated_at, is_deleted
        ) VALUES ('default', 2, 'live-ETHUSDT', 'ETH-USDT-SWAP', 'ETHUSDT', 'long', '0.05', '2000', 20, '100', 'open', ?1, ?1, 0)
        "#,
    )
    .bind(&old_created)
    .execute(&pool)
    .await
    .unwrap();
    binance
        .live_positions
        .lock()
        .await
        .insert("ETHUSDT".into(), Decimal::from_str("0.05").unwrap());

    // 2. Trader #1 position on BTCUSDT (currently still open on OKX, and trader last_polled_at is stale)
    sqlx::query(
        r#"
        INSERT INTO copy_trade_positions (
            user_id, trader_id, sub_pos_id, inst_id, binance_symbol,
            side, binance_qty, open_price, leverage, notional_usd,
            status, created_at, updated_at, is_deleted
        ) VALUES ('default', 1, 'ORPHAN_BTC', 'BTC-USDT-SWAP', 'BTCUSDT', 'short', '0.012', '60000', 20, '720', 'open', ?1, ?1, 0)
        "#,
    )
    .bind(&old_created)
    .execute(&pool)
    .await
    .unwrap();
    binance
        .live_positions
        .lock()
        .await
        .insert("BTCUSDT".into(), Decimal::from_str("-0.012").unwrap());
    sqlx::query(
        "INSERT INTO trader_positions (user_id, trader_id, sub_pos_id, inst_id, pos_side, open_avg_px, open_time, sub_pos_status, margin_mode, leverage, raw_data, is_deleted) VALUES ('default', 1, 'ORPHAN_BTC', 'BTC-USDT-SWAP', 'short', '60000', 1000, 'open', 'cross', '10', '{}', 0)",
    )
    .execute(&pool)
    .await
    .unwrap();

    // Guard A: stale last_polled_at -> 0 closes
    let stale_poll = (Utc::now() - chrono::Duration::seconds(120)).to_rfc3339();
    sqlx::query("UPDATE monitored_traders SET last_polled_at = ?1 WHERE id = 1")
        .bind(&stale_poll)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(svc.reconcile_orphan_positions_inner(2, false).await, 0);
    assert_eq!(svc.reconcile_orphan_positions_inner(2, false).await, 0);

    // Guard B: fresh poll, but OKX trader_positions still open -> 0 closes
    let fresh_poll = Utc::now().to_rfc3339();
    sqlx::query("UPDATE monitored_traders SET last_polled_at = ?1 WHERE id = 1")
        .bind(&fresh_poll)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(svc.reconcile_orphan_positions_inner(2, false).await, 0);
    assert_eq!(svc.reconcile_orphan_positions_inner(2, false).await, 0);

    // Now OKX position is closed in DB, simulating missed CLOSE event
    sqlx::query("UPDATE trader_positions SET sub_pos_status = 'closed' WHERE sub_pos_id = 'ORPHAN_BTC'")
        .execute(&pool)
        .await
        .unwrap();

    // Strike 1: candidate recorded, not closed yet
    assert_eq!(svc.reconcile_orphan_positions_inner(2, false).await, 0);
    assert_ne!(
        *binance.live_positions.lock().await.get("BTCUSDT").unwrap(),
        Decimal::ZERO
    );

    // Strike 2: safety-net triggers full close on BTCUSDT while leaving manual ETHUSDT untouched
    assert_eq!(svc.reconcile_orphan_positions_inner(2, false).await, 1);
    assert_eq!(
        *binance.live_positions.lock().await.get("BTCUSDT").unwrap(),
        Decimal::ZERO
    );
    assert_eq!(
        *binance.live_positions.lock().await.get("ETHUSDT").unwrap(),
        Decimal::from_str("0.05").unwrap()
    );

    let btc_row = row_to_copy_position(
        &sqlx::query("SELECT * FROM copy_trade_positions WHERE sub_pos_id = 'ORPHAN_BTC'")
            .fetch_one(&pool)
            .await
            .unwrap(),
    );
    assert_eq!(btc_row.status, "closed");

    let (orphan_log_cnt,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM copy_trade_orders WHERE action = 'ORPHAN_CLOSE' AND status = 'FILLED'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(orphan_log_cnt, 1);
    assert!(notifier
        .html_messages
        .lock()
        .await
        .iter()
        .any(|m| m.contains("对账兜底平仓成功")));
}

#[tokio::test]
async fn test_auth_sessions_rbac_lockout_and_audit_logs() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let settings = test_settings(&db_path);
    let pool = create_pool(&db_path).await.unwrap();
    setup_trader_in_db(&pool).await;

    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state);

    // 1. Brute-force lockout after 5 failed attempts from same IP
    for _ in 0..5 {
        let fail_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/auth/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header("x-forwarded-for", "10.0.0.99")
                    .body(Body::from(r#"{"password":"wrong_password"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(fail_resp.status(), StatusCode::UNAUTHORIZED);
    }

    // 6th attempt even with correct admin password must be rate-limited (429)
    let locked_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-forwarded-for", "10.0.0.99")
                .body(Body::from(r#"{"password":"test_password"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(locked_resp.status(), StatusCode::TOO_MANY_REQUESTS);

    // 2. Admin login uses Bearer token (no Set-Cookie), logout invalidates session
    let admin_login = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-forwarded-for", "10.0.0.2")
                .body(Body::from(r#"{"password":"test_password"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(admin_login.status(), StatusCode::OK);
    assert!(admin_login.headers().get(header::SET_COOKIE).is_none());
    let admin_body: Value =
        serde_json::from_slice(&admin_login.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let admin_token = admin_body["data"]["token"].as_str().unwrap().to_string();

    let (audit_cnt,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM audit_logs")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(audit_cnt >= 6);

    let logout_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/logout")
                .header(header::AUTHORIZATION, format!("Bearer {admin_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(logout_resp.status(), StatusCode::OK);

    let after_logout = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/traders")
                .header(header::AUTHORIZATION, format!("Bearer {admin_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_logout.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_signal_tape_table_dropped_on_init() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let pool = create_pool(&db_path).await.unwrap();
    let row: Option<(String,)> = sqlx::query_as(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'signal_tape'",
    )
    .fetch_optional(&pool)
    .await
    .unwrap();
    assert!(row.is_none(), "signal_tape should be dropped on init_schema");
}

#[test]
fn test_format_quantity_non_decimal_step_size() {
    assert_eq!(
        format_quantity(Decimal::from_str("12.9").unwrap(), Decimal::from_str("0.5").unwrap()),
        Decimal::from_str("12.5").unwrap()
    );
    assert_eq!(
        format_quantity(Decimal::from_str("27").unwrap(), Decimal::from(5)),
        Decimal::from(25)
    );
    assert_eq!(
        format_quantity(Decimal::from_str("4.9").unwrap(), Decimal::from(5)),
        Decimal::ZERO
    );
}

#[tokio::test]
async fn test_risk_engine_limits_circuit_breaker_and_close_exemption() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let settings = test_settings(&db_path);
    let pool = create_pool(&db_path).await.unwrap();
    setup_trader_in_db(&pool).await;

    let okx = Arc::new(OKXExchangeAdapter::new(&settings));
    let okx_ws = OkxWsClient::new(settings.okx_ws_url.clone(), false);
    let binance = Arc::new(FakeBinance::new());
    let notifier = Arc::new(FakeNotifier::default());
    let symbol_locks = Arc::new(SymbolLockRegistry::new());
    let risk = Arc::new(RiskEngine::new(pool.clone()));
    let outbox = Arc::new(OutboxWorker::new(
        pool.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
    ));
    let pending_service = Arc::new(PendingOrderService::new(
        pool.clone(),
        settings.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
        outbox.clone(),
    ));
    let svc = Arc::new(CopyTradeService::new(
        pool.clone(),
        settings,
        okx,
        okx_ws.clone(),
        binance.clone(),
        notifier.clone(),
        pending_service,
        symbol_locks,
        risk.clone(),
        outbox,
        Arc::new(CopyRuleEngine::new(pool.clone())),
        Arc::new(MetricsRegistry::new()),
    ));

    // 1. Manual pause blocks OPEN, but NEVER blocks CLOSE!
    okx_ws.seed_ticker("ETH-USDT-SWAP", Decimal::from(2000), None).await;
    let open_ev = make_event("OPEN", "ETH-USDT-SWAP", "short", Decimal::from(2000), "RISK_SUB_1", Some(Decimal::from(10)), None);
    svc.process_event(&open_ev, "TRADER_TEST_1", "YANGMING.C").await;
    assert_eq!(binance.orders.lock().await.len(), 1);

    risk.set_manual_paused(true).await.unwrap();
    let blocked_open = make_event("OPEN", "BTC-USDT-SWAP", "long", Decimal::from(60000), "RISK_BTC_BLK", Some(Decimal::from(10)), None);
    okx_ws.seed_ticker("BTC-USDT-SWAP", Decimal::from(60000), None).await;
    svc.process_event(&blocked_open, "TRADER_TEST_1", "YANGMING.C").await;
    assert_eq!(binance.orders.lock().await.len(), 1); // still 1

    let close_ev = make_event("CLOSE", "ETH-USDT-SWAP", "short", Decimal::from(1990), "RISK_SUB_1", Some(Decimal::from(10)), None);
    svc.process_event(&close_ev, "TRADER_TEST_1", "YANGMING.C").await;
    assert_eq!(binance.orders.lock().await.len(), 2); // CLOSE executed despite manual_paused!

    // 2. Consecutive failure circuit breaker (default threshold = 5)
    risk.set_manual_paused(false).await.unwrap();
    for i in 1..=4 {
        assert!(risk.record_order_failure(&format!("err{i}")).await.is_none());
    }
    assert!(risk.record_order_failure("err5").await.is_some());
    let cb_verdict = risk.evaluate_pre_trade(false).await;
    assert!(matches!(cb_verdict, RiskVerdict::Reject { ref code, .. } if code == "CIRCUIT_BROKEN"));
    assert_eq!(risk.evaluate_pre_trade(true).await, RiskVerdict::Approve);

    // 3. Reset circuit restores approval
    risk.reset_circuit().await.unwrap();
    assert_eq!(risk.evaluate_pre_trade(false).await, RiskVerdict::Approve);
}

#[tokio::test]
async fn test_outbox_unknown_order_and_retry_close_compensation() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let _settings = test_settings(&db_path);
    let pool = create_pool(&db_path).await.unwrap();
    setup_trader_in_db(&pool).await;

    let binance = Arc::new(FakeBinance::new());
    let notifier = Arc::new(FakeNotifier::default());
    let symbol_locks = Arc::new(SymbolLockRegistry::new());
    let outbox = Arc::new(OutboxWorker::new(
        pool.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks,
    ));

    // 1. Seed a live ETHUSDT short position and open copy_trade_positions row
    binance
        .live_positions
        .lock()
        .await
        .insert("ETHUSDT".into(), Decimal::from_str("-0.05").unwrap());
    let now_str = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO copy_trade_positions (user_id, trader_id, sub_pos_id, inst_id, binance_symbol, side, binance_qty, open_price, leverage, notional_usd, status, created_at, updated_at, is_deleted) VALUES ('default', 1, 'UNK_SUB', 'ETH-USDT-SWAP', 'ETHUSDT', 'short', '0.05', '2000', 20, '100', 'open', ?1, ?1, 0)",
    )
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();

    // Seed UNKNOWN close order that actually never reached exchange (-2013)
    let unk_cid = "okx_c_unknown123456";
    sqlx::query(
        "INSERT INTO copy_trade_orders (user_id, trader_id, sub_pos_id, action, binance_symbol, client_order_id, side, quantity, status, created_at, updated_at, is_deleted) VALUES ('default', 1, 'UNK_SUB', 'CLOSE', 'ETHUSDT', ?1, 'BUY', '0.05', 'UNKNOWN', ?2, ?2, 0)",
    )
    .bind(unk_cid)
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();

    outbox
        .enqueue(
            &format!("qry_unk:{unk_cid}"),
            "QUERY_UNKNOWN_ORDER",
            json!({
                "symbol": "ETHUSDT",
                "client_order_id": unk_cid,
                "is_close": true,
                "trader_id": 1,
                "sub_pos_id": "UNK_SUB",
            }),
            6,
        )
        .await;

    // First pass resolves UNKNOWN (-2013) -> FAILED and enqueues RETRY_CLOSE
    assert_eq!(outbox.process_due_jobs().await, 1);
    // Second pass executes RETRY_CLOSE -> closes live Binance ETHUSDT position!
    assert_eq!(outbox.process_due_jobs().await, 1);

    assert_eq!(
        *binance.live_positions.lock().await.get("ETHUSDT").unwrap(),
        Decimal::ZERO
    );
    let pos_closed = row_to_copy_position(
        &sqlx::query("SELECT * FROM copy_trade_positions WHERE sub_pos_id = 'UNK_SUB'")
            .fetch_one(&pool)
            .await
            .unwrap(),
    );
    assert_eq!(pos_closed.status, "closed");
    assert!(notifier
        .html_messages
        .lock()
        .await
        .iter()
        .any(|m| m.contains("补偿重试平仓成功")));
}

#[tokio::test]
async fn test_orphan_pending_order_sweep_only_cancels_okx_prefix() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let settings = test_settings(&db_path);
    let pool = create_pool(&db_path).await.unwrap();
    setup_trader_in_db(&pool).await;

    let binance = Arc::new(FakeBinance::new());
    let notifier = Arc::new(FakeNotifier::default());
    let symbol_locks = Arc::new(SymbolLockRegistry::new());
    let outbox = Arc::new(OutboxWorker::new(
        pool.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
    ));
    let pending_service = PendingOrderService::new(
        pool.clone(),
        settings,
        binance.clone(),
        notifier,
        symbol_locks,
        outbox,
    );

    // Seed 2 open orders on FakeBinance: one system `okx_...` orphan order and one manual user order
    {
        let mut states = binance.order_states.lock().await;
        states.insert(
            "9001".into(),
            json!({
                "orderId": 9001,
                "clientOrderId": "okx_l_orphanorder99",
                "symbol": "ETHUSDT",
                "side": "SELL",
                "status": "NEW",
            }),
        );
        states.insert(
            "9002".into(),
            json!({
                "orderId": 9002,
                "clientOrderId": "manual_user_order_1",
                "symbol": "ETHUSDT",
                "side": "SELL",
                "status": "NEW",
            }),
        );
    }

    let swept = pending_service.sweep_orphan_open_orders(&HashSet::new()).await;
    assert_eq!(swept, 1);

    let cancelled = binance.cancelled_orders.lock().await.clone();
    assert!(cancelled.contains(&"9001".to_string()));
    assert!(!cancelled.contains(&"9002".to_string()));
}

#[tokio::test]
async fn test_emergency_control_endpoints_rbac_and_audit() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let settings = test_settings(&db_path);
    let pool = create_pool(&db_path).await.unwrap();
    setup_trader_in_db(&pool).await;

    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state);

    let admin_tok = login_bearer(&app, "test_password").await;

    // Pause copytrade
    let pause_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/copytrade/risk/pause")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pause_resp.status(), StatusCode::OK);

    // Verify GET /api/v1/copytrade/risk reflects manual_paused=true
    let get_risk = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/copytrade/risk")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_risk.status(), StatusCode::OK);
    let body_bytes = get_risk.into_body().collect().await.unwrap().to_bytes();
    let risk_json: Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(risk_json["data"]["manual_paused"], true);

    // Verify audit_logs captured PAUSE_COPY
    let (audit_cnt,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM audit_logs WHERE action = 'PAUSE_COPY'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audit_cnt, 1);
}

#[tokio::test]
async fn test_copy_rule_engine_filters_sizing_and_close_exemption() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let settings = test_settings(&db_path);
    let pool = create_pool(&db_path).await.unwrap();
    setup_trader_in_db(&pool).await;

    let binance = Arc::new(FakeBinance::new());
    let okx = Arc::new(OKXExchangeAdapter::new(&settings));
    let okx_ws = OkxWsClient::new("ws://127.0.0.1:0", false);
    let notifier = Arc::new(FakeNotifier::default());
    let symbol_locks = Arc::new(SymbolLockRegistry::new());
    let risk = Arc::new(RiskEngine::new(pool.clone()));
    risk.ensure_initialized().await;
    let outbox = Arc::new(OutboxWorker::new(
        pool.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
    ));
    let pending_service = Arc::new(PendingOrderService::new(
        pool.clone(),
        settings.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
        outbox.clone(),
    ));
    let rules = Arc::new(okx_sentinel_backend::services::rules::CopyRuleEngine::new(
        pool.clone(),
    ));
    let metrics = Arc::new(MetricsRegistry::new());
    let svc = Arc::new(CopyTradeService::new(
        pool.clone(),
        settings,
        okx,
        okx_ws.clone(),
        binance.clone(),
        notifier.clone(),
        pending_service,
        symbol_locks,
        risk,
        outbox,
        rules.clone(),
        metrics.clone(),
    ));

    rules
        .update_config(okx_sentinel_backend::services::rules::CopyRuleConfig {
            direction_filter: "LONG_ONLY".to_string(),
            symbol_whitelist: vec![],
            symbol_blacklist: vec!["antusdt".to_string()],
        })
        .await
        .unwrap();

    // 1. Blacklisted symbol ANTUSDT -> skipped
    okx_ws
        .seed_ticker("ANT-USDT-SWAP", Decimal::from(10), None)
        .await;
    let ant_open = make_event(
        "OPEN",
        "ANT-USDT-SWAP",
        "long",
        Decimal::from(10),
        "RULE_ANT",
        Some(Decimal::from(100)),
        None,
    );
    svc.process_event(&ant_open, "TRADER_TEST_1", "YANGMING.C").await;
    assert_eq!(binance.orders.lock().await.len(), 0);

    // 2. Short signal filtered by LONG_ONLY -> skipped
    okx_ws.seed_ticker("ETH-USDT-SWAP", Decimal::from(2000), None).await;
    let eth_short = make_event(
        "OPEN",
        "ETH-USDT-SWAP",
        "short",
        Decimal::from(2000),
        "RULE_ETH_SHORT",
        Some(Decimal::from(5)),
        None,
    );
    svc.process_event(&eth_short, "TRADER_TEST_1", "YANGMING.C").await;
    assert_eq!(binance.orders.lock().await.len(), 0);
    assert_eq!(metrics.snapshot().orders_skipped, 2);

    // 3. Long ETHUSDT -> allowed using default multiplier (10 * 5 = 50U => 0.025 ETH @ 2000)
    let eth_long = make_event(
        "OPEN",
        "ETH-USDT-SWAP",
        "long",
        Decimal::from(2000),
        "RULE_ETH_LONG",
        Some(Decimal::from(5)),
        None,
    );
    svc.process_event(&eth_long, "TRADER_TEST_1", "YANGMING.C").await;
    {
        let orders = binance.orders.lock().await;
        assert_eq!(orders.len(), 1);
        assert_eq!(orders[0].1, "BUY");
        assert_eq!(orders[0].2, Decimal::from_str("0.025").unwrap());
    }

    // 4. Even if rules tighten to BTC-only whitelist + SHORT_ONLY, CLOSE on ETH long still executes!
    rules
        .update_config(okx_sentinel_backend::services::rules::CopyRuleConfig {
            direction_filter: "SHORT_ONLY".to_string(),
            symbol_whitelist: vec!["BTCUSDT".to_string()],
            symbol_blacklist: vec!["ETHUSDT".to_string()],
        })
        .await
        .unwrap();

    let eth_close = make_event(
        "CLOSE",
        "ETH-USDT-SWAP",
        "long",
        Decimal::from(2050),
        "RULE_ETH_LONG",
        Some(Decimal::from(5)),
        None,
    );
    svc.process_event(&eth_close, "TRADER_TEST_1", "YANGMING.C").await;
    assert_eq!(binance.orders.lock().await.len(), 2);
}

#[tokio::test]
async fn test_metrics_registry_percentiles_and_summary_api() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let mut settings = test_settings(&db_path);
    settings.admin_password = "admin-pass-metrics".to_string();
    let pool = create_pool(&settings.database_url).await.unwrap();
    let state = AppState::build(pool.clone(), settings);

    for ms in [100u64, 200, 300, 400, 1000] {
        state.metrics.record_signal_latency_ms(ms);
    }
    state.metrics.record_slippage_bps(10.0);
    state.metrics.record_slippage_bps(20.0);
    state.metrics.inc_order_filled();
    state.metrics.inc_order_filled();
    state.metrics.inc_order_filled();
    state.metrics.inc_order_failed();
    state.metrics.inc_order_skipped();
    state.metrics.inc_risk_rejected();
    state.metrics.inc_okx_poll_error();
    state.metrics.inc_okx_poll_error();

    let snap = state.metrics.snapshot();
    assert_eq!(snap.signal_latency_p50_ms, Some(300));
    assert_eq!(snap.signal_latency_p95_ms, Some(1000));
    assert_eq!(snap.avg_slippage_bps, Some(15.0));
    assert_eq!(snap.order_success_rate_pct, Some(75.0));
    assert_eq!(snap.risk_rejected, 1);
    assert_eq!(snap.okx_poll_errors, 2);

    let app = build_router(state);
    let token = login_bearer(&app, "admin-pass-metrics").await;
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/app/snapshot")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let val: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(val["code"], 0);
}

#[tokio::test]
async fn test_notifier_gmt8_format_and_alert_cooldown() {
    let dt = chrono::DateTime::parse_from_rfc3339("2026-01-01T16:30:05Z")
        .unwrap()
        .with_timezone(&Utc);
    assert_eq!(format_gmt8(dt), "01-02 00:30:05");

    let notifier = AppNotifier::new();

    assert!(notifier.send_alert_with_cooldown("ws_disconnect", 300, "alert 1").await);
    assert!(!notifier.send_alert_with_cooldown("ws_disconnect", 300, "alert 2 suppressed").await);
    assert!(notifier.send_alert_with_cooldown("poll_error_1", 300, "distinct alert").await);
}

#[tokio::test]
async fn test_copy_rules_api_rbac_and_audit_log() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let mut settings = test_settings(&db_path);
    settings.admin_password = "admin-rules-pass".to_string();
    let pool = create_pool(&settings.database_url).await.unwrap();
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state);

    let admin_tok = login_bearer(&app, "admin-rules-pass").await;

    // Admin updates rules -> 200 OK + normalized symbols
    let admin_put = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/copytrade/rules")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"direction_filter":"LONG_ONLY","symbol_whitelist":["ethusdt","BTCUSDT"],"symbol_blacklist":["dogeusdt"]}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(admin_put.status(), StatusCode::OK);

    let get_resp = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/copytrade/rules")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_resp.status(), StatusCode::OK);
    let bytes = get_resp.into_body().collect().await.unwrap().to_bytes();
    let json_val: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json_val["data"]["direction_filter"], "LONG_ONLY");
    assert_eq!(json_val["data"]["symbol_whitelist"], json!(["ETHUSDT", "BTCUSDT"]));
    assert_eq!(json_val["data"]["symbol_blacklist"], json!(["DOGEUSDT"]));

    let (cnt,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM audit_logs WHERE action = 'RULE_UPDATE'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(cnt, 1);
}

#[tokio::test]
async fn test_copytrade_reserves_hypeusdt_for_martin_strategy() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let settings = test_settings(&db_path);
    let pool = create_pool(&db_path).await.unwrap();
    setup_trader_in_db(&pool).await;

    let binance = Arc::new(FakeBinance::new());
    let okx = Arc::new(OKXExchangeAdapter::new(&settings));
    let okx_ws = OkxWsClient::new("ws://127.0.0.1:0", false);
    let notifier = Arc::new(FakeNotifier::default());
    let symbol_locks = Arc::new(SymbolLockRegistry::new());
    let risk = Arc::new(RiskEngine::new(pool.clone()));
    risk.ensure_initialized().await;
    let outbox = Arc::new(OutboxWorker::new(
        pool.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
    ));
    let pending_service = Arc::new(PendingOrderService::new(
        pool.clone(),
        settings.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
        outbox.clone(),
    ));
    let metrics = Arc::new(MetricsRegistry::new());
    let svc = Arc::new(CopyTradeService::new(
        pool.clone(),
        settings,
        okx,
        okx_ws.clone(),
        binance.clone(),
        notifier.clone(),
        pending_service,
        symbol_locks,
        risk,
        outbox,
        Arc::new(CopyRuleEngine::new(pool.clone())),
        metrics.clone(),
    ));

    // 1. OKX HYPE-USDT-SWAP OPEN & CLOSE signals must be skipped by CopyTrade
    okx_ws.seed_ticker("HYPE-USDT-SWAP", Decimal::from(20), None).await;
    let hype_open = make_event(
        "OPEN",
        "HYPE-USDT-SWAP",
        "long",
        Decimal::from(20),
        "SUB_HYPE_1",
        Some(Decimal::from(5)),
        None,
    );
    svc.process_event(&hype_open, "TRADER_TEST_1", "YANGMING.C").await;
    assert_eq!(binance.orders.lock().await.len(), 0);
    assert_eq!(metrics.snapshot().orders_skipped, 1);

    // 2. emergency_close(None) must close ETHUSDT but leave HYPEUSDT untouched
    binance.live_positions.lock().await.insert("HYPEUSDT".into(), Decimal::from(5));
    binance.live_positions.lock().await.insert("ETHUSDT".into(), Decimal::from_str("-0.05").unwrap());
    let emg_res = svc.emergency_close(None, "admin").await.unwrap();
    let closed_arr = emg_res["closed"].as_array().unwrap();
    assert_eq!(closed_arr.len(), 1);
    assert_eq!(closed_arr[0]["symbol"], "ETHUSDT");
    assert_eq!(
        *binance.live_positions.lock().await.get("HYPEUSDT").unwrap(),
        Decimal::from(5)
    );
}

#[tokio::test]
async fn test_martin_strategy_entry_grid_tp_and_cycle_reset() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let _settings = test_settings(&db_path);
    let pool = create_pool(&db_path).await.unwrap();
    let binance = Arc::new(FakeBinance::new());
    let notifier = Arc::new(FakeNotifier::default());
    let martin = Arc::new(MartinStrategyService::new(
        pool.clone(),
        binance.clone(),
        notifier.clone(),
    ));

    // Verify grid constants match original 9-level spec
    assert_eq!(GRID_PCTS.len(), 9);
    assert_eq!(SAFETY_ORDER_ALLOCATIONS.len(), 9);

    martin.init_and_sync_state().await;
    assert_eq!(martin.snapshot().await.state, "IDLE");

    // 1. Tick triggers Maker BUY limit at 20.002 (currentPrice + 2*tick)
    martin.handle_tick(Decimal::from(20)).await;
    assert_eq!(martin.snapshot().await.state, "WAITING_ENTRY");
    let base_oid: i64 = {
        let lims = binance.limit_orders.lock().await;
        assert_eq!(lims.len(), 1);
        assert_eq!(lims[0].0, MARTIN_SYMBOL);
        assert_eq!(lims[0].1, "BUY");
        assert_eq!(lims[0].3, Decimal::from_str("20.002").unwrap());
        1001
    };

    // Seed an unrelated okx_ open order to prove Martin cleanup preserves it
    binance.order_states.lock().await.insert(
        "9999".into(),
        json!({
            "orderId": 9999,
            "clientOrderId": "okx_keep_me",
            "symbol": MARTIN_SYMBOL,
            "side": "BUY",
            "type": "LIMIT",
            "status": "NEW",
            "price": "15",
            "origQty": "1",
        }),
    );

    // 2. Simulate base order FILLED -> places 9 safety grid BUY orders + 1 SELL TP order
    let base_qty = Decimal::from_str("2.99").unwrap();
    binance.live_positions.lock().await.insert(MARTIN_SYMBOL.into(), base_qty);
    martin
        .handle_order_update(UserOrderUpdate {
            symbol: MARTIN_SYMBOL.to_string(),
            order_id: base_oid,
            client_order_id: "martin_b_1".to_string(),
            side: "BUY".to_string(),
            order_type: "LIMIT".to_string(),
            status: "FILLED".to_string(),
            avg_price: Decimal::from_str("20.002").unwrap(),
            last_filled_qty: base_qty,
            executed_qty: base_qty,
        })
        .await;

    for _ in 0..40 {
        if martin.snapshot().await.grid.placed {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    martin.refresh_cache().await;
    let snap_pos = martin.snapshot().await;
    assert_eq!(snap_pos.state, "IN_POSITION");
    assert!(snap_pos.grid.placed);
    assert_eq!(snap_pos.grid.placed_levels, 9);
    assert!(snap_pos.tp_order.is_some());
    assert!((snap_pos.tp_order.as_ref().unwrap().price - 20.16).abs() < 0.01);

    // 3. Simulate L1 Safety BUY fill -> atomic ModifyOrder updates TP qty from 2.99 -> 4.50
    let safety_qty = Decimal::from_str("1.51").unwrap();
    binance
        .live_positions
        .lock()
        .await
        .insert(MARTIN_SYMBOL.into(), Decimal::from_str("4.50").unwrap());
    martin
        .handle_order_update(UserOrderUpdate {
            symbol: MARTIN_SYMBOL.to_string(),
            order_id: 1002,
            client_order_id: "martin_g1_1".to_string(),
            side: "BUY".to_string(),
            order_type: "LIMIT".to_string(),
            status: "FILLED".to_string(),
            avg_price: Decimal::from_str("19.8").unwrap(),
            last_filled_qty: safety_qty,
            executed_qty: safety_qty,
        })
        .await;

    for _ in 0..20 {
        martin.refresh_cache().await;
        if let Some(tp) = martin.snapshot().await.tp_order {
            if (tp.quantity - 4.5).abs() < 0.01 {
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let snap_after_safety = martin.snapshot().await;
    assert_eq!(snap_after_safety.grid.filled_levels, 1);
    assert!((snap_after_safety.tp_order.unwrap().quantity - 4.5).abs() < 0.01);

    // 4. Simulate TP SELL fill + position zero -> cancels remaining martin_ orders, preserves okx_, resets to IDLE
    binance.live_positions.lock().await.insert(MARTIN_SYMBOL.into(), Decimal::ZERO);
    martin
        .handle_order_update(UserOrderUpdate {
            symbol: MARTIN_SYMBOL.to_string(),
            order_id: 1011,
            client_order_id: "martin_tp_1".to_string(),
            side: "SELL".to_string(),
            order_type: "LIMIT".to_string(),
            status: "FILLED".to_string(),
            avg_price: Decimal::from_str("20.16").unwrap(),
            last_filled_qty: Decimal::from_str("4.50").unwrap(),
            executed_qty: Decimal::from_str("4.50").unwrap(),
        })
        .await;

    for _ in 0..30 {
        if martin.snapshot().await.state == "IDLE" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(martin.snapshot().await.state, "IDLE");
    let states = binance.order_states.lock().await;
    assert_eq!(states.get("9999").unwrap()["status"], "NEW");
    assert_eq!(states.get("1003").unwrap()["status"], "CANCELED");
}

#[tokio::test]
async fn test_martin_api_endpoints_rbac_and_audit() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let mut settings = test_settings(&db_path);
    settings.admin_password = "martin-admin-pass".to_string();
    let pool = create_pool(&settings.database_url).await.unwrap();
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state);

    let admin_tok = login_bearer(&app, "martin-admin-pass").await;

    let state_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/martin/state")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(state_resp.status(), StatusCode::OK);
    let state_bytes = state_resp.into_body().collect().await.unwrap().to_bytes();
    let state_json: Value = serde_json::from_slice(&state_bytes).unwrap();
    assert_eq!(state_json["data"]["symbol"], "HYPEUSDT");

    let admin_pause = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/martin/pause")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(admin_pause.status(), StatusCode::OK);

    let admin_resume = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/martin/resume")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(admin_resume.status(), StatusCode::OK);

    let (cnt,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM audit_logs WHERE action IN ('MARTIN_PAUSE', 'MARTIN_RESUME')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(cnt, 2);
}

#[tokio::test]
async fn test_martin_ws_envelope_and_rest_user_trades_dedup() {
    use okx_sentinel_backend::collectors::binance_ws::parse_user_order_update;

    // 1. Both flat and combined-stream wrapped ORDER_TRADE_UPDATE payloads parse cleanly
    let flat = json!({
        "e": "ORDER_TRADE_UPDATE",
        "o": {
            "s": "HYPEUSDT",
            "i": 9001,
            "c": "martin_b_1_1",
            "S": "BUY",
            "o": "LIMIT",
            "X": "FILLED",
            "ap": "60.0",
            "l": "0.50",
            "z": "0.50"
        }
    });
    assert_eq!(parse_user_order_update(&flat, "HYPEUSDT").unwrap().order_id, 9001);

    let wrapped = json!({
        "stream": "lk_test_123",
        "data": {
            "e": "ORDER_TRADE_UPDATE",
            "o": {
                "s": "HYPEUSDT",
                "i": 9002,
                "c": "martin_tp_1_2",
                "S": "SELL",
                "o": "LIMIT",
                "X": "FILLED",
                "ap": "60.5",
                "l": "0.50",
                "z": "0.50"
            }
        }
    });
    assert_eq!(parse_user_order_update(&wrapped, "HYPEUSDT").unwrap().order_id, 9002);

    // 2. REST userTrades aggregation & order_id deduplication against WS replay
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let pool = create_pool(&db_path).await.unwrap();
    let fake_binance = Arc::new(FakeBinance::new());
    {
        let mut trades = fake_binance.user_trades.lock().await;
        trades.push(json!({
            "id": 1,
            "orderId": 1001,
            "side": "BUY",
            "price": "60.0",
            "qty": "0.3",
            "time": 1_700_000_001_000i64
        }));
        trades.push(json!({
            "id": 2,
            "orderId": 1001,
            "side": "BUY",
            "price": "60.2",
            "qty": "0.2",
            "time": 1_700_000_002_000i64
        }));
        trades.push(json!({
            "id": 3,
            "orderId": 1002,
            "side": "BUY",
            "price": "59.4",
            "qty": "0.5",
            "time": 1_700_000_010_000i64
        }));
        trades.push(json!({
            "id": 4,
            "orderId": 1003,
            "side": "SELL",
            "price": "60.4",
            "qty": "1.0",
            "time": 1_700_000_020_000i64
        }));
    }

    let svc = Arc::new(MartinStrategyService::new(
        pool.clone(),
        fake_binance.clone(),
        Arc::new(FakeNotifier::default()),
    ));
    svc.sync_fills_from_exchange().await;

    let snap = svc.snapshot().await;
    assert_eq!(snap.fills.len(), 3);
    assert_eq!(snap.fills[0].fill_type, "BASE");
    assert!((snap.fills[0].quantity - 0.5).abs() < 1e-6);
    assert!((snap.fills[0].price - 60.08).abs() < 1e-6);
    assert_eq!(snap.fills[1].fill_type, "SAFETY");
    assert_eq!(snap.fills[2].fill_type, "TP");

    // Replaying WS fill for order_id=1003 and re-running REST sync must not duplicate
    let upd = parse_user_order_update(
        &json!({
            "e": "ORDER_TRADE_UPDATE",
            "o": {
                "s": "HYPEUSDT",
                "i": 1003,
                "c": "martin_tp_1",
                "S": "SELL",
                "o": "LIMIT",
                "X": "FILLED",
                "ap": "60.4",
                "l": "1.0",
                "z": "1.0"
            }
        }),
        "HYPEUSDT",
    )
    .unwrap();
    svc.handle_order_update(upd).await;
    svc.sync_fills_from_exchange().await;

    let snap2 = svc.snapshot().await;
    assert_eq!(snap2.fills.len(), 3);
}

#[test]
fn test_parse_binance_kline_event_and_interval_whitelist() {
    use okx_sentinel_backend::collectors::binance_ws::{
        binance_market_kline_ws_url, normalize_kline_interval, parse_binance_kline_event,
    };

    assert_eq!(normalize_kline_interval(Some("15m")), "15m");
    assert_eq!(normalize_kline_interval(Some("1M")), "1M");
    assert_eq!(normalize_kline_interval(Some("bad/../../inject")), "1h");
    assert_eq!(normalize_kline_interval(None), "1h");
    assert_eq!(
        binance_market_kline_ws_url("HYPEUSDT", "1h"),
        "wss://fstream.binance.com/market/ws/hypeusdt@kline_1h"
    );

    let flat = json!({
        "e": "kline",
        "E": 1700000001000i64,
        "s": "HYPEUSDT",
        "k": {
            "t": 1700000000000i64,
            "o": "61.100",
            "h": "61.500",
            "l": "61.000",
            "c": "61.425",
            "v": "1234.56",
            "x": false
        }
    });
    let parsed = parse_binance_kline_event(&flat).unwrap();
    assert_eq!(parsed["time"], 1700000000i64);
    assert_eq!(parsed["timestamp"], 1700000000000i64);
    assert!((parsed["close"].as_f64().unwrap() - 61.425).abs() < 1e-6);
    assert_eq!(parsed["closed"], false);

    let wrapped = json!({
        "stream": "hypeusdt@kline_1h",
        "data": {
            "e": "kline",
            "k": {
                "t": 1700003600000i64,
                "o": "61.4",
                "h": "62.0",
                "l": "61.3",
                "c": "61.9",
                "v": "500.0",
                "x": true
            }
        }
    });
    let parsed_w = parse_binance_kline_event(&wrapped).unwrap();
    assert_eq!(parsed_w["timestamp"], 1700003600000i64);
    assert_eq!(parsed_w["closed"], true);
}

#[tokio::test]
async fn test_r2_sigv4_signing_is_deterministic() {
    use okx_sentinel_backend::services::r2_backup::{build_object_url, build_sigv4_headers, sha256_hex};

    let url = build_object_url("https://example.r2.cloudflarestorage.com/", "my-bucket", "okx-sentinel/app.db")
        .unwrap();
    assert_eq!(
        url.as_str(),
        "https://example.r2.cloudflarestorage.com/my-bucket/okx-sentinel/app.db"
    );

    let payload_hash = sha256_hex(b"hello");
    let extra = [
        ("content-type", "application/x-sqlite3"),
        ("x-amz-meta-sha256", payload_hash.as_str()),
    ];
    let h1 = build_sigv4_headers(
        "PUT",
        &url,
        "auto",
        "AKIA_TEST",
        "SECRET_TEST",
        &payload_hash,
        &extra,
        "20261223T060000Z",
    )
    .unwrap();
    let h2 = build_sigv4_headers(
        "PUT",
        &url,
        "auto",
        "AKIA_TEST",
        "SECRET_TEST",
        &payload_hash,
        &extra,
        "20261223T060000Z",
    )
    .unwrap();

    let auth1 = h1.get(header::AUTHORIZATION).unwrap().to_str().unwrap();
    let auth2 = h2.get(header::AUTHORIZATION).unwrap().to_str().unwrap();
    assert_eq!(auth1, auth2);
    assert!(auth1.starts_with("AWS4-HMAC-SHA256 Credential=AKIA_TEST/20261223/auto/s3/aws4_request"));
    assert!(auth1.contains("SignedHeaders=content-type;host;x-amz-content-sha256;x-amz-date;x-amz-meta-sha256"));
    assert_eq!(
        h1.get("x-amz-meta-sha256").unwrap().to_str().unwrap(),
        payload_hash
    );
}

#[tokio::test]
async fn test_r2_backup_roundtrip_fingerprint_and_fail_closed() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use axum::{
        body::Bytes,
        extract::{Path as AxumPath, State as AxumState},
        http::{HeaderMap, StatusCode},
        routing::put,
        Router,
    };
    use okx_sentinel_backend::{
        db::force_fail_closed_pause,
        services::r2_backup::{restore_if_missing, R2BackupService, RestoreOutcome},
    };
    use tokio::sync::RwLock;

    #[derive(Clone, Default)]
    struct MockS3State {
        #[allow(clippy::type_complexity)]
        objects: Arc<RwLock<HashMap<String, (Vec<u8>, Option<String>)>>>,
        put_count: Arc<AtomicUsize>,
    }

    async fn mock_put(
        AxumState(st): AxumState<MockS3State>,
        AxumPath(key): AxumPath<String>,
        headers: HeaderMap,
        body: Bytes,
    ) -> StatusCode {
        let meta_sha = headers
            .get("x-amz-meta-sha256")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        st.put_count.fetch_add(1, Ordering::SeqCst);
        st.objects.write().await.insert(key, (body.to_vec(), meta_sha));
        StatusCode::OK
    }

    async fn mock_get(
        AxumState(st): AxumState<MockS3State>,
        AxumPath(key): AxumPath<String>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let guard = st.objects.read().await;
        match guard.get(&key) {
            Some((bytes, meta_sha)) => {
                let mut hm = HeaderMap::new();
                if let Some(sha) = meta_sha {
                    if let Ok(hv) = sha.parse() {
                        hm.insert("x-amz-meta-sha256", hv);
                    }
                }
                (StatusCode::OK, hm, bytes.clone())
            }
            None => (StatusCode::NOT_FOUND, HeaderMap::new(), Vec::new()),
        }
    }

    let mock_state = MockS3State::default();
    let app = Router::new()
        .route("/*key", put(mock_put).get(mock_get))
        .with_state(mock_state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let tmp_dir = tempfile::tempdir().unwrap();
    let db_file = tmp_dir.path().join("app.db");
    let db_path = db_file.to_string_lossy().to_string();
    let db_url = format!("sqlite://{db_path}");

    let mut settings = Settings::from_env();
    settings.database_url = db_url.clone();
    settings.r2_endpoint = format!("http://{addr}");
    settings.r2_bucket = "test-bucket".to_string();
    settings.r2_access_key_id = "test-ak".to_string();
    settings.r2_secret_access_key = "test-sk".to_string();
    settings.r2_region = "auto".to_string();
    settings.r2_object_key = "okx-sentinel/app.db".to_string();
    settings.r2_max_backup_age_sec = 3600;

    let pool = create_pool(&db_url).await.unwrap();
    sqlx::query(
        "INSERT INTO monitored_traders (exchange, unique_code, nick_name, is_active, poll_interval) VALUES ('okx', 'ABC123', 'Alpha', 1, 3)",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE risk_limits SET manual_paused = 1 WHERE id = 1")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE copy_rules SET direction_filter = 'LONG_ONLY' WHERE id = 1")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE martin_state SET paused = 1, cycle_id = 7 WHERE id = 1")
        .execute(&pool)
        .await
        .unwrap();

    let svc = R2BackupService::new(pool.clone(), settings.clone());
    assert!(svc.sync_if_needed(false, "initial").await.unwrap());
    assert_eq!(mock_state.put_count.load(Ordering::SeqCst), 1);

    // Polling heartbeat update (last_polled_at) must NOT trigger redundant R2 PUT.
    sqlx::query("UPDATE monitored_traders SET last_polled_at = '2026-12-23T06:00:00Z' WHERE unique_code = 'ABC123'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(!svc.sync_if_needed(false, "poll-tick").await.unwrap());
    assert_eq!(mock_state.put_count.load(Ordering::SeqCst), 1);

    // Tier-1 risk change MUST trigger an upload immediately.
    sqlx::query("UPDATE risk_limits SET manual_paused = 0 WHERE id = 1")
        .execute(&pool)
        .await
        .unwrap();
    assert!(svc.sync_if_needed(false, "risk-change").await.unwrap());
    assert_eq!(mock_state.put_count.load(Ordering::SeqCst), 2);

    // Restore manual_paused = 1 and force shutdown upload.
    sqlx::query("UPDATE risk_limits SET manual_paused = 1 WHERE id = 1")
        .execute(&pool)
        .await
        .unwrap();
    assert!(svc.sync_if_needed(true, "shutdown").await.unwrap());
    assert_eq!(mock_state.put_count.load(Ordering::SeqCst), 3);

    // Close DB pool cleanly (important on Windows) and wipe local DB files.
    pool.close().await;
    drop(svc);
    let _ = std::fs::remove_file(&db_file);
    let _ = std::fs::remove_file(format!("{db_path}-wal"));
    let _ = std::fs::remove_file(format!("{db_path}-shm"));
    assert!(!db_file.exists());

    // Restore from mock R2 and verify critical state survived.
    let outcome = restore_if_missing(&settings, &db_path).await;
    match outcome {
        RestoreOutcome::Restored { bytes, sha256, .. } => {
            assert!(bytes >= 4096);
            assert_eq!(sha256.len(), 64);
        }
        other => panic!("Expected Restored, got {other:?}"),
    }

    let restored_pool = create_pool(&db_url).await.unwrap();
    let trader_code: String = sqlx::query_scalar(
        "SELECT unique_code FROM monitored_traders WHERE is_deleted = 0 LIMIT 1",
    )
    .fetch_one(&restored_pool)
    .await
    .unwrap();
    let manual_paused: bool =
        sqlx::query_scalar("SELECT manual_paused FROM risk_limits WHERE id = 1")
            .fetch_one(&restored_pool)
            .await
            .unwrap();
    let dir_filter: String =
        sqlx::query_scalar("SELECT direction_filter FROM copy_rules WHERE id = 1")
            .fetch_one(&restored_pool)
            .await
            .unwrap();
    let (martin_paused, cycle_id): (bool, i64) =
        sqlx::query_as("SELECT paused, cycle_id FROM martin_state WHERE id = 1")
            .fetch_one(&restored_pool)
            .await
            .unwrap();

    assert_eq!(trader_code, "ABC123");
    assert!(manual_paused);
    assert_eq!(dir_filter, "LONG_ONLY");
    assert!(martin_paused);
    assert_eq!(cycle_id, 7);

    // Corrupt object / SHA-256 mismatch must fail closed.
    let bad_path = tmp_dir.path().join("bad.db").to_string_lossy().to_string();
    {
        let mut guard = mock_state.objects.write().await;
        if let Some((_bytes, sha)) = guard.get_mut("test-bucket/okx-sentinel/app.db") {
            *sha = Some("0".repeat(64));
        }
    }
    let bad_outcome = restore_if_missing(&settings, &bad_path).await;
    assert!(matches!(bad_outcome, RestoreOutcome::Failed(_)));

    // force_fail_closed_pause sets both manual_paused=1 and martin.paused=1.
    sqlx::query("UPDATE risk_limits SET manual_paused = 0 WHERE id = 1")
        .execute(&restored_pool)
        .await
        .unwrap();
    sqlx::query("UPDATE martin_state SET paused = 0 WHERE id = 1")
        .execute(&restored_pool)
        .await
        .unwrap();
    force_fail_closed_pause(&restored_pool, "test fail-closed").await;
    let rp: bool = sqlx::query_scalar("SELECT manual_paused FROM risk_limits WHERE id = 1")
        .fetch_one(&restored_pool)
        .await
        .unwrap();
    let mp: bool = sqlx::query_scalar("SELECT paused FROM martin_state WHERE id = 1")
        .fetch_one(&restored_pool)
        .await
        .unwrap();
    assert!(rp);
    assert!(mp);

    restored_pool.close().await;
    server.abort();
}

#[tokio::test]
async fn test_bearer_token_auth_logout_and_capacitor_cors() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let mut settings = test_settings(&db_path);
    settings.app_env = "production".to_string();
    settings.allowed_origins = Vec::new();
    settings.admin_password = "test-admin-password".to_string();
    let pool = create_pool(&db_path).await.unwrap();
    setup_trader_in_db(&pool).await;

    let state = AppState::build(pool, settings);
    let app = build_router(state);

    // 1. Root endpoint exposes headless API status
    let root_resp = app
        .clone()
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(root_resp.status(), StatusCode::OK);
    let root_bytes = root_resp.into_body().collect().await.unwrap().to_bytes();
    let root_json: Value = serde_json::from_slice(&root_bytes).unwrap();
    assert_eq!(root_json["api_version"], "1");

    // 2. Production CORS allows Capacitor WebView origin by default
    let preflight = app
        .clone()
        .oneshot(
            Request::builder()
                .method("OPTIONS")
                .uri("/api/v1/traders")
                .header(header::ORIGIN, "https://localhost")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
                .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "authorization")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        preflight
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some("https://localhost")
    );

    // 3. Login returns raw Bearer token + expires_at
    let login_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"password":"test-admin-password"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login_resp.status(), StatusCode::OK);
    let login_bytes = login_resp.into_body().collect().await.unwrap().to_bytes();
    let login_json: Value = serde_json::from_slice(&login_bytes).unwrap();
    let token = login_json["data"]["token"].as_str().unwrap().to_string();
    assert!(!token.is_empty());
    assert!(login_json["data"]["expires_at"].as_str().is_some());

    // 4. Protected route works with Authorization: Bearer only (no Cookie)
    let traders_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/traders")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(traders_resp.status(), StatusCode::OK);

    // 5. Logout via Bearer revokes session immediately
    let logout_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/logout")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(logout_resp.status(), StatusCode::OK);

    let after_logout = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/traders")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_logout.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_app_notifications_persistence_and_endpoints() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let mut settings = test_settings(&db_path);
    settings.admin_password = "test-admin-password".to_string();
    let pool = create_pool(&db_path).await.unwrap();
    setup_trader_in_db(&pool).await;

    let state = AppState::build(pool, settings);
    let sent = state
        .notifier
        .send_html_message("🚨 <b>【风控熔断告警】</b>\n自动跟单已触发异常保护 &amp; 暂停开仓")
        .await;
    assert!(sent);

    let app = build_router(state);
    let login_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"password":"test-admin-password"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login_resp.status(), StatusCode::OK);
    let login_bytes = login_resp.into_body().collect().await.unwrap().to_bytes();
    let login_json: Value = serde_json::from_slice(&login_bytes).unwrap();
    let token = login_json["data"]["token"].as_str().unwrap().to_string();

    // 1. Persisted alert strips HTML and classifies severity/category
    let alerts_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/alerts")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(alerts_resp.status(), StatusCode::OK);
    let alerts_bytes = alerts_resp.into_body().collect().await.unwrap().to_bytes();
    let alerts_json: Value = serde_json::from_slice(&alerts_bytes).unwrap();
    let first = &alerts_json["data"]["items"][0];
    let first_id = first["id"].as_i64().unwrap();
    assert!(first_id > 0);
    assert_eq!(first["severity"], "critical");
    assert_eq!(first["category"], "risk");
    assert!(!first["title"].as_str().unwrap().contains("<b>"));
    assert!(first["body"].as_str().unwrap().contains("& 暂停开仓"));

    // 2. Test endpoint persists a new alert with incrementing id
    let test_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/alerts/test")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(test_resp.status(), StatusCode::OK);
    let test_bytes = test_resp.into_body().collect().await.unwrap().to_bytes();
    let test_json: Value = serde_json::from_slice(&test_bytes).unwrap();
    let second_id = test_json["data"]["alert"]["id"].as_i64().unwrap();
    assert!(second_id > first_id);

    // 3. since_id filtering returns only newer items
    let since_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/alerts?since_id={first_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(since_resp.status(), StatusCode::OK);
    let since_bytes = since_resp.into_body().collect().await.unwrap().to_bytes();
    let since_json: Value = serde_json::from_slice(&since_bytes).unwrap();
    let items = since_json["data"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"].as_i64().unwrap(), second_id);
}

#[tokio::test]
async fn test_p0_health_capabilities_and_cors_headers() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let mut settings = test_settings(&db_path);
    settings.app_env = "production".to_string();
    settings.binance_copy_trade_enabled = true;
    settings.r2_endpoint.clear();
    let pool = create_pool(&db_path).await.unwrap();
    let state = AppState::build(pool, settings);
    {
        let mut ip_cache = state.public_ip_cache.write().await;
        *ip_cache = (Utc::now().timestamp(), Some("203.0.113.42".to_string()));
    }
    let app = build_router(state);

    let health_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(health_resp.status(), StatusCode::OK);
    let body = health_resp.into_body().collect().await.unwrap().to_bytes();
    let json_val: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json_val["server_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(json_val["public_ip"], "203.0.113.42");
    assert_eq!(json_val["data"]["server_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(json_val["data"]["public_ip"], "203.0.113.42");
    assert_eq!(json_val["data"]["capabilities"]["r2_enabled"], false);
    assert_eq!(json_val["data"]["capabilities"]["copytrade_enabled"], true);

    let preflight = app
        .oneshot(
            Request::builder()
                .method("OPTIONS")
                .uri("/api/v1/alerts/stream")
                .header(header::ORIGIN, "https://localhost")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
                .header(
                    header::ACCESS_CONTROL_REQUEST_HEADERS,
                    "authorization,last-event-id,if-none-match,x-app-version,x-device-id,x-device-name,x-app-platform",
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(preflight.status(), StatusCode::OK);
    let allow_hdrs = preflight
        .headers()
        .get(header::ACCESS_CONTROL_ALLOW_HEADERS)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    for h in [
        "last-event-id",
        "if-none-match",
        "x-app-version",
        "x-device-id",
        "x-device-name",
        "x-app-platform",
    ] {
        assert!(allow_hdrs.contains(h), "missing CORS allow header: {h} in {allow_hdrs}");
    }
}

#[tokio::test]
async fn test_p0_alerts_route_unread_read_ack_and_sse_last_event_id() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let mut settings = test_settings(&db_path);
    settings.admin_password = "test-admin-password".to_string();
    let pool = create_pool(&db_path).await.unwrap();
    let state = AppState::build(pool, settings);

    let a_martin = state
        .notifier
        .publish_app_alert("martin", "info", "M", "martin body")
        .await;
    let a_copy = state
        .notifier
        .publish_app_alert("copytrade", "warning", "C", "copy body")
        .await;
    let a_risk = state
        .notifier
        .publish_app_alert("risk", "critical", "R", "risk body")
        .await;
    let a_sig = state
        .notifier
        .publish_app_alert("signal", "info", "S", "signal body")
        .await;
    let a_sys = state
        .notifier
        .publish_app_alert("system", "info", "Sys", "sys body")
        .await;

    assert_eq!(a_martin.route, "/martin");
    assert_eq!(a_copy.route, "/copytrade");
    assert_eq!(a_risk.route, "/copytrade");
    assert_eq!(a_sig.route, "/positions");
    assert_eq!(a_sys.route, "/alerts");
    assert!(a_martin.read_at.is_none());
    assert!(a_martin.acked_at.is_none());

    let app = build_router(state);
    let login_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"password":"test-admin-password"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    let login_bytes = login_resp.into_body().collect().await.unwrap().to_bytes();
    let token = serde_json::from_slice::<Value>(&login_bytes).unwrap()["data"]["token"]
        .as_str()
        .unwrap()
        .to_string();

    // Unread count initially 5
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/alerts")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let list_json: Value =
        serde_json::from_slice(&list_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(list_json["data"]["unread_count"], 5);

    // Mark read up_to_id = a_copy.id (2 rows: a_martin, a_copy)
    let read_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/alerts/read")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "up_to_id": a_copy.id }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(read_resp.status(), StatusCode::OK);
    let read_json: Value =
        serde_json::from_slice(&read_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(read_json["data"]["updated"], 2);

    // Ack a_risk (also marks it read via COALESCE)
    let ack_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/alerts/{}/ack", a_risk.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ack_resp.status(), StatusCode::OK);
    let ack_json: Value =
        serde_json::from_slice(&ack_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(ack_json["data"]["acked"], true);
    assert_eq!(ack_json["data"]["id"], a_risk.id);

    // Acking unknown id returns 404
    let ack_missing = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/alerts/999999/ack")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ack_missing.status(), StatusCode::NOT_FOUND);

    // Remaining unread should be 2 (a_sig, a_sys) and a_risk has both read_at & acked_at
    let list_resp2 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/alerts")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let list_json2: Value =
        serde_json::from_slice(&list_resp2.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(list_json2["data"]["unread_count"], 2);
    let risk_row = list_json2["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == a_risk.id)
        .unwrap();
    assert!(risk_row["read_at"].as_str().is_some());
    assert!(risk_row["acked_at"].as_str().is_some());
    assert_eq!(risk_row["route"], "/copytrade");

    // Mark all read with empty body (no Content-Type)
    let read_all = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/alerts/read")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(read_all.status(), StatusCode::OK);
    let read_all_json: Value =
        serde_json::from_slice(&read_all.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(read_all_json["data"]["updated"], 2);

    // SSE stream honors Last-Event-ID header and replays strictly after max(Last-Event-ID, since_id)
    let sse_resp = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/alerts/stream?since_id=0&limit=10")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("Last-Event-ID", a_sig.id.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    let mut body_stream = sse_resp.into_body();
    let frame = tokio::time::timeout(std::time::Duration::from_secs(2), body_stream.frame())
        .await
        .expect("SSE frame timeout")
        .expect("SSE stream ended")
        .expect("SSE frame error");
    let text = String::from_utf8_lossy(frame.data_ref().unwrap()).to_string();
    assert!(
        text.contains(&format!("id: {}", a_sys.id)),
        "expected SSE replay starting after Last-Event-ID={}, got: {text}",
        a_sig.id
    );
    assert!(text.contains("\"/alerts\""));
}

#[tokio::test]
async fn test_delete_and_clear_app_alerts() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let mut settings = test_settings(&db_path);
    settings.admin_password = "test-admin-password".to_string();
    let pool = create_pool(&db_path).await.unwrap();
    let state = AppState::build(pool, settings);

    let a1 = state.notifier.publish_app_alert("system", "info", "T1", "B1").await;
    let a2 = state.notifier.publish_app_alert("martin", "warning", "T2", "B2").await;
    let _a3 = state.notifier.publish_app_alert("risk", "critical", "T3", "B3").await;
    state.notifier.mark_app_alerts_read(Some(a2.id)).await.unwrap();

    let app = build_router(state);
    let login_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"password":"test-admin-password"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    let login_json: Value =
        serde_json::from_slice(&login_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    let token = login_json["data"]["token"].as_str().unwrap().to_string();

    // Delete single alert
    let del_one = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/alerts/{}", a1.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_one.status(), StatusCode::OK);

    // Deleting missing alert returns 404
    let del_missing = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/v1/alerts/999999")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_missing.status(), StatusCode::NOT_FOUND);

    // Clear read-only deletes a2, preserves unread a3
    let clear_read = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/v1/alerts?read_only=true")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(clear_read.status(), StatusCode::OK);
    let cr_json: Value =
        serde_json::from_slice(&clear_read.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(cr_json["data"]["deleted_count"], 1);

    // Clear all removes remaining a3
    let clear_all = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/v1/alerts")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(clear_all.status(), StatusCode::OK);
    let ca_json: Value =
        serde_json::from_slice(&clear_all.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(ca_json["data"]["deleted_count"], 1);
}

#[tokio::test]
async fn test_p0_multi_device_sessions_revoke_and_logout_all() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let mut settings = test_settings(&db_path);
    settings.admin_password = "test-admin-password".to_string();
    let pool = create_pool(&db_path).await.unwrap();
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state);

    // Login #1 via JSON body metadata
    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "password": "test-admin-password",
                        "device_name": "MacBook Pro",
                        "device_id": "dev-mac-1",
                        "platform": "web",
                        "app_version": "1.2.3",
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let tok1 = serde_json::from_slice::<Value>(
        &r1.into_body().collect().await.unwrap().to_bytes(),
    )
    .unwrap()["data"]["token"]
        .as_str()
        .unwrap()
        .to_string();

    // Login #2 via X-* header fallback
    let r2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .header("X-Device-Name", "Pixel 9")
                .header("X-Device-Id", "dev-and-2")
                .header("X-App-Platform", "android")
                .header("X-App-Version", "1.2.4")
                .body(Body::from(r#"{"password":"test-admin-password"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    let tok2 = serde_json::from_slice::<Value>(
        &r2.into_body().collect().await.unwrap().to_bytes(),
    )
    .unwrap()["data"]["token"]
        .as_str()
        .unwrap()
        .to_string();

    // Login #3 as admin (to test logout-all keeping current)
    let r3 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"password":"test-admin-password"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    let tok3 = serde_json::from_slice::<Value>(
        &r3.into_body().collect().await.unwrap().to_bytes(),
    )
    .unwrap()["data"]["token"]
        .as_str()
        .unwrap()
        .to_string();

    // Admin lists all 3 sessions and verifies metadata + is_current
    let ls_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/sessions")
                .header(header::AUTHORIZATION, format!("Bearer {tok1}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ls_resp.status(), StatusCode::OK);
    let ls_json: Value =
        serde_json::from_slice(&ls_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let items = ls_json["data"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);

    let s1 = items.iter().find(|i| i["device_id"] == "dev-mac-1").unwrap();
    assert_eq!(s1["device_name"], "MacBook Pro");
    assert_eq!(s1["platform"], "web");
    assert_eq!(s1["app_version"], "1.2.3");
    assert_eq!(s1["is_current"], true);
    assert!(s1["last_seen_at"].as_str().is_some());

    let s2 = items.iter().find(|i| i["device_id"] == "dev-and-2").unwrap();
    let s2_id = s2["id"].as_i64().unwrap();
    assert_eq!(s2["device_name"], "Pixel 9");
    assert_eq!(s2["platform"], "android");
    assert_eq!(s2["app_version"], "1.2.4");
    assert_eq!(s2["is_current"], false);

    // Admin revokes session #2
    let del_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/auth/sessions/{s2_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {tok1}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::OK);
    let del_json: Value =
        serde_json::from_slice(&del_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(del_json["data"]["revoked"], true);
    assert_eq!(del_json["data"]["id"], s2_id);

    // tok2 is now invalid
    let tok2_check = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/sessions")
                .header(header::AUTHORIZATION, format!("Bearer {tok2}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tok2_check.status(), StatusCode::UNAUTHORIZED);

    // Logout-all keeping current (tok1) revokes tok3 (1 session)
    let la_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/logout-all")
                .header(header::AUTHORIZATION, format!("Bearer {tok1}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"include_current":false}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(la_resp.status(), StatusCode::OK);
    let la_json: Value =
        serde_json::from_slice(&la_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(la_json["data"]["revoked_count"], 1);

    // tok3 invalid, tok1 still valid
    let tok3_check = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/sessions")
                .header(header::AUTHORIZATION, format!("Bearer {tok3}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tok3_check.status(), StatusCode::UNAUTHORIZED);

    let tok1_check = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/sessions")
                .header(header::AUTHORIZATION, format!("Bearer {tok1}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tok1_check.status(), StatusCode::OK);

    // Logout-all including current revokes tok1
    let la_all = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/logout-all")
                .header(header::AUTHORIZATION, format!("Bearer {tok1}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"include_current":true}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(la_all.status(), StatusCode::OK);
    let la_all_json: Value =
        serde_json::from_slice(&la_all.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(la_all_json["data"]["revoked_count"], 1);

    // tok1 now invalid
    let tok1_after = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/sessions")
                .header(header::AUTHORIZATION, format!("Bearer {tok1}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tok1_after.status(), StatusCode::UNAUTHORIZED);

    // Audit logs recorded REVOKE_SESSION and LOGOUT_ALL
    let (revoke_cnt,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM audit_logs WHERE action = 'REVOKE_SESSION'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let (logout_all_cnt,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM audit_logs WHERE action = 'LOGOUT_ALL'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(revoke_cnt, 1);
    assert_eq!(logout_all_cnt, 2);
}

async fn login_bearer(app: &axum::Router, password: &str) -> String {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "password": password }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    body["data"]["token"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn test_p1_health_snapshot_and_diagnostics() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let mut settings = test_settings(&db_url);
    settings.min_app_version = "0.2.0".to_string();
    settings.latest_app_version = "0.3.0".to_string();
    settings.app_release_url = "https://github.com/uykb/okx_follow/releases/latest".to_string();
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state.clone());

    setup_trader_in_db(&pool).await;
    state
        .notifier
        .publish_app_alert("system", "info", "Hello", "World")
        .await;

    let admin_tok = login_bearer(&app, "test_password").await;

    // 1. /health floors latest_app_version at CARGO_PKG_VERSION
    let health_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(health_resp.status(), StatusCode::OK);
    let health: Value = serde_json::from_slice(
        &health_resp.into_body().collect().await.unwrap().to_bytes(),
    )
    .unwrap();
    assert_eq!(health["min_app_version"], "0.2.0");
    assert_eq!(health["latest_app_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        health["release_url"],
        "https://github.com/uykb/okx_follow/releases/latest"
    );
    assert_eq!(health["data"]["min_app_version"], "0.2.0");
    assert_eq!(health["data"]["latest_app_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        health["data"]["release_url"],
        "https://github.com/uykb/okx_follow/releases/latest"
    );

    // 2. /api/v1/app/snapshot matches contract
    let snap_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/app/snapshot")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(snap_resp.status(), StatusCode::OK);
    let snap_json: Value =
        serde_json::from_slice(&snap_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let d = &snap_json["data"];
    assert!(d["server_time"].as_str().is_some());
    assert_eq!(d["server_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(d["unread_alerts"], 1);
    assert_eq!(d["traders"]["total"], 1);
    assert_eq!(d["traders"]["active"], 1);
    assert_eq!(d["traders"]["open_positions"], 0);
    assert_eq!(d["copytrade"]["enabled"], true);
    assert_eq!(d["copytrade"]["manual_paused"], false);
    assert_eq!(d["copytrade"]["circuit_broken"], false);
    assert_eq!(d["copytrade"]["open_count"], 0);
    assert_eq!(d["copytrade"]["pending_count"], 0);
    assert!(d["copytrade"]["wallet_balance"].is_number());
    assert!(d["copytrade"]["unrealized_pnl"].is_number());
    assert!(d["copytrade"]["realized_pnl"].is_number());
    assert_eq!(d["martin"]["symbol"], "HYPEUSDT");
    assert_eq!(d["martin"]["max_levels"], 9);
    assert!(d["metrics"]["order_success_rate_pct"].is_number());
    assert_eq!(d["metrics"]["ws_connected"], false);
    assert_eq!(d["metrics"]["pending_outbox_count"], 0);
    assert_eq!(d["metrics"]["dead_outbox_count"], 0);
    assert_eq!(d["metrics"]["okx_poll_errors"], 0);
    assert!(d["r2_backup"].is_object());

    // 3. /api/v1/system/diagnostics
    let diag_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/system/diagnostics")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(diag_resp.status(), StatusCode::OK);
    let diag: Value =
        serde_json::from_slice(&diag_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let dd = &diag["data"];
    assert_eq!(dd["server_version"], env!("CARGO_PKG_VERSION"));
    assert!(dd["uptime_sec"].is_number());
    assert_eq!(dd["app_release"]["latest_app_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(dd["db_counts"]["app_notifications"], 1);
    assert_eq!(dd["db_counts"]["active_sessions"], 1);
    assert_eq!(dd["db_counts"]["outbox_pending"], 0);
    assert_eq!(dd["db_counts"]["outbox_dead"], 0);

    // 4. POST /api/v1/system/backup (audit log)
    let backup_admin = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/system/backup")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(backup_admin.status(), StatusCode::OK);
    let b_json: Value = serde_json::from_slice(
        &backup_admin.into_body().collect().await.unwrap().to_bytes(),
    )
    .unwrap();
    assert_eq!(b_json["data"]["synced"], false);
    assert!(b_json["data"]["r2_backup"].is_object());

    let (audit_cnt,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM audit_logs WHERE action = 'MANUAL_R2_BACKUP'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(audit_cnt, 1);

    // 5. SSE stream must NOT be gzip-compressed even when Accept-Encoding: gzip is sent
    let sse_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/alerts/stream")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::ACCEPT_ENCODING, "gzip")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    assert_ne!(
        sse_resp
            .headers()
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
}

#[tokio::test]
async fn test_p1_risk_status_get_and_legacy_put_removed() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let settings = test_settings(&db_url);
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state);

    let admin_tok = login_bearer(&app, "test_password").await;

    let get_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/copytrade/risk")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_resp.status(), StatusCode::OK);
    let g_json: Value =
        serde_json::from_slice(&get_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let gd = &g_json["data"];
    assert_eq!(gd["manual_paused"], false);
    assert_eq!(gd["total_exposure_usd"], "0");
    assert_eq!(gd["today_realized_loss_usd"], "0");
    assert!(gd.get("max_single_order_usd").is_none());

    let put_resp = app
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/copytrade/risk")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"max_single_order_usd": 100}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put_resp.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn test_p1_settings_alert_prefs_and_test_bypass() {
    use okx_sentinel_backend::services::notifier::AlertPreferences;

    // Quiet hours wrap-around GMT+8 check
    let q_prefs = AlertPreferences {
        quiet_hours_enabled: true,
        quiet_start_hour: 23,
        quiet_end_hour: 7,
        quiet_allow_critical: true,
        ..AlertPreferences::default()
    };
    assert!(!q_prefs.should_deliver("system", "info", 23));
    assert!(!q_prefs.should_deliver("system", "warning", 3));
    assert!(q_prefs.should_deliver("system", "critical", 3));
    assert!(q_prefs.should_deliver("system", "info", 7));
    assert!(q_prefs.should_deliver("system", "info", 12));

    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let settings = test_settings(&db_url);
    let state = AppState::build(pool.clone(), settings.clone());
    let app = build_router(state.clone());

    let admin_tok = login_bearer(&app, "test_password").await;

    // GET defaults
    let get_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/settings")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_resp.status(), StatusCode::OK);
    let def_json: Value =
        serde_json::from_slice(&get_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(def_json["data"]["alerts"]["min_severity"], "info");
    assert_eq!(def_json["data"]["polling"]["default_poll_interval"], 3);

    // Validation errors
    for bad_body in [
        r#"{"alerts":{"min_severity":"debug"}}"#,
        r#"{"alerts":{"quiet_start_hour":24}}"#,
        r#"{"alerts":{"quiet_end_hour":25}}"#,
        r#"{"polling":{"default_poll_interval":0,"r2_sync_interval_sec":15}}"#,
        r#"{"polling":{"default_poll_interval":61,"r2_sync_interval_sec":15}}"#,
        r#"{"polling":{"default_poll_interval":3,"r2_sync_interval_sec":4}}"#,
        r#"{"polling":{"default_poll_interval":3,"r2_sync_interval_sec":301}}"#,
    ] {
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/v1/settings")
                    .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(bad_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "expected 400 for {bad_body}");
    }

    // Valid update applies immediately to AppNotifier & /health
    let upd_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/settings")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "alerts": {
                            "muted_categories": ["signal"],
                            "min_severity": "warning",
                            "quiet_hours_enabled": false,
                            "quiet_start_hour": 22,
                            "quiet_end_hour": 6,
                            "quiet_allow_critical": true
                        },
                        "app_release": {
                            "min_app_version": "0.2.5",
                            "latest_app_version": "0.4.0",
                            "release_url": "https://example.com/releases"
                        },
                        "polling": {
                            "default_poll_interval": 10,
                            "r2_sync_interval_sec": 60
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(upd_resp.status(), StatusCode::OK);

    // /health reflects runtime app_release override
    let h_resp = app
        .clone()
        .oneshot(Request::builder().uri("/health").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let h_json: Value =
        serde_json::from_slice(&h_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(h_json["latest_app_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(h_json["data"]["min_app_version"], "0.2.5");

    // Suppressed: muted category "signal" (even critical)
    let suppressed_muted = state
        .notifier
        .publish_app_alert("signal", "critical", "Muted", "Body")
        .await;
    assert_eq!(suppressed_muted.id, 0);

    // Suppressed: below min_severity "warning"
    let suppressed_sev = state
        .notifier
        .publish_app_alert("system", "info", "Low", "Body")
        .await;
    assert_eq!(suppressed_sev.id, 0);
    assert!(!state.notifier.send_html_message("普通系统消息").await);

    // Allowed: warning & not muted delivers in-app & returns true
    assert!(state.notifier.send_html_message("⚠️ 暂停警告").await);

    // Test alert BYPASSES mute and min_severity!
    let test_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/alerts/test")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(test_resp.status(), StatusCode::OK);
    let t_json: Value =
        serde_json::from_slice(&test_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(t_json["data"]["alert"]["id"].as_i64().unwrap() > 0);

    // Total persisted notifications = 2 (the warning + the bypassed test alert)
    let (notif_cnt,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM app_notifications")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(notif_cnt, 2);

    // Cooldowns & alert_prefs survive reload on a fresh AppNotifier instance
    assert!(
        state
            .notifier
            .send_alert_with_cooldown("persist_key", 300, "🚨 严重异常")
            .await
    );
    let reloaded = AppNotifier::with_pool(pool.clone());
    reloaded.load_persisted_state().await;
    assert_eq!(reloaded.get_alert_prefs().await.min_severity, "warning");
    assert!(!reloaded.allow_alert_key("persist_key", 300));

    let (audit_cnt,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM audit_logs WHERE action = 'SETTINGS_UPDATE'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(audit_cnt, 1);
}

#[tokio::test]
async fn test_p1_outbox_dead_retry_and_dismiss() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let settings = test_settings(&db_url);
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state);

    let now = Utc::now().to_rfc3339();
    let dead1_id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO outbox_jobs (job_key, job_type, payload, status, attempts, max_attempts, next_run_at, last_error, created_at, updated_at)
        VALUES ('dead-1', 'CLOSE', '{}', 'DEAD', 6, 6, ?1, 'timeout', ?1, ?1)
        RETURNING id
        "#,
    )
    .bind(&now)
    .fetch_one(&pool)
    .await
    .unwrap();
    let dead2_id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO outbox_jobs (job_key, job_type, payload, status, attempts, max_attempts, next_run_at, last_error, created_at, updated_at)
        VALUES ('dead-2', 'OPEN', '{}', 'DEAD', 6, 6, ?1, 'rejected', ?1, ?1)
        RETURNING id
        "#,
    )
    .bind(&now)
    .fetch_one(&pool)
    .await
    .unwrap();
    let pending_id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO outbox_jobs (job_key, job_type, payload, status, attempts, max_attempts, next_run_at, last_error, created_at, updated_at)
        VALUES ('pend-1', 'OPEN', '{}', 'PENDING', 1, 6, ?1, NULL, ?1, ?1)
        RETURNING id
        "#,
    )
    .bind(&now)
    .fetch_one(&pool)
    .await
    .unwrap();

    let admin_tok = login_bearer(&app, "test_password").await;

    // Retrying non-DEAD job returns 404
    let miss = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/copytrade/jobs/{pending_id}/retry"))
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(miss.status(), StatusCode::NOT_FOUND);

    // Admin retries dead1
    let r_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/copytrade/jobs/{dead1_id}/retry"))
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_resp.status(), StatusCode::OK);
    let r_json: Value =
        serde_json::from_slice(&r_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(r_json["data"]["retried"], true);
    assert_eq!(r_json["data"]["id"], dead1_id);

    let (status, attempts, last_error): (String, i64, Option<String>) =
        sqlx::query_as("SELECT status, attempts, last_error FROM outbox_jobs WHERE id = ?1")
            .bind(dead1_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status, "PENDING");
    assert_eq!(attempts, 0);
    assert!(last_error.is_none());

    // Admin dismisses dead2
    let d_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/copytrade/jobs/{dead2_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(d_resp.status(), StatusCode::OK);
    let d_json: Value =
        serde_json::from_slice(&d_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(d_json["data"]["dismissed"], true);
    assert_eq!(d_json["data"]["id"], dead2_id);

    let (rem,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM outbox_jobs WHERE id = ?1")
        .bind(dead2_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rem, 0);

    let (retry_audits,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM audit_logs WHERE action = 'OUTBOX_RETRY'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let (dismiss_audits,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM audit_logs WHERE action = 'OUTBOX_DISMISS'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(retry_audits, 1);
    assert_eq!(dismiss_audits, 1);
}

#[tokio::test]
async fn test_p2_cursor_pagination_and_kline_etag() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let mut settings = test_settings(&db_path);
    settings.admin_password = "p2-admin-pass".to_string();
    let pool = create_pool(&settings.database_url).await.unwrap();

    let fake_binance = Arc::new(FakeBinance::new());
    *fake_binance.klines.lock().await = vec![
        json!([1700000000000i64, "20.1", "20.5", "19.9", "20.3", "100.5"]),
        json!([1700003600000i64, "20.3", "21.0", "20.2", "20.8", "150.2"]),
    ];

    let mut state = AppState::build(pool.clone(), settings);
    state.martin = Arc::new(MartinStrategyService::new(
        pool.clone(),
        fake_binance.clone(),
        state.notifier.clone(),
    ));
    let app = build_router(state);

    // Login as admin to get Bearer token
    let login_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "password": "p2-admin-pass" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login_resp.status(), StatusCode::OK);
    let login_json: Value =
        serde_json::from_slice(&login_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    let token = login_json["data"]["token"].as_str().unwrap().to_string();

    // 1. /api/v1/alerts cursor pagination (before_id + since_id compatibility)
    let mut alert_ids = Vec::new();
    for i in 1..=5 {
        let res = sqlx::query(
            r#"
            INSERT INTO app_notifications (category, severity, title, body, route)
            VALUES ('system', 'info', ?1, ?2, '/health')
            "#,
        )
        .bind(format!("alert-{i}"))
        .bind(format!("body-{i}"))
        .execute(&pool)
        .await
        .unwrap();
        alert_ids.push(res.last_insert_rowid());
    }

    let alerts_p1_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/alerts?limit=2")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(alerts_p1_resp.status(), StatusCode::OK);
    let alerts_p1: Value = serde_json::from_slice(
        &alerts_p1_resp.into_body().collect().await.unwrap().to_bytes(),
    )
    .unwrap();
    let p1_ids: Vec<i64> = alerts_p1["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_i64().unwrap())
        .collect();
    assert_eq!(p1_ids, vec![alert_ids[4], alert_ids[3]]);

    let alerts_p2_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/alerts?before_id={}&limit=2", p1_ids[1]))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(alerts_p2_resp.status(), StatusCode::OK);
    let alerts_p2: Value = serde_json::from_slice(
        &alerts_p2_resp.into_body().collect().await.unwrap().to_bytes(),
    )
    .unwrap();
    let p2_ids: Vec<i64> = alerts_p2["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_i64().unwrap())
        .collect();
    assert_eq!(p2_ids, vec![alert_ids[2], alert_ids[1]]);
    assert_eq!(alerts_p2["data"]["latest_id"].as_i64().unwrap(), alert_ids[4]);

    let alerts_p3_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/alerts?before_id={}&limit=2", p2_ids[1]))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let alerts_p3: Value = serde_json::from_slice(
        &alerts_p3_resp.into_body().collect().await.unwrap().to_bytes(),
    )
    .unwrap();
    let p3_ids: Vec<i64> = alerts_p3["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_i64().unwrap())
        .collect();
    assert_eq!(p3_ids, vec![alert_ids[0]]);

    // since_id compatibility (ascending)
    let alerts_since_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/alerts?since_id={}&limit=10", alert_ids[2]))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let alerts_since: Value = serde_json::from_slice(
        &alerts_since_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    let since_ids: Vec<i64> = alerts_since["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_i64().unwrap())
        .collect();
    assert_eq!(since_ids, vec![alert_ids[3], alert_ids[4]]);

    // 2. /api/v1/notifications cursor pagination (before_id + filter + page compatibility)
    let trader_res = sqlx::query(
        "INSERT INTO monitored_traders (user_id, exchange, unique_code, nick_name, is_active, poll_interval, is_deleted) VALUES ('default', 'okx', 'T_P2', 'P2Trader', 1, 3, 0)",
    )
    .execute(&pool)
    .await
    .unwrap();
    let trader_id = trader_res.last_insert_rowid();

    let mut notif_ids = Vec::new();
    for i in 1..=5 {
        let status = if i == 3 { "FAILED" } else { "SENT" };
        let res = sqlx::query(
            r#"
            INSERT INTO position_events (
                user_id, dedup_id, trader_id, sub_pos_id, event_type,
                inst_id, pos_side, trigger_price, notify_status, is_deleted
            ) VALUES ('default', ?1, ?2, 'SP_P2', 'OPEN', 'BTC-USDT-SWAP', 'long', '60000', ?3, 0)
            "#,
        )
        .bind(format!("p2_dedup_{i}"))
        .bind(trader_id)
        .bind(status)
        .execute(&pool)
        .await
        .unwrap();
        notif_ids.push(res.last_insert_rowid());
    }

    let n_before_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/v1/notifications?trader_id={trader_id}&before_id={}&page=3&page_size=2",
                    notif_ids[3]
                ))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(n_before_resp.status(), StatusCode::OK);
    let n_before: Value = serde_json::from_slice(
        &n_before_resp.into_body().collect().await.unwrap().to_bytes(),
    )
    .unwrap();
    assert_eq!(n_before["data"]["total"].as_i64().unwrap(), 5);
    let n_before_ids: Vec<i64> = n_before["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_i64().unwrap())
        .collect();
    assert_eq!(n_before_ids, vec![notif_ids[2], notif_ids[1]]);

    let n_filtered_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/v1/notifications?notify_status=SENT&before_id={}&page_size=2",
                    notif_ids[4]
                ))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let n_filtered: Value = serde_json::from_slice(
        &n_filtered_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(n_filtered["data"]["total"].as_i64().unwrap(), 4);
    let n_filtered_ids: Vec<i64> = n_filtered["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_i64().unwrap())
        .collect();
    // notif_ids[2] is FAILED so skipped
    assert_eq!(n_filtered_ids, vec![notif_ids[3], notif_ids[1]]);

    let n_page_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/v1/notifications?trader_id={trader_id}&page=2&page_size=2"
                ))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let n_page: Value = serde_json::from_slice(
        &n_page_resp.into_body().collect().await.unwrap().to_bytes(),
    )
    .unwrap();
    let n_page_ids: Vec<i64> = n_page["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_i64().unwrap())
        .collect();
    assert_eq!(n_page_ids, vec![notif_ids[2], notif_ids[1]]);

    // 3. /api/v1/audit-logs removed -> 404
    let a_removed = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/audit-logs")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(a_removed.status(), StatusCode::NOT_FOUND);

    // 4. /api/v1/martin/klines ETag + 304 Not Modified (offline mock BinanceApi)
    let k1_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/martin/klines?interval=1h&limit=20")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(k1_resp.status(), StatusCode::OK);
    let etag = k1_resp
        .headers()
        .get(header::ETAG)
        .expect("missing ETag header")
        .to_str()
        .unwrap()
        .to_string();
    assert!(etag.starts_with("W/\"") && etag.ends_with('"'));
    let tag_hex = etag
        .strip_prefix("W/\"")
        .unwrap()
        .strip_suffix('"')
        .unwrap();
    assert_eq!(tag_hex.len(), 16);
    assert!(tag_hex.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(
        k1_resp
            .headers()
            .get(header::CACHE_CONTROL)
            .unwrap()
            .to_str()
            .unwrap(),
        "private, max-age=2"
    );
    let k1_json: Value =
        serde_json::from_slice(&k1_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(k1_json["data"].as_array().unwrap().len(), 2);

    // Exact weak match -> 304
    let k_304_exact = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/martin/klines?interval=1h&limit=20")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::IF_NONE_MATCH, &etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(k_304_exact.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(
        k_304_exact
            .headers()
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap(),
        etag
    );
    assert_eq!(
        k_304_exact
            .headers()
            .get(header::CACHE_CONTROL)
            .unwrap()
            .to_str()
            .unwrap(),
        "private, max-age=2"
    );
    let body_304 = k_304_exact.into_body().collect().await.unwrap().to_bytes();
    assert!(body_304.is_empty());

    // Quoted strong comparison -> 304
    let strong_quoted = format!("\"{tag_hex}\"");
    let k_304_strong = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/martin/klines?interval=1h&limit=20")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::IF_NONE_MATCH, strong_quoted)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(k_304_strong.status(), StatusCode::NOT_MODIFIED);

    // Comma-separated If-None-Match list -> 304
    let list_hdr = format!("W/\"0000000000000000\", {etag}, \"ffffffffffffffff\"");
    let k_304_list = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/martin/klines?interval=1h&limit=20")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::IF_NONE_MATCH, list_hdr)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(k_304_list.status(), StatusCode::NOT_MODIFIED);

    // Non-matching If-None-Match -> 200
    let k_miss = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/martin/klines?interval=1h&limit=20")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::IF_NONE_MATCH, "W/\"deadbeefdeadbeef\"")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(k_miss.status(), StatusCode::OK);

    // Changing bars changes ETag -> 200 with new ETag
    fake_binance.klines.lock().await.push(json!([
        1700007200000i64,
        "20.8",
        "21.5",
        "20.7",
        "21.2",
        "180.0"
    ]));
    let k_changed = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/martin/klines?interval=1h&limit=20")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::IF_NONE_MATCH, &etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(k_changed.status(), StatusCode::OK);
    let new_etag = k_changed
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert_ne!(new_etag, etag);
}

#[test]
fn test_sentinel_boot_pack_parse_crc_and_override() {
    use okx_sentinel_backend::config::{
        pack_sentinel_boot, parse_sentinel_boot, SentinelBootPayload, Settings,
    };

    let payload = SentinelBootPayload {
        ep: "https://acct.r2.cloudflarestorage.com/".to_string(),
        bk: "okx-sentinel".to_string(),
        ak: "AK_TEST_123456".to_string(),
        sk: "SK_SECRET_abcdef".to_string(),
        reg: "auto".to_string(),
        obj: "/okx-sentinel/app.db".to_string(),
        req: true,
    };
    let packed = pack_sentinel_boot(&payload).expect("pack succeeds");
    assert!(packed.starts_with("okxs1:"));

    let parsed = parse_sentinel_boot(&packed).expect("parse succeeds");
    assert_eq!(parsed.ep, "https://acct.r2.cloudflarestorage.com");
    assert_eq!(parsed.bk, "okx-sentinel");
    assert_eq!(parsed.ak, "AK_TEST_123456");
    assert_eq!(parsed.sk, "SK_SECRET_abcdef");
    assert_eq!(parsed.obj, "okx-sentinel/app.db");
    assert!(parsed.req);

    // 1-char tamper must fail CRC32 check
    let mut chars: Vec<char> = packed.chars().collect();
    let last_idx = chars.len() - 1;
    chars[last_idx] = if chars[last_idx] == 'A' { 'B' } else { 'A' };
    let tampered: String = chars.into_iter().collect();
    let err = parse_sentinel_boot(&tampered).unwrap_err();
    assert!(err.contains("checksum invalid"), "unexpected err: {err}");

    // Single R2_BUCKET override applies on top of SENTINEL_BOOT
    static ENV_MU: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _g = ENV_MU.lock().unwrap();
    let prev_boot = std::env::var("SENTINEL_BOOT").ok();
    let prev_bk = std::env::var("R2_BUCKET").ok();
    std::env::set_var("SENTINEL_BOOT", &packed);
    std::env::set_var("R2_BUCKET", "override-bucket");
    let loaded = Settings::from_env_checked().expect("from_env_checked succeeds");
    match prev_boot {
        Some(v) => std::env::set_var("SENTINEL_BOOT", v),
        None => std::env::remove_var("SENTINEL_BOOT"),
    }
    match prev_bk {
        Some(v) => std::env::set_var("R2_BUCKET", v),
        None => std::env::remove_var("R2_BUCKET"),
    }
    assert_eq!(loaded.r2_boot_source, "sentinel_boot");
    assert_eq!(loaded.r2_bucket, "override-bucket");
    assert_eq!(loaded.r2_endpoint, "https://acct.r2.cloudflarestorage.com");
    assert!(loaded.r2_require_restore);
}

#[tokio::test]
async fn test_pbkdf2_hash_verify_and_sql_plain_reset() {
    use okx_sentinel_backend::config_store::{
        hash_password, upsert_pretty_config, verify_password, AuthCredentialsConfig, ConfigStore,
        KEY_AUTH_CREDENTIALS,
    };

    let h = hash_password("StrongPass!2026").unwrap();
    assert!(h.starts_with("pbkdf2-sha256$"));
    assert!(verify_password("StrongPass!2026", &h));
    assert!(!verify_password("WrongPass", &h));

    let tmp_dir = tempfile::tempdir().unwrap();
    let db_url = format!("sqlite://{}", tmp_dir.path().join("pbkdf2.db").to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    // Simulate a user opening app.db in DB Browser and setting admin_password_plain
    let creds = AuthCredentialsConfig {
        admin_password_hash: h,
        admin_password_plain: Some("SqlResetPass!99".to_string()),
    };
    upsert_pretty_config(&pool, KEY_AUTH_CREDENTIALS, &creds, true, "sqlite_gui")
        .await
        .unwrap();

    let mut s = test_settings("sqlite::memory:");
    s.app_env = "production".to_string();
    let store = ConfigStore::from_settings(s);
    let report = store.hydrate_from_db(&pool).await.unwrap();
    assert!(report.password_reset_applied);
    assert!(report.mutated);
    assert_eq!(
        store.verify_login_password("SqlResetPass!99"),
        Some(("admin", "admin"))
    );
    assert_eq!(store.verify_login_password("StrongPass!2026"), None);

    // Verify plaintext field was stripped in SQLite
    let raw: String = sqlx::query_scalar("SELECT value_json FROM runtime_configs WHERE key = ?1")
        .bind(KEY_AUTH_CREDENTIALS)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!raw.contains("SqlResetPass!99"));
    assert!(!raw.contains("admin_password_plain"));
}

#[tokio::test]
async fn test_legacy_env_migration_and_r2_only_reboot() {
    use okx_sentinel_backend::config_store::{BootMode, ConfigStore};

    let tmp_dir = tempfile::tempdir().unwrap();
    let db_file = tmp_dir.path().join("mig.db");
    let db_url = format!("sqlite://{}", db_file.to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();

    // First boot with legacy env vars
    let mut legacy = test_settings(&db_url);
    legacy.app_env = "production".to_string();
    legacy.env_admin_password_explicit = true;
    legacy.admin_password = "LegacyStrongPassword1!".to_string();
    legacy.binance_api_key = "BN_KEY_MIG".to_string();
    legacy.binance_secret_key = "BN_SEC_MIG".to_string();
    legacy.okx_api_key = "OKX_KEY_MIG".to_string();
    legacy.okx_secret_key = "OKX_SEC_MIG".to_string();
    legacy.okx_passphrase = "OKX_PASS_MIG".to_string();
    legacy.binance_notional_multiplier = 25.0;

    let store1 = ConfigStore::from_settings(legacy);
    let r1 = store1.hydrate_from_db(&pool).await.unwrap();
    assert!(r1.migrated_from_env);
    assert_eq!(r1.boot_mode, Some(BootMode::Ready));

    // Second boot with ZERO exchange/password env vars (only DB remains)
    let mut bare = test_settings(&db_url);
    bare.app_env = "production".to_string();
    bare.env_admin_password_explicit = false;
    bare.admin_password = "okx2026admin".to_string();
    bare.binance_api_key.clear();
    bare.binance_secret_key.clear();
    bare.okx_api_key.clear();
    bare.okx_secret_key.clear();
    bare.okx_passphrase.clear();
    bare.binance_notional_multiplier = 1.0;

    let store2 = ConfigStore::from_settings(bare);
    let r2 = store2.hydrate_from_db(&pool).await.unwrap();
    assert!(!r2.migrated_from_env);
    assert_eq!(r2.boot_mode, Some(BootMode::Ready));
    let snap = store2.snapshot();
    assert_eq!(snap.binance_api_key, "BN_KEY_MIG");
    assert_eq!(snap.okx_passphrase, "OKX_PASS_MIG");
    assert_eq!(snap.binance_notional_multiplier, 25.0);
    assert_eq!(
        store2.verify_login_password("LegacyStrongPassword1!"),
        Some(("admin", "admin"))
    );

    pool.close().await;
}

#[tokio::test]
async fn test_setup_required_blocks_r2_upload_and_bootstrap_oneshot() {
    use okx_sentinel_backend::{
        config_store::{BootMode, ConfigStore},
        services::r2_backup::R2BackupService,
    };

    let tmp_dir = tempfile::tempdir().unwrap();
    let db_file = tmp_dir.path().join("setup.db");
    let db_url = format!("sqlite://{}", db_file.to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();

    let mut s = test_settings(&db_url);
    s.app_env = "production".to_string();
    s.env_admin_password_explicit = false;
    s.admin_password = "okx2026admin".to_string();
    s.r2_endpoint = "http://127.0.0.1:9".to_string();
    s.r2_bucket = "bkt".to_string();
    s.r2_access_key_id = "ak".to_string();
    s.r2_secret_access_key = "sk".to_string();

    let config = Arc::new(ConfigStore::from_settings(s));
    let report = config.hydrate_from_db(&pool).await.unwrap();
    assert_eq!(report.boot_mode, Some(BootMode::SetupRequired));
    let setup_code = report.setup_code.expect("setup_code generated");

    // In SetupRequired, R2 upload must refuse cleanly without touching network
    let r2 = R2BackupService::with_config(pool.clone(), config.clone(), None);
    assert!(!r2.sync_if_needed(true, "startup").await.unwrap());

    let state = AppState::build_with_config(pool.clone(), config.clone());
    let app = build_router(state);

    // /health reports setup_required
    let health_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(health_resp.status(), StatusCode::OK);
    let h_json: Value =
        serde_json::from_slice(&health_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(h_json["boot_mode"], "setup_required");

    // Wrong setup code rejected
    let bad_boot = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/bootstrap")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "setup_code": "WRONG123", "admin_password": "NewAdminPassword!" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_boot.status(), StatusCode::UNAUTHORIZED);

    // Correct setup code initializes once and returns session token
    let ok_boot = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/bootstrap")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "setup_code": setup_code,
                        "admin_password": "NewAdminPassword!",
                        "binance_api_key": "BN_INIT_KEY",
                        "binance_secret_key": "BN_INIT_SEC"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_boot.status(), StatusCode::OK);
    let ok_json: Value =
        serde_json::from_slice(&ok_boot.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(ok_json["data"]["token"].as_str().unwrap().len() > 16);
    assert_eq!(config.boot_mode(), BootMode::Ready);
    assert_eq!(config.snapshot().binance_api_key, "BN_INIT_KEY");

    // Repeat bootstrap must fail (one-shot)
    let second_boot = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/bootstrap")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "setup_code": setup_code, "admin_password": "AnotherPassword!" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(second_boot.status(), StatusCode::CONFLICT);

    pool.close().await;
}

#[tokio::test]
async fn test_r2_runtime_config_fingerprint_and_if_match_412_conflict_guard() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use axum::{
        body::Bytes,
        extract::{Path as AxumPath, State as AxumState},
        http::{HeaderMap, StatusCode},
        routing::put,
        Router,
    };
    use okx_sentinel_backend::{
        config_store::{upsert_pretty_config, ConfigStore},
        services::{
            notifier::AppNotifier,
            r2_backup::{restore_if_missing, R2BackupService, RestoreOutcome},
        },
    };
    use tokio::sync::RwLock;

    #[derive(Clone, Default)]
    struct EtagS3 {
        #[allow(clippy::type_complexity)]
        objects: Arc<RwLock<HashMap<String, (Vec<u8>, String, Option<String>)>>>,
        seq: Arc<AtomicUsize>,
    }

    async fn mock_put(
        AxumState(st): AxumState<EtagS3>,
        AxumPath(key): AxumPath<String>,
        headers: HeaderMap,
        body: Bytes,
    ) -> (StatusCode, HeaderMap) {
        let mut guard = st.objects.write().await;
        if let Some(if_match) = headers.get("if-match").and_then(|v| v.to_str().ok()) {
            let current_etag = guard.get(&key).map(|(_, e, _)| e.as_str());
            if current_etag != Some(if_match) {
                return (StatusCode::PRECONDITION_FAILED, HeaderMap::new());
            }
        }
        let n = st.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let etag = format!("\"etag-{n}\"");
        let sha = headers
            .get("x-amz-meta-sha256")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        guard.insert(key, (body.to_vec(), etag.clone(), sha));
        let mut resp_h = HeaderMap::new();
        resp_h.insert("etag", etag.parse().unwrap());
        (StatusCode::OK, resp_h)
    }

    async fn mock_get(
        AxumState(st): AxumState<EtagS3>,
        AxumPath(key): AxumPath<String>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let guard = st.objects.read().await;
        match guard.get(&key) {
            Some((bytes, etag, sha)) => {
                let mut h = HeaderMap::new();
                h.insert("etag", etag.parse().unwrap());
                if let Some(s) = sha {
                    h.insert("x-amz-meta-sha256", s.parse().unwrap());
                }
                (StatusCode::OK, h, bytes.clone())
            }
            None => (StatusCode::NOT_FOUND, HeaderMap::new(), Vec::new()),
        }
    }

    let mock_s3 = EtagS3::default();
    let app = Router::new()
        .route("/*key", put(mock_put).get(mock_get))
        .with_state(mock_s3.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let tmp_dir = tempfile::tempdir().unwrap();
    let db_file = tmp_dir.path().join("app.db");
    let db_path = db_file.to_string_lossy().to_string();
    let db_url = format!("sqlite://{db_path}");

    let mut s = test_settings(&db_url);
    s.r2_endpoint = format!("http://{addr}");
    s.r2_bucket = "bkt".to_string();
    s.r2_access_key_id = "ak".to_string();
    s.r2_secret_access_key = "sk".to_string();
    s.r2_object_key = "okx-sentinel/app.db".to_string();

    let pool = create_pool(&db_url).await.unwrap();
    let cfg = Arc::new(ConfigStore::from_settings(s.clone()));
    let notifier = Arc::new(AppNotifier::with_pool(pool.clone()));
    let svc = R2BackupService::with_config(pool.clone(), cfg.clone(), Some(notifier));

    // Initial upload -> etag-1
    assert!(svc.sync_if_needed(false, "initial").await.unwrap());
    assert_eq!(svc.status().await.remote_etag.as_deref(), Some("\"etag-1\""));

    // Updating runtime_configs MUST flip Tier-1 fingerprint and upload etag-2
    upsert_pretty_config(&pool, "custom_note", &json!({ "k": 1 }), false, "admin")
        .await
        .unwrap();
    assert!(svc.sync_if_needed(false, "config").await.unwrap());
    assert_eq!(svc.status().await.remote_etag.as_deref(), Some("\"etag-2\""));

    // Simulate external manual upload changing remote ETag to "etag-external"
    mock_s3.objects.write().await.insert(
        "bkt/okx-sentinel/app.db".to_string(),
        (b"SQLite format 3\0manual".to_vec(), "\"etag-external\"".to_string(), None),
    );

    // Next sync MUST fail with 412 conflict and leave remote bytes untouched
    upsert_pretty_config(&pool, "custom_note", &json!({ "k": 2 }), false, "admin")
        .await
        .unwrap();
    let err = svc.sync_if_needed(false, "poll").await.unwrap_err();
    assert!(err.contains("412"), "expected 412 message, got: {err}");
    assert!(svc.status().await.conflict_detected);
    assert_eq!(
        mock_s3.objects.read().await.get("bkt/okx-sentinel/app.db").unwrap().1,
        "\"etag-external\""
    );
    // Conflict alert recorded in app_notifications
    let alert_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM app_notifications WHERE title LIKE '%R2 备份冲突%' OR body LIKE '%412%'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(alert_cnt >= 1, "expected conflict alert notification");

    // Explicit manual_force bypasses If-Match and clears conflict flag
    assert!(svc.sync_if_needed(true, "manual_force").await.unwrap());
    assert!(!svc.status().await.conflict_detected);

    // Verify restore_if_missing captures ETag
    pool.close().await;
    drop(svc);
    let _ = std::fs::remove_file(&db_file);
    let _ = std::fs::remove_file(format!("{db_path}-wal"));
    let _ = std::fs::remove_file(format!("{db_path}-shm"));
    match restore_if_missing(&s, &db_path).await {
        RestoreOutcome::Restored { etag, .. } => assert!(etag.is_some()),
        other => panic!("expected Restored, got {other:?}"),
    }
}

#[tokio::test]
async fn test_r2_rolling_deploy_no_spurious_412_conflict() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use axum::{
        body::Bytes,
        extract::{Path as AxumPath, State as AxumState},
        http::{HeaderMap, StatusCode},
        routing::put,
        Router,
    };
    use okx_sentinel_backend::{
        config_store::{upsert_pretty_config, ConfigStore},
        services::{
            notifier::AppNotifier,
            r2_backup::{restore_if_missing, R2BackupService, RestoreOutcome},
        },
    };
    use tokio::sync::RwLock;

    #[derive(Clone, Default)]
    struct RollingS3 {
        #[allow(clippy::type_complexity)]
        objects: Arc<RwLock<HashMap<String, (Vec<u8>, String, Option<String>)>>>,
        seq: Arc<AtomicUsize>,
    }

    async fn mock_put(
        AxumState(st): AxumState<RollingS3>,
        AxumPath(key): AxumPath<String>,
        headers: HeaderMap,
        body: Bytes,
    ) -> (StatusCode, HeaderMap) {
        let mut guard = st.objects.write().await;
        if let Some(if_match) = headers.get("if-match").and_then(|v| v.to_str().ok()) {
            let current_etag = guard.get(&key).map(|(_, e, _)| e.as_str());
            if current_etag != Some(if_match) {
                return (StatusCode::PRECONDITION_FAILED, HeaderMap::new());
            }
        }
        let n = st.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let etag = format!("\"etag-{n}\"");
        let sha = headers
            .get("x-amz-meta-sha256")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        guard.insert(key, (body.to_vec(), etag.clone(), sha));
        let mut resp_h = HeaderMap::new();
        resp_h.insert("etag", etag.parse().unwrap());
        (StatusCode::OK, resp_h)
    }

    async fn mock_get(
        AxumState(st): AxumState<RollingS3>,
        AxumPath(key): AxumPath<String>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let guard = st.objects.read().await;
        match guard.get(&key) {
            Some((bytes, etag, sha)) => {
                let mut h = HeaderMap::new();
                h.insert("etag", etag.parse().unwrap());
                if let Some(s) = sha {
                    h.insert("x-amz-meta-sha256", s.parse().unwrap());
                }
                (StatusCode::OK, h, bytes.clone())
            }
            None => (StatusCode::NOT_FOUND, HeaderMap::new(), Vec::new()),
        }
    }

    let mock_s3 = RollingS3::default();
    let app = Router::new()
        .route("/*key", put(mock_put).get(mock_get))
        .with_state(mock_s3.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let tmp_dir = tempfile::tempdir().unwrap();
    let db_a = tmp_dir.path().join("instance_a.db");
    let db_a_url = format!("sqlite://{}", db_a.to_string_lossy());
    let mut s_a = test_settings(&db_a_url);
    s_a.r2_endpoint = format!("http://{addr}");
    s_a.r2_bucket = "bkt".to_string();
    s_a.r2_access_key_id = "ak".to_string();
    s_a.r2_secret_access_key = "sk".to_string();
    s_a.r2_object_key = "okx-sentinel/app.db".to_string();

    let pool_a = create_pool(&db_a_url).await.unwrap();
    let cfg_a = Arc::new(ConfigStore::from_settings(s_a.clone()));
    let svc_a = R2BackupService::with_config(pool_a.clone(), cfg_a, None);

    // 1. Old instance A uploads initial snapshot -> etag-1
    assert!(svc_a.sync_if_needed(false, "initial").await.unwrap());
    assert_eq!(svc_a.status().await.remote_etag.as_deref(), Some("\"etag-1\""));

    // 2. New instance B restores snapshot from R2 and seeds initial fingerprint
    let db_b = tmp_dir.path().join("instance_b.db");
    let db_b_path = db_b.to_string_lossy().to_string();
    let db_b_url = format!("sqlite://{db_b_path}");
    let mut s_b = s_a.clone();
    s_b.database_url = db_b_url.clone();
    let restored_etag = match restore_if_missing(&s_b, &db_b_path).await {
        RestoreOutcome::Restored { etag, .. } => etag,
        other => panic!("expected Restored for instance B, got {other:?}"),
    };
    assert_eq!(restored_etag.as_deref(), Some("\"etag-1\""));

    let pool_b = create_pool(&db_b_url).await.unwrap();
    let cfg_b = Arc::new(ConfigStore::from_settings(s_b));
    let notifier_b = Arc::new(AppNotifier::with_pool(pool_b.clone()));
    let svc_b = R2BackupService::with_config(pool_b.clone(), cfg_b, Some(notifier_b));
    svc_b.mark_restored_on_boot(true).await;
    svc_b.set_remote_etag(restored_etag).await;
    svc_b.seed_initial_fingerprint().await;

    // 3. Old instance A shuts down gracefully with force=false -> must NOT upload or bump ETag
    assert!(!svc_a.sync_if_needed(false, "shutdown").await.unwrap());
    assert_eq!(
        mock_s3.objects.read().await.get("bkt/okx-sentinel/app.db").unwrap().1,
        "\"etag-1\""
    );

    // 4. New instance B polls with no changes -> must NOT upload redundantly
    assert!(!svc_b.sync_if_needed(false, "poll").await.unwrap());
    assert_eq!(
        mock_s3.objects.read().await.get("bkt/okx-sentinel/app.db").unwrap().1,
        "\"etag-1\""
    );
    assert!(!svc_b.status().await.conflict_detected);

    // 5. New instance B mutates Tier-1 config -> uploads cleanly to etag-2 without conflict
    upsert_pretty_config(&pool_b, "rolling_note", &json!({ "ok": true }), false, "admin")
        .await
        .unwrap();
    assert!(svc_b.sync_if_needed(false, "event").await.unwrap());
    assert_eq!(svc_b.status().await.remote_etag.as_deref(), Some("\"etag-2\""));
    assert!(!svc_b.status().await.conflict_detected);

    // 6. Genuine external overwrite still triggers HTTP 412 conflict guard
    mock_s3.objects.write().await.insert(
        "bkt/okx-sentinel/app.db".to_string(),
        (b"SQLite format 3\0external".to_vec(), "\"etag-external\"".to_string(), None),
    );
    upsert_pretty_config(&pool_b, "rolling_note", &json!({ "ok": 2 }), false, "admin")
        .await
        .unwrap();
    let err = svc_b.sync_if_needed(false, "poll").await.unwrap_err();
    assert!(err.contains("412"), "expected 412 conflict, got: {err}");
    assert!(svc_b.status().await.conflict_detected);

    pool_a.close().await;
    pool_b.close().await;
}

#[tokio::test]
async fn test_system_config_api_masking_hot_reload_and_password_change() {
    use okx_sentinel_backend::config_store::ConfigStore;

    let tmp_dir = tempfile::tempdir().unwrap();
    let db_url = format!("sqlite://{}", tmp_dir.path().join("syscfg.db").to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let mut s = test_settings(&db_url);
    s.app_env = "production".to_string();
    s.env_admin_password_explicit = true;
    s.admin_password = "OldAdminPassword1".to_string();
    s.binance_api_key.clear();
    s.binance_secret_key.clear();

    let cfg = Arc::new(ConfigStore::from_settings(s));
    cfg.hydrate_from_db(&pool).await.unwrap();

    let state = AppState::build_with_config(pool.clone(), cfg.clone());
    assert!(!state.binance.has_credentials());
    let app = build_router(state.clone());

    let login_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "password": "OldAdminPassword1" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login_resp.status(), StatusCode::OK);
    let login_json: Value =
        serde_json::from_slice(&login_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    let token = login_json["data"]["token"].as_str().unwrap().to_string();

    // Update Binance keys, multiplier, and admin password live
    let put_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/system/config")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "exchange_binance": {
                            "api_key": "BN_HOT_KEY_1234567890",
                            "secret_key": "BN_HOT_SECRET_XYZ"
                        },
                        "copytrade_strategy": {
                            "enabled": true,
                            "target_trader_codes": ["TRADER_LIVE"],
                            "notional_multiplier": 15.5
                        },
                        "password_change": {
                            "current_password": "OldAdminPassword1",
                            "new_admin_password": "NewAdminPassword2"
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put_resp.status(), StatusCode::OK);
    let put_json: Value =
        serde_json::from_slice(&put_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(
        put_json["data"]["exchange_binance"]["api_key_masked"],
        "BN_H••••7890"
    );
    assert!(!put_json.to_string().contains("BN_HOT_SECRET_XYZ"));

    // Hot-reload took effect immediately without restart!
    assert!(state.binance.has_credentials());
    assert_eq!(state.config.snapshot().binance_notional_multiplier, 15.5);
    assert!(state.copytrade.is_trader_target("TRADER_LIVE"));

    // GET never leaks secret values
    let get_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/system/config")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_resp.status(), StatusCode::OK);
    let get_txt = String::from_utf8(
        get_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(!get_txt.contains("BN_HOT_SECRET_XYZ"));
    assert!(!get_txt.contains("NewAdminPassword2"));
    assert!(!get_txt.contains("pbkdf2-sha256"));

    // Old password fails, new password succeeds
    let old_login = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "password": "OldAdminPassword1" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(old_login.status(), StatusCode::UNAUTHORIZED);

    let new_login = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "password": "NewAdminPassword2" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(new_login.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_app_update_discovery_helpers_and_fallback() {
    use okx_sentinel_backend::api::system::{
        is_allowed_github_download_url, parse_github_repo_slug, select_best_apk_asset,
    };

    assert_eq!(
        parse_github_repo_slug("https://github.com/uykb/okx_follow/releases/latest"),
        "uykb/okx_follow"
    );
    assert_eq!(
        parse_github_repo_slug("https://github.com/acme/custom-repo.git"),
        "acme/custom-repo"
    );
    assert_eq!(parse_github_repo_slug("https://example.com/foo"), "uykb/okx_follow");

    assert!(is_allowed_github_download_url(
        "https://github.com/uykb/okx_follow/releases/download/v0.3.0/app-release.apk"
    ));
    assert!(is_allowed_github_download_url(
        "https://objects.githubusercontent.com/github-production-release-asset/123"
    ));
    assert!(!is_allowed_github_download_url(
        "http://github.com/uykb/okx_follow/releases/download/v0.3.0/app.apk"
    ));
    assert!(!is_allowed_github_download_url(
        "https://evil.example.com/app-release.apk"
    ));
    assert!(!is_allowed_github_download_url("https://127.0.0.1/secret"));

    let assets = vec![
        json!({
            "name": "okx-sentinel-v0.3.0-debug.apk",
            "browser_download_url": "https://github.com/uykb/okx_follow/releases/download/v0.3.0/okx-sentinel-v0.3.0-debug.apk",
            "size": 1000
        }),
        json!({
            "name": "okx-sentinel-v0.3.0-release.apk",
            "browser_download_url": "https://github.com/uykb/okx_follow/releases/download/v0.3.0/okx-sentinel-v0.3.0-release.apk",
            "size": 2048
        }),
        json!({
            "name": "okx-sentinel-v0.3.0-release.apk.sha256",
            "browser_download_url": "https://github.com/uykb/okx_follow/releases/download/v0.3.0/okx-sentinel-v0.3.0-release.apk.sha256",
            "size": 64
        }),
    ];
    let (name, url, size, sha_url) = select_best_apk_asset(&assets).expect("picks release apk");
    assert_eq!(name, "okx-sentinel-v0.3.0-release.apk");
    assert!(url.ends_with("okx-sentinel-v0.3.0-release.apk"));
    assert_eq!(size, 2048);
    assert!(sha_url.unwrap().ends_with(".sha256"));
}

#[tokio::test]
async fn test_sync_skips_when_setup_required_and_missing_okx_key() {
    use okx_sentinel_backend::config_store::{BootMode, ConfigStore};

    let tmp_dir = tempfile::tempdir().unwrap();
    let db_url = format!("sqlite://{}", tmp_dir.path().join("sync_skip.db").to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();

    sqlx::query(
        "INSERT INTO monitored_traders (exchange, unique_code, nick_name, is_active, poll_interval) VALUES ('okx', '872859615007289344', 'OrbitTrader', 1, 3)",
    )
    .execute(&pool)
    .await
    .unwrap();

    // 1. SetupRequired mode: sync must return early with 0 errors and 0 alerts
    let mut s = test_settings(&db_url);
    s.app_env = "production".to_string();
    s.env_admin_password_explicit = false;
    s.admin_password = "okx2026admin".to_string();
    s.okx_api_key.clear();
    let cfg = Arc::new(ConfigStore::from_settings(s));
    let report = cfg.hydrate_from_db(&pool).await.unwrap();
    assert_eq!(report.boot_mode, Some(BootMode::SetupRequired));

    let state = AppState::build_with_config(pool.clone(), cfg.clone());
    for _ in 0..4 {
        let evs = state.sync_service.sync_trader_positions(1).await;
        assert!(evs.is_empty());
    }
    let errs: i64 = sqlx::query_scalar("SELECT consecutive_errors FROM monitored_traders WHERE id = 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(errs, 0);
    let alert_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM app_notifications")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(alert_cnt, 0);

    // 2. Ready mode, Orbit trader with missing OKX_API_KEY: must NOT spam error streak or alerts
    let mut s2 = test_settings(&db_url);
    s2.app_env = "production".to_string();
    s2.env_admin_password_explicit = true;
    s2.admin_password = "ReadyPassword123!".to_string();
    s2.okx_api_key.clear();
    let cfg2 = Arc::new(ConfigStore::from_settings(s2));
    cfg2.hydrate_from_db(&pool).await.unwrap();
    assert_eq!(cfg2.boot_mode(), BootMode::Ready);
    let state2 = AppState::build_with_config(pool.clone(), cfg2);
    for _ in 0..5 {
        let evs = state2.sync_service.sync_trader_positions(1).await;
        assert!(evs.is_empty());
    }
    let errs2: i64 = sqlx::query_scalar("SELECT consecutive_errors FROM monitored_traders WHERE id = 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(errs2, 0);
    let alert_cnt2: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM app_notifications")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(alert_cnt2, 0);

    pool.close().await;
}

#[tokio::test]
async fn test_martin_snapshot_hides_stale_grid_when_no_position() {
    let tmp_dir = tempfile::tempdir().unwrap();
    let db_url = format!("sqlite://{}", tmp_dir.path().join("martin_grid.db").to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();

    // Seed stale corrupted martin_state (grid_placed=1, grid_filled_count=9) with no position
    sqlx::query(
        "UPDATE martin_state SET paused = 1, state = 'IN_POSITION', grid_placed = 1, grid_filled_count = 9 WHERE id = 1",
    )
    .execute(&pool)
    .await
    .unwrap();

    let fake_binance = Arc::new(FakeBinance::new());
    let notifier = Arc::new(AppNotifier::with_pool(pool.clone()));
    let martin = Arc::new(MartinStrategyService::new(
        pool.clone(),
        fake_binance,
        notifier,
    ));
    martin.init_and_sync_state().await;
    let snap = martin.snapshot().await;
    assert!(!snap.position.has_position);
    assert_eq!(snap.grid.filled_levels, 0);
    assert_eq!(snap.grid.placed_levels, 0);

    pool.close().await;
}

#[tokio::test]
async fn test_flexible_bool_query_params_accept_1_and_true() {
    let tmp_dir = tempfile::tempdir().unwrap();
    let db_url = format!("sqlite://{}", tmp_dir.path().join("flexbool.db").to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let mut s = test_settings(&db_url);
    s.admin_password = "flex-test-pass".to_string();
    let state = AppState::build(pool.clone(), s);
    let app = build_router(state);

    // /health?refresh_ip=1 must NOT return 400
    let h1 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/health?refresh_ip=1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(h1.status(), StatusCode::OK);

    // /health?refresh_ip=true must NOT return 400
    let h2 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/health?refresh_ip=true")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(h2.status(), StatusCode::OK);

    // Login and verify /api/v1/system/app-update?force=1 does NOT return 400
    let login_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "password": "flex-test-pass" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login_resp.status(), StatusCode::OK);
    let login_json: Value =
        serde_json::from_slice(&login_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    let token = login_json["data"]["token"].as_str().unwrap().to_string();

    let upd_resp = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/system/app-update?force=1")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(upd_resp.status(), StatusCode::OK);

    pool.close().await;
}

#[tokio::test]
async fn test_legacy_v03_runtime_configs_deserialize_compat() {
    use okx_sentinel_backend::config_store::{
        hash_password, ConfigStore, KEY_AUTH_CREDENTIALS, KEY_COPYTRADE_STRATEGY,
        KEY_SECURITY_HTTP,
    };

    let tmp_dir = tempfile::tempdir().unwrap();
    let db_url = format!("sqlite://{}", tmp_dir.path().join("legacy_v03.db").to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let now = Utc::now().to_rfc3339();
    let admin_hash = hash_password("LegacyAdmin!2026").unwrap();

    let legacy_rows = [
        (
            KEY_AUTH_CREDENTIALS,
            json!({
                "admin_password_hash": admin_hash,
                "viewer_password_hash": "legacy_ignored_hash",
                "viewer_password_plain": null
            })
            .to_string(),
        ),
        (
            KEY_COPYTRADE_STRATEGY,
            json!({
                "enabled": true,
                "target_trader_codes": ["1D3C97AE1445E81F"],
                "notional_multiplier": 10.0,
                "margin_type": "CROSSED",
                "max_slippage_pct": 0.015
            })
            .to_string(),
        ),
        (
            KEY_SECURITY_HTTP,
            json!({
                "allowed_origins": ["https://localhost"],
                "cookie_secure": true,
                "session_ttl_days": 7
            })
            .to_string(),
        ),
    ];

    for (k, v) in legacy_rows {
        sqlx::query(
            "INSERT INTO runtime_configs (key, value_json, is_secret, version, updated_by, updated_at) VALUES (?1, ?2, 0, 1, 'legacy', ?3)",
        )
        .bind(k)
        .bind(v)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }

    let mut s = test_settings("sqlite::memory:");
    s.app_env = "production".to_string();
    let store = ConfigStore::from_settings(s);
    store.hydrate_from_db(&pool).await.unwrap();
    assert_eq!(
        store.verify_login_password("LegacyAdmin!2026"),
        Some(("admin", "admin"))
    );
    assert!(store.snapshot().binance_copy_trade_enabled);
    assert_eq!(store.snapshot().session_ttl_days, 7);
    pool.close().await;
}

#[tokio::test]
async fn test_phase1_pending_order_user_stream_realtime_fill_and_cancel() {
    use okx_sentinel_backend::collectors::binance_ws::BinanceUserStreamHub;

    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let settings = test_settings(&db_path);
    let pool = create_pool(&db_path).await.unwrap();
    setup_trader_in_db(&pool).await;

    let binance = Arc::new(FakeBinance::new());
    let notifier = Arc::new(FakeNotifier::default());
    let symbol_locks = Arc::new(SymbolLockRegistry::new());
    let outbox = Arc::new(OutboxWorker::new(
        pool.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
    ));
    let user_stream = BinanceUserStreamHub::new();
    let pending_svc = Arc::new(
        PendingOrderService::new(
            pool.clone(),
            settings,
            binance.clone(),
            notifier.clone(),
            symbol_locks,
            outbox,
        )
        .with_user_stream(user_stream.clone()),
    );

    let now = Utc::now().to_rfc3339();
    let expire = (Utc::now() + chrono::Duration::minutes(10)).to_rfc3339();
    sqlx::query(
        r#"
        INSERT INTO copy_trade_positions (
            user_id, trader_id, sub_pos_id, inst_id, binance_symbol,
            side, binance_qty, open_price, leverage, notional_usd,
            status, pending_qty, pending_order_id, pending_status,
            created_at, updated_at, is_deleted
        ) VALUES (
            'default', 1, 'SUB_WS_1', 'ETH-USDT-SWAP', 'ETHUSDT',
            'long', '1.0', '2000.0', 20, '2000.0',
            'open', '1.0', '55001', 'PENDING',
            ?1, ?1, 0
        )
        "#,
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query(
        r#"
        INSERT INTO copy_trade_pending_orders (
            user_id, trader_id, sub_pos_id, inst_id, binance_symbol,
            side, pos_side, trigger_price, limit_price,
            total_target_qty, filled_market_qty, pending_qty, filled_limit_qty,
            binance_order_id, client_order_id, time_in_force, status, expire_at,
            created_at, updated_at, is_deleted
        ) VALUES (
            'default', 1, 'SUB_WS_1', 'ETH-USDT-SWAP', 'ETHUSDT',
            'BUY', 'long', '1990.0', '1980.0',
            '2.0', '1.0', '1.0', '0',
            '55001', 'okx_ws_limit_1', 'GTC', 'PENDING', ?1,
            ?2, ?2, 0
        )
        "#,
    )
    .bind(&expire)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    // 1. Martin order must be ignored completely
    let martin_upd = UserOrderUpdate {
        symbol: "HYPEUSDT".into(),
        order_id: 55001,
        client_order_id: "martin_base_1".into(),
        side: "BUY".into(),
        order_type: "LIMIT".into(),
        status: "FILLED".into(),
        avg_price: Decimal::from(20),
        last_filled_qty: Decimal::from(5),
        executed_qty: Decimal::from(5),
    };
    assert!(!pending_svc.handle_user_order_update(&martin_upd).await);

    // 2. Partial fill via User Stream updates position qty/avg & pending status
    let partial_upd = UserOrderUpdate {
        symbol: "ETHUSDT".into(),
        order_id: 55001,
        client_order_id: "okx_ws_limit_1".into(),
        side: "BUY".into(),
        order_type: "LIMIT".into(),
        status: "PARTIALLY_FILLED".into(),
        avg_price: Decimal::from(1980),
        last_filled_qty: Decimal::from_str("0.4").unwrap(),
        executed_qty: Decimal::from_str("0.4").unwrap(),
    };
    assert!(pending_svc.handle_user_order_update(&partial_upd).await);

    let (pos_qty, pos_px): (String, String) = sqlx::query_as(
        "SELECT CAST(binance_qty AS TEXT), CAST(open_price AS TEXT) FROM copy_trade_positions WHERE sub_pos_id = 'SUB_WS_1'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(Decimal::from_str(&pos_qty).unwrap(), Decimal::from_str("1.4").unwrap());
    let expected_px = (Decimal::from(2000) + Decimal::from_str("0.4").unwrap() * Decimal::from(1980))
        / Decimal::from_str("1.4").unwrap();
    assert!((Decimal::from_str(&pos_px).unwrap() - expected_px).abs() < Decimal::from_str("0.01").unwrap());

    // 3. Duplicate partial update is idempotent
    assert!(pending_svc.handle_user_order_update(&partial_upd).await);
    let (pos_qty_dup,): (String,) = sqlx::query_as(
        "SELECT CAST(binance_qty AS TEXT) FROM copy_trade_positions WHERE sub_pos_id = 'SUB_WS_1'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(Decimal::from_str(&pos_qty_dup).unwrap(), Decimal::from_str("1.4").unwrap());

    // 4. Final FILLED closes out pending order and records total 2 LIMIT_FILL logs
    let full_upd = UserOrderUpdate {
        status: "FILLED".into(),
        last_filled_qty: Decimal::from_str("0.6").unwrap(),
        executed_qty: Decimal::from_str("1.0").unwrap(),
        ..partial_upd.clone()
    };
    assert!(pending_svc.handle_user_order_update(&full_upd).await);

    let (pend_status,): (String,) = sqlx::query_as(
        "SELECT status FROM copy_trade_pending_orders WHERE binance_order_id = '55001'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(pend_status, "FILLED");
    let (fill_logs,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM copy_trade_orders WHERE action = 'LIMIT_FILL' AND sub_pos_id = 'SUB_WS_1'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(fill_logs, 2);

    // 5. No expired orders => expire_due_orders returns 0 without hitting Binance REST
    assert_eq!(pending_svc.expire_due_orders().await, 0);

    // 6. CANCELED update marks another pending order CANCELLED cleanly
    sqlx::query(
        r#"
        INSERT INTO copy_trade_pending_orders (
            user_id, trader_id, sub_pos_id, inst_id, binance_symbol,
            side, pos_side, trigger_price, limit_price,
            total_target_qty, filled_market_qty, pending_qty, filled_limit_qty,
            binance_order_id, client_order_id, time_in_force, status, expire_at,
            created_at, updated_at, is_deleted
        ) VALUES (
            'default', 1, 'SUB_WS_2', 'BTC-USDT-SWAP', 'BTCUSDT',
            'BUY', 'long', '60000', '59500',
            '0.02', '0.01', '0.01', '0',
            '55002', 'okx_ws_limit_2', 'GTC', 'PENDING', ?1,
            ?2, ?2, 0
        )
        "#,
    )
    .bind(&expire)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let cancel_upd = UserOrderUpdate {
        symbol: "BTCUSDT".into(),
        order_id: 55002,
        client_order_id: "okx_ws_limit_2".into(),
        side: "BUY".into(),
        order_type: "LIMIT".into(),
        status: "CANCELED".into(),
        avg_price: Decimal::ZERO,
        last_filled_qty: Decimal::ZERO,
        executed_qty: Decimal::ZERO,
    };
    assert!(pending_svc.handle_user_order_update(&cancel_upd).await);
    let (cancel_status,): (String,) = sqlx::query_as(
        "SELECT status FROM copy_trade_pending_orders WHERE binance_order_id = '55002'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(cancel_status, "CANCELLED");

    pool.close().await;
}

#[tokio::test]
async fn test_phase1_3d_risk_guards_and_plugins_api() {
    use okx_sentinel_backend::plugins::{
        ActiveStrategyPosition, PluginRegistry, RiskCheckContext, StrategyPositionProvider,
    };

    struct DummyMartinProvider;
    impl StrategyPositionProvider for DummyMartinProvider {
        fn strategy_id(&self) -> &'static str {
            "martin"
        }
        fn active_positions(
            &self,
        ) -> futures::future::BoxFuture<'_, Vec<ActiveStrategyPosition>> {
            Box::pin(async {
                vec![ActiveStrategyPosition {
                    strategy_id: "martin".into(),
                    symbol: "HYPEUSDT".into(),
                    side: "long".into(),
                    has_active_position: true,
                    reserved: true,
                }]
            })
        }
    }

    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    setup_trader_in_db(&pool).await;
    let settings = test_settings(&db_url);
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state);
    let admin_tok = login_bearer(&app, "test_password").await;

    // 1. GET /api/v1/plugins lists built-in plugins
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/plugins")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_json: Value =
        serde_json::from_slice(&list_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let ids: Vec<&str> = list_json["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["id"].as_str())
        .collect();
    assert!(ids.contains(&"risk.martin_conflict"));
    assert!(ids.contains(&"risk.exposure_guard"));
    assert!(ids.contains(&"risk.daily_loss_guard"));
    assert!(ids.contains(&"scheduler.adaptive_polling"));

    // 2. PUT /api/v1/plugins/:id validates and persists to runtime_configs
    let put_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/plugins/risk.exposure_guard")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"enabled":true,"config":{"max_symbol_exposure_usd":100,"max_total_exposure_usd":200}}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put_resp.status(), StatusCode::OK);

    // 3. Invalid config returns 400
    let bad_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/plugins/risk.martin_conflict")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"config":{"mode":"invalid_mode"}}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

    // 4. Reload plugins from DB in a fresh RiskEngine and verify all 3 risk guards
    let reg = PluginRegistry::new(pool.clone());
    reg.register_strategy_provider(Arc::new(DummyMartinProvider));
    reg.load_from_db().await;
    let risk = RiskEngine::with_plugins(pool.clone(), reg.clone());

    // 4a. Martin opposite conflict (short vs active martin long)
    let opp_ctx = RiskCheckContext {
        trader_id: 1,
        binance_symbol: "HYPEUSDT".into(),
        pos_side: "short".into(),
        order_side: "SELL".into(),
        order_notional_usd: Decimal::from(50),
        reduce_only: false,
        event_type: "OPEN".into(),
    };
    match risk.evaluate_pre_trade_ctx(&opp_ctx).await {
        RiskVerdict::Reject { code, .. } => assert_eq!(code, "MARTIN_OPPOSITE_CONFLICT"),
        other => panic!("expected MARTIN_OPPOSITE_CONFLICT, got {other:?}"),
    }

    // 4b. strict_reserve blocks same-side HYPEUSDT long too
    let long_hype_ctx = RiskCheckContext {
        pos_side: "long".into(),
        order_side: "BUY".into(),
        ..opp_ctx.clone()
    };
    match risk.evaluate_pre_trade_ctx(&long_hype_ctx).await {
        RiskVerdict::Reject { code, .. } => assert_eq!(code, "MARTIN_SYMBOL_RESERVED"),
        other => panic!("expected MARTIN_SYMBOL_RESERVED, got {other:?}"),
    }

    // 4c. Switching to opposite_only allows same-side HYPEUSDT long while still blocking short
    reg.update_plugin(
        "risk.martin_conflict",
        Some(true),
        Some(json!({ "mode": "opposite_only" })),
        "test",
    )
    .await
    .unwrap();
    assert_eq!(risk.evaluate_pre_trade_ctx(&long_hype_ctx).await, RiskVerdict::Approve);
    match risk.evaluate_pre_trade_ctx(&opp_ctx).await {
        RiskVerdict::Reject { code, .. } => assert_eq!(code, "MARTIN_OPPOSITE_CONFLICT"),
        other => panic!("expected MARTIN_OPPOSITE_CONFLICT in opposite_only mode, got {other:?}"),
    }

    // 4d. REDUCE/CLOSE is ALWAYS exempt
    let close_ctx = RiskCheckContext {
        reduce_only: true,
        event_type: "CLOSE".into(),
        ..opp_ctx.clone()
    };
    assert_eq!(risk.evaluate_pre_trade_ctx(&close_ctx).await, RiskVerdict::Approve);

    // 4e. Exposure guard rejects exceeding max_symbol_exposure_usd (100U)
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        r#"
        INSERT INTO copy_trade_positions (
            user_id, trader_id, sub_pos_id, inst_id, binance_symbol,
            side, binance_qty, open_price, leverage, notional_usd,
            status, created_at, updated_at, is_deleted
        ) VALUES (
            'default', 1, 'SUB_EXP_1', 'ETH-USDT-SWAP', 'ETHUSDT',
            'long', '0.04', '2000', 20, '80',
            'open', ?1, ?1, 0
        )
        "#,
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    let exp_ctx = RiskCheckContext {
        trader_id: 1,
        binance_symbol: "ETHUSDT".into(),
        pos_side: "long".into(),
        order_side: "BUY".into(),
        order_notional_usd: Decimal::from(30),
        reduce_only: false,
        event_type: "ADD".into(),
    };
    match risk.evaluate_pre_trade_ctx(&exp_ctx).await {
        RiskVerdict::Reject { code, .. } => assert_eq!(code, "SYMBOL_EXPOSURE_LIMIT"),
        other => panic!("expected SYMBOL_EXPOSURE_LIMIT, got {other:?}"),
    }

    // 4f. Daily loss guard trips circuit when today realized loss >= threshold
    reg.update_plugin(
        "risk.daily_loss_guard",
        Some(true),
        Some(json!({ "max_daily_loss_usd": 20.0, "auto_trip_circuit": true })),
        "test",
    )
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO copy_trade_positions (
            user_id, trader_id, sub_pos_id, inst_id, binance_symbol,
            side, binance_qty, open_price, leverage, notional_usd,
            status, realized_pnl, closed_at, created_at, updated_at, is_deleted
        ) VALUES (
            'default', 1, 'SUB_LOSS_1', 'BTC-USDT-SWAP', 'BTCUSDT',
            'long', '0.001', '60000', 20, '60',
            'closed', '-25.5', ?1, ?1, ?1, 0
        )
        "#,
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    let loss_ctx = RiskCheckContext {
        binance_symbol: "BTCUSDT".into(),
        order_notional_usd: Decimal::from(10),
        ..exp_ctx
    };
    match risk.evaluate_pre_trade_ctx(&loss_ctx).await {
        RiskVerdict::Reject {
            code,
            tripped_circuit,
            ..
        } => {
            assert_eq!(code, "DAILY_LOSS_LIMIT");
            assert!(tripped_circuit);
        }
        other => panic!("expected DAILY_LOSS_LIMIT, got {other:?}"),
    }
    assert!(risk.get_config().await.circuit_broken);

    pool.close().await;
}

#[tokio::test]
async fn test_phase1_adaptive_scheduler_burst_normal_eco() {
    use okx_sentinel_backend::scheduler::{compute_next_poll_state, AdaptivePollingParams};

    let params = AdaptivePollingParams {
        burst_interval_sec: 1,
        burst_hold_sec: 60,
        eco_idle_after_sec: 300,
        eco_multiplier: 3,
        eco_max_interval_sec: 30,
        volatility_trigger_bps: 150, // 1.5%
    };

    // 1. Plugin disabled -> fixed base interval
    let fixed = compute_next_poll_state(false, &params, 3, 1000, None, 0, true, 1, 5.0);
    assert_eq!(fixed.tier, "fixed");
    assert_eq!(fixed.effective_interval_sec, 3);

    // 2. Event triggers burst (1s) for 60s
    let b1 = compute_next_poll_state(true, &params, 3, 1000, None, 900, true, 1, 0.2);
    assert_eq!(b1.tier, "burst");
    assert_eq!(b1.effective_interval_sec, 1);
    assert_eq!(b1.burst_until_ts, Some(1060));

    // 3. Stays burst during hold window even with no new events
    let b2 = compute_next_poll_state(
        true,
        &params,
        3,
        1040,
        b1.burst_until_ts,
        b1.last_event_ts,
        false,
        1,
        0.1,
    );
    assert_eq!(b2.tier, "burst");
    assert_eq!(b2.effective_interval_sec, 1);

    // 4. Volatility >= 1.5% renews burst window
    let b3 = compute_next_poll_state(
        true,
        &params,
        3,
        1070,
        b2.burst_until_ts,
        b2.last_event_ts,
        false,
        1,
        2.0,
    );
    assert_eq!(b3.tier, "burst");
    assert_eq!(b3.burst_until_ts, Some(1130));

    // 5. After hold window expires with open position -> normal (3s)
    let n1 = compute_next_poll_state(
        true,
        &params,
        3,
        1200,
        b3.burst_until_ts,
        b3.last_event_ts,
        false,
        1,
        0.3,
    );
    assert_eq!(n1.tier, "normal");
    assert_eq!(n1.effective_interval_sec, 3);

    // 6. Flat position idle >= 300s -> eco (3 * 3 = 9s)
    let e1 = compute_next_poll_state(
        true,
        &params,
        3,
        1305,
        None,
        b3.last_event_ts,
        false,
        0,
        0.1,
    );
    assert_eq!(e1.tier, "eco");
    assert_eq!(e1.effective_interval_sec, 9);

    // 7. New event immediately wakes eco back to burst (1s)
    let b4 = compute_next_poll_state(
        true,
        &params,
        3,
        1310,
        None,
        e1.last_event_ts,
        true,
        1,
        0.0,
    );
    assert_eq!(b4.tier, "burst");
    assert_eq!(b4.effective_interval_sec, 1);
}

#[tokio::test]
async fn test_phase2_martin_multi_slot_crud_and_conflict_guard() {
    use okx_sentinel_backend::plugins::RiskCheckContext;

    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    setup_trader_in_db(&pool).await;
    let settings = test_settings(&db_url);
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state.clone());
    let admin_tok = login_bearer(&app, "test_password").await;

    // 1. Create custom SOLUSDT slot via API (must default to paused=true)
    let create_payload = json!({
        "slot_id": "slot_sol",
        "symbol": "SOLUSDT",
        "base_ratio": 0.05,
        "min_order_value": 6.0,
        "tp_multiplier": 1.01,
        "grid_pcts": [1.0, 2.0, 3.0],
        "safety_allocations": [0.05, 0.1, 0.2]
    });
    let create_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/martin/slots")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(create_payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let c_json: Value =
        serde_json::from_slice(&create_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(c_json["data"]["symbol"], "SOLUSDT");
    assert_eq!(c_json["data"]["paused"], true);

    // 2. List slots includes default HYPEUSDT + SOLUSDT
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/martin/slots")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let l_json: Value =
        serde_json::from_slice(&list_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(l_json["data"].as_array().unwrap().len(), 2);

    // 3. Conflict guard automatically reserves SOLUSDT for CopyTrade
    let sol_ctx = RiskCheckContext {
        trader_id: 1,
        binance_symbol: "SOLUSDT".into(),
        pos_side: "short".into(),
        order_side: "SELL".into(),
        order_notional_usd: Decimal::from(50),
        reduce_only: false,
        event_type: "OPEN".into(),
    };
    match state.risk.evaluate_pre_trade_ctx(&sol_ctx).await {
        RiskVerdict::Reject { code, .. } => assert_eq!(code, "MARTIN_SYMBOL_RESERVED"),
        other => panic!("expected SOLUSDT MARTIN_SYMBOL_RESERVED, got {other:?}"),
    }

    // 4. Update custom slot config
    let upd_payload = json!({
        "slot_id": "slot_sol",
        "symbol": "SOLUSDT",
        "base_ratio": 0.04,
        "min_order_value": 10.0,
        "tp_multiplier": 1.015,
        "grid_pcts": [1.5, 2.5],
        "safety_allocations": [0.08, 0.15]
    });
    let upd_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/martin/slots/slot_sol")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(upd_payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(upd_resp.status(), StatusCode::OK);
    let u_json: Value =
        serde_json::from_slice(&upd_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(u_json["data"]["config"]["grid_pcts"].as_array().unwrap().len(), 2);

    // 5. Delete default slot rejected; delete custom slot succeeds
    let del_def = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/v1/martin/slots/default")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_def.status(), StatusCode::BAD_REQUEST);

    let del_sol = app
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/v1/martin/slots/slot_sol")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_sol.status(), StatusCode::OK);
    assert!(!state.plugins.is_strategy_reserved_symbol("SOLUSDT").await);

    pool.close().await;
}

#[tokio::test]
async fn test_phase2_martin_backtest_engine_and_api() {
    use okx_sentinel_backend::services::{
        martin::MartinSlotConfig,
        martin_backtest::{run_martin_backtest, MartinBacktestRequest},
    };

    let cfg = MartinSlotConfig::default_hype();
    let req = MartinBacktestRequest {
        symbol: Some("HYPEUSDT".into()),
        interval: "15m".into(),
        limit: 100,
        initial_balance: 1000.0,
        leverage: 10.0,
        maker_fee_bps: 2.0,
        taker_fee_bps: 5.0,
        base_ratio: None,
        min_order_value: None,
        tp_multiplier: None,
        grid_pcts: None,
        safety_allocations: None,
    };

    // 1. Dip fills safety layers then rebound completes TP cycle with positive PnL
    let rebound_bars = vec![
        json!([1000, "100.0", "100.2", "97.5", "98.0"]),
        json!([2000, "98.0", "102.0", "97.8", "101.5"]),
        json!([3000, "101.5", "103.0", "101.0", "102.5"]),
    ];
    let res = run_martin_backtest(&rebound_bars, &req, &cfg).unwrap();
    assert!(res.completed_cycles >= 1);
    assert!(res.max_grid_level_reached >= 1);
    assert!(res.net_pnl > 0.0);
    assert!(!res.liquidated);

    // 2. Extreme crash triggers liquidation detection
    let crash_bars = vec![
        json!([1000, "100.0", "100.0", "10.0", "10.0"]),
        json!([2000, "10.0", "10.0", "5.0", "5.0"]),
    ];
    let crash_res = run_martin_backtest(&crash_bars, &req, &cfg).unwrap();
    assert!(crash_res.liquidated);
    assert_eq!(crash_res.final_equity, 0.0);

    // 3. API endpoint /api/v1/martin/backtest works with FakeBinance klines
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let settings = test_settings(&db_url);
    let fake_binance = Arc::new(FakeBinance::new());
    *fake_binance.klines.lock().await = rebound_bars;
    let mut state = AppState::build(pool.clone(), settings);
    state.binance = fake_binance;
    let app = build_router(state);
    let admin_tok = login_bearer(&app, "test_password").await;

    let api_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/martin/backtest")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"symbol":"HYPEUSDT","interval":"15m","limit":100,"initial_balance":1000,"leverage":10}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(api_resp.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&api_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(body["data"]["completed_cycles"].as_u64().unwrap() >= 1);

    pool.close().await;
}

#[tokio::test]
async fn test_phase2_per_trader_rules_multiplier_and_reverse_copy() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    setup_trader_in_db(&pool).await;
    let settings = test_settings(&db_url);
    let state = AppState::build(pool.clone(), settings.clone());
    let app = build_router(state);
    let admin_tok = login_bearer(&app, "test_password").await;

    // 1. PUT per-trader rule: multiplier 20, reverse_copy true, TP 5%, SL 3%
    let put_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/copytrade/trader-rules/1")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"trader_id":1,"enabled":true,"notional_multiplier":20,"reverse_copy":true,"take_profit_pct":5,"stop_loss_pct":3}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put_resp.status(), StatusCode::OK);

    // 2. GET lists the saved rule
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/copytrade/trader-rules")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let lj: Value =
        serde_json::from_slice(&list_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(lj["data"].as_array().unwrap().len(), 1);
    assert_eq!(lj["data"][0]["reverse_copy"], true);

    // 3. Process OKX LONG event -> opens SHORT (SELL) on Binance with 20x min_notional (100U) & TP/SL stored
    let binance = Arc::new(FakeBinance::new());
    let okx = Arc::new(OKXExchangeAdapter::new(&settings));
    let okx_ws = OkxWsClient::new("ws://127.0.0.1:0", false);
    okx_ws
        .seed_ticker("ETH-USDT-SWAP", Decimal::from(2000), None)
        .await;
    let notifier = Arc::new(FakeNotifier::default());
    let symbol_locks = Arc::new(SymbolLockRegistry::new());
    let risk = Arc::new(RiskEngine::new(pool.clone()));
    risk.ensure_initialized().await;
    let outbox = Arc::new(OutboxWorker::new(
        pool.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
    ));
    let pending_service = Arc::new(PendingOrderService::new(
        pool.clone(),
        settings.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
        outbox.clone(),
    ));
    let metrics = Arc::new(MetricsRegistry::new());
    let svc = CopyTradeService::new(
        pool.clone(),
        settings,
        okx,
        okx_ws,
        binance.clone(),
        notifier,
        pending_service,
        symbol_locks,
        risk,
        outbox,
        Arc::new(CopyRuleEngine::new(pool.clone())),
        metrics,
    );

    let open_ev = make_event(
        "OPEN",
        "ETH-USDT-SWAP",
        "long",
        Decimal::from(2000),
        "SUB_REV_1",
        Some(Decimal::from(1)),
        None,
    );
    svc.process_event(&open_ev, "TRADER_TEST_1", "YANGMING.C").await;

    let orders = binance.orders.lock().await;
    assert_eq!(orders.len(), 1);
    assert_eq!(orders[0].1, "SELL");
    drop(orders);

    let (side, is_rev, tp_px, sl_px, notional): (String, bool, Option<String>, Option<String>, String) =
        sqlx::query_as(
            "SELECT side, is_reversed, CAST(tp_price AS TEXT), CAST(sl_price AS TEXT), CAST(notional_usd AS TEXT) FROM copy_trade_positions WHERE sub_pos_id = 'SUB_REV_1'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(side, "short");
    assert!(is_rev);
    assert!(Decimal::from_str(&notional).unwrap() >= Decimal::from(99));
    // Short TP is 2000 * 0.95 = 1900, SL is 2000 * 1.03 = 2060
    assert_eq!(Decimal::from_str(&tp_px.unwrap()).unwrap(), Decimal::from(1900));
    assert_eq!(Decimal::from_str(&sl_px.unwrap()).unwrap(), Decimal::from(2060));

    // 4. DELETE resets trader rule
    let del_resp = app
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/v1/copytrade/trader-rules/1")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::OK);

    pool.close().await;
}

#[tokio::test]
async fn test_phase2_local_tp_sl_trigger_closes_position() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let settings = test_settings(&db_path);
    let pool = create_pool(&db_path).await.unwrap();
    setup_trader_in_db(&pool).await;

    let binance = Arc::new(FakeBinance::new());
    binance
        .live_positions
        .lock()
        .await
        .insert("ETHUSDT".into(), Decimal::from_str("0.05").unwrap());
    let okx = Arc::new(OKXExchangeAdapter::new(&settings));
    let okx_ws = OkxWsClient::new("ws://127.0.0.1:0", false);
    // Price hits TP (2100 >= 2080)
    okx_ws
        .seed_ticker("ETH-USDT-SWAP", Decimal::from(2100), None)
        .await;
    let notifier = Arc::new(FakeNotifier::default());
    let symbol_locks = Arc::new(SymbolLockRegistry::new());
    let risk = Arc::new(RiskEngine::new(pool.clone()));
    risk.ensure_initialized().await;
    let outbox = Arc::new(OutboxWorker::new(
        pool.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
    ));
    let pending_service = Arc::new(PendingOrderService::new(
        pool.clone(),
        settings.clone(),
        binance.clone(),
        notifier.clone(),
        symbol_locks.clone(),
        outbox.clone(),
    ));
    let metrics = Arc::new(MetricsRegistry::new());
    let svc = CopyTradeService::new(
        pool.clone(),
        settings,
        okx,
        okx_ws,
        binance.clone(),
        notifier,
        pending_service,
        symbol_locks,
        risk,
        outbox,
        Arc::new(CopyRuleEngine::new(pool.clone())),
        metrics,
    );

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        r#"
        INSERT INTO copy_trade_positions (
            user_id, trader_id, sub_pos_id, inst_id, binance_symbol,
            side, binance_qty, open_price, leverage, notional_usd,
            status, is_reversed, tp_pct, sl_pct, tp_price, sl_price,
            created_at, updated_at, is_deleted
        ) VALUES (
            'default', 1, 'SUB_TPSL_1', 'ETH-USDT-SWAP', 'ETHUSDT',
            'long', '0.05', '2000', 20, '100',
            'open', 0, '4', '3', '2080', '1940',
            ?1, ?1, 0
        )
        "#,
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let triggered = svc.check_local_tp_sl_triggers().await;
    assert_eq!(triggered, 1);

    let (status,): (String,) = sqlx::query_as(
        "SELECT status FROM copy_trade_positions WHERE sub_pos_id = 'SUB_TPSL_1'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(status, "closed");

    let (action,): (String,) = sqlx::query_as(
        "SELECT action FROM copy_trade_orders WHERE sub_pos_id = 'SUB_TPSL_1' LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(action, "LOCAL_TP");

    pool.close().await;
}

#[tokio::test]
async fn test_phase3_hyperliquid_parser_and_address_validation() {
    use okx_sentinel_backend::collectors::hyperliquid::{
        is_valid_hl_address, parse_clearinghouse_positions, HyperliquidAdapter,
    };
    use okx_sentinel_backend::plugins::PluginRegistry;

    assert!(is_valid_hl_address("0x1234567890abcdef1234567890abcdef12345678"));
    assert!(!is_valid_hl_address("0x1234"));
    assert!(!is_valid_hl_address("not_an_address"));

    let sample = json!({
        "assetPositions": [
            {
                "position": {
                    "coin": "HYPE",
                    "szi": "12.5",
                    "entryPx": "24.5",
                    "unrealizedPnl": "31.2",
                    "leverage": { "type": "cross", "value": 10 }
                }
            },
            {
                "position": {
                    "coin": "BTC",
                    "szi": "-0.1",
                    "entryPx": "90000",
                    "unrealizedPnl": "-15.0",
                    "leverage": { "type": "isolated", "value": 20 }
                }
            },
            {
                "position": {
                    "coin": "ETH",
                    "szi": "0",
                    "entryPx": "3000"
                }
            }
        ]
    });
    let parsed = parse_clearinghouse_positions(&sample);
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].inst_id, "HYPE-USDT-SWAP");
    assert_eq!(parsed[0].pos_side, "long");
    assert_eq!(parsed[0].sub_pos_id, "hl_HYPE_long");
    assert_eq!(parsed[1].inst_id, "BTC-USDT-SWAP");
    assert_eq!(parsed[1].pos_side, "short");
    assert_eq!(parsed[1].margin_mode, "isolated");

    // Mock Hyperliquid HTTP endpoint
    let mock_app = axum::Router::new().route(
        "/info",
        axum::routing::post(move || {
            let body = sample.clone();
            async move { axum::Json(body) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let pool = create_pool(&db_path).await.unwrap();
    let reg = PluginRegistry::new(pool.clone());
    let adapter = HyperliquidAdapter::new(reg).with_base_url(format!("http://{addr}/info"));

    let live = adapter
        .get_current_positions("0x1234567890abcdef1234567890abcdef12345678")
        .await
        .unwrap();
    assert_eq!(live.len(), 2);

    server.abort();
    pool.close().await;
}

#[tokio::test]
async fn test_phase3_webhook_hmac_and_secret_signal_dispatch() {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let settings = test_settings(&db_url);
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state.clone());
    let admin_tok = login_bearer(&app, "test_password").await;

    let body_str = r#"{"source":"tradingview","action":"BUY","symbol":"ETHUSDT.P","price":2000,"signal_id":"tv_001"}"#;

    // 1. Fail-closed when secret not configured -> 403
    let r_unconf = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/webhooks/signal")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body_str))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_unconf.status(), StatusCode::FORBIDDEN);

    // 2. Protected /api/v1/traders must STILL require Bearer token -> 401
    let r_prot = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/traders")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_prot.status(), StatusCode::UNAUTHORIZED);

    // 3. Configure webhook secret via plugins API
    let cfg_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/plugins/source.webhook")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"enabled":true,"config":{"secret":"wh-test-secret","auto_copytrade":false}}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cfg_resp.status(), StatusCode::OK);

    // 4. Bad signature -> 401
    let r_bad = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/webhooks/signal")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-sentinel-signature", "sha256=deadbeef")
                .body(Body::from(body_str))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_bad.status(), StatusCode::UNAUTHORIZED);

    // 5. Valid HMAC-SHA256 accepted -> 202
    let mut mac = Hmac::<Sha256>::new_from_slice(b"wh-test-secret").unwrap();
    mac.update(body_str.as_bytes());
    let sig_hex = hex::encode(mac.finalize().into_bytes());
    let r_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/webhooks/signal")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-sentinel-signature", format!("sha256={sig_hex}"))
                .body(Body::from(body_str))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ok.status(), StatusCode::ACCEPTED);
    let ok_json: Value =
        serde_json::from_slice(&r_ok.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(ok_json["data"]["inst_id"], "ETH-USDT-SWAP");
    assert_eq!(ok_json["data"]["event_type"], "OPEN");
    assert_eq!(ok_json["data"]["duplicate"], false);

    // 6. Duplicate signal_id returns 200 duplicate=true
    let r_dup = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/webhooks/signal")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-webhook-secret", "wh-test-secret")
                .body(Body::from(body_str))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_dup.status(), StatusCode::OK);
    let dup_json: Value =
        serde_json::from_slice(&r_dup.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(dup_json["data"]["duplicate"], true);

    pool.close().await;
}

#[tokio::test]
async fn test_phase3_analytics_overview_and_6d_trader_scoring() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    setup_trader_in_db(&pool).await;

    let now = Utc::now();
    let now_str = now.to_rfc3339();
    let opened_str = (now - chrono::Duration::hours(6)).to_rfc3339();

    // Add a second losing trader
    sqlx::query(
        "INSERT INTO monitored_traders (id, user_id, exchange, unique_code, nick_name, is_active, poll_interval, created_at, updated_at, is_deleted) VALUES (2, 'default', 'hyperliquid', '0x1111111111111111111111111111111111111111', 'HL_LOSER', 1, 5, ?1, ?1, 0)",
    )
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();

    // Trader 1: winning trades with low slippage
    for (idx, pnl) in [120.0, 80.0, -20.0].iter().enumerate() {
        sqlx::query(
            "INSERT INTO copy_trade_positions (user_id, trader_id, sub_pos_id, inst_id, binance_symbol, side, binance_qty, open_price, leverage, notional_usd, status, realized_pnl, created_at, closed_at, updated_at, is_deleted) VALUES ('default', 1, ?1, 'ETH-USDT-SWAP', 'ETHUSDT', 'long', '0.1', '2000', 10, '200', 'closed', ?2, ?3, ?4, ?4, 0)",
        )
        .bind(format!("W_{idx}"))
        .bind(pnl.to_string())
        .bind(&opened_str)
        .bind(&now_str)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO copy_trade_orders (user_id, trader_id, sub_pos_id, action, binance_symbol, side, quantity, slippage_bps, status, raw_response, created_at, updated_at, is_deleted) VALUES ('default', 1, 'W_0', 'OPEN', 'ETHUSDT', 'BUY', '0.1', '2.0', 'FILLED', '{}', ?1, ?1, 0)",
    )
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();

    // Trader 2: losing trades with high slippage
    for (idx, pnl) in [-50.0, -40.0, -30.0].iter().enumerate() {
        sqlx::query(
            "INSERT INTO copy_trade_positions (user_id, trader_id, sub_pos_id, inst_id, binance_symbol, side, binance_qty, open_price, leverage, notional_usd, status, realized_pnl, created_at, closed_at, updated_at, is_deleted) VALUES ('default', 2, ?1, 'BTC-USDT-SWAP', 'BTCUSDT', 'short', '0.01', '60000', 10, '600', 'closed', ?2, ?3, ?4, ?4, 0)",
        )
        .bind(format!("L_{idx}"))
        .bind(pnl.to_string())
        .bind(&opened_str)
        .bind(&now_str)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO copy_trade_orders (user_id, trader_id, sub_pos_id, action, binance_symbol, side, quantity, slippage_bps, status, raw_response, created_at, updated_at, is_deleted) VALUES ('default', 2, 'L_0', 'OPEN', 'BTCUSDT', 'SELL', '0.01', '45.0', 'FILLED', '{}', ?1, ?1, 0)",
    )
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();

    let settings = test_settings(&db_url);
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state);
    let admin_tok = login_bearer(&app, "test_password").await;

    let ov_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/analytics/overview?days=30")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ov_resp.status(), StatusCode::OK);
    let ov: Value =
        serde_json::from_slice(&ov_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(ov["data"]["total_realized_pnl"], 60.0);
    assert_eq!(ov["data"]["win_trades"], 2);
    assert_eq!(ov["data"]["loss_trades"], 4);
    assert_eq!(ov["data"]["symbol_breakdown"].as_array().unwrap().len(), 2);

    let tr_resp = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/analytics/traders?days=30")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tr_resp.status(), StatusCode::OK);
    let tr: Value =
        serde_json::from_slice(&tr_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let list = tr["data"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["trader_id"], 1);
    assert!(
        list[0]["overall_score"].as_f64().unwrap() > list[1]["overall_score"].as_f64().unwrap()
    );

    pool.close().await;
}

#[tokio::test]
async fn test_phase4_multi_venue_router_and_binance_hedge_mode() {
    use okx_sentinel_backend::{
        plugins::{GuardVerdict, RiskCheckContext},
        services::execution_router::{ExecutionRequest, VENUE_HYPERLIQUID, VENUE_OKX_SWAP},
    };

    let tmp_dir = tempfile::tempdir().unwrap();
    let db_url = format!("sqlite://{}", tmp_dir.path().join("p4_venue.db").to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let settings = test_settings(&db_url);
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state.clone());
    let admin_tok = login_bearer(&app, "test_password").await;

    // Enable Binance Hedge Mode & opposite-only conflict guard coexistence
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/plugins/venue.binance_futures")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "enabled": true,
                        "config": { "position_mode": "hedge", "allow_hedge_coexistence": true }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/plugins/risk.martin_conflict")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "enabled": true,
                        "config": { "mode": "opposite_only" }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    // Enable OKX swap & Hyperliquid venues (dry_run) and router rules
    for (id, body) in [
        (
            "venue.okx_swap",
            json!({ "enabled": true, "config": { "td_mode": "cross", "position_mode": "net", "dry_run": true } }),
        ),
        (
            "venue.hyperliquid",
            json!({ "enabled": true, "config": { "dry_run": true } }),
        ),
        (
            "venue.router",
            json!({
                "enabled": true,
                "config": {
                    "default_venue": "venue.binance_futures",
                    "same_exchange_copy": true,
                    "symbol_routes": { "HYPEUSDT": "venue.hyperliquid" }
                }
            }),
        ),
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/api/v1/plugins/{id}"))
                    .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    // Check venues endpoint
    let venues_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/execution/venues")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(venues_resp.status(), StatusCode::OK);
    let venues_json: Value =
        serde_json::from_slice(&venues_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(venues_json["data"]["venues"].as_array().unwrap().len(), 3);

    // Route preview: BTC from okx -> venue.okx_swap
    let rp_okx = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/execution/route-preview")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "symbol": "BTCUSDT", "source_exchange": "okx", "pos_side": "short" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let rp_okx_json: Value =
        serde_json::from_slice(&rp_okx.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(rp_okx_json["data"]["venue_id"], VENUE_OKX_SWAP);

    // Route preview: HYPE from okx -> explicit symbol_routes venue.hyperliquid
    let rp_hl = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/execution/route-preview")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "symbol": "HYPEUSDT", "source_exchange": "okx", "pos_side": "long" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let rp_hl_json: Value =
        serde_json::from_slice(&rp_hl.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(rp_hl_json["data"]["venue_id"], VENUE_HYPERLIQUID);

    // Route preview: ETH from binance -> venue.binance_futures with Hedge Mode LONG
    let rp_bn = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/execution/route-preview")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "symbol": "ETHUSDT", "source_exchange": "binance", "pos_side": "long" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let rp_bn_json: Value =
        serde_json::from_slice(&rp_bn.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(rp_bn_json["data"]["venue_id"], "venue.binance_futures");
    assert_eq!(rp_bn_json["data"]["position_side"], "LONG");

    // Dry-run execution through OKX Swap and Hyperliquid
    let okx_exec = state
        .execution_router
        .execute(
            VENUE_OKX_SWAP,
            &ExecutionRequest {
                symbol: "BTCUSDT".to_string(),
                inst_id: "BTC-USDT-SWAP".to_string(),
                order_side: "BUY".to_string(),
                pos_side: "long".to_string(),
                quantity: Decimal::from(1),
                price: None,
                time_in_force: None,
                reduce_only: false,
                leverage: Some(5),
                client_order_id: Some("cid123".to_string()),
                source_exchange: "okx".to_string(),
            },
        )
        .await;
    assert!(okx_exec.success);
    assert_eq!(okx_exec.data["dry_run"], true);

    let hl_exec = state
        .execution_router
        .execute(
            VENUE_HYPERLIQUID,
            &ExecutionRequest {
                symbol: "HYPEUSDT".to_string(),
                inst_id: "HYPE-USDT-SWAP".to_string(),
                order_side: "SELL".to_string(),
                pos_side: "short".to_string(),
                quantity: Decimal::from(10),
                price: Some(Decimal::from(25)),
                time_in_force: Some("GTC".to_string()),
                reduce_only: false,
                leverage: Some(3),
                client_order_id: Some("hlcid".to_string()),
                source_exchange: "hyperliquid".to_string(),
            },
        )
        .await;
    assert!(hl_exec.success);
    assert_eq!(hl_exec.data["coin"], "HYPE");

    // Hedge mode opposite-side coexistence allows Martin(long) vs CopyTrade(short)
    sqlx::query("UPDATE martin_state SET state = 'HOLDING', grid_placed = 1 WHERE id = 1")
        .execute(&pool)
        .await
        .unwrap();
    let verdict = state
        .plugins
        .evaluate_risk_guards(&RiskCheckContext {
            trader_id: 1,
            binance_symbol: "HYPEUSDT".to_string(),
            pos_side: "short".to_string(),
            order_side: "SELL".to_string(),
            order_notional_usd: Decimal::from(100),
            reduce_only: false,
            event_type: "OPEN".to_string(),
        })
        .await;
    assert_eq!(verdict, GuardVerdict::Approve);

    pool.close().await;
}

#[tokio::test]
async fn test_phase4_price_alerts_and_funding_radar() {
    use axum::Router;
    // Mock Binance premiumIndex endpoint returning extreme funding rate
    let mock_bn = Router::new().route(
        "/fapi/v1/premiumIndex",
        axum::routing::get(|| async {
            axum::Json(json!([
                {
                    "symbol": "BTCUSDT",
                    "markPrice": "95000.0",
                    "lastFundingRate": "0.0015",
                    "nextFundingTime": 1735689600000i64
                },
                {
                    "symbol": "ETHUSDT",
                    "markPrice": "3400.0",
                    "lastFundingRate": "0.0001",
                    "nextFundingTime": 1735689600000i64
                }
            ]))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_bn).await;
    });

    let tmp_dir = tempfile::tempdir().unwrap();
    let db_url = format!("sqlite://{}", tmp_dir.path().join("p4_sentinels.db").to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let mut settings = test_settings(&db_url);
    settings.binance_futures_base_url = format!("http://{addr}");
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state.clone());
    let admin_tok = login_bearer(&app, "test_password").await;

    // Create price alert (ABOVE 94000 on BTCUSDT)
    let create_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/price-alerts")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "symbol": "BTCUSDT",
                        "condition": "ABOVE",
                        "target_price": "94000",
                        "note": "突破阻力"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_resp.status(), StatusCode::OK);
    let created: Value =
        serde_json::from_slice(&create_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let alert_id = created["data"]["id"].as_i64().unwrap();

    // Inject mock live price above target into okx_ws cache
    state
        .okx_ws
        .seed_ticker("BTC-USDT-SWAP", Decimal::from(95000), Some(Decimal::from(95000)))
        .await;

    let fired = state.sentinels.evaluate_price_alerts().await;
    assert_eq!(fired, 1);

    // Check triggered flag and app_notifications entry
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/price-alerts?symbol=BTCUSDT&include_triggered=true")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let list_json: Value =
        serde_json::from_slice(&list_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(list_json["data"][0]["triggered"], true);

    let alert_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM app_notifications WHERE category = 'price_alert'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(alert_cnt, 1);

    // Delete alert
    let del_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/price-alerts/{alert_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::OK);

    // Funding rate radar detects extreme BTCUSDT funding rate (0.15%)
    let fr_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/funding-rates?limit=10")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fr_resp.status(), StatusCode::OK);
    let fr_json: Value =
        serde_json::from_slice(&fr_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(fr_json["data"]["extreme_count"], 1);
    assert_eq!(fr_json["data"]["items"][0]["symbol"], "BTCUSDT");
    assert_eq!(fr_json["data"]["items"][0]["is_extreme"], true);
    assert!(fr_json["data"]["items"][0]["annualized_pct"].as_f64().unwrap() > 100.0);

    let scan_alerted = state.sentinels.scan_funding_extremes().await;
    assert_eq!(scan_alerted, 1);

    pool.close().await;
}

#[tokio::test]
async fn test_phase4_r2_compressed_pitr_rollback_and_sse_state_delta() {
    use axum::{
        body::Bytes,
        extract::{Path as AxumPath, Query as AxumQuery, State as AxumState},
        http::{HeaderMap, StatusCode},
        routing::put,
        Router,
    };
    use okx_sentinel_backend::services::r2_backup::{restore_if_missing, RestoreOutcome};
    use tokio::sync::RwLock;

    #[derive(Clone, Default)]
    struct PitrS3 {
        #[allow(clippy::type_complexity)]
        objects: Arc<RwLock<HashMap<String, (Vec<u8>, HashMap<String, String>)>>>,
    }

    async fn mock_put(
        AxumState(st): AxumState<PitrS3>,
        AxumPath(key): AxumPath<String>,
        headers: HeaderMap,
        body: Bytes,
    ) -> (StatusCode, HeaderMap) {
        let mut meta = HashMap::new();
        for h in ["x-amz-meta-sha256", "x-amz-meta-raw-sha256", "x-amz-meta-raw-bytes"] {
            if let Some(v) = headers.get(h).and_then(|x| x.to_str().ok()) {
                meta.insert(h.to_string(), v.to_string());
            }
        }
        st.objects.write().await.insert(key, (body.to_vec(), meta));
        let mut resp_h = HeaderMap::new();
        resp_h.insert("etag", "\"mock-etag\"".parse().unwrap());
        (StatusCode::OK, resp_h)
    }

    async fn mock_get(
        AxumState(st): AxumState<PitrS3>,
        AxumPath(key): AxumPath<String>,
        AxumQuery(q): AxumQuery<HashMap<String, String>>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        if q.get("list-type").map(|s| s.as_str()) == Some("2") {
            let prefix = q.get("prefix").cloned().unwrap_or_default();
            let guard = st.objects.read().await;
            let mut xml = String::from("<ListBucketResult>");
            let bucket_prefix = format!("{key}/");
            for (obj_key, (bytes, _)) in guard.iter() {
                if let Some(rel) = obj_key.strip_prefix(&bucket_prefix) {
                    if rel.starts_with(&prefix) {
                        xml.push_str(&format!(
                            "<Contents><Key>{rel}</Key><Size>{}</Size><LastModified>2026-12-28T03:00:00Z</LastModified><ETag>&quot;mock&quot;</ETag></Contents>",
                            bytes.len()
                        ));
                    }
                }
            }
            xml.push_str("</ListBucketResult>");
            return (StatusCode::OK, HeaderMap::new(), xml.into_bytes());
        }

        let guard = st.objects.read().await;
        match guard.get(&key) {
            Some((bytes, meta)) => {
                let mut h = HeaderMap::new();
                for (k, v) in meta {
                    if let (Ok(hn), Ok(hv)) = (
                        axum::http::header::HeaderName::from_bytes(k.as_bytes()),
                        v.parse(),
                    ) {
                        h.insert(hn, hv);
                    }
                }
                (StatusCode::OK, h, bytes.clone())
            }
            None => (StatusCode::NOT_FOUND, HeaderMap::new(), Vec::new()),
        }
    }

    async fn mock_delete(
        AxumState(st): AxumState<PitrS3>,
        AxumPath(key): AxumPath<String>,
    ) -> StatusCode {
        st.objects.write().await.remove(&key);
        StatusCode::NO_CONTENT
    }

    let mock_s3 = PitrS3::default();
    let s3_app = Router::new()
        .route("/*key", put(mock_put).get(mock_get).delete(mock_delete))
        .with_state(mock_s3.clone());
    let s3_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let s3_addr = s3_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(s3_listener, s3_app).await;
    });

    let tmp_dir = tempfile::tempdir().unwrap();
    let db_file = tmp_dir.path().join("p4_pitr.db");
    let db_path = db_file.to_string_lossy().to_string();
    let db_url = format!("sqlite://{db_path}");

    let mut s = test_settings(&db_url);
    s.r2_endpoint = format!("http://{s3_addr}");
    s.r2_bucket = "bkt".to_string();
    s.r2_access_key_id = "ak".to_string();
    s.r2_secret_access_key = "sk".to_string();
    s.r2_object_key = "okx-sentinel/app.db".to_string();

    let pool = create_pool(&db_url).await.unwrap();
    let state = AppState::build(pool.clone(), s.clone());
    let app = build_router(state.clone());
    let admin_tok = login_bearer(&app, "test_password").await;

    // Seed v1 with Alpha trader
    sqlx::query(
        "INSERT INTO monitored_traders (exchange, unique_code, nick_name, is_active, poll_interval) VALUES ('okx', 'ALPHA1', 'Alpha', 1, 3)",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(state.r2_backup.sync_if_needed(true, "manual_force").await.unwrap());

    // Add Beta trader and archive v2
    sqlx::query(
        "INSERT INTO monitored_traders (exchange, unique_code, nick_name, is_active, poll_interval) VALUES ('okx', 'BETA2', 'Beta', 1, 3)",
    )
    .execute(&pool)
    .await
    .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert!(state.r2_backup.sync_if_needed(true, "manual_force").await.unwrap());

    // List versioned snapshots
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/system/backups")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_json: Value =
        serde_json::from_slice(&list_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let items = list_json["data"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let v1_key = items[1]["key"].as_str().unwrap().to_string();
    assert!(v1_key.ends_with(".db.gz"));

    // Verify stored version object has gzip magic bytes [0x1f, 0x8b]
    {
        let guard = mock_s3.objects.read().await;
        let full_key = format!("bkt/{v1_key}");
        let (raw, _) = guard.get(&full_key).unwrap();
        assert_eq!(&raw[..2], &[0x1f, 0x8b]);
    }

    // Roll back to v1 -> Beta disappears, Alpha remains
    let rb_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/system/backups/rollback")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "key": v1_key }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rb_resp.status(), StatusCode::OK);

    let names: Vec<String> =
        sqlx::query_scalar("SELECT nick_name FROM monitored_traders ORDER BY id ASC")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(names, vec!["Alpha".to_string()]);

    // Verify SSE state_delta frame is emitted on ?include_deltas=true with NO id: field
    let sse_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/alerts/stream?include_deltas=true")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    let mut body = sse_resp.into_body();
    state.emit_state_delta("copytrade", "fill", Some("BTCUSDT"));
    let frame = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        body.frame(),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    let text = String::from_utf8(frame.into_data().unwrap().to_vec()).unwrap();
    assert!(text.contains("event: state_delta"), "got: {text}");
    assert!(text.contains("BTCUSDT"), "got: {text}");
    assert!(!text.contains("\nid:"), "state_delta must not pollute Last-Event-ID: {text}");

    // Verify transparent gzip restore_if_missing works on a .db.gz object key
    drop(body);
    drop(app);
    pool.close().await;
    drop(state);
    let restored_path = tmp_dir.path().join("restored_gz.db");
    let restored_path_str = restored_path.to_string_lossy().to_string();
    let mut gz_settings = s.clone();
    gz_settings.r2_object_key = v1_key;
    match restore_if_missing(&gz_settings, &restored_path_str).await {
        RestoreOutcome::Restored { bytes, .. } => assert!(bytes >= 4096),
        other => panic!("expected transparent gzip restore, got {other:?}"),
    }
}

#[tokio::test]
async fn test_trader_slot_no_reuse_on_delete() {
    let tmp_dir = tempfile::tempdir().unwrap();
    let db_url = format!("sqlite://{}", tmp_dir.path().join("slots.db").to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let settings = test_settings(&db_url);
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state);
    let admin_tok = login_bearer(&app, "test_password").await;

    let addrs = [
        "0x1111111111111111111111111111111111111111",
        "0x2222222222222222222222222222222222222222",
        "0x3333333333333333333333333333333333333333",
        "0x4444444444444444444444444444444444444444",
    ];
    let mut created_ids = Vec::new();
    for (idx, addr) in addrs[..3].iter().enumerate() {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/traders")
                    .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({ "exchange": "hyperliquid", "unique_code": addr }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let body: Value =
            serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(body["data"]["slot_no"], (idx + 1) as i64);
        created_ids.push(body["data"]["id"].as_i64().unwrap());
    }

    // Delete #2
    let del = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/traders/{}", created_ids[1]))
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del.status(), StatusCode::OK);

    // Add 4th trader -> reuses slot_no = 2 while DB id = 4
    let r4 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/traders")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "exchange": "hyperliquid", "unique_code": addrs[3] }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r4.status(), StatusCode::CREATED);
    let b4: Value =
        serde_json::from_slice(&r4.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(b4["data"]["slot_no"], 2);
    assert_eq!(b4["data"]["id"], 4);

    // List returns slots sorted ascending: [1, 2, 3]
    let list_resp = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/traders")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let list_json: Value =
        serde_json::from_slice(&list_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let slots: Vec<i64> = list_json["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["slot_no"].as_i64().unwrap())
        .collect();
    assert_eq!(slots, vec![1, 2, 3]);

    pool.close().await;
}

#[tokio::test]
async fn test_binance_lead_public_and_hidden_shadow_ledger() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use axum::{
        extract::{Query as AxumQuery, State as AxumState},
        routing::{get, post},
        Json as AxumJson, Router,
    };

    #[derive(Clone)]
    struct MockBapi {
        base_ms: i64,
        aoying_closed: Arc<AtomicBool>,
        aoying_order_blocked: Arc<AtomicBool>,
    }

    async fn mock_detail(AxumQuery(q): AxumQuery<HashMap<String, String>>) -> AxumJson<Value> {
        let pid = q.get("portfolioId").map(|s| s.as_str()).unwrap_or("");
        if pid == "5365500429297838337" {
            AxumJson(json!({
                "code": "000000",
                "data": { "nickname": "明犀资本", "positionShow": true, "lastTradeTime": 1735300000000i64 }
            }))
        } else if pid == "5075281354358777856" {
            AxumJson(json!({
                "code": "000000",
                "data": { "nickname": "熬鹰资本", "positionShow": false, "lastTradeTime": 1735300005000i64 }
            }))
        } else {
            AxumJson(json!({ "code": "000001", "message": "not found", "data": null }))
        }
    }

    async fn mock_positions(AxumQuery(q): AxumQuery<HashMap<String, String>>) -> AxumJson<Value> {
        let pid = q.get("portfolioId").map(|s| s.as_str()).unwrap_or("");
        if pid == "5365500429297838337" {
            AxumJson(json!({
                "code": "000000",
                "data": [
                    { "symbol": "BTCUSDT", "positionAmount": "0.5", "positionSide": "LONG", "entryPrice": "94000", "leverage": 5 },
                    { "symbol": "ETHUSDT", "positionAmount": "0", "positionSide": "BOTH", "entryPrice": "0", "leverage": 10 }
                ]
            }))
        } else {
            // Hidden position returns empty array silently
            AxumJson(json!({ "code": "000000", "data": [] }))
        }
    }

    async fn mock_order_history(AxumState(st): AxumState<MockBapi>) -> AxumJson<Value> {
        if st.aoying_order_blocked.load(Ordering::SeqCst) {
            return AxumJson(json!({ "code": "11012005", "message": "The system is currently busy", "data": null }));
        }
        let now_ms = st.base_ms;
        AxumJson(json!({
            "code": "000000",
            "data": {
                "total": 2,
                "list": [
                    {
                        "symbol": "BTCUSDT", "side": "BUY", "positionSide": "SHORT",
                        "executedQty": "1.0", "avgPrice": "93000", "totalPnl": "500",
                        "orderTime": now_ms - 600_000, "orderUpdateTime": now_ms - 600_000
                    },
                    {
                        "symbol": "BTCUSDT", "side": "SELL", "positionSide": "SHORT",
                        "executedQty": "2.0", "avgPrice": "95000", "totalPnl": "0",
                        "orderTime": now_ms - 60_000, "orderUpdateTime": now_ms - 60_000
                    }
                ]
            }
        }))
    }

    async fn mock_position_history(AxumState(st): AxumState<MockBapi>) -> AxumJson<Value> {
        let now_ms = st.base_ms;
        let closed_ts = if st.aoying_closed.load(Ordering::SeqCst) {
            now_ms - 10_000
        } else {
            now_ms - 500_000
        };
        AxumJson(json!({
            "code": "000000",
            "data": {
                "total": 1,
                "list": [
                    { "symbol": "BTCUSDT", "side": "Short", "closed": closed_ts, "status": "All Closed", "leverage": 5 }
                ]
            }
        }))
    }

    let mock_st = MockBapi {
        base_ms: chrono::Utc::now().timestamp_millis(),
        aoying_closed: Arc::new(AtomicBool::new(false)),
        aoying_order_blocked: Arc::new(AtomicBool::new(false)),
    };
    let bapi_app = Router::new()
        .route("/bapi/futures/v1/friendly/future/copy-trade/lead-portfolio/detail", get(mock_detail))
        .route("/bapi/futures/v1/friendly/future/copy-trade/lead-data/positions", get(mock_positions))
        .route("/bapi/futures/v1/friendly/future/copy-trade/lead-portfolio/order-history", post(mock_order_history))
        .route("/bapi/futures/v1/friendly/future/copy-trade/lead-portfolio/position-history", post(mock_position_history))
        .with_state(mock_st.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, bapi_app).await;
    });

    let tmp_dir = tempfile::tempdir().unwrap();
    let db_url = format!("sqlite://{}", tmp_dir.path().join("bn_lead.db").to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let settings = test_settings(&db_url);
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state.clone());
    let admin_tok = login_bearer(&app, "test_password").await;

    // Point source.binance_lead base_url at mock server
    let cfg_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/plugins/source.binance_lead")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "enabled": true,
                        "config": {
                            "base_url": format!("http://{addr}"),
                            "mode": "auto",
                            "fail_closed_on_drift": true,
                            "min_poll_interval_sec": 0
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cfg_resp.status(), StatusCode::OK);

    // 1. Public positionShow=true trader added by full URL
    let add_pub = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/traders")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "exchange": "binance_lead",
                        "unique_code": "https://www.binance.com/zh-CN/copy-trading/lead-details/5365500429297838337"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(add_pub.status(), StatusCode::CREATED);
    let pub_json: Value =
        serde_json::from_slice(&add_pub.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(pub_json["data"]["nick_name"], "明犀资本");
    let pub_id = pub_json["data"]["id"].as_i64().unwrap();

    let pub_out = state.sync_service.sync_trader_positions_detailed(pub_id).await;
    assert_eq!(pub_out.open_positions_count, 1);
    assert!(
        pub_out.events.is_empty(),
        "Initial baseline sync should suppress historical OPEN alerts"
    );

    // 2. Hidden positionShow=false trader (AoYing-style) reconstructs open BTCUSDT short
    let add_hid = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/traders")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "exchange": "binance_lead", "unique_code": "5075281354358777856" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(add_hid.status(), StatusCode::CREATED);
    let hid_json: Value =
        serde_json::from_slice(&add_hid.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(hid_json["data"]["nick_name"], "熬鹰资本");
    let hid_id = hid_json["data"]["id"].as_i64().unwrap();

    let hid_out = state.sync_service.sync_trader_positions_detailed(hid_id).await;
    assert_eq!(hid_out.open_positions_count, 1);
    assert!(
        hid_out.events.is_empty(),
        "Initial baseline sync for shadow ledger should suppress historical OPEN alerts"
    );
    let hid_lev: String = sqlx::query_scalar(
        "SELECT CAST(leverage AS TEXT) FROM trader_positions WHERE trader_id = ?1 AND sub_pos_status = 'open' LIMIT 1",
    )
    .bind(hid_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(hid_lev, "5");

    // 2b. Legacy v1 corrupted shadow ledger self-heals silently back to true qty=2
    state.scheduler.remove_trader_job(hid_id).await;
    let now_ms = mock_st.base_ms;
    sqlx::query(
        "UPDATE binance_shadow_ledger SET last_order_time = ?1, seen_fingerprints_json = ?2, positions_json = ?3 WHERE portfolio_id = '5075281354358777856'",
    )
    .bind(now_ms - 60_000)
    .bind(json!(["BTCUSDT|SELL|SHORT|1|440.1000000001|95000"]).to_string())
    .bind(json!({
        "BTCUSDT_short": {
            "symbol": "BTCUSDT",
            "pos_side": "short",
            "qty": "440.1",
            "avg_price": "95000",
            "leverage": "5",
            "open_time": now_ms - 60_000,
            "last_update_time": now_ms - 60_000
        }
    }).to_string())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE trader_positions SET raw_data = json_set(raw_data, '$.pos', '440.1') WHERE trader_id = ?1 AND sub_pos_status = 'open'",
    )
    .bind(hid_id)
    .execute(&pool)
    .await
    .unwrap();
    state.binance_lead.invalidate_poll_cache("5075281354358777856").await;
    let heal_out = state.sync_service.sync_trader_positions_detailed(hid_id).await;
    assert_eq!(heal_out.open_positions_count, 1);
    assert!(
        heal_out.events.is_empty(),
        "Legacy v1 shadow ledger recalibration should suppress fake ADD/REDUCE alerts"
    );
    let healed_raw: String = sqlx::query_scalar(
        "SELECT raw_data FROM trader_positions WHERE trader_id = ?1 AND sub_pos_status = 'open' LIMIT 1",
    )
    .bind(hid_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let healed_json: Value = serde_json::from_str(&healed_raw).unwrap();
    assert_eq!(healed_json["pos"], "2");

    let list_resp = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/traders")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let list_json: Value =
        serde_json::from_slice(&list_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let items = list_json["data"]["items"].as_array().unwrap();
    assert_eq!(items[0]["source_mode"], "positions");
    assert_eq!(items[1]["source_mode"], "shadow_ledger");

    // 3. Fail-Closed: when order-history returns 11012005, sync aborts without closing position
    mock_st.aoying_order_blocked.store(true, Ordering::SeqCst);
    let _ = state.sync_service.sync_trader_positions_detailed(hid_id).await;
    let still_open: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM trader_positions WHERE trader_id = ?1 AND sub_pos_status = 'open' AND is_deleted = 0",
    )
    .bind(hid_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(still_open, 1);

    // 4. When order-history recovers AND position-history confirms close, position closes cleanly
    mock_st.aoying_order_blocked.store(false, Ordering::SeqCst);
    mock_st.aoying_closed.store(true, Ordering::SeqCst);
    let closed_out = state.sync_service.sync_trader_positions_detailed(hid_id).await;
    assert_eq!(closed_out.open_positions_count, 0);
    assert_eq!(closed_out.events.len(), 1);
    assert_eq!(closed_out.events[0].event_type, "CLOSE");

    pool.close().await;
}

#[tokio::test]
async fn test_batch1_core_plugins_copytrade_targets_and_hl_pos() {
    let tmp_dir = tempfile::tempdir().unwrap();
    let db_url = format!("sqlite://{}", tmp_dir.path().join("batch1.db").to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let state = AppState::build(pool.clone(), test_settings(&db_url));
    let app = build_router(state.clone());
    let admin_tok = login_bearer(&app, "test_password").await;

    // 1. GET /api/v1/plugins marks core modules and omits dead strategy descriptors
    let list_p = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/plugins")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_p.status(), StatusCode::OK);
    let pj: Value =
        serde_json::from_slice(&list_p.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let plist = pj["data"].as_array().unwrap();
    assert!(!plist.iter().any(|p| p["id"] == "strategy.copytrade"));
    assert!(!plist.iter().any(|p| p["id"] == "strategy.martin"));
    let bn = plist.iter().find(|p| p["id"] == "source.binance_lead").unwrap();
    assert_eq!(bn["core"], true);
    assert_eq!(bn["ui_scope"], "hidden_core");
    assert_eq!(bn["enabled"], true);

    // 2. Core module cannot be disabled (HTTP 422), while config updates still succeed (HTTP 200)
    let disable_bn = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/plugins/source.binance_lead")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "enabled": false }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(disable_bn.status(), StatusCode::BAD_REQUEST);
    let disable_bn_j: Value =
        serde_json::from_slice(&disable_bn.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(disable_bn_j["code"], 42200);

    let cfg_bn = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/plugins/source.binance_lead")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "config": { "min_poll_interval_sec": 15 } }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cfg_bn.status(), StatusCode::OK);
    let cfg_bn_j: Value =
        serde_json::from_slice(&cfg_bn.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(cfg_bn_j["data"]["enabled"], true);
    assert_eq!(cfg_bn_j["data"]["config"]["min_poll_interval_sec"], 15);

    // 3. PUT /api/v1/copytrade/targets/:trader_id toggles target & DELETE cleans it up
    let now_str = chrono::Utc::now().to_rfc3339();
    let tid: i64 = sqlx::query_scalar(
        "INSERT INTO monitored_traders (user_id, slot_no, exchange, unique_code, nick_name, is_active, poll_interval, created_at, updated_at, is_deleted) VALUES ('default', 1, 'hyperliquid', '0xabc123def4567890abc123def4567890abc123de', 'WhaleA', 1, 5, ?1, ?1, 0) RETURNING id",
    )
    .bind(&now_str)
    .fetch_one(&pool)
    .await
    .unwrap();

    let on_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/copytrade/targets/{tid}"))
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "enabled": true, "auto_enable_engine": true }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(on_resp.status(), StatusCode::OK);
    assert!(state.copytrade.is_trader_target("0xAbC123dEf4567890AbC123dEf4567890AbC123De"));

    let traders_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/traders")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let tj: Value =
        serde_json::from_slice(&traders_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(tj["data"]["items"][0]["is_copy_target"], true);

    let del_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/traders/{tid}"))
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::OK);
    assert!(!state.copytrade.is_trader_target("0xabc123def4567890abc123def4567890abc123de"));
    assert!(!state
        .config
        .snapshot()
        .binance_target_trader_codes
        .iter()
        .any(|c| c.eq_ignore_ascii_case("0xabc123def4567890abc123def4567890abc123de")));

    // 4. Hyperliquid parse_clearinghouse_positions emits top-level raw_data["pos"] -> ADD/REDUCE
    let hl_v1 = json!({
        "assetPositions": [{
            "position": {
                "coin": "BTC",
                "szi": "1.5",
                "entryPx": "90000",
                "unrealizedPnl": "100",
                "leverage": { "type": "cross", "value": 10 }
            }
        }]
    });
    let hl_v2 = json!({
        "assetPositions": [{
            "position": {
                "coin": "BTC",
                "szi": "2.5",
                "entryPx": "91000",
                "unrealizedPnl": "150",
                "leverage": { "type": "cross", "value": 10 }
            }
        }]
    });
    let p1 = okx_sentinel_backend::collectors::hyperliquid::parse_clearinghouse_positions(&hl_v1);
    let p2 = okx_sentinel_backend::collectors::hyperliquid::parse_clearinghouse_positions(&hl_v2);
    assert_eq!(p1[0].raw_data["pos"], "1.5");
    let mut prev = HashMap::new();
    prev.insert(
        p1[0].sub_pos_id.clone(),
        okx_sentinel_backend::models::TraderPosition {
            id: 1,
            trader_id: tid,
            sub_pos_id: p1[0].sub_pos_id.clone(),
            inst_id: p1[0].inst_id.clone(),
            pos_side: p1[0].pos_side.clone(),
            open_avg_px: p1[0].open_avg_px,
            open_time: p1[0].open_time,
            sub_pos_status: "open".to_string(),
            margin_mode: p1[0].margin_mode.clone(),
            leverage: p1[0].leverage,
            raw_data: p1[0].raw_data.clone(),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        },
    );
    let (evs, _) = ChangeDetector::detect_changes(tid, &prev, &p2);
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].event_type, "ADD");

    pool.close().await;
}

#[tokio::test]
async fn test_batch3_symbols_and_non_binance_close_route() {
    let tmp_dir = tempfile::tempdir().unwrap();
    let db_url = format!("sqlite://{}", tmp_dir.path().join("batch3.db").to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let state = AppState::build(pool.clone(), test_settings(&db_url));
    let app = build_router(state.clone());
    let admin_tok = login_bearer(&app, "test_password").await;

    // 1. Canonical cross-exchange symbol normalizer
    let aliases = okx_sentinel_backend::config_store::default_stock_token_aliases();
    assert_eq!(
        okx_sentinel_backend::services::symbols::to_okx_swap_inst("BTC-PERP"),
        "BTC-USDT-SWAP"
    );
    assert_eq!(
        okx_sentinel_backend::services::symbols::to_okx_swap_inst("SOL/USDT:USDT"),
        "SOL-USDT-SWAP"
    );
    assert_eq!(
        okx_sentinel_backend::services::symbols::to_okx_swap_inst("XAUUSD"),
        "XAU-USDT-SWAP"
    );
    assert_eq!(
        okx_sentinel_backend::services::symbols::to_binance_futures_symbol("kPEPE", &aliases),
        "1000PEPEUSDT"
    );

    // 2. Non-Binance venue (venue.okx_swap dry_run) handles OPEN + CLOSE without Binance listing
    for (id, body) in [
        ("venue.okx_swap", json!({ "enabled": true, "config": { "dry_run": true } })),
        ("venue.router", json!({ "enabled": true, "config": { "default_venue": "venue.okx_swap" } })),
    ] {
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/api/v1/plugins/{id}"))
                    .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
    }

    let now_str = chrono::Utc::now().to_rfc3339();
    let tid: i64 = sqlx::query_scalar(
        "INSERT INTO monitored_traders (user_id, slot_no, exchange, unique_code, nick_name, is_active, poll_interval, created_at, updated_at, is_deleted) VALUES ('default', 1, 'okx', 'TRADER_TEST_1', 'RouterTrader', 1, 5, ?1, ?1, 0) RETURNING id",
    )
    .bind(&now_str)
    .fetch_one(&pool)
    .await
    .unwrap();

    // Seed an open non-Binance copy position (UNLISTEDUSDT) and close it through execution_router
    sqlx::query(
        r#"
        INSERT INTO copy_trade_positions (
            user_id, trader_id, sub_pos_id, inst_id, binance_symbol, side,
            binance_qty, open_price, leverage, notional_usd, status,
            created_at, updated_at, is_deleted
        ) VALUES ('default', ?1, 'sub_unlisted_1', 'UNLISTED-USDT-SWAP', 'UNLISTEDUSDT', 'long', '10', '2.5', 5, '25', 'open', ?2, ?2, 0)
        "#,
    )
    .bind(tid)
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();

    let close_ev = okx_sentinel_backend::models::PositionEvent {
        id: 1,
        dedup_id: "batch3_close_unlisted_1".to_string(),
        trader_id: tid,
        sub_pos_id: "sub_unlisted_1".to_string(),
        event_type: "CLOSE".to_string(),
        inst_id: "UNLISTED-USDT-SWAP".to_string(),
        pos_side: "long".to_string(),
        trigger_price: Decimal::from_str("2.8").unwrap(),
        current_price: Some(Decimal::from_str("2.8").unwrap()),
        pos_size: Some(Decimal::from(10)),
        raw_data: None,
        notify_status: "SENT".to_string(),
        notify_error: None,
        sent_at: None,
        created_at: chrono::Utc::now(),
    };
    state
        .copytrade
        .process_event(&close_ev, "TRADER_TEST_1", "RouterTrader")
        .await;

    let pos_status: String = sqlx::query_scalar(
        "SELECT status FROM copy_trade_positions WHERE trader_id = ?1 AND sub_pos_id = 'sub_unlisted_1' LIMIT 1",
    )
    .bind(tid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(pos_status, "closed");

    let order_status: String = sqlx::query_scalar(
        "SELECT status FROM copy_trade_orders WHERE trader_id = ?1 AND sub_pos_id = 'sub_unlisted_1' AND action = 'CLOSE' LIMIT 1",
    )
    .bind(tid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(order_status, "FILLED");

    // 3. Disabling venue.router falls back to venue.binance_futures
    let disable_router = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/plugins/venue.router")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "enabled": false }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(disable_router.status(), StatusCode::OK);
    let resolved = state
        .execution_router
        .resolve_venue_id("UNLISTEDUSDT", "okx")
        .await;
    assert_eq!(resolved, "venue.binance_futures");

    pool.close().await;
}
