use axum::{
    extract::{Extension, Path, State},
    http::HeaderMap,
    routing::{delete, get, patch, post},
    Json, Router,
};
use chrono::{Duration, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;

use crate::{
    api::auth::{
        extract_client_ip, generate_enrollment_code, hash_enrollment_code, record_audit_log,
        AuthSession,
    },
    config_store::{
        upsert_pretty_config, DefaultQuotasConfig, GlobalPauseState, KEY_SYSTEM_GLOBAL_PAUSE,
        OWNER_USER_ID,
    },
    error::AppError,
    models::ResponseEnvelope,
    AppState,
};

const ONBOARD_CODE_TTL_HOURS: i64 = 24;
const RECOVERY_CODE_TTL_HOURS: i64 = 24;

fn generate_id(prefix: &str) -> String {
    let mut buf = [0u8; 8];
    getrandom::getrandom(&mut buf).expect("OS RNG failure");
    format!("{prefix}_{}", hex::encode(buf))
}

fn validate_optional_quota(val: Option<i64>, label: &str) -> Result<Option<i64>, AppError> {
    match val {
        None => Ok(None),
        Some(n) if (1..=500).contains(&n) => Ok(Some(n)),
        Some(_) => Err(AppError::bad_request(
            42200,
            format!("{label} 必须在 1 到 500 之间"),
        )),
    }
}

async fn build_user_card(
    state: &AppState,
    user_id: &str,
) -> Result<Option<Value>, AppError> {
    let row = sqlx::query(
        r#"
        SELECT id, display_name, role, status,
               quota_max_traders, quota_max_martin_slots, quota_max_price_alerts, quota_max_devices,
               created_at, updated_at, suspended_at
        FROM users
        WHERE id = ?1 AND status != 'deleted'
        LIMIT 1
        "#,
    )
    .bind(user_id)
    .fetch_optional(&state.pool)
    .await?;

    let Some(r) = row else {
        return Ok(None);
    };

    let defaults = state.config.default_quotas();
    let qt: Option<i64> = r.try_get("quota_max_traders").ok().flatten();
    let qm: Option<i64> = r.try_get("quota_max_martin_slots").ok().flatten();
    let qp: Option<i64> = r.try_get("quota_max_price_alerts").ok().flatten();
    let qd: Option<i64> = r.try_get("quota_max_devices").ok().flatten();

    // Strictly privacy-safe summary metrics: zero balances, symbols, PnL, orders, or secrets.
    let active_devices: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_devices WHERE user_id = ?1 AND revoked_at IS NULL",
    )
    .bind(user_id)
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);

    let trader_subscriptions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM trader_subscriptions WHERE user_id = ?1 AND is_active = 1",
    )
    .bind(user_id)
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);

    let active_copy_positions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM copy_trade_positions WHERE user_id = ?1 AND status = 'open' AND is_deleted = 0",
    )
    .bind(user_id)
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);

    let active_martin_slots: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM martin_slots WHERE user_id = ?1 AND paused = 0",
    )
    .bind(user_id)
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);

    let unread_error_alerts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM app_notifications WHERE user_id = ?1 AND read_at IS NULL AND severity IN ('error', 'critical')",
    )
    .bind(user_id)
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);

    let copytrade_paused: bool = sqlx::query_scalar::<_, bool>(
        "SELECT manual_paused FROM risk_limits WHERE user_id = ?1 LIMIT 1",
    )
    .bind(user_id)
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten()
    .unwrap_or(false);

    let role: String = r.get("role");
    let is_owner_row = matches!(role.as_str(), "owner" | "admin");
    Ok(Some(json!({
        "id": r.get::<String, _>("id"),
        "display_name": r.get::<String, _>("display_name"),
        "role": role,
        "status": r.get::<String, _>("status"),
        "created_at": r.get::<String, _>("created_at"),
        "updated_at": r.get::<String, _>("updated_at"),
        "suspended_at": r.try_get::<Option<String>, _>("suspended_at").ok().flatten(),
        "quotas": {
            "max_traders": qt,
            "max_martin_slots": qm,
            "max_price_alerts": qp,
            "max_devices": qd,
            "effective_max_traders": qt.unwrap_or(defaults.max_traders),
            "effective_max_martin_slots": if is_owner_row { qm.unwrap_or(defaults.max_martin_slots) } else { 0 },
            "effective_max_price_alerts": qp.unwrap_or(defaults.max_price_alerts),
            "effective_max_devices": qd.unwrap_or(defaults.max_devices),
        },
        "summary": {
            "active_devices": active_devices,
            "trader_subscriptions": trader_subscriptions,
            "active_copy_positions": active_copy_positions,
            "active_martin_slots": if is_owner_row { active_martin_slots } else { 0 },
            "unread_error_alerts": unread_error_alerts,
            "copytrade_paused": copytrade_paused,
        }
    })))
}

