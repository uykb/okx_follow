use std::collections::HashMap;

use axum::{
    extract::{Extension, Request, State},
    http::{header, HeaderMap, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Row, SqlitePool};
use tokio::sync::Mutex;

use crate::{
    config_store::{
        compute_key_fingerprint, constant_time_eq, decode_p256_public_key,
        verify_p256_challenge_signature, BootMode, TrustedDeviceConfig, OWNER_USER_ID,
    },
    db::get_datetime,
    error::AppError,
    models::ResponseEnvelope,
    AppState,
};

const MAX_LOGIN_FAILURES: u32 = 5;
const LOCKOUT_MINUTES: i64 = 15;
const CHALLENGE_TTL_SECONDS: i64 = 120;
const CHALLENGE_MAX_ENTRIES: usize = 128;
const SELF_LINK_CODE_TTL_MINUTES: i64 = 10;
const ENROLLMENT_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

#[derive(Clone, Debug)]
pub struct AuthSession {
    pub session_id: i64,
    pub user_id: String,
    pub device_id: Option<String>,
    pub username: String,
    pub role: String,
    pub ip_addr: Option<String>,
}

impl AuthSession {
    pub fn is_owner(&self) -> bool {
        matches!(self.role.as_str(), "owner" | "admin")
    }
}

pub fn generate_enrollment_code() -> String {
    let mut buf = [0u8; 12];
    getrandom::getrandom(&mut buf).expect("OS RNG failure");
    let chars: String = buf
        .iter()
        .map(|b| ENROLLMENT_ALPHABET[(*b as usize) % ENROLLMENT_ALPHABET.len()] as char)
        .collect();
    format!("{}-{}-{}", &chars[0..4], &chars[4..8], &chars[8..12])
}

pub fn hash_enrollment_code(raw: &str) -> String {
    let norm: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let mut hasher = Sha256::new();
    hasher.update(norm.as_bytes());
    hex::encode(hasher.finalize())
}

type LoginAttemptEntry = (u32, DateTime<Utc>, Option<DateTime<Utc>>);

#[derive(Default)]
pub struct ChallengeStore {
    items: Mutex<HashMap<String, DateTime<Utc>>>,
}

impl ChallengeStore {
    pub async fn issue(&self) -> String {
        let mut map = self.items.lock().await;
        let now = Utc::now();
        map.retain(|_, exp| *exp > now);
        while map.len() >= CHALLENGE_MAX_ENTRIES {
            if let Some(oldest_key) = map
                .iter()
                .min_by_key(|(_, exp)| *exp)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest_key);
            } else {
                break;
            }
        }
        let mut buf = [0u8; 32];
        getrandom::getrandom(&mut buf).expect("OS RNG failure");
        let challenge = URL_SAFE_NO_PAD.encode(buf);
        map.insert(challenge.clone(), now + Duration::seconds(CHALLENGE_TTL_SECONDS));
        challenge
    }

    pub async fn consume(&self, challenge: &str) -> bool {
        let trimmed = challenge.trim();
        if trimmed.is_empty() {
            return false;
        }
        let mut map = self.items.lock().await;
        let now = Utc::now();
        map.retain(|_, exp| *exp > now);
        map.remove(trimmed).map(|exp| exp > now).unwrap_or(false)
    }
}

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

