use std::{collections::HashMap, str::FromStr};

use axum::{
    extract::{Extension, Path, Query, State},
    routing::{get, post},
    Json, Router,
};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::json;

use crate::{
    api::auth::AuthSession,
    db::row_to_position,
    error::AppError,
    models::{ResponseEnvelope, SyncResultDTO, TraderPosition, TraderPositionsResponseDTO},
    services::sentinels::symbol_to_okx_inst_id,
    AppState,
};

#[derive(Deserialize)]
pub struct PositionsQuery {
    #[serde(default = "default_status")]
    pub status: String,
}

fn default_status() -> String {
    "open".to_string()
}

async fn can_access_trader(
    pool: &sqlx::SqlitePool,
    session: &AuthSession,
    trader_id: i64,
) -> Result<bool, AppError> {
    if session.is_owner() {
        return Ok(true);
    }
    let row: Option<(bool,)> = sqlx::query_as(
        "SELECT is_featured FROM monitored_traders WHERE id = ?1 AND is_deleted = 0 LIMIT 1",
    )
    .bind(trader_id)
    .fetch_optional(pool)
    .await?;
    let Some((is_featured,)) = row else {
        return Ok(false);
    };
    if is_featured {
        return Ok(true);
    }
    let sub: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM trader_subscriptions WHERE user_id = ?1 AND trader_id = ?2 LIMIT 1",
    )
    .bind(&session.user_id)
    .bind(trader_id)
    .fetch_optional(pool)
    .await?;
    Ok(sub.is_some())
}

fn has_non_empty_metric(raw: &serde_json::Value, key: &str) -> bool {
    raw.get(key)
        .map(|v| {
            !v.is_null() && v.as_str().map(|s| !s.trim().is_empty()).unwrap_or(true)
        })
        .unwrap_or(false)
}

fn closed_position_needs_enrichment(pos: &TraderPosition) -> bool {
    if pos.sub_pos_status != "closed" {
        return false;
    }
    let has_pnl = has_non_empty_metric(&pos.raw_data, "upl")
        || has_non_empty_metric(&pos.raw_data, "pnl");
    let is_estimated = pos
        .raw_data
        .get("pnlEstimated")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    !has_pnl || is_estimated
}

