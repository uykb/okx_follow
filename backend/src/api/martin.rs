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
    Extension(session): Extension<AuthSession>,
    Query(q): Query<SlotQuery>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    if !session.is_owner() {
        let row = if let Some(key) = q.key() {
            sqlx::query(
                "SELECT slot_id, symbol, config_json, paused, state, cycle_id FROM martin_slots WHERE user_id = ?1 AND (slot_id = ?2 OR UPPER(symbol) = UPPER(?2)) LIMIT 1",
            )
            .bind(&session.user_id)
            .bind(key)
            .fetch_optional(&state.pool)
            .await?
        } else {
            sqlx::query(
                "SELECT slot_id, symbol, config_json, paused, state, cycle_id FROM martin_slots WHERE user_id = ?1 ORDER BY created_at ASC LIMIT 1",
            )
            .bind(&session.user_id)
            .fetch_optional(&state.pool)
            .await?
        };
        let now_ts = chrono::Utc::now().timestamp();
        let empty_pos = json!({
            "has_position": false,
            "side": "",
            "size": 0.0,
            "entry_price": 0.0,
            "initial_entry_price": 0.0,
            "mark_price": 0.0,
            "leverage": 0,
            "unrealized_pnl": 0.0,
            "unrealized_pct": 0.0,
        });
        let empty_grid = json!({
            "placed": false,
            "max_levels": 0,
            "filled_levels": 0,
            "placed_levels": 0,
        });
        let Some(r) = row else {
            return Ok(Json(ResponseEnvelope::ok(json!({
                "slot_id": "",
                "symbol": "",
                "running": false,
                "paused": true,
                "state": "IDLE",
                "state_label": "未创建槽位",
                "cycle_id": 0,
                "balance": 0.0,
                "equity": 0.0,
                "global_pause": state.config.global_pause(),
                "position": empty_pos,
                "open_orders": [],
                "tp_order": Value::Null,
                "grid": empty_grid,
                "fills": [],
                "alerts": [],
                "config": Value::Null,
                "updated_at": now_ts,
            }))));
        };
        use sqlx::Row;
        let slot_id: String = r.get("slot_id");
        let symbol: String = r.get("symbol");
        let cfg_raw: String = r.get("config_json");
        let cfg: Value = serde_json::from_str(&cfg_raw).unwrap_or_else(|_| json!({}));
        let paused: bool = r.try_get("paused").unwrap_or(true);
        let st: String = r.try_get("state").unwrap_or_else(|_| "IDLE".to_string());
        let cycle_id: i64 = r.try_get("cycle_id").unwrap_or(0);
        return Ok(Json(ResponseEnvelope::ok(json!({
            "slot_id": slot_id,
            "symbol": symbol,
            "running": !paused,
            "paused": paused,
            "state": st,
            "state_label": st,
            "cycle_id": cycle_id,
            "balance": 0.0,
            "equity": 0.0,
            "global_pause": state.config.global_pause(),
            "position": empty_pos,
            "open_orders": [],
            "tp_order": Value::Null,
            "grid": empty_grid,
            "fills": [],
            "alerts": [],
            "config": cfg,
            "updated_at": now_ts,
        }))));
    }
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
    Extension(session): Extension<AuthSession>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    if !session.is_owner() {
        use sqlx::Row;
        let rows = sqlx::query(
            "SELECT slot_id, symbol, config_json, paused, state, cycle_id FROM martin_slots WHERE user_id = ?1 ORDER BY symbol ASC",
        )
        .bind(&session.user_id)
        .fetch_all(&state.pool)
        .await?;
        let items: Vec<Value> = rows
            .into_iter()
            .map(|r| {
                let slot_id: String = r.get("slot_id");
                let symbol: String = r.get("symbol");
                let cfg_raw: String = r.get("config_json");
                let cfg: Value = serde_json::from_str(&cfg_raw).unwrap_or_else(|_| json!({}));
                let paused: bool = r.try_get("paused").unwrap_or(true);
                let st: String = r.try_get("state").unwrap_or_else(|_| "IDLE".to_string());
                let cycle_id: i64 = r.try_get("cycle_id").unwrap_or(0);
                json!({
                    "slot_id": slot_id,
                    "symbol": symbol,
                    "paused": paused,
                    "state": st,
                    "state_label": st,
                    "has_position": false,
                    "unrealized_pnl": 0.0,
                    "cycle_id": cycle_id,
                    "config": cfg,
                })
            })
            .collect();
        return Ok(Json(ResponseEnvelope::ok(Value::Array(items))));
    }
    let slots = state.martin_manager.list_slots().await;
    Ok(Json(ResponseEnvelope::ok(
        serde_json::to_value(slots).unwrap_or_else(|_| json!([])),
    )))
}

