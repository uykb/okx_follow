use std::collections::HashMap;

use axum::{
    body::Bytes,
    extract::{Extension, Path, Request, State},
    http::{header, HeaderMap, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Row, SqlitePool};
use tokio::sync::Mutex;

use crate::{
    config_store::{BootMode, BootstrapInput},
    db::get_datetime,
    error::AppError,
    models::ResponseEnvelope,
    AppState,
};

const MAX_LOGIN_FAILURES: u32 = 5;
const LOCKOUT_MINUTES: i64 = 15;

#[derive(Clone, Debug)]
pub struct AuthSession {
    pub session_id: i64,
    pub username: String,
    pub role: String,
    pub ip_addr: Option<String>,
}

type LoginAttemptEntry = (u32, DateTime<Utc>, Option<DateTime<Utc>>);

#[derive(Default)]
pub struct LoginRateLimiter {
    attempts: Mutex<HashMap<String, LoginAttemptEntry>>,
}

impl LoginRateLimiter {
    pub async fn check_locked(&self, ip: &str) -> Option<i64> {
        let mut map = self.attempts.lock().await;
        let now = Utc::now();
        if let Some((_, _, Some(until))) = map.get(ip) {
            let rem = (*until - now).num_seconds();
            if rem > 0 {
                return Some(rem);
            }
            map.remove(ip);
        }
        None
    }

    pub async fn record_failure(&self, ip: &str) -> u32 {
        let mut map = self.attempts.lock().await;
        let now = Utc::now();
        if map.len() > 256 {
            let cutoff = now - Duration::minutes(LOCKOUT_MINUTES);
            map.retain(|_, (_, last_seen, locked_until)| {
                locked_until.map(|u| u > now).unwrap_or(*last_seen > cutoff)
            });
        }
        let entry = map.entry(ip.to_string()).or_insert((0, now, None));
        entry.0 = entry.0.saturating_add(1);
        entry.1 = now;
        if entry.0 >= MAX_LOGIN_FAILURES {
            entry.2 = Some(now + Duration::minutes(LOCKOUT_MINUTES));
        }
        entry.0
    }

    pub async fn clear(&self, ip: &str) {
        self.attempts.lock().await.remove(ip);
    }
}

pub fn hash_session_token(raw_token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw_token.as_bytes());
    hex::encode(hasher.finalize())
}

fn generate_random_token() -> String {
    let mut buf = [0u8; 32];
    getrandom::getrandom(&mut buf).expect("OS RNG failure");
    hex::encode(buf)
}

pub fn extract_client_ip(headers: &HeaderMap) -> String {
    if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        if let Some(first) = xff.split(',').next().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            return first.to_string();
        }
    }
    if let Some(xri) = headers.get("x-real-ip").and_then(|v| v.to_str().ok()) {
        let trimmed = xri.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "unknown".to_string()
}

