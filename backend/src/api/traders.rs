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

async fn next_free_slot_no(pool: &sqlx::SqlitePool, user_id: &str) -> Result<i64, sqlx::Error> {
    let used: Vec<i64> = sqlx::query_scalar(
        "SELECT slot_no FROM trader_subscriptions WHERE user_id = ?1 ORDER BY slot_no ASC",
    )
    .bind(user_id)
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

async fn ensure_user_exists_for_sub(pool: &sqlx::SqlitePool, user_id: &str, display_name: &str, role: &str) {
    let now_str = Utc::now().to_rfc3339();
    let _ = sqlx::query(
        "INSERT OR IGNORE INTO users (id, display_name, role, status, created_at, updated_at) VALUES (?1, ?2, ?3, 'active', ?4, ?4)",
    )
    .bind(user_id)
    .bind(display_name)
    .bind(if role == "member" { "member" } else { "owner" })
    .bind(&now_str)
    .execute(pool)
    .await;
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

    ensure_user_exists_for_sub(&state.pool, &session.user_id, &session.username, &session.role).await;

    // Enforce per-user trader subscription quota.
    let max_traders: i64 = sqlx::query_scalar(
        "SELECT quota_max_traders FROM users WHERE id = ?1 LIMIT 1",
    )
    .bind(&session.user_id)
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten()
    .flatten()
    .unwrap_or_else(|| state.config.default_quotas().max_traders);
    let current_subs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM trader_subscriptions WHERE user_id = ?1",
    )
    .bind(&session.user_id)
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);
    if current_subs >= max_traders {
        return Err(AppError::conflict(format!(
            "已达到最大订阅交易员上限（{max_traders} 个）"
        )));
    }

    let mut exchange_norm = payload.exchange.trim().to_ascii_lowercase();
    if exchange_norm == "binance" {
        exchange_norm = "binance_lead".to_string();
    }
    if !matches!(exchange_norm.as_str(), "okx" | "hyperliquid" | "binance_lead") {
        return Err(AppError::bad_request(
            42200,
            format!("Unsupported exchange '{exchange_norm}' (expected 'okx', 'hyperliquid', or 'binance_lead')"),
        ));
    }

    let trimmed_code = payload.unique_code.trim();
    // Deduplicate against already-polled external traders first.
    let existing_row = sqlx::query(
        "SELECT * FROM monitored_traders WHERE exchange = ?1 AND unique_code = ?2 AND is_deleted = 0 LIMIT 1",
    )
    .bind(&exchange_norm)
    .bind(trimmed_code)
    .fetch_optional(&state.pool)
    .await?;

    let (trader, alias, is_new_trader) = if let Some(row) = existing_row {
        let t = row_to_trader(&row);
        let already_sub: Option<(i64,)> = sqlx::query_as(
            "SELECT id FROM trader_subscriptions WHERE user_id = ?1 AND trader_id = ?2 LIMIT 1",
        )
        .bind(&session.user_id)
        .bind(t.id)
        .fetch_optional(&state.pool)
        .await?;
        if already_sub.is_some() {
            return Err(AppError::conflict(format!(
                "Trader '{}' already registered on exchange '{}'",
                t.unique_code, exchange_norm
            )));
        }
        let alias = payload
            .nick_name
            .as_deref()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| t.nick_name.clone());
        (t, alias, false)
    } else {
        let profile = match exchange_norm.as_str() {
            "okx" => state.okx.verify_trader(&payload.unique_code).await,
            "hyperliquid" => state.hyperliquid.verify_address(&payload.unique_code).await,
            "binance_lead" => state.binance_lead.verify_portfolio(&payload.unique_code).await,
            _ => unreachable!(),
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

        // Check normalized code dedup as well.
        if let Some(row) = sqlx::query(
            "SELECT * FROM monitored_traders WHERE exchange = ?1 AND unique_code = ?2 AND is_deleted = 0 LIMIT 1",
        )
        .bind(&exchange_norm)
        .bind(&profile.unique_code)
        .fetch_optional(&state.pool)
        .await?
        {
            let t = row_to_trader(&row);
            let already_sub: Option<(i64,)> = sqlx::query_as(
                "SELECT id FROM trader_subscriptions WHERE user_id = ?1 AND trader_id = ?2 LIMIT 1",
            )
            .bind(&session.user_id)
            .bind(t.id)
            .fetch_optional(&state.pool)
            .await?;
            if already_sub.is_some() {
                return Err(AppError::conflict(format!(
                    "Trader '{}' already registered on exchange '{}'",
                    t.unique_code, exchange_norm
                )));
            }
            let alias = payload
                .nick_name
                .as_deref()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| t.nick_name.clone());
            (t, alias, false)
        } else {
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

            let global_slot = next_free_slot_no(&state.pool, &session.user_id).await?;
            let now_str = Utc::now().to_rfc3339();
            let row = sqlx::query(
                r#"
                INSERT INTO monitored_traders (
                    user_id, slot_no, exchange, unique_code, nick_name, is_active, poll_interval,
                    created_by_user_id, created_at, updated_at, is_deleted
                ) VALUES (
                    'owner', ?1, ?2, ?3, ?4, 1, ?5, ?6, ?7, ?7, 0
                ) RETURNING *
                "#,
            )
            .bind(global_slot)
            .bind(&exchange_norm)
            .bind(&profile.unique_code)
            .bind(&nick_name)
            .bind(poll_interval)
            .bind(&session.user_id)
            .bind(&now_str)
            .fetch_one(&state.pool)
            .await?;
            (row_to_trader(&row), nick_name, true)
        }
    };

    let slot_no = next_free_slot_no(&state.pool, &session.user_id).await?;
    let now_str = Utc::now().to_rfc3339();
    sqlx::query(
        r#"
        INSERT INTO trader_subscriptions (
            user_id, trader_id, slot_no, alias, alert_enabled, copy_enabled, is_active, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, 1, 0, 1, ?5, ?5)
        "#,
    )
    .bind(&session.user_id)
    .bind(trader.id)
    .bind(slot_no)
    .bind(&alias)
    .bind(&now_str)
    .execute(&state.pool)
    .await?;

    if is_new_trader || !trader.is_active {
        let _ = sqlx::query("UPDATE monitored_traders SET is_active = 1, updated_at = ?1 WHERE id = ?2")
            .bind(&now_str)
            .bind(trader.id)
            .execute(&state.pool)
            .await;
        state
            .scheduler
            .add_trader_job(trader.id, trader.poll_interval)
            .await;
    }

    let mut out_trader = trader;
    out_trader.slot_no = Some(slot_no);
    out_trader.nick_name = alias;
    out_trader.is_active = true;

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "TRADER_CREATE",
        "trader",
        Some(&out_trader.id.to_string()),
        None,
        Some(to_response_dto(out_trader.clone())),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    state.emit_user_state_delta(&session.user_id, "traders", "updated", None);

    Ok((
        StatusCode::CREATED,
        Json(ResponseEnvelope::ok(to_response_dto(out_trader))),
    ))
}

