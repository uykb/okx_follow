use axum::{
    body::Body,
    extract::{Extension, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::Response,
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
    collectors::{binance::BinanceApi, okx::OKXExchangeAdapter},
    config::{format_symbol_caps, parse_symbol_caps, Settings},
    config_store::{
        mask_secret, upsert_pretty_config, AppReleaseRuntimeConfig, ConfigStore,
        CopyTradeStrategyConfig, ExchangeBinanceConfig, ExchangeOkxConfig, PollingRuntimeConfig,
        SecurityHttpConfig, KEY_APP_RELEASE, KEY_COPYTRADE_STRATEGY, KEY_EXCHANGE_BINANCE,
        KEY_EXCHANGE_HYPERLIQUID, KEY_EXCHANGE_OKX, KEY_POLLING, KEY_SECURITY_HTTP,
    },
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
    #[serde(default)]
    pub r2_max_backup_age_sec: Option<u64>,
}

impl PollingSettings {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            default_poll_interval: settings.default_poll_interval,
            r2_sync_interval_sec: settings.r2_sync_interval_sec,
            r2_max_backup_age_sec: Some(settings.r2_max_backup_age_sec),
        }
    }

    fn validate(&self) -> Result<(), String> {
        if !(1..=60).contains(&self.default_poll_interval) {
            return Err("polling.default_poll_interval 必须在 1..=60 之间".to_string());
        }
        if !(5..=300).contains(&self.r2_sync_interval_sec) {
            return Err("polling.r2_sync_interval_sec 必须在 5..=300 之间".to_string());
        }
        if let Some(age) = self.r2_max_backup_age_sec {
            if !(60..=86400).contains(&age) {
                return Err("polling.r2_max_backup_age_sec 必须在 60..=86400 之间".to_string());
            }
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

fn compare_semver_simple(a: &str, b: &str) -> std::cmp::Ordering {
    let parse = |v: &str| -> Vec<u32> {
        v.trim()
            .trim_start_matches(['v', 'V'])
            .split('-')
            .next()
            .unwrap_or("")
            .split('.')
            .map(|p| p.parse::<u32>().unwrap_or(0))
            .collect()
    };
    let pa = parse(a);
    let pb = parse(b);
    let max_len = pa.len().max(pb.len());
    for i in 0..max_len {
        let av = pa.get(i).copied().unwrap_or(0);
        let bv = pb.get(i).copied().unwrap_or(0);
        match av.cmp(&bv) {
            std::cmp::Ordering::Equal => continue,
            ord => return ord,
        }
    }
    std::cmp::Ordering::Equal
}

pub fn effective_app_release_from_settings(settings: &Settings) -> AppReleaseSettings {
    let mut rel = AppReleaseSettings::from_settings(settings).normalized();
    let pkg_ver = env!("CARGO_PKG_VERSION");
    if rel.latest_app_version.trim().is_empty()
        || compare_semver_simple(&rel.latest_app_version, pkg_ver) == std::cmp::Ordering::Less
    {
        rel.latest_app_version = pkg_ver.to_string();
    }
    rel
}

pub async fn load_effective_app_release(
    pool: &SqlitePool,
    settings: &Settings,
) -> AppReleaseSettings {
    let mut rel = if let Some(raw) = load_runtime_config_json(pool, KEY_APP_RELEASE).await {
        if let Ok(parsed) = serde_json::from_str::<AppReleaseSettings>(&raw) {
            let norm = parsed.normalized();
            if norm.validate().is_ok() {
                norm
            } else {
                AppReleaseSettings::from_settings(settings)
            }
        } else {
            AppReleaseSettings::from_settings(settings)
        }
    } else {
        AppReleaseSettings::from_settings(settings)
    };
    let pkg_ver = env!("CARGO_PKG_VERSION");
    if rel.latest_app_version.trim().is_empty()
        || compare_semver_simple(&rel.latest_app_version, pkg_ver) == std::cmp::Ordering::Less
    {
        rel.latest_app_version = pkg_ver.to_string();
    }
    rel
}

async fn load_effective_polling(pool: &SqlitePool, settings: &Settings) -> PollingSettings {
    if let Some(raw) = load_runtime_config_json(pool, KEY_POLLING).await {
        if let Ok(mut parsed) = serde_json::from_str::<PollingSettings>(&raw) {
            if parsed.r2_max_backup_age_sec.is_none() {
                parsed.r2_max_backup_age_sec = Some(settings.r2_max_backup_age_sec);
            }
            if parsed.validate().is_ok() {
                return parsed;
            }
        }
    }
    PollingSettings::from_settings(settings)
}

async fn load_runtime_settings(state: &AppState) -> RuntimeSettingsPayload {
    let cfg = state.config.snapshot();
    let alerts = state.notifier.get_alert_prefs().await;
    let app_release = load_effective_app_release(&state.pool, &cfg).await;
    let polling = load_effective_polling(&state.pool, &cfg).await;
    RuntimeSettingsPayload {
        alerts,
        app_release,
        polling,
    }
}

async fn get_app_snapshot(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let is_owner = session.is_owner();
    let now = Utc::now();
    let live_snap = if is_owner {
        reconcile_with_binance(&state).await
    } else {
        crate::api::copytrade::LiveBinanceSnapshot::default()
    };

    let unread_alerts = state
        .notifier
        .unread_user_app_alerts_count(&session.user_id)
        .await
        .unwrap_or(0);

    let (traders_total,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM trader_subscriptions s
        INNER JOIN monitored_traders t ON t.id = s.trader_id
        WHERE s.user_id = ?1 AND t.is_deleted = 0
        "#,
    )
    .bind(&session.user_id)
    .fetch_one(&state.pool)
    .await?;
    let (traders_active,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM trader_subscriptions s
        INNER JOIN monitored_traders t ON t.id = s.trader_id
        WHERE s.user_id = ?1 AND t.is_deleted = 0 AND s.is_active = 1
        "#,
    )
    .bind(&session.user_id)
    .fetch_one(&state.pool)
    .await?;
    let (traders_open_positions,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM trader_positions tp
        INNER JOIN trader_subscriptions s ON s.trader_id = tp.trader_id
        WHERE s.user_id = ?1 AND tp.is_deleted = 0 AND tp.sub_pos_status = 'open'
        "#,
    )
    .bind(&session.user_id)
    .fetch_one(&state.pool)
    .await?;

    let (copy_open_count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM copy_trade_positions WHERE status = 'open' AND is_deleted = 0 AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))",
    )
    .bind(&session.user_id)
    .fetch_one(&state.pool)
    .await?;
    let (copy_pending_count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM copy_trade_pending_orders WHERE status IN ('PENDING', 'PARTIAL') AND is_deleted = 0 AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))",
    )
    .bind(&session.user_id)
    .fetch_one(&state.pool)
    .await?;

    let realized_dec: Decimal = match live_snap.total_realized_pnl {
        Some(v) => v,
        None => {
            let rows = sqlx::query(
                "SELECT realized_pnl FROM copy_trade_positions WHERE is_deleted = 0 AND realized_pnl IS NOT NULL AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))",
            )
            .bind(&session.user_id)
            .fetch_all(&state.pool)
            .await?;
            rows.iter()
                .filter_map(|r| crate::db::get_opt_decimal(r, "realized_pnl"))
                .sum()
        }
    };

    let risk_cfg = state.risk.get_config_for(&session.user_id).await;
    let user_strat = state
        .user_runtimes
        .load_user_copytrade_strategy(&session.user_id)
        .await;
    let global_pause = state.config.global_pause();

    let martin_json = if is_owner {
        let martin_snap = state.martin.snapshot().await;
        json!({
            "running": martin_snap.running,
            "paused": martin_snap.paused,
            "cycle_count": martin_snap.cycle_id,
            "symbol": martin_snap.symbol,
            "filled_levels": martin_snap.grid.filled_levels,
            "max_levels": martin_snap.grid.max_levels,
            "unrealized_pnl": martin_snap.position.unrealized_pnl,
        })
    } else {
        json!({
            "running": false,
            "paused": true,
            "cycle_count": 0,
            "symbol": "",
            "filled_levels": 0,
            "max_levels": 0,
            "unrealized_pnl": 0.0,
        })
    };

    let pending_outbox_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_jobs WHERE status IN ('PENDING', 'RUNNING') AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))",
    )
    .bind(&session.user_id)
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);
    let dead_outbox_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_jobs WHERE status = 'DEAD' AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))",
    )
    .bind(&session.user_id)
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);

    let mut resp = json!({
        "server_time": now.to_rfc3339(),
        "server_version": env!("CARGO_PKG_VERSION"),
        "is_owner": is_owner,
        "global_pause": global_pause,
        "unread_alerts": unread_alerts,
        "traders": {
            "total": traders_total,
            "active": traders_active,
            "open_positions": traders_open_positions,
        },
        "copytrade": {
            "enabled": user_strat.enabled,
            "manual_paused": risk_cfg.manual_paused,
            "circuit_broken": risk_cfg.circuit_broken,
            "open_count": copy_open_count,
            "pending_count": copy_pending_count,
            "wallet_balance": live_snap.wallet_balance.and_then(|d| d.to_f64()).unwrap_or(0.0),
            "unrealized_pnl": live_snap.unrealized_pnl.and_then(|d| d.to_f64()).unwrap_or(0.0),
            "realized_pnl": realized_dec.to_f64().unwrap_or(0.0),
        },
        "martin": martin_json,
    });

    if is_owner {
        let metrics_snap = state.metrics.snapshot();
        let ws_status = state.okx_ws.status().await;
        let r2_backup = state.r2_backup.status().await;
        if let Some(obj) = resp.as_object_mut() {
            obj.insert(
                "metrics".to_string(),
                json!({
                    "order_success_rate_pct": metrics_snap.order_success_rate_pct.unwrap_or(0.0),
                    "ws_connected": ws_status.connected,
                    "pending_outbox_count": pending_outbox_count,
                    "dead_outbox_count": dead_outbox_count,
                    "okx_poll_errors": metrics_snap.okx_poll_errors,
                }),
            );
            obj.insert(
                "r2_backup".to_string(),
                serde_json::to_value(r2_backup).unwrap_or(Value::Null),
            );
        }
    } else if let Some(obj) = resp.as_object_mut() {
        let ws_status = state.okx_ws.status().await;
        obj.insert(
            "metrics".to_string(),
            json!({
                "order_success_rate_pct": Value::Null,
                "ws_connected": ws_status.connected,
                "pending_outbox_count": pending_outbox_count,
                "dead_outbox_count": dead_outbox_count,
                "okx_poll_errors": 0,
            }),
        );
    }

    Ok(Json(ResponseEnvelope::ok(resp)))
}

