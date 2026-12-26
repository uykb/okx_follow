use std::{collections::VecDeque, convert::Infallible, sync::Arc, time::Duration};

use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::HeaderMap,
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
    services::notifier::{AppNotification, TelegramNotifier},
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
    let unread_count = state.notifier.unread_app_alerts_count().await?;
    Ok(Json(ResponseEnvelope::ok(json!({
        "items": items,
        "latest_id": latest_id,
        "unread_count": unread_count,
    }))))
}

struct AlertStreamState {
    backlog: VecDeque<AppNotification>,
    rx: tokio::sync::broadcast::Receiver<AppNotification>,
    notifier: Arc<TelegramNotifier>,
    last_sent_id: i64,
}

fn make_alert_sse_event(alert: &AppNotification) -> Event {
    let data = serde_json::to_string(alert).unwrap_or_else(|_| "{}".to_string());
    Event::default()
        .event("alert")
        .id(alert.id.to_string())
        .data(data)
}

async fn stream_alerts(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<AlertsQuery>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    // Subscribe BEFORE querying backlog so no alert slips between replay and live stream.
    let rx = state.notifier.subscribe_app_alerts();
    let last_event_id = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(0);
    let since_id = q.since_id.max(last_event_id).max(0);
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
        notifier: state.notifier.clone(),
        last_sent_id: since_id,
    };

    let stream = stream::unfold(init, |mut st| async move {
        if let Some(alert) = st.backlog.pop_front() {
            if alert.id > st.last_sent_id {
                st.last_sent_id = alert.id;
            }
            return Some((Ok(make_alert_sse_event(&alert)), st));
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
                    return Some((Ok(make_alert_sse_event(&alert)), st));
                }
                Err(RecvError::Lagged(skipped)) => {
                    tracing::warn!(
                        skipped,
                        last_sent_id = st.last_sent_id,
                        "Alert SSE stream lagged; recovering missed alerts from SQLite"
                    );
                    if let Ok((mut missed, _)) =
                        st.notifier.list_app_alerts_since(st.last_sent_id, 50).await
                    {
                        if st.last_sent_id == 0 {
                            missed.reverse();
                        }
                        for item in missed {
                            if item.id > st.last_sent_id {
                                st.backlog.push_back(item);
                            }
                        }
                    }
                    if let Some(alert) = st.backlog.pop_front() {
                        if alert.id > st.last_sent_id {
                            st.last_sent_id = alert.id;
                        }
                        return Some((Ok(make_alert_sse_event(&alert)), st));
                    }
                    continue;
                }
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

#[derive(Deserialize, Default)]
pub struct ReadAlertsPayload {
    pub up_to_id: Option<i64>,
}

async fn mark_alerts_read(
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let payload: ReadAlertsPayload = if body.iter().all(|b| b.is_ascii_whitespace()) {
        ReadAlertsPayload::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| AppError::bad_request(40001, "Invalid JSON payload"))?
    };
    let updated = state.notifier.mark_app_alerts_read(payload.up_to_id).await?;
    Ok(Json(ResponseEnvelope::ok(json!({
        "updated": updated,
    }))))
}

async fn ack_alert(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let acked = state.notifier.ack_app_alert(id).await?;
    if !acked {
        return Err(AppError::not_found("提醒不存在"));
    }
    Ok(Json(ResponseEnvelope::ok(json!({
        "acked": true,
        "id": id,
    }))))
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
        .route("/alerts/read", post(mark_alerts_read))
        .route("/alerts/:id/ack", post(ack_alert))
        .route("/alerts/test", post(test_app_alert))
}
