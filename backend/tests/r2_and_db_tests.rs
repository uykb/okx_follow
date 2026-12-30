mod common;

use common::*;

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
async fn test_trusted_device_persistence_and_pairing_mode_reboot() {
    use okx_sentinel_backend::config_store::{
        BootMode, ConfigStore, TrustedDeviceConfig, KEY_AUTH_TRUSTED_DEVICE, upsert_pretty_config,
    };

    let tmp_dir = tempfile::tempdir().unwrap();
    let db_file = tmp_dir.path().join("mig.db");
    let db_url = format!("sqlite://{}", db_file.to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();

    let mut s1 = test_settings(&db_url);
    s1.app_env = "production".to_string();
    s1.binance_api_key = "BN_KEY_MIG".to_string();
    s1.binance_secret_key = "BN_SEC_MIG".to_string();
    s1.okx_api_key = "OKX_KEY_MIG".to_string();
    s1.okx_secret_key = "OKX_SEC_MIG".to_string();
    s1.okx_passphrase = "OKX_PASS_MIG".to_string();
    s1.binance_notional_multiplier = 25.0;

    let store1 = ConfigStore::from_settings(s1);
    let key = TestDeviceKey::generate();
    let dev = TrustedDeviceConfig {
        public_key: key.public_key_b64.clone(),
        fingerprint: "AAAA-BBBB-CCCC-DDDD".to_string(),
        device_id: Some("d1".to_string()),
        device_name: Some("Pixel 9".to_string()),
        platform: Some("android".to_string()),
        app_version: Some("0.7.7".to_string()),
        bound_at: Utc::now().to_rfc3339(),
    };
    store1.bind_trusted_device(&pool, dev.clone(), true).await.unwrap();
    assert_eq!(store1.boot_mode(), BootMode::Ready);
    assert!(store1.active_pairing_window().is_none());

    let mut bare = test_settings(&db_url);
    bare.app_env = "production".to_string();
    bare.pairing_mode = false;
    bare.binance_api_key.clear();
    bare.binance_secret_key.clear();
    bare.okx_api_key.clear();
    bare.okx_secret_key.clear();
    bare.okx_passphrase.clear();
    bare.binance_notional_multiplier = 1.0;

    let store2 = ConfigStore::from_settings(bare);
    let r2 = store2.hydrate_from_db(&pool).await.unwrap();
    assert_eq!(r2.boot_mode, Some(BootMode::Ready));
    assert!(r2.pairing_code.is_none());
    assert!(store2.active_pairing_window().is_none());
    let snap = store2.snapshot();
    assert_eq!(snap.binance_api_key, "BN_KEY_MIG");
    assert_eq!(snap.okx_passphrase, "OKX_PASS_MIG");
    assert_eq!(snap.binance_notional_multiplier, 25.0);
    assert_eq!(store2.trusted_device().unwrap().public_key, key.public_key_b64);

    let mut pm = test_settings(&db_url);
    pm.app_env = "production".to_string();
    pm.pairing_mode = true;
    let store3 = ConfigStore::from_settings(pm);
    let r3 = store3.hydrate_from_db(&pool).await.unwrap();
    assert_eq!(r3.boot_mode, Some(BootMode::Ready));
    assert!(r3.pairing_code.is_some());
    assert!(r3.pairing_expires_at.is_some());
    assert!(store3.active_pairing_window().is_some());
    let _ = upsert_pretty_config(&pool, KEY_AUTH_TRUSTED_DEVICE, &dev, false, "test").await;

    pool.close().await;
}

#[tokio::test]
async fn test_setup_required_blocks_r2_upload_and_pair_oneshot() {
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
    s.r2_endpoint = "http://127.0.0.1:9".to_string();
    s.r2_bucket = "bkt".to_string();
    s.r2_access_key_id = "ak".to_string();
    s.r2_secret_access_key = "sk".to_string();

    let config = Arc::new(ConfigStore::from_settings(s));
    let report = config.hydrate_from_db(&pool).await.unwrap();
    assert_eq!(report.boot_mode, Some(BootMode::SetupRequired));
    let pairing_code = report.pairing_code.expect("pairing_code generated");

    let r2 = R2BackupService::with_config(pool.clone(), config.clone(), None);
    assert!(!r2.sync_if_needed(true, "startup").await.unwrap());

    let state = AppState::build_with_config(pool.clone(), config.clone());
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
    let h_text = String::from_utf8(
        health_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(!h_text.contains(&pairing_code));
    let h_json: Value = serde_json::from_str(&h_text).unwrap();
    assert_eq!(h_json["boot_mode"], "setup_required");
    assert_eq!(h_json["pairing_open"], true);
    assert!(h_json.get("has_trusted_device").is_none());

    let key = TestDeviceKey::generate();
    let ch1 = issue_auth_challenge(&app).await;
    let sig1 = key.sign(&ch1);

    let bad_pair = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/pair")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "pairing_code": "WRONG123",
                        "public_key": key.public_key_b64,
                        "challenge": ch1,
                        "signature": sig1,
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_pair.status(), StatusCode::UNAUTHORIZED);

    let ok_pair = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/pair")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "pairing_code": pairing_code,
                        "public_key": key.public_key_b64,
                        "challenge": ch1,
                        "signature": sig1,
                        "device_name": "Pixel 9",
                        "platform": "android",
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_pair.status(), StatusCode::OK);
    let ok_json: Value =
        serde_json::from_slice(&ok_pair.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(ok_json["data"]["token"].as_str().unwrap().len() > 16);
    assert_eq!(config.boot_mode(), BootMode::Ready);
    assert!(config.active_pairing_window().is_none());

    let ch2 = issue_auth_challenge(&app).await;
    let sig2 = key.sign(&ch2);
    let second_pair = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/pair")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "pairing_code": pairing_code,
                        "public_key": key.public_key_b64,
                        "challenge": ch2,
                        "signature": sig2,
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(second_pair.status(), StatusCode::FORBIDDEN);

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
    s2.okx_api_key.clear();
    let cfg2 = Arc::new(ConfigStore::from_settings(s2));
    let key = TestDeviceKey::generate();
    cfg2.bind_trusted_device(
        &pool,
        okx_sentinel_backend::config_store::TrustedDeviceConfig {
            public_key: key.public_key_b64,
            fingerprint: "1111-2222-3333-4444".to_string(),
            device_id: None,
            device_name: None,
            platform: None,
            app_version: None,
            bound_at: Utc::now().to_rfc3339(),
        },
        true,
    )
    .await
    .unwrap();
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
    let admin_tok = login_bearer_device(&app, &state).await;
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;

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
    assert_eq!(items.len(), 3);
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
    let app = build_router(state.clone());
    let admin_tok = login_bearer_device(&app, &state).await;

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
    let admin_tok = login_bearer_device(&app, &state).await;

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
async fn test_binance_lead_hidden_detects_new_open_when_detail_last_trade_time_is_stale() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use axum::{
        extract::State as AxumState,
        routing::{get, post},
        Json as AxumJson, Router,
    };

    #[derive(Clone)]
    struct StaleDetailBapi {
        base_ms: i64,
        phase2: Arc<AtomicBool>,
        detail_calls: Arc<AtomicUsize>,
        order_history_calls: Arc<AtomicUsize>,
    }

    async fn mock_detail(AxumState(st): AxumState<StaleDetailBapi>) -> AxumJson<Value> {
        st.detail_calls.fetch_add(1, Ordering::SeqCst);
        // Intentionally return a stale lastTradeTime older than initial orders.
        AxumJson(json!({
            "code": "000000",
            "data": {
                "nickname": "熬鹰资本",
                "positionShow": false,
                "lastTradeTime": st.base_ms - 3_600_000
            }
        }))
    }

    async fn mock_order_history(AxumState(st): AxumState<StaleDetailBapi>) -> AxumJson<Value> {
        st.order_history_calls.fetch_add(1, Ordering::SeqCst);
        let base = st.base_ms;
        let mut list = vec![json!({
            "symbol": "BTCUSDT", "side": "SELL", "positionSide": "SHORT",
            "executedQty": "2.0", "avgPrice": "49700", "totalPnl": "0",
            "orderTime": base - 300_000, "orderUpdateTime": base - 300_000
        })];
        if st.phase2.load(Ordering::SeqCst) {
            list.push(json!({
                "symbol": "BTCUSDT", "side": "BUY", "positionSide": "SHORT",
                "executedQty": "2.0", "avgPrice": "48250", "totalPnl": "2900",
                "orderTime": base - 20_000, "orderUpdateTime": base - 20_000
            }));
            list.push(json!({
                "symbol": "ZECUSDT", "side": "BUY", "positionSide": "LONG",
                "executedQty": "558.659", "avgPrice": "894.76", "totalPnl": "0",
                "orderTime": base - 10_000, "orderUpdateTime": base - 10_000
            }));
        }
        AxumJson(json!({
            "code": "000000",
            "data": { "total": list.len(), "list": list }
        }))
    }

    async fn mock_position_history(AxumState(st): AxumState<StaleDetailBapi>) -> AxumJson<Value> {
        let base = st.base_ms;
        let list = if st.phase2.load(Ordering::SeqCst) {
            vec![json!({
                "symbol": "BTCUSDT", "side": "Short", "closed": base - 20_000,
                "status": "All Closed", "leverage": 10
            })]
        } else {
            vec![json!({
                "symbol": "BTCUSDT", "side": "Short", "closed": base - 900_000,
                "status": "All Closed", "leverage": 10
            })]
        };
        AxumJson(json!({
            "code": "000000",
            "data": { "total": list.len(), "list": list }
        }))
    }

    let mock_st = StaleDetailBapi {
        base_ms: chrono::Utc::now().timestamp_millis(),
        phase2: Arc::new(AtomicBool::new(false)),
        detail_calls: Arc::new(AtomicUsize::new(0)),
        order_history_calls: Arc::new(AtomicUsize::new(0)),
    };
    let bapi_app = Router::new()
        .route("/bapi/futures/v1/friendly/future/copy-trade/lead-portfolio/detail", get(mock_detail))
        .route("/bapi/futures/v1/friendly/future/copy-trade/lead-portfolio/order-history", post(mock_order_history))
        .route("/bapi/futures/v1/friendly/future/copy-trade/lead-portfolio/position-history", post(mock_position_history))
        .with_state(mock_st.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, bapi_app).await;
    });

    let tmp_dir = tempfile::tempdir().unwrap();
    let db_url = format!("sqlite://{}", tmp_dir.path().join("bn_stale.db").to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let settings = test_settings(&db_url);
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state.clone());
    let admin_tok = login_bearer_device(&app, &state).await;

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
                            "min_poll_interval_sec": 1
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cfg_resp.status(), StatusCode::OK);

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
    let hid_id = hid_json["data"]["id"].as_i64().unwrap();

    // Tick 1: baseline sync sees BTCUSDT short open (suppressed).
    let base_out = state.sync_service.sync_trader_positions_detailed(hid_id).await;
    assert_eq!(base_out.open_positions_count, 1);
    assert!(base_out.events.is_empty());

    let detail_after_t1 = mock_st.detail_calls.load(Ordering::SeqCst);
    let orders_after_t1 = mock_st.order_history_calls.load(Ordering::SeqCst);

    // Tick 2: BTCUSDT closes and ZECUSDT opens while detail.lastTradeTime stays frozen.
    mock_st.phase2.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let tick2_out = state.sync_service.sync_trader_positions_detailed(hid_id).await;

    assert_eq!(tick2_out.open_positions_count, 1);
    assert!(
        tick2_out
            .events
            .iter()
            .any(|e| e.event_type == "CLOSE" && e.inst_id == "BTCUSDT"),
        "expected CLOSE event for BTCUSDT, got: {:?}",
        tick2_out.events
    );
    assert!(
        tick2_out
            .events
            .iter()
            .any(|e| e.event_type == "OPEN" && e.inst_id == "ZECUSDT"),
        "expected OPEN event for ZECUSDT, got: {:?}",
        tick2_out.events
    );
    assert_eq!(
        mock_st.detail_calls.load(Ordering::SeqCst),
        detail_after_t1,
        "detail endpoint should be cached within 5-minute TTL"
    );
    assert!(
        mock_st.order_history_calls.load(Ordering::SeqCst) > orders_after_t1,
        "order-history must be polled even when detail.lastTradeTime is stale"
    );

    pool.close().await;
}

