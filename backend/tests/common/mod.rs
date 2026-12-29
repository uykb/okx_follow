#![allow(dead_code, unused_imports)]

pub use std::{
    collections::{HashMap, HashSet},
    str::FromStr,
    sync::Arc,
};

pub use axum::{
    body::Body,
    http::{header, Request, StatusCode},
};
pub use chrono::Utc;
pub use futures::future::BoxFuture;
pub use http_body_util::BodyExt;
pub use okx_sentinel_backend::{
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
pub use rust_decimal::Decimal;
pub use serde_json::{json, Value};
pub use tokio::sync::Mutex;
pub use tower::ServiceExt;

#[derive(Default)]
pub struct FakeNotifier {
    pub html_messages: Mutex<Vec<String>>,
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

pub struct FakeBinance {
    pub prices: Mutex<HashMap<String, Decimal>>,
    pub max_leverages: HashMap<String, i64>,
    pub rules: HashMap<String, SymbolRules>,
    pub margin_calls: Mutex<Vec<(String, String)>>,
    pub leverage_calls: Mutex<Vec<(String, i64)>>,
    pub orders: Mutex<Vec<(String, String, Decimal, bool)>>,
    #[allow(clippy::type_complexity)]
    pub limit_orders: Mutex<Vec<(String, String, Decimal, Decimal, String)>>,
    pub order_states: Mutex<HashMap<String, Value>>,
    pub cancelled_orders: Mutex<Vec<String>>,
    pub live_positions: Mutex<HashMap<String, Decimal>>,
    pub user_trades: Mutex<Vec<Value>>,
    pub klines: Mutex<Vec<Value>>,
    pub next_fill_price: Mutex<Option<Decimal>>,
    pub fail_position_risk_remaining: Mutex<usize>,
    pub fail_market_order_remaining: Mutex<usize>,
    pub seq: Mutex<i64>,
}

impl FakeBinance {
    pub fn new() -> Self {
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

pub fn test_settings(db_path: &str) -> Settings {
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
    s.pairing_mode = false;
    s.binance_api_key = String::new();
    s.binance_secret_key = String::new();
    s.okx_api_key = String::new();
    s.okx_secret_key = String::new();
    s.okx_passphrase = String::new();
    s.okx_ws_auto_subscribe = false;
    s.master_encryption_key = Some(
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string(),
    );
    s
}

pub fn make_event(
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

pub async fn setup_trader_in_db(pool: &sqlx::SqlitePool) {
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        r#"
        INSERT OR IGNORE INTO users (id, display_name, role, status, created_at, updated_at)
        VALUES ('owner', 'Owner', 'owner', 'active', ?1, ?1)
        "#,
    )
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO monitored_traders (id, user_id, exchange, unique_code, nick_name, is_active, poll_interval, created_at, updated_at, is_deleted)
        VALUES (1, 'owner', 'okx', 'TRADER_TEST_1', 'YANGMING.C', 1, 3, ?1, ?1, 0)
        "#,
    )
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT OR IGNORE INTO trader_subscriptions (user_id, trader_id, slot_no, alias, alert_enabled, copy_enabled, is_active, created_at, updated_at)
        VALUES ('owner', 1, 1, 'YANGMING.C', 1, 0, 1, ?1, ?1)
        "#,
    )
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
}

pub struct TestDeviceKey {
    pkcs8: Vec<u8>,
    pub public_key_b64: String,
}

impl TestDeviceKey {
    pub fn generate() -> Self {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        use ring::{
            rand::SystemRandom,
            signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING},
        };
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
            .expect("generate p256 pkcs8");
        let kp = EcdsaKeyPair::from_pkcs8(
            &ECDSA_P256_SHA256_FIXED_SIGNING,
            pkcs8.as_ref(),
            &rng,
        )
        .expect("parse p256 pkcs8");
        let public_key_b64 = URL_SAFE_NO_PAD.encode(kp.public_key().as_ref());
        Self {
            pkcs8: pkcs8.as_ref().to_vec(),
            public_key_b64,
        }
    }

    pub fn sign(&self, challenge: &str) -> String {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        use ring::{
            rand::SystemRandom,
            signature::{EcdsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING},
        };
        let rng = SystemRandom::new();
        let kp = EcdsaKeyPair::from_pkcs8(
            &ECDSA_P256_SHA256_FIXED_SIGNING,
            &self.pkcs8,
            &rng,
        )
        .expect("parse p256 pkcs8");
        let msg = format!(
            "{}{challenge}",
            okx_sentinel_backend::config_store::CHALLENGE_MESSAGE_PREFIX
        );
        let sig = kp.sign(&rng, msg.as_bytes()).expect("sign challenge");
        URL_SAFE_NO_PAD.encode(sig.as_ref())
    }
}

pub async fn issue_auth_challenge(app: &axum::Router) -> String {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/challenge")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    body["data"]["challenge"].as_str().unwrap().to_string()
}

pub async fn bind_device_and_login(
    app: &axum::Router,
    state: &AppState,
) -> (String, TestDeviceKey) {
    use okx_sentinel_backend::config_store::{BootMode, PairingWindowState};
    let key = TestDeviceKey::generate();
    let code = okx_sentinel_backend::config_store::generate_pairing_code();
    state.config.open_pairing_window(PairingWindowState {
        code: code.clone(),
        opened_at: Utc::now(),
        expires_at: None,
        is_bootstrap: state.config.boot_mode() == BootMode::SetupRequired,
    });
    let challenge = issue_auth_challenge(app).await;
    let signature = key.sign(&challenge);
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/pair")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "pairing_code": code,
                        "public_key": key.public_key_b64,
                        "challenge": challenge,
                        "signature": signature,
                        "device_name": "Test Android",
                        "platform": "android",
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let token = body["data"]["token"].as_str().unwrap().to_string();
    (token, key)
}

pub async fn login_bearer_device(app: &axum::Router, state: &AppState) -> String {
    bind_device_and_login(app, state).await.0
}