pub(crate) async fn lookup_valid_session(
    pool: &SqlitePool,
    headers: &HeaderMap,
) -> Option<AuthSession> {
    let raw_token = extract_bearer_token(headers)?;
    if raw_token.is_empty() {
        return None;
    }
    let token_hash = hash_session_token(&raw_token);
    let row = sqlx::query(
        "SELECT rowid AS id, user_id, device_id, username, role, ip_addr, expires_at, last_seen_at FROM auth_sessions WHERE token_hash = ?1 LIMIT 1",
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

    let user_id: String = row
        .try_get::<String, _>("user_id")
        .unwrap_or_else(|_| OWNER_USER_ID.to_string());
    let device_id: Option<String> = row.try_get("device_id").ok().flatten();

    // Enforce active user status if present in users table.
    let user_status: Option<String> =
        sqlx::query_scalar("SELECT status FROM users WHERE id = ?1 LIMIT 1")
            .bind(&user_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
    if let Some(st) = user_status {
        if st != "active" {
            let _ = sqlx::query("DELETE FROM auth_sessions WHERE token_hash = ?1")
                .bind(&token_hash)
                .execute(pool)
                .await;
            return None;
        }
    }

    // Enforce device not revoked if bound to a user_devices row.
    if let Some(ref did) = device_id {
        let revoked_opt: Option<Option<String>> =
            sqlx::query_scalar("SELECT revoked_at FROM user_devices WHERE id = ?1 LIMIT 1")
                .bind(did)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten();
        if let Some(Some(_)) = revoked_opt {
            let _ = sqlx::query("DELETE FROM auth_sessions WHERE token_hash = ?1")
                .bind(&token_hash)
                .execute(pool)
                .await;
            return None;
        }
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
        if let Some(ref did) = device_id {
            let _ = sqlx::query("UPDATE user_devices SET last_seen_at = ?1 WHERE id = ?2")
                .bind(&now_str)
                .bind(did)
                .execute(pool)
                .await;
        }
    }

    Some(AuthSession {
        session_id,
        user_id,
        device_id,
        username: row.get("username"),
        role: row.get("role"),
        ip_addr: row.try_get("ip_addr").ok().flatten(),
    })
}

fn setup_required_err() -> AppError {
    AppError::Business {
        code: 50301,
        status: StatusCode::SERVICE_UNAVAILABLE,
        message: "系统尚未绑定受信任设备，请使用启动日志中的配对码完成绑定".to_string(),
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

pub async fn require_owner(
    Extension(session): Extension<AuthSession>,
    req: Request,
    next: Next,
) -> Result<Response, AppError> {
    if !session.is_owner() {
        return Err(AppError::forbidden("仅主管理员（Instance Owner）可执行此操作"));
    }
    Ok(next.run(req).await)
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

async fn issue_challenge(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let ip = extract_client_ip(&headers);
    if let Some(rem_sec) = state.login_limiter.check_locked(&ip).await {
        return Err(AppError::rate_limit(format!(
            "验证失败次数过多，请在 {rem_sec} 秒后重试"
        )));
    }
    let challenge = state.auth_challenges.issue().await;
    Ok(Json(ResponseEnvelope::ok(json!({
        "challenge": challenge,
        "expires_in_sec": CHALLENGE_TTL_SECONDS,
    }))))
}

#[derive(Deserialize)]
pub struct PairDevicePayload {
    pub pairing_code: String,
    pub public_key: String,
    pub challenge: String,
    pub signature: String,
    pub device_name: Option<String>,
    pub device_id: Option<String>,
    pub platform: Option<String>,
    pub app_version: Option<String>,
}

async fn pair_device(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<PairDevicePayload>,
) -> Result<Response, AppError> {
    let ip = extract_client_ip(&headers);
    if let Some(rem_sec) = state.login_limiter.check_locked(&ip).await {
        return Err(AppError::rate_limit(format!(
            "验证失败次数过多，请在 {rem_sec} 秒后重试"
        )));
    }

    let Some(window) = state.config.active_pairing_window() else {
        return Err(AppError::Business {
            code: 40301,
            status: StatusCode::FORBIDDEN,
            message: "当前未开放设备配对窗口，请在服务端开启 PAIRING_MODE=1 后重启".to_string(),
            data: json!({ "pairing_open": false }),
        });
    };

    let provided_code = payload.pairing_code.trim().to_ascii_uppercase();
    if !constant_time_eq(&provided_code, &window.code.to_ascii_uppercase()) {
        let fails = state.login_limiter.record_failure(&ip).await;
        record_audit_log(
            &state.pool,
            "anonymous",
            "none",
            Some(&ip),
            "PAIR_FAILED",
            "auth",
            None,
            None,
            Some(json!({ "failures": fails, "reason": "invalid_code" })),
            "FAILED",
        )
        .await;
        return Err(AppError::unauthorized(40102, "配对校验码错误"));
    }

    let pub_key_b64 = payload.public_key.trim().to_string();
    let raw_pub = decode_p256_public_key(&pub_key_b64)
        .map_err(|e| AppError::bad_request(42200, format!("设备公钥格式无效: {e}")))?;

    if !state.auth_challenges.consume(&payload.challenge).await {
        let fails = state.login_limiter.record_failure(&ip).await;
        record_audit_log(
            &state.pool,
            "anonymous",
            "none",
            Some(&ip),
            "PAIR_FAILED",
            "auth",
            None,
            None,
            Some(json!({ "failures": fails, "reason": "invalid_challenge" })),
            "FAILED",
        )
        .await;
        return Err(AppError::unauthorized(40105, "挑战码无效或已过期，请重试"));
    }

    if verify_p256_challenge_signature(&pub_key_b64, &payload.challenge, &payload.signature)
        .is_err()
    {
        let fails = state.login_limiter.record_failure(&ip).await;
        record_audit_log(
            &state.pool,
            "anonymous",
            "none",
            Some(&ip),
            "PAIR_FAILED",
            "auth",
            None,
            None,
            Some(json!({ "failures": fails, "reason": "bad_signature" })),
            "FAILED",
        )
        .await;
        return Err(AppError::unauthorized(40105, "设备密钥签名验证失败"));
    }

    let fingerprint = compute_key_fingerprint(&raw_pub);
    let device_name = resolve_device_meta(payload.device_name.as_deref(), &headers, "x-device-name", 128);
    let device_id = resolve_device_meta(payload.device_id.as_deref(), &headers, "x-device-id", 128);
    let platform = resolve_device_meta(payload.platform.as_deref(), &headers, "x-app-platform", 32);
    let app_version = resolve_device_meta(payload.app_version.as_deref(), &headers, "x-app-version", 32);

    let dev = TrustedDeviceConfig {
        public_key: pub_key_b64,
        fingerprint,
        device_id: device_id.clone(),
        device_name: device_name.clone(),
        platform: platform.clone(),
        app_version: app_version.clone(),
        bound_at: Utc::now().to_rfc3339(),
    };

    let (bound_dev, device_row_id) = state
        .config
        .bind_trusted_device(&state.pool, dev, window.is_bootstrap)
        .await?;
    state.login_limiter.clear(&ip).await;
    state.binance_client.invalidate_caches().await;
    if state.r2_backup.is_enabled() {
        if let Err(err) = state.r2_backup.sync_if_needed(true, "device_pair").await {
            tracing::warn!(error = %err, "Immediate R2 sync after device pairing failed");
        }
    }

    let owner_name: String =
        sqlx::query_scalar("SELECT display_name FROM users WHERE id = ?1 LIMIT 1")
            .bind(OWNER_USER_ID)
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| "Owner".to_string());

    issue_session_response(
        &state,
        &headers,
        OWNER_USER_ID,
        &owner_name,
        "owner",
        Some(&device_row_id),
        device_name.as_deref(),
        platform.as_deref(),
        app_version.as_deref(),
        Some(bound_dev),
        "PAIR_DEVICE",
        "设备绑定成功",
    )
    .await
}

#[derive(Deserialize)]
pub struct DeviceLoginPayload {
    pub public_key: String,
    pub challenge: String,
    pub signature: String,
    pub device_name: Option<String>,
    pub device_id: Option<String>,
    pub platform: Option<String>,
    pub app_version: Option<String>,
}

#[derive(Deserialize)]
pub struct EnrollDeviceWithCodePayload {
    pub enrollment_code: String,
    pub public_key: String,
    pub challenge: String,
    pub signature: String,
    pub device_name: Option<String>,
    pub device_id: Option<String>,
    pub platform: Option<String>,
    pub app_version: Option<String>,
}

async fn enroll_device_with_code(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<EnrollDeviceWithCodePayload>,
) -> Result<Response, AppError> {
    let ip = extract_client_ip(&headers);
    if let Some(rem_sec) = state.login_limiter.check_locked(&ip).await {
        return Err(AppError::rate_limit(format!(
            "验证失败次数过多，请在 {rem_sec} 秒后重试"
        )));
    }

    let code_hash = hash_enrollment_code(&payload.enrollment_code);
    let now = Utc::now();
    let now_str = now.to_rfc3339();
    let code_row = sqlx::query(
        r#"
        SELECT id, target_user_id, purpose, expires_at
        FROM enrollment_codes
        WHERE code_hash = ?1 AND consumed_at IS NULL AND revoked_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(&code_hash)
    .fetch_optional(&state.pool)
    .await?;

    let Some(cr) = code_row else {
        let fails = state.login_limiter.record_failure(&ip).await;
        record_audit_log(
            &state.pool,
            "anonymous",
            "none",
            Some(&ip),
            "ENROLL_CODE_FAILED",
            "auth",
            None,
            None,
            Some(json!({ "failures": fails, "reason": "invalid_or_consumed" })),
            "FAILED",
        )
        .await;
        return Err(AppError::unauthorized(40102, "邀请/绑定码无效或已过期"));
    };

    let expires_at = get_datetime(&cr, "expires_at");
    if expires_at <= now {
        let fails = state.login_limiter.record_failure(&ip).await;
        record_audit_log(
            &state.pool,
            "anonymous",
            "none",
            Some(&ip),
            "ENROLL_CODE_FAILED",
            "auth",
            None,
            None,
            Some(json!({ "failures": fails, "reason": "expired" })),
            "FAILED",
        )
        .await;
        return Err(AppError::unauthorized(40102, "邀请/绑定码已过期"));
    }

    let code_id: String = cr.get("id");
    let target_user_id: String = cr.get("target_user_id");
    let purpose: String = cr.get("purpose");

    let user_row = sqlx::query(
        "SELECT display_name, role, status, quota_max_devices FROM users WHERE id = ?1 LIMIT 1",
    )
    .bind(&target_user_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::unauthorized(40102, "目标账号不存在"))?;

    let user_status: String = user_row.get("status");
    if user_status != "active" {
        return Err(AppError::unauthorized(40104, "该账号已被停用"));
    }
    let display_name: String = user_row.get("display_name");
    let role: String = user_row.get("role");
    let max_devices: i64 = user_row
        .try_get::<Option<i64>, _>("quota_max_devices")
        .ok()
        .flatten()
        .unwrap_or_else(|| state.config.default_quotas().max_devices);

    let pub_key_b64 = payload.public_key.trim().to_string();
    let raw_pub = decode_p256_public_key(&pub_key_b64)
        .map_err(|e| AppError::bad_request(42200, format!("设备公钥格式无效: {e}")))?;

    if !state.auth_challenges.consume(&payload.challenge).await {
        let fails = state.login_limiter.record_failure(&ip).await;
        record_audit_log(
            &state.pool,
            "anonymous",
            "none",
            Some(&ip),
            "ENROLL_CODE_FAILED",
            "auth",
            None,
            None,
            Some(json!({ "failures": fails, "reason": "invalid_challenge" })),
            "FAILED",
        )
        .await;
        return Err(AppError::unauthorized(40105, "挑战码无效或已过期，请重试"));
    }
    if verify_p256_challenge_signature(&pub_key_b64, &payload.challenge, &payload.signature)
        .is_err()
    {
        let fails = state.login_limiter.record_failure(&ip).await;
        record_audit_log(
            &state.pool,
            "anonymous",
            "none",
            Some(&ip),
            "ENROLL_CODE_FAILED",
            "auth",
            None,
            None,
            Some(json!({ "failures": fails, "reason": "bad_signature" })),
            "FAILED",
        )
        .await;
        return Err(AppError::unauthorized(40105, "设备密钥签名验证失败"));
    }

    let fingerprint = compute_key_fingerprint(&raw_pub);
    let device_name = resolve_device_meta(payload.device_name.as_deref(), &headers, "x-device-name", 128);
    let device_id_meta = resolve_device_meta(payload.device_id.as_deref(), &headers, "x-device-id", 128);
    let platform = resolve_device_meta(payload.platform.as_deref(), &headers, "x-app-platform", 32);
    let app_version = resolve_device_meta(payload.app_version.as_deref(), &headers, "x-app-version", 32);

    let mut tx = state.pool.begin().await?;

    // Check cross-user collision on public key / fingerprint.
    let key_owner: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT user_id, revoked_at FROM user_devices WHERE public_key = ?1 OR fingerprint = ?2 LIMIT 1",
    )
    .bind(&pub_key_b64)
    .bind(&fingerprint)
    .fetch_optional(&mut *tx)
    .await?;

    if let Some((ref existing_uid, ref revoked_at)) = key_owner {
        if existing_uid != &target_user_id && revoked_at.is_none() {
            return Err(AppError::conflict("该设备密钥已绑定至其他账号"));
        }
    }

    let active_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_devices WHERE user_id = ?1 AND revoked_at IS NULL",
    )
    .bind(&target_user_id)
    .fetch_one(&mut *tx)
    .await?;
    let reactivating_own = key_owner
        .as_ref()
        .map(|(uid, rev)| uid == &target_user_id && rev.is_none())
        .unwrap_or(false);
    if !reactivating_own && active_count >= max_devices {
        return Err(AppError::conflict(format!(
            "已达到最大受信任设备上限（{max_devices} 台），请先移除旧设备"
        )));
    }

    // Consume enrollment code atomically (single-use).
    let consumed = sqlx::query(
        "UPDATE enrollment_codes SET consumed_at = ?1 WHERE id = ?2 AND consumed_at IS NULL AND revoked_at IS NULL",
    )
    .bind(&now_str)
    .bind(&code_id)
    .execute(&mut *tx)
    .await?;
    if consumed.rows_affected() != 1 {
        return Err(AppError::unauthorized(40102, "邀请/绑定码已被使用"));
    }

    let mut id_buf = [0u8; 8];
    getrandom::getrandom(&mut id_buf).expect("OS RNG failure");
    let new_dev_row_id = format!("dev_{}", hex::encode(id_buf));

    let bound_dev_row_id = if let Some((existing_uid, _)) = key_owner {
        if existing_uid == target_user_id {
            let eid: String = sqlx::query_scalar(
                "SELECT id FROM user_devices WHERE user_id = ?1 AND (public_key = ?2 OR fingerprint = ?3) LIMIT 1",
            )
            .bind(&target_user_id)
            .bind(&pub_key_b64)
            .bind(&fingerprint)
            .fetch_one(&mut *tx)
            .await?;
            sqlx::query(
                r#"
                UPDATE user_devices
                SET device_id = ?1, device_name = ?2, platform = ?3, app_version = ?4,
                    bound_at = ?5, revoked_at = NULL
                WHERE id = ?6
                "#,
            )
            .bind(&device_id_meta)
            .bind(&device_name)
            .bind(&platform)
            .bind(&app_version)
            .bind(&now_str)
            .bind(&eid)
            .execute(&mut *tx)
            .await?;
            eid
        } else {
            // Prior owner revoked this key; reassign cleanly.
            sqlx::query("DELETE FROM user_devices WHERE public_key = ?1 OR fingerprint = ?2")
                .bind(&pub_key_b64)
                .bind(&fingerprint)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                r#"
                INSERT INTO user_devices (
                    id, user_id, public_key, fingerprint, device_id, device_name,
                    platform, app_version, bound_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                "#,
            )
            .bind(&new_dev_row_id)
            .bind(&target_user_id)
            .bind(&pub_key_b64)
            .bind(&fingerprint)
            .bind(&device_id_meta)
            .bind(&device_name)
            .bind(&platform)
            .bind(&app_version)
            .bind(&now_str)
            .execute(&mut *tx)
            .await?;
            new_dev_row_id
        }
    } else {
        sqlx::query(
            r#"
            INSERT INTO user_devices (
                id, user_id, public_key, fingerprint, device_id, device_name,
                platform, app_version, bound_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
            "#,
        )
        .bind(&new_dev_row_id)
        .bind(&target_user_id)
        .bind(&pub_key_b64)
        .bind(&fingerprint)
        .bind(&device_id_meta)
        .bind(&device_name)
        .bind(&platform)
        .bind(&app_version)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
        new_dev_row_id
    };

    tx.commit().await?;
    state.login_limiter.clear(&ip).await;

    if state.r2_backup.is_enabled() {
        let _ = state.r2_backup.sync_if_needed(true, "device_enroll_code").await;
    }

    let dev_view = TrustedDeviceConfig {
        public_key: pub_key_b64,
        fingerprint,
        device_id: device_id_meta,
        device_name: device_name.clone(),
        platform: platform.clone(),
        app_version: app_version.clone(),
        bound_at: now_str,
    };

    issue_session_response(
        &state,
        &headers,
        &target_user_id,
        &display_name,
        &role,
        Some(&bound_dev_row_id),
        device_name.as_deref(),
        platform.as_deref(),
        app_version.as_deref(),
        Some(dev_view),
        &format!("ENROLL_{}", purpose.to_ascii_uppercase()),
        "设备绑定成功",
    )
    .await
}

async fn device_login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<DeviceLoginPayload>,
) -> Result<Response, AppError> {
    if state.config.boot_mode() == BootMode::SetupRequired {
        return Err(setup_required_err());
    }
    let ip = extract_client_ip(&headers);
    if let Some(rem_sec) = state.login_limiter.check_locked(&ip).await {
        return Err(AppError::rate_limit(format!(
            "验证失败次数过多，请在 {rem_sec} 秒后重试"
        )));
    }

    let trimmed_pub = payload.public_key.trim();

    // Primary lookup: multi-user user_devices table joined with users.
    let device_row = sqlx::query(
        r#"
        SELECT d.id AS dev_row_id, d.user_id, d.public_key, d.fingerprint,
               d.device_id, d.device_name, d.platform, d.app_version, d.bound_at,
               u.display_name, u.role, u.status
        FROM user_devices d
        INNER JOIN users u ON u.id = d.user_id
        WHERE d.public_key = ?1 AND d.revoked_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(trimmed_pub)
    .fetch_optional(&state.pool)
    .await?;

    let (user_id, display_name, role, dev_row_id_opt, dev_view) = if let Some(r) = device_row {
        let status: String = r.get("status");
        if status != "active" {
            let fails = state.login_limiter.record_failure(&ip).await;
            record_audit_log(
                &state.pool,
                "anonymous",
                "none",
                Some(&ip),
                "DEVICE_LOGIN_FAILED",
                "auth",
                None,
                None,
                Some(json!({ "failures": fails, "reason": "user_suspended" })),
                "FAILED",
            )
            .await;
            return Err(AppError::unauthorized(40104, "该账号已被停用"));
        }
        let dev = TrustedDeviceConfig {
            public_key: r.get("public_key"),
            fingerprint: r.get("fingerprint"),
            device_id: r.try_get("device_id").ok().flatten(),
            device_name: r.try_get("device_name").ok().flatten(),
            platform: r.try_get("platform").ok().flatten(),
            app_version: r.try_get("app_version").ok().flatten(),
            bound_at: r.get("bound_at"),
        };
        (
            r.get::<String, _>("user_id"),
            r.get::<String, _>("display_name"),
            r.get::<String, _>("role"),
            Some(r.get::<String, _>("dev_row_id")),
            dev,
        )
    } else if let Some(trusted) = state.config.trusted_device() {
        // Legacy fallback solely if the public key matches runtime_configs["auth.trusted_device"]
        // and no revoked user_devices record exists for it.
        if !constant_time_eq(trimmed_pub, trusted.public_key.trim()) {
            let fails = state.login_limiter.record_failure(&ip).await;
            record_audit_log(
                &state.pool,
                "anonymous",
                "none",
                Some(&ip),
                "DEVICE_LOGIN_FAILED",
                "auth",
                None,
                None,
                Some(json!({ "failures": fails, "reason": "unknown_key" })),
                "FAILED",
            )
            .await;
            return Err(AppError::unauthorized(
                40104,
                "当前设备未授权或已被其他设备替换",
            ));
        }
        let revoked_exists: Option<String> = sqlx::query_scalar(
            "SELECT revoked_at FROM user_devices WHERE public_key = ?1 LIMIT 1",
        )
        .bind(trimmed_pub)
        .fetch_optional(&state.pool)
        .await?
        .flatten();
        if revoked_exists.is_some() {
            return Err(AppError::unauthorized(40104, "当前设备已被吊销"));
        }
        (
            OWNER_USER_ID.to_string(),
            "Owner".to_string(),
            "owner".to_string(),
            None,
            trusted,
        )
    } else {
        let fails = state.login_limiter.record_failure(&ip).await;
        record_audit_log(
            &state.pool,
            "anonymous",
            "none",
            Some(&ip),
            "DEVICE_LOGIN_FAILED",
            "auth",
            None,
            None,
            Some(json!({ "failures": fails, "reason": "no_trusted_device" })),
            "FAILED",
        )
        .await;
        return Err(AppError::unauthorized(
            40104,
            "当前设备未授权或已被其他设备替换",
        ));
    };

    if !state.auth_challenges.consume(&payload.challenge).await {
        let fails = state.login_limiter.record_failure(&ip).await;
        record_audit_log(
            &state.pool,
            "anonymous",
            "none",
            Some(&ip),
            "DEVICE_LOGIN_FAILED",
            "auth",
            None,
            None,
            Some(json!({ "failures": fails, "reason": "invalid_challenge" })),
            "FAILED",
        )
        .await;
        return Err(AppError::unauthorized(40105, "挑战码无效或已过期，请重试"));
    }

    if verify_p256_challenge_signature(&dev_view.public_key, &payload.challenge, &payload.signature)
        .is_err()
    {
        let fails = state.login_limiter.record_failure(&ip).await;
        record_audit_log(
            &state.pool,
            "anonymous",
            "none",
            Some(&ip),
            "DEVICE_LOGIN_FAILED",
            "auth",
            None,
            None,
            Some(json!({ "failures": fails, "reason": "bad_signature" })),
            "FAILED",
        )
        .await;
        return Err(AppError::unauthorized(40105, "设备密钥签名验证失败"));
    }

    state.login_limiter.clear(&ip).await;
    let now_str = Utc::now().to_rfc3339();
    let _ = sqlx::query("DELETE FROM auth_sessions WHERE expires_at <= ?1")
        .bind(&now_str)
        .execute(&state.pool)
        .await;

    issue_session_response(
        &state,
        &headers,
        &user_id,
        &display_name,
        &role,
        dev_row_id_opt.as_deref(),
        payload.device_name.as_deref(),
        payload.platform.as_deref(),
        payload.app_version.as_deref(),
        Some(dev_view),
        "DEVICE_LOGIN",
        "设备认证成功",
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn insert_session_token(
    state: &AppState,
    headers: &HeaderMap,
    user_id: &str,
    username: &str,
    role: &str,
    body_device_name: Option<&str>,
    body_device_id: Option<&str>,
    body_platform: Option<&str>,
    body_app_version: Option<&str>,
) -> Result<(String, DateTime<Utc>), AppError> {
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
            token_hash, user_id, username, role, ip_addr,
            device_name, device_id, platform, app_version,
            last_seen_at, expires_at, created_at
        )
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
        "#,
    )
    .bind(&token_hash)
    .bind(user_id)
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

    Ok((raw_token, expires_at))
}

#[allow(clippy::too_many_arguments)]
async fn issue_session_response(
    state: &AppState,
    headers: &HeaderMap,
    user_id: &str,
    username: &str,
    role: &str,
    device_row_id: Option<&str>,
    body_device_name: Option<&str>,
    body_platform: Option<&str>,
    body_app_version: Option<&str>,
    device: Option<TrustedDeviceConfig>,
    audit_action: &str,
    msg: &str,
) -> Result<Response, AppError> {
    let ip = extract_client_ip(headers);
    let (raw_token, expires_at) = insert_session_token(
        state,
        headers,
        user_id,
        username,
        role,
        body_device_name,
        device_row_id,
        body_platform,
        body_app_version,
    )
    .await?;

    record_audit_log(
        &state.pool,
        username,
        role,
        Some(&ip),
        audit_action,
        "auth",
        device.as_ref().map(|d| d.fingerprint.as_str()),
        None,
        Some(json!({ "role": role, "user_id": user_id })),
        "SUCCESS",
    )
    .await;

    let is_owner = matches!(role, "owner" | "admin");
    let resp = (
        StatusCode::OK,
        Json(json!({
            "code": 0,
            "msg": msg,
            "data": {
                "authenticated": true,
                "user_id": user_id,
                "username": username,
                "display_name": username,
                "role": role,
                "is_owner": is_owner,
                "device_id": device_row_id,
                "token": raw_token,
                "expires_at": expires_at.to_rfc3339(),
                "device": device,
            }
        })),
    )
        .into_response();
    Ok(resp)
}

async fn me(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    if state.config.boot_mode() == BootMode::SetupRequired {
        return Err(setup_required_err());
    }
    let Some(session) = lookup_valid_session(&state.pool, &headers).await else {
        return Err(AppError::unauthorized(401, "未登录"));
    };

    let is_owner = session.is_owner();
    let defaults = state.config.default_quotas();
    let user_row = sqlx::query(
        "SELECT display_name, quota_max_traders, quota_max_martin_slots, quota_max_price_alerts, quota_max_devices FROM users WHERE id = ?1 LIMIT 1",
    )
    .bind(&session.user_id)
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten();

    let (display_name, quotas) = if let Some(r) = user_row {
        let dn: String = r.get("display_name");
        let q = json!({
            "max_traders": r.try_get::<Option<i64>, _>("quota_max_traders").ok().flatten().unwrap_or(defaults.max_traders),
            "max_martin_slots": if is_owner { r.try_get::<Option<i64>, _>("quota_max_martin_slots").ok().flatten().unwrap_or(defaults.max_martin_slots) } else { 0 },
            "max_price_alerts": r.try_get::<Option<i64>, _>("quota_max_price_alerts").ok().flatten().unwrap_or(defaults.max_price_alerts),
            "max_devices": r.try_get::<Option<i64>, _>("quota_max_devices").ok().flatten().unwrap_or(defaults.max_devices),
        });
        (dn, q)
    } else {
        (
            session.username.clone(),
            json!({
                "max_traders": defaults.max_traders,
                "max_martin_slots": if is_owner { defaults.max_martin_slots } else { 0 },
                "max_price_alerts": defaults.max_price_alerts,
                "max_devices": defaults.max_devices,
            }),
        )
    };

    let device = if let Some(ref did) = session.device_id {
        sqlx::query(
            "SELECT public_key, fingerprint, device_id, device_name, platform, app_version, bound_at FROM user_devices WHERE id = ?1 LIMIT 1",
        )
        .bind(did)
        .fetch_optional(&state.pool)
        .await
        .ok()
        .flatten()
        .map(|r| TrustedDeviceConfig {
            public_key: r.get("public_key"),
            fingerprint: r.get("fingerprint"),
            device_id: r.try_get("device_id").ok().flatten(),
            device_name: r.try_get("device_name").ok().flatten(),
            platform: r.try_get("platform").ok().flatten(),
            app_version: r.try_get("app_version").ok().flatten(),
            bound_at: r.get("bound_at"),
        })
    } else {
        None
    };

    Ok(Json(ResponseEnvelope::ok(json!({
        "authenticated": true,
        "user_id": session.user_id,
        "username": session.username,
        "display_name": display_name,
        "role": session.role,
        "is_owner": is_owner,
        "device_id": session.device_id,
        "enrollment_required": is_owner && state.config.enrollment_required(),
        "pairing_mode_env_active": is_owner && state.config.pairing_mode_env_active(),
        "global_pause": state.config.global_pause(),
        "quotas": quotas,
        "device": device.or_else(|| if is_owner { state.config.trusted_device() } else { None }),
    }))))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/challenge", post(issue_challenge))
        .route("/pair", post(pair_device))
        .route("/enroll-device", post(enroll_device_with_code))
        .route("/device-login", post(device_login))
        .route("/me", get(me))
}

async fn get_trusted_device(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let row = sqlx::query(
        r#"
        SELECT rowid AS id, ip_addr, device_name, platform, app_version,
               created_at, last_seen_at, expires_at
        FROM auth_sessions
        WHERE rowid = ?1
        LIMIT 1
        "#,
    )
    .bind(session.session_id)
    .fetch_optional(&state.pool)
    .await?;

    let current_session = row.map(|r| {
        json!({
            "id": r.get::<i64, _>("id"),
            "ip_addr": r.try_get::<Option<String>, _>("ip_addr").ok().flatten(),
            "device_name": r.try_get::<Option<String>, _>("device_name").ok().flatten(),
            "platform": r.try_get::<Option<String>, _>("platform").ok().flatten(),
            "app_version": r.try_get::<Option<String>, _>("app_version").ok().flatten(),
            "created_at": r.get::<String, _>("created_at"),
            "last_seen_at": r.try_get::<Option<String>, _>("last_seen_at").ok().flatten(),
            "expires_at": r.get::<String, _>("expires_at"),
        })
    });

    Ok(Json(ResponseEnvelope::ok(json!({
        "device": state.config.trusted_device(),
        "enrollment_required": state.config.enrollment_required(),
        "pairing_mode_env_active": state.config.pairing_mode_env_active(),
        "current_session": current_session,
    }))))
}

async fn enroll_device(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Json(payload): Json<DeviceLoginPayload>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    if state.config.trusted_device().is_some() {
        return Err(AppError::conflict("已绑定受信任设备"));
    }
    let ip = extract_client_ip(&headers);
    let pub_key_b64 = payload.public_key.trim().to_string();
    let raw_pub = decode_p256_public_key(&pub_key_b64)
        .map_err(|e| AppError::bad_request(42200, format!("设备公钥格式无效: {e}")))?;

    if !state.auth_challenges.consume(&payload.challenge).await {
        return Err(AppError::unauthorized(40105, "挑战码无效或已过期，请重试"));
    }
    if verify_p256_challenge_signature(&pub_key_b64, &payload.challenge, &payload.signature)
        .is_err()
    {
        return Err(AppError::unauthorized(40105, "设备密钥签名验证失败"));
    }

    let fingerprint = compute_key_fingerprint(&raw_pub);
    let device_name = resolve_device_meta(payload.device_name.as_deref(), &headers, "x-device-name", 128);
    let device_id = resolve_device_meta(payload.device_id.as_deref(), &headers, "x-device-id", 128);
    let platform = resolve_device_meta(payload.platform.as_deref(), &headers, "x-app-platform", 32);
    let app_version = resolve_device_meta(payload.app_version.as_deref(), &headers, "x-app-version", 32);

    let dev = TrustedDeviceConfig {
        public_key: pub_key_b64,
        fingerprint: fingerprint.clone(),
        device_id: device_id.clone(),
        device_name: device_name.clone(),
        platform: platform.clone(),
        app_version: app_version.clone(),
        bound_at: Utc::now().to_rfc3339(),
    };

    let (bound, device_row_id) = state
        .config
        .bind_trusted_device(&state.pool, dev, false)
        .await?;
    if state.r2_backup.is_enabled() {
        if let Err(err) = state.r2_backup.sync_if_needed(true, "device_enroll").await {
            tracing::warn!(error = %err, "Immediate R2 sync after device enrollment failed");
        }
    }

    let (raw_token, expires_at) = insert_session_token(
        &state,
        &headers,
        &session.user_id,
        &session.username,
        &session.role,
        device_name.as_deref(),
        Some(&device_row_id),
        platform.as_deref(),
        app_version.as_deref(),
    )
    .await?;

    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "ENROLL_DEVICE",
        "auth",
        Some(&fingerprint),
        None,
        Some(json!({ "enrolled": true })),
        "SUCCESS",
    )
    .await;

    Ok(Json(ResponseEnvelope::ok(json!({
        "enrolled": true,
        "token": raw_token,
        "expires_at": expires_at.to_rfc3339(),
        "device": bound,
    }))))
}

async fn rotate_device_session(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let ip = extract_client_ip(&headers);
    sqlx::query("DELETE FROM auth_sessions WHERE user_id = ?1")
        .bind(&session.user_id)
        .execute(&state.pool)
        .await?;

    let (raw_token, expires_at) = insert_session_token(
        &state,
        &headers,
        &session.user_id,
        &session.username,
        &session.role,
        None,
        session.device_id.as_deref(),
        None,
        None,
    )
    .await?;

    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "ROTATE_SESSION",
        "auth_session",
        None,
        None,
        Some(json!({ "rotated": true, "user_id": session.user_id })),
        "SUCCESS",
    )
    .await;

    Ok(Json(ResponseEnvelope::ok(json!({
        "rotated": true,
        "token": raw_token,
        "expires_at": expires_at.to_rfc3339(),
    }))))
}

async fn list_my_devices(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let max_devices: i64 = sqlx::query_scalar(
        "SELECT quota_max_devices FROM users WHERE id = ?1 LIMIT 1",
    )
    .bind(&session.user_id)
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten()
    .flatten()
    .unwrap_or_else(|| state.config.default_quotas().max_devices);

    let rows = sqlx::query(
        r#"
        SELECT id, fingerprint, device_id, device_name, platform, app_version,
               bound_at, last_seen_at
        FROM user_devices
        WHERE user_id = ?1 AND revoked_at IS NULL
        ORDER BY bound_at DESC
        "#,
    )
    .bind(&session.user_id)
    .fetch_all(&state.pool)
    .await?;

    let devices: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let id: String = r.get("id");
            let is_current = session.device_id.as_deref() == Some(id.as_str());
            json!({
                "id": id,
                "fingerprint": r.get::<String, _>("fingerprint"),
                "device_id": r.try_get::<Option<String>, _>("device_id").ok().flatten(),
                "device_name": r.try_get::<Option<String>, _>("device_name").ok().flatten(),
                "platform": r.try_get::<Option<String>, _>("platform").ok().flatten(),
                "app_version": r.try_get::<Option<String>, _>("app_version").ok().flatten(),
                "bound_at": r.get::<String, _>("bound_at"),
                "last_seen_at": r.try_get::<Option<String>, _>("last_seen_at").ok().flatten(),
                "is_current": is_current,
            })
        })
        .collect();

    Ok(Json(ResponseEnvelope::ok(json!({
        "devices": devices,
        "max_devices": max_devices,
    }))))
}

