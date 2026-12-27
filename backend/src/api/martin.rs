use std::{convert::Infallible, time::Duration};

use axum::{
    extract::{Extension, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::{get, post},
    Json, Router,
};
use futures::stream::{self, Stream};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;

use crate::{
    api::auth::{extract_client_ip, record_audit_log, AuthSession},
    collectors::binance_ws::{normalize_kline_interval, spawn_binance_kline_proxy_for_base},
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

fn normalize_etag_tag(raw: &str) -> &str {
    let trimmed = raw.trim();
    let no_weak = trimmed.strip_prefix("W/").unwrap_or(trimmed).trim();
    no_weak
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(no_weak)
}

fn if_none_match_matches(headers: &HeaderMap, current_etag: &str) -> bool {
    let target = normalize_etag_tag(current_etag);
    for value in headers.get_all(header::IF_NONE_MATCH) {
        let Ok(raw) = value.to_str() else {
            continue;
        };
        for candidate in raw.split(',') {
            let trimmed = candidate.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed == "*" || normalize_etag_tag(trimmed) == target {
                return true;
            }
        }
    }
    false
}

async fn get_martin_klines(
    State(state): State<AppState>,
    Query(q): Query<KlineQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let iv = q.interval.as_deref().unwrap_or("1h");
    let lim = q.limit.unwrap_or(200).clamp(1, 1000);
    let bars = state
        .martin
        .get_klines(iv, lim)
        .await
        .map_err(AppError::Internal)?;

    let payload_bytes = serde_json::to_vec(&bars)
        .map_err(|e| AppError::Internal(format!("serialize klines failed: {e}")))?;
    let mut hasher = Sha256::new();
    hasher.update(&payload_bytes);
    let digest_hex = hex::encode(hasher.finalize());
    let etag = format!("W/\"{}\"", &digest_hex[..16]);
    let etag_val = HeaderValue::from_str(&etag)
        .map_err(|e| AppError::Internal(format!("invalid etag header: {e}")))?;
    let cache_control = HeaderValue::from_static("private, max-age=2");

    if if_none_match_matches(&headers, &etag) {
        return Ok((
            StatusCode::NOT_MODIFIED,
            [
                (header::ETAG, etag_val),
                (header::CACHE_CONTROL, cache_control),
            ],
        )
            .into_response());
    }

    Ok((
        StatusCode::OK,
        [
            (header::ETAG, etag_val),
            (header::CACHE_CONTROL, cache_control),
        ],
        Json(ResponseEnvelope::ok(bars)),
    )
        .into_response())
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
            spawn_binance_kline_proxy_for_base(
                state.binance.ws_stream_base_url(),
                MARTIN_SYMBOL.to_string(),
                iv.clone(),
                mpsc_tx,
            );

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