pub fn redact_sensitive_json(val: Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                let low = k.to_ascii_lowercase();
                if low.contains("secret")
                    || low.contains("password")
                    || low.contains("token")
                    || low.contains("api_key")
                    || low.contains("passphrase")
                {
                    out.insert(k, json!("***"));
                } else {
                    out.insert(k, redact_sensitive_json(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.into_iter().map(redact_sensitive_json).collect()),
        other => other,
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn record_audit_log(
    pool: &SqlitePool,
    actor: &str,
    role: &str,
    ip_addr: Option<&str>,
    action: &str,
    target_type: &str,
    target_id: Option<&str>,
    before: Option<Value>,
    after: Option<Value>,
    result: &str,
) {
    let now_str = Utc::now().to_rfc3339();
    let before_str = before.map(redact_sensitive_json).map(|v| v.to_string());
    let after_str = after.map(redact_sensitive_json).map(|v| v.to_string());
    if let Err(err) = sqlx::query(
        r#"
        INSERT INTO audit_logs (
            actor, role, ip_addr, action, target_type, target_id,
            before_json, after_json, result, created_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
        "#,
    )
    .bind(actor)
    .bind(role)
    .bind(ip_addr)
    .bind(action)
    .bind(target_type)
    .bind(target_id)
    .bind(before_str)
    .bind(after_str)
    .bind(result)
    .bind(&now_str)
    .execute(pool)
    .await
    {
        tracing::error!(error = %err, action, "Failed inserting audit log");
    }
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, token) = raw.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let cleaned = token.trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.to_string())
    }
}

async fn lookup_valid_session(pool: &SqlitePool, headers: &HeaderMap) -> Option<AuthSession> {
    let raw_token = extract_bearer_token(headers)?;
    if raw_token.is_empty() {
        return None;
    }
    let token_hash = hash_session_token(&raw_token);
    let row = sqlx::query(
        "SELECT rowid AS id, username, role, ip_addr, expires_at, last_seen_at FROM auth_sessions WHERE token_hash = ?1 LIMIT 1",
    )
    .bind(&token_hash)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;

    let now = Utc::now();
    let expires_at = get_datetime(&row, "expires_at");
    if expires_at <= now {
        let _ = sqlx::query("DELETE FROM auth_sessions WHERE token_hash = ?1")
            .bind(&token_hash)
            .execute(pool)
            .await;
        return None;
    }

    let session_id: i64 = row.get("id");
    let should_touch = row
        .try_get::<Option<String>, _>("last_seen_at")
        .ok()
        .flatten()
        .and_then(|s| crate::db::parse_utc_datetime(&s))
        .map(|last| (now - last).num_seconds() >= 60)
        .unwrap_or(true);
    if should_touch {
        let now_str = now.to_rfc3339();
        let _ = sqlx::query("UPDATE auth_sessions SET last_seen_at = ?1 WHERE rowid = ?2")
            .bind(&now_str)
            .bind(session_id)
            .execute(pool)
            .await;
    }

    Some(AuthSession {
        session_id,
        username: row.get("username"),
        role: row.get("role"),
        ip_addr: row.try_get("ip_addr").ok().flatten(),
    })
}

fn setup_required_err() -> AppError {
    AppError::Business {
        code: 50301,
        status: StatusCode::SERVICE_UNAVAILABLE,
        message: "系统尚未完成首次初始化，请先在登录页完成设置".to_string(),
        data: json!({ "boot_mode": "setup_required" }),
    }
}

pub async fn require_auth(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Result<Response, AppError> {
    if state.config.boot_mode() == BootMode::SetupRequired {
        return Err(setup_required_err());
    }
    let Some(session) = lookup_valid_session(&state.pool, req.headers()).await else {
        return Err(AppError::unauthorized(
            401,
            "未通过身份认证或登录已失效，请重新登录",
        ));
    };

    req.extensions_mut().insert(session);
    Ok(next.run(req).await)
}

#[derive(Deserialize)]
pub struct LoginPayload {
    pub password: String,
    pub device_name: Option<String>,
    pub device_id: Option<String>,
    pub platform: Option<String>,
    pub app_version: Option<String>,
}

fn clean_opt_meta(val: Option<&str>, max_len: usize) -> Option<String> {
    let s = val?.trim();
    if s.is_empty() {
        None
    } else {
        Some(s.chars().take(max_len).collect())
    }
}

fn resolve_device_meta(
    body_val: Option<&str>,
    headers: &HeaderMap,
    header_name: &str,
    max_len: usize,
) -> Option<String> {
    clean_opt_meta(body_val, max_len).or_else(|| {
        headers
            .get(header_name)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| clean_opt_meta(Some(s), max_len))
    })
}

async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<LoginPayload>,
) -> Result<Response, AppError> {
    if state.config.boot_mode() == BootMode::SetupRequired {
        return Err(setup_required_err());
    }
    let ip = extract_client_ip(&headers);
    if let Some(rem_sec) = state.login_limiter.check_locked(&ip).await {
        return Err(AppError::rate_limit(format!(
            "登录失败次数过多，请在 {rem_sec} 秒后重试"
        )));
    }

    let trimmed = payload.password.trim();
    let role_match = state.config.verify_login_password(trimmed);

    let Some((username, role)) = role_match else {
        let fails = state.login_limiter.record_failure(&ip).await;
        record_audit_log(
            &state.pool,
            "anonymous",
            "none",
            Some(&ip),
            "LOGIN_FAILED",
            "auth",
            None,
            None,
            Some(json!({ "failures": fails })),
            "FAILED",
        )
        .await;
        return Err(AppError::unauthorized(
            40101,
            "管理认证口令错误，请重新输入",
        ));
    };

    state.login_limiter.clear(&ip).await;
    issue_session_response(
        &state,
        &headers,
        username,
        role,
        payload.device_name.as_deref(),
        payload.device_id.as_deref(),
        payload.platform.as_deref(),
        payload.app_version.as_deref(),
        "LOGIN",
        "认证成功",
    )
    .await
}