async fn get_trader_positions(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Path(trader_id): Path<i64>,
    Query(q): Query<PositionsQuery>,
) -> Result<Json<ResponseEnvelope<TraderPositionsResponseDTO>>, AppError> {
    if !can_access_trader(&state.pool, &session, trader_id).await? {
        return Err(AppError::not_found(format!("Trader #{trader_id} not found")));
    }

    let status_clean = q.status.trim().to_lowercase();
    let rows = if status_clean.is_empty() || status_clean == "all" {
        sqlx::query(
            "SELECT * FROM trader_positions WHERE trader_id = ?1 AND is_deleted = 0 ORDER BY open_time DESC",
        )
        .bind(trader_id)
        .fetch_all(&state.pool)
        .await?
    } else {
        sqlx::query(
            "SELECT * FROM trader_positions WHERE trader_id = ?1 AND is_deleted = 0 AND sub_pos_status = ?2 ORDER BY open_time DESC",
        )
        .bind(trader_id)
        .bind(status_clean)
        .fetch_all(&state.pool)
        .await?
    };

    let mut positions: Vec<TraderPosition> = rows.iter().map(row_to_position).collect();

    if positions.iter().any(closed_position_needs_enrichment) {
        let trader_meta: Option<(String, String)> = sqlx::query_as(
            "SELECT exchange, unique_code FROM monitored_traders WHERE id = ?1 LIMIT 1",
        )
        .bind(trader_id)
        .fetch_optional(&state.pool)
        .await
        .ok()
        .flatten();
        if let Some((exchange, unique_code)) = trader_meta {
            if exchange.eq_ignore_ascii_case("binance_lead") {
                let history = state
                    .binance_lead
                    .get_or_fetch_position_history(&unique_code, false)
                    .await;
                for pos in &mut positions {
                    if !closed_position_needs_enrichment(pos) {
                        continue;
                    }
                    if let Some(matched) =
                        crate::collectors::binance_lead::match_closed_position(pos, &history)
                    {
                        if crate::collectors::binance_lead::apply_closed_history_to_position(
                            pos, matched,
                        ) {
                            let _ = sqlx::query(
                                "UPDATE trader_positions SET raw_data = ?1, leverage = ?2 WHERE id = ?3",
                            )
                            .bind(pos.raw_data.to_string())
                            .bind(pos.leverage.to_string())
                            .bind(pos.id)
                            .execute(&state.pool)
                            .await;
                        }
                    }
                }
            } else if exchange.eq_ignore_ascii_case("hyperliquid") {
                for pos in &mut positions {
                    if !closed_position_needs_enrichment(pos) {
                        continue;
                    }
                    if crate::collectors::hyperliquid::normalize_hl_raw_data(&mut pos.raw_data) {
                        let _ = sqlx::query(
                            "UPDATE trader_positions SET raw_data = ?1 WHERE id = ?2",
                        )
                        .bind(pos.raw_data.to_string())
                        .bind(pos.id)
                        .execute(&state.pool)
                        .await;
                    }
                }
            }
        }
    }

    let mut price_cache: HashMap<String, Option<Decimal>> = HashMap::new();
    for pos in &mut positions {
        if pos.sub_pos_status != "open" {
            continue;
        }
        let has_mark = pos
            .raw_data
            .get("markPx")
            .and_then(|v| v.as_str())
            .and_then(|s| Decimal::from_str(s.trim()).ok())
            .map(|d| d > Decimal::ZERO)
            .unwrap_or(false);
        if has_mark {
            continue;
        }
        let sym_up = pos.inst_id.trim().to_uppercase();
        let mark_opt = if let Some(&cached) = price_cache.get(&sym_up) {
            cached
        } else {
            let okx_inst = symbol_to_okx_inst_id(&sym_up);
            let fetched = match state.okx_ws.get_price(&okx_inst).await {
                Some(p) if p > Decimal::ZERO => Some(p),
                _ => state.binance.get_mark_price(&sym_up).await,
            };
            price_cache.insert(sym_up.clone(), fetched);
            fetched
        };
        let qty = pos
            .raw_data
            .get("pos")
            .or_else(|| pos.raw_data.get("subPos"))
            .and_then(|v| v.as_str())
            .and_then(|s| Decimal::from_str(s.trim()).ok())
            .map(|d| d.abs())
            .unwrap_or(Decimal::ZERO);
        let base_ccy = sym_up
            .strip_suffix("-USDT-SWAP")
            .or_else(|| sym_up.strip_suffix("-USDC-SWAP"))
            .or_else(|| sym_up.strip_suffix("USDT"))
            .or_else(|| sym_up.strip_suffix("USDC"))
            .unwrap_or(&sym_up)
            .to_string();

        if let Some(obj) = pos.raw_data.as_object_mut() {
            if let Some(raw_pos) = obj.get("pos").and_then(|v| v.as_str()) {
                if let Ok(d) = Decimal::from_str(raw_pos.trim()) {
                    if raw_pos.len() > 14 {
                        obj.insert(
                            "pos".to_string(),
                            json!(d.round_dp(8).normalize().to_string()),
                        );
                    }
                }
            }
            obj.entry("posCcy".to_string())
                .or_insert_with(|| json!(base_ccy));
            if let Some(mark_px) = mark_opt.filter(|p| *p > Decimal::ZERO) {
                let open_px = pos.open_avg_px;
                let lev = if pos.leverage > Decimal::ZERO {
                    pos.leverage
                } else {
                    Decimal::ONE
                };
                let notional = qty * mark_px;
                let margin = if lev > Decimal::ZERO {
                    notional / lev
                } else {
                    Decimal::ZERO
                };
                let is_long = pos.pos_side.eq_ignore_ascii_case("long");
                let upl = if open_px > Decimal::ZERO && qty > Decimal::ZERO {
                    if is_long {
                        (mark_px - open_px) * qty
                    } else {
                        (open_px - mark_px) * qty
                    }
                } else {
                    Decimal::ZERO
                };
                let upl_ratio = if margin > Decimal::ZERO {
                    upl / margin
                } else {
                    Decimal::ZERO
                };
                obj.insert("markPx".to_string(), json!(mark_px.normalize().to_string()));
                obj.insert("notionalUsd".to_string(), json!(notional.round_dp(2).to_string()));
                obj.insert("margin".to_string(), json!(margin.round_dp(2).to_string()));
                obj.insert("upl".to_string(), json!(upl.round_dp(2).to_string()));
                obj.insert("uplRatio".to_string(), json!(upl_ratio.round_dp(6).to_string()));
            }
        }
    }
    Ok(Json(ResponseEnvelope::ok(TraderPositionsResponseDTO {
        trader_id,
        positions,
    })))
}

async fn manual_sync_trader(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Path(trader_id): Path<i64>,
) -> Result<Json<ResponseEnvelope<SyncResultDTO>>, AppError> {
    if !can_access_trader(&state.pool, &session, trader_id).await? {
        return Err(AppError::not_found(format!("Trader #{trader_id} not found")));
    }
    let exists: Option<(i64, String, String)> = sqlx::query_as(
        "SELECT id, exchange, unique_code FROM monitored_traders WHERE id = ?1 AND is_deleted = 0 LIMIT 1",
    )
    .bind(trader_id)
    .fetch_optional(&state.pool)
    .await?;

    let Some((_, exchange, unique_code)) = exists else {
        return Err(AppError::not_found(format!("Trader #{trader_id} not found")));
    };
    if exchange == "binance_lead" {
        state.binance_lead.invalidate_poll_cache(&unique_code).await;
    }

    let events = state.sync_service.sync_trader_positions(trader_id).await;
    state.scheduler.trigger_burst_wake(trader_id).await;
    Ok(Json(ResponseEnvelope::ok(SyncResultDTO {
        synced: true,
        changes_detected: events.len(),
        notified: true,
    })))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/traders/:trader_id/positions", get(get_trader_positions))
        .route("/traders/:trader_id/sync", post(manual_sync_trader))
}