#[tokio::test]
async fn test_r2_rolling_deploy_boot_overlap_recovers_while_external_412_still_halts() {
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
    struct OverlapS3 {
        #[allow(clippy::type_complexity)]
        objects: Arc<RwLock<HashMap<String, (Vec<u8>, String, Option<String>, Option<String>)>>>,
        seq: Arc<AtomicUsize>,
    }

    async fn mock_put(
        AxumState(st): AxumState<OverlapS3>,
        AxumPath(key): AxumPath<String>,
        headers: HeaderMap,
        body: Bytes,
    ) -> (StatusCode, HeaderMap) {
        let mut guard = st.objects.write().await;
        if let Some(if_match) = headers.get("if-match").and_then(|v| v.to_str().ok()) {
            let current_etag = guard.get(&key).map(|(_, e, _, _)| e.as_str());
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
        let writer = headers
            .get("x-amz-meta-writer")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        guard.insert(key, (body.to_vec(), etag.clone(), sha, writer));
        let mut resp_h = HeaderMap::new();
        resp_h.insert("etag", etag.parse().unwrap());
        (StatusCode::OK, resp_h)
    }

    async fn mock_get(
        AxumState(st): AxumState<OverlapS3>,
        AxumPath(key): AxumPath<String>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let guard = st.objects.read().await;
        match guard.get(&key) {
            Some((bytes, etag, sha, writer)) => {
                let mut h = HeaderMap::new();
                h.insert("etag", etag.parse().unwrap());
                if let Some(s) = sha {
                    h.insert("x-amz-meta-sha256", s.parse().unwrap());
                }
                if let Some(w) = writer {
                    h.insert("x-amz-meta-writer", w.parse().unwrap());
                }
                (StatusCode::OK, h, bytes.clone())
            }
            None => (StatusCode::NOT_FOUND, HeaderMap::new(), Vec::new()),
        }
    }

    async fn mock_head(
        AxumState(st): AxumState<OverlapS3>,
        AxumPath(key): AxumPath<String>,
    ) -> (StatusCode, HeaderMap) {
        let (code, h, _) = mock_get(AxumState(st), AxumPath(key)).await;
        (code, h)
    }

    let mock_s3 = OverlapS3::default();
    let app = Router::new()
        .route("/*key", put(mock_put).get(mock_get).head(mock_head))
        .with_state(mock_s3.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let tmp_dir = tempfile::tempdir().unwrap();
    let db_a = tmp_dir.path().join("inst_a.db");
    let db_a_url = format!("sqlite://{}", db_a.to_string_lossy());
    let mut s_a = test_settings(&db_a_url);
    s_a.r2_endpoint = format!("http://{addr}");
    s_a.r2_bucket = "bucket".to_string();
    s_a.r2_access_key_id = "ak".to_string();
    s_a.r2_secret_access_key = "sk".to_string();
    s_a.r2_object_key = "okx-sentinel/app.db".to_string();

    let pool_a = create_pool(&db_a_url).await.unwrap();
    let cfg_a = Arc::new(ConfigStore::from_settings(s_a.clone()));
    let r2_a = R2BackupService::with_config(pool_a.clone(), cfg_a, Some(Arc::new(AppNotifier::default())));
    assert!(r2_a.sync_if_needed(true, "seed").await.unwrap());
    let etag1 = r2_a.status().await.remote_etag.unwrap();
    assert_eq!(etag1, "\"etag-1\"");

    // Instance B restores etag-1 on boot (simulating Koyeb rolling deploy)
    let db_b = tmp_dir.path().join("inst_b.db");
    let db_b_path = db_b.to_string_lossy().to_string();
    let db_b_url = format!("sqlite://{db_b_path}");
    let mut s_b = s_a.clone();
    s_b.database_url = db_b_url.clone();
    let etag_restored = match restore_if_missing(&s_b, &db_b_path).await {
        RestoreOutcome::Restored { etag, .. } => etag,
        other => panic!("expected Restored for instance B, got {other:?}"),
    };
    assert_eq!(etag_restored.as_deref(), Some("\"etag-1\""));

    let pool_b = create_pool(&db_b_url).await.unwrap();
    let cfg_b = Arc::new(ConfigStore::from_settings(s_b.clone()));
    let r2_b = R2BackupService::with_config(pool_b.clone(), cfg_b, Some(Arc::new(AppNotifier::default())));
    r2_b.mark_restored_on_boot(true).await;
    r2_b.set_remote_etag(etag_restored).await;
    r2_b.seed_initial_fingerprint().await;

    // Old container A performs a shutdown upload -> R2 moves to etag-2 with backend writer metadata
    upsert_pretty_config(&pool_a, "test.key", &json!({ "v": 2 }), false, "shutdown")
        .await
        .unwrap();
    assert!(r2_a.sync_if_needed(false, "shutdown").await.unwrap());
    assert_eq!(r2_a.status().await.remote_etag.as_deref(), Some("\"etag-2\""));

    // Case A: Instance B's first poll sees 412, verifies backend writer via HEAD, refreshes ETag once & succeeds
    upsert_pretty_config(&pool_b, "test.key", &json!({ "v": 3 }), false, "b_poll")
        .await
        .unwrap();
    assert!(r2_b.sync_if_needed(false, "poll").await.unwrap());
    let st_b = r2_b.status().await;
    assert!(!st_b.conflict_detected);
    assert_eq!(st_b.remote_etag.as_deref(), Some("\"etag-3\""));

    // Case B: External manual overwrite (no backend writer / sha256 metadata) MUST still halt with 412
    {
        let mut guard = mock_s3.objects.write().await;
        guard.insert(
            "bucket/okx-sentinel/app.db".to_string(),
            (vec![1u8; 4096], "\"external-etag\"".to_string(), None, None),
        );
    }
    upsert_pretty_config(&pool_b, "test.key", &json!({ "v": 4 }), false, "b_after_ext")
        .await
        .unwrap();
    let err = r2_b.sync_if_needed(false, "poll").await.unwrap_err();
    assert!(err.contains("412"), "expected 412 error, got: {err}");
    assert!(r2_b.status().await.conflict_detected);

    // Case C: Even on a freshly booted instance (sync_count == 0), external manual overwrite MUST halt with 412
    let db_c = tmp_dir.path().join("inst_c.db");
    let db_c_url = format!("sqlite://{}", db_c.to_string_lossy());
    let mut s_c = s_a.clone();
    s_c.database_url = db_c_url.clone();
    let pool_c = create_pool(&db_c_url).await.unwrap();
    let cfg_c = Arc::new(ConfigStore::from_settings(s_c));
    let r2_c = R2BackupService::with_config(pool_c.clone(), cfg_c, Some(Arc::new(AppNotifier::default())));
    r2_c.set_remote_etag(Some("\"etag-3\"".to_string())).await;
    upsert_pretty_config(&pool_c, "test.key", &json!({ "v": 5 }), false, "c_poll")
        .await
        .unwrap();
    let err_c = r2_c.sync_if_needed(false, "poll").await.unwrap_err();
    assert!(err_c.contains("412"), "expected 412 error on fresh boot for external edit, got: {err_c}");
    assert!(r2_c.status().await.conflict_detected);

    pool_a.close().await;
    pool_b.close().await;
    pool_c.close().await;
}

#[tokio::test]
async fn test_r2_delayed_first_sync_recovers_rolling_overlap_and_blocks_late_split_brain() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use axum::{
        body::Bytes,
        extract::{Path as AxumPath, State as AxumState},
        http::{HeaderMap, StatusCode},
        routing::put,
        Router,
    };
    use chrono::{DateTime, Utc};
    use okx_sentinel_backend::{
        config_store::{upsert_pretty_config, ConfigStore},
        services::{notifier::AppNotifier, r2_backup::R2BackupService},
    };
    use tokio::sync::RwLock as TokioRwLock;

    #[derive(Clone)]
    struct DelayedS3Obj {
        bytes: Vec<u8>,
        etag: String,
        sha: Option<String>,
        writer: Option<String>,
        last_modified: Option<String>,
    }

    #[derive(Clone)]
    struct DelayedS3 {
        objects: Arc<TokioRwLock<std::collections::HashMap<String, DelayedS3Obj>>>,
        seq: Arc<AtomicUsize>,
    }

    async fn put_obj(
        AxumState(s): AxumState<DelayedS3>,
        AxumPath(key): AxumPath<String>,
        headers: HeaderMap,
        body: Bytes,
    ) -> (StatusCode, HeaderMap) {
        let mut guard = s.objects.write().await;
        if let Some(if_match) = headers.get("if-match").and_then(|v| v.to_str().ok()) {
            let cur = guard.get(&key).map(|o| o.etag.as_str()).unwrap_or("");
            if cur != if_match {
                return (StatusCode::PRECONDITION_FAILED, HeaderMap::new());
            }
        }
        let n = s.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let etag = format!("\"etag-{n}\"");
        let sha = headers
            .get("x-amz-meta-sha256")
            .and_then(|v| v.to_str().ok())
            .map(|v| v.to_string());
        let writer = headers
            .get("x-amz-meta-writer")
            .and_then(|v| v.to_str().ok())
            .map(|v| v.to_string());
        let lm = Utc::now().format("%a, %d %b %Y %H:%M:%S GMT").to_string();
        guard.insert(
            key,
            DelayedS3Obj {
                bytes: body.to_vec(),
                etag: etag.clone(),
                sha,
                writer,
                last_modified: Some(lm),
            },
        );
        let mut resp_h = HeaderMap::new();
        resp_h.insert("etag", etag.parse().unwrap());
        (StatusCode::OK, resp_h)
    }

    async fn get_obj(
        AxumState(s): AxumState<DelayedS3>,
        AxumPath(key): AxumPath<String>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let guard = s.objects.read().await;
        match guard.get(&key) {
            Some(obj) => {
                let mut h = HeaderMap::new();
                h.insert("etag", obj.etag.parse().unwrap());
                if let Some(ref sh) = obj.sha {
                    h.insert("x-amz-meta-sha256", sh.parse().unwrap());
                }
                if let Some(ref w) = obj.writer {
                    h.insert("x-amz-meta-writer", w.parse().unwrap());
                }
                if let Some(ref lm) = obj.last_modified {
                    h.insert("last-modified", lm.parse().unwrap());
                }
                (StatusCode::OK, h, obj.bytes.clone())
            }
            None => (StatusCode::NOT_FOUND, HeaderMap::new(), Vec::new()),
        }
    }

    let fmt_http_date = |dt: DateTime<Utc>| dt.format("%a, %d %b %Y %H:%M:%S GMT").to_string();

    let s3 = DelayedS3 {
        objects: Arc::new(TokioRwLock::new(std::collections::HashMap::new())),
        seq: Arc::new(AtomicUsize::new(0)),
    };
    let s3_app = Router::new()
        .route("/*key", put(put_obj).get(get_obj).head(get_obj))
        .with_state(s3.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, s3_app).await.unwrap();
    });

    let tmp_dir = tempfile::tempdir().unwrap();
    let boot_utc = Utc::now() - chrono::Duration::seconds(3600);
    let boot_instant = std::time::Instant::now()
        .checked_sub(std::time::Duration::from_secs(3600))
        .unwrap_or_else(std::time::Instant::now);

    let make_svc = |name: &str| {
        let endpoint = endpoint.clone();
        let db_path = tmp_dir.path().join(name);
        let db_url = format!("sqlite://{}", db_path.to_string_lossy());
        async move {
            let pool = create_pool(&db_url).await.unwrap();
            let mut s = test_settings(&db_url);
            s.r2_endpoint = endpoint;
            s.r2_bucket = "bucket".to_string();
            s.r2_access_key_id = "ak".to_string();
            s.r2_secret_access_key = "sk".to_string();
            s.r2_region = "auto".to_string();
            s.r2_object_key = "okx-sentinel/app.db".to_string();
            let cfg = Arc::new(ConfigStore::from_settings(s));
            cfg.set_boot_mode(okx_sentinel_backend::config_store::BootMode::Ready);
            let svc = R2BackupService::with_config(
                pool.clone(),
                cfg,
                Some(Arc::new(AppNotifier::default())),
            )
            .with_boot_time(boot_utc, boot_instant);
            (pool, svc)
        }
    };

    // Case 1: Delayed first sync (1h after boot) recovers when remote writer is backend within boot_utc + 300s
    let (pool_1, svc_1) = make_svc("case1.db").await;
    s3.objects.write().await.insert(
        "bucket/okx-sentinel/app.db".to_string(),
        DelayedS3Obj {
            bytes: vec![0u8; 4096],
            etag: "\"etag-old-shutdown\"".to_string(),
            sha: Some("a".repeat(64)),
            writer: Some("coinsent-backend".to_string()),
            last_modified: Some(fmt_http_date(boot_utc + chrono::Duration::seconds(15))),
        },
    );
    svc_1.set_remote_etag(Some("\"etag-boot\"".to_string())).await;
    upsert_pretty_config(&pool_1, "test.case", &json!({ "c": 1 }), false, "t1")
        .await
        .unwrap();
    assert!(svc_1.sync_if_needed(false, "stale_age").await.unwrap());
    assert!(!svc_1.status().await.conflict_detected);
    assert_eq!(svc_1.status().await.remote_etag.as_deref(), Some("\"etag-1\""));

    // Case 2: Late split-brain backend writer (>300s after boot_utc) MUST fail closed with 412
    let (pool_2, svc_2) = make_svc("case2.db").await;
    s3.objects.write().await.insert(
        "bucket/okx-sentinel/app.db".to_string(),
        DelayedS3Obj {
            bytes: vec![0u8; 4096],
            etag: "\"etag-split-brain\"".to_string(),
            sha: Some("b".repeat(64)),
            writer: Some("coinsent-backend".to_string()),
            last_modified: Some(fmt_http_date(boot_utc + chrono::Duration::seconds(1800))),
        },
    );
    svc_2.set_remote_etag(Some("\"etag-boot\"".to_string())).await;
    upsert_pretty_config(&pool_2, "test.case", &json!({ "c": 2 }), false, "t2")
        .await
        .unwrap();
    let err_2 = svc_2.sync_if_needed(false, "stale_age").await.unwrap_err();
    assert!(err_2.contains("412"), "expected 412 for late split-brain writer, got: {err_2}");
    assert!(svc_2.status().await.conflict_detected);

    // Case 3: External manual edit within overlap window (no backend metadata) MUST still halt with 412
    let (pool_3, svc_3) = make_svc("case3.db").await;
    s3.objects.write().await.insert(
        "bucket/okx-sentinel/app.db".to_string(),
        DelayedS3Obj {
            bytes: vec![0u8; 4096],
            etag: "\"etag-manual\"".to_string(),
            sha: None,
            writer: None,
            last_modified: Some(fmt_http_date(boot_utc + chrono::Duration::seconds(15))),
        },
    );
    svc_3.set_remote_etag(Some("\"etag-boot\"".to_string())).await;
    upsert_pretty_config(&pool_3, "test.case", &json!({ "c": 3 }), false, "t3")
        .await
        .unwrap();
    let err_3 = svc_3.sync_if_needed(false, "stale_age").await.unwrap_err();
    assert!(err_3.contains("412"), "expected 412 for external edit, got: {err_3}");
    assert!(svc_3.status().await.conflict_detected);

    pool_1.close().await;
    pool_2.close().await;
    pool_3.close().await;
}