async fn list_users(
    State(state): State<AppState>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let ids: Vec<String> = sqlx::query_scalar(
        r#"
        SELECT id FROM users
        WHERE status != 'deleted'
        ORDER BY CASE WHEN role = 'owner' THEN 0 ELSE 1 END, created_at ASC
        "#,
    )
    .fetch_all(&state.pool)
    .await?;

    let mut items = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(card) = build_user_card(&state, &id).await? {
            items.push(card);
        }
    }
    let defaults: DefaultQuotasConfig = state.config.default_quotas();
    Ok(Json(ResponseEnvelope::ok(json!({
        "users": items,
        "default_quotas": defaults,
    }))))
}

#[derive(Deserialize)]
struct CreateMemberPayload {
    display_name: String,
    quota_max_traders: Option<i64>,
    quota_max_martin_slots: Option<i64>,
    quota_max_price_alerts: Option<i64>,
    quota_max_devices: Option<i64>,
}

async fn create_member(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Json(payload): Json<CreateMemberPayload>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let display_name = payload.display_name.trim().to_string();
    if display_name.is_empty() || display_name.chars().count() > 64 {
        return Err(AppError::bad_request(42200, "显示名称长度必须在 1-64 个字符之间"));
    }
    let qt = validate_optional_quota(payload.quota_max_traders, "最大订阅交易员数")?;
    let qm = validate_optional_quota(payload.quota_max_martin_slots, "最大马丁格尔槽位数")?;
    let qp = validate_optional_quota(payload.quota_max_price_alerts, "最大价格告警数")?;
    let qd = validate_optional_quota(payload.quota_max_devices, "最大设备数")?;

    let user_id = generate_id("usr");
    let code_id = generate_id("enr");
    let raw_code = generate_enrollment_code();
    let code_hash = hash_enrollment_code(&raw_code);
    let now = Utc::now();
    let now_str = now.to_rfc3339();
    let expires_at = (now + Duration::hours(ONBOARD_CODE_TTL_HOURS)).to_rfc3339();

    let mut tx = state.pool.begin().await?;
    sqlx::query(
        r#"
        INSERT INTO users (
            id, display_name, role, status,
            quota_max_traders, quota_max_martin_slots, quota_max_price_alerts, quota_max_devices,
            created_at, updated_at
        ) VALUES (?1, ?2, 'member', 'active', ?3, ?4, ?5, ?6, ?7, ?7)
        "#,
    )
    .bind(&user_id)
    .bind(&display_name)
    .bind(qt)
    .bind(qm)
    .bind(qp)
    .bind(qd)
    .bind(&now_str)
    .execute(&mut *tx)
    .await?;

    sqlx::query("INSERT OR IGNORE INTO risk_limits (user_id, updated_at) VALUES (?1, ?2)")
        .bind(&user_id)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT OR IGNORE INTO copy_rules (user_id, updated_at) VALUES (?1, ?2)")
        .bind(&user_id)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT OR IGNORE INTO martin_state (user_id, paused, updated_at) VALUES (?1, 1, ?2)")
        .bind(&user_id)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

    sqlx::query(
        r#"
        INSERT INTO enrollment_codes (
            id, code_hash, target_user_id, issued_by_user_id, purpose, expires_at, created_at
        ) VALUES (?1, ?2, ?3, ?4, 'member_onboard', ?5, ?6)
        "#,
    )
    .bind(&code_id)
    .bind(&code_hash)
    .bind(&user_id)
    .bind(&session.user_id)
    .bind(&expires_at)
    .bind(&now_str)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "ADMIN_CREATE_MEMBER",
        "user",
        Some(&user_id),
        None,
        Some(json!({ "display_name": display_name })),
        "SUCCESS",
    )
    .await;

    if state.r2_backup.is_enabled() {
        if let Err(err) = state.r2_backup.sync_if_needed(true, "admin_create_member").await {
            tracing::warn!(error = %err, "R2 sync after creating member failed");
        }
    }

    let card = build_user_card(&state, &user_id).await?;
    Ok(Json(ResponseEnvelope::ok(json!({
        "user": card,
        "enrollment_code": raw_code,
        "purpose": "member_onboard",
        "expires_at": expires_at,
    }))))
}

