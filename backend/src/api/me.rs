use axum::{
    extract::{Extension, Path, State},
    http::HeaderMap,
    routing::{get, post, put},
    Json, Router,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    api::auth::{extract_client_ip, record_audit_log, AuthSession},
    config_store::{
        mask_secret, upsert_pretty_config, CopyTradeStrategyConfig, ExchangeBinanceConfig,
        ExchangeOkxConfig, KEY_COPYTRADE_STRATEGY, KEY_EXCHANGE_BINANCE, KEY_EXCHANGE_OKX,
    },
    crypto::MasterKey,
    error::AppError,
    models::ResponseEnvelope,
    plugins::PluginView,
    services::notifier::AlertPreferences,
    AppState,
};

pub const KEY_USER_WEBHOOK: &str = "webhook.source";

fn generate_hex(bytes_len: usize) -> String {
    let mut buf = vec![0u8; bytes_len];
    getrandom::getrandom(&mut buf).expect("OS RNG failure");
    hex::encode(buf)
}

fn keep_or_replace(current: &str, incoming: Option<&str>) -> String {
    match incoming {
        Some(v) => {
            let t = v.trim();
            if t.is_empty() || t.contains("****") || t == "***" {
                current.to_string()
            } else {
                t.to_string()
            }
        }
        None => current.to_string(),
    }
}