#[tokio::test]
async fn test_tier1_fingerprint_tracks_alert_mutations_and_backfilled_pnl() {
    use okx_sentinel_backend::services::r2_backup::compute_tier1_fingerprint;
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let now_str = chrono::Utc::now().to_rfc3339();

    let fp0 = compute_tier1_fingerprint(&pool).await.unwrap();

    // 1. Alert insert -> read -> ack -> delete must each alter Tier-1 fingerprint
    sqlx::query(
        "INSERT INTO app_notifications (user_id, category, severity, title, body, created_at) VALUES ('owner', 'system', 'critical', 'Test', 'Body', ?1)",
    )
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();
    let fp1 = compute_tier1_fingerprint(&pool).await.unwrap();
    assert_ne!(fp0, fp1, "inserting alert must change fingerprint");

    sqlx::query("UPDATE app_notifications SET read_at = ?1")
        .bind(&now_str)
        .execute(&pool)
        .await
        .unwrap();
    let fp2 = compute_tier1_fingerprint(&pool).await.unwrap();
    assert_ne!(fp1, fp2, "marking alert read must change fingerprint");

    sqlx::query("UPDATE app_notifications SET acked_at = ?1")
        .bind(&now_str)
        .execute(&pool)
        .await
        .unwrap();
    let fp3 = compute_tier1_fingerprint(&pool).await.unwrap();
    assert_ne!(fp2, fp3, "acking alert must change fingerprint");

    sqlx::query("DELETE FROM app_notifications")
        .execute(&pool)
        .await
        .unwrap();
    let fp4 = compute_tier1_fingerprint(&pool).await.unwrap();
    assert_ne!(fp3, fp4, "clearing alerts must change fingerprint");

    // 2. Backfilling close_price / realized_pnl on a closed position must alter fingerprint
    sqlx::query(
        "INSERT INTO monitored_traders (id, user_id, exchange, unique_code, nick_name, is_active, poll_interval, created_at, updated_at, is_deleted) VALUES (1, 'owner', 'okx', 'FP_T1', 'FpTrader', 1, 5, ?1, ?1, 0)",
    )
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO copy_trade_positions (user_id, trader_id, sub_pos_id, inst_id, binance_symbol, side, binance_qty, open_price, leverage, notional_usd, status, created_at, updated_at, is_deleted) VALUES ('owner', 1, 'FP_SUB', 'MSTR-USDT-SWAP', 'MSTRUSDT', 'short', '0.76', '65.585', 50, '49.8446', 'closed', ?1, ?1, 0)",
    )
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();
    let fp5 = compute_tier1_fingerprint(&pool).await.unwrap();

    sqlx::query(
        "UPDATE copy_trade_positions SET close_price = '63.23', realized_pnl = '1.7898' WHERE sub_pos_id = 'FP_SUB'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let fp6 = compute_tier1_fingerprint(&pool).await.unwrap();
    assert_ne!(fp5, fp6, "backfilling close_price/realized_pnl must change fingerprint");

    pool.close().await;
}