#[derive(Deserialize, Default)]
struct UpdateMemberPayload {
    display_name: Option<String>,
    quota_max_traders: Option<Option<i64>>,
    quota_max_martin_slots: Option<Option<i64>>,
    quota_max_price_alerts: Option<Option<i64>>,
    quota_max_devices: Option<Option<i64>>,
}

async fn update_member(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<UpdateMemberPayload>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let existing = sqlx::query(
        r#"
        SELECT display_name, quota_max_traders, quota_max_martin_slots, quota_max_price_alerts, quota_max_devices
        FROM users WHERE id = ?1 AND status != 'deleted' LIMIT 1
        "#,
    )
    .bind(&user_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("未找到该成员"))?;

    let display_name = match payload.display_name {
        Some(raw) => {
            let trimmed = raw.trim().to_string();
            if trimmed.is_empty() || trimmed.chars().count() > 64 {
                return Err(AppError::bad_request(42200, "显示名称长度必须在 1-64 个字符之间"));
            }
            trimmed
        }
        None => existing.get("display_name"),
    };

    let qt = match payload.quota_max_traders {
        Some(v) => validate_optional_quota(v, "最大订阅交易员数")?,
        None => existing.try_get("quota_max_traders").ok().flatten(),
    };
    let qm = match payload.quota_max_martin_slots {
        Some(v) => validate_optional_quota(v, "最大马丁格尔槽位数")?,
        None => existing.try_get("quota_max_martin_slots").ok().flatten(),
    };
    let qp = match payload.quota_max_price_alerts {
        Some(v) => validate_optional_quota(v, "最大价格告警数")?,
        None => existing.try_get("quota_max_price_alerts").ok().flatten(),
    };
    let qd = match payload.quota_max_devices {
        Some(v) => validate_optional_quota(v, "最大设备数")?,
        None => existing.try_get("quota_max_devices").ok().flatten(),
    };

    let now_str = Utc::now().to_rfc3339();
    sqlx::query(
        r#"
        UPDATE users
        SET display_name = ?1,
            quota_max_traders = ?2,
            quota_max_martin_slots = ?3,
            quota_max_price_alerts = ?4,
            quota_max_devices = ?5,
            updated_at = ?6
        WHERE id = ?7
        "#,
    )
    .bind(&display_name)
    .bind(qt)
    .bind(qm)
    .bind(qp)
    .bind(qd)
    .bind(&now_str)
    .bind(&user_id)
    .execute(&state.pool)
    .await?;

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "ADMIN_UPDATE_MEMBER",
        "user",
        Some(&user_id),
        None,
        Some(json!({
            "display_name": display_name,
            "quota_max_traders": qt,
            "quota_max_martin_slots": qm,
            "quota_max_price_alerts": qp,
            "quota_max_devices": qd,
        })),
        "SUCCESS",
    )
    .await;

    let card = build_user_card(&state, &user_id).await?;
    Ok(Json(ResponseEnvelope::ok(json!({ "user": card }))))
}

