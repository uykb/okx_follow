use std::str::FromStr;

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::post,
    Json, Router,
};
use chrono::Utc;
use hmac::{Hmac, Mac};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::Row;

use crate::{
    config_store::constant_time_eq,
    db::row_to_event,
    error::AppError,
    models::ResponseEnvelope,
    services::notifier::NotifierBackend,
    AppState,
};

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Deserialize)]
struct WebhookSignalPayload {
    #[serde(default = "default_source")]
    source: String,
    action: String,
    symbol: String,
    #[serde(default)]
    side: Option<String>,
    #[serde(default)]
    price: Option<Value>,
    #[serde(default)]
    size: Option<Value>,
    #[serde(default)]
    signal_id: Option<String>,
    #[serde(default)]
    secret: Option<String>,
}

fn default_source() -> String {
    "tradingview".to_string()
}

fn parse_opt_decimal(v: Option<&Value>) -> Option<Decimal> {
    let val = v?;
    if let Some(s) = val.as_str() {
        Decimal::from_str(s.trim()).ok().filter(|&d| d > Decimal::ZERO)
    } else if let Some(f) = val.as_f64() {
        Decimal::from_f64_retain(f).filter(|&d| d > Decimal::ZERO)
    } else {
        val.as_i64().map(Decimal::from).filter(|&d| d > Decimal::ZERO)
    }
}

fn normalize_symbol_to_okx_inst(raw: &str) -> String {
    crate::services::symbols::to_okx_swap_inst(raw)
}

fn normalize_action_and_side(raw_action: &str, raw_side: Option<&str>) -> Result<(&'static str, &'static str), String> {
    let act = raw_action.trim().to_ascii_uppercase();
    let side_in = raw_side
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();

    let (ev_type, default_side) = match act.as_str() {
        "BUY" | "LONG" => ("OPEN", "long"),
        "SELL" | "SHORT" => ("OPEN", "short"),
        "OPEN" => ("OPEN", "long"),
        "ADD" => ("ADD", "long"),
        "REDUCE" => ("REDUCE", "long"),
        "CLOSE" | "FLAT" | "EXIT" => ("CLOSE", "long"),
        other => return Err(format!("Unsupported webhook action '{other}'")),
    };

    let final_side = match side_in.as_str() {
        "long" | "buy" => "long",
        "short" | "sell" => "short",
        _ => default_side,
    };

    Ok((ev_type, final_side))
}

fn verify_hmac_header(secret: &str, header_val: &str, raw_body: &[u8]) -> bool {
    let hex_sig = header_val
        .trim()
        .strip_prefix("sha256=")
        .unwrap_or(header_val.trim());
    let Ok(expected_bytes) = hex::decode(hex_sig) else {
        return false;
    };
    let Ok(mut mac) = HmacSha256::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(raw_body);
    mac.verify_slice(&expected_bytes).is_ok()
}

async fn ensure_webhook_trader(state: &AppState, source: &str) -> Result<(i64, String), AppError> {
    let clean: String = source
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(24)
        .collect();
    let src_name = if clean.is_empty() {
        "tradingview".to_string()
    } else {
        clean
    };
    let code = format!("webhook:{src_name}");
    let nick = format!("WH_{src_name}");

    if let Some(row) = sqlx::query(
        "SELECT id, nick_name FROM monitored_traders WHERE exchange = 'webhook' AND unique_code = ?1 AND is_deleted = 0 LIMIT 1",
    )
    .bind(&code)
    .fetch_optional(&state.pool)
    .await?
    {
        return Ok((row.get("id"), row.get("nick_name")));
    }

    let now_str = Utc::now().to_rfc3339();
    let row = sqlx::query(
        r#"
        INSERT INTO monitored_traders (
            user_id, exchange, unique_code, nick_name, is_active, poll_interval,
            created_at, updated_at, is_deleted
        ) VALUES ('default', 'webhook', ?1, ?2, 0, 60, ?3, ?3, 0)
        RETURNING id, nick_name
        "#,
    )
    .bind(&code)
    .bind(&nick)
    .bind(&now_str)
    .fetch_one(&state.pool)
    .await?;

    Ok((row.get("id"), row.get("nick_name")))
}