#[tokio::test]
async fn test_binance_lead_closed_position_history_backfills_and_persists_pnl() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use axum::{
        extract::State as AxumState,
        routing::post,
        Json as AxumJson, Router,
    };

    #[derive(Clone)]
    struct MockHistState {
        calls: Arc<AtomicUsize>,
    }

    async fn mock_position_history(AxumState(st): AxumState<MockHistState>) -> AxumJson<Value> {
        st.calls.fetch_add(1, Ordering::SeqCst);
        AxumJson(json!({
            "code": "000000",
            "data": {
                "total": 1,
                "list": [
                    {
                        "id": 1798366258891i64,
                        "positionId": "1189510733434028032",
                        "symbol": "BTCUSDT",
                        "opened": 1798366258891i64,
                        "closed": 1798607252274i64,
                        "avgCost": 49702.04620597,
                        "avgClosePrice": 48244.99446364,
                        "closingPnl": 430260.81449243,
                        "maxOpenInterest": 297.217,
                        "closedVolume": 297.217,
                        "isolated": "Cross",
                        "side": "Short",
                        "status": "All Closed",
                        "updateTime": 1798607252274i64,
                        "leverage": "10",
                        "roi": "0.29126203"
                    }
                ]
            }
        }))
    }

    let mock_st = MockHistState {
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let bapi_app = Router::new()
        .route(
            "/bapi/futures/v1/friendly/future/copy-trade/lead-portfolio/position-history",
            post(mock_position_history),
        )
        .with_state(mock_st.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, bapi_app).await;
    });

    let tmp_dir = tempfile::tempdir().unwrap();
    let db_url = format!(
        "sqlite://{}",
        tmp_dir.path().join("bn_closed_pnl.db").to_string_lossy()
    );
    let pool = create_pool(&db_url).await.unwrap();
    let settings = test_settings(&db_url);
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state.clone());
    let admin_tok = login_bearer_device(&app, &state).await;

    let upd_plugin = app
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
                            "base_url": format!("http://{}", addr),
                            "min_poll_interval_sec": 0,
                            "fail_closed_on_drift": true
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(upd_plugin.status(), StatusCode::OK);

    let now_str = chrono::Utc::now().to_rfc3339();
    let trader_id: i64 = sqlx::query_scalar(
        "INSERT INTO monitored_traders (user_id, slot_no, exchange, unique_code, nick_name, is_active, poll_interval, created_at, updated_at, is_deleted) VALUES ('owner', 1, 'binance_lead', '5075281354358777856', '熬鹰资本', 1, 5, ?1, ?1, 0) RETURNING id",
    )
    .bind(&now_str)
    .fetch_one(&pool)
    .await
    .unwrap();

    sqlx::query(
        r#"
        INSERT INTO trader_positions (
            user_id, trader_id, sub_pos_id, inst_id, pos_side,
            open_avg_px, open_time, sub_pos_status, margin_mode,
            leverage, raw_data, created_at, updated_at, is_deleted
        ) VALUES (
            'owner', ?1, 'bn_BTCUSDT_short', 'BTCUSDT', 'short',
            '49702.04620597', 1798366258891, 'closed', 'cross',
            '1', ?2, '2026-12-27T10:10:00Z', '2026-12-30T05:07:40Z', 0
        )
        "#,
    )
    .bind(trader_id)
    .bind(json!({ "pos": "297.217", "source": "binance_lead", "mode": "shadow" }).to_string())
    .execute(&pool)
    .await
    .unwrap();

    // First GET backfills from /position-history and persists to SQLite
    let resp1 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/traders/{trader_id}/positions?status=all"))
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp1.status(), StatusCode::OK);
    let body1: Value =
        serde_json::from_slice(&resp1.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let pos1 = &body1["data"]["positions"][0];
    assert_eq!(pos1["leverage"], "10");
    assert_eq!(pos1["raw_data"]["upl"], "430260.8145");
    assert_eq!(pos1["raw_data"]["pnl"], "430260.8145");
    assert_eq!(pos1["raw_data"]["uplRatio"], "0.291262");
    assert_eq!(pos1["raw_data"]["margin"], "1477229.31");
    assert_eq!(pos1["raw_data"]["closePx"], "48244.994464");
    assert_eq!(pos1["raw_data"]["markPx"], "48244.994464");
    assert_eq!(mock_st.calls.load(Ordering::SeqCst), 1);

    // Verify persisted in SQLite
    let persisted_raw: String = sqlx::query_scalar(
        "SELECT raw_data FROM trader_positions WHERE trader_id = ?1 AND sub_pos_id = 'bn_BTCUSDT_short'",
    )
    .bind(trader_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let persisted_json: Value = serde_json::from_str(&persisted_raw).unwrap();
    assert_eq!(persisted_json["upl"], "430260.8145");
    assert_eq!(persisted_json["uplRatio"], "0.291262");

    // Invalidate in-memory cache and re-query: must NOT hit upstream /position-history again
    state
        .binance_lead
        .invalidate_poll_cache("5075281354358777856")
        .await;
    let resp2 = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/traders/{trader_id}/positions?status=all"))
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    assert_eq!(
        mock_st.calls.load(Ordering::SeqCst),
        1,
        "Persisted closed PnL must prevent repeat /position-history calls"
    );

    pool.close().await;
}

#[tokio::test]
async fn test_binance_lead_add_and_close_event_trigger_prices_use_actual_fill_prices() {
    use std::sync::atomic::{AtomicU32, Ordering};
    use axum::{
        extract::State as AxumState,
        routing::{get, post},
        Json as AxumJson, Router,
    };

    #[derive(Clone)]
    struct MockFillState {
        base_ms: i64,
        phase: Arc<AtomicU32>,
    }

    async fn mock_detail(AxumState(st): AxumState<MockFillState>) -> AxumJson<Value> {
        let phase = st.phase.load(Ordering::SeqCst);
        AxumJson(json!({
            "code": "000000",
            "data": {
                "nickname": "熬鹰资本",
                "positionShow": false,
                "lastTradeTime": st.base_ms + (phase as i64) * 60_000
            }
        }))
    }

    async fn mock_positions() -> AxumJson<Value> {
        AxumJson(json!({ "code": "000000", "data": [] }))
    }

    async fn mock_order_history(AxumState(st): AxumState<MockFillState>) -> AxumJson<Value> {
        let phase = st.phase.load(Ordering::SeqCst);
        let mut list = vec![json!({
            "symbol": "ZECUSDT",
            "side": "BUY",
            "positionSide": "LONG",
            "executedQty": "100",
            "avgPrice": "900",
            "totalPnl": "0",
            "orderTime": st.base_ms - 120_000,
            "orderUpdateTime": st.base_ms - 120_000
        })];
        if phase >= 1 {
            list.push(json!({
                "symbol": "ZECUSDT",
                "side": "BUY",
                "positionSide": "LONG",
                "executedQty": "10",
                "avgPrice": "952.37",
                "totalPnl": "0",
                "orderTime": st.base_ms + 60_000,
                "orderUpdateTime": st.base_ms + 60_000
            }));
        }
        if phase >= 2 {
            list.push(json!({
                "symbol": "ZECUSDT",
                "side": "SELL",
                "positionSide": "LONG",
                "executedQty": "110",
                "avgPrice": "960.5",
                "totalPnl": "6131.3",
                "orderTime": st.base_ms + 120_000,
                "orderUpdateTime": st.base_ms + 120_000
            }));
        }
        AxumJson(json!({
            "code": "000000",
            "data": { "total": list.len(), "list": list }
        }))
    }

    async fn mock_position_history(AxumState(st): AxumState<MockFillState>) -> AxumJson<Value> {
        let phase = st.phase.load(Ordering::SeqCst);
        let list = if phase >= 2 {
            vec![json!({
                "symbol": "ZECUSDT",
                "side": "Long",
                "opened": st.base_ms - 120_000,
                "closed": st.base_ms + 120_000,
                "avgCost": "904.760909",
                "avgClosePrice": "960.5",
                "closingPnl": "6131.3",
                "closedVolume": "110",
                "status": "All Closed",
                "leverage": "5",
                "roi": "0.308"
            })]
        } else {
            vec![]
        };
        AxumJson(json!({
            "code": "000000",
            "data": { "total": list.len(), "list": list }
        }))
    }

    let mock_st = MockFillState {
        base_ms: chrono::Utc::now().timestamp_millis() - 300_000,
        phase: Arc::new(AtomicU32::new(0)),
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
    let db_url = format!(
        "sqlite://{}",
        tmp_dir.path().join("bn_trigger_px.db").to_string_lossy()
    );
    let pool = create_pool(&db_url).await.unwrap();
    let settings = test_settings(&db_url);
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state.clone());
    let admin_tok = login_bearer_device(&app, &state).await;

    let upd_plugin = app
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
    assert_eq!(upd_plugin.status(), StatusCode::OK);

    let add_tr = app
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
    assert_eq!(add_tr.status(), StatusCode::CREATED);
    let tr_json: Value =
        serde_json::from_slice(&add_tr.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let trader_id = tr_json["data"]["id"].as_i64().unwrap();

    // Phase 0: initial baseline sync opens 100 @ 900
    state.scheduler.remove_trader_job(trader_id).await;
    let out0 = state.sync_service.sync_trader_positions_detailed(trader_id).await;
    assert_eq!(out0.open_positions_count, 1);

    // Phase 1: add 10 @ 952.37 -> ADD event trigger_price must be 952.37 (NOT cumulative avg 904.760909)
    mock_st.phase.store(1, Ordering::SeqCst);
    state.binance_lead.invalidate_poll_cache("5075281354358777856").await;
    let out1 = state.sync_service.sync_trader_positions_detailed(trader_id).await;
    assert_eq!(out1.events.len(), 1);
    assert_eq!(out1.events[0].event_type, "ADD");
    assert_eq!(
        out1.events[0].trigger_price,
        Decimal::from_str("952.37").unwrap()
    );

    // Phase 2: close 110 @ 960.5 -> CLOSE event trigger_price must be 960.5 (NOT open_avg_px)
    mock_st.phase.store(2, Ordering::SeqCst);
    state.binance_lead.invalidate_poll_cache("5075281354358777856").await;
    let out2 = state.sync_service.sync_trader_positions_detailed(trader_id).await;
    assert_eq!(out2.events.len(), 1);
    assert_eq!(out2.events[0].event_type, "CLOSE");
    assert_eq!(
        out2.events[0].trigger_price,
        Decimal::from_str("960.5").unwrap()
    );

    // Verify persisted in position_events
    let persisted: Vec<(String, String)> = sqlx::query_as(
        "SELECT event_type, CAST(trigger_price AS TEXT) FROM position_events WHERE trader_id = ?1 ORDER BY id ASC",
    )
    .bind(trader_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(persisted.len(), 2);
    assert_eq!(persisted[0].0, "ADD");
    assert_eq!(
        Decimal::from_str(&persisted[0].1).unwrap(),
        Decimal::from_str("952.37").unwrap()
    );
    assert_eq!(persisted[1].0, "CLOSE");
    assert_eq!(
        Decimal::from_str(&persisted[1].1).unwrap(),
        Decimal::from_str("960.5").unwrap()
    );

    pool.close().await;
}
