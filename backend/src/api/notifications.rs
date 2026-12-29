use std::{collections::VecDeque, convert::Infallible, sync::Arc, time::Duration};

use axum::{
    body::Bytes,
    extract::{Extension, Path, Query, State},
    http::HeaderMap,
    response::sse::{Event, KeepAlive, Sse},
    routing::{delete, get, post},
    Json, Router,
};
use futures::{stream, Stream};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{QueryBuilder, Sqlite};
use tokio::sync::broadcast::error::RecvError;

use crate::{
    api::auth::AuthSession,
    db::row_to_event,
    error::AppError,
    models::{PageResult, PositionEvent, ResponseEnvelope},
    services::notifier::{AppNotification, AppNotifier, StateDeltaEvent},
    AppState,
};

#[derive(Deserialize)]
pub struct ListNotificationsQuery {
    pub trader_id: Option<i64>,
    pub notify_status: Option<String>,
    pub before_id: Option<i64>,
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
    Extension(session): Extension<AuthSession>,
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

    let mut count_qb = QueryBuilder::<Sqlite>::new(
        "SELECT COUNT(*) FROM position_events e JOIN monitored_traders t ON e.trader_id = t.id WHERE e.is_deleted = 0 AND t.is_deleted = 0 AND (t.is_featured = 1 OR EXISTS (SELECT 1 FROM trader_subscriptions s WHERE s.user_id = ",
    );
    count_qb
        .push_bind(&session.user_id)
        .push(" AND s.trader_id = e.trader_id))");
    if let Some(tid) = q.trader_id {
        count_qb.push(" AND e.trader_id = ").push_bind(tid);
    }
    if let Some(ref st) = status_up {
        count_qb.push(" AND e.notify_status = ").push_bind(st);
    }
    let (total,): (i64,) = count_qb.build_query_as().fetch_one(&state.pool).await?;

    let mut qb = QueryBuilder::<Sqlite>::new(
        "SELECT e.* FROM position_events e JOIN monitored_traders t ON e.trader_id = t.id WHERE e.is_deleted = 0 AND t.is_deleted = 0 AND (t.is_featured = 1 OR EXISTS (SELECT 1 FROM trader_subscriptions s WHERE s.user_id = ",
    );
    qb.push_bind(&session.user_id)
        .push(" AND s.trader_id = e.trader_id))");
    if let Some(tid) = q.trader_id {
        qb.push(" AND e.trader_id = ").push_bind(tid);
    }
    if let Some(ref st) = status_up {
        qb.push(" AND e.notify_status = ").push_bind(st);
    }
    let eff_offset = if let Some(before_id) = q.before_id {
        qb.push(" AND e.id < ").push_bind(before_id);
        0
    } else {
        offset
    };
    qb.push(" ORDER BY e.id DESC LIMIT ")
        .push_bind(page_size)
        .push(" OFFSET ")
        .push_bind(eff_offset);
    let rows = qb.build().fetch_all(&state.pool).await?;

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
    pub before_id: Option<i64>,
    #[serde(default = "default_alerts_limit")]
    pub limit: i64,
    #[serde(default, deserialize_with = "crate::api::deserialize_flexible_bool")]
    pub include_deltas: bool,
}

fn default_alerts_limit() -> i64 {
    50
}

async fn list_alerts(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Query(q): Query<AlertsQuery>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let (items, latest_id) = if let Some(before_id) = q.before_id {
        state
            .notifier
            .list_user_app_alerts_before(&session.user_id, before_id, q.limit)
            .await?
    } else {
        state
            .notifier
            .list_user_app_alerts_since(&session.user_id, q.since_id, q.limit)
            .await?
    };
    let unread_count = state
        .notifier
        .unread_user_app_alerts_count(&session.user_id)
        .await?;
    Ok(Json(ResponseEnvelope::ok(json!({
        "items": items,
        "latest_id": latest_id,
        "unread_count": unread_count,
    }))))
}

struct AlertStreamState {
    user_id: String,
    backlog: VecDeque<AppNotification>,
    rx: tokio::sync::broadcast::Receiver<AppNotification>,
    delta_rx: Option<tokio::sync::broadcast::Receiver<StateDeltaEvent>>,
    notifier: Arc<AppNotifier>,
    shutdown: tokio_util::sync::CancellationToken,
    last_sent_id: i64,
}

fn make_alert_sse_event(alert: &AppNotification) -> Event {
    let data = serde_json::to_string(alert).unwrap_or_else(|_| "{}".to_string());
    Event::default()
        .event("alert")
        .id(alert.id.to_string())
        .data(data)
}

fn make_delta_sse_event(delta: &StateDeltaEvent) -> Event {
    let data = serde_json::to_string(delta).unwrap_or_else(|_| "{}".to_string());
    Event::default().event("state_delta").data(data)
}