async fn list_featured_traders(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let rows = sqlx::query(
        r#"
        SELECT t.id, t.exchange, t.unique_code, t.nick_name, t.is_active, t.poll_interval,
               s.slot_no AS sub_slot_no, s.id AS sub_id
        FROM monitored_traders t
        LEFT JOIN trader_subscriptions s
          ON s.trader_id = t.id AND s.user_id = ?1
        WHERE t.is_featured = 1 AND t.is_deleted = 0
        ORDER BY t.id ASC
        "#,
    )
    .bind(&session.user_id)
    .fetch_all(&state.pool)
    .await?;

    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let sub_id: Option<i64> = r.try_get("sub_id").ok().flatten();
            json!({
                "id": r.get::<i64, _>("id"),
                "exchange": r.get::<String, _>("exchange"),
                "unique_code": r.get::<String, _>("unique_code"),
                "nick_name": r.get::<String, _>("nick_name"),
                "is_active": r.get::<bool, _>("is_active"),
                "poll_interval": r.get::<i64, _>("poll_interval"),
                "subscribed": sub_id.is_some(),
                "slot_no": r.try_get::<Option<i64>, _>("sub_slot_no").ok().flatten(),
            })
        })
        .collect();
    Ok(Json(ResponseEnvelope::ok(json!({ "items": items }))))
}

