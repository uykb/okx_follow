use std::{convert::Infallible, sync::Arc, time::Duration};

use axum::{
    extract::{Extension, Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::{get, post, put},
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
    services::{
        martin::{MartinSlotConfig, MartinStrategyService},
        martin_backtest::{run_martin_backtest, MartinBacktestRequest},
    },
    AppState,
};

#[derive(Deserialize, Default)]
struct SlotQuery {
    pub slot: Option<String>,
    pub symbol: Option<String>,
}

impl SlotQuery {
    fn key(&self) -> Option<&str> {
        self.slot
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| self.symbol.as_deref().filter(|s| !s.trim().is_empty()))
    }
}

#[derive(Deserialize)]
struct KlineQuery {
    pub interval: Option<String>,
    pub limit: Option<usize>,
    pub slot: Option<String>,
    pub symbol: Option<String>,
}

impl KlineQuery {
    fn key(&self) -> Option<&str> {
        self.slot
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| self.symbol.as_deref().filter(|s| !s.trim().is_empty()))
    }
}

async fn resolve_slot(
    state: &AppState,
    key: Option<&str>,
) -> Option<Arc<MartinStrategyService>> {
    match key.map(str::trim).filter(|s| !s.is_empty()) {
        None => Some(Arc::clone(&state.martin)),
        Some(k)
            if k.eq_ignore_ascii_case("default")
                || k.eq_ignore_ascii_case(&state.martin.symbol()) =>
        {
            Some(Arc::clone(&state.martin))
        }
        Some(k) => state.martin_manager.get_slot(Some(k)).await,
    }
}

async fn get_martin_state(
    State(state): State<AppState>,
    Query(q): Query<SlotQuery>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let svc = resolve_slot(&state, q.key())
        .await
        .ok_or_else(|| AppError::not_found("Martin slot not found"))?;
    let snap = svc.snapshot().await;
    let mut val = serde_json::to_value(snap).unwrap_or_else(|_| json!({}));
    if let Some(obj) = val.as_object_mut() {
        obj.insert("global_pause".to_string(), json!(state.config.global_pause()));
    }
    Ok(Json(ResponseEnvelope::ok(val)))
}

async fn list_martin_slots(
    State(state): State<AppState>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let slots = state.martin_manager.list_slots().await;
    Ok(Json(ResponseEnvelope::ok(
        serde_json::to_value(slots).unwrap_or_else(|_| json!([])),
    )))
}

async fn create_martin_slot(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Json(cfg): Json<MartinSlotConfig>,
) -> Result<(StatusCode, Json<ResponseEnvelope<Value>>), AppError> {
    let created = state
        .martin_manager
        .create_slot(cfg)
        .await
        .map_err(|e| AppError::bad_request(42200, e))?;

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "MARTIN_SLOT_CREATE",
        "martin_slot",
        Some(&created.slot_id),
        None,
        serde_json::to_value(&created).ok(),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    state.emit_user_state_delta(&session.user_id, "martin", "updated", None);

    Ok((
        StatusCode::CREATED,
        Json(ResponseEnvelope::ok(
            serde_json::to_value(created).unwrap_or_else(|_| json!({})),
        )),
    ))
}

async fn update_martin_slot(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Path(slot_id): Path<String>,
    Json(cfg): Json<MartinSlotConfig>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let updated = state
        .martin_manager
        .update_slot_config(&slot_id, cfg)
        .await
        .map_err(|e| {
            if e.contains("not found") {
                AppError::not_found(e)
            } else {
                AppError::bad_request(42200, e)
            }
        })?;

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "MARTIN_SLOT_UPDATE",
        "martin_slot",
        Some(&updated.slot_id),
        None,
        serde_json::to_value(&updated).ok(),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    state.emit_user_state_delta(&session.user_id, "martin", "updated", None);

    Ok(Json(ResponseEnvelope::ok(
        serde_json::to_value(updated).unwrap_or_else(|_| json!({})),
    )))
}

async fn delete_martin_slot(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Path(slot_id): Path<String>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    state
        .martin_manager
        .delete_slot(&slot_id)
        .await
        .map_err(|e| {
            if e.contains("not found") {
                AppError::not_found(e)
            } else {
                AppError::bad_request(42200, e)
            }
        })?;

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "MARTIN_SLOT_DELETE",
        "martin_slot",
        Some(&slot_id),
        None,
        Some(json!({ "deleted": true })),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    state.emit_user_state_delta(&session.user_id, "martin", "updated", None);

    Ok(Json(ResponseEnvelope::ok(json!({
        "deleted": true,
        "slot_id": slot_id,
    }))))
}