async fn get_settings(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
) -> Result<Json<ResponseEnvelope<RuntimeSettingsPayload>>, AppError> {
    let mut payload = load_runtime_settings(&state).await;
    payload.alerts = state.notifier.get_user_alert_prefs(&session.user_id).await;
    Ok(Json(ResponseEnvelope::ok(payload)))
}

async fn update_settings(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Json(payload): Json<RuntimeSettingsUpdateDTO>,
) -> Result<Json<ResponseEnvelope<RuntimeSettingsPayload>>, AppError> {
    if !session.is_owner() && (payload.app_release.is_some() || payload.polling.is_some()) {
        return Err(AppError::forbidden("仅主管理员可修改轮询与版本发布设置"));
    }
    let mut prev = load_runtime_settings(&state).await;
    prev.alerts = state.notifier.get_user_alert_prefs(&session.user_id).await;
    let before = serde_json::to_value(&prev).ok();

    let next_alerts = payload
        .alerts
        .unwrap_or_else(|| prev.alerts.clone())
        .normalized();
    next_alerts
        .validate()
        .map_err(|e| AppError::bad_request(42200, e))?;

    let saved_alerts = state
        .notifier
        .set_user_alert_prefs(&session.user_id, next_alerts, &session.username)
        .await
        .map_err(|e| AppError::bad_request(42200, e))?;

    let (next_release, next_polling) = if session.is_owner() {
        let next_release = payload
            .app_release
            .unwrap_or_else(|| prev.app_release.clone())
            .normalized();
        next_release
            .validate()
            .map_err(|e| AppError::bad_request(42200, e))?;

        let mut next_polling = payload.polling.unwrap_or_else(|| prev.polling.clone());
        if next_polling.r2_max_backup_age_sec.is_none() {
            next_polling.r2_max_backup_age_sec = Some(
                prev.polling
                    .r2_max_backup_age_sec
                    .unwrap_or_else(|| state.config.snapshot().r2_max_backup_age_sec),
            );
        }
        next_polling
            .validate()
            .map_err(|e| AppError::bad_request(42200, e))?;

        let rel_row = AppReleaseRuntimeConfig {
            min_app_version: next_release.min_app_version.clone(),
            latest_app_version: next_release.latest_app_version.clone(),
            release_url: next_release.release_url.clone(),
        };
        let poll_row = PollingRuntimeConfig {
            default_poll_interval: next_polling.default_poll_interval,
            r2_sync_interval_sec: next_polling.r2_sync_interval_sec,
            r2_max_backup_age_sec: next_polling.r2_max_backup_age_sec.unwrap_or(3600),
        };
        upsert_pretty_config(&state.pool, KEY_APP_RELEASE, &rel_row, false, &session.username)
            .await?;
        upsert_pretty_config(&state.pool, KEY_POLLING, &poll_row, false, &session.username)
            .await?;
        {
            let mut cache = state.app_update_cache.write().await;
            *cache = (0, None);
        }
        let _ = state.config.reload_from_db(&state.pool).await;
        (next_release, next_polling)
    } else {
        (prev.app_release, prev.polling)
    };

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
        Some(&session.user_id),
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
    let cfg = state.config.snapshot();
    let now = Utc::now();
    let now_str = now.to_rfc3339();
    let uptime_sec = (now - state.started_at).num_seconds().max(0);
    let r2_backup = state.r2_backup.status().await;
    let okx_ws = state.okx_ws.status().await;
    let app_release = load_effective_app_release(&state.pool, &cfg).await;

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
        "app_env": cfg.app_env,
        "uptime_sec": uptime_sec,
        "r2_backup": r2_backup,
        "okx_ws": okx_ws,
        "user_stream_connected": state.user_stream.is_connected(),
        "enabled_plugins_count": state.plugins.enabled_plugins_count(),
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

#[derive(Deserialize, Default)]
struct ManualBackupQuery {
    #[serde(default, deserialize_with = "crate::api::deserialize_flexible_bool")]
    force_overwrite: bool,
}

async fn trigger_manual_backup(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Query(q): Query<ManualBackupQuery>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let reason = if q.force_overwrite {
        "manual_force"
    } else {
        "manual"
    };
    let synced = state
        .r2_backup
        .sync_if_needed(true, reason)
        .await
        .map_err(AppError::Internal)?;
    let r2_backup = state.r2_backup.status().await;

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        if q.force_overwrite {
            "MANUAL_R2_FORCE_OVERWRITE"
        } else {
            "MANUAL_R2_BACKUP"
        },
        "system",
        Some("r2_backup"),
        None,
        Some(json!({ "synced": synced, "force_overwrite": q.force_overwrite })),
        "SUCCESS",
    )
    .await;

    Ok(Json(ResponseEnvelope::ok(json!({
        "synced": synced,
        "r2_backup": r2_backup,
    }))))
}