async fn create_martin_slot(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Json(mut cfg): Json<MartinSlotConfig>,
) -> Result<(StatusCode, Json<ResponseEnvelope<Value>>), AppError> {
    if !session.is_owner() {
        let quotas = state.user_runtimes.user_effective_quotas(&session.user_id).await;
        let current_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM martin_slots WHERE user_id = ?1",
        )
        .bind(&session.user_id)
        .fetch_one(&state.pool)
        .await
        .unwrap_or(0);
        if current_count >= quotas.max_martin_slots {
            return Err(AppError::bad_request(
                42201,
                format!("已达马丁槽位上限 ({}/{})", current_count, quotas.max_martin_slots),
            ));
        }
        cfg.symbol = cfg.symbol.trim().to_uppercase();
        cfg.slot_id = format!("{}_{}", session.user_id, cfg.symbol.to_ascii_lowercase());
        cfg.validate().map_err(|e| AppError::bad_request(42200, e))?;
        let exists: Option<(String,)> = sqlx::query_as(
            "SELECT slot_id FROM martin_slots WHERE user_id = ?1 AND UPPER(symbol) = UPPER(?2) LIMIT 1",
        )
        .bind(&session.user_id)
        .bind(&cfg.symbol)
        .fetch_optional(&state.pool)
        .await?;
        if exists.is_some() {
            return Err(AppError::conflict(format!("币种 {} 已存在马丁槽位", cfg.symbol)));
        }
        let cfg_json =
            serde_json::to_string(&cfg).map_err(|e| AppError::Internal(e.to_string()))?;
        let now_str = chrono::Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            INSERT INTO martin_slots (
                slot_id, user_id, symbol, config_json, paused, state, cycle_id,
                created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, 1, 'IDLE', 0, ?5, ?5)
            "#,
        )
        .bind(&cfg.slot_id)
        .bind(&session.user_id)
        .bind(&cfg.symbol)
        .bind(&cfg_json)
        .bind(&now_str)
        .execute(&state.pool)
        .await?;
        let ip = extract_client_ip(&headers);
        record_audit_log(
            &state.pool,
            &session.username,
            &session.role,
            Some(&ip),
            "MARTIN_SLOT_CREATE",
            "martin_slot",
            Some(&cfg.slot_id),
            None,
            serde_json::to_value(&cfg).ok(),
            "SUCCESS",
        )
        .await;
        state.r2_backup.trigger_sync();
        state.emit_user_state_delta(&session.user_id, "martin", "updated", None);
        return Ok((
            StatusCode::CREATED,
            Json(ResponseEnvelope::ok(json!({
                "slot_id": cfg.slot_id,
                "symbol": cfg.symbol,
                "paused": true,
                "state": "IDLE",
                "state_label": "IDLE",
                "has_position": false,
                "unrealized_pnl": 0.0,
                "cycle_id": 0,
                "config": cfg,
            }))),
        ));
    }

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
    Json(mut cfg): Json<MartinSlotConfig>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    if !session.is_owner() {
        use sqlx::Row;
        let row = sqlx::query(
            "SELECT slot_id, symbol, paused, state, cycle_id FROM martin_slots WHERE user_id = ?1 AND slot_id = ?2 LIMIT 1",
        )
        .bind(&session.user_id)
        .bind(&slot_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::not_found(format!("Martin slot '{slot_id}' not found")))?;
        let sym: String = row.get("symbol");
        cfg.slot_id = slot_id.clone();
        cfg.symbol = sym.clone();
        cfg.validate().map_err(|e| AppError::bad_request(42200, e))?;
        let cfg_json =
            serde_json::to_string(&cfg).map_err(|e| AppError::Internal(e.to_string()))?;
        let now_str = chrono::Utc::now().to_rfc3339();
        sqlx::query(
            "UPDATE martin_slots SET config_json = ?1, updated_at = ?2 WHERE user_id = ?3 AND slot_id = ?4",
        )
        .bind(&cfg_json)
        .bind(&now_str)
        .bind(&session.user_id)
        .bind(&slot_id)
        .execute(&state.pool)
        .await?;
        let paused: bool = row.try_get("paused").unwrap_or(true);
        let st: String = row.try_get("state").unwrap_or_else(|_| "IDLE".to_string());
        let cycle_id: i64 = row.try_get("cycle_id").unwrap_or(0);
        let ip = extract_client_ip(&headers);
        record_audit_log(
            &state.pool,
            &session.username,
            &session.role,
            Some(&ip),
            "MARTIN_SLOT_UPDATE",
            "martin_slot",
            Some(&slot_id),
            None,
            serde_json::to_value(&cfg).ok(),
            "SUCCESS",
        )
        .await;
        state.r2_backup.trigger_sync();
        state.emit_user_state_delta(&session.user_id, "martin", "updated", None);
        return Ok(Json(ResponseEnvelope::ok(json!({
            "slot_id": slot_id,
            "symbol": sym,
            "paused": paused,
            "state": st,
            "state_label": st,
            "has_position": false,
            "unrealized_pnl": 0.0,
            "cycle_id": cycle_id,
            "config": cfg,
        }))));
    }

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
    if !session.is_owner() {
        let res = sqlx::query(
            "DELETE FROM martin_slots WHERE user_id = ?1 AND slot_id = ?2",
        )
        .bind(&session.user_id)
        .bind(&slot_id)
        .execute(&state.pool)
        .await?;
        if res.rows_affected() == 0 {
            return Err(AppError::not_found(format!("Martin slot '{slot_id}' not found")));
        }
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
        return Ok(Json(ResponseEnvelope::ok(json!({
            "deleted": true,
            "slot_id": slot_id,
        }))));
    }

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
    if !session.is_owner() {
        let key = q.key().unwrap_or("");
        let now_str = chrono::Utc::now().to_rfc3339();
        let res = if key.is_empty() {
            sqlx::query("UPDATE martin_slots SET paused = 1, updated_at = ?1 WHERE user_id = ?2")
                .bind(&now_str)
                .bind(&session.user_id)
                .execute(&state.pool)
                .await?
        } else {
            sqlx::query(
                "UPDATE martin_slots SET paused = 1, updated_at = ?1 WHERE user_id = ?2 AND (slot_id = ?3 OR UPPER(symbol) = UPPER(?3))",
            )
            .bind(&now_str)
            .bind(&session.user_id)
            .bind(key)
            .execute(&state.pool)
            .await?
        };
        if res.rows_affected() == 0 {
            return Err(AppError::not_found("Martin slot not found"));
        }
        state.r2_backup.trigger_sync();
        state.emit_user_state_delta(&session.user_id, "martin", "updated", None);
        return Ok(Json(ResponseEnvelope::ok(json!({ "paused": true, "slot_id": key }))));
    }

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
    if !session.is_owner() {
        let key = q.key().unwrap_or("");
        let now_str = chrono::Utc::now().to_rfc3339();
        let res = if key.is_empty() {
            sqlx::query("UPDATE martin_slots SET paused = 0, updated_at = ?1 WHERE user_id = ?2")
                .bind(&now_str)
                .bind(&session.user_id)
                .execute(&state.pool)
                .await?
        } else {
            sqlx::query(
                "UPDATE martin_slots SET paused = 0, updated_at = ?1 WHERE user_id = ?2 AND (slot_id = ?3 OR UPPER(symbol) = UPPER(?3))",
            )
            .bind(&now_str)
            .bind(&session.user_id)
            .bind(key)
            .execute(&state.pool)
            .await?
        };
        if res.rows_affected() == 0 {
            return Err(AppError::not_found("Martin slot not found"));
        }
        state.r2_backup.trigger_sync();
        state.emit_user_state_delta(&session.user_id, "martin", "updated", None);
        return Ok(Json(ResponseEnvelope::ok(json!({ "paused": false, "slot_id": key }))));
    }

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
    if !session.is_owner() {
        return Err(AppError::bad_request(
            40010,
            "成员级后台马丁执行引擎尚未独立挂载，请直接前往交易所平仓",
        ));
    }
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