async fn load_user_config_json(
    pool: &sqlx::SqlitePool,
    user_id: &str,
    key: &str,
) -> Option<String> {
    sqlx::query_scalar::<_, String>(
        "SELECT value_json FROM user_configs WHERE user_id = ?1 AND key = ?2 LIMIT 1",
    )
    .bind(user_id)
    .bind(key)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

async fn save_user_config_json(
    pool: &sqlx::SqlitePool,
    user_id: &str,
    key: &str,
    value_json: &str,
    is_encrypted: bool,
) -> Result<(), AppError> {
    let now_str = Utc::now().to_rfc3339();
    sqlx::query(
        r#"
        INSERT INTO user_configs (user_id, key, value_json, is_encrypted, version, updated_at)
        VALUES (?1, ?2, ?3, ?4, 1, ?5)
        ON CONFLICT(user_id, key) DO UPDATE SET
            value_json = excluded.value_json,
            is_encrypted = excluded.is_encrypted,
            version = user_configs.version + 1,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(user_id)
    .bind(key)
    .bind(value_json)
    .bind(i64::from(is_encrypted))
    .bind(&now_str)
    .execute(pool)
    .await?;
    Ok(())
}

fn decrypt_field(mk: Option<&MasterKey>, user_id: &str, key: &str, val: &str) -> Result<String, AppError> {
    if !MasterKey::is_encrypted(val) {
        return Ok(val.to_string());
    }
    let k = mk.ok_or_else(|| AppError::Internal("MASTER_ENCRYPTION_KEY 未配置".to_string()))?;
    k.decrypt_or_legacy_plaintext(user_id, key, val)
        .map_err(AppError::Internal)
}

fn encrypt_field(mk: Option<&MasterKey>, user_id: &str, key: &str, val: &str) -> Result<String, AppError> {
    if val.is_empty() || MasterKey::is_encrypted(val) {
        return Ok(val.to_string());
    }
    if let Some(k) = mk {
        k.encrypt_str(user_id, key, val).map_err(AppError::Internal)
    } else {
        Ok(val.to_string())
    }
}

async fn claim_exchange_account(
    pool: &sqlx::SqlitePool,
    mk: Option<&MasterKey>,
    user_id: &str,
    venue: &str,
    plain_api_key: &str,
    plain_uid: Option<&str>,
) -> Result<(), AppError> {
    let trimmed_key = plain_api_key.trim();
    if trimmed_key.is_empty() {
        sqlx::query("DELETE FROM exchange_account_claims WHERE user_id = ?1 AND venue = ?2")
            .bind(user_id)
            .bind(venue)
            .execute(pool)
            .await?;
        return Ok(());
    }
    let Some(mk) = mk else {
        return Ok(());
    };
    let key_fp = mk.fingerprint(&format!("{venue}_api_key"), trimmed_key);
    let uid_fp = plain_uid
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|u| mk.fingerprint(&format!("{venue}_uid"), u));

    let conflict_key: Option<String> = sqlx::query_scalar(
        "SELECT user_id FROM exchange_account_claims WHERE venue = ?1 AND api_key_fingerprint = ?2 LIMIT 1",
    )
    .bind(venue)
    .bind(&key_fp)
    .fetch_optional(pool)
    .await?;
    if let Some(other) = conflict_key {
        if other != user_id {
            return Err(AppError::conflict(
                "该交易所 API Key 已被其他用户绑定，为避免跨用户订单对账冲突已拒绝绑定",
            ));
        }
    }

    if let Some(ref ufp) = uid_fp {
        let conflict_uid: Option<String> = sqlx::query_scalar(
            "SELECT user_id FROM exchange_account_claims WHERE venue = ?1 AND exchange_uid_fingerprint = ?2 LIMIT 1",
        )
        .bind(venue)
        .bind(ufp)
        .fetch_optional(pool)
        .await?;
        if let Some(other) = conflict_uid {
            if other != user_id {
                return Err(AppError::conflict(
                    "该交易所账户 UID 已被其他用户绑定，为避免跨用户订单对账冲突已拒绝绑定",
                ));
            }
        }
    }

    let now_str = Utc::now().to_rfc3339();
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM exchange_account_claims WHERE user_id = ?1 AND venue = ?2")
        .bind(user_id)
        .bind(venue)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        r#"
        INSERT INTO exchange_account_claims (
            user_id, venue, api_key_fingerprint, exchange_uid_fingerprint, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?5)
        "#,
    )
    .bind(user_id)
    .bind(venue)
    .bind(&key_fp)
    .bind(&uid_fp)
    .bind(&now_str)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn load_user_binance_plain(state: &AppState, user_id: &str) -> Result<ExchangeBinanceConfig, AppError> {
    let mk = state.config.master_key();
    if let Some(raw) = load_user_config_json(&state.pool, user_id, KEY_EXCHANGE_BINANCE).await {
        if let Ok(mut cfg) = serde_json::from_str::<ExchangeBinanceConfig>(&raw) {
            cfg.api_key = decrypt_field(mk.as_deref(), user_id, KEY_EXCHANGE_BINANCE, &cfg.api_key)?;
            cfg.secret_key = decrypt_field(mk.as_deref(), user_id, KEY_EXCHANGE_BINANCE, &cfg.secret_key)?;
            return Ok(cfg);
        }
    }
    if user_id == crate::config_store::OWNER_USER_ID {
        return Ok(ExchangeBinanceConfig::from_settings(&state.config.snapshot()));
    }
    Ok(ExchangeBinanceConfig::from_settings(&crate::config::Settings {
        binance_api_key: String::new(),
        binance_secret_key: String::new(),
        ..(*state.config.snapshot()).clone()
    }))
}

async fn load_user_okx_plain(state: &AppState, user_id: &str) -> Result<ExchangeOkxConfig, AppError> {
    let mk = state.config.master_key();
    if let Some(raw) = load_user_config_json(&state.pool, user_id, KEY_EXCHANGE_OKX).await {
        if let Ok(mut cfg) = serde_json::from_str::<ExchangeOkxConfig>(&raw) {
            cfg.api_key = decrypt_field(mk.as_deref(), user_id, KEY_EXCHANGE_OKX, &cfg.api_key)?;
            cfg.secret_key = decrypt_field(mk.as_deref(), user_id, KEY_EXCHANGE_OKX, &cfg.secret_key)?;
            cfg.passphrase = decrypt_field(mk.as_deref(), user_id, KEY_EXCHANGE_OKX, &cfg.passphrase)?;
            return Ok(cfg);
        }
    }
    if user_id == crate::config_store::OWNER_USER_ID {
        return Ok(ExchangeOkxConfig::from_settings(&state.config.snapshot()));
    }
    Ok(ExchangeOkxConfig::from_settings(&crate::config::Settings {
        okx_api_key: String::new(),
        okx_secret_key: String::new(),
        okx_passphrase: String::new(),
        ..(*state.config.snapshot()).clone()
    }))
}

async fn build_credentials_view(state: &AppState, user_id: &str) -> Result<Value, AppError> {
    let bn = load_user_binance_plain(state, user_id).await?;
    let okx = load_user_okx_plain(state, user_id).await?;
    let wh_raw = load_user_config_json(&state.pool, user_id, KEY_USER_WEBHOOK).await;
    let webhook = wh_raw
        .and_then(|r| serde_json::from_str::<Value>(&r).ok())
        .map(|v| {
            let tok = v["webhook_token"].as_str().unwrap_or("");
            let sec = v["secret"].as_str().unwrap_or("");
            json!({
                "configured": !tok.is_empty(),
                "webhook_url_path": if tok.is_empty() { Value::Null } else { json!(format!("/api/v1/webhooks/signal/{tok}")) },
                "webhook_token": if tok.is_empty() { Value::Null } else { json!(tok) },
                "has_secret": !sec.is_empty(),
                "secret_masked": if sec.is_empty() { String::new() } else { "***".to_string() },
            })
        })
        .unwrap_or_else(|| json!({ "configured": false }));

    Ok(json!({
        "exchange_binance": {
            "configured": !bn.api_key.is_empty() && !bn.secret_key.is_empty(),
            "api_key_masked": mask_secret(&bn.api_key),
            "has_api_key": !bn.api_key.is_empty(),
            "has_secret_key": !bn.secret_key.is_empty(),
            "futures_base_url": bn.futures_base_url,
        },
        "exchange_okx": {
            "configured": !okx.api_key.is_empty() && !okx.secret_key.is_empty() && !okx.passphrase.is_empty(),
            "api_key_masked": mask_secret(&okx.api_key),
            "has_api_key": !okx.api_key.is_empty(),
            "has_secret_key": !okx.secret_key.is_empty(),
            "has_passphrase": !okx.passphrase.is_empty(),
            "base_url": okx.base_url,
        },
        "webhook": webhook,
    }))
}

async fn get_my_credentials(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    Ok(Json(ResponseEnvelope::ok(
        build_credentials_view(&state, &session.user_id).await?,
    )))
}

#[derive(Deserialize, Default)]
struct CredentialsPatch {
    exchange_binance: Option<BinanceCredsPatch>,
    exchange_okx: Option<OkxCredsPatch>,
}

#[derive(Deserialize, Default)]
struct BinanceCredsPatch {
    api_key: Option<String>,
    secret_key: Option<String>,
    futures_base_url: Option<String>,
    clear_credentials: Option<bool>,
}

#[derive(Deserialize, Default)]
struct OkxCredsPatch {
    api_key: Option<String>,
    secret_key: Option<String>,
    passphrase: Option<String>,
    base_url: Option<String>,
    clear_credentials: Option<bool>,
}

async fn update_my_credentials(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Json(payload): Json<CredentialsPatch>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let mk = state.config.master_key();

    if let Some(patch) = payload.exchange_binance {
        let mut bn = load_user_binance_plain(&state, &session.user_id).await?;
        if patch.clear_credentials.unwrap_or(false) {
            bn.api_key.clear();
            bn.secret_key.clear();
        } else {
            bn.api_key = keep_or_replace(&bn.api_key, patch.api_key.as_deref());
            bn.secret_key = keep_or_replace(&bn.secret_key, patch.secret_key.as_deref());
        }
        if let Some(url) = patch.futures_base_url {
            let clean = url.trim().trim_end_matches('/');
            if !clean.is_empty() {
                bn.futures_base_url = clean.to_string();
            }
        }
        // Cross-user collision guard before saving!
        claim_exchange_account(
            &state.pool,
            mk.as_deref(),
            &session.user_id,
            "binance",
            &bn.api_key,
            None,
        )
        .await?;

        let mut enc_bn = bn.clone();
        enc_bn.api_key = encrypt_field(mk.as_deref(), &session.user_id, KEY_EXCHANGE_BINANCE, &bn.api_key)?;
        enc_bn.secret_key = encrypt_field(mk.as_deref(), &session.user_id, KEY_EXCHANGE_BINANCE, &bn.secret_key)?;
        let enc_json = serde_json::to_string_pretty(&enc_bn).map_err(|e| AppError::Internal(e.to_string()))?;
        save_user_config_json(&state.pool, &session.user_id, KEY_EXCHANGE_BINANCE, &enc_json, true).await?;

        if session.is_owner() {
            upsert_pretty_config(&state.pool, KEY_EXCHANGE_BINANCE, &enc_bn, true, &session.username).await?;
            let _ = state.config.reload_from_db(&state.pool).await;
            state.binance_client.invalidate_caches().await;
        }
        state.user_runtimes.invalidate_user(&session.user_id).await;
    }

    if let Some(patch) = payload.exchange_okx {
        let mut okx = load_user_okx_plain(&state, &session.user_id).await?;
        if patch.clear_credentials.unwrap_or(false) {
            okx.api_key.clear();
            okx.secret_key.clear();
            okx.passphrase.clear();
        } else {
            okx.api_key = keep_or_replace(&okx.api_key, patch.api_key.as_deref());
            okx.secret_key = keep_or_replace(&okx.secret_key, patch.secret_key.as_deref());
            okx.passphrase = keep_or_replace(&okx.passphrase, patch.passphrase.as_deref());
        }
        if let Some(url) = patch.base_url {
            let clean = url.trim().trim_end_matches('/');
            if !clean.is_empty() {
                okx.base_url = clean.to_string();
            }
        }
        claim_exchange_account(
            &state.pool,
            mk.as_deref(),
            &session.user_id,
            "okx",
            &okx.api_key,
            None,
        )
        .await?;

        let mut enc_okx = okx.clone();
        enc_okx.api_key = encrypt_field(mk.as_deref(), &session.user_id, KEY_EXCHANGE_OKX, &okx.api_key)?;
        enc_okx.secret_key = encrypt_field(mk.as_deref(), &session.user_id, KEY_EXCHANGE_OKX, &okx.secret_key)?;
        enc_okx.passphrase = encrypt_field(mk.as_deref(), &session.user_id, KEY_EXCHANGE_OKX, &okx.passphrase)?;
        let enc_json = serde_json::to_string_pretty(&enc_okx).map_err(|e| AppError::Internal(e.to_string()))?;
        save_user_config_json(&state.pool, &session.user_id, KEY_EXCHANGE_OKX, &enc_json, true).await?;

        if session.is_owner() {
            upsert_pretty_config(&state.pool, KEY_EXCHANGE_OKX, &enc_okx, true, &session.username).await?;
            let _ = state.config.reload_from_db(&state.pool).await;
        }
        state.user_runtimes.invalidate_user(&session.user_id).await;
    }

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "USER_CREDENTIALS_UPDATE",
        "user_configs",
        Some(&session.user_id),
        None,
        Some(json!({ "updated": true })),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();

    Ok(Json(ResponseEnvelope::ok(
        build_credentials_view(&state, &session.user_id).await?,
    )))
}

async fn get_my_copytrade_strategy(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
) -> Result<Json<ResponseEnvelope<CopyTradeStrategyConfig>>, AppError> {
    if let Some(raw) = load_user_config_json(&state.pool, &session.user_id, KEY_COPYTRADE_STRATEGY).await {
        if let Ok(cfg) = serde_json::from_str::<CopyTradeStrategyConfig>(&raw) {
            return Ok(Json(ResponseEnvelope::ok(cfg.normalized())));
        }
    }
    if session.is_owner() {
        return Ok(Json(ResponseEnvelope::ok(
            CopyTradeStrategyConfig::from_settings(&state.config.snapshot()),
        )));
    }
    let mut base = CopyTradeStrategyConfig::from_settings(&state.config.snapshot());
    base.enabled = false;
    base.target_trader_codes.clear();
    Ok(Json(ResponseEnvelope::ok(base.normalized())))
}

async fn update_my_copytrade_strategy(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Json(payload): Json<CopyTradeStrategyConfig>,
) -> Result<Json<ResponseEnvelope<CopyTradeStrategyConfig>>, AppError> {
    let norm = payload.normalized();
    let raw = serde_json::to_string_pretty(&norm).map_err(|e| AppError::Internal(e.to_string()))?;
    save_user_config_json(
        &state.pool,
        &session.user_id,
        KEY_COPYTRADE_STRATEGY,
        &raw,
        false,
    )
    .await?;
    if session.is_owner() {
        upsert_pretty_config(
            &state.pool,
            KEY_COPYTRADE_STRATEGY,
            &norm,
            false,
            &session.username,
        )
        .await?;
        let _ = state.config.reload_from_db(&state.pool).await;
    }
    state.r2_backup.trigger_sync();
    state.emit_user_state_delta(&session.user_id, "copytrade", "updated", None);
    Ok(Json(ResponseEnvelope::ok(norm)))
}

async fn get_my_alert_prefs(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
) -> Result<Json<ResponseEnvelope<AlertPreferences>>, AppError> {
    Ok(Json(ResponseEnvelope::ok(
        state.notifier.get_user_alert_prefs(&session.user_id).await,
    )))
}

async fn update_my_alert_prefs(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Json(payload): Json<AlertPreferences>,
) -> Result<Json<ResponseEnvelope<AlertPreferences>>, AppError> {
    let saved = state
        .notifier
        .set_user_alert_prefs(&session.user_id, payload, &session.username)
        .await
        .map_err(|e| AppError::bad_request(42200, e))?;
    state.r2_backup.trigger_sync();
    Ok(Json(ResponseEnvelope::ok(saved)))
}

async fn list_my_plugins(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
) -> Result<Json<ResponseEnvelope<Vec<PluginView>>>, AppError> {
    Ok(Json(ResponseEnvelope::ok(
        state.plugins.list_user_plugins(&session.user_id).await,
    )))
}

#[derive(Deserialize)]
struct MyPluginUpdateDTO {
    pub enabled: Option<bool>,
    pub config: Option<Value>,
}

async fn update_my_plugin(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Path(plugin_id): Path<String>,
    Json(payload): Json<MyPluginUpdateDTO>,
) -> Result<Json<ResponseEnvelope<PluginView>>, AppError> {
    if crate::plugins::plugin_scope(&plugin_id) != "user" {
        return Err(AppError::forbidden("仅主管理员可修改平台级插件"));
    }
    let updated = state
        .plugins
        .update_user_plugin(
            &session.user_id,
            &plugin_id,
            payload.enabled,
            payload.config,
            state.config.master_key().as_deref(),
            &session.username,
        )
        .await
        .map_err(|e| {
            if e.contains("not found") {
                AppError::not_found(e)
            } else {
                AppError::bad_request(42200, e)
            }
        })?;
    state.r2_backup.trigger_sync();
    state.emit_user_state_delta(&session.user_id, "plugins", "updated", None);
    Ok(Json(ResponseEnvelope::ok(updated)))
}

async fn rotate_my_webhook(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let token = generate_hex(12);
    let raw_secret = generate_hex(16);
    let enc_secret = encrypt_field(
        state.config.master_key().as_deref(),
        &session.user_id,
        KEY_USER_WEBHOOK,
        &raw_secret,
    )?;
    let cfg = json!({
        "webhook_token": token,
        "secret": enc_secret,
        "enabled": true,
        "auto_copytrade": true,
    });
    let raw_json = serde_json::to_string_pretty(&cfg).map_err(|e| AppError::Internal(e.to_string()))?;
    save_user_config_json(
        &state.pool,
        &session.user_id,
        KEY_USER_WEBHOOK,
        &raw_json,
        true,
    )
    .await?;

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "USER_WEBHOOK_ROTATE",
        "webhook",
        Some(&session.user_id),
        None,
        Some(json!({ "rotated": true })),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();

    Ok(Json(ResponseEnvelope::ok(json!({
        "webhook_token": token,
        "webhook_url_path": format!("/api/v1/webhooks/signal/{token}"),
        "secret": raw_secret,
    }))))
}

#[derive(Deserialize, Default)]
struct TestMyExchangePayload {
    okx_api_key: Option<String>,
    okx_secret_key: Option<String>,
    okx_passphrase: Option<String>,
    okx_base_url: Option<String>,
    binance_api_key: Option<String>,
    binance_secret_key: Option<String>,
    binance_futures_base_url: Option<String>,
}

async fn test_my_exchange_credentials(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Json(payload): Json<TestMyExchangePayload>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    use crate::collectors::{binance::BinanceApi, okx::OKXExchangeAdapter};
    use crate::config_store::ConfigStore;

    let mut cur_bn = load_user_binance_plain(&state, &session.user_id).await?;
    cur_bn.api_key = keep_or_replace(&cur_bn.api_key, payload.binance_api_key.as_deref());
    cur_bn.secret_key = keep_or_replace(&cur_bn.secret_key, payload.binance_secret_key.as_deref());
    if let Some(url) = payload
        .binance_futures_base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cur_bn.futures_base_url = url.trim_end_matches('/').to_string();
    }

    let mut cur_okx = load_user_okx_plain(&state, &session.user_id).await?;
    cur_okx.api_key = keep_or_replace(&cur_okx.api_key, payload.okx_api_key.as_deref());
    cur_okx.secret_key = keep_or_replace(&cur_okx.secret_key, payload.okx_secret_key.as_deref());
    cur_okx.passphrase = keep_or_replace(&cur_okx.passphrase, payload.okx_passphrase.as_deref());
    if let Some(url) = payload
        .okx_base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cur_okx.base_url = url.trim_end_matches('/').to_string();
    }

    let mut temp_settings = (*state.config.snapshot()).clone();
    temp_settings.binance_api_key = cur_bn.api_key.clone();
    temp_settings.binance_secret_key = cur_bn.secret_key.clone();
    if !cur_bn.futures_base_url.trim().is_empty() {
        temp_settings.binance_futures_base_url = cur_bn.futures_base_url.clone();
    }
    temp_settings.okx_api_key = cur_okx.api_key.clone();
    temp_settings.okx_secret_key = cur_okx.secret_key.clone();
    temp_settings.okx_passphrase = cur_okx.passphrase.clone();
    if !cur_okx.base_url.trim().is_empty() {
        temp_settings.okx_base_url = cur_okx.base_url.clone();
    }
    let temp_cfg = std::sync::Arc::new(ConfigStore::from_settings(temp_settings.clone()));

    let okx_result = if !temp_settings.okx_api_key.is_empty()
        && !temp_settings.okx_secret_key.is_empty()
        && !temp_settings.okx_passphrase.is_empty()
    {
        let adapter = OKXExchangeAdapter::with_config(temp_cfg.clone());
        match adapter.test_credentials().await {
            Ok(_) => json!({ "ok": true, "message": "OKX API 鉴权通过" }),
            Err(e) => json!({ "ok": false, "message": e.to_string() }),
        }
    } else {
        json!({ "ok": false, "skipped": true, "message": "未配置完整 OKX API" })
    };

    let binance_result =
        if !temp_settings.binance_api_key.is_empty() && !temp_settings.binance_secret_key.is_empty()
        {
            let client =
                crate::collectors::binance::BinanceFuturesClient::with_config(temp_cfg.clone());
            match client.get_account_summary().await {
                Ok(acct) => {
                    let dual = client.check_position_mode_dual().await.unwrap_or(false);
                    let bal = acct
                        .get("totalWalletBalance")
                        .or_else(|| acct.get("walletBalance"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let msg = if dual {
                        "币安连接成功，但检测到双向持仓 (Hedge Mode)，请切换为单向持仓 (One-way)"
                    } else {
                        "币安合约 API 鉴权通过（单向持仓正常）"
                    };
                    json!({
                        "ok": true,
                        "balance_usdt": bal,
                        "dual_position_mode": dual,
                        "message": msg,
                    })
                }
                Err(e) => json!({ "ok": false, "message": e }),
            }
        } else {
            json!({ "ok": false, "skipped": true, "message": "未配置完整币安 API" })
        };

    Ok(Json(ResponseEnvelope::ok(json!({
        "okx": okx_result,
        "binance": binance_result,
    }))))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/me/credentials",
            get(get_my_credentials).put(update_my_credentials),
        )
        .route(
            "/me/credentials/test-exchange",
            post(test_my_exchange_credentials),
        )
        .route(
            "/me/copytrade/strategy",
            get(get_my_copytrade_strategy).put(update_my_copytrade_strategy),
        )
        .route(
            "/me/alert-prefs",
            get(get_my_alert_prefs).put(update_my_alert_prefs),
        )
        .route("/me/plugins", get(list_my_plugins))
        .route("/me/plugins/:id", put(update_my_plugin))
        .route("/me/webhook/rotate", post(rotate_my_webhook))
}
