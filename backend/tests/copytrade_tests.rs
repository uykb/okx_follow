mod common;

use common::*;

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
    assert!(pos_closed.close_price.is_some(), "retry close must record close_price");
    assert!(pos_closed.realized_pnl.is_some(), "retry close must record realized_pnl");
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
async fn test_copy_rules_api_rbac_and_audit_log() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_path = tmp.path().to_str().unwrap().to_string();
    let settings = test_settings(&db_path);
    let pool = create_pool(&settings.database_url).await.unwrap();
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state.clone());

    let admin_tok = login_bearer_device(&app, &state).await;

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
async fn test_p1_risk_status_get_and_legacy_put_removed() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let settings = test_settings(&db_url);
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state.clone());

    let admin_tok = login_bearer_device(&app, &state).await;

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
async fn test_p1_outbox_dead_retry_and_dismiss() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let settings = test_settings(&db_url);
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state.clone());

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

    let admin_tok = login_bearer_device(&app, &state).await;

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
async fn test_phase2_per_trader_rules_multiplier_and_reverse_copy() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    setup_trader_in_db(&pool).await;
    let settings = test_settings(&db_url);
    let state = AppState::build(pool.clone(), settings.clone());
    let app = build_router(state.clone());
    let admin_tok = login_bearer_device(&app, &state).await;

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
    let admin_tok = login_bearer_device(&app, &state).await;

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

    // Enable OKX swap & Hyperliquid live venues (dry_run is rejected!) and router rules
    let rejected_dry_run = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/plugins/venue.okx_swap")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "enabled": true, "config": { "dry_run": true } }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rejected_dry_run.status(), StatusCode::BAD_REQUEST);

    for (id, body) in [
        (
            "venue.okx_swap",
            json!({ "enabled": true, "config": { "td_mode": "cross", "position_mode": "net" } }),
        ),
        (
            "venue.hyperliquid",
            json!({ "enabled": true, "config": { "margin_mode": "cross", "slippage_bps": 50 } }),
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

    // Without credentials, live execution through OKX Swap and Hyperliquid MUST fail closed (never simulate!)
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
                reference_price: Some(Decimal::from(50_000)),
                time_in_force: None,
                reduce_only: false,
                leverage: Some(5),
                client_order_id: Some("cid123".to_string()),
                source_exchange: "okx".to_string(),
            },
        )
        .await;
    assert!(!okx_exec.success);
    assert!(okx_exec.error.unwrap_or_default().contains("OKX API"));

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
                reference_price: Some(Decimal::from(25)),
                time_in_force: Some("GTC".to_string()),
                reduce_only: false,
                leverage: Some(3),
                client_order_id: Some("hlcid".to_string()),
                source_exchange: "hyperliquid".to_string(),
            },
        )
        .await;
    assert!(!hl_exec.success);
    assert!(hl_exec.error.unwrap_or_default().contains("Hyperliquid"));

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
async fn test_batch3_symbols_and_non_binance_close_route() {
    let tmp_dir = tempfile::tempdir().unwrap();
    let db_url = format!("sqlite://{}", tmp_dir.path().join("batch3.db").to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let state = AppState::build(pool.clone(), test_settings(&db_url));
    let app = build_router(state.clone());
    let admin_tok = login_bearer_device(&app, &state).await;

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

    // 2. Non-Binance venue (venue.okx_swap live against local HTTP stub) handles CLOSE with real position check & signed order
    let okx_calls: Arc<tokio::sync::Mutex<Vec<(String, Value)>>> =
        Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let okx_calls_cl = okx_calls.clone();
    let okx_stub = axum::Router::new()
        .route(
            "/api/v5/public/instruments",
            axum::routing::get(|| async {
                axum::Json(json!({
                    "code": "0",
                    "data": [{
                        "instId": "UNLISTED-USDT-SWAP",
                        "ctVal": "0.1",
                        "lotSz": "1",
                        "minSz": "1",
                        "tickSz": "0.01",
                        "lever": "50"
                    }]
                }))
            }),
        )
        .route(
            "/api/v5/account/positions",
            axum::routing::get(|| async {
                axum::Json(json!({
                    "code": "0",
                    "data": [{
                        "instId": "UNLISTED-USDT-SWAP",
                        "posSide": "net",
                        "pos": "100"
                    }]
                }))
            }),
        )
        .route(
            "/api/v5/trade/order",
            axum::routing::post(move |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| {
                let calls = okx_calls_cl.clone();
                async move {
                    let sign = headers.get("OK-ACCESS-SIGN").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                    calls.lock().await.push((sign, body));
                    axum::Json(json!({
                        "code": "0",
                        "data": [{ "ordId": "okx_ord_1", "clOrdId": "cl1", "sCode": "0", "sMsg": "" }]
                    }))
                }
            }),
        );
    let okx_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let okx_base = format!("http://{}", okx_listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(okx_listener, okx_stub).await;
    });

    let upd_okx = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/system/config")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "exchange_okx": {
                            "api_key": "okx_test_k",
                            "secret_key": "okx_test_s",
                            "passphrase": "okx_test_p",
                            "base_url": okx_base
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(upd_okx.status(), StatusCode::OK);

    for (id, body) in [
        ("venue.okx_swap", json!({ "enabled": true, "config": { "td_mode": "cross", "position_mode": "net" } })),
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
    {
        let recorded = okx_calls.lock().await;
        assert_eq!(recorded.len(), 1);
        assert!(!recorded[0].0.is_empty(), "OKX order must carry OK-ACCESS-SIGN");
        // 10 base coins / ctVal(0.1) = 100 contracts
        assert_eq!(recorded[0].1["sz"], "100");
        assert_eq!(recorded[0].1["reduceOnly"], true);
    }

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

async fn make_copy_service(
    pool: &sqlx::SqlitePool,
    settings: Settings,
    binance: Arc<FakeBinance>,
    okx: Arc<OKXExchangeAdapter>,
    okx_ws: Arc<OkxWsClient>,
) -> CopyTradeService {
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
    CopyTradeService::new(
        pool.clone(),
        settings,
        okx,
        okx_ws,
        binance,
        notifier,
        pending_service,
        symbol_locks,
        risk,
        outbox,
        Arc::new(CopyRuleEngine::new(pool.clone())),
        metrics,
    )
}

#[tokio::test]
async fn test_proportional_okx_uses_ct_val_and_fallbacks_cleanly() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    setup_trader_in_db(&pool).await;
    let mut settings = test_settings(&db_url);
    settings.copy_sizing_mode = "proportional".to_string();
    settings.copy_ratio = 0.02;
    settings.copy_below_min_action = "SKIP".to_string();

    let mut binance_inner = FakeBinance::new();
    binance_inner.prices.lock().await.insert("BTCUSDT".into(), Decimal::from(50_000));
    binance_inner.rules.insert(
        "BTCUSDT".into(),
        SymbolRules {
            min_qty: Decimal::from_str("0.001").unwrap(),
            step_size: Decimal::from_str("0.001").unwrap(),
            min_notional: Decimal::from(5),
            tick_size: Decimal::from_str("0.1").unwrap(),
        },
    );
    let binance = Arc::new(binance_inner);

    let okx = Arc::new(OKXExchangeAdapter::new(&settings));
    let mut ct_map = HashMap::new();
    ct_map.insert("BTC-USDT-SWAP".to_string(), Decimal::from_str("0.01").unwrap());
    okx.seed_swap_ct_val_cache(ct_map).await;
    let okx_ws = OkxWsClient::new("ws://127.0.0.1:0", false);
    okx_ws.seed_ticker("BTC-USDT-SWAP", Decimal::from(50_000), None).await;
    okx_ws.seed_ticker("ETH-USDT-SWAP", Decimal::from(2_000), None).await;

    let svc = make_copy_service(&pool, settings.clone(), binance.clone(), okx.clone(), okx_ws).await;

    // 1. ctVal=0.01, subPos=100, px=50000 => trader notional = 50000 U, ratio=0.02 => 1000 U => 0.02 BTC
    let ev_ct = make_event(
        "OPEN",
        "BTC-USDT-SWAP",
        "long",
        Decimal::from(50_000),
        "PROP_CT_1",
        Some(Decimal::from(100)),
        None,
    );
    svc.process_event(&ev_ct, "TRADER_TEST_1", "PropTrader").await;
    {
        let orders = binance.orders.lock().await;
        assert_eq!(orders.len(), 1);
        assert_eq!(orders[0].0, "BTCUSDT");
        assert_eq!(orders[0].2, Decimal::from_str("0.02").unwrap());
    }

    // 2. Missing ctVal for ETH-USDT-SWAP -> fallback to margin * lever (200 * 10 = 2000 U -> *0.02 = 40 U -> 0.02 ETH)
    let ev_fallback = make_event(
        "OPEN",
        "ETH-USDT-SWAP",
        "long",
        Decimal::from(2_000),
        "PROP_FB_1",
        Some(Decimal::from(5)),
        Some(json!({ "margin": "200", "lever": "10" })),
    );
    svc.process_event(&ev_fallback, "TRADER_TEST_1", "PropTrader").await;
    {
        let orders = binance.orders.lock().await;
        assert_eq!(orders.len(), 2);
        assert_eq!(orders[1].0, "ETHUSDT");
        assert_eq!(orders[1].2, Decimal::from_str("0.02").unwrap());
    }

    // 3. Missing ctVal AND missing margin/lever/notionalUsd -> Fail-Closed SKIPPED
    let ev_missing = make_event(
        "OPEN",
        "ETH-USDT-SWAP",
        "short",
        Decimal::from(2_000),
        "PROP_MISS_1",
        Some(Decimal::from(5)),
        Some(json!({})),
    );
    svc.process_event(&ev_missing, "TRADER_TEST_1", "PropTrader").await;
    assert_eq!(binance.orders.lock().await.len(), 2);
    let status: String = sqlx::query_scalar(
        "SELECT status FROM copy_trade_orders WHERE sub_pos_id = 'PROP_MISS_1' LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(status, "SKIPPED");

    pool.close().await;
}

#[tokio::test]
async fn test_proportional_binance_lead_open_and_add_delta() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let now_str = Utc::now().to_rfc3339();
    let tid: i64 = sqlx::query_scalar(
        "INSERT INTO monitored_traders (user_id, slot_no, exchange, unique_code, nick_name, is_active, poll_interval, created_at, updated_at, is_deleted) VALUES ('default', 1, 'binance_lead', 'BN_LEAD_1', 'BnLead', 1, 5, ?1, ?1, 0) RETURNING id",
    )
    .bind(&now_str)
    .fetch_one(&pool)
    .await
    .unwrap();

    let mut settings = test_settings(&db_url);
    settings.binance_target_trader_codes = vec!["BN_LEAD_1".to_string()];
    settings.copy_sizing_mode = "proportional".to_string();
    settings.copy_ratio = 0.05;
    settings.copy_below_min_action = "SKIP".to_string();

    let binance = Arc::new(FakeBinance::new());
    let okx = Arc::new(OKXExchangeAdapter::new(&settings));
    let okx_ws = OkxWsClient::new("ws://127.0.0.1:0", false);
    let svc = make_copy_service(&pool, settings, binance.clone(), okx, okx_ws).await;

    // OPEN: 2 ETH @ 2000 = 4000 U * 0.05 = 200 U => 0.1 ETH
    let mut open_ev = make_event(
        "OPEN",
        "ETHUSDT",
        "long",
        Decimal::from(2_000),
        "bn_ETHUSDT_long",
        Some(Decimal::from(2)),
        Some(json!({ "source": "binance_lead", "mode": "positions", "lever": "15" })),
    );
    open_ev.trader_id = tid;
    svc.process_event(&open_ev, "BN_LEAD_1", "BnLead").await;
    assert_eq!(binance.orders.lock().await[0].2, Decimal::from_str("0.1").unwrap());

    // ADD delta: prev=2, cur=3 => delta=1 ETH @ 2000 = 2000 U * 0.05 = 100 U => 0.05 ETH
    let mut add_ev = make_event(
        "ADD",
        "ETHUSDT",
        "long",
        Decimal::from(2_000),
        "bn_ETHUSDT_long",
        Some(Decimal::from(3)),
        Some(json!({
            "source": "binance_lead",
            "mode": "positions",
            "prev_size": "2",
            "cur_size": "3",
        })),
    );
    add_ev.trader_id = tid;
    svc.process_event(&add_ev, "BN_LEAD_1", "BnLead").await;
    assert_eq!(binance.orders.lock().await.len(), 2);
    assert_eq!(binance.orders.lock().await[1].2, Decimal::from_str("0.05").unwrap());

    pool.close().await;
}

#[tokio::test]
async fn test_fixed_notional_and_max_order_cap_and_below_min_action() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    setup_trader_in_db(&pool).await;
    let mut settings = test_settings(&db_url);
    settings.copy_sizing_mode = "fixed_notional".to_string();
    settings.copy_fixed_notional_usd = 500.0;
    settings.copy_max_order_notional_usd = Some(100.0);
    settings.copy_below_min_action = "SKIP".to_string();

    let binance = Arc::new(FakeBinance::new());
    let okx = Arc::new(OKXExchangeAdapter::new(&settings));
    let okx_ws = OkxWsClient::new("ws://127.0.0.1:0", false);
    okx_ws.seed_ticker("ETH-USDT-SWAP", Decimal::from(2_000), None).await;
    let svc = make_copy_service(&pool, settings.clone(), binance.clone(), okx.clone(), okx_ws).await;

    // 1. fixed 500U clamped by max_order_notional_usd=100U => 0.05 ETH @ 2000
    let ev_cap = make_event(
        "OPEN",
        "ETH-USDT-SWAP",
        "long",
        Decimal::from(2_000),
        "FIX_CAP_1",
        Some(Decimal::from(1)),
        None,
    );
    svc.process_event(&ev_cap, "TRADER_TEST_1", "FixedTrader").await;
    assert_eq!(binance.orders.lock().await[0].2, Decimal::from_str("0.05").unwrap());

    // 2. Override trader rule: fixed_notional=2U < min_notional(5U) with SKIP => skipped
    let rules = CopyRuleEngine::new(pool.clone());
    rules
        .upsert_trader_rule(okx_sentinel_backend::services::rules::TraderCopyRule {
            trader_id: 1,
            enabled: true,
            notional_multiplier: None,
            direction_filter: None,
            reverse_copy: false,
            take_profit_pct: None,
            stop_loss_pct: None,
            symbol_whitelist: vec![],
            symbol_blacklist: vec![],
            sizing_mode: Some("fixed_notional".to_string()),
            copy_ratio: None,
            fixed_notional_usd: Some(2.0),
            max_order_notional_usd: None,
            below_min_action: Some("SKIP".to_string()),
            leverage_mode: None,
            fixed_leverage: None,
            invest_amount_usd: None,
            trader_ref_equity_usd: None,
            smart_scale: None,
            trader_stop_loss_usd: None,
        })
        .await
        .unwrap();
    let ev_skip = make_event(
        "OPEN",
        "ETH-USDT-SWAP",
        "long",
        Decimal::from(2_000),
        "FIX_SKIP_1",
        Some(Decimal::from(1)),
        None,
    );
    svc.process_event(&ev_skip, "TRADER_TEST_1", "FixedTrader").await;
    assert_eq!(binance.orders.lock().await.len(), 1);

    // 3. Switch below_min_action to CLAMP_MIN => clamped up to min_notional (5U => 0.003 ETH @ 2000 = 6U)
    rules
        .upsert_trader_rule(okx_sentinel_backend::services::rules::TraderCopyRule {
            trader_id: 1,
            enabled: true,
            notional_multiplier: None,
            direction_filter: None,
            reverse_copy: false,
            take_profit_pct: None,
            stop_loss_pct: None,
            symbol_whitelist: vec![],
            symbol_blacklist: vec![],
            sizing_mode: Some("fixed_notional".to_string()),
            copy_ratio: None,
            fixed_notional_usd: Some(2.0),
            max_order_notional_usd: None,
            below_min_action: Some("CLAMP_MIN".to_string()),
            leverage_mode: None,
            fixed_leverage: None,
            invest_amount_usd: None,
            trader_ref_equity_usd: None,
            smart_scale: None,
            trader_stop_loss_usd: None,
        })
        .await
        .unwrap();
    let ev_clamp = make_event(
        "OPEN",
        "ETH-USDT-SWAP",
        "long",
        Decimal::from(2_000),
        "FIX_CLAMP_1",
        Some(Decimal::from(1)),
        None,
    );
    svc.process_event(&ev_clamp, "TRADER_TEST_1", "FixedTrader").await;
    assert_eq!(binance.orders.lock().await.len(), 2);
    assert!(binance.orders.lock().await[1].2 * Decimal::from(2_000) >= Decimal::from(5));

    pool.close().await;
}

