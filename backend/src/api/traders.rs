use std::collections::HashMap;

use axum::{
    extract::{Extension, Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, patch},
    Json, Router,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;

use crate::{
    api::auth::{extract_client_ip, record_audit_log, AuthSession},
    config_store::{upsert_pretty_config, CopyTradeStrategyConfig, KEY_COPYTRADE_STRATEGY},
    db::row_to_trader,
    error::AppError,
    models::{
        MonitoredTrader, PageResult, ResponseEnvelope, TraderCreateDTO, TraderListItemDTO,
        TraderUpdateDTO,
    },
    AppState,
};

#[derive(Deserialize)]
pub struct ListTradersQuery {
    pub is_active: Option<bool>,
    #[serde(default = "default_page")]
    pub page: i64,
    #[serde(default = "default_page_size")]
    pub page_size: i64,
}

fn default_page() -> i64 {
    1
}

fn default_page_size() -> i64 {
    20
}

fn to_response_dto(t: MonitoredTrader) -> Value {
    json!({
        "id": t.id,
        "slot_no": t.slot_no,
        "exchange": t.exchange,
        "unique_code": t.unique_code,
        "nick_name": t.nick_name,
        "is_active": t.is_active,
        "poll_interval": t.poll_interval,
        "last_polled_at": t.last_polled_at,
        "created_at": t.created_at,
        "updated_at": t.updated_at,
    })
}

async fn next_free_slot_no(pool: &sqlx::SqlitePool) -> Result<i64, sqlx::Error> {
    let used: Vec<i64> = sqlx::query_scalar(
        "SELECT slot_no FROM monitored_traders WHERE is_deleted = 0 AND slot_no IS NOT NULL ORDER BY slot_no ASC",
    )
    .fetch_all(pool)
    .await?;
    let mut candidate = 1i64;
    for slot in used {
        if slot == candidate {
            candidate += 1;
        } else if slot > candidate {
            break;
        }
    }
    Ok(candidate)
}

async fn create_trader(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Json(payload): Json<TraderCreateDTO>,
) -> Result<(StatusCode, Json<ResponseEnvelope<Value>>), AppError> {
    if payload.unique_code.trim().is_empty() {
        return Err(AppError::bad_request(42200, "unique_code cannot be empty"));
    }
    let poll_interval = payload
        .poll_interval
        .unwrap_or_else(|| state.config.snapshot().default_poll_interval.clamp(2, 60));
    if !(2..=60).contains(&poll_interval) {
        return Err(AppError::bad_request(
            42200,
            "poll_interval must be between 2 and 60 seconds",
        ));
    }

    let mut exchange_norm = payload.exchange.trim().to_ascii_lowercase();
    if exchange_norm == "binance" {
        exchange_norm = "binance_lead".to_string();
    }
    let profile = match exchange_norm.as_str() {
        "okx" => state.okx.verify_trader(&payload.unique_code).await,
        "hyperliquid" => state.hyperliquid.verify_address(&payload.unique_code).await,
        "binance_lead" => state.binance_lead.verify_portfolio(&payload.unique_code).await,
        other => {
            return Err(AppError::bad_request(
                42200,
                format!("Unsupported exchange '{other}' (expected 'okx', 'hyperliquid', or 'binance_lead')"),
            ));
        }
    };
    if !profile.is_valid {
        return Err(AppError::bad_request(
            40002,
            format!(
                "Trader '{}' verification failed on {}",
                payload.unique_code, exchange_norm
            ),
        ));
    }

    let existing: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM monitored_traders WHERE exchange = ?1 AND unique_code = ?2 AND is_deleted = 0 LIMIT 1",
    )
    .bind(&exchange_norm)
    .bind(&profile.unique_code)
    .fetch_optional(&state.pool)
    .await?;

    if existing.is_some() {
        return Err(AppError::conflict(format!(
            "Trader '{}' already registered on exchange '{}'",
            profile.unique_code, exchange_norm
        )));
    }

    let tail = &profile.unique_code[profile.unique_code.len().saturating_sub(4)..];
    let mut nick_name = payload
        .nick_name
        .as_deref()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| profile.nick_name.clone());
    if nick_name.trim().is_empty() {
        nick_name = format!("交易员_{tail}");
    }

    let slot_no = next_free_slot_no(&state.pool).await?;
    let now_str = Utc::now().to_rfc3339();
    let row = sqlx::query(
        r#"
        INSERT INTO monitored_traders (
            user_id, slot_no, exchange, unique_code, nick_name, is_active, poll_interval,
            created_at, updated_at, is_deleted
        ) VALUES (
            'default', ?1, ?2, ?3, ?4, 1, ?5, ?6, ?6, 0
        ) RETURNING *
        "#,
    )
    .bind(slot_no)
    .bind(&exchange_norm)
    .bind(&profile.unique_code)
    .bind(&nick_name)
    .bind(poll_interval)
    .bind(&now_str)
    .fetch_one(&state.pool)
    .await?;

    let trader = row_to_trader(&row);
    state
        .scheduler
        .add_trader_job(trader.id, trader.poll_interval)
        .await;

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "TRADER_CREATE",
        "trader",
        Some(&trader.id.to_string()),
        None,
        Some(to_response_dto(trader.clone())),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    state.emit_state_delta("traders", "updated", None);

    Ok((
        StatusCode::CREATED,
        Json(ResponseEnvelope::ok(to_response_dto(trader))),
    ))
}

