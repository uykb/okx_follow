use std::{collections::VecDeque, convert::Infallible, time::Duration};

use axum::{
    extract::{Query, State},
    response::sse::{Event, KeepAlive, Sse},
    routing::{get, post},
    Json, Router,
};
use futures::{stream, Stream};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::broadcast::error::RecvError;

use crate::{
    db::row_to_event,
    error::AppError,
    models::{PageResult, PositionEvent, ResponseEnvelope},
    services::notifier::AppNotification,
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

#[derive(Deserialize)]
pub struct AlertsQuery {
    #[serde(default)]
    pub since_id: i64,
    #[serde(default = "default_alerts_limit")]
    pub limit: i64,
}

fn default_alerts_limit() -> i64 {
    50
}

async fn list_alerts(
    State(state): State<AppState>,
    Query(q): Query<AlertsQuery>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let (items, latest_id) = state
        .notifier
        .list_app_alerts_since(q.since_id, q.limit)
        .await?;
    Ok(Json(ResponseEnvelope::ok(json!({
        "items": items,
        "latest_id": latest_id,
    }))))
}

struct AlertStreamState {
    backlog: VecDeque<AppNotification>,
    rx: tokio::sync::broadcast::Receiver<AppNotification>,
    last_sent_id: i64,
}

async fn stream_alerts(
    State(state): State<AppState>,
    Query(q): Query<AlertsQuery>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    // Subscribe BEFORE querying backlog so no alert slips between replay and live stream.
    let rx = state.notifier.subscribe_app_alerts();
    let since_id = q.since_id.max(0);
    let backlog_limit = q.limit.clamp(1, 20);
    let backlog: VecDeque<AppNotification> = if since_id > 0 {
        state
            .notifier
            .list_app_alerts_since(since_id, backlog_limit)
            .await
            .map(|(items, _)| items.into_iter().collect())
            .unwrap_or_default()
    } else {
        VecDeque::new()
    };

    let init = AlertStreamState {
        backlog,
        rx,
        last_sent_id: since_id,
    };

    let stream = stream::unfold(init, |mut st| async move {
        if let Some(alert) = st.backlog.pop_front() {
            if alert.id > st.last_sent_id {
                st.last_sent_id = alert.id;
            }
            let data = serde_json::to_string(&alert).unwrap_or_else(|_| "{}".to_string());
            let ev = Event::default()
                .event("alert")
                .id(alert.id.to_string())
                .data(data);
            return Some((Ok(ev), st));
        }

        loop {
            match st.rx.recv().await {
                Ok(alert) => {
                    if alert.id > 0 && alert.id <= st.last_sent_id {
                        continue;
                    }
                    if alert.id > st.last_sent_id {
                        st.last_sent_id = alert.id;
                    }
                    let data = serde_json::to_string(&alert).unwrap_or_else(|_| "{}".to_string());
                    let ev = Event::default()
                        .event("alert")
                        .id(alert.id.to_string())
                        .data(data);
                    return Some((Ok(ev), st));
                }
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return None,
            }
        }
    });

    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("ping"),
    )
}

async fn test_app_alert(
    State(state): State<AppState>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let alert = state.notifier.send_app_test_alert().await;
    Ok(Json(ResponseEnvelope::ok(json!({
        "status": "ok",
        "message": "已发送本机测试提醒",
        "alert": alert,
    }))))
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
        .route("/alerts", get(list_alerts))
        .route("/alerts/stream", get(stream_alerts))
        .route("/alerts/test", post(test_app_alert))
}