async fn list_r2_backups(
    State(state): State<AppState>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let enabled = state.r2_backup.is_enabled();
    let items = if enabled {
        state
            .r2_backup
            .list_snapshots()
            .await
            .map_err(AppError::Internal)?
    } else {
        Vec::new()
    };
    let pitr_config = state.plugins.get_config("backup.r2_pitr");
    Ok(Json(ResponseEnvelope::ok(json!({
        "enabled": enabled,
        "items": items,
        "pitr_config": pitr_config,
    }))))
}

#[derive(Deserialize)]
struct RollbackBackupDTO {
    pub key: String,
}

async fn rollback_r2_backup(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Json(payload): Json<RollbackBackupDTO>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let result = state
        .r2_backup
        .rollback_snapshot(&payload.key)
        .await
        .map_err(|e| {
            if e.contains("非法") {
                AppError::bad_request(40020, e)
            } else {
                AppError::Internal(e)
            }
        })?;

    // Re-hydrate in-memory config & plugin states after rollback
    let _ = state.config.hydrate_from_db(&state.pool).await;
    state.plugins.load_from_db().await;
    state.emit_state_delta("all", "rollback", None);

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "R2_PITR_ROLLBACK",
        "system",
        Some(&payload.key),
        None,
        Some(result.clone()),
        "SUCCESS",
    )
    .await;

    Ok(Json(ResponseEnvelope::ok(result)))
}

async fn build_system_config_response(state: &AppState) -> Value {
    let cfg = state.config.snapshot();
    let r2_status = state.r2_backup.status().await;
    let has_okx = !cfg.okx_api_key.is_empty()
        && !cfg.okx_secret_key.is_empty()
        && !cfg.okx_passphrase.is_empty();
    let has_binance = !cfg.binance_api_key.is_empty() && !cfg.binance_secret_key.is_empty();
    let has_hl = !cfg.hyperliquid_private_key.is_empty();
    let hl_signer = if has_hl {
        crate::collectors::hyperliquid::derive_eth_address(&cfg.hyperliquid_private_key)
            .unwrap_or_default()
    } else {
        String::new()
    };
    let caps_str = format_symbol_caps(&cfg.binance_symbol_leverage_caps);

    json!({
        "exchange_okx": {
            "has_credentials": has_okx,
            "api_key_masked": mask_secret(&cfg.okx_api_key),
            "base_url": cfg.okx_base_url,
            "request_timeout": cfg.okx_request_timeout,
            "rate_limit_calls": cfg.okx_rate_limit_calls,
            "rate_limit_period": cfg.okx_rate_limit_period,
            "ws_url": cfg.okx_ws_url,
            "ws_auto_subscribe": cfg.okx_ws_auto_subscribe,
        },
        "exchange_binance": {
            "has_credentials": has_binance,
            "api_key_masked": mask_secret(&cfg.binance_api_key),
            "futures_base_url": cfg.binance_futures_base_url,
        },
        "exchange_hyperliquid": {
            "has_credentials": has_hl,
            "private_key_masked": mask_secret(&cfg.hyperliquid_private_key),
            "wallet_address": cfg.hyperliquid_wallet_address,
            "signer_address": hl_signer,
            "vault_address": cfg.hyperliquid_vault_address,
            "exchange_url": cfg.hyperliquid_exchange_url,
            "info_url": cfg.hyperliquid_info_url,
        },
        "copytrade_strategy": {
            "enabled": cfg.binance_copy_trade_enabled,
            "target_trader_codes": cfg.binance_target_trader_codes,
            "notional_multiplier": cfg.binance_notional_multiplier,
            "margin_type": cfg.binance_margin_type,
            "sizing_mode": cfg.copy_sizing_mode,
            "fixed_notional_usd": cfg.copy_fixed_notional_usd,
            "copy_ratio": cfg.copy_ratio,
            "max_order_notional_usd": cfg.copy_max_order_notional_usd,
            "below_min_action": cfg.copy_below_min_action,
            "leverage_mode": cfg.copy_leverage_mode,
            "fixed_leverage": cfg.copy_fixed_leverage,
            "invest_amount_usd": cfg.copy_invest_amount_usd,
            "smart_scale": cfg.copy_smart_scale,
            "max_open_age_sec": cfg.binance_max_open_age_sec,
            "max_add_multiplier": cfg.binance_max_add_multiplier,
            "avg_px_drift_warn_pct": cfg.binance_avg_px_drift_warn_pct,
            "symbol_leverage_caps": cfg.binance_symbol_leverage_caps,
            "symbol_leverage_caps_text": caps_str,
            "unfavorable_half_ratio": cfg.copy_unfavorable_half_ratio,
            "limit_time_in_force": cfg.copy_limit_time_in_force,
            "limit_max_wait_sec": cfg.copy_limit_max_wait_sec,
            "limit_move_price_ticks": cfg.copy_limit_move_price_ticks,
            "limit_expire_fallback_market": cfg.copy_limit_expire_fallback_market,
            "limit_poll_interval_sec": cfg.copy_limit_poll_interval_sec,
        },
        "security_http": {
            "allowed_origins": cfg.allowed_origins,
            "session_ttl_days": cfg.session_ttl_days,
        },
        "polling": {
            "default_poll_interval": cfg.default_poll_interval,
            "r2_sync_interval_sec": cfg.r2_sync_interval_sec,
            "r2_max_backup_age_sec": cfg.r2_max_backup_age_sec,
        },
        "app_release": {
            "min_app_version": cfg.min_app_version,
            "latest_app_version": cfg.latest_app_version,
            "release_url": cfg.app_release_url,
        },
        "auth": {
            "has_trusted_device": state.config.trusted_device().is_some(),
        },
        "r2_boot": {
            "enabled": cfg.r2_enabled(),
            "source": cfg.r2_boot_source,
            "bucket": cfg.r2_bucket,
            "object_key": cfg.r2_object_key,
            "require_restore": cfg.r2_require_restore,
            "conflict_detected": r2_status.conflict_detected,
        },
    })
}

async fn get_system_config(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    if !session.is_owner() {
        return Err(AppError::forbidden("仅主管理员可查看系统配置"));
    }
    Ok(Json(ResponseEnvelope::ok(
        build_system_config_response(&state).await,
    )))
}

#[derive(Deserialize, Default)]
struct OkxConfigPatch {
    api_key: Option<String>,
    secret_key: Option<String>,
    passphrase: Option<String>,
    clear_credentials: Option<bool>,
    base_url: Option<String>,
    request_timeout: Option<f64>,
    rate_limit_calls: Option<usize>,
    rate_limit_period: Option<f64>,
    ws_url: Option<String>,
    ws_auto_subscribe: Option<bool>,
}

#[derive(Deserialize, Default)]
struct BinanceConfigPatch {
    api_key: Option<String>,
    secret_key: Option<String>,
    clear_credentials: Option<bool>,
    futures_base_url: Option<String>,
}

#[derive(Deserialize, Default)]
struct HyperliquidConfigPatch {
    wallet_address: Option<String>,
    private_key: Option<String>,
    vault_address: Option<String>,
    exchange_url: Option<String>,
    info_url: Option<String>,
    clear_credentials: Option<bool>,
}