async fn list_traders(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Query(q): Query<ListTradersQuery>,
) -> Result<Json<ResponseEnvelope<PageResult<TraderListItemDTO>>>, AppError> {
    let page = q.page.max(1);
    let page_size = q.page_size.clamp(1, 100);
    let offset = (page - 1) * page_size;

    let (total, rows) = match q.is_active {
        Some(active) => {
            let active_int = i64::from(active);
            let (cnt,): (i64,) = sqlx::query_as(
                r#"
                SELECT COUNT(*)
                FROM trader_subscriptions s
                INNER JOIN monitored_traders t ON t.id = s.trader_id
                WHERE s.user_id = ?1 AND t.is_deleted = 0 AND s.is_active = ?2
                "#,
            )
            .bind(&session.user_id)
            .bind(active_int)
            .fetch_one(&state.pool)
            .await?;
            let rows = sqlx::query(
                r#"
                SELECT t.id, s.slot_no, t.exchange, t.unique_code,
                       COALESCE(NULLIF(s.alias, ''), t.nick_name) AS nick_name,
                       s.is_active, t.poll_interval, t.last_polled_at,
                       s.created_at, s.updated_at, t.is_deleted, t.user_id
                FROM trader_subscriptions s
                INNER JOIN monitored_traders t ON t.id = s.trader_id
                WHERE s.user_id = ?1 AND t.is_deleted = 0 AND s.is_active = ?2
                ORDER BY s.slot_no ASC
                LIMIT ?3 OFFSET ?4
                "#,
            )
            .bind(&session.user_id)
            .bind(active_int)
            .bind(page_size)
            .bind(offset)
            .fetch_all(&state.pool)
            .await?;
            (cnt, rows)
        }
        None => {
            let (cnt,): (i64,) = sqlx::query_as(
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
            let rows = sqlx::query(
                r#"
                SELECT t.id, s.slot_no, t.exchange, t.unique_code,
                       COALESCE(NULLIF(s.alias, ''), t.nick_name) AS nick_name,
                       s.is_active, t.poll_interval, t.last_polled_at,
                       s.created_at, s.updated_at, t.is_deleted, t.user_id
                FROM trader_subscriptions s
                INNER JOIN monitored_traders t ON t.id = s.trader_id
                WHERE s.user_id = ?1 AND t.is_deleted = 0
                ORDER BY s.slot_no ASC
                LIMIT ?2 OFFSET ?3
                "#,
            )
            .bind(&session.user_id)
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
    let bn_equities = state.binance_lead.get_all_cached_equities().await;
    let hl_equities = state.hyperliquid.get_all_cached_equities().await;
    let user_strategy = state
        .user_runtimes
        .load_user_copytrade_strategy(&session.user_id)
        .await;
    let target_codes = user_strategy.target_trader_codes;
    let sub_copy_map: HashMap<i64, bool> = sqlx::query(
        "SELECT trader_id, copy_enabled FROM trader_subscriptions WHERE user_id = ?1",
    )
    .bind(&session.user_id)
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|r| {
        let tid: i64 = r.get("trader_id");
        let ce: i64 = r.try_get("copy_enabled").unwrap_or(0);
        (tid, ce != 0)
    })
    .collect();
    let rules_map: HashMap<i64, crate::services::rules::TraderCopyRule> = state
        .rules
        .list_trader_rules_for(&session.user_id)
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
            let is_copy_target = sub_copy_map.get(&t.id).copied().unwrap_or(false)
                || target_codes
                    .iter()
                    .any(|c| c.trim().eq_ignore_ascii_case(t.unique_code.trim()));
            let copy_rule = rules_map.get(&t.id).cloned();
            let detected_equity_usd = match t.exchange.as_str() {
                "binance_lead" | "binance" => bn_equities
                    .get(&t.unique_code)
                    .map(|d| format!("{:.2}", d)),
                "hyperliquid" => hl_equities
                    .get(&t.unique_code.trim().to_ascii_lowercase())
                    .map(|d| format!("{:.2}", d)),
                _ => None,
            };
            TraderListItemDTO {
                active_position_count: *pos_counts.get(&t.id).unwrap_or(&0),
                poll_tier: rt.map(|r| r.tier.clone()),
                effective_poll_interval: rt.map(|r| r.effective_interval_sec),
                source_mode,
                is_copy_target,
                copy_rule,
                detected_equity_usd,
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
    let trader_row = sqlx::query(
        "SELECT * FROM monitored_traders WHERE id = ?1 AND is_deleted = 0 LIMIT 1",
    )
    .bind(trader_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found(format!("Trader #{trader_id} not found")))?;

    let sub_row = sqlx::query(
        "SELECT id, slot_no, alias, is_active FROM trader_subscriptions WHERE user_id = ?1 AND trader_id = ?2 LIMIT 1",
    )
    .bind(&session.user_id)
    .bind(trader_id)
    .fetch_optional(&state.pool)
    .await?;

    let Some(sr) = sub_row else {
        return Err(AppError::not_found(format!("Trader #{trader_id} not found")));
    };

    let mut trader = row_to_trader(&trader_row);
    let before_dto = to_response_dto(trader.clone());
    let mut sub_alias: String = sr
        .try_get::<Option<String>, _>("alias")
        .ok()
        .flatten()
        .unwrap_or_else(|| trader.nick_name.clone());
    let mut sub_active: bool = sr.try_get::<i64, _>("is_active").unwrap_or(1) != 0;
    let sub_slot: i64 = sr.get("slot_no");

    if let Some(nick) = payload.nick_name {
        sub_alias = nick.trim().to_string();
    }
    if let Some(active) = payload.is_active {
        sub_active = active;
    }

    let now_str = Utc::now().to_rfc3339();
    sqlx::query(
        "UPDATE trader_subscriptions SET alias = ?1, is_active = ?2, updated_at = ?3 WHERE user_id = ?4 AND trader_id = ?5",
    )
    .bind(&sub_alias)
    .bind(i64::from(sub_active))
    .bind(&now_str)
    .bind(&session.user_id)
    .bind(trader_id)
    .execute(&state.pool)
    .await?;

    if session.is_owner() {
        if let Some(interval) = payload.poll_interval {
            if !(2..=60).contains(&interval) {
                return Err(AppError::bad_request(
                    42200,
                    "poll_interval must be between 2 and 60 seconds",
                ));
            }
            trader.poll_interval = interval;
            sqlx::query(
                "UPDATE monitored_traders SET poll_interval = ?1, updated_at = ?2 WHERE id = ?3",
            )
            .bind(interval)
            .bind(&now_str)
            .bind(trader_id)
            .execute(&state.pool)
            .await?;
        }
    }

    let active_subs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM trader_subscriptions WHERE trader_id = ?1 AND is_active = 1",
    )
    .bind(trader_id)
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);
    let is_featured: bool = trader_row.try_get("is_featured").unwrap_or(false);
    let should_poll = active_subs > 0 || is_featured;

    sqlx::query("UPDATE monitored_traders SET is_active = ?1, updated_at = ?2 WHERE id = ?3")
        .bind(should_poll)
        .bind(&now_str)
        .bind(trader_id)
        .execute(&state.pool)
        .await?;

    if should_poll {
        state
            .scheduler
            .modify_trader_job(trader.id, trader.poll_interval)
            .await;
    } else {
        state.scheduler.remove_trader_job(trader.id).await;
    }

    trader.slot_no = Some(sub_slot);
    trader.nick_name = sub_alias;
    trader.is_active = sub_active;

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "TRADER_UPDATE",
        "trader",
        Some(&trader.id.to_string()),
        Some(before_dto),
        Some(to_response_dto(trader.clone())),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    state.emit_user_state_delta(&session.user_id, "traders", "updated", None);

    Ok(Json(ResponseEnvelope::ok(to_response_dto(trader))))
}

async fn delete_trader(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Path(trader_id): Path<i64>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let existing: Option<(i64, String, String, bool)> = sqlx::query_as(
        "SELECT id, exchange, unique_code, is_featured FROM monitored_traders WHERE id = ?1 AND is_deleted = 0 LIMIT 1",
    )
    .bind(trader_id)
    .fetch_optional(&state.pool)
    .await?;

    let Some((_, del_exchange, del_code, is_featured)) = existing else {
        return Err(AppError::not_found(format!("Trader #{trader_id} not found")));
    };

    let now_str = Utc::now().to_rfc3339();
    let mut tx = state.pool.begin().await?;
    let del_sub = sqlx::query(
        "DELETE FROM trader_subscriptions WHERE user_id = ?1 AND trader_id = ?2",
    )
    .bind(&session.user_id)
    .bind(trader_id)
    .execute(&mut *tx)
    .await?;
    if del_sub.rows_affected() == 0 {
        return Err(AppError::not_found(format!("Trader #{trader_id} not found")));
    }

    sqlx::query("DELETE FROM trader_copy_rules WHERE user_id = ?1 AND trader_id = ?2")
        .bind(&session.user_id)
        .bind(trader_id)
        .execute(&mut *tx)
        .await?;

    let remaining_subs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM trader_subscriptions WHERE trader_id = ?1",
    )
    .bind(trader_id)
    .fetch_one(&mut *tx)
    .await
    .unwrap_or(0);

    let stop_global_polling = remaining_subs == 0 && !is_featured;
    if stop_global_polling {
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
    }

    tx.commit().await?;

    if stop_global_polling {
        state.scheduler.remove_trader_job(trader_id).await;
        if del_exchange == "binance_lead" {
            state.binance_lead.clear_ledger(&del_code).await;
        }
    }

    if session.is_owner() {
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
                state.user_runtimes.invalidate_user(&session.user_id).await;
                state.emit_user_state_delta(&session.user_id, "copytrade", "updated", None);
            }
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
        Some(json!({ "deleted": true, "stopped_polling": stop_global_polling })),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    state.emit_user_state_delta(&session.user_id, "traders", "updated", None);

    Ok(Json(ResponseEnvelope::ok(
        json!({ "deleted": true, "id": trader_id, "stopped_polling": stop_global_polling }),
    )))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/traders", get(list_traders).post(create_trader))
        .route("/traders/featured", get(list_featured_traders))
        .route("/traders/:trader_id", patch(update_trader).delete(delete_trader))
}