#[derive(Deserialize)]
pub struct BootstrapPayload {
    pub setup_code: String,
    pub admin_password: String,
    pub okx_api_key: Option<String>,
    pub okx_secret_key: Option<String>,
    pub okx_passphrase: Option<String>,
    pub binance_api_key: Option<String>,
    pub binance_secret_key: Option<String>,
    pub device_name: Option<String>,
    pub device_id: Option<String>,
    pub platform: Option<String>,
    pub app_version: Option<String>,
}

async fn bootstrap(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<BootstrapPayload>,
) -> Result<Response, AppError> {
    let ip = extract_client_ip(&headers);
    if let Some(rem_sec) = state.login_limiter.check_locked(&ip).await {
        return Err(AppError::rate_limit(format!(
            "验证失败次数过多，请在 {rem_sec} 秒后重试"
        )));
    }
    let res = state
        .config
        .complete_bootstrap(
            &state.pool,
            BootstrapInput {
                setup_code: payload.setup_code,
                admin_password: payload.admin_password,
                okx_api_key: payload.okx_api_key,
                okx_secret_key: payload.okx_secret_key,
                okx_passphrase: payload.okx_passphrase,
                binance_api_key: payload.binance_api_key,
                binance_secret_key: payload.binance_secret_key,
            },
        )
        .await;
    if let Err(err) = res {
        if matches!(
            err,
            AppError::Business {
                status: StatusCode::UNAUTHORIZED,
                ..
            }
        ) {
            state.login_limiter.record_failure(&ip).await;
        }
        return Err(err);
    }
    state.login_limiter.clear(&ip).await;
    state.binance_client.invalidate_caches().await;
    if state.r2_backup.is_enabled() {
        if let Err(err) = state.r2_backup.sync_if_needed(true, "bootstrap").await {
            tracing::warn!(error = %err, "Initial R2 backup after bootstrap failed");
        }
    }
    issue_session_response(
        &state,
        &headers,
        "admin",
        "admin",
        payload.device_name.as_deref(),
        payload.device_id.as_deref(),
        payload.platform.as_deref(),
        payload.app_version.as_deref(),
        "BOOTSTRAP",
        "首次初始化成功",
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn issue_session_response(
    state: &AppState,
    headers: &HeaderMap,
    username: &str,
    role: &str,
    body_device_name: Option<&str>,
    body_device_id: Option<&str>,
    body_platform: Option<&str>,
    body_app_version: Option<&str>,
    audit_action: &str,
    msg: &str,
) -> Result<Response, AppError> {
    let ip = extract_client_ip(headers);
    let cfg = state.config.snapshot();
    let raw_token = generate_random_token();
    let token_hash = hash_session_token(&raw_token);
    let now = Utc::now();
    let now_str = now.to_rfc3339();
    let ttl_days = cfg.session_ttl_days.clamp(1, 90);
    let expires_at = now + Duration::days(ttl_days);
    let device_name = resolve_device_meta(body_device_name, headers, "x-device-name", 128);
    let device_id = resolve_device_meta(body_device_id, headers, "x-device-id", 128);
    let platform = resolve_device_meta(body_platform, headers, "x-app-platform", 32);
    let app_version = resolve_device_meta(body_app_version, headers, "x-app-version", 32);

    sqlx::query(
        r#"
        INSERT INTO auth_sessions (
            token_hash, username, role, ip_addr,
            device_name, device_id, platform, app_version,
            last_seen_at, expires_at, created_at
        )
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
        "#,
    )
    .bind(&token_hash)
    .bind(username)
    .bind(role)
    .bind(&ip)
    .bind(&device_name)
    .bind(&device_id)
    .bind(&platform)
    .bind(&app_version)
    .bind(&now_str)
    .bind(expires_at.to_rfc3339())
    .bind(&now_str)
    .execute(&state.pool)
    .await?;

    record_audit_log(
        &state.pool,
        username,
        role,
        Some(&ip),
        audit_action,
        "auth",
        None,
        None,
        Some(json!({ "role": role })),
        "SUCCESS",
    )
    .await;

    let resp = (
        StatusCode::OK,
        Json(json!({
            "code": 0,
            "msg": msg,
            "data": {
                "authenticated": true,
                "username": username,
                "role": role,
                "token": raw_token,
                "expires_at": expires_at.to_rfc3339(),
            }
        })),
    )
        .into_response();
    Ok(resp)
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let ip = extract_client_ip(&headers);
    if let Some(raw_token) = extract_bearer_token(&headers) {
        let token_hash = hash_session_token(&raw_token);
        if let Some(session) = lookup_valid_session(&state.pool, &headers).await {
            record_audit_log(
                &state.pool,
                &session.username,
                &session.role,
                Some(&ip),
                "LOGOUT",
                "auth",
                None,
                None,
                None,
                "SUCCESS",
            )
            .await;
        }
        let _ = sqlx::query("DELETE FROM auth_sessions WHERE token_hash = ?1")
            .bind(&token_hash)
            .execute(&state.pool)
            .await;
    }

    (
        StatusCode::OK,
        Json(ResponseEnvelope::ok(json!({ "authenticated": false }))),
    )
        .into_response()
}

async fn me(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    if state.config.boot_mode() == BootMode::SetupRequired {
        return Err(setup_required_err());
    }
    if let Some(session) = lookup_valid_session(&state.pool, &headers).await {
        Ok(Json(ResponseEnvelope::ok(json!({
            "authenticated": true,
            "username": session.username,
            "role": session.role,
        }))))
    } else {
        Err(AppError::unauthorized(401, "未登录"))
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/login", post(login))
        .route("/bootstrap", post(bootstrap))
        .route("/logout", post(logout))
        .route("/me", get(me))
}

async fn list_sessions(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let now_str = Utc::now().to_rfc3339();
    let rows = sqlx::query(
        r#"
        SELECT rowid AS id, username, role, ip_addr,
               device_name, device_id, platform, app_version,
               created_at, last_seen_at, expires_at
        FROM auth_sessions
        WHERE expires_at > ?1
        ORDER BY COALESCE(last_seen_at, created_at) DESC, rowid DESC
        "#,
    )
    .bind(&now_str)
    .fetch_all(&state.pool)
    .await?;

    let items: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let id: i64 = row.get("id");
            json!({
                "id": id,
                "username": row.get::<String, _>("username"),
                "role": row.get::<String, _>("role"),
                "ip_addr": row.try_get::<Option<String>, _>("ip_addr").ok().flatten(),
                "device_name": row.try_get::<Option<String>, _>("device_name").ok().flatten(),
                "device_id": row.try_get::<Option<String>, _>("device_id").ok().flatten(),
                "platform": row.try_get::<Option<String>, _>("platform").ok().flatten(),
                "app_version": row.try_get::<Option<String>, _>("app_version").ok().flatten(),
                "created_at": row.get::<String, _>("created_at"),
                "last_seen_at": row.try_get::<Option<String>, _>("last_seen_at").ok().flatten(),
                "expires_at": row.get::<String, _>("expires_at"),
                "is_current": id == session.session_id,
            })
        })
        .collect();

    Ok(Json(ResponseEnvelope::ok(json!({ "items": items }))))
}

async fn revoke_session(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let res = sqlx::query("DELETE FROM auth_sessions WHERE rowid = ?1")
        .bind(id)
        .execute(&state.pool)
        .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::not_found("会话不存在"));
    }
    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "REVOKE_SESSION",
        "auth_session",
        Some(&id.to_string()),
        None,
        Some(json!({ "revoked_id": id })),
        "SUCCESS",
    )
    .await;
    Ok(Json(ResponseEnvelope::ok(json!({
        "revoked": true,
        "id": id,
    }))))
}