async fn list_traders(
    State(state): State<AppState>,
    Query(q): Query<ListTradersQuery>,
) -> Result<Json<ResponseEnvelope<PageResult<TraderListItemDTO>>>, AppError> {
    let page = q.page.max(1);
    let page_size = q.page_size.clamp(1, 100);
    let offset = (page - 1) * page_size;

    let (total, rows) = match q.is_active {
        Some(active) => {
            let (cnt,): (i64,) = sqlx::query_as(
                "SELECT COUNT(*) FROM monitored_traders WHERE is_deleted = 0 AND is_active = ?1",
            )
            .bind(active)
            .fetch_one(&state.pool)
            .await?;
            let rows = sqlx::query(
                "SELECT * FROM monitored_traders WHERE is_deleted = 0 AND is_active = ?1 ORDER BY COALESCE(slot_no, id) ASC LIMIT ?2 OFFSET ?3",
            )
            .bind(active)
            .bind(page_size)
            .bind(offset)
            .fetch_all(&state.pool)
            .await?;
            (cnt, rows)
        }
        None => {
            let (cnt,): (i64,) =
                sqlx::query_as("SELECT COUNT(*) FROM monitored_traders WHERE is_deleted = 0")
                    .fetch_one(&state.pool)
                    .await?;
            let rows = sqlx::query(
                "SELECT * FROM monitored_traders WHERE is_deleted = 0 ORDER BY COALESCE(slot_no, id) ASC LIMIT ?1 OFFSET ?2",
            )
            .bind(page_size)
            .bind(offset)
            .fetch_all(&state.pool)
            .await?;
            (cnt, rows)
        }
    };

    let traders: Vec<MonitoredTrader> = rows.iter().map(row_to_trader).collect();

    let count_rows = sqlx::query(
        r#"
        SELECT trader_id, COUNT(id) AS cnt
        FROM trader_positions
        WHERE sub_pos_status = 'open' AND is_deleted = 0
        GROUP BY trader_id
        "#,
    )
    .fetch_all(&state.pool)
    .await?;

    let mut pos_counts: HashMap<i64, i64> = HashMap::new();
    for r in count_rows {
        let tid: i64 = r.get("trader_id");
        let cnt: i64 = r.get("cnt");
        pos_counts.insert(tid, cnt);
    }

    let runtimes = state.scheduler.get_all_runtimes().await;
    let bn_modes = state.binance_lead.get_ledger_modes().await;
    let target_codes = state.config.snapshot().binance_target_trader_codes.clone();
    let rules_map: HashMap<i64, crate::services::rules::TraderCopyRule> = state
        .rules
        .list_trader_rules()
        .await
        .into_iter()
        .map(|r| (r.trader_id, r))
        .collect();
    let items = traders
        .into_iter()
        .map(|t| {
            let rt = runtimes.get(&t.id);
            let source_mode = if t.exchange == "binance_lead" {
                bn_modes.get(&t.unique_code).cloned()
            } else {
                None
            };
            let is_copy_target = target_codes
                .iter()
                .any(|c| c.trim().eq_ignore_ascii_case(t.unique_code.trim()));
            let copy_rule = rules_map.get(&t.id).cloned();
            TraderListItemDTO {
                active_position_count: *pos_counts.get(&t.id).unwrap_or(&0),
                poll_tier: rt.map(|r| r.tier.clone()),
                effective_poll_interval: rt.map(|r| r.effective_interval_sec),
                source_mode,
                is_copy_target,
                copy_rule,
                id: t.id,
                slot_no: t.slot_no,
                exchange: t.exchange,
                unique_code: t.unique_code,
                nick_name: t.nick_name,
                is_active: t.is_active,
                poll_interval: t.poll_interval,
                last_polled_at: t.last_polled_at,
                created_at: t.created_at,
                updated_at: t.updated_at,
            }
        })
        .collect();

    Ok(Json(ResponseEnvelope::ok(PageResult {
        total,
        page,
        page_size,
        items,
    })))
}