async fn issue_self_link_code(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let max_devices: i64 = sqlx::query_scalar(
        "SELECT quota_max_devices FROM users WHERE id = ?1 LIMIT 1",
    )
    .bind(&session.user_id)
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten()
    .flatten()
    .unwrap_or_else(|| state.config.default_quotas().max_devices);

    let active_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_devices WHERE user_id = ?1 AND revoked_at IS NULL",
    )
    .bind(&session.user_id)
    .fetch_one(&state.pool)
    .await?;
    if active_count >= max_devices {
        return Err(AppError::conflict(format!(
            "已达到最大受信任设备上限（{max_devices} 台），请先移除旧设备"
        )));
    }

    let mut id_buf = [0u8; 8];
    getrandom::getrandom(&mut id_buf).expect("OS RNG failure");
    let code_id = format!("enr_{}", hex::encode(id_buf));
    let raw_code = generate_enrollment_code();
    let code_hash = hash_enrollment_code(&raw_code);
    let now = Utc::now();
    let now_str = now.to_rfc3339();
    let expires_at = (now + Duration::minutes(SELF_LINK_CODE_TTL_MINUTES)).to_rfc3339();

    sqlx::query(
        r#"
        INSERT INTO enrollment_codes (
            id, code_hash, target_user_id, issued_by_user_id, purpose, expires_at, created_at
        ) VALUES (?1, ?2, ?3, ?3, 'self_device_link', ?4, ?5)
        "#,
    )
    .bind(&code_id)
    .bind(&code_hash)
    .bind(&session.user_id)
    .bind(&expires_at)
    .bind(&now_str)
    .execute(&state.pool)
    .await?;

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "ISSUE_SELF_LINK_CODE",
        "enrollment_code",
        Some(&code_id),
        None,
        Some(json!({ "expires_at": expires_at })),
        "SUCCESS",
    )
    .await;

    Ok(Json(ResponseEnvelope::ok(json!({
        "enrollment_code": raw_code,
        "purpose": "self_device_link",
        "expires_at": expires_at,
    }))))
}

