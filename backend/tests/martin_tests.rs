mod common;

use common::*;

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
