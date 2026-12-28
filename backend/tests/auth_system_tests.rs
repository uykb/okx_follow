mod common;

use common::*;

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
async fn test_shutdown_token_closes_alerts_sse_and_drains_martin_slots() {
    let tmp_dir = tempfile::tempdir().unwrap();
    let db_url = format!(
        "sqlite://{}",
        tmp_dir.path().join("shutdown_sse.db").to_string_lossy()
    );
    let pool = create_pool(&db_url).await.unwrap();
    let settings = test_settings(&db_url);
    let state = AppState::build(pool.clone(), settings);
    let app = build_router(state.clone());

    let admin_tok = login_bearer(&app, "test_password").await;

    // Spawn Martin slot background tasks under shutdown_token
    state
        .martin_manager
        .load_and_spawn_slots(state.shutdown_token.clone())
        .await;

    // Open authenticated SSE stream with state deltas enabled
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/alerts/stream?include_deltas=true")
                .header(header::AUTHORIZATION, format!("Bearer {admin_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Trigger shutdown token and ensure SSE body closes cleanly instead of hanging forever
    state.shutdown_token.cancel();
    let collected = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        resp.into_body().collect(),
    )
    .await
    .expect("SSE stream must close promptly when shutdown_token is cancelled")
    .expect("SSE stream should terminate cleanly");
    let _ = collected.to_bytes();

    // Ensure Martin slot manager drains all spawned slot loops with zero timeouts
    let timed_out = state
        .martin_manager
        .graceful_shutdown_with_timeout(std::time::Duration::from_secs(2))
        .await;
    assert_eq!(timed_out, 0);

    pool.close().await;
}

#[tokio::test]
async fn test_background_services_emit_state_deltas() {
    let tmp_dir = tempfile::tempdir().unwrap();
    let db_url = format!(
        "sqlite://{}",
        tmp_dir.path().join("delta_emit.db").to_string_lossy()
    );
    let pool = create_pool(&db_url).await.unwrap();
    let settings = test_settings(&db_url);
    let state = AppState::build(pool.clone(), settings);

    let mut delta_rx = state.state_delta_tx.subscribe();

    // 1. Martin alert emits a "martin" state_delta event
    state.martin.add_alert("INFO", "delta probe alert").await;
    let ev1 = tokio::time::timeout(std::time::Duration::from_secs(2), delta_rx.recv())
        .await
        .expect("martin alert should emit state_delta")
        .expect("broadcast channel should remain open");
    assert_eq!(ev1.topic, "martin");
    assert_eq!(ev1.action, "alert");

    // 2. Outbox job transitioning to DEAD emits a "copytrade" state_delta event
    state
        .outbox
        .enqueue(
            "delta_probe_dead_1",
            "UNSUPPORTED_DELTA_PROBE",
            json!({}),
            1,
        )
        .await;
    let processed = state.outbox.process_due_jobs().await;
    assert_eq!(processed, 1);
    let ev2 = tokio::time::timeout(std::time::Duration::from_secs(2), delta_rx.recv())
        .await
        .expect("outbox dead transition should emit state_delta")
        .expect("broadcast channel should remain open");
    assert_eq!(ev2.topic, "copytrade");
    assert_eq!(ev2.action, "outbox_dead");

    pool.close().await;
}