async fn suspend_member(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    if user_id == OWNER_USER_ID {
        return Err(AppError::bad_request(40001, "不可停用主管理员账号"));
    }
    let role: Option<String> =
        sqlx::query_scalar("SELECT role FROM users WHERE id = ?1 AND status != 'deleted' LIMIT 1")
            .bind(&user_id)
            .fetch_optional(&state.pool)
            .await?;
    let Some(r) = role else {
        return Err(AppError::not_found("未找到该成员"));
    };
    if r == "owner" {
        return Err(AppError::bad_request(40001, "不可停用主管理员账号"));
    }

    let now_str = Utc::now().to_rfc3339();
    let mut tx = state.pool.begin().await?;
    sqlx::query(
        "UPDATE users SET status = 'suspended', suspended_at = ?1, updated_at = ?1 WHERE id = ?2",
    )
    .bind(&now_str)
    .bind(&user_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM auth_sessions WHERE user_id = ?1")
        .bind(&user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE enrollment_codes SET revoked_at = ?1 WHERE target_user_id = ?2 AND consumed_at IS NULL AND revoked_at IS NULL")
        .bind(&now_str)
        .bind(&user_id)
        .execute(&mut *tx)
        .await?;
    // Non-custodial suspension: pause automation immediately, NEVER force-close exchange positions.
    sqlx::query("UPDATE risk_limits SET manual_paused = 1, updated_at = ?1 WHERE user_id = ?2")
        .bind(&now_str)
        .bind(&user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE martin_state SET paused = 1, updated_at = ?1 WHERE user_id = ?2")
        .bind(&now_str)
        .bind(&user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE martin_slots SET paused = 1, updated_at = ?1 WHERE user_id = ?2")
        .bind(&now_str)
        .bind(&user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    state.user_runtimes.invalidate_user(&user_id).await;

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "ADMIN_SUSPEND_MEMBER",
        "user",
        Some(&user_id),
        None,
        Some(json!({ "status": "suspended", "force_closed_positions": false })),
        "SUCCESS",
    )
    .await;

    if state.r2_backup.is_enabled() {
        let _ = state.r2_backup.sync_if_needed(true, "admin_suspend_member").await;
    }

    let card = build_user_card(&state, &user_id).await?;
    Ok(Json(ResponseEnvelope::ok(json!({
        "suspended": true,
        "user": card,
    }))))
}

async fn resume_member(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let status: Option<String> =
        sqlx::query_scalar("SELECT status FROM users WHERE id = ?1 LIMIT 1")
            .bind(&user_id)
            .fetch_optional(&state.pool)
            .await?;
    match status.as_deref() {
        Some("suspended") => {}
        Some("active") => return Err(AppError::bad_request(40002, "该成员已处于正常状态")),
        _ => return Err(AppError::not_found("未找到该成员")),
    }

    let now_str = Utc::now().to_rfc3339();
    sqlx::query(
        "UPDATE users SET status = 'active', suspended_at = NULL, updated_at = ?1 WHERE id = ?2",
    )
    .bind(&now_str)
    .bind(&user_id)
    .execute(&state.pool)
    .await?;

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "ADMIN_RESUME_MEMBER",
        "user",
        Some(&user_id),
        None,
        Some(json!({ "status": "active" })),
        "SUCCESS",
    )
    .await;

    if state.r2_backup.is_enabled() {
        let _ = state.r2_backup.sync_if_needed(true, "admin_resume_member").await;
    }

    let card = build_user_card(&state, &user_id).await?;
    Ok(Json(ResponseEnvelope::ok(json!({
        "resumed": true,
        "user": card,
    }))))
}

async fn delete_member(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    if user_id == OWNER_USER_ID {
        return Err(AppError::bad_request(40001, "不可删除主管理员账号"));
    }
    let role: Option<String> =
        sqlx::query_scalar("SELECT role FROM users WHERE id = ?1 AND status != 'deleted' LIMIT 1")
            .bind(&user_id)
            .fetch_optional(&state.pool)
            .await?;
    let Some(r) = role else {
        return Err(AppError::not_found("未找到该成员"));
    };
    if r == "owner" {
        return Err(AppError::bad_request(40001, "不可删除主管理员账号"));
    }

    let now_str = Utc::now().to_rfc3339();
    let mut tx = state.pool.begin().await?;
    for table in [
        "auth_sessions",
        "user_devices",
        "trader_subscriptions",
        "user_configs",
        "exchange_account_claims",
        "price_alerts",
        "app_notifications",
        "trader_copy_rules",
        "risk_limits",
        "copy_rules",
        "martin_state",
        "martin_slots",
        "outbox_jobs",
    ] {
        sqlx::query(&format!("DELETE FROM {table} WHERE user_id = ?1"))
            .bind(&user_id)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("DELETE FROM enrollment_codes WHERE target_user_id = ?1")
        .bind(&user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE users SET status = 'deleted', suspended_at = ?1, updated_at = ?1 WHERE id = ?2")
        .bind(&now_str)
        .bind(&user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    state.user_runtimes.invalidate_user(&user_id).await;

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "ADMIN_DELETE_MEMBER",
        "user",
        Some(&user_id),
        None,
        Some(json!({ "deleted": true, "force_closed_positions": false })),
        "SUCCESS",
    )
    .await;

    if state.r2_backup.is_enabled() {
        let _ = state.r2_backup.sync_if_needed(true, "admin_delete_member").await;
    }

    Ok(Json(ResponseEnvelope::ok(json!({ "deleted": true }))))
}

async fn issue_recovery_code(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let status: Option<String> =
        sqlx::query_scalar("SELECT status FROM users WHERE id = ?1 LIMIT 1")
            .bind(&user_id)
            .fetch_optional(&state.pool)
            .await?;
    match status.as_deref() {
        Some("active") => {}
        Some(_) => return Err(AppError::bad_request(40003, "请先恢复该成员账号再签发恢复码")),
        None => return Err(AppError::not_found("未找到该成员")),
    }

    let code_id = generate_id("enr");
    let raw_code = generate_enrollment_code();
    let code_hash = hash_enrollment_code(&raw_code);
    let now = Utc::now();
    let now_str = now.to_rfc3339();
    let expires_at = (now + Duration::hours(RECOVERY_CODE_TTL_HOURS)).to_rfc3339();

    let mut tx = state.pool.begin().await?;
    sqlx::query(
        r#"
        UPDATE enrollment_codes
        SET revoked_at = ?1
        WHERE target_user_id = ?2 AND purpose = 'member_recovery'
          AND consumed_at IS NULL AND revoked_at IS NULL
        "#,
    )
    .bind(&now_str)
    .bind(&user_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        r#"
        INSERT INTO enrollment_codes (
            id, code_hash, target_user_id, issued_by_user_id, purpose, expires_at, created_at
        ) VALUES (?1, ?2, ?3, ?4, 'member_recovery', ?5, ?6)
        "#,
    )
    .bind(&code_id)
    .bind(&code_hash)
    .bind(&user_id)
    .bind(&session.user_id)
    .bind(&expires_at)
    .bind(&now_str)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "ADMIN_ISSUE_RECOVERY_CODE",
        "user",
        Some(&user_id),
        None,
        Some(json!({ "expires_at": expires_at })),
        "SUCCESS",
    )
    .await;

    Ok(Json(ResponseEnvelope::ok(json!({
        "enrollment_code": raw_code,
        "purpose": "member_recovery",
        "expires_at": expires_at,
    }))))
}

async fn list_member_devices(
    State(state): State<AppState>,
    Path(user_id): Path<String>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let rows = sqlx::query(
        r#"
        SELECT id, fingerprint, device_id, device_name, platform, app_version,
               bound_at, last_seen_at
        FROM user_devices
        WHERE user_id = ?1 AND revoked_at IS NULL
        ORDER BY bound_at DESC
        "#,
    )
    .bind(&user_id)
    .fetch_all(&state.pool)
    .await?;

    let devices: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get::<String, _>("id"),
                "fingerprint": r.get::<String, _>("fingerprint"),
                "device_id": r.try_get::<Option<String>, _>("device_id").ok().flatten(),
                "device_name": r.try_get::<Option<String>, _>("device_name").ok().flatten(),
                "platform": r.try_get::<Option<String>, _>("platform").ok().flatten(),
                "app_version": r.try_get::<Option<String>, _>("app_version").ok().flatten(),
                "bound_at": r.get::<String, _>("bound_at"),
                "last_seen_at": r.try_get::<Option<String>, _>("last_seen_at").ok().flatten(),
            })
        })
        .collect();
    Ok(Json(ResponseEnvelope::ok(json!({ "devices": devices }))))
}