async fn revoke_my_device(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    axum::extract::Path(device_id): axum::extract::Path<String>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let now_str = Utc::now().to_rfc3339();
    let mut tx = state.pool.begin().await?;
    let res = sqlx::query(
        "UPDATE user_devices SET revoked_at = ?1 WHERE id = ?2 AND user_id = ?3 AND revoked_at IS NULL",
    )
    .bind(&now_str)
    .bind(&device_id)
    .bind(&session.user_id)
    .execute(&mut *tx)
    .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::not_found("未找到该受信任设备"));
    }
    sqlx::query("DELETE FROM auth_sessions WHERE user_id = ?1 AND device_id = ?2")
        .bind(&session.user_id)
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
        "REVOKE_DEVICE",
        "user_device",
        Some(&device_id),
        None,
        Some(json!({ "revoked": true, "user_id": session.user_id })),
        "SUCCESS",
    )
    .await;

    Ok(Json(ResponseEnvelope::ok(json!({ "revoked": true }))))
}

#[derive(Deserialize, Default)]
struct LogoutPayload {
    #[serde(default)]
    unbind_device: bool,
}

async fn logout_session(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    payload: Option<Json<LogoutPayload>>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let unbind = payload.map(|Json(p)| p.unbind_device).unwrap_or(false);
    let now_str = Utc::now().to_rfc3339();
    let mut tx = state.pool.begin().await?;
    sqlx::query("DELETE FROM auth_sessions WHERE rowid = ?1")
        .bind(session.session_id)
        .execute(&mut *tx)
        .await?;
    if unbind {
        if let Some(ref did) = session.device_id {
            sqlx::query(
                "UPDATE user_devices SET revoked_at = ?1 WHERE id = ?2 AND user_id = ?3",
            )
            .bind(&now_str)
            .bind(did)
            .bind(&session.user_id)
            .execute(&mut *tx)
            .await?;
            sqlx::query("DELETE FROM auth_sessions WHERE user_id = ?1 AND device_id = ?2")
                .bind(&session.user_id)
                .bind(did)
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await?;

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        if unbind { "LOGOUT_UNBIND" } else { "LOGOUT" },
        "auth_session",
        session.device_id.as_deref(),
        None,
        Some(json!({ "user_id": session.user_id, "unbind_device": unbind })),
        "SUCCESS",
    )
    .await;

    Ok(Json(ResponseEnvelope::ok(json!({
        "logged_out": true,
        "unbound_device": unbind,
    }))))
}

async fn unbind_device(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let ip = extract_client_ip(&headers);

    if !session.is_owner() {
        let now_str = Utc::now().to_rfc3339();
        let mut tx = state.pool.begin().await?;
        sqlx::query("DELETE FROM auth_sessions WHERE rowid = ?1")
            .bind(session.session_id)
            .execute(&mut *tx)
            .await?;
        if let Some(ref did) = session.device_id {
            sqlx::query("UPDATE user_devices SET revoked_at = ?1 WHERE id = ?2 AND user_id = ?3")
                .bind(&now_str)
                .bind(did)
                .bind(&session.user_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM auth_sessions WHERE user_id = ?1 AND device_id = ?2")
                .bind(&session.user_id)
                .bind(did)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        record_audit_log(
            &state.pool,
            &session.username,
            &session.role,
            Some(&ip),
            "UNBIND_DEVICE",
            "user_device",
            session.device_id.as_deref(),
            None,
            Some(json!({ "unbound": true, "user_id": session.user_id })),
            "SUCCESS",
        )
        .await;
        return Ok(Json(ResponseEnvelope::ok(json!({ "unbound": true }))));
    }

    let prev_fp = state.config.trusted_device().map(|d| d.fingerprint);
    let owner_active_devices: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_devices WHERE user_id = ?1 AND revoked_at IS NULL",
    )
    .bind(&session.user_id)
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);

    if owner_active_devices > 1 {
        if let Some(ref did) = session.device_id {
            let now_str = Utc::now().to_rfc3339();
            let mut tx = state.pool.begin().await?;
            sqlx::query("UPDATE user_devices SET revoked_at = ?1 WHERE id = ?2 AND user_id = ?3")
                .bind(&now_str)
                .bind(did)
                .bind(&session.user_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM auth_sessions WHERE user_id = ?1 AND device_id = ?2")
                .bind(&session.user_id)
                .bind(did)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Ok(Json(ResponseEnvelope::ok(json!({ "unbound": true }))));
        }
    }

    state.config.unbind_trusted_device(&state.pool).await?;

    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "UNBIND_DEVICE",
        "auth",
        prev_fp.as_deref(),
        None,
        Some(json!({ "unbound": true })),
        "SUCCESS",
    )
    .await;

    if state.r2_backup.is_enabled() {
        if let Err(err) = state.r2_backup.sync_if_needed(true, "device_unbind").await {
            tracing::warn!(error = %err, "Immediate R2 sync after device unbind failed");
        }
    }

    Ok(Json(ResponseEnvelope::ok(json!({ "unbound": true }))))
}

pub fn device_router() -> Router<AppState> {
    Router::new()
        .route("/auth/device", get(get_trusted_device).delete(unbind_device))
        .route("/auth/device/enroll", post(enroll_device))
        .route("/auth/device/rotate", post(rotate_device_session))
        .route("/auth/devices", get(list_my_devices))
        .route("/auth/devices/enrollment-code", post(issue_self_link_code))
        .route("/auth/devices/rotate", post(rotate_device_session))
        .route("/auth/devices/:device_id", delete(revoke_my_device))
        .route("/auth/logout", post(logout_session))
}