#[derive(Deserialize, Default)]
struct CopyTradeStrategyPatch {
    enabled: Option<bool>,
    target_trader_codes: Option<Vec<String>>,
    notional_multiplier: Option<f64>,
    margin_type: Option<String>,
    sizing_mode: Option<String>,
    fixed_notional_usd: Option<f64>,
    copy_ratio: Option<f64>,
    max_order_notional_usd: Option<f64>,
    below_min_action: Option<String>,
    leverage_mode: Option<String>,
    fixed_leverage: Option<i64>,
    invest_amount_usd: Option<f64>,
    smart_scale: Option<f64>,
    max_open_age_sec: Option<i64>,
    max_add_multiplier: Option<f64>,
    avg_px_drift_warn_pct: Option<f64>,
    symbol_leverage_caps: Option<std::collections::HashMap<String, i64>>,
    symbol_leverage_caps_text: Option<String>,
    unfavorable_half_ratio: Option<f64>,
    limit_time_in_force: Option<String>,
    limit_max_wait_sec: Option<i64>,
    limit_move_price_ticks: Option<i64>,
    limit_expire_fallback_market: Option<bool>,
    limit_poll_interval_sec: Option<u64>,
}

#[derive(Deserialize, Default)]
struct SecurityHttpPatch {
    allowed_origins: Option<Vec<String>>,
    session_ttl_days: Option<i64>,
}

#[derive(Deserialize, Default)]
struct SystemConfigUpdateDTO {
    exchange_okx: Option<OkxConfigPatch>,
    exchange_binance: Option<BinanceConfigPatch>,
    exchange_hyperliquid: Option<HyperliquidConfigPatch>,
    copytrade_strategy: Option<CopyTradeStrategyPatch>,
    security_http: Option<SecurityHttpPatch>,
    polling: Option<PollingSettings>,
    app_release: Option<AppReleaseSettings>,
}

fn keep_or_replace(current: &str, incoming: Option<&str>) -> String {
    match incoming {
        Some(v) => {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                current.to_string()
            } else {
                trimmed.to_string()
            }
        }
        None => current.to_string(),
    }
}

async fn update_system_config(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Json(payload): Json<SystemConfigUpdateDTO>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    if !session.is_owner() {
        return Err(AppError::forbidden("仅主管理员可修改系统配置"));
    }

    let before = state.config.snapshot();
    let mut updated_sections: Vec<&str> = Vec::new();
    let mut binance_changed = false;

    if let Some(patch) = payload.exchange_okx {
        let mut okx = ExchangeOkxConfig::from_settings(&before);
        if patch.clear_credentials.unwrap_or(false) {
            okx.api_key.clear();
            okx.secret_key.clear();
            okx.passphrase.clear();
        } else {
            okx.api_key = keep_or_replace(&okx.api_key, patch.api_key.as_deref());
            okx.secret_key = keep_or_replace(&okx.secret_key, patch.secret_key.as_deref());
            okx.passphrase = keep_or_replace(&okx.passphrase, patch.passphrase.as_deref());
        }
        if let Some(v) = patch.base_url {
            let cleaned = v.trim().trim_end_matches('/');
            if !cleaned.is_empty() {
                okx.base_url = cleaned.to_string();
            }
        }
        if let Some(v) = patch.request_timeout {
            okx.request_timeout = v.clamp(2.0, 60.0);
        }
        if let Some(v) = patch.rate_limit_calls {
            okx.rate_limit_calls = v.clamp(1, 50);
        }
        if let Some(v) = patch.rate_limit_period {
            okx.rate_limit_period = v.clamp(0.2, 60.0);
        }
        if let Some(v) = patch.ws_url {
            let cleaned = v.trim();
            if !cleaned.is_empty() {
                okx.ws_url = cleaned.to_string();
            }
        }
        if let Some(v) = patch.ws_auto_subscribe {
            okx.ws_auto_subscribe = v;
        }
        upsert_pretty_config(&state.pool, KEY_EXCHANGE_OKX, &okx, false, &session.username).await?;
        updated_sections.push(KEY_EXCHANGE_OKX);
    }

    if let Some(patch) = payload.exchange_binance {
        let mut bn = ExchangeBinanceConfig::from_settings(&before);
        if patch.clear_credentials.unwrap_or(false) {
            bn.api_key.clear();
            bn.secret_key.clear();
        } else {
            bn.api_key = keep_or_replace(&bn.api_key, patch.api_key.as_deref());
            bn.secret_key = keep_or_replace(&bn.secret_key, patch.secret_key.as_deref());
        }
        if let Some(v) = patch.futures_base_url {
            let cleaned = v.trim().trim_end_matches('/');
            if !cleaned.is_empty() {
                bn.futures_base_url = cleaned.to_string();
            }
        }
        upsert_pretty_config(
            &state.pool,
            KEY_EXCHANGE_BINANCE,
            &bn,
            false,
            &session.username,
        )
        .await?;
        binance_changed = true;
        updated_sections.push(KEY_EXCHANGE_BINANCE);
    }

    if let Some(patch) = payload.exchange_hyperliquid {
        let mut hl = crate::config_store::ExchangeHyperliquidConfig::from_settings(&before);
        if patch.clear_credentials.unwrap_or(false) {
            hl.wallet_address.clear();
            hl.private_key.clear();
            hl.vault_address.clear();
        } else {
            if let Some(w) = patch.wallet_address {
                let wt = w.trim();
                if !wt.is_empty() && !crate::collectors::hyperliquid::is_valid_hl_address(wt) {
                    return Err(AppError::bad_request(
                        42200,
                        "Hyperliquid wallet_address 必须是合法的 0x 地址",
                    ));
                }
                hl.wallet_address = wt.to_ascii_lowercase();
            }
            if let Some(v) = patch.vault_address {
                let vt = v.trim();
                if !vt.is_empty() && !crate::collectors::hyperliquid::is_valid_hl_address(vt) {
                    return Err(AppError::bad_request(
                        42200,
                        "Hyperliquid vault_address 必须是合法的 0x 地址",
                    ));
                }
                hl.vault_address = vt.to_ascii_lowercase();
            }
            hl.private_key = keep_or_replace(&hl.private_key, patch.private_key.as_deref());
            if !hl.private_key.is_empty() {
                crate::collectors::hyperliquid::derive_eth_address(&hl.private_key)
                    .map_err(|e| AppError::bad_request(42200, format!("Hyperliquid 私钥无效: {e}")))?;
            }
        }
        if let Some(u) = patch.exchange_url {
            let cleaned = u.trim().trim_end_matches('/');
            if !cleaned.is_empty() {
                hl.exchange_url = cleaned.to_string();
            }
        }
        if let Some(u) = patch.info_url {
            let cleaned = u.trim().trim_end_matches('/');
            if !cleaned.is_empty() {
                hl.info_url = cleaned.to_string();
            }
        }
        if let Some(mk) = state.config.master_key() {
            if !hl.private_key.is_empty() && !crate::crypto::MasterKey::is_encrypted(&hl.private_key) {
                hl.private_key = mk
                    .encrypt_str(&session.user_id, KEY_EXCHANGE_HYPERLIQUID, &hl.private_key)
                    .map_err(AppError::Internal)?;
            }
        }
        upsert_pretty_config(
            &state.pool,
            KEY_EXCHANGE_HYPERLIQUID,
            &hl,
            true,
            &session.username,
        )
        .await?;
        updated_sections.push(KEY_EXCHANGE_HYPERLIQUID);
    }

    if let Some(patch) = payload.copytrade_strategy {
        let mut st = CopyTradeStrategyConfig::from_settings(&before);
        if let Some(v) = patch.enabled {
            st.enabled = v;
        }
        if let Some(v) = patch.target_trader_codes {
            st.target_trader_codes = v;
        }
        if let Some(v) = patch.notional_multiplier {
            st.notional_multiplier = v;
        }
        if let Some(v) = patch.margin_type {
            st.margin_type = v;
        }
        if let Some(v) = patch.sizing_mode {
            st.sizing_mode = v;
        }
        if let Some(v) = patch.fixed_notional_usd {
            st.fixed_notional_usd = v;
        }
        if let Some(v) = patch.copy_ratio {
            st.copy_ratio = v;
        }
        if patch.max_order_notional_usd.is_some() {
            st.max_order_notional_usd = patch.max_order_notional_usd;
        }
        if let Some(v) = patch.below_min_action {
            st.below_min_action = v;
        }
        if let Some(v) = patch.leverage_mode {
            st.leverage_mode = v;
        }
        if let Some(v) = patch.fixed_leverage {
            st.fixed_leverage = v;
        }
        if let Some(v) = patch.invest_amount_usd {
            st.invest_amount_usd = v;
        }
        if let Some(v) = patch.smart_scale {
            st.smart_scale = v;
        }
        if let Some(v) = patch.max_open_age_sec {
            st.max_open_age_sec = v;
        }
        if let Some(v) = patch.max_add_multiplier {
            st.max_add_multiplier = v;
        }
        if let Some(v) = patch.avg_px_drift_warn_pct {
            st.avg_px_drift_warn_pct = v;
        }
        if let Some(text) = patch.symbol_leverage_caps_text {
            st.symbol_leverage_caps = parse_symbol_caps(&text);
        } else if let Some(caps) = patch.symbol_leverage_caps {
            st.symbol_leverage_caps = caps;
        }
        if let Some(v) = patch.unfavorable_half_ratio {
            st.unfavorable_half_ratio = v;
        }
        if let Some(v) = patch.limit_time_in_force {
            st.limit_time_in_force = v;
        }
        if let Some(v) = patch.limit_max_wait_sec {
            st.limit_max_wait_sec = v;
        }
        if let Some(v) = patch.limit_move_price_ticks {
            st.limit_move_price_ticks = v;
        }
        if let Some(v) = patch.limit_expire_fallback_market {
            st.limit_expire_fallback_market = v;
        }
        if let Some(v) = patch.limit_poll_interval_sec {
            st.limit_poll_interval_sec = v;
        }
        let norm = st.normalized();
        upsert_pretty_config(
            &state.pool,
            KEY_COPYTRADE_STRATEGY,
            &norm,
            false,
            &session.username,
        )
        .await?;
        state.user_runtimes.invalidate_user(&session.user_id).await;
        updated_sections.push(KEY_COPYTRADE_STRATEGY);
    }

    if let Some(patch) = payload.security_http {
        let mut sec = SecurityHttpConfig::from_settings(&before);
        if let Some(v) = patch.allowed_origins {
            sec.allowed_origins = v
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }
        if let Some(v) = patch.session_ttl_days {
            sec.session_ttl_days = v.clamp(1, 90);
        }
        upsert_pretty_config(
            &state.pool,
            KEY_SECURITY_HTTP,
            &sec,
            false,
            &session.username,
        )
        .await?;
        updated_sections.push(KEY_SECURITY_HTTP);
    }

    if let Some(poll) = payload.polling {
        poll.validate()
            .map_err(|e| AppError::bad_request(42200, e))?;
        let row = PollingRuntimeConfig {
            default_poll_interval: poll.default_poll_interval,
            r2_sync_interval_sec: poll.r2_sync_interval_sec,
            r2_max_backup_age_sec: poll
                .r2_max_backup_age_sec
                .unwrap_or(before.r2_max_backup_age_sec),
        };
        upsert_pretty_config(&state.pool, KEY_POLLING, &row, false, &session.username).await?;
        updated_sections.push(KEY_POLLING);
    }

    if let Some(rel) = payload.app_release {
        let norm = rel.normalized();
        norm.validate()
            .map_err(|e| AppError::bad_request(42200, e))?;
        let row = AppReleaseRuntimeConfig {
            min_app_version: norm.min_app_version,
            latest_app_version: norm.latest_app_version,
            release_url: norm.release_url,
        };
        upsert_pretty_config(&state.pool, KEY_APP_RELEASE, &row, false, &session.username).await?;
        {
            let mut cache = state.app_update_cache.write().await;
            *cache = (0, None);
        }
        updated_sections.push(KEY_APP_RELEASE);
    }

    state
        .config
        .reload_from_db(&state.pool)
        .await
        .map_err(AppError::Internal)?;

    let mut dual_position_mode: Option<bool> = None;
    if binance_changed {
        state.binance_client.invalidate_caches().await;
        state.live_binance_cache.write().await.0 = 0;
        if state.binance.has_credentials() {
            if let Ok(is_dual) = state.binance.check_position_mode_dual().await {
                dual_position_mode = Some(is_dual);
            }
        }
    }

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "SYSTEM_CONFIG_UPDATE",
        "runtime_configs",
        None,
        None,
        Some(json!({ "updated_sections": updated_sections, "dual_position_mode": dual_position_mode })),
        "SUCCESS",
    )
    .await;

    let mut r2_warning: Option<String> = None;
    if state.r2_backup.is_enabled() && !updated_sections.is_empty() {
        if let Err(err) = state.r2_backup.sync_if_needed(true, "config_update").await {
            r2_warning = Some(err);
        }
    }

    let mut resp = build_system_config_response(&state).await;
    if let Some(obj) = resp.as_object_mut() {
        obj.insert("updated_sections".to_string(), json!(updated_sections));
        obj.insert("dual_position_mode".to_string(), json!(dual_position_mode));
        if let Some(w) = r2_warning {
            obj.insert("r2_sync_warning".to_string(), json!(w));
        }
    }
    Ok(Json(ResponseEnvelope::ok(resp)))
}