async fn run_backtest_endpoint(
    State(state): State<AppState>,
    Json(req): Json<MartinBacktestRequest>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let target_slot = state
        .martin_manager
        .get_slot(req.symbol.as_deref())
        .await
        .unwrap_or_else(|| state.martin_manager.default_slot());
    let fallback_cfg = target_slot.slot_config();
    let sym = req
        .symbol
        .as_deref()
        .map(|s| s.trim().to_uppercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_cfg.symbol.clone());
    let iv = normalize_kline_interval(Some(&req.interval));
    let limit = req.limit.clamp(50, 1000);

    let bars = state
        .binance
        .get_klines(&sym, iv, limit)
        .await
        .map_err(AppError::Internal)?;

    let normalized_req = MartinBacktestRequest {
        symbol: Some(sym),
        interval: iv.to_string(),
        limit,
        ..req
    };

    let result = run_martin_backtest(&bars, &normalized_req, &fallback_cfg)
        .map_err(|e| AppError::bad_request(42200, e))?;

    Ok(Json(ResponseEnvelope::ok(
        serde_json::to_value(result).unwrap_or_else(|_| json!({})),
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
    let svc = resolve_slot(&state, q.key())
        .await
        .ok_or_else(|| AppError::not_found("Martin slot not found"))?;
    let iv = q.interval.as_deref().unwrap_or("1h");
    let lim = q.limit.unwrap_or(200).clamp(1, 1000);
    let bars = svc.get_klines(iv, lim).await.map_err(AppError::Internal)?;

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
    let symbol = resolve_slot(&state, q.key())
        .await
        .map(|s| s.symbol())
        .unwrap_or_else(|| crate::services::martin::MARTIN_SYMBOL.to_string());
    let iv = normalize_kline_interval(q.interval.as_deref()).to_string();
    let hub_key = format!("{symbol}:{iv}");
    let rx = {
        let mut hub = state.kline_hub.lock().await;
        let existing = hub.get(&hub_key).and_then(|tx| {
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
            hub.insert(hub_key.clone(), btx.clone());

            let (mpsc_tx, mut mpsc_rx) = mpsc::channel::<Value>(64);
            spawn_binance_kline_proxy_for_base(
                state.binance.ws_stream_base_url(),
                symbol,
                iv.clone(),
                mpsc_tx,
            );

            let hub_ref = state.kline_hub.clone();
            let k_key = hub_key.clone();
            let hub_shutdown = state.shutdown_token.clone();
            tokio::spawn(async move {
                let mut reaper = tokio::time::interval(Duration::from_secs(2));
                reaper.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    tokio::select! {
                        _ = hub_shutdown.cancelled() => break,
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
                if let Some(cur) = hub.get(&k_key) {
                    if cur.same_channel(&btx) {
                        hub.remove(&k_key);
                    }
                }
            });

            brx
        }
    };

    let stream_shutdown = state.shutdown_token.clone();
    let stream = stream::unfold((rx, stream_shutdown), |(mut rx, shutdown)| async move {
        loop {
            let recv_res = tokio::select! {
                _ = shutdown.cancelled() => return None,
                res = rx.recv() => res,
            };
            match recv_res {
                Ok(bar) => {
                    let data = serde_json::to_string(&bar).unwrap_or_else(|_| "{}".to_string());
                    return Some((Ok(Event::default().event("kline").data(data)), (rx, shutdown)));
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
    Query(q): Query<SlotQuery>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let svc = resolve_slot(&state, q.key())
        .await
        .ok_or_else(|| AppError::not_found("Martin slot not found"))?;
    let sid = svc.slot_id();
    svc.pause().await;
    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "MARTIN_PAUSE",
        "martin",
        Some(&sid),
        None,
        Some(json!({ "paused": true, "slot_id": sid })),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    state.emit_user_state_delta(&session.user_id, "martin", "updated", None);
    Ok(Json(ResponseEnvelope::ok(
        json!({ "paused": true, "slot_id": sid }),
    )))
}

async fn resume_martin(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Query(q): Query<SlotQuery>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let svc = resolve_slot(&state, q.key())
        .await
        .ok_or_else(|| AppError::not_found("Martin slot not found"))?;
    let sid = svc.slot_id();
    svc.resume().await;
    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "MARTIN_RESUME",
        "martin",
        Some(&sid),
        None,
        Some(json!({ "paused": false, "slot_id": sid })),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    state.emit_user_state_delta(&session.user_id, "martin", "updated", None);
    Ok(Json(ResponseEnvelope::ok(
        json!({ "paused": false, "slot_id": sid }),
    )))
}

async fn emergency_close_martin(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Query(q): Query<SlotQuery>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let svc = resolve_slot(&state, q.key())
        .await
        .ok_or_else(|| AppError::not_found("Martin slot not found"))?;
    let sid = svc.slot_id();
    let res = svc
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
        Some(&sid),
        None,
        Some(res.clone()),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    state.emit_user_state_delta(&session.user_id, "martin", "updated", None);
    Ok(Json(ResponseEnvelope::ok(res)))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/martin/state", get(get_martin_state))
        .route("/martin/slots", get(list_martin_slots).post(create_martin_slot))
        .route(
            "/martin/slots/:slot_id",
            put(update_martin_slot).delete(delete_martin_slot),
        )
        .route("/martin/backtest", post(run_backtest_endpoint))
        .route("/martin/klines", get(get_martin_klines))
        .route("/martin/kline-stream", get(stream_martin_klines))
        .route("/martin/pause", post(pause_martin))
        .route("/martin/resume", post(resume_martin))
        .route("/martin/emergency-close", post(emergency_close_martin))
}
