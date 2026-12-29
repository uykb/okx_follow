mod common;

use common::*;

async fn enroll_with_code(
    app: &axum::Router,
    enrollment_code: &str,
    device_name: &str,
) -> (StatusCode, Value, TestDeviceKey) {
    let key = TestDeviceKey::generate();
    let challenge = issue_auth_challenge(app).await;
    let signature = key.sign(&challenge);
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/enroll-device")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "enrollment_code": enrollment_code,
                        "public_key": key.public_key_b64,
                        "challenge": challenge,
                        "signature": signature,
                        "device_name": device_name,
                        "platform": "android",
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let body: Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    (status, body, key)
}

#[tokio::test]
async fn multi_user_enrollment_device_cap_rbac_and_isolation() {
    let tmp = tempfile::tempdir().unwrap();
    let db_url = format!("sqlite://{}", tmp.path().join("mu_auth.db").to_string_lossy());
    let pool = create_pool(&db_url).await.unwrap();
    let state = AppState::build(pool.clone(), test_settings(&db_url));
    let app = build_router(state.clone());

    // 1. Bootstrap pair Instance Owner
    let (owner_tok, _owner_key) = bind_device_and_login(&app, &state).await;

    // 2. Owner creates Member Alice with max_devices = 2
    let create_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/admin/users")
                .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "display_name": "Alice",
                        "quota_max_devices": 2
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_resp.status(), StatusCode::OK);
    let create_json: Value =
        serde_json::from_slice(&create_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    let alice_id = create_json["data"]["user"]["id"].as_str().unwrap().to_string();
    let onboard_code = create_json["data"]["enrollment_code"]
        .as_str()
        .unwrap()
        .to_string();

    // 3. Alice enrolls device #1 with onboard code
    let (st1, body1, alice_key1) = enroll_with_code(&app, &onboard_code, "Alice Phone").await;
    assert_eq!(st1, StatusCode::OK);
    let alice_tok1 = body1["data"]["token"].as_str().unwrap().to_string();
    let alice_dev1_id = body1["data"]["device_id"].as_str().unwrap().to_string();
    assert_eq!(body1["data"]["role"], "member");
    assert_eq!(body1["data"]["is_owner"], false);

    // Reusing the same single-use code must fail.
    let (st_reuse, _, _) = enroll_with_code(&app, &onboard_code, "Replay").await;
    assert_eq!(st_reuse, StatusCode::UNAUTHORIZED);

    // 4. Alice generates a 10m self-link code & enrolls device #2
    let link_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/devices/enrollment-code")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok1}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(link_resp.status(), StatusCode::OK);
    let link_json: Value =
        serde_json::from_slice(&link_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let self_code = link_json["data"]["enrollment_code"].as_str().unwrap().to_string();

    let (st2, body2, _alice_key2) = enroll_with_code(&app, &self_code, "Alice Web").await;
    assert_eq!(st2, StatusCode::OK);
    let alice_tok2 = body2["data"]["token"].as_str().unwrap().to_string();
    assert_ne!(alice_dev1_id, body2["data"]["device_id"].as_str().unwrap());

    // Device cap (2) blocks generating a 3rd link code.
    let cap_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/devices/enrollment-code")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok1}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cap_resp.status(), StatusCode::CONFLICT);

    // 5. Alice logs in again via hardware Challenge-Response
    let ch = issue_auth_challenge(&app).await;
    let login_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/device-login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "public_key": alice_key1.public_key_b64,
                        "challenge": ch,
                        "signature": alice_key1.sign(&ch),
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login_resp.status(), StatusCode::OK);

    // 6. RBAC: Member gets 403 on all owner/admin endpoints, 200 on self & app-update
    for (method, path) in [
        ("GET", "/api/v1/admin/users"),
        ("GET", "/api/v1/admin/global-pause"),
        ("GET", "/api/v1/system/diagnostics"),
        ("POST", "/api/v1/system/backup"),
        ("GET", "/api/v1/system/config"),
        ("GET", "/api/v1/system/audit-logs"),
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header(header::AUTHORIZATION, format!("Bearer {alice_tok1}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "member must get 403 on {method} {path}"
        );
    }

    for path in [
        "/api/auth/me",
        "/api/v1/auth/devices",
        "/api/v1/system/app-update",
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .header(header::AUTHORIZATION, format!("Bearer {alice_tok1}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "member must get 200 on {path}"
        );
    }

    // 7. Member logout does NOT affect Owner or Member device #2
    let logout_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/logout")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok1}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(logout_resp.status(), StatusCode::OK);
    let me_owner = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/me")
                .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(me_owner.status(), StatusCode::OK);

    // 8. Owner PAIRING_MODE=1 recovery replaces Owner device WITHOUT revoking Alice's session
    let (owner_tok_new, _owner_key2) = bind_device_and_login(&app, &state).await;
    let alice_still_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/me")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok2}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(alice_still_ok.status(), StatusCode::OK);

    // 9. Owner toggles Global Pause -> visible in both Owner and Member /api/auth/me
    let gp_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/admin/global-pause")
                .header(header::AUTHORIZATION, format!("Bearer {owner_tok_new}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "paused": true, "reason": "maintenance" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(gp_resp.status(), StatusCode::OK);

    let alice_me_gp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/me")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok2}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let alice_me_json: Value =
        serde_json::from_slice(&alice_me_gp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(alice_me_json["data"]["global_pause"]["paused"], true);
    assert_eq!(alice_me_json["data"]["pairing_mode_env_active"], false);

    // 10. Suspend Alice -> invalidates session, pauses her risk_limits/martin_state, keeps Owner active
    let susp_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/admin/users/{alice_id}/suspend"))
                .header(header::AUTHORIZATION, format!("Bearer {owner_tok_new}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(susp_resp.status(), StatusCode::OK);

    let alice_after_susp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/me")
                .header(header::AUTHORIZATION, format!("Bearer {alice_tok2}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(alice_after_susp.status(), StatusCode::UNAUTHORIZED);

    let alice_paused: bool =
        sqlx::query_scalar("SELECT manual_paused FROM risk_limits WHERE user_id = ?1")
            .bind(&alice_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(alice_paused);

    // Resume Alice -> device login works again
    let res_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/admin/users/{alice_id}/resume"))
                .header(header::AUTHORIZATION, format!("Bearer {owner_tok_new}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res_resp.status(), StatusCode::OK);

    let ch2 = issue_auth_challenge(&app).await;
    let relogin = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/device-login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "public_key": alice_key1.public_key_b64,
                        "challenge": ch2,
                        "signature": alice_key1.sign(&ch2),
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(relogin.status(), StatusCode::OK);
}
