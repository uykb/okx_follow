use axum::{
    extract::{Path, Query, State},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;

use crate::{
    db::row_to_position,
    error::AppError,
    models::{ResponseEnvelope, SyncResultDTO, TraderPositionsResponseDTO},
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

async fn get_trader_positions(
    State(state): State<AppState>,
    Path(trader_id): Path<i64>,
    Query(q): Query<PositionsQuery>,
) -> Result<Json<ResponseEnvelope<TraderPositionsResponseDTO>>, AppError> {
    let exists: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM monitored_traders WHERE id = ?1 AND is_deleted = 0 LIMIT 1",
    )
    .bind(trader_id)
    .fetch_optional(&state.pool)
    .await?;

    if exists.is_none() {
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

    let positions = rows.iter().map(row_to_position).collect();
    Ok(Json(ResponseEnvelope::ok(TraderPositionsResponseDTO {
        trader_id,
        positions,
    })))
}

async fn manual_sync_trader(
    State(state): State<AppState>,
    Path(trader_id): Path<i64>,
) -> Result<Json<ResponseEnvelope<SyncResultDTO>>, AppError> {
    let exists: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM monitored_traders WHERE id = ?1 AND is_deleted = 0 LIMIT 1",
    )
    .bind(trader_id)
    .fetch_optional(&state.pool)
    .await?;

    if exists.is_none() {
        return Err(AppError::not_found(format!("Trader #{trader_id} not found")));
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
