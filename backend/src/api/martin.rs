use std::{convert::Infallible, time::Duration};

use axum::{
    extract::{Extension, Query, State},
    http::HeaderMap,
    response::sse::{Event, KeepAlive, Sse},
    routing::{get, post},
    Json, Router,
};
use futures::stream::{self, Stream};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::{
    api::auth::{extract_client_ip, record_audit_log, AuthSession},
    collectors::binance_ws::{normalize_kline_interval, spawn_binance_kline_proxy},
    error::AppError,
    models::ResponseEnvelope,
    services::martin::MARTIN_SYMBOL,
    AppState,
};

#[derive(Deserialize)]
struct KlineQuery {
    pub interval: Option<String>,
    pub limit: Option<usize>,
}

async fn get_martin_state(
    State(state): State<AppState>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let snap = state.martin.snapshot().await;
    Ok(Json(ResponseEnvelope::ok(
        serde_json::to_value(snap).unwrap_or_else(|_| json!({})),
    )))
}

async fn get_martin_klines(
    State(state): State<AppState>,
    Query(q): Query<KlineQuery>,
) -> Result<Json<ResponseEnvelope<Vec<Value>>>, AppError> {
    let iv = q.interval.as_deref().unwrap_or("1h");
    let lim = q.limit.unwrap_or(200).clamp(1, 1000);
    let bars = state
        .martin
        .get_klines(iv, lim)
        .await
        .map_err(AppError::Internal)?;
    Ok(Json(ResponseEnvelope::ok(bars)))
}

async fn stream_martin_klines(
    Query(q): Query<KlineQuery>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let iv = normalize_kline_interval(q.interval.as_deref());
    let (tx, rx) = mpsc::channel::<Value>(64);
    spawn_binance_kline_proxy(MARTIN_SYMBOL.to_string(), iv.to_string(), tx);

    let stream = stream::unfold(rx, |mut rx| async move {
        let bar = rx.recv().await?;
        let data = serde_json::to_string(&bar).unwrap_or_else(|_| "{}".to_string());
        Some((Ok(Event::default().event("kline").data(data)), rx))
    });

    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("ping"),
    )
}

async fn pause_martin(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    state.martin.pause().await;
    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "MARTIN_PAUSE",
        "martin",
        Some("1"),
        None,
        Some(json!({ "paused": true })),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    Ok(Json(ResponseEnvelope::ok(json!({ "paused": true }))))
}

async fn resume_martin(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    state.martin.resume().await;
    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "MARTIN_RESUME",
        "martin",
        Some("1"),
        None,
        Some(json!({ "paused": false })),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    Ok(Json(ResponseEnvelope::ok(json!({ "paused": false }))))
}

async fn emergency_close_martin(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let res = state
        .martin
        .emergency_close(&session.username)
        .await
        .map_err(AppError::Internal)?;
    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "MARTIN_EMERGENCY_CLOSE",
        "martin",
        Some("1"),
        None,
        Some(res.clone()),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    Ok(Json(ResponseEnvelope::ok(res)))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/martin/state", get(get_martin_state))
        .route("/martin/klines", get(get_martin_klines))
        .route("/martin/kline-stream", get(stream_martin_klines))
        .route("/martin/pause", post(pause_martin))
        .route("/martin/resume", post(resume_martin))
        .route("/martin/emergency-close", post(emergency_close_martin))
}