#[derive(Deserialize, Default)]
struct TestExchangePayload {
    okx_api_key: Option<String>,
    okx_secret_key: Option<String>,
    okx_passphrase: Option<String>,
    okx_base_url: Option<String>,
    binance_api_key: Option<String>,
    binance_secret_key: Option<String>,
    binance_futures_base_url: Option<String>,
    hyperliquid_wallet_address: Option<String>,
    hyperliquid_private_key: Option<String>,
    hyperliquid_vault_address: Option<String>,
    hyperliquid_info_url: Option<String>,
}

async fn test_exchange_config(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Json(payload): Json<TestExchangePayload>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    if !session.is_owner() {
        return Err(AppError::forbidden("仅主管理员可执行交易所连通性测试"));
    }

    let mut temp_settings = (*state.config.snapshot()).clone();
    temp_settings.okx_api_key = keep_or_replace(&temp_settings.okx_api_key, payload.okx_api_key.as_deref());
    temp_settings.okx_secret_key = keep_or_replace(&temp_settings.okx_secret_key, payload.okx_secret_key.as_deref());
    temp_settings.okx_passphrase = keep_or_replace(&temp_settings.okx_passphrase, payload.okx_passphrase.as_deref());
    if let Some(url) = payload.okx_base_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        temp_settings.okx_base_url = url.trim_end_matches('/').to_string();
    }
    temp_settings.binance_api_key =
        keep_or_replace(&temp_settings.binance_api_key, payload.binance_api_key.as_deref());
    temp_settings.binance_secret_key = keep_or_replace(
        &temp_settings.binance_secret_key,
        payload.binance_secret_key.as_deref(),
    );
    if let Some(url) = payload
        .binance_futures_base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        temp_settings.binance_futures_base_url = url.trim_end_matches('/').to_string();
    }

    let temp_cfg = std::sync::Arc::new(ConfigStore::from_settings(temp_settings.clone()));

    let okx_result = if !temp_settings.okx_api_key.is_empty()
        && !temp_settings.okx_secret_key.is_empty()
        && !temp_settings.okx_passphrase.is_empty()
    {
        let adapter = OKXExchangeAdapter::with_config(temp_cfg.clone());
        match adapter.test_credentials().await {
            Ok(cfg_resp) => {
                let pos_mode = cfg_resp
                    .pointer("/data/0/posMode")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let bal_usdt = match adapter.get_account_balance().await {
                    Ok(b) => b
                        .pointer("/data/0/details/0/eq")
                        .or_else(|| b.pointer("/data/0/totalEq"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    Err(_) => None,
                };
                json!({
                    "ok": true,
                    "balance_usdt": bal_usdt,
                    "pos_mode": pos_mode,
                    "message": "OKX API 鉴权通过",
                })
            }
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
                        "币安合约 API 鉴权通过（双向持仓 Hedge Mode，已自动适配）"
                    } else {
                        "币安合约 API 鉴权通过（单向持仓 One-way，已自动适配）"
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

    let hl_pk = keep_or_replace(
        &temp_settings.hyperliquid_private_key,
        payload.hyperliquid_private_key.as_deref(),
    );
    let hl_wallet = payload
        .hyperliquid_wallet_address
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| temp_settings.hyperliquid_wallet_address.clone());
    let hl_vault = payload
        .hyperliquid_vault_address
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| temp_settings.hyperliquid_vault_address.clone());
    let hl_info_url = payload
        .hyperliquid_info_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_end_matches('/').to_string())
        .unwrap_or_else(|| temp_settings.hyperliquid_info_url.clone());

    let hl_result = if !hl_pk.is_empty() {
        match crate::collectors::hyperliquid::derive_eth_address(&hl_pk) {
            Ok(signer_addr) => {
                let query_addr = if !hl_vault.is_empty() {
                    hl_vault.clone()
                } else if !hl_wallet.is_empty() {
                    hl_wallet.clone()
                } else {
                    signer_addr.clone()
                };
                match state
                    .hyperliquid
                    .get_account_state_at(&hl_info_url, &query_addr)
                    .await
                {
                    Ok(acct) => {
                        let acct_val = acct
                            .pointer("/marginSummary/accountValue")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());
                        let mut agent_authorized: Option<bool> = None;
                        if !hl_wallet.is_empty() && !hl_wallet.eq_ignore_ascii_case(&signer_addr) {
                            if let Ok(agents) = state
                                .hyperliquid
                                .get_extra_agents_at(&hl_info_url, &hl_wallet)
                                .await
                            {
                                let found = agents.iter().any(|a| {
                                    a.get("address")
                                        .and_then(|v| v.as_str())
                                        .map(|s| s.eq_ignore_ascii_case(&signer_addr))
                                        .unwrap_or(false)
                                });
                                agent_authorized = Some(found);
                            }
                        }
                        let msg = if agent_authorized == Some(false) {
                            "Hyperliquid 连接成功，但该 API 私钥尚未在主钱包授权 (extraAgents)"
                        } else {
                            "Hyperliquid 连通性正常"
                        };
                        json!({
                            "ok": agent_authorized != Some(false),
                            "account_value_usd": acct_val,
                            "signer_address": signer_addr,
                            "agent_authorized": agent_authorized,
                            "message": msg,
                        })
                    }
                    Err(e) => json!({
                        "ok": false,
                        "signer_address": signer_addr,
                        "message": e.to_string(),
                    }),
                }
            }
            Err(e) => json!({ "ok": false, "message": format!("私钥无效: {e}") }),
        }
    } else {
        json!({ "ok": false, "skipped": true, "message": "未配置 Hyperliquid API 私钥" })
    };

    Ok(Json(ResponseEnvelope::ok(json!({
        "okx": okx_result,
        "binance": binance_result,
        "hyperliquid": hl_result,
    }))))
}