async fn update_trader(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Path(trader_id): Path<i64>,
    Json(payload): Json<TraderUpdateDTO>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let row = sqlx::query(
        "SELECT * FROM monitored_traders WHERE id = ?1 AND is_deleted = 0 LIMIT 1",
    )
    .bind(trader_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found(format!("Trader #{trader_id} not found")))?;

    let mut trader = row_to_trader(&row);
    let before_dto = to_response_dto(trader.clone());

    if let Some(nick) = payload.nick_name {
        trader.nick_name = nick.trim().to_string();
    }
    if let Some(interval) = payload.poll_interval {
        if !(2..=60).contains(&interval) {
            return Err(AppError::bad_request(
                42200,
                "poll_interval must be between 2 and 60 seconds",
            ));
        }
        trader.poll_interval = interval;
    }
    if let Some(active) = payload.is_active {
        trader.is_active = active;
    }

    let now_str = Utc::now().to_rfc3339();
    let updated_row = sqlx::query(
        r#"
        UPDATE monitored_traders
        SET nick_name = ?1, poll_interval = ?2, is_active = ?3, updated_at = ?4
        WHERE id = ?5
        RETURNING *
        "#,
    )
    .bind(&trader.nick_name)
    .bind(trader.poll_interval)
    .bind(trader.is_active)
    .bind(&now_str)
    .bind(trader_id)
    .fetch_one(&state.pool)
    .await?;

    let updated = row_to_trader(&updated_row);
    if updated.is_active {
        state
            .scheduler
            .modify_trader_job(updated.id, updated.poll_interval)
            .await;
    } else {
        state.scheduler.remove_trader_job(updated.id).await;
    }

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "TRADER_UPDATE",
        "trader",
        Some(&updated.id.to_string()),
        Some(before_dto),
        Some(to_response_dto(updated.clone())),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    state.emit_state_delta("traders", "updated", None);

    Ok(Json(ResponseEnvelope::ok(to_response_dto(updated))))
}

async fn delete_trader(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Path(trader_id): Path<i64>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let existing: Option<(i64, String, String)> = sqlx::query_as(
        "SELECT id, exchange, unique_code FROM monitored_traders WHERE id = ?1 AND is_deleted = 0 LIMIT 1",
    )
    .bind(trader_id)
    .fetch_optional(&state.pool)
    .await?;

    let Some((_, del_exchange, del_code)) = existing else {
        return Err(AppError::not_found(format!("Trader #{trader_id} not found")));
    };

    let now_str = Utc::now().to_rfc3339();
    let mut tx = state.pool.begin().await?;
    sqlx::query(
        "UPDATE monitored_traders SET is_deleted = 1, is_active = 0, slot_no = NULL, updated_at = ?1 WHERE id = ?2",
    )
    .bind(&now_str)
    .bind(trader_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query("UPDATE trader_positions SET is_deleted = 1, updated_at = ?1 WHERE trader_id = ?2")
        .bind(&now_str)
        .bind(trader_id)
        .execute(&mut *tx)
        .await?;

    sqlx::query("UPDATE position_events SET is_deleted = 1, updated_at = ?1 WHERE trader_id = ?2")
        .bind(&now_str)
        .bind(trader_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    state.scheduler.remove_trader_job(trader_id).await;
    if del_exchange == "binance_lead" {
        state.binance_lead.clear_ledger(&del_code).await;
    }
    let _ = state.rules.delete_trader_rule(trader_id).await;
    let before_cfg = state.config.snapshot();
    if before_cfg
        .binance_target_trader_codes
        .iter()
        .any(|c| c.trim().eq_ignore_ascii_case(del_code.trim()))
    {
        let mut st = CopyTradeStrategyConfig::from_settings(&before_cfg);
        st.target_trader_codes
            .retain(|c| !c.trim().eq_ignore_ascii_case(del_code.trim()));
        let norm = st.normalized();
        if upsert_pretty_config(
            &state.pool,
            KEY_COPYTRADE_STRATEGY,
            &norm,
            false,
            &session.username,
        )
        .await
        .is_ok()
        {
            let _ = state.config.reload_from_db(&state.pool).await;
            state.emit_state_delta("copytrade", "updated", None);
        }
    }

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "TRADER_DELETE",
        "trader",
        Some(&trader_id.to_string()),
        None,
        Some(json!({ "deleted": true })),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    state.emit_state_delta("traders", "updated", None);

    Ok(Json(ResponseEnvelope::ok(
        json!({ "deleted": true, "id": trader_id }),
    )))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/traders", get(list_traders).post(create_trader))
        .route("/traders/:trader_id", patch(update_trader).delete(delete_trader))
}