async fn revoke_member_device(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Path((user_id, device_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let now_str = Utc::now().to_rfc3339();
    let mut tx = state.pool.begin().await?;
    let res = sqlx::query(
        "UPDATE user_devices SET revoked_at = ?1 WHERE id = ?2 AND user_id = ?3 AND revoked_at IS NULL",
    )
    .bind(&now_str)
    .bind(&device_id)
    .bind(&user_id)
    .execute(&mut *tx)
    .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::not_found("未找到该成员的活跃设备"));
    }
    sqlx::query("DELETE FROM auth_sessions WHERE user_id = ?1 AND device_id = ?2")
        .bind(&user_id)
        .bind(&device_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "ADMIN_REVOKE_DEVICE",
        "user_device",
        Some(&device_id),
        None,
        Some(json!({ "target_user_id": user_id })),
        "SUCCESS",
    )
    .await;

    Ok(Json(ResponseEnvelope::ok(json!({ "revoked": true }))))
}

async fn get_global_pause(
    State(state): State<AppState>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let gp = state.config.global_pause();
    Ok(Json(ResponseEnvelope::ok(json!(gp))))
}

#[derive(Deserialize)]
struct GlobalPausePayload {
    paused: bool,
    reason: Option<String>,
}

async fn update_global_pause(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Json(payload): Json<GlobalPausePayload>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let next = GlobalPauseState {
        paused: payload.paused,
        reason: payload
            .reason
            .map(|s| s.trim().chars().take(200).collect::<String>())
            .filter(|s| !s.is_empty()),
        updated_at: Some(Utc::now().to_rfc3339()),
    };
    upsert_pretty_config(
        &state.pool,
        KEY_SYSTEM_GLOBAL_PAUSE,
        &next,
        false,
        &session.username,
    )
    .await?;
    state.config.set_global_pause(next.clone());
    state.config.notify_reload();
    state.emit_state_delta("system", "global_pause", None);

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        if next.paused {
            "GLOBAL_PAUSE_ON"
        } else {
            "GLOBAL_PAUSE_OFF"
        },
        "system",
        None,
        None,
        Some(json!(next)),
        "SUCCESS",
    )
    .await;

    if state.r2_backup.is_enabled() {
        let _ = state.r2_backup.sync_if_needed(true, "global_pause").await;
    }

    Ok(Json(ResponseEnvelope::ok(json!(next))))
}