pub fn parse_github_repo_slug(release_url: &str) -> String {
    let trimmed = release_url.trim();
    if let Ok(url) = reqwest::Url::parse(trimmed) {
        if let Some(host) = url.host_str() {
            if host.eq_ignore_ascii_case("github.com") {
                let segs: Vec<&str> = url
                    .path_segments()
                    .map(|it| it.filter(|s| !s.is_empty()).collect())
                    .unwrap_or_default();
                if segs.len() >= 2 {
                    let owner = segs[0].trim();
                    let repo = segs[1].trim().trim_end_matches(".git");
                    if !owner.is_empty() && !repo.is_empty() {
                        return format!("{owner}/{repo}");
                    }
                }
            }
        }
    }
    "uykb/okx_follow".to_string()
}

pub fn is_allowed_github_download_url(raw: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(raw.trim()) else {
        return false;
    };
    if url.scheme() != "https" {
        return false;
    }
    let Some(host) = url.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    host == "github.com" || host.ends_with(".githubusercontent.com")
}

pub fn select_best_apk_asset(assets: &[Value]) -> Option<(String, String, u64, Option<String>)> {
    let mut best_release: Option<(String, String, u64)> = None;
    let mut first_apk: Option<(String, String, u64)> = None;

    for asset in assets {
        let name = asset
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let url = asset
            .get("browser_download_url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let size = asset.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
        if name.is_empty() || url.is_empty() || !name.to_ascii_lowercase().ends_with(".apk") {
            continue;
        }
        if !is_allowed_github_download_url(&url) {
            continue;
        }
        if first_apk.is_none() {
            first_apk = Some((name.clone(), url.clone(), size));
        }
        if name.to_ascii_lowercase().contains("-release.apk") && best_release.is_none() {
            best_release = Some((name, url, size));
        }
    }

    let (apk_name, apk_url, apk_size) = best_release.or(first_apk)?;
    let expected_sha_name = format!("{apk_name}.sha256");
    let sha_url = assets.iter().find_map(|a| {
        let n = a.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
        let u = a
            .get("browser_download_url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if n.eq_ignore_ascii_case(&expected_sha_name) && is_allowed_github_download_url(u) {
            Some(u.to_string())
        } else {
            None
        }
    });

    Some((apk_name, apk_url, apk_size, sha_url))
}

fn select_best_ipa_asset(assets: &[Value]) -> Option<(String, String, u64, Option<String>)> {
    let mut best_trollstore: Option<(String, String, u64)> = None;
    let mut first_ipa: Option<(String, String, u64)> = None;

    for asset in assets {
        let name = asset
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let url = asset
            .get("browser_download_url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let size = asset.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
        if name.is_empty() || url.is_empty() || !name.to_ascii_lowercase().ends_with(".ipa") {
            continue;
        }
        if !is_allowed_github_download_url(&url) {
            continue;
        }
        if first_ipa.is_none() {
            first_ipa = Some((name.clone(), url.clone(), size));
        }
        if name.to_ascii_lowercase().contains("trollstore") && best_trollstore.is_none() {
            best_trollstore = Some((name, url, size));
        }
    }

    let (ipa_name, ipa_url, ipa_size) = best_trollstore.or(first_ipa)?;
    let expected_sha_name = format!("{ipa_name}.sha256");
    let sha_url = assets.iter().find_map(|a| {
        let n = a.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
        let u = a
            .get("browser_download_url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if n.eq_ignore_ascii_case(&expected_sha_name) && is_allowed_github_download_url(u) {
            Some(u.to_string())
        } else {
            None
        }
    });

    Some((ipa_name, ipa_url, ipa_size, sha_url))
}

fn extract_sha256_hex(text: &str) -> Option<String> {
    text.split_whitespace().find_map(|tok| {
        let cleaned = tok.trim().to_ascii_lowercase();
        if cleaned.len() == 64 && cleaned.bytes().all(|b| b.is_ascii_hexdigit()) {
            Some(cleaned)
        } else {
            None
        }
    })
}

pub fn parse_tag_from_release_url(url: &str) -> Option<String> {
    let without_frag = url.trim().split('#').next().unwrap_or("");
    let without_query = without_frag.split('?').next().unwrap_or("");
    let marker = "/releases/tag/";
    let idx = without_query.find(marker)?;
    let raw_tag = without_query[idx + marker.len()..]
        .trim_matches('/')
        .split('/')
        .next()
        .unwrap_or("")
        .trim();
    if raw_tag.is_empty() {
        return None;
    }
    let cleaned = raw_tag.trim_start_matches(['v', 'V']);
    if cleaned.is_empty()
        || !cleaned
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return None;
    }
    Some(cleaned.to_string())
}

async fn resolve_release_via_github_web(
    client: &reqwest::Client,
    repo_slug: &str,
    fallback_version: &str,
    fallback_release_url: &str,
    min_app_version: &str,
    checked_at: &str,
) -> Option<Value> {
    let latest_web = format!("https://github.com/{repo_slug}/releases/latest");
    let mut probed_version: Option<String> = None;
    let mut html_url = fallback_release_url.to_string();

    if let Ok(resp) = client
        .head(&latest_web)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
    {
        let final_url = resp.url().as_str().to_string();
        if let Some(ver) = parse_tag_from_release_url(&final_url) {
            probed_version = Some(ver);
            html_url = final_url;
        }
    }

    let candidate_ver = probed_version
        .or_else(|| {
            let trimmed = fallback_version.trim().trim_start_matches(['v', 'V']);
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        })?;

    let asset_name = format!("coinsent-v{candidate_ver}-release.apk");
    let apk_url = format!(
        "https://github.com/{repo_slug}/releases/download/v{candidate_ver}/{asset_name}"
    );
    if !is_allowed_github_download_url(&apk_url) {
        return None;
    }

    let head_resp = client
        .head(&apk_url)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .ok()?;
    if !head_resp.status().is_success() {
        return None;
    }
    let asset_size_bytes = head_resp.content_length().unwrap_or(0);

    let sha_url = format!("{apk_url}.sha256");
    let mut sha_val: Option<String> = None;
    if let Ok(r) = client
        .get(&sha_url)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
    {
        if r.status().is_success() {
            if let Ok(txt) = r.text().await {
                sha_val = extract_sha256_hex(&txt);
            }
        }
    }

    let ipa_name = format!("coinsent-v{candidate_ver}-trollstore.ipa");
    let ipa_candidate_url = format!(
        "https://github.com/{repo_slug}/releases/download/v{candidate_ver}/{ipa_name}"
    );
    let mut ipa_url: Option<String> = None;
    let mut ipa_size_bytes: u64 = 0;
    let mut ipa_sha256: Option<String> = None;
    if is_allowed_github_download_url(&ipa_candidate_url) {
        if let Ok(ipa_head) = client
            .head(&ipa_candidate_url)
            .timeout(std::time::Duration::from_secs(5))
            .send()
            .await
        {
            if ipa_head.status().is_success() {
                ipa_size_bytes = ipa_head.content_length().unwrap_or(0);
                ipa_url = Some(ipa_candidate_url.clone());
                let ipa_sha_url = format!("{ipa_candidate_url}.sha256");
                if let Ok(r) = client
                    .get(&ipa_sha_url)
                    .timeout(std::time::Duration::from_secs(5))
                    .send()
                    .await
                {
                    if r.status().is_success() {
                        if let Ok(txt) = r.text().await {
                            ipa_sha256 = extract_sha256_hex(&txt);
                        }
                    }
                }
            }
        }
    }

    Some(json!({
        "source": "github_web_fallback",
        "tag_name": format!("v{candidate_ver}"),
        "version": candidate_ver,
        "asset_name": asset_name,
        "asset_size_bytes": asset_size_bytes,
        "apk_url": apk_url,
        "ipa_name": if ipa_url.is_some() { json!(ipa_name) } else { Value::Null },
        "ipa_size_bytes": ipa_size_bytes,
        "ipa_url": ipa_url,
        "ipa_sha256": ipa_sha256,
        "proxy_download_path": "/api/v1/system/app-update/download",
        "sha256": sha_val,
        "release_url": html_url,
        "release_notes": "",
        "published_at": Value::Null,
        "min_app_version": min_app_version,
        "checked_at": checked_at,
        "error": Value::Null,
    }))
}

async fn resolve_latest_app_update(state: &AppState, force: bool) -> Value {
    let cfg = state.config.snapshot();
    let configured = load_effective_app_release(&state.pool, &cfg).await;
    let now_ts = Utc::now().timestamp();
    if !force {
        let guard = state.app_update_cache.read().await;
        if let Some(ref cached) = guard.1 {
            let has_apk = cached
                .get("apk_url")
                .and_then(|v| v.as_str())
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false);
            let has_ipa = cached
                .get("ipa_url")
                .and_then(|v| v.as_str())
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false);
            let cached_ver = cached
                .get("version")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let not_stale_ver = compare_semver_simple(cached_ver, &configured.latest_app_version)
                != std::cmp::Ordering::Less;
            let ttl = if has_apk && has_ipa && not_stale_ver { 300 } else { 15 };
            if now_ts - guard.0 < ttl {
                return cached.clone();
            }
        }
    }

    let repo_slug = parse_github_repo_slug(&configured.release_url);
    let checked_at = Utc::now().to_rfc3339();
    let github_token = std::env::var("GITHUB_TOKEN")
        .ok()
        .or_else(|| std::env::var("GH_TOKEN").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let client = &state.http_client;

    let fallback = |err_msg: Option<String>| -> Value {
        let direct_apk = configured
            .release_url
            .trim()
            .to_ascii_lowercase()
            .split('?')
            .next()
            .unwrap_or("")
            .ends_with(".apk");
        json!({
            "source": "configured_fallback",
            "tag_name": format!("v{}", configured.latest_app_version.trim_start_matches('v')),
            "version": configured.latest_app_version.trim_start_matches('v'),
            "asset_name": Value::Null,
            "asset_size_bytes": 0,
            "apk_url": if direct_apk { json!(configured.release_url) } else { Value::Null },
            "proxy_download_path": Value::Null,
            "sha256": Value::Null,
            "release_url": configured.release_url,
            "release_notes": "",
            "published_at": Value::Null,
            "min_app_version": configured.min_app_version,
            "checked_at": checked_at,
            "error": err_msg,
        })
    };

    let latest_api = format!("https://api.github.com/repos/{repo_slug}/releases/latest");
    let mut release_json: Option<Value> = None;
    let mut last_err: Option<String> = None;

    let mut req = client
        .get(&latest_api)
        .timeout(std::time::Duration::from_secs(8))
        .header(header::ACCEPT, "application/vnd.github+json");
    if let Some(ref tok) = github_token {
        req = req.header(header::AUTHORIZATION, format!("Bearer {tok}"));
    }

    match req.send().await {
        Ok(resp) if resp.status().is_success() => {
            match resp.json::<Value>().await {
                Ok(v) => release_json = Some(v),
                Err(e) => last_err = Some(format!("解析 Release 响应失败: {e}")),
            }
        }
        Ok(resp) if resp.status() == StatusCode::NOT_FOUND => {
            let list_api = format!("https://api.github.com/repos/{repo_slug}/releases?per_page=1");
            let mut req2 = client
                .get(&list_api)
                .timeout(std::time::Duration::from_secs(8))
                .header(header::ACCEPT, "application/vnd.github+json");
            if let Some(ref tok) = github_token {
                req2 = req2.header(header::AUTHORIZATION, format!("Bearer {tok}"));
            }
            match req2.send().await {
                Ok(r2) if r2.status().is_success() => {
                    if let Ok(Value::Array(arr)) = r2.json::<Value>().await {
                        release_json = arr.into_iter().next();
                    }
                }
                Ok(r2) => last_err = Some(format!("GitHub Releases HTTP {}", r2.status())),
                Err(e) => last_err = Some(format!("请求 GitHub Releases 失败: {e}")),
            }
        }
        Ok(resp) => last_err = Some(format!("GitHub Release HTTP {}", resp.status())),
        Err(e) => last_err = Some(format!("连接 GitHub 失败: {e}")),
    }

    let Some(rel) = release_json else {
        if let Some(web_res) = resolve_release_via_github_web(
            client,
            &repo_slug,
            &configured.latest_app_version,
            &configured.release_url,
            &configured.min_app_version,
            &checked_at,
        )
        .await
        {
            let mut guard = state.app_update_cache.write().await;
            *guard = (now_ts, Some(web_res.clone()));
            return web_res;
        }
        let fb = fallback(last_err);
        let mut guard = state.app_update_cache.write().await;
        *guard = (now_ts, Some(fb.clone()));
        return fb;
    };

    let tag_name = rel
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let version = tag_name.trim_start_matches(['v', 'V']).to_string();
    let html_url = rel
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or(&configured.release_url)
        .trim()
        .to_string();
    let release_notes = rel
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .chars()
        .take(2000)
        .collect::<String>();
    let published_at = rel
        .get("published_at")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let assets = rel
        .get("assets")
        .and_then(|v| v.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let (asset_name, apk_url, asset_size_bytes, sha256) =
        if let Some((name, url, size, sha_url_opt)) = select_best_apk_asset(assets) {
            let mut sha_val: Option<String> = None;
            if let Some(sha_url) = sha_url_opt {
                if let Ok(r) = client
                    .get(&sha_url)
                    .timeout(std::time::Duration::from_secs(5))
                    .send()
                    .await
                {
                    if r.status().is_success() {
                        if let Ok(txt) = r.text().await {
                            sha_val = extract_sha256_hex(&txt);
                        }
                    }
                }
            }
            (Some(name), Some(url), size, sha_val)
        } else {
            (None, None, 0u64, None)
        };

    if apk_url.is_none() {
        let fb_ver = if version.is_empty() {
            configured.latest_app_version.as_str()
        } else {
            version.as_str()
        };
        if let Some(web_res) = resolve_release_via_github_web(
            client,
            &repo_slug,
            fb_ver,
            &html_url,
            &configured.min_app_version,
            &checked_at,
        )
        .await
        {
            let mut guard = state.app_update_cache.write().await;
            *guard = (now_ts, Some(web_res.clone()));
            return web_res;
        }
    }

    let (ipa_name, ipa_url, ipa_size_bytes, ipa_sha256) =
        if let Some((name, url, size, sha_url_opt)) = select_best_ipa_asset(assets) {
            let mut sha_val: Option<String> = None;
            if let Some(sha_url) = sha_url_opt {
                if let Ok(r) = client
                    .get(&sha_url)
                    .timeout(std::time::Duration::from_secs(5))
                    .send()
                    .await
                {
                    if r.status().is_success() {
                        if let Ok(txt) = r.text().await {
                            sha_val = extract_sha256_hex(&txt);
                        }
                    }
                }
            }
            (Some(name), Some(url), size, sha_val)
        } else {
            (None, None, 0u64, None)
        };

    let result = json!({
        "source": "github_release",
        "tag_name": tag_name,
        "version": if version.is_empty() { configured.latest_app_version.trim_start_matches('v').to_string() } else { version },
        "asset_name": asset_name,
        "asset_size_bytes": asset_size_bytes,
        "apk_url": apk_url,
        "ipa_name": ipa_name,
        "ipa_size_bytes": ipa_size_bytes,
        "ipa_url": ipa_url,
        "ipa_sha256": ipa_sha256,
        "proxy_download_path": if apk_url.is_some() { json!("/api/v1/system/app-update/download") } else { Value::Null },
        "sha256": sha256,
        "release_url": html_url,
        "release_notes": release_notes,
        "published_at": published_at,
        "min_app_version": configured.min_app_version,
        "checked_at": checked_at,
        "error": Value::Null,
    });

    let mut guard = state.app_update_cache.write().await;
    *guard = (now_ts, Some(result.clone()));
    result
}

#[derive(Deserialize, Default)]
struct AppUpdateQuery {
    #[serde(default, deserialize_with = "crate::api::deserialize_flexible_bool")]
    force: bool,
}

async fn get_app_update(
    State(state): State<AppState>,
    Query(q): Query<AppUpdateQuery>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let info = resolve_latest_app_update(&state, q.force).await;
    Ok(Json(ResponseEnvelope::ok(info)))
}

async fn download_app_update_proxy(State(state): State<AppState>) -> Result<Response, AppError> {
    let mut info = resolve_latest_app_update(&state, false).await;
    if info.get("apk_url").and_then(|v| v.as_str()).is_none() {
        info = resolve_latest_app_update(&state, true).await;
    }
    let Some(apk_url) = info.get("apk_url").and_then(|v| v.as_str()) else {
        return Err(AppError::not_found("当前 Release 未找到可下载的 APK 安装包"));
    };
    if !is_allowed_github_download_url(apk_url) {
        return Err(AppError::bad_request(40010, "非法的 APK 下载来源域名"));
    }

    let raw_name = info
        .get("asset_name")
        .and_then(|v| v.as_str())
        .unwrap_or("coinsent-update.apk");
    let safe_name: String = raw_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    let filename = if safe_name.is_empty() {
        "coinsent-update.apk".to_string()
    } else {
        safe_name
    };

    let resp = state
        .http_client
        .get(apk_url)
        .timeout(std::time::Duration::from_secs(300))
        .send()
        .await
        .map_err(|e| AppError::upstream(502, format!("拉取 GitHub APK 失败: {e}")))?;
    if !resp.status().is_success() {
        return Err(AppError::upstream(
            resp.status().as_u16() as i32,
            format!("GitHub APK 下载返回 HTTP {}", resp.status()),
        ));
    }

    let fallback_size = info
        .get("asset_size_bytes")
        .and_then(|v| v.as_u64())
        .filter(|&n| n > 0);
    let content_length = resp.content_length().filter(|&n| n > 0).or(fallback_size);
    let body = Body::from_stream(resp.bytes_stream());
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/vnd.android.package-archive")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{filename}\""),
        )
        .header(header::CACHE_CONTROL, "no-store, no-transform");
    if let Some(len) = content_length {
        if let Ok(hv) = HeaderValue::from_str(&len.to_string()) {
            builder = builder
                .header(header::CONTENT_LENGTH, hv.clone())
                .header("X-APK-Size", hv);
        }
    }
    builder
        .body(body)
        .map_err(|e| AppError::Internal(format!("构建下载响应失败: {e}")))
}

pub fn user_router() -> Router<AppState> {
    Router::new()
        .route("/app/snapshot", get(get_app_snapshot))
        .route("/settings", get(get_settings).put(update_settings))
        .route("/system/app-update", get(get_app_update))
        .route("/system/app-update/download", get(download_app_update_proxy))
}

pub fn owner_router() -> Router<AppState> {
    Router::new()
        .route("/system/diagnostics", get(get_diagnostics))
        .route("/system/backup", post(trigger_manual_backup))
        .route("/system/backups", get(list_r2_backups))
        .route("/system/backups/rollback", post(rollback_r2_backup))
        .route(
            "/system/config",
            get(get_system_config).put(update_system_config),
        )
        .route("/system/config/test-exchange", post(test_exchange_config))
}

pub fn router() -> Router<AppState> {
    user_router().merge(owner_router())
}
