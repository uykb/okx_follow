mod common;

use common::*;
use okx_sentinel_backend::{db::prune_historical_tables, services::risk::RiskVerdict};

async fn enroll_member(
    app: &axum::Router,
    owner_tok: &str,
    display_name: &str,
    extra_quotas: Value,
) -> (String, String, TestDeviceKey) {
    let mut payload = json!({ "display_name": display_name });
    if let (Some(dst), Some(src)) = (payload.as_object_mut(), extra_quotas.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let create_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/admin/users")
                .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_resp.status(), StatusCode::OK);
    let create_json: Value =
        serde_json::from_slice(&create_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    let user_id = create_json["data"]["user"]["id"].as_str().unwrap().to_string();
    let code = create_json["data"]["enrollment_code"]
        .as_str()
        .unwrap()
        .to_string();

    let key = TestDeviceKey::generate();
    let challenge = issue_auth_challenge(app).await;
    let sig = key.sign(&challenge);
    let enroll_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/enroll-device")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "enrollment_code": code,
                        "public_key": key.public_key_b64,
                        "challenge": challenge,
                        "signature": sig,
                        "device_name": format!("{display_name} Phone"),
                        "platform": "android",
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(enroll_resp.status(), StatusCode::OK);
    let enroll_json: Value =
        serde_json::from_slice(&enroll_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    let tok = enroll_json["data"]["token"].as_str().unwrap().to_string();
    (user_id, tok, key)
}

async fn setup_multi_user_app() -> (tempfile::TempDir, sqlx::SqlitePool, AppState, axum::Router, String)
{
    let tmp = tempfile::tempdir().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().join("mu_iso.db").to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let state = AppState::build(pool.clone(), test_settings(&db_url));
    let app = build_router(state.clone());
    let (owner_tok, _) = bind_device_and_login(&app, &state).await;
    (tmp, pool, state, app, owner_tok)
}

#[tokio::test]
async fn test_shared_signal_dedup_featured_and_user_isolation() {
    let (_tmp, pool, _state, app, owner_tok) = setup_multi_user_app().await;
    let (_alice_id, alice_tok, _) = enroll_member(&app, &owner_tok, "Alice", json!({})).await;
    let (_bob_id, bob_tok, _) = enroll_member(&app, &owner_tok, "Bob", json!({})).await;

    let hl_addr = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    // Alice adds a Hyperliquid trader with private alias
    let a_create = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/traders")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "exchange": "hyperliquid",
                        "unique_code": hl_addr,
                        "nick_name": "AliceHL"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(a_create.status().is_success(), "alice create trader status={}", a_create.status());
    let a_created: Value =
        serde_json::from_slice(&a_create.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let trader_id = a_created["data"]["id"].as_i64().unwrap();

    let count_after_alice: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM monitored_traders WHERE is_deleted = 0")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count_after_alice, 1);

    // Bob does NOT see Alice's private trader and gets 404 on positions
    let b_list = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/traders")
                .header(header::AUTHORIZATION, format!("Bearer {bob_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(b_list.status(), StatusCode::OK);
    let b_json: Value =
        serde_json::from_slice(&b_list.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(b_json["data"]["total"], 0);

    let b_pos = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/traders/{trader_id}/positions"))
                .header(header::AUTHORIZATION, format!("Bearer {bob_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(b_pos.status(), StatusCode::NOT_FOUND);

    // Bob subscribes to the same (exchange, unique_code) -> deduplicated to 1 monitored_traders row
    let b_create = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/traders")
                .header(header::AUTHORIZATION, format!("Bearer {bob_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "exchange": "hyperliquid",
                        "unique_code": hl_addr,
                        "nick_name": "BobHL"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(b_create.status().is_success());
    let b_created: Value =
        serde_json::from_slice(&b_create.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(b_created["data"]["id"].as_i64().unwrap(), trader_id);

    let count_after_bob: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM monitored_traders WHERE is_deleted = 0")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count_after_bob, 1);

    // Owner marks as Featured Trader -> visible to Bob -> unfeatures
    let feat_add = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/admin/featured-traders")
                .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "trader_id": trader_id }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(feat_add.status(), StatusCode::OK);

    let feat_list = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/traders/featured")
                .header(header::AUTHORIZATION, format!("Bearer {bob_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(feat_list.status(), StatusCode::OK);
    let feat_json: Value =
        serde_json::from_slice(&feat_list.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(feat_json["data"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(feat_json["data"]["items"][0]["subscribed"], true);

    let feat_del = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/admin/featured-traders/{trader_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(feat_del.status(), StatusCode::OK);

    // Alice deletes her subscription -> Bob still active -> polling stays on
    let a_del = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/traders/{trader_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(a_del.status(), StatusCode::OK);
    let active_after_alice: i64 =
        sqlx::query_scalar("SELECT is_active FROM monitored_traders WHERE id = ?1")
            .bind(trader_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(active_after_alice, 1);

    // Bob deletes his subscription -> zero subscribers -> polling stops
    let b_del = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/traders/{trader_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {bob_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(b_del.status(), StatusCode::OK);
    let active_after_bob: i64 =
        sqlx::query_scalar("SELECT is_active FROM monitored_traders WHERE id = ?1")
            .bind(trader_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(active_after_bob, 0);

    pool.close().await;
}

#[tokio::test]
async fn test_exchange_credential_encryption_and_409_collision_guard() {
    let (_tmp, pool, _state, app, owner_tok) = setup_multi_user_app().await;
    let (alice_id, alice_tok, _) = enroll_member(&app, &owner_tok, "Alice", json!({})).await;
    let (_bob_id, bob_tok, _) = enroll_member(&app, &owner_tok, "Bob", json!({})).await;

    let save_alice = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/me/credentials")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "exchange_binance": {
                            "api_key": "BN_SHARED_KEY_001",
                            "secret_key": "BN_SECRET_001"
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(save_alice.status(), StatusCode::OK);

    // Raw DB value must be AES-256-GCM encrypted (no plaintext leak)
    let raw_db: String = sqlx::query_scalar(
        "SELECT value_json FROM user_configs WHERE user_id = ?1 AND key = 'exchange.binance'",
    )
    .bind(&alice_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(raw_db.contains("enc:v1:"));
    assert!(!raw_db.contains("BN_SHARED_KEY_001"));
    assert!(!raw_db.contains("BN_SECRET_001"));

    // GET masks secrets
    let get_alice = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/me/credentials")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_alice.status(), StatusCode::OK);
    let get_body = String::from_utf8(
        get_alice.into_body().collect().await.unwrap().to_bytes().to_vec(),
    )
    .unwrap();
    assert!(get_body.contains("\"configured\":true"));
    assert!(!get_body.contains("BN_SECRET_001"));

    // Bob trying to bind the same API key gets 409 Conflict
    let bob_conflict = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/me/credentials")
                .header(header::AUTHORIZATION, format!("Bearer {bob_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "exchange_binance": {
                            "api_key": "BN_SHARED_KEY_001",
                            "secret_key": "BN_SECRET_002"
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bob_conflict.status(), StatusCode::CONFLICT);

    // Alice clears her credentials -> Bob can now claim it
    let clear_alice = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/me/credentials")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "exchange_binance": { "clear_credentials": true }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(clear_alice.status(), StatusCode::OK);

    let bob_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/me/credentials")
                .header(header::AUTHORIZATION, format!("Bearer {bob_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "exchange_binance": {
                            "api_key": "BN_SHARED_KEY_001",
                            "secret_key": "BN_SECRET_002"
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bob_ok.status(), StatusCode::OK);

    // Hyperliquid credential encryption, signer derivation, 409 guard, and live /info test
    const TEST_PK_1: &str = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
    const TEST_SIGNER_1: &str = "0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266";
    const TEST_WALLET_1: &str = "0x70997970c51812dc3a010c7d01b50e0d17dc79c8";

    let hl_stub = axum::Router::new().route(
        "/info",
        axum::routing::post(|axum::Json(body): axum::Json<Value>| async move {
            match body["type"].as_str().unwrap_or("") {
                "clearinghouseState" => axum::Json(json!({
                    "marginSummary": { "accountValue": "12345.67" },
                    "assetPositions": []
                })),
                "extraAgents" => axum::Json(json!([
                    { "name": "coinsent", "address": TEST_SIGNER_1 }
                ])),
                _ => axum::Json(json!({})),
            }
        }),
    );
    let hl_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hl_info_url = format!("http://{}/info", hl_listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(hl_listener, hl_stub).await;
    });

    let hl_save = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/me/credentials")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "exchange_hyperliquid": {
                            "wallet_address": TEST_WALLET_1,
                            "private_key": TEST_PK_1,
                            "info_url": hl_info_url
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(hl_save.status(), StatusCode::OK);
    let hl_save_json: Value =
        serde_json::from_slice(&hl_save.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(hl_save_json["data"]["exchange_hyperliquid"]["configured"], true);
    assert_eq!(hl_save_json["data"]["exchange_hyperliquid"]["signer_address"], TEST_SIGNER_1);
    assert!(!hl_save_json.to_string().contains("ac0974bec39a"));

    let raw_db_hl: String = sqlx::query_scalar(
        "SELECT value_json FROM user_configs WHERE user_id = ?1 AND key = 'exchange.hyperliquid'",
    )
    .bind(&alice_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(raw_db_hl.contains("enc:v1:"));
    assert!(!raw_db_hl.contains("ac0974bec39a"));

    let bob_hl_conflict = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/me/credentials")
                .header(header::AUTHORIZATION, format!("Bearer {bob_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "exchange_hyperliquid": {
                            "wallet_address": TEST_WALLET_1,
                            "private_key": "0x59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d"
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bob_hl_conflict.status(), StatusCode::CONFLICT);

    let hl_test = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/me/credentials/test-exchange")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(hl_test.status(), StatusCode::OK);
    let hl_test_json: Value =
        serde_json::from_slice(&hl_test.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(hl_test_json["data"]["hyperliquid"]["ok"], true);
    assert_eq!(hl_test_json["data"]["hyperliquid"]["agent_authorized"], true);
    assert_eq!(hl_test_json["data"]["hyperliquid"]["account_value_usd"], "12345.67");

    pool.close().await;
}

#[tokio::test]
async fn test_global_pause_blocks_open_and_exempts_reduce_close() {
    let (_tmp, pool, state, app, owner_tok) = setup_multi_user_app().await;
    let (alice_id, alice_tok, _) = enroll_member(&app, &owner_tok, "Alice", json!({})).await;

    let pause_on = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/admin/global-pause")
                .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "paused": true, "reason": "maintenance" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pause_on.status(), StatusCode::OK);

    let me_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/me")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(me_resp.status(), StatusCode::OK);
    let me_json: Value =
        serde_json::from_slice(&me_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(me_json["data"]["global_pause"]["paused"], true);
    assert_eq!(me_json["data"]["global_pause"]["reason"], "maintenance");
    assert_eq!(me_json["data"]["pairing_mode_env_active"], false);

    match state.risk.evaluate_pre_trade_for(&alice_id, false).await {
        RiskVerdict::Reject { code, .. } => assert_eq!(code, "GLOBAL_PAUSED"),
        other => panic!("expected GLOBAL_PAUSED, got {other:?}"),
    }
    assert_eq!(
        state.risk.evaluate_pre_trade_for(&alice_id, true).await,
        RiskVerdict::Approve
    );

    let pause_off = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/admin/global-pause")
                .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "paused": false }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pause_off.status(), StatusCode::OK);
    assert_eq!(
        state.risk.evaluate_pre_trade_for(&alice_id, false).await,
        RiskVerdict::Approve
    );

    pool.close().await;
}

#[tokio::test]
async fn test_per_user_isolation_webhooks_quotas_and_retention_pruning() {
    let (_tmp, pool, _state, app, owner_tok) = setup_multi_user_app().await;
    let (alice_id, alice_tok, _) = enroll_member(
        &app,
        &owner_tok,
        "Alice",
        json!({ "quota_max_martin_slots": 1 }),
    )
    .await;
    let (_bob_id, bob_tok, _) = enroll_member(&app, &owner_tok, "Bob", json!({})).await;

    // 1. Copy rules isolation
    for (tok, dir) in [(&alice_tok, "LONG_ONLY"), (&bob_tok, "SHORT_ONLY")] {
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/v1/copytrade/rules")
                    .header(header::AUTHORIZATION, format!("Bearer {tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "direction_filter": dir,
                            "symbol_whitelist": [],
                            "symbol_blacklist": []
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
    }
    let a_rules = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/copytrade/rules")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let a_rules_json: Value =
        serde_json::from_slice(&a_rules.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(a_rules_json["data"]["direction_filter"], "LONG_ONLY");

    let b_rules = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/copytrade/rules")
                .header(header::AUTHORIZATION, format!("Bearer {bob_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let b_rules_json: Value =
        serde_json::from_slice(&b_rules.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(b_rules_json["data"]["direction_filter"], "SHORT_ONLY");

    // 2. Martin endpoints & martin_conflict plugin are strictly owner-only
    for (method, uri, body) in [
        ("GET", "/api/v1/martin/slots", None),
        ("POST", "/api/v1/martin/slots", Some(json!({ "symbol": "SOLUSDT" }))),
        ("GET", "/api/v1/martin/state", None),
        ("POST", "/api/v1/martin/pause", None),
        ("POST", "/api/v1/martin/resume", None),
        ("POST", "/api/v1/martin/backtest", Some(json!({}))),
        ("GET", "/api/v1/martin/klines", None),
        ("POST", "/api/v1/martin/emergency-close", None),
    ] {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"));
        let req_body = if let Some(b) = body {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(b.to_string())
        } else {
            Body::empty()
        };
        let resp = app.clone().oneshot(builder.body(req_body).unwrap()).await.unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "member must receive 403 for {method} {uri}"
        );
    }

    for uri in ["/api/v1/martin/state", "/api/v1/martin/slots"] {
        let owner_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(owner_resp.status(), StatusCode::OK, "owner should access {uri}");
    }

    let member_plugins = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/me/plugins")
                .header(header::AUTHORIZATION, format!("Bearer {bob_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(member_plugins.status(), StatusCode::OK);
    let member_plugins_json: Value =
        serde_json::from_slice(&member_plugins.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert!(
        !member_plugins_json["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "risk.martin_conflict"),
        "member /api/v1/me/plugins must exclude risk.martin_conflict"
    );

    let member_mc_put = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/me/plugins/risk.martin_conflict")
                .header(header::AUTHORIZATION, format!("Bearer {bob_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "enabled": false }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(member_mc_put.status(), StatusCode::FORBIDDEN);

    let owner_plugins = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/me/plugins")
                .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(owner_plugins.status(), StatusCode::OK);
    let owner_plugins_json: Value =
        serde_json::from_slice(&owner_plugins.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert!(
        owner_plugins_json["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "risk.martin_conflict"),
        "owner /api/v1/me/plugins must still include risk.martin_conflict"
    );

    // 3. Per-user webhook routes alert exclusively to Alice
    let wh_rot = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/me/webhook/rotate")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(wh_rot.status(), StatusCode::OK);
    let wh_json: Value =
        serde_json::from_slice(&wh_rot.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let wh_token = wh_json["data"]["webhook_token"].as_str().unwrap();
    let wh_secret = wh_json["data"]["secret"].as_str().unwrap();

    let wh_post = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/webhooks/signal/{wh_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-webhook-secret", wh_secret)
                .body(Body::from(
                    json!({
                        "source": "tv_test",
                        "action": "OPEN",
                        "symbol": "BTCUSDT",
                        "side": "long",
                        "price": "65000",
                        "signal_id": "sig_alice_1"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(wh_post.status(), StatusCode::ACCEPTED);

    let alice_alerts: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM app_notifications WHERE user_id = ?1")
            .bind(&alice_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(alice_alerts, 1);

    let b_alerts = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/alerts")
                .header(header::AUTHORIZATION, format!("Bearer {bob_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let b_alerts_json: Value =
        serde_json::from_slice(&b_alerts.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(b_alerts_json["data"]["items"].as_array().unwrap().len(), 0);

    // 4. App snapshot hides r2_backup for Members
    let snap_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/app/snapshot")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(snap_resp.status(), StatusCode::OK);
    let snap_json: Value =
        serde_json::from_slice(&snap_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(snap_json["data"]["is_owner"], false);
    assert!(snap_json["data"].get("r2_backup").is_none());
    assert!(snap_json["data"]["metrics"].get("order_success_rate_pct").is_some());
    assert!(snap_json["data"]["metrics"]["order_success_rate_pct"].is_null());
    assert!(snap_json["data"]["metrics"]["ws_connected"].is_boolean());
    assert_eq!(snap_json["data"]["metrics"]["okx_poll_errors"], 0);

    assert_eq!(snap_json["data"]["martin"]["running"], false);
    assert_eq!(snap_json["data"]["martin"]["paused"], true);
    assert_eq!(snap_json["data"]["martin"]["symbol"], "");

    let ms_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/martin/state")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ms_resp.status(), StatusCode::FORBIDDEN);

    // 5. Per-user retention pruning: Owner 105 -> 100, Alice 5 -> 5
    let now_str = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT OR IGNORE INTO monitored_traders (id, user_id, exchange, unique_code, nick_name, is_active, poll_interval, created_at, updated_at, is_deleted) VALUES (1, 'owner', 'okx', 'PRUNE_T1', 'PruneTrader', 1, 5, ?1, ?1, 0)",
    )
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();
    for i in 0..105 {
        sqlx::query(
            "INSERT INTO copy_trade_positions (user_id, trader_id, sub_pos_id, inst_id, binance_symbol, side, binance_qty, open_price, leverage, notional_usd, status, created_at, updated_at, is_deleted) VALUES ('owner', 1, ?1, 'BTC-USDT-SWAP', 'BTCUSDT', 'long', '0.01', '60000', 10, '600', 'closed', ?2, ?2, 0)",
        )
        .bind(format!("own_closed_{i}"))
        .bind(&now_str)
        .execute(&pool)
        .await
        .unwrap();
    }
    for i in 0..5 {
        sqlx::query(
            "INSERT INTO copy_trade_positions (user_id, trader_id, sub_pos_id, inst_id, binance_symbol, side, binance_qty, open_price, leverage, notional_usd, status, created_at, updated_at, is_deleted) VALUES (?1, 1, ?2, 'ETH-USDT-SWAP', 'ETHUSDT', 'long', '0.1', '3000', 10, '300', 'closed', ?3, ?3, 0)",
        )
        .bind(&alice_id)
        .bind(format!("alice_closed_{i}"))
        .bind(&now_str)
        .execute(&pool)
        .await
        .unwrap();
    }
    prune_historical_tables(&pool).await;

    let owner_left: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM copy_trade_positions WHERE user_id = 'owner'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let alice_left: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM copy_trade_positions WHERE user_id = ?1")
            .bind(&alice_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(owner_left, 100);
    assert_eq!(alice_left, 5);

    pool.close().await;
}

#[tokio::test]
async fn test_suspend_member_pauses_automation_without_closing_positions_and_privacy_card() {
    let (_tmp, pool, _state, app, owner_tok) = setup_multi_user_app().await;
    let (alice_id, alice_tok, _) = enroll_member(&app, &owner_tok, "Alice", json!({})).await;
    let now_str = chrono::Utc::now().to_rfc3339();

    // Seed unpaused automation + open position for Alice
    sqlx::query(
        "INSERT OR IGNORE INTO monitored_traders (id, user_id, exchange, unique_code, nick_name, is_active, poll_interval, created_at, updated_at, is_deleted) VALUES (1, 'owner', 'okx', 'SUSP_T1', 'SuspTrader', 1, 5, ?1, ?1, 0)",
    )
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO risk_limits (user_id, manual_paused, updated_at) VALUES (?1, 0, ?2) ON CONFLICT(user_id) DO UPDATE SET manual_paused = 0",
    )
    .bind(&alice_id)
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO martin_slots (slot_id, user_id, symbol, config_json, paused, state, cycle_id, created_at, updated_at) VALUES (?1, ?2, 'DOGEUSDT', '{}', 0, 'IDLE', 0, ?3, ?3)",
    )
    .bind(format!("{alice_id}_dogeusdt"))
    .bind(&alice_id)
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO copy_trade_positions (user_id, trader_id, sub_pos_id, inst_id, binance_symbol, side, binance_qty, open_price, leverage, notional_usd, status, created_at, updated_at, is_deleted) VALUES (?1, 1, 'alice_open_1', 'SOL-USDT-SWAP', 'SOLUSDT', 'long', '1', '150', 5, '150', 'open', ?2, ?2, 0)",
    )
    .bind(&alice_id)
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();

    // Owner suspends Alice
    let susp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/admin/users/{alice_id}/suspend"))
                .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(susp.status(), StatusCode::OK);

    // Alice's token is immediately invalid
    let me_after = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/me")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(me_after.status(), StatusCode::UNAUTHORIZED);

    // Automation paused, open position untouched
    let risk_paused: i64 =
        sqlx::query_scalar("SELECT manual_paused FROM risk_limits WHERE user_id = ?1")
            .bind(&alice_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let martin_paused: i64 =
        sqlx::query_scalar("SELECT paused FROM martin_slots WHERE user_id = ?1")
            .bind(&alice_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let pos_status: String =
        sqlx::query_scalar("SELECT status FROM copy_trade_positions WHERE user_id = ?1 AND sub_pos_id = 'alice_open_1'")
            .bind(&alice_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(risk_paused, 1);
    assert_eq!(martin_paused, 1);
    assert_eq!(pos_status, "open");

    // Owner's user card stays strictly privacy-safe
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/admin/users")
                .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let list_json: Value =
        serde_json::from_slice(&list_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let alice_card = list_json["data"]["users"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["id"].as_str() == Some(alice_id.as_str()))
        .unwrap();
    let card_str = alice_card.to_string();
    for forbidden in [
        "wallet_balance",
        "realized_pnl",
        "unrealized_pnl",
        "binance_symbol",
        "SOLUSDT",
        "api_key",
        "secret_key",
    ] {
        assert!(!card_str.contains(forbidden), "privacy leak detected: {forbidden} in {card_str}");
    }

    pool.close().await;
}

#[tokio::test]
async fn test_member_independent_auto_copytrade_open_add_close_and_notification_isolation() {
    let (_tmp, pool, state, app, owner_tok) = setup_multi_user_app().await;
    let (alice_id, alice_tok, _) = enroll_member(&app, &owner_tok, "Alice", json!({})).await;

    // 1. Alice subscribes to a shared trader (unique_code = "TRADER_BN_1").
    let trader_code = "TRADER_BN_1";
    let now_str = Utc::now().to_rfc3339();
    let trader_id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO monitored_traders (
            user_id, slot_no, exchange, unique_code, nick_name, is_active, poll_interval,
            is_featured, created_at, updated_at, is_deleted
        ) VALUES ('owner', 1, 'binance_lead', ?1, 'AlphaLead', 1, 10, 1, ?2, ?2, 0)
        RETURNING id
        "#,
    )
    .bind(trader_code)
    .bind(&now_str)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO trader_subscriptions (user_id, trader_id, slot_no, alias, alert_enabled, copy_enabled, is_active, created_at, updated_at)
        VALUES (?1, ?2, 1, 'AlphaLead', 1, 1, 1, ?3, ?3)
        "#,
    )
    .bind(&alice_id)
    .bind(trader_id)
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();

    // 2. Owner is NOT targeting trader_code; Alice enables her own fixed_notional=50 strategy.
    assert!(!state.copytrade.is_trader_target(trader_code));
    let strat_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/me/copytrade/strategy")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "enabled": true,
                        "target_trader_codes": [trader_code],
                        "sizing_mode": "fixed_notional",
                        "fixed_notional_usd": 50.0,
                        "margin_type": "CROSSED",
                        "max_open_age_sec": 300,
                        "below_min_action": "CLAMP_MIN",
                        "leverage_mode": "FIXED",
                        "fixed_leverage": 10
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(strat_resp.status(), StatusCode::OK);

    // 3. Inject isolated FakeBinance client for Alice.
    let alice_bn = Arc::new(FakeBinance::new());
    state
        .user_runtimes
        .register_test_binance_client(&alice_id, alice_bn.clone())
        .await;

    let alice_ct = state
        .user_runtimes
        .get_or_build_copytrade(&alice_id)
        .await
        .expect("alice copytrade runtime must exist");
    let now_ms = Utc::now().timestamp_millis();

    // OPEN
    let open_ev = PositionEvent {
        id: 1,
        dedup_id: "mu_open_1".to_string(),
        trader_id,
        sub_pos_id: "bn_BTCUSDT_long".to_string(),
        event_type: "OPEN".to_string(),
        inst_id: "BTCUSDT".to_string(),
        pos_side: "long".to_string(),
        trigger_price: Decimal::from(60_000),
        current_price: Some(Decimal::from(60_000)),
        pos_size: Some(Decimal::from_str("0.5").unwrap()),
        raw_data: Some(json!({ "pos": "0.5", "signal_time_ms": now_ms, "open_time_ms": now_ms })),
        notify_status: "PENDING".to_string(),
        notify_error: None,
        sent_at: None,
        created_at: Utc::now(),
    };
    alice_ct.process_event(&open_ev, trader_code, "AlphaLead").await;
    assert_eq!(alice_bn.orders.lock().await.len(), 1, "Alice must place OPEN order");

    // ADD
    let add_ev = PositionEvent {
        id: 2,
        dedup_id: "mu_add_1".to_string(),
        event_type: "ADD".to_string(),
        raw_data: Some(json!({ "pos": "1.0", "prev_size": "0.5", "cur_size": "1.0", "signal_time_ms": now_ms })),
        ..open_ev.clone()
    };
    alice_ct.process_event(&add_ev, trader_code, "AlphaLead").await;
    assert_eq!(alice_bn.orders.lock().await.len(), 2, "Alice must place ADD order");

    // CLOSE
    let close_ev = PositionEvent {
        id: 3,
        dedup_id: "mu_close_1".to_string(),
        event_type: "CLOSE".to_string(),
        ..open_ev.clone()
    };
    alice_ct.process_event(&close_ev, trader_code, "AlphaLead").await;
    assert_eq!(alice_bn.orders.lock().await.len(), 3, "Alice must place CLOSE order");

    // DB rows strictly scoped to Alice (0 rows for Owner/'default')
    let alice_pos_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM copy_trade_positions WHERE user_id = ?1 AND status = 'closed'",
    )
    .bind(&alice_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let owner_pos_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM copy_trade_positions WHERE user_id IN ('owner', 'default')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let alice_ord_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM copy_trade_orders WHERE user_id = ?1")
            .bind(&alice_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let owner_ord_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM copy_trade_orders WHERE user_id IN ('owner', 'default')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(alice_pos_cnt, 1);
    assert_eq!(owner_pos_cnt, 0);
    assert_eq!(alice_ord_cnt, 3);
    assert_eq!(owner_ord_cnt, 0);

    // Copytrade alerts go exclusively to Alice, never to Owner
    let alice_alerts: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM app_notifications WHERE user_id = ?1")
            .bind(&alice_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let owner_alerts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM app_notifications WHERE user_id IN ('owner', 'default')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(alice_alerts >= 3, "expected Alice copytrade alerts >= 3, got {alice_alerts}");
    assert_eq!(owner_alerts, 0, "Owner must not receive Alice copytrade alerts");

    pool.close().await;
}

#[tokio::test]
async fn test_member_close_exempt_from_disable_and_pause_guards() {
    let (_tmp, pool, state, app, owner_tok) = setup_multi_user_app().await;
    let (alice_id, alice_tok, _) = enroll_member(&app, &owner_tok, "Alice", json!({})).await;
    let trader_code = "TRADER_EXEMPT_1";
    let now_str = Utc::now().to_rfc3339();
    let trader_id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO monitored_traders (
            user_id, slot_no, exchange, unique_code, nick_name, is_active, poll_interval,
            is_featured, created_at, updated_at, is_deleted
        ) VALUES ('owner', 1, 'okx', ?1, 'ExemptTrader', 1, 10, 1, ?2, ?2, 0)
        RETURNING id
        "#,
    )
    .bind(trader_code)
    .bind(&now_str)
    .fetch_one(&pool)
    .await
    .unwrap();

    // Seed an open position for Alice while her copytrade is enabled.
    let strat_on = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/me/copytrade/strategy")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "enabled": true,
                        "target_trader_codes": [trader_code],
                        "sizing_mode": "fixed_notional",
                        "fixed_notional_usd": 50.0,
                        "max_open_age_sec": 300
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(strat_on.status(), StatusCode::OK);

    let alice_bn = Arc::new(FakeBinance::new());
    state
        .user_runtimes
        .register_test_binance_client(&alice_id, alice_bn.clone())
        .await;
    let now_ms = Utc::now().timestamp_millis();
    let open_ev = PositionEvent {
        id: 1,
        dedup_id: "ex_open_1".to_string(),
        trader_id,
        sub_pos_id: "okx_ETHUSDT_long".to_string(),
        event_type: "OPEN".to_string(),
        inst_id: "ETH-USDT-SWAP".to_string(),
        pos_side: "long".to_string(),
        trigger_price: Decimal::from(3_000),
        current_price: Some(Decimal::from(3_000)),
        pos_size: Some(Decimal::ONE),
        raw_data: Some(json!({ "pos": "1", "signal_time_ms": now_ms })),
        notify_status: "PENDING".to_string(),
        notify_error: None,
        sent_at: None,
        created_at: Utc::now(),
    };
    state
        .user_runtimes
        .get_or_build_copytrade(&alice_id)
        .await
        .unwrap()
        .process_event(&open_ev, trader_code, "ExemptTrader")
        .await;
    assert_eq!(alice_bn.orders.lock().await.len(), 1);

    // Disable Alice's copytrade AND enable both manual pause and Global Pause.
    let strat_off = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/me/copytrade/strategy")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "enabled": false, "target_trader_codes": [] }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(strat_off.status(), StatusCode::OK);
    let _ = state.risk.set_manual_paused_for(&alice_id, true).await;
    let _ = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/admin/system/global-pause")
                .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "paused": true }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();

    // Safety-exempt CLOSE must still close Alice's open position!
    let close_ev = PositionEvent {
        id: 2,
        dedup_id: "ex_close_1".to_string(),
        event_type: "CLOSE".to_string(),
        ..open_ev
    };
    state
        .user_runtimes
        .get_or_build_copytrade(&alice_id)
        .await
        .unwrap()
        .process_event(&close_ev, trader_code, "ExemptTrader")
        .await;
    assert_eq!(alice_bn.orders.lock().await.len(), 2, "CLOSE must bypass disable/pause guards");
    let st: String = sqlx::query_scalar(
        "SELECT status FROM copy_trade_positions WHERE user_id = ?1 AND sub_pos_id = 'okx_ETHUSDT_long'",
    )
    .bind(&alice_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(st, "closed");

    pool.close().await;
}

#[tokio::test]
async fn test_cross_tenant_risk_martingale_isolation_and_member_emergency_close() {
    let (_tmp, pool, state, app, owner_tok) = setup_multi_user_app().await;
    let (alice_id, alice_tok, _) = enroll_member(&app, &owner_tok, "Alice", json!({})).await;
    let now_str = Utc::now().to_rfc3339();

    // 1. Owner has an active Martingale slot on BTCUSDT AND a large BTCUSDT copy position + daily loss.
    let trader_id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO monitored_traders (
            user_id, slot_no, exchange, unique_code, nick_name, is_active, poll_interval,
            is_featured, created_at, updated_at, is_deleted
        ) VALUES ('owner', 1, 'binance_lead', 'SHARED_RISK_T', 'SharedT', 1, 10, 1, ?1, ?1, 0)
        RETURNING id
        "#,
    )
    .bind(&now_str)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO martin_slots (
            slot_id, user_id, symbol, config_json, paused, state, cycle_id,
            initial_entry_price, last_tp_qty, last_tp_price, grid_placed, grid_filled_count,
            created_at, updated_at
        ) VALUES ('slot_owner_btc', 'owner', 'BTCUSDT', '{}', 0, 'ACTIVE', 1, '60000', '0', '0', 0, 0, ?1, ?1)
        "#,
    )
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO copy_trade_positions (
            user_id, trader_id, sub_pos_id, inst_id, binance_symbol, side,
            binance_qty, open_price, leverage, notional_usd, status,
            created_at, updated_at, is_deleted
        ) VALUES ('default', ?1, 'owner_big_btc', 'BTCUSDT', 'BTCUSDT', 'long', '1', '60000', 10, '60000', 'open', ?2, ?2, 0)
        "#,
    )
    .bind(trader_id)
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO copy_trade_positions (
            user_id, trader_id, sub_pos_id, inst_id, binance_symbol, side,
            binance_qty, open_price, close_price, leverage, notional_usd, status,
            realized_pnl, closed_at, created_at, updated_at, is_deleted
        ) VALUES ('default', ?1, 'owner_loss_today', 'BTCUSDT', 'BTCUSDT', 'long', '1', '60000', '50000', 10, '60000', 'closed', '-10000', ?2, ?2, ?2, 0)
        "#,
    )
    .bind(trader_id)
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();

    // Configure strict exposure & daily loss limits for Alice (100U / 50U).
    let _ = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/me/plugins/risk.exposure_guard")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "enabled": true, "config": { "max_symbol_exposure_usd": 100.0, "max_total_exposure_usd": 100.0 } }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let _ = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/me/plugins/risk.daily_loss_guard")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "enabled": true, "config": { "max_daily_loss_usd": 50.0, "auto_trip_circuit": true } }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let ctx = okx_sentinel_backend::plugins::RiskCheckContext {
        trader_id,
        binance_symbol: "BTCUSDT".to_string(),
        pos_side: "short".to_string(),
        order_side: "SELL".to_string(),
        order_notional_usd: Decimal::from(50),
        reduce_only: false,
        event_type: "OPEN".to_string(),
    };
    assert_eq!(
        state.risk.evaluate_pre_trade_ctx_for(&alice_id, &ctx).await,
        RiskVerdict::Approve,
        "Owner's Martingale slot, exposure, and daily loss must NOT block Alice"
    );

    // 2. Member emergency close closes ONLY Alice's live position via Alice's client.
    let alice_bn = Arc::new(FakeBinance::new());
    alice_bn
        .live_positions
        .lock()
        .await
        .insert("ETHUSDT".to_string(), Decimal::from(1));
    state
        .user_runtimes
        .register_test_binance_client(&alice_id, alice_bn.clone())
        .await;
    sqlx::query(
        r#"
        INSERT INTO copy_trade_positions (
            user_id, trader_id, sub_pos_id, inst_id, binance_symbol, side,
            binance_qty, open_price, leverage, notional_usd, status,
            created_at, updated_at, is_deleted
        ) VALUES (?1, ?2, 'alice_emg_eth', 'ETHUSDT', 'ETHUSDT', 'long', '1', '3000', 10, '3000', 'open', ?3, ?3, 0)
        "#,
    )
    .bind(&alice_id)
    .bind(trader_id)
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap();

    let emg_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/copytrade/emergency-close")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(emg_resp.status(), StatusCode::OK);
    let emg_json: Value =
        serde_json::from_slice(&emg_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(emg_json["data"]["closed"].as_array().unwrap().len(), 1);
    assert_eq!(alice_bn.orders.lock().await.len(), 1);

    // Owner's open position must remain completely untouched.
    let owner_open: String = sqlx::query_scalar(
        "SELECT status FROM copy_trade_positions WHERE user_id = 'default' AND sub_pos_id = 'owner_big_btc'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(owner_open, "open");

    pool.close().await;
}