async fn list_audit_logs(
    State(state): State<AppState>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let rows = sqlx::query(
        r#"
        SELECT id, actor, actor_user_id, role, ip_addr, action, target_type, target_id,
               target_user_id, before_json, after_json, result, created_at
        FROM audit_logs
        ORDER BY id DESC
        LIMIT 100
        "#,
    )
    .fetch_all(&state.pool)
    .await?;

    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get::<i64, _>("id"),
                "actor": r.get::<String, _>("actor"),
                "actor_user_id": r.try_get::<Option<String>, _>("actor_user_id").ok().flatten(),
                "role": r.get::<String, _>("role"),
                "ip_addr": r.try_get::<Option<String>, _>("ip_addr").ok().flatten(),
                "action": r.get::<String, _>("action"),
                "target_type": r.get::<String, _>("target_type"),
                "target_id": r.try_get::<Option<String>, _>("target_id").ok().flatten(),
                "target_user_id": r.try_get::<Option<String>, _>("target_user_id").ok().flatten(),
                "before_json": r.try_get::<Option<String>, _>("before_json").ok().flatten(),
                "after_json": r.try_get::<Option<String>, _>("after_json").ok().flatten(),
                "result": r.get::<String, _>("result"),
                "created_at": r.get::<String, _>("created_at"),
            })
        })
        .collect();

    Ok(Json(ResponseEnvelope::ok(json!({ "logs": items }))))
}