async fn receive_webhook_signal(
    State(state): State<AppState>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Result<(StatusCode, Json<ResponseEnvelope<Value>>), AppError> {
    if !state.plugins.is_enabled("source.webhook") {
        return Err(AppError::forbidden("Webhook signal plugin is disabled"));
    }

    let wh_cfg = state.plugins.get_config("source.webhook");
    let expected_secret = wh_cfg
        .get("secret")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if expected_secret.is_empty() {
        return Err(AppError::forbidden(
            "Webhook secret is not configured (fail-closed)",
        ));
    }

    let payload: WebhookSignalPayload = serde_json::from_slice(&raw_body)
        .map_err(|e| AppError::bad_request(42200, format!("Invalid JSON payload: {e}")))?;

    let authed = headers
        .get("x-sentinel-signature")
        .and_then(|v| v.to_str().ok())
        .map(|sig| verify_hmac_header(expected_secret, sig, &raw_body))
        .unwrap_or(false)
        || headers
            .get("x-webhook-secret")
            .and_then(|v| v.to_str().ok())
            .map(|s| constant_time_eq(s.trim(), expected_secret))
            .unwrap_or(false)
        || payload
            .secret
            .as_deref()
            .map(|s| constant_time_eq(s.trim(), expected_secret))
            .unwrap_or(false);

    if !authed {
        return Err(AppError::unauthorized(40101, "Invalid webhook signature or secret"));
    }

    let (event_type, pos_side) = normalize_action_and_side(&payload.action, payload.side.as_deref())
        .map_err(|e| AppError::bad_request(42200, e))?;
    let inst_id = normalize_symbol_to_okx_inst(&payload.symbol);
    let trigger_price = parse_opt_decimal(payload.price.as_ref()).unwrap_or(Decimal::ZERO);
    let pos_size = parse_opt_decimal(payload.size.as_ref());

    let (trader_id, trader_name) = ensure_webhook_trader(&state, &payload.source).await?;
    let now = Utc::now();
    let now_str = now.to_rfc3339();
    let sig_id = payload
        .signal_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{}_{}_{}", inst_id, event_type, now.timestamp_millis()));
    let dedup_id = format!("wh_{}_{sig_id}", payload.source.trim().to_ascii_lowercase());

    let exists: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM position_events WHERE dedup_id = ?1 LIMIT 1")
            .bind(&dedup_id)
            .fetch_optional(&state.pool)
            .await?;
    if exists.is_some() {
        return Ok((
            StatusCode::OK,
            Json(ResponseEnvelope::ok(json!({
                "accepted": true,
                "duplicate": true,
                "dedup_id": dedup_id,
            }))),
        ));
    }

    let sub_pos_id = format!("wh_{}_{}", inst_id.replace('-', "_"), pos_side);
    let raw_json = serde_json::to_string(&json!({
        "source": payload.source,
        "action": payload.action,
        "symbol": payload.symbol,
        "side": pos_side,
        "price": trigger_price.to_string(),
        "size": pos_size.map(|d| d.to_string()),
        "signal_id": sig_id,
    }))
    .unwrap_or_else(|_| "{}".to_string());

    let ev_row = sqlx::query(
        r#"
        INSERT INTO position_events (
            user_id, dedup_id, trader_id, sub_pos_id, event_type,
            inst_id, pos_side, trigger_price, current_price, pos_size, raw_data,
            notify_status, created_at, updated_at, is_deleted
        ) VALUES (
            'default', ?1, ?2, ?3, ?4,
            ?5, ?6, ?7, ?8, ?9, ?10,
            'SENT', ?11, ?11, 0
        ) RETURNING *
        "#,
    )
    .bind(&dedup_id)
    .bind(trader_id)
    .bind(&sub_pos_id)
    .bind(event_type)
    .bind(&inst_id)
    .bind(pos_side)
    .bind(trigger_price.to_string())
    .bind((trigger_price > Decimal::ZERO).then(|| trigger_price.to_string()))
    .bind(pos_size.map(|d| d.to_string()))
    .bind(&raw_json)
    .bind(&now_str)
    .fetch_one(&state.pool)
    .await?;

    let ev = row_to_event(&ev_row);
    state
        .notifier
        .send_structured_alert(
            "signal",
            "info",
            &format!("Webhook · {event_type} {inst_id}"),
            &format!("{} {} @ {}", trader_name, pos_side, trigger_price),
        )
        .await;

    let auto_copy = wh_cfg
        .get("auto_copytrade")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let dispatched = auto_copy && state.config.snapshot().binance_copy_trade_enabled;
    if dispatched {
        state.copytrade.process_webhook_event(&ev, &trader_name).await;
    }

    Ok((
        StatusCode::ACCEPTED,
        Json(ResponseEnvelope::ok(json!({
            "accepted": true,
            "duplicate": false,
            "dedup_id": dedup_id,
            "event_type": event_type,
            "inst_id": inst_id,
            "pos_side": pos_side,
            "dispatched": dispatched,
        }))),
    ))
}

async fn receive_user_webhook_signal(
    State(state): State<AppState>,
    Path(webhook_token): Path<String>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Result<(StatusCode, Json<ResponseEnvelope<Value>>), AppError> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT user_id, value_json FROM user_configs WHERE key = ?1",
    )
    .bind(crate::api::me::KEY_USER_WEBHOOK)
    .fetch_all(&state.pool)
    .await?;

    let mut matched: Option<(String, Value)> = None;
    for (uid, raw_json) in rows {
        if let Ok(v) = serde_json::from_str::<Value>(&raw_json) {
            if let Some(tok) = v.get("webhook_token").and_then(|t| t.as_str()) {
                if !tok.is_empty() && constant_time_eq(tok, webhook_token.trim()) {
                    matched = Some((uid, v));
                    break;
                }
            }
        }
    }

    let Some((target_user_id, cfg)) = matched else {
        return Err(AppError::not_found("Webhook endpoint not found"));
    };

    let user_status: Option<String> =
        sqlx::query_scalar("SELECT status FROM users WHERE id = ?1 LIMIT 1")
            .bind(&target_user_id)
            .fetch_optional(&state.pool)
            .await?;
    if user_status.as_deref() != Some("active") {
        return Err(AppError::forbidden("Webhook owner account is not active"));
    }

    if !cfg.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true) {
        return Err(AppError::forbidden("User webhook signal is disabled"));
    }

    let raw_secret = cfg
        .get("secret")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    let expected_secret = if crate::crypto::MasterKey::is_encrypted(raw_secret) {
        let mk = state
            .config
            .master_key()
            .ok_or_else(|| AppError::Internal("MASTER_ENCRYPTION_KEY missing".to_string()))?;
        mk.decrypt_strict(&target_user_id, crate::api::me::KEY_USER_WEBHOOK, raw_secret)
            .map_err(AppError::Internal)?
    } else {
        raw_secret.to_string()
    };
    if expected_secret.is_empty() {
        return Err(AppError::forbidden(
            "Webhook secret is not configured (fail-closed)",
        ));
    }

    let payload: WebhookSignalPayload = serde_json::from_slice(&raw_body)
        .map_err(|e| AppError::bad_request(42200, format!("Invalid JSON payload: {e}")))?;

    let authed = headers
        .get("x-sentinel-signature")
        .and_then(|v| v.to_str().ok())
        .map(|sig| verify_hmac_header(&expected_secret, sig, &raw_body))
        .unwrap_or(false)
        || headers
            .get("x-webhook-secret")
            .and_then(|v| v.to_str().ok())
            .map(|s| constant_time_eq(s.trim(), &expected_secret))
            .unwrap_or(false)
        || payload
            .secret
            .as_deref()
            .map(|s| constant_time_eq(s.trim(), &expected_secret))
            .unwrap_or(false);
    if !authed {
        return Err(AppError::unauthorized(40101, "Invalid webhook signature or secret"));
    }

    let (event_type, pos_side) = normalize_action_and_side(&payload.action, payload.side.as_deref())
        .map_err(|e| AppError::bad_request(42200, e))?;
    let inst_id = normalize_symbol_to_okx_inst(&payload.symbol);
    let trigger_price = parse_opt_decimal(payload.price.as_ref()).unwrap_or(Decimal::ZERO);
    let pos_size = parse_opt_decimal(payload.size.as_ref());

    let (trader_id, trader_name) =
        ensure_webhook_trader(&state, &format!("{target_user_id}_{}", payload.source)).await?;
    let now = Utc::now();
    let now_str = now.to_rfc3339();
    let sig_id = payload
        .signal_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{}_{}_{}", inst_id, event_type, now.timestamp_millis()));
    let dedup_id = format!(
        "whu_{target_user_id}_{}_{sig_id}",
        payload.source.trim().to_ascii_lowercase()
    );

    let exists: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM position_events WHERE dedup_id = ?1 LIMIT 1")
            .bind(&dedup_id)
            .fetch_optional(&state.pool)
            .await?;
    if exists.is_some() {
        return Ok((
            StatusCode::OK,
            Json(ResponseEnvelope::ok(json!({
                "accepted": true,
                "duplicate": true,
                "dedup_id": dedup_id,
            }))),
        ));
    }

    let sub_pos_id = format!("wh_{}_{}", inst_id.replace('-', "_"), pos_side);
    let raw_json = serde_json::to_string(&json!({
        "source": payload.source,
        "action": payload.action,
        "symbol": payload.symbol,
        "side": pos_side,
        "price": trigger_price.to_string(),
        "size": pos_size.map(|d| d.to_string()),
        "signal_id": sig_id,
        "user_id": target_user_id,
    }))
    .unwrap_or_else(|_| "{}".to_string());

    let ev_row = sqlx::query(
        r#"
        INSERT INTO position_events (
            user_id, dedup_id, trader_id, sub_pos_id, event_type,
            inst_id, pos_side, trigger_price, current_price, pos_size, raw_data,
            notify_status, created_at, updated_at, is_deleted
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5,
            ?6, ?7, ?8, ?9, ?10, ?11,
            'SENT', ?12, ?12, 0
        ) RETURNING *
        "#,
    )
    .bind(&target_user_id)
    .bind(&dedup_id)
    .bind(trader_id)
    .bind(&sub_pos_id)
    .bind(event_type)
    .bind(&inst_id)
    .bind(pos_side)
    .bind(trigger_price.to_string())
    .bind((trigger_price > Decimal::ZERO).then(|| trigger_price.to_string()))
    .bind(pos_size.map(|d| d.to_string()))
    .bind(&raw_json)
    .bind(&now_str)
    .fetch_one(&state.pool)
    .await?;

    let member_copy_enabled = state
        .user_runtimes
        .load_user_copytrade_strategy(&target_user_id)
        .await
        .enabled;
    if member_copy_enabled
        && cfg
            .get("auto_copytrade")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    {
        if let Some(member_ct) = state
            .user_runtimes
            .get_or_build_copytrade(&target_user_id)
            .await
        {
            let ev = crate::db::row_to_event(&ev_row);
            member_ct.process_webhook_event(&ev, &trader_name).await;
        }
    }

    state
        .notifier
        .publish_user_app_alert(
            &target_user_id,
            "signal",
            "info",
            &format!("Webhook · {event_type} {inst_id}"),
            &format!("{} {} @ {}", trader_name, pos_side, trigger_price),
        )
        .await;

    Ok((
        StatusCode::ACCEPTED,
        Json(ResponseEnvelope::ok(json!({
            "accepted": true,
            "duplicate": false,
            "dedup_id": dedup_id,
            "event_type": event_type,
            "inst_id": inst_id,
            "pos_side": pos_side,
        }))),
    ))
}

pub fn public_router() -> Router<AppState> {
    Router::new()
        .route("/webhooks/signal", post(receive_webhook_signal))
        .route(
            "/webhooks/signal/:webhook_token",
            post(receive_user_webhook_signal),
        )
}