#[tokio::test]
async fn test_leverage_modes_follow_trader_shadow_ignored_and_fixed() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    setup_trader_in_db(&pool).await;
    let mut settings = test_settings(&db_url);
    settings.copy_leverage_mode = "FOLLOW_TRADER".to_string();
    settings.binance_symbol_leverage_caps.insert("ETHUSDT".to_string(), 15);

    let binance = Arc::new(FakeBinance::new());
    let okx = Arc::new(OKXExchangeAdapter::new(&settings));
    let okx_ws = OkxWsClient::new("ws://127.0.0.1:0", false);
    okx_ws.seed_ticker("ETH-USDT-SWAP", Decimal::from(2_000), None).await;
    let svc = make_copy_service(&pool, settings.clone(), binance.clone(), okx, okx_ws).await;

    // 1. FOLLOW_TRADER with trader_leverage=7 (< cap 15) => 7x
    let ev_follow = make_event(
        "OPEN",
        "ETH-USDT-SWAP",
        "long",
        Decimal::from(2_000),
        "LEV_FOL_1",
        Some(Decimal::from(1)),
        Some(json!({ "trader_leverage": "7" })),
    );
    svc.process_event(&ev_follow, "TRADER_TEST_1", "LevTrader").await;
    assert_eq!(binance.leverage_calls.lock().await[0].1, 7);

    // Close tracked open position so next open triggers fresh leverage call
    sqlx::query("UPDATE copy_trade_positions SET status = 'closed'").execute(&pool).await.unwrap();

    // 2. FOLLOW_TRADER with shadow_ledger mode ignores default 1x -> falls back to cap (15x)
    let ev_shadow = make_event(
        "OPEN",
        "ETH-USDT-SWAP",
        "long",
        Decimal::from(2_000),
        "LEV_SHD_1",
        Some(Decimal::from(1)),
        Some(json!({ "mode": "shadow_ledger", "trader_leverage": "1", "leverage": "1" })),
    );
    svc.process_event(&ev_shadow, "TRADER_TEST_1", "LevTrader").await;
    assert_eq!(binance.leverage_calls.lock().await[1].1, 15);

    sqlx::query("UPDATE copy_trade_positions SET status = 'closed'").execute(&pool).await.unwrap();

    // 3. FIXED override (5x)
    CopyRuleEngine::new(pool.clone())
        .upsert_trader_rule(okx_sentinel_backend::services::rules::TraderCopyRule {
            trader_id: 1,
            enabled: true,
            notional_multiplier: None,
            direction_filter: None,
            reverse_copy: false,
            take_profit_pct: None,
            stop_loss_pct: None,
            symbol_whitelist: vec![],
            symbol_blacklist: vec![],
            sizing_mode: None,
            copy_ratio: None,
            fixed_notional_usd: None,
            max_order_notional_usd: None,
            below_min_action: None,
            leverage_mode: Some("FIXED".to_string()),
            fixed_leverage: Some(5),
            invest_amount_usd: None,
            trader_ref_equity_usd: None,
            smart_scale: None,
            trader_stop_loss_usd: None,
        })
        .await
        .unwrap();
    let ev_fixed = make_event(
        "OPEN",
        "ETH-USDT-SWAP",
        "long",
        Decimal::from(2_000),
        "LEV_FIX_1",
        Some(Decimal::from(1)),
        Some(json!({ "trader_leverage": "12" })),
    );
    svc.process_event(&ev_fixed, "TRADER_TEST_1", "LevTrader").await;
    assert_eq!(binance.leverage_calls.lock().await[2].1, 5);

    pool.close().await;
}

