use axum::{
    extract::{Query, State},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    db::row_to_event,
    error::AppError,
    models::{PageResult, PositionEvent, ResponseEnvelope},
    AppState,
};

#[derive(Deserialize)]
pub struct ListNotificationsQuery {
    pub trader_id: Option<i64>,
    pub notify_status: Option<String>,
    #[serde(default = "default_page")]
    pub page: i64,
    #[serde(default = "default_page_size")]
    pub page_size: i64,
}

fn default_page() -> i64 {
    1
}

fn default_page_size() -> i64 {
    50
}

async fn list_notifications(
    State(state): State<AppState>,
    Query(q): Query<ListNotificationsQuery>,
) -> Result<Json<ResponseEnvelope<PageResult<PositionEvent>>>, AppError> {
    let page = q.page.max(1);
    let page_size = q.page_size.clamp(1, 100);
    let offset = (page - 1) * page_size;
    let status_up = q
        .notify_status
        .as_deref()
        .map(|s| s.trim().to_uppercase())
        .filter(|s| !s.is_empty());

    let (total, rows) = match (q.trader_id, status_up) {
        (Some(tid), Some(st)) => {
            let (cnt,): (i64,) = sqlx::query_as(
                r#"
                SELECT COUNT(*) FROM position_events e
                JOIN monitored_traders t ON e.trader_id = t.id
                WHERE e.is_deleted = 0 AND t.is_deleted = 0 AND e.trader_id = ?1 AND e.notify_status = ?2
                "#,
            )
            .bind(tid)
            .bind(&st)
            .fetch_one(&state.pool)
            .await?;
            let rows = sqlx::query(
                r#"
                SELECT e.* FROM position_events e
                JOIN monitored_traders t ON e.trader_id = t.id
                WHERE e.is_deleted = 0 AND t.is_deleted = 0 AND e.trader_id = ?1 AND e.notify_status = ?2
                ORDER BY e.id DESC LIMIT ?3 OFFSET ?4
                "#,
            )
            .bind(tid)
            .bind(&st)
            .bind(page_size)
            .bind(offset)
            .fetch_all(&state.pool)
            .await?;
            (cnt, rows)
        }
        (Some(tid), None) => {
            let (cnt,): (i64,) = sqlx::query_as(
                r#"
                SELECT COUNT(*) FROM position_events e
                JOIN monitored_traders t ON e.trader_id = t.id
                WHERE e.is_deleted = 0 AND t.is_deleted = 0 AND e.trader_id = ?1
                "#,
            )
            .bind(tid)
            .fetch_one(&state.pool)
            .await?;
            let rows = sqlx::query(
                r#"
                SELECT e.* FROM position_events e
                JOIN monitored_traders t ON e.trader_id = t.id
                WHERE e.is_deleted = 0 AND t.is_deleted = 0 AND e.trader_id = ?1
                ORDER BY e.id DESC LIMIT ?2 OFFSET ?3
                "#,
            )
            .bind(tid)
            .bind(page_size)
            .bind(offset)
            .fetch_all(&state.pool)
            .await?;
            (cnt, rows)
        }
        (None, Some(st)) => {
            let (cnt,): (i64,) = sqlx::query_as(
                r#"
                SELECT COUNT(*) FROM position_events e
                JOIN monitored_traders t ON e.trader_id = t.id
                WHERE e.is_deleted = 0 AND t.is_deleted = 0 AND e.notify_status = ?1
                "#,
            )
            .bind(&st)
            .fetch_one(&state.pool)
            .await?;
            let rows = sqlx::query(
                r#"
                SELECT e.* FROM position_events e
                JOIN monitored_traders t ON e.trader_id = t.id
                WHERE e.is_deleted = 0 AND t.is_deleted = 0 AND e.notify_status = ?1
                ORDER BY e.id DESC LIMIT ?2 OFFSET ?3
                "#,
            )
            .bind(&st)
            .bind(page_size)
            .bind(offset)
            .fetch_all(&state.pool)
            .await?;
            (cnt, rows)
        }
        (None, None) => {
            let (cnt,): (i64,) = sqlx::query_as(
                r#"
                SELECT COUNT(*) FROM position_events e
                JOIN monitored_traders t ON e.trader_id = t.id
                WHERE e.is_deleted = 0 AND t.is_deleted = 0
                "#,
            )
            .fetch_one(&state.pool)
            .await?;
            let rows = sqlx::query(
                r#"
                SELECT e.* FROM position_events e
                JOIN monitored_traders t ON e.trader_id = t.id
                WHERE e.is_deleted = 0 AND t.is_deleted = 0
                ORDER BY e.id DESC LIMIT ?1 OFFSET ?2
                "#,
            )
            .bind(page_size)
            .bind(offset)
            .fetch_all(&state.pool)
            .await?;
            (cnt, rows)
        }
    };

    let items = rows.iter().map(row_to_event).collect();
    Ok(Json(ResponseEnvelope::ok(PageResult {
        total,
        page,
        page_size,
        items,
    })))
}

async fn test_telegram(State(state): State<AppState>) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    state.notifier.test_connection().await?;
    Ok(Json(ResponseEnvelope::ok(json!({
        "status": "ok",
        "message": "Telegram connection test passed successfully",
    }))))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/notifications", get(list_notifications))
        .route("/notifications/test-tg", post(test_telegram))
}
