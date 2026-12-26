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
    State(state): State<AppState>,
    Query(q): Query<KlineQuery>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let iv = normalize_kline_interval(q.interval.as_deref()).to_string();
    let rx = {
        let mut hub = state.kline_hub.lock().await;
        let existing = hub.get(&iv).and_then(|tx| {
            if tx.receiver_count() > 0 {
                Some(tx.subscribe())
            } else {
                None
            }
        });
        if let Some(rx) = existing {
            rx
        } else {
            let (btx, brx) = tokio::sync::broadcast::channel::<Value>(128);
            hub.insert(iv.clone(), btx.clone());

            let (mpsc_tx, mut mpsc_rx) = mpsc::channel::<Value>(64);
            spawn_binance_kline_proxy(MARTIN_SYMBOL.to_string(), iv.clone(), mpsc_tx);

            let hub_ref = state.kline_hub.clone();
            let iv_key = iv.clone();
            tokio::spawn(async move {
                let mut reaper = tokio::time::interval(Duration::from_secs(2));
                reaper.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    tokio::select! {
                        maybe_bar = mpsc_rx.recv() => {
                            let Some(bar) = maybe_bar else { break; };
                            if btx.receiver_count() == 0 {
                                break;
                            }
                            let _ = btx.send(bar);
                        }
                        _ = reaper.tick() => {
                            if btx.receiver_count() == 0 {
                                break;
                            }
                        }
                    }
                }
                let mut hub = hub_ref.lock().await;
                if let Some(cur) = hub.get(&iv_key) {
                    if cur.same_channel(&btx) {
                        hub.remove(&iv_key);
                    }
                }
            });

            brx
        }
    };

    let stream = stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(bar) => {
                    let data = serde_json::to_string(&bar).unwrap_or_else(|_| "{}".to_string());
                    return Some((Ok(Event::default().event("kline").data(data)), rx));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::debug!(
                        skipped,
                        "Martin kline SSE subscriber lagged; skipping old frames"
                    );
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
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