#[tokio::test]
async fn test_non_binance_venue_reduce_uses_exact_ratio_and_fail_closes() {
    let okx_order_sz: Arc<tokio::sync::Mutex<Vec<String>>> =
        Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let okx_order_sz_cl = okx_order_sz.clone();
    let okx_stub = axum::Router::new()
        .route(
            "/api/v5/public/instruments",
            axum::routing::get(|| async {
                axum::Json(json!({
                    "code": "0",
                    "data": [{
                        "instId": "UNLISTED-USDT-SWAP",
                        "ctVal": "0.1",
                        "lotSz": "1",
                        "minSz": "1",
                        "tickSz": "0.01",
                        "lever": "50"
                    }]
                }))
            }),
        )
        .route(
            "/api/v5/account/positions",
            axum::routing::get(|| async {
                axum::Json(json!({
                    "code": "0",
                    "data": [{
                        "instId": "UNLISTED-USDT-SWAP",
                        "posSide": "net",
                        "pos": "100"
                    }]
                }))
            }),
        )
        .route(
            "/api/v5/trade/order",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let captured = okx_order_sz_cl.clone();
                async move {
                    captured.lock().await.push(body["sz"].as_str().unwrap_or("").to_string());
                    axum::Json(json!({
                        "code": "0",
                        "data": [{ "ordId": "okx_red_1", "clOrdId": "cl2", "sCode": "0", "sMsg": "" }]
                    }))
                }
            }),
        );
    let okx_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let okx_base = format!("http://{}", okx_listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(okx_listener, okx_stub).await;
    });

    let tmp_dir = tempfile::tempdir().unwrap();
    let db_url = format!("sqlite://{}", tmp_dir.path().join("nb_reduce.db").to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let mut settings = test_settings(&db_url);
    settings.okx_api_key = "okx_k".to_string();
    settings.okx_secret_key = "okx_s".to_string();
    settings.okx_passphrase = "okx_p".to_string();
    settings.okx_base_url = okx_base;
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state.clone());
    let admin_tok = login_bearer_device(&app, &state).await;

    for (id, body) in [
        ("venue.okx_swap", json!({ "enabled": true, "config": { "td_mode": "cross", "position_mode": "net" } })),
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

    sqlx::query(
        r#"
        INSERT INTO copy_trade_positions (
            user_id, trader_id, sub_pos_id, inst_id, binance_symbol, side,
            binance_qty, open_price, leverage, notional_usd, status,
            created_at, updated_at, is_deleted
        ) VALUES ('default', ?1, 'sub_nb_red_1', 'UNLISTED-USDT-SWAP', 'UNLISTEDUSDT', 'long', '10', '2.5', 5, '25', 'open', ?2, ?2, 0)
        "#,
    )
    .bind(tid)
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();

    // 1. Missing prev_size/cur_size -> SKIPPED (not hardcoded 50%!)
    let bad_reduce = okx_sentinel_backend::models::PositionEvent {
        id: 1,
        dedup_id: "nb_reduce_missing".to_string(),
        trader_id: tid,
        sub_pos_id: "sub_nb_red_1".to_string(),
        event_type: "REDUCE".to_string(),
        inst_id: "UNLISTED-USDT-SWAP".to_string(),
        pos_side: "long".to_string(),
        trigger_price: Decimal::from_str("2.8").unwrap(),
        current_price: Some(Decimal::from_str("2.8").unwrap()),
        pos_size: None,
        raw_data: Some(json!({})),
        notify_status: "SENT".to_string(),
        notify_error: None,
        sent_at: None,
        created_at: chrono::Utc::now(),
    };
    state.copytrade.process_event(&bad_reduce, "TRADER_TEST_1", "RouterTrader").await;
    let qty_after_skip: String = sqlx::query_scalar(
        "SELECT CAST(binance_qty AS TEXT) FROM copy_trade_positions WHERE sub_pos_id = 'sub_nb_red_1'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(Decimal::from_str(&qty_after_skip).unwrap(), Decimal::from(10));

    // 2. prev_size=10, cur_size=7 => reduce 30% => close 3, remain 7
    let exact_reduce = okx_sentinel_backend::models::PositionEvent {
        id: 2,
        dedup_id: "nb_reduce_exact".to_string(),
        trader_id: tid,
        sub_pos_id: "sub_nb_red_1".to_string(),
        event_type: "REDUCE".to_string(),
        inst_id: "UNLISTED-USDT-SWAP".to_string(),
        pos_side: "long".to_string(),
        trigger_price: Decimal::from_str("2.8").unwrap(),
        current_price: Some(Decimal::from_str("2.8").unwrap()),
        pos_size: Some(Decimal::from(7)),
        raw_data: Some(json!({ "prev_size": "10", "cur_size": "7" })),
        notify_status: "SENT".to_string(),
        notify_error: None,
        sent_at: None,
        created_at: chrono::Utc::now(),
    };
    state.copytrade.process_event(&exact_reduce, "TRADER_TEST_1", "RouterTrader").await;
    let qty_after_exact: String = sqlx::query_scalar(
        "SELECT CAST(binance_qty AS TEXT) FROM copy_trade_positions WHERE sub_pos_id = 'sub_nb_red_1'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(Decimal::from_str(&qty_after_exact).unwrap(), Decimal::from(7));
    assert_eq!(*okx_order_sz.lock().await, vec!["30".to_string()]);
    let partial_pnl: Option<String> = sqlx::query_scalar(
        "SELECT CAST(realized_pnl AS TEXT) FROM copy_trade_positions WHERE sub_pos_id = 'sub_nb_red_1'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(partial_pnl.is_some(), "expected non-binance partial reduce to record realized_pnl");

    pool.close().await;
}

#[tokio::test]
async fn test_hyperliquid_live_venue_signs_leverage_and_order_wire_format() {
    use okx_sentinel_backend::services::execution_router::{ExecutionRequest, VENUE_HYPERLIQUID};

    const TEST_PK: &str = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
    let ex_calls: Arc<tokio::sync::Mutex<Vec<Value>>> =
        Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let ex_calls_cl = ex_calls.clone();

    let hl_stub = axum::Router::new()
        .route(
            "/info",
            axum::routing::post(|axum::Json(body): axum::Json<Value>| async move {
                match body["type"].as_str().unwrap_or("") {
                    "meta" => axum::Json(json!({
                        "universe": [{ "name": "HYPE", "szDecimals": 2, "maxLeverage": 10 }]
                    })),
                    "allMids" => axum::Json(json!({ "HYPE": "25.0" })),
                    _ => axum::Json(json!({})),
                }
            }),
        )
        .route(
            "/exchange",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let calls = ex_calls_cl.clone();
                async move {
                    let is_lev = body["action"]["type"] == "updateLeverage";
                    calls.lock().await.push(body);
                    if is_lev {
                        axum::Json(json!({ "status": "ok", "response": { "type": "default" } }))
                    } else {
                        axum::Json(json!({
                            "status": "ok",
                            "response": {
                                "type": "order",
                                "data": {
                                    "statuses": [{
                                        "filled": { "totalSz": "1.23", "avgPx": "25.1", "oid": 99001 }
                                    }]
                                }
                            }
                        }))
                    }
                }
            }),
        );
    let hl_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hl_base = format!("http://{}", hl_listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(hl_listener, hl_stub).await;
    });

    let tmp_dir = tempfile::tempdir().unwrap();
    let db_url = format!("sqlite://{}", tmp_dir.path().join("hl_live.db").to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let mut settings = test_settings(&db_url);
    settings.hyperliquid_private_key = TEST_PK.to_string();
    settings.hyperliquid_info_url = format!("{hl_base}/info");
    settings.hyperliquid_exchange_url = format!("{hl_base}/exchange");
    let state = AppState::build(pool.clone(), settings);

    let res = state
        .execution_router
        .execute(
            VENUE_HYPERLIQUID,
            &ExecutionRequest {
                symbol: "HYPEUSDT".to_string(),
                inst_id: "HYPE-USDT-SWAP".to_string(),
                order_side: "BUY".to_string(),
                pos_side: "long".to_string(),
                quantity: Decimal::from_str("1.239").unwrap(),
                price: None,
                reference_price: Some(Decimal::from(25)),
                time_in_force: None,
                reduce_only: false,
                leverage: Some(15), // clamped to maxLeverage=10
                client_order_id: Some("hl_live_seed_1".to_string()),
                source_exchange: "hyperliquid".to_string(),
            },
        )
        .await;
    assert!(res.success, "expected success, got {:?}", res.error);
    assert_eq!(res.data["orderId"], "99001");
    assert_eq!(res.data["avgPrice"], "25.1");
    assert_eq!(res.data["executedQty"], "1.23");

    let calls = ex_calls.lock().await;
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["action"]["type"], "updateLeverage");
    assert_eq!(calls[0]["action"]["leverage"], 10);
    assert!(calls[0]["signature"]["r"].as_str().unwrap_or("").starts_with("0x"));
    assert_eq!(calls[1]["action"]["type"], "order");
    assert_eq!(calls[1]["action"]["orders"][0]["a"], 0);
    assert_eq!(calls[1]["action"]["orders"][0]["b"], true);
    assert_eq!(calls[1]["action"]["orders"][0]["s"], "1.23");
    assert_eq!(calls[1]["action"]["orders"][0]["t"]["limit"]["tif"], "Ioc");
    assert!(calls[1]["vaultAddress"].is_null());

    pool.close().await;
}