async fn stream_alerts(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Query(q): Query<AlertsQuery>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    // Subscribe BEFORE querying backlog so no alert slips between replay and live stream.
    let rx = state.notifier.subscribe_app_alerts();
    let delta_rx = if q.include_deltas {
        Some(state.state_delta_tx.subscribe())
    } else {
        None
    };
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
            .list_user_app_alerts_since(&session.user_id, since_id, backlog_limit)
            .await
            .map(|(items, _)| items.into_iter().collect())
            .unwrap_or_default()
    } else {
        VecDeque::new()
    };

    let init = AlertStreamState {
        user_id: session.user_id,
        backlog,
        rx,
        delta_rx,
        notifier: state.notifier.clone(),
        shutdown: state.shutdown_token.clone(),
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
            if let Some(ref mut drx) = st.delta_rx {
                tokio::select! {
                    _ = st.shutdown.cancelled() => return None,
                    alert_res = st.rx.recv() => match alert_res {
                        Ok(alert) => {
                            if alert.user_id != st.user_id {
                                continue;
                            }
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
                            if let Ok((mut missed, _)) = st
                                .notifier
                                .list_user_app_alerts_since(&st.user_id, st.last_sent_id, 50)
                                .await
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
                    },
                    delta_res = drx.recv() => match delta_res {
                        Ok(delta) => {
                            if let Some(ref target) = delta.target_user_id {
                                if target != &st.user_id {
                                    continue;
                                }
                            }
                            return Some((Ok(make_delta_sse_event(&delta)), st));
                        }
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => {
                            st.delta_rx = None;
                            continue;
                        }
                    }
                }
            } else {
                let alert_res = tokio::select! {
                    _ = st.shutdown.cancelled() => return None,
                    res = st.rx.recv() => res,
                };
                match alert_res {
                    Ok(alert) => {
                        if alert.user_id != st.user_id {
                            continue;
                        }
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
                        if let Ok((mut missed, _)) = st
                            .notifier
                            .list_user_app_alerts_since(&st.user_id, st.last_sent_id, 50)
                            .await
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
    Extension(session): Extension<AuthSession>,
    body: Bytes,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let payload: ReadAlertsPayload = if body.iter().all(|b| b.is_ascii_whitespace()) {
        ReadAlertsPayload::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| AppError::bad_request(40001, "Invalid JSON payload"))?
    };
    let updated = state
        .notifier
        .mark_user_app_alerts_read(&session.user_id, payload.up_to_id)
        .await?;
    if updated > 0 {
        state.r2_backup.trigger_sync();
    }
    Ok(Json(ResponseEnvelope::ok(json!({
        "updated": updated,
    }))))
}

async fn ack_alert(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Path(id): Path<i64>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let acked = state.notifier.ack_user_app_alert(&session.user_id, id).await?;
    if !acked {
        return Err(AppError::not_found("提醒不存在"));
    }
    state.r2_backup.trigger_sync();
    Ok(Json(ResponseEnvelope::ok(json!({
        "acked": true,
        "id": id,
    }))))
}

async fn delete_alert(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Path(id): Path<i64>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let deleted = state
        .notifier
        .delete_user_app_alert(&session.user_id, id)
        .await?;
    if !deleted {
        return Err(AppError::not_found("提醒不存在"));
    }
    state.r2_backup.trigger_sync();
    Ok(Json(ResponseEnvelope::ok(json!({
        "deleted": true,
        "id": id,
    }))))
}

#[derive(Deserialize, Default)]
pub struct ClearAlertsQuery {
    #[serde(default, deserialize_with = "crate::api::deserialize_flexible_bool")]
    pub read_only: bool,
}

async fn clear_alerts(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Query(q): Query<ClearAlertsQuery>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let deleted_count = state
        .notifier
        .clear_user_app_alerts(&session.user_id, q.read_only)
        .await?;
    if deleted_count > 0 {
        state.r2_backup.trigger_sync();
    }
    Ok(Json(ResponseEnvelope::ok(json!({
        "deleted_count": deleted_count,
    }))))
}

async fn test_app_alert(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let alert = state.notifier.send_user_app_test_alert(&session.user_id).await;
    Ok(Json(ResponseEnvelope::ok(json!({
        "status": "ok",
        "message": "已发送本机测试提醒",
        "alert": alert,
    }))))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/notifications", get(list_notifications))
        .route("/alerts", get(list_alerts).delete(clear_alerts))
        .route("/alerts/stream", get(stream_alerts))
        .route("/alerts/read", post(mark_alerts_read))
        .route("/alerts/:id", delete(delete_alert))
        .route("/alerts/:id/ack", post(ack_alert))
        .route("/alerts/test", post(test_app_alert))
}
