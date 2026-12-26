use axum::{
    extract::{Extension, State},
    http::HeaderMap,
    routing::{get, post},
    Json, Router,
};
use chrono::Utc;
use rust_decimal::{prelude::ToPrimitive, Decimal};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{Row, SqlitePool};

use crate::{
    api::{
        auth::{extract_client_ip, record_audit_log, AuthSession},
        copytrade::reconcile_with_binance,
    },
    config::Settings,
    error::AppError,
    models::ResponseEnvelope,
    services::notifier::AlertPreferences,
    AppState,
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AppReleaseSettings {
    pub min_app_version: String,
    pub latest_app_version: String,
    pub release_url: String,
}

impl AppReleaseSettings {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            min_app_version: settings.min_app_version.clone(),
            latest_app_version: settings.latest_app_version.clone(),
            release_url: settings.app_release_url.clone(),
        }
    }

    fn normalized(&self) -> Self {
        Self {
            min_app_version: self.min_app_version.trim().to_string(),
            latest_app_version: self.latest_app_version.trim().to_string(),
            release_url: self.release_url.trim().to_string(),
        }
    }

    fn validate(&self) -> Result<(), String> {
        if self.min_app_version.trim().is_empty() {
            return Err("app_release.min_app_version 不能为空".to_string());
        }
        if self.latest_app_version.trim().is_empty() {
            return Err("app_release.latest_app_version 不能为空".to_string());
        }
        if self.release_url.trim().is_empty() {
            return Err("app_release.release_url 不能为空".to_string());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PollingSettings {
    pub default_poll_interval: i64,
    pub r2_sync_interval_sec: u64,
}

impl PollingSettings {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            default_poll_interval: settings.default_poll_interval,
            r2_sync_interval_sec: settings.r2_sync_interval_sec,
        }
    }

    fn validate(&self) -> Result<(), String> {
        if !(1..=60).contains(&self.default_poll_interval) {
            return Err("polling.default_poll_interval 必须在 1..=60 之间".to_string());
        }
        if !(5..=300).contains(&self.r2_sync_interval_sec) {
            return Err("polling.r2_sync_interval_sec 必须在 5..=300 之间".to_string());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RuntimeSettingsPayload {
    pub alerts: AlertPreferences,
    pub app_release: AppReleaseSettings,
    pub polling: PollingSettings,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct RuntimeSettingsUpdateDTO {
    pub alerts: Option<AlertPreferences>,
    pub app_release: Option<AppReleaseSettings>,
    pub polling: Option<PollingSettings>,
}

async fn load_runtime_config_json(pool: &SqlitePool, key: &str) -> Option<String> {
    let row = sqlx::query("SELECT value_json FROM runtime_configs WHERE key = ?1 LIMIT 1")
        .bind(key)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()?;
    row.try_get("value_json").ok()
}

async fn upsert_runtime_config(
    pool: &SqlitePool,
    key: &str,
    value: &impl Serialize,
    updated_by: &str,
) -> Result<(), AppError> {
    let value_json = serde_json::to_string(value)
        .map_err(|e| AppError::Internal(format!("序列化配置失败: {e}")))?;
    let now_str = Utc::now().to_rfc3339();
    sqlx::query(
        r#"
        INSERT INTO runtime_configs (key, value_json, is_secret, version, updated_by, updated_at)
        VALUES (?1, ?2, 0, 1, ?3, ?4)
        ON CONFLICT(key) DO UPDATE SET
            value_json = excluded.value_json,
            is_secret = 0,
            version = runtime_configs.version + 1,
            updated_by = excluded.updated_by,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(key)
    .bind(&value_json)
    .bind(updated_by)
    .bind(&now_str)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn load_effective_app_release(
    pool: &SqlitePool,
    settings: &Settings,
) -> AppReleaseSettings {
    if let Some(raw) = load_runtime_config_json(pool, "app_release").await {
        if let Ok(parsed) = serde_json::from_str::<AppReleaseSettings>(&raw) {
            let norm = parsed.normalized();
            if norm.validate().is_ok() {
                return norm;
            }
        }
    }
    AppReleaseSettings::from_settings(settings)
}

async fn load_effective_polling(pool: &SqlitePool, settings: &Settings) -> PollingSettings {
    if let Some(raw) = load_runtime_config_json(pool, "polling").await {
        if let Ok(parsed) = serde_json::from_str::<PollingSettings>(&raw) {
            if parsed.validate().is_ok() {
                return parsed;
            }
        }
    }
    PollingSettings::from_settings(settings)
}

async fn load_runtime_settings(state: &AppState) -> RuntimeSettingsPayload {
    let alerts = state.notifier.get_alert_prefs().await;
    let app_release = load_effective_app_release(&state.pool, &state.settings).await;
    let polling = load_effective_polling(&state.pool, &state.settings).await;
    RuntimeSettingsPayload {
        alerts,
        app_release,
        polling,
    }
}

async fn get_app_snapshot(
    State(state): State<AppState>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let now = Utc::now();
    let live_snap = reconcile_with_binance(&state).await;

    let unread_alerts = state.notifier.unread_app_alerts_count().await.unwrap_or(0);

    let (traders_total,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM monitored_traders WHERE is_deleted = 0")
            .fetch_one(&state.pool)
            .await?;
    let (traders_active,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM monitored_traders WHERE is_deleted = 0 AND is_active = 1",
    )
    .fetch_one(&state.pool)
    .await?;
    let (traders_open_positions,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM trader_positions WHERE is_deleted = 0 AND sub_pos_status = 'open'",
    )
    .fetch_one(&state.pool)
    .await?;

    let (copy_open_count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM copy_trade_positions WHERE status = 'open' AND is_deleted = 0",
    )
    .fetch_one(&state.pool)
    .await?;
    let (copy_pending_count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM copy_trade_pending_orders WHERE status IN ('PENDING', 'PARTIAL') AND is_deleted = 0",
    )
    .fetch_one(&state.pool)
    .await?;

    let realized_dec: Decimal = match live_snap.total_realized_pnl {
        Some(v) => v,
        None => {
            let rows = sqlx::query(
                "SELECT realized_pnl FROM copy_trade_positions WHERE is_deleted = 0 AND realized_pnl IS NOT NULL",
            )
            .fetch_all(&state.pool)
            .await?;
            rows.iter()
                .filter_map(|r| crate::db::get_opt_decimal(r, "realized_pnl"))
                .sum()
        }
    };

    let risk_cfg = state.risk.get_config().await;
    let martin_snap = state.martin.snapshot().await;
    let metrics_snap = state.metrics.snapshot();
    let ws_status = state.okx_ws.status().await;

    let pending_outbox_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_jobs WHERE status IN ('PENDING', 'RUNNING')",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);
    let dead_outbox_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_jobs WHERE status = 'DEAD'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);

    let r2_backup = state.r2_backup.status().await;

    Ok(Json(ResponseEnvelope::ok(json!({
        "server_time": now.to_rfc3339(),
        "server_version": env!("CARGO_PKG_VERSION"),
        "unread_alerts": unread_alerts,
        "traders": {
            "total": traders_total,
            "active": traders_active,
            "open_positions": traders_open_positions,
        },
        "copytrade": {
            "enabled": state.settings.binance_copy_trade_enabled,
            "manual_paused": risk_cfg.manual_paused,
            "circuit_broken": risk_cfg.circuit_broken,
            "open_count": copy_open_count,
            "pending_count": copy_pending_count,
            "wallet_balance": live_snap.wallet_balance.and_then(|d| d.to_f64()).unwrap_or(0.0),
            "unrealized_pnl": live_snap.unrealized_pnl.and_then(|d| d.to_f64()).unwrap_or(0.0),
            "realized_pnl": realized_dec.to_f64().unwrap_or(0.0),
        },
        "martin": {
            "running": martin_snap.running,
            "paused": martin_snap.paused,
            "cycle_count": martin_snap.cycle_id,
            "symbol": martin_snap.symbol,
            "filled_levels": martin_snap.grid.filled_levels,
            "max_levels": martin_snap.grid.max_levels,
            "unrealized_pnl": martin_snap.position.unrealized_pnl,
        },
        "metrics": {
            "order_success_rate_pct": metrics_snap.order_success_rate_pct.unwrap_or(0.0),
            "ws_connected": ws_status.connected,
            "pending_outbox_count": pending_outbox_count,
            "dead_outbox_count": dead_outbox_count,
            "okx_poll_errors": metrics_snap.okx_poll_errors,
        },
        "r2_backup": r2_backup,
    }))))
}

async fn get_settings(
    State(state): State<AppState>,
) -> Result<Json<ResponseEnvelope<RuntimeSettingsPayload>>, AppError> {
    let payload = load_runtime_settings(&state).await;
    Ok(Json(ResponseEnvelope::ok(payload)))
}

async fn update_settings(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Json(payload): Json<RuntimeSettingsUpdateDTO>,
) -> Result<Json<ResponseEnvelope<RuntimeSettingsPayload>>, AppError> {
    let prev = load_runtime_settings(&state).await;
    let before = serde_json::to_value(&prev).ok();

    let next_alerts = payload.alerts.unwrap_or_else(|| prev.alerts.clone()).normalized();
    next_alerts
        .validate()
        .map_err(|e| AppError::bad_request(42200, e))?;

    let next_release = payload
        .app_release
        .unwrap_or_else(|| prev.app_release.clone())
        .normalized();
    next_release
        .validate()
        .map_err(|e| AppError::bad_request(42200, e))?;

    let next_polling = payload.polling.unwrap_or_else(|| prev.polling.clone());
    next_polling
        .validate()
        .map_err(|e| AppError::bad_request(42200, e))?;

    let saved_alerts = state
        .notifier
        .set_alert_prefs(next_alerts, &session.username)
        .await
        .map_err(|e| AppError::bad_request(42200, e))?;
    upsert_runtime_config(&state.pool, "app_release", &next_release, &session.username).await?;
    upsert_runtime_config(&state.pool, "polling", &next_polling, &session.username).await?;

    let updated = RuntimeSettingsPayload {
        alerts: saved_alerts,
        app_release: next_release,
        polling: next_polling,
    };
    let after = serde_json::to_value(&updated).ok();

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "SETTINGS_UPDATE",
        "settings",
        Some("1"),
        before,
        after,
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();

    Ok(Json(ResponseEnvelope::ok(updated)))
}

async fn get_diagnostics(
    State(state): State<AppState>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let now = Utc::now();
    let now_str = now.to_rfc3339();
    let uptime_sec = (now - state.started_at).num_seconds().max(0);
    let r2_backup = state.r2_backup.status().await;
    let okx_ws = state.okx_ws.status().await;
    let app_release = load_effective_app_release(&state.pool, &state.settings).await;

    let app_notifications: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM app_notifications")
        .fetch_one(&state.pool)
        .await
        .unwrap_or(0);
    let position_events: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM position_events WHERE is_deleted = 0")
            .fetch_one(&state.pool)
            .await
            .unwrap_or(0);
    let copy_trade_positions: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM copy_trade_positions WHERE is_deleted = 0")
            .fetch_one(&state.pool)
            .await
            .unwrap_or(0);
    let outbox_pending: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_jobs WHERE status IN ('PENDING', 'RUNNING')",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);
    let outbox_dead: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM outbox_jobs WHERE status = 'DEAD'")
            .fetch_one(&state.pool)
            .await
            .unwrap_or(0);
    let active_sessions: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM auth_sessions WHERE expires_at > ?1")
            .bind(&now_str)
            .fetch_one(&state.pool)
            .await
            .unwrap_or(0);

    Ok(Json(ResponseEnvelope::ok(json!({
        "server_version": env!("CARGO_PKG_VERSION"),
        "app_env": state.settings.app_env,
        "uptime_sec": uptime_sec,
        "r2_backup": r2_backup,
        "okx_ws": okx_ws,
        "app_release": app_release,
        "db_counts": {
            "app_notifications": app_notifications,
            "position_events": position_events,
            "copy_trade_positions": copy_trade_positions,
            "outbox_pending": outbox_pending,
            "outbox_dead": outbox_dead,
            "active_sessions": active_sessions,
        },
    }))))
}

async fn trigger_manual_backup(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let synced = state
        .r2_backup
        .sync_if_needed(true, "manual")
        .await
        .map_err(AppError::Internal)?;
    let r2_backup = state.r2_backup.status().await;

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "MANUAL_R2_BACKUP",
        "system",
        Some("r2_backup"),
        None,
        Some(json!({ "synced": synced })),
        "SUCCESS",
    )
    .await;

    Ok(Json(ResponseEnvelope::ok(json!({
        "synced": synced,
        "r2_backup": r2_backup,
    }))))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/app/snapshot", get(get_app_snapshot))
        .route("/settings", get(get_settings).put(update_settings))
        .route("/system/diagnostics", get(get_diagnostics))
        .route("/system/backup", post(trigger_manual_backup))
}