#[tokio::test]
async fn test_smart_ratio_binance_lead_open_and_add_with_live_equity() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let now_str = Utc::now().to_rfc3339();
    let tid: i64 = sqlx::query_scalar(
        "INSERT INTO monitored_traders (user_id, slot_no, exchange, unique_code, nick_name, is_active, poll_interval, created_at, updated_at, is_deleted) VALUES ('default', 1, 'binance_lead', '4000000000000001234', 'SmartBn', 1, 5, ?1, ?1, 0) RETURNING id",
    )
    .bind(&now_str)
    .fetch_one(&pool)
    .await
    .unwrap();

    let mut settings = test_settings(&db_url);
    settings.binance_target_trader_codes = vec!["4000000000000001234".to_string()];
    settings.copy_sizing_mode = "smart_ratio".to_string();
    settings.copy_invest_amount_usd = 1000.0;
    settings.copy_smart_scale = 1.0;
    settings.copy_below_min_action = "SKIP".to_string();
    settings.copy_leverage_mode = "FOLLOW_TRADER".to_string();

    let binance = Arc::new(FakeBinance::new());
    let okx = Arc::new(OKXExchangeAdapter::new(&settings));
    let okx_ws = OkxWsClient::new("ws://127.0.0.1:0", false);
    let plugins = okx_sentinel_backend::plugins::PluginRegistry::new(pool.clone());
    let bn_lead = Arc::new(okx_sentinel_backend::collectors::binance_lead::BinanceLeadAdapter::new(
        pool.clone(),
        plugins.clone(),
    ));
    let hl = Arc::new(okx_sentinel_backend::collectors::hyperliquid::HyperliquidAdapter::new(
        plugins,
    ));
    // Trader marginBalance = 20,000 U (ignore AUM)
    bn_lead
        .seed_equity_cache("4000000000000001234", Decimal::from(20_000))
        .await;

    let svc = make_copy_service(&pool, settings, binance.clone(), okx, okx_ws)
        .await
        .with_signal_sources(hl, bn_lead);

    // OPEN: 2 ETH @ 2000 = 4000 U / 20000 U = 20% => 1000 * 0.2 = 200 U => 0.1 ETH @ 2000, lev=8
    let mut open_ev = make_event(
        "OPEN",
        "ETHUSDT",
        "long",
        Decimal::from(2_000),
        "bn_ETHUSDT_long",
        Some(Decimal::from(2)),
        Some(json!({ "source": "binance_lead", "mode": "positions", "trader_leverage": "8" })),
    );
    open_ev.trader_id = tid;
    svc.process_event(&open_ev, "4000000000000001234", "SmartBn").await;
    assert_eq!(binance.orders.lock().await[0].2, Decimal::from_str("0.1").unwrap());
    assert_eq!(binance.leverage_calls.lock().await[0].1, 8);

    // ADD delta: prev=2, cur=3 => delta 1 ETH @ 2000 = 2000 U / 20000 U = 10% => 100 U => 0.05 ETH
    let mut add_ev = make_event(
        "ADD",
        "ETHUSDT",
        "long",
        Decimal::from(2_000),
        "bn_ETHUSDT_long",
        Some(Decimal::from(3)),
        Some(json!({
            "source": "binance_lead",
            "mode": "positions",
            "prev_size": "2",
            "cur_size": "3"
        })),
    );
    add_ev.trader_id = tid;
    svc.process_event(&add_ev, "4000000000000001234", "SmartBn").await;
    assert_eq!(binance.orders.lock().await.len(), 2);
    assert_eq!(binance.orders.lock().await[1].2, Decimal::from_str("0.05").unwrap());

    pool.close().await;
}