#[derive(Deserialize, Default)]
pub struct LogoutAllPayload {
    #[serde(default)]
    pub include_current: bool,
}

async fn logout_all_sessions(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let payload: LogoutAllPayload = if body.iter().all(|b| b.is_ascii_whitespace()) {
        LogoutAllPayload::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| AppError::bad_request(40001, "Invalid JSON payload"))?
    };

    let res = if payload.include_current {
        sqlx::query("DELETE FROM auth_sessions")
            .execute(&state.pool)
            .await?
    } else {
        sqlx::query("DELETE FROM auth_sessions WHERE rowid != ?1")
            .bind(session.session_id)
            .execute(&state.pool)
            .await?
    };
    let revoked_count = res.rows_affected();
    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "LOGOUT_ALL",
        "auth_session",
        None,
        None,
        Some(json!({
            "include_current": payload.include_current,
            "revoked_count": revoked_count,
        })),
        "SUCCESS",
    )
    .await;
    Ok(Json(ResponseEnvelope::ok(json!({
        "revoked_count": revoked_count,
    }))))
}

pub fn audit_router() -> Router<AppState> {
    Router::new()
        .route("/auth/sessions", get(list_sessions))
        .route("/auth/sessions/:id", delete(revoke_session))
        .route("/auth/logout-all", post(logout_all_sessions))
}