#[derive(Deserialize)]
struct FeaturedTraderPayload {
    trader_id: i64,
}

async fn add_featured_trader(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Json(payload): Json<FeaturedTraderPayload>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let row: Option<(i64, i64)> = sqlx::query_as(
        "SELECT id, poll_interval FROM monitored_traders WHERE id = ?1 AND is_deleted = 0 LIMIT 1",
    )
    .bind(payload.trader_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some((tid, poll_interval)) = row else {
        return Err(AppError::not_found("未找到该交易员"));
    };

    let now_str = Utc::now().to_rfc3339();
    sqlx::query(
        "UPDATE monitored_traders SET is_featured = 1, is_active = 1, updated_at = ?1 WHERE id = ?2",
    )
    .bind(&now_str)
    .bind(tid)
    .execute(&state.pool)
    .await?;
    state.scheduler.add_trader_job(tid, poll_interval).await;

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "ADMIN_FEATURE_TRADER",
        "trader",
        Some(&tid.to_string()),
        None,
        Some(json!({ "is_featured": true })),
        "SUCCESS",
    )
    .await;
    state.emit_state_delta("traders", "featured_updated", None);
    Ok(Json(ResponseEnvelope::ok(json!({ "trader_id": tid, "is_featured": true }))))
}

async fn remove_featured_trader(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Path(trader_id): Path<i64>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let now_str = Utc::now().to_rfc3339();
    let res = sqlx::query(
        "UPDATE monitored_traders SET is_featured = 0, updated_at = ?1 WHERE id = ?2 AND is_deleted = 0",
    )
    .bind(&now_str)
    .bind(trader_id)
    .execute(&state.pool)
    .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::not_found("未找到该交易员"));
    }

    let remaining_subs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM trader_subscriptions WHERE trader_id = ?1 AND is_active = 1",
    )
    .bind(trader_id)
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);
    if remaining_subs == 0 {
        sqlx::query("UPDATE monitored_traders SET is_active = 0, updated_at = ?1 WHERE id = ?2")
            .bind(&now_str)
            .bind(trader_id)
            .execute(&state.pool)
            .await?;
        state.scheduler.remove_trader_job(trader_id).await;
    }

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "ADMIN_UNFEATURE_TRADER",
        "trader",
        Some(&trader_id.to_string()),
        None,
        Some(json!({ "is_featured": false })),
        "SUCCESS",
    )
    .await;
    state.emit_state_delta("traders", "featured_updated", None);
    Ok(Json(ResponseEnvelope::ok(json!({ "trader_id": trader_id, "is_featured": false }))))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/admin/users", get(list_users).post(create_member))
        .route(
            "/admin/users/:user_id",
            patch(update_member).delete(delete_member),
        )
        .route("/admin/users/:user_id/suspend", post(suspend_member))
        .route("/admin/users/:user_id/resume", post(resume_member))
        .route("/admin/users/:user_id/recovery-code", post(issue_recovery_code))
        .route("/admin/users/:user_id/devices", get(list_member_devices))
        .route(
            "/admin/users/:user_id/devices/:device_id",
            delete(revoke_member_device),
        )
        .route("/admin/featured-traders", post(add_featured_trader))
        .route(
            "/admin/featured-traders/:trader_id",
            delete(remove_featured_trader),
        )
        .route(
            "/admin/global-pause",
            get(get_global_pause).put(update_global_pause),
        )
        .route("/system/audit-logs", get(list_audit_logs))
}