#[tokio::test]
async fn test_smart_ratio_hyperliquid_scale_and_okx_fail_closed_without_ref_equity() {
    const HL_ADDR: &str = "0x70997970c51812dc3a010c7d01b50e0d17dc79c8";
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let now_str = Utc::now().to_rfc3339();
    let hl_tid: i64 = sqlx::query_scalar(
        "INSERT INTO monitored_traders (user_id, slot_no, exchange, unique_code, nick_name, is_active, poll_interval, created_at, updated_at, is_deleted) VALUES ('default', 1, 'hyperliquid', ?1, 'SmartHl', 1, 5, ?2, ?2, 0) RETURNING id",
    )
    .bind(HL_ADDR)
    .bind(&now_str)
    .fetch_one(&pool)
    .await
    .unwrap();
    let okx_tid: i64 = sqlx::query_scalar(
        "INSERT INTO monitored_traders (user_id, slot_no, exchange, unique_code, nick_name, is_active, poll_interval, created_at, updated_at, is_deleted) VALUES ('default', 2, 'okx', 'OKX_SMART_1', 'SmartOkx', 1, 5, ?1, ?1, 0) RETURNING id",
    )
    .bind(&now_str)
    .fetch_one(&pool)
    .await
    .unwrap();

    let mut settings = test_settings(&db_url);
    settings.binance_target_trader_codes = vec![HL_ADDR.to_string(), "OKX_SMART_1".to_string()];
    settings.copy_sizing_mode = "smart_ratio".to_string();
    settings.copy_invest_amount_usd = 500.0;
    settings.copy_smart_scale = 2.0;
    settings.copy_below_min_action = "SKIP".to_string();

    let binance = Arc::new(FakeBinance::new());
    let okx = Arc::new(OKXExchangeAdapter::new(&settings));
    let mut ct_map = HashMap::new();
    ct_map.insert("ETH-USDT-SWAP".to_string(), Decimal::from_str("0.1").unwrap());
    okx.seed_swap_ct_val_cache(ct_map).await;
    let okx_ws = OkxWsClient::new("ws://127.0.0.1:0", false);
    okx_ws.seed_ticker("ETH-USDT-SWAP", Decimal::from(2_000), None).await;

    let plugins = okx_sentinel_backend::plugins::PluginRegistry::new(pool.clone());
    let bn_lead = Arc::new(okx_sentinel_backend::collectors::binance_lead::BinanceLeadAdapter::new(
        pool.clone(),
        plugins.clone(),
    ));
    let hl = Arc::new(okx_sentinel_backend::collectors::hyperliquid::HyperliquidAdapter::new(
        plugins,
    ));
    hl.seed_equity_cache(HL_ADDR, Decimal::from(10_000)).await;

    let svc = make_copy_service(&pool, settings, binance.clone(), okx, okx_ws)
        .await
        .with_signal_sources(hl, bn_lead);

    // 1. HL trader opens 1 ETH @ 2000 = 2000 U / 10000 U = 20% => 500 * 0.2 * scale(2) = 200 U => 0.1 ETH
    let mut hl_ev = make_event(
        "OPEN",
        "ETH-USDT-SWAP",
        "long",
        Decimal::from(2_000),
        "hl_ETH_long",
        Some(Decimal::from(1)),
        Some(json!({ "trader_leverage": "6" })),
    );
    hl_ev.trader_id = hl_tid;
    svc.process_event(&hl_ev, HL_ADDR, "SmartHl").await;
    assert_eq!(binance.orders.lock().await.len(), 1);
    assert_eq!(binance.orders.lock().await[0].2, Decimal::from_str("0.1").unwrap());

    // 2. OKX trader with smart_ratio and NO trader_ref_equity_usd -> Fail-Closed SKIPPED
    let mut okx_ev_skip = make_event(
        "OPEN",
        "ETH-USDT-SWAP",
        "short",
        Decimal::from(2_000),
        "okx_smart_skip",
        Some(Decimal::from(10)), // 10 * ctVal(0.1) * 2000 = 2000 U
        None,
    );
    okx_ev_skip.trader_id = okx_tid;
    svc.process_event(&okx_ev_skip, "OKX_SMART_1", "SmartOkx").await;
    assert_eq!(binance.orders.lock().await.len(), 1);
    let skip_status: String = sqlx::query_scalar(
        "SELECT status FROM copy_trade_orders WHERE sub_pos_id = 'okx_smart_skip' LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(skip_status, "SKIPPED");

    // 3. Set manual trader_ref_equity_usd = 20000 => 2000/20000 = 10% => 500 * 0.1 * scale(2) = 100 U => 0.05 ETH
    CopyRuleEngine::new(pool.clone())
        .upsert_trader_rule(okx_sentinel_backend::services::rules::TraderCopyRule {
            trader_id: okx_tid,
            enabled: true,
            notional_multiplier: None,
            direction_filter: None,
            reverse_copy: false,
            take_profit_pct: None,
            stop_loss_pct: None,
            symbol_whitelist: vec![],
            symbol_blacklist: vec![],
            sizing_mode: Some("smart_ratio".to_string()),
            copy_ratio: None,
            fixed_notional_usd: None,
            max_order_notional_usd: None,
            below_min_action: Some("SKIP".to_string()),
            leverage_mode: None,
            fixed_leverage: None,
            invest_amount_usd: Some(500.0),
            trader_ref_equity_usd: Some(20_000.0),
            smart_scale: Some(2.0),
            trader_stop_loss_usd: None,
        })
        .await
        .unwrap();
    let mut okx_ev_ok = make_event(
        "OPEN",
        "ETH-USDT-SWAP",
        "short",
        Decimal::from(2_000),
        "okx_smart_ok",
        Some(Decimal::from(10)),
        None,
    );
    okx_ev_ok.trader_id = okx_tid;
    svc.process_event(&okx_ev_ok, "OKX_SMART_1", "SmartOkx").await;
    assert_eq!(binance.orders.lock().await.len(), 2);
    assert_eq!(binance.orders.lock().await[1].2, Decimal::from_str("0.05").unwrap());

    pool.close().await;
}

#[tokio::test]
async fn test_trader_smart_stop_loss_closes_positions_and_disables_copy() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    setup_trader_in_db(&pool).await;

    let mut settings = test_settings(&db_url);
    settings.binance_target_trader_codes = vec!["TRADER_TEST_1".to_string()];

    let binance = Arc::new(FakeBinance::new());
    binance
        .live_positions
        .lock()
        .await
        .insert("ETHUSDT".into(), Decimal::from_str("0.5").unwrap());
    let okx = Arc::new(OKXExchangeAdapter::new(&settings));
    let okx_ws = OkxWsClient::new("ws://127.0.0.1:0", false);
    // Opened long 0.5 ETH @ 2000; live price dropped to 1800 => unrealized loss = 100 U >= SL 80 U
    okx_ws.seed_ticker("ETH-USDT-SWAP", Decimal::from(1_800), None).await;
    let svc = make_copy_service(&pool, settings, binance.clone(), okx, okx_ws).await;

    CopyRuleEngine::new(pool.clone())
        .upsert_trader_rule(okx_sentinel_backend::services::rules::TraderCopyRule {
            trader_id: 1,
            enabled: true,
            notional_multiplier: None,
            direction_filter: None,
            reverse_copy: false,
            take_profit_pct: None,
            stop_loss_pct: None,
            symbol_whitelist: vec![],
            symbol_blacklist: vec![],
            sizing_mode: Some("smart_ratio".to_string()),
            copy_ratio: None,
            fixed_notional_usd: None,
            max_order_notional_usd: None,
            below_min_action: None,
            leverage_mode: None,
            fixed_leverage: None,
            invest_amount_usd: Some(500.0),
            trader_ref_equity_usd: None,
            smart_scale: None,
            trader_stop_loss_usd: Some(80.0),
        })
        .await
        .unwrap();

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        r#"
        INSERT INTO copy_trade_positions (
            user_id, trader_id, sub_pos_id, inst_id, binance_symbol,
            side, binance_qty, open_price, leverage, notional_usd,
            status, is_reversed, created_at, updated_at, is_deleted
        ) VALUES (
            'owner', 1, 'SUB_SMART_SL_1', 'ETH-USDT-SWAP', 'ETHUSDT',
            'long', '0.5', '2000', 10, '1000',
            'open', 0, ?1, ?1, 0
        )
        "#,
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT OR REPLACE INTO trader_subscriptions (user_id, trader_id, slot_no, copy_enabled, is_active, created_at, updated_at) VALUES ('owner', 1, 1, 1, 1, ?1, ?1)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let triggered = svc.check_trader_smart_stop_losses().await;
    assert_eq!(triggered, 1);

    let pos_status: String = sqlx::query_scalar(
        "SELECT status FROM copy_trade_positions WHERE sub_pos_id = 'SUB_SMART_SL_1'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(pos_status, "closed");

    let ord_action: String = sqlx::query_scalar(
        "SELECT action FROM copy_trade_orders WHERE sub_pos_id = 'SUB_SMART_SL_1' LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(ord_action, "SMART_SL");

    let copy_enabled: i64 = sqlx::query_scalar(
        "SELECT copy_enabled FROM trader_subscriptions WHERE user_id = 'owner' AND trader_id = 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(copy_enabled, 0);

    pool.close().await;
}

#[tokio::test]
async fn test_already_flat_binance_close_backfills_pnl_from_user_trades() {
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
        Arc::new(MetricsRegistry::new()),
    );

    let opened_at = Utc::now() - chrono::Duration::seconds(30);
    let closed_ms = (Utc::now() - chrono::Duration::seconds(2)).timestamp_millis();
    sqlx::query(
        r#"
        INSERT INTO copy_trade_positions (
            user_id, trader_id, sub_pos_id, inst_id, binance_symbol,
            side, binance_qty, open_price, leverage, notional_usd,
            status, created_at, updated_at, is_deleted
        ) VALUES (
            'owner', 1, 'SUB_FLAT_BACKFILL', 'ETH-USDT-SWAP', 'ETHUSDT',
            'short', '0.76', '65.585', 50, '49.8446',
            'open', ?1, ?1, 0
        )
        "#,
    )
    .bind(opened_at.to_rfc3339())
    .execute(&pool)
    .await
    .unwrap();

    // Live position on Binance is already empty (e.g. closed manually or by exchange TP/SL)
    binance.user_trades.lock().await.push(json!({
        "side": "BUY",
        "price": "62.00",
        "qty": "0.76",
        "realizedPnl": "2.7246",
        "time": closed_ms,
    }));

    let close_ev = make_event(
        "CLOSE",
        "ETH-USDT-SWAP",
        "short",
        Decimal::from_str("62.00").unwrap(),
        "SUB_FLAT_BACKFILL",
        Some(Decimal::ZERO),
        None,
    );
    svc.process_event(&close_ev, "TRADER_TEST_1", "YANGMING.C")
        .await;

    let row = sqlx::query(
        "SELECT status, CAST(close_price AS TEXT) AS cp, CAST(realized_pnl AS TEXT) AS pnl, closed_at FROM copy_trade_positions WHERE sub_pos_id = 'SUB_FLAT_BACKFILL'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    use sqlx::Row;
    let status: String = row.get("status");
    let cp: Option<String> = row.get("cp");
    let pnl: Option<String> = row.get("pnl");
    let closed_at: Option<String> = row.get("closed_at");
    assert_eq!(status, "closed");
    assert_eq!(Decimal::from_str(cp.as_deref().unwrap()).unwrap(), Decimal::from(62));
    assert_eq!(
        Decimal::from_str(pnl.as_deref().unwrap()).unwrap(),
        Decimal::from_str("2.7246").unwrap()
    );
    assert!(closed_at.is_some());

    pool.close().await;
}

#[tokio::test]
async fn test_outbox_unknown_filled_close_and_flat_mstr_backfill_exact_pnl() {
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
        notifier,
        symbol_locks,
    ));

    // Case 1: Exact MSTRUSDT numbers (short 0.76 @ 65.585 -> close BUY @ 63.23 = +1.7898 USDT)
    // inferred cleanly from userTrades even when realizedPnl field is omitted.
    let opened_at = Utc::now() - chrono::Duration::seconds(60);
    let closed_ms = (Utc::now() - chrono::Duration::seconds(2)).timestamp_millis();
    sqlx::query(
        r#"
        INSERT INTO copy_trade_positions (
            user_id, trader_id, sub_pos_id, inst_id, binance_symbol,
            side, binance_qty, open_price, leverage, notional_usd,
            status, created_at, updated_at, is_deleted
        ) VALUES (
            'owner', 1, 'SUB_MSTR_EXACT', 'MSTR-USDT-SWAP', 'MSTRUSDT',
            'short', '0.76', '65.585', 50, '49.8446',
            'open', ?1, ?1, 0
        )
        "#,
    )
    .bind(opened_at.to_rfc3339())
    .execute(&pool)
    .await
    .unwrap();

    let mstr_pos = row_to_copy_position(
        &sqlx::query("SELECT * FROM copy_trade_positions WHERE sub_pos_id = 'SUB_MSTR_EXACT'")
            .fetch_one(&pool)
            .await
            .unwrap(),
    );
    let trades = vec![json!({
        "side": "BUY",
        "price": "63.23",
        "qty": "0.76",
        "time": closed_ms,
    })];
    let (cp, pnl, cat) =
        CopyTradeService::infer_closed_pnl_from_binance_trades(&mstr_pos, &trades).unwrap();
    assert_eq!(cp, Decimal::from_str("63.23").unwrap());
    assert_eq!(pnl, Decimal::from_str("1.7898").unwrap());
    assert!(cat.is_some());

    // close_flat_binance_positions_with_trades writes close_price, realized_pnl & closed_at
    *binance.user_trades.lock().await = trades;
    let now_str = Utc::now().to_rfc3339();
    CopyTradeService::close_flat_binance_positions_with_trades(
        &pool,
        binance.as_ref(),
        &[mstr_pos],
        "MSTRUSDT",
        &now_str,
    )
    .await;
    let mstr_after = row_to_copy_position(
        &sqlx::query("SELECT * FROM copy_trade_positions WHERE sub_pos_id = 'SUB_MSTR_EXACT'")
            .fetch_one(&pool)
            .await
            .unwrap(),
    );
    assert_eq!(mstr_after.status, "closed");
    assert_eq!(mstr_after.close_price, Some(Decimal::from_str("63.23").unwrap()));
    assert_eq!(mstr_after.realized_pnl, Some(Decimal::from_str("1.7898").unwrap()));
    assert!(mstr_after.closed_at.is_some());

    // Case 2: QUERY_UNKNOWN_ORDER resolving to FILLED closes copy_trade_positions with fill PnL
    let filled_cid = "okx_c_unk_filled_1";
    sqlx::query(
        r#"
        INSERT INTO copy_trade_positions (
            user_id, trader_id, sub_pos_id, inst_id, binance_symbol,
            side, binance_qty, open_price, leverage, notional_usd,
            status, created_at, updated_at, is_deleted
        ) VALUES (
            'owner', 1, 'SUB_UNK_FILLED', 'MSTR-USDT-SWAP', 'MSTRUSDT',
            'short', '0.76', '65.585', 50, '49.8446',
            'open', ?1, ?1, 0
        )
        "#,
    )
    .bind(opened_at.to_rfc3339())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO copy_trade_orders (user_id, trader_id, sub_pos_id, action, binance_symbol, client_order_id, side, quantity, status, created_at, updated_at, is_deleted) VALUES ('owner', 1, 'SUB_UNK_FILLED', 'CLOSE', 'MSTRUSDT', ?1, 'BUY', '0.76', 'UNKNOWN', ?2, ?2, 0)",
    )
    .bind(filled_cid)
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();

    binance.order_states.lock().await.insert(
        filled_cid.to_string(),
        json!({
            "orderId": "998877",
            "clientOrderId": filled_cid,
            "symbol": "MSTRUSDT",
            "side": "BUY",
            "status": "FILLED",
            "executedQty": "0.76",
            "avgPrice": "63.23",
        }),
    );

    outbox
        .enqueue(
            &format!("qry_unk:{filled_cid}"),
            "QUERY_UNKNOWN_ORDER",
            json!({
                "symbol": "MSTRUSDT",
                "client_order_id": filled_cid,
                "is_close": true,
                "trader_id": 1,
                "sub_pos_id": "SUB_UNK_FILLED",
            }),
            6,
        )
        .await;
    assert_eq!(outbox.process_due_jobs().await, 1);

    let unk_after = row_to_copy_position(
        &sqlx::query("SELECT * FROM copy_trade_positions WHERE sub_pos_id = 'SUB_UNK_FILLED'")
            .fetch_one(&pool)
            .await
            .unwrap(),
    );
    assert_eq!(unk_after.status, "closed");
    assert_eq!(unk_after.close_price, Some(Decimal::from_str("63.23").unwrap()));
    assert_eq!(unk_after.realized_pnl, Some(Decimal::from_str("1.7898").unwrap()));
    assert!(unk_after.closed_at.is_some());

    pool.close().await;
}
