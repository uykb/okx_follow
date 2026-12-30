use std::{
    collections::{HashMap, HashSet},
    str::FromStr,
    sync::{Mutex, OnceLock},
};

use axum::{
    extract::{Extension, Path, Query, State},
    http::HeaderMap,
    routing::{delete, get, post},
    Json, Router,
};
use chrono::Utc;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;

use crate::{
    api::auth::{extract_client_ip, record_audit_log, AuthSession},
    config_store::{upsert_pretty_config, KEY_COPYTRADE_STRATEGY},
    db::{row_to_copy_order, row_to_copy_position, row_to_pending_order},
    error::AppError,
    models::{CopyTradePendingOrder, PageResult, ResponseEnvelope},
    services::{
        copytrade::CopyTradeService,
        rules::{CopyRuleConfig, TraderCopyRule},
    },
    AppState,
};

const LIVE_CACHE_TTL_SECS: i64 = 5;

#[derive(Clone, Debug, Default)]
pub struct LiveBinancePositionInfo {
    pub symbol: String,
    pub side: String,
    pub qty: Decimal,
    pub entry_price: Decimal,
    pub mark_price: Decimal,
    pub unrealized_pnl: Decimal,
    pub leverage: i64,
    pub notional_usd: Decimal,
    pub margin_type: String,
}

#[derive(Clone, Debug, Default)]
pub struct LiveBinanceSnapshot {
    pub synced: bool,
    pub positions: HashMap<String, LiveBinancePositionInfo>,
    pub total_realized_pnl: Option<Decimal>,
    pub unrealized_pnl: Option<Decimal>,
    pub wallet_balance: Option<Decimal>,
    pub available_balance: Option<Decimal>,
    pub margin_balance: Option<Decimal>,
}

fn parse_dec_val(v: Option<&Value>) -> Decimal {
    let Some(val) = v else {
        return Decimal::ZERO;
    };
    if let Some(s) = val.as_str() {
        Decimal::from_str(s.trim()).unwrap_or(Decimal::ZERO)
    } else if let Some(f) = val.as_f64() {
        Decimal::from_f64_retain(f).unwrap_or(Decimal::ZERO)
    } else if let Some(i) = val.as_i64() {
        Decimal::from(i)
    } else {
        Decimal::ZERO
    }
}

fn infer_okx_inst_id(binance_symbol: &str) -> String {
    if let Some(base) = binance_symbol.strip_suffix("USDT") {
        format!("{base}-USDT-SWAP")
    } else {
        binance_symbol.to_string()
    }
}

/// Reconcile `copy_trade_positions` with live Binance futures positions & account state (cached 5s).
pub async fn reconcile_with_binance(state: &AppState) -> LiveBinanceSnapshot {
    if !state.binance.has_credentials() {
        return LiveBinanceSnapshot::default();
    }

    let now_ts = Utc::now().timestamp();
    {
        let cache = state.live_binance_cache.read().await;
        if cache.1.synced && (now_ts - cache.0 < LIVE_CACHE_TTL_SECS) {
            return cache.1.clone();
        }
    }

    let _guard = state.live_binance_sync_lock.lock().await;
    let now_ts = Utc::now().timestamp();
    {
        let cache = state.live_binance_cache.read().await;
        if cache.1.synced && (now_ts - cache.0 < LIVE_CACHE_TTL_SECS) {
            return cache.1.clone();
        }
    }

    let (pos_res, acc_res, inc_res) = tokio::join!(
        state.binance.get_position_risk(None),
        state.binance.get_account_summary(),
        state.binance.get_realized_pnl_income(1000),
    );

    let Ok(pos_list) = pos_res else {
        let prev = state.live_binance_cache.read().await;
        return prev.1.clone();
    };

    let mut live_map: HashMap<String, LiveBinancePositionInfo> = HashMap::new();
    for p in pos_list {
        let amt = parse_dec_val(p.get("positionAmt"));
        if amt == Decimal::ZERO {
            continue;
        }
        let Some(sym) = p.get("symbol").and_then(|v| v.as_str()) else {
            continue;
        };
        if state.plugins.is_strategy_reserved_symbol(sym).await {
            continue;
        }
        let qty = amt.abs();
        let side = if amt < Decimal::ZERO { "short" } else { "long" }.to_string();
        let entry_price = parse_dec_val(p.get("entryPrice"));
        let mark_price = parse_dec_val(p.get("markPrice"));
        let unrealized_pnl = parse_dec_val(p.get("unRealizedProfit"));
        let leverage = p
            .get("leverage")
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse::<i64>().ok())
                    .or_else(|| v.as_i64())
            })
            .unwrap_or(20);
        let raw_notional = parse_dec_val(p.get("notional")).abs();
        let notional_usd = if raw_notional > Decimal::ZERO {
            raw_notional
        } else {
            qty * if mark_price > Decimal::ZERO { mark_price } else { entry_price }
        };
        let margin_type = p
            .get("marginType")
            .and_then(|v| v.as_str())
            .unwrap_or("cross")
            .to_string();

        live_map.insert(
            sym.to_string(),
            LiveBinancePositionInfo {
                symbol: sym.to_string(),
                side,
                qty,
                entry_price,
                mark_price,
                unrealized_pnl,
                leverage,
                notional_usd,
                margin_type,
            },
        );
    }

    // Reconcile local DB open positions against Binance live net positions (Owner only)
    let now_str = Utc::now().to_rfc3339();
    if let Ok(db_rows) = sqlx::query(
        "SELECT * FROM copy_trade_positions WHERE status = 'open' AND is_deleted = 0 AND user_id IN ('owner', 'default') ORDER BY id DESC",
    )
    .fetch_all(&state.pool)
    .await
    {
        let mut by_symbol: HashMap<String, Vec<crate::models::CopyTradePosition>> = HashMap::new();
        for row in &db_rows {
            let pos = row_to_copy_position(row);
            by_symbol
                .entry(pos.binance_symbol.clone())
                .or_default()
                .push(pos);
        }

        let mut matched_symbols: HashSet<String> = HashSet::new();
        for (sym, group) in by_symbol {
            let lock = state.symbol_locks.get(&sym).await;
            let _guard = lock.lock().await;

            if let Some(live) = live_map.get(&sym) {
                matched_symbols.insert(sym.clone());
                let qty_sum: Decimal = group.iter().map(|p| p.binance_qty).sum();
                let split_matches_live =
                    group.len() > 1 && (qty_sum - live.qty).abs() <= Decimal::from_str("0.0001").unwrap();

                if split_matches_live {
                    continue;
                }

                for (idx, pos) in group.iter().enumerate() {
                    if idx == 0 {
                        if pos.side != live.side
                            || pos.binance_qty != live.qty
                            || pos.open_price != live.entry_price
                            || pos.leverage != live.leverage
                            || pos.notional_usd != live.notional_usd
                        {
                            let _ = sqlx::query(
                                r#"
                                UPDATE copy_trade_positions
                                SET side = ?1, binance_qty = ?2, open_price = ?3,
                                    leverage = ?4, notional_usd = ?5, updated_at = ?6
                                WHERE id = ?7
                                "#,
                            )
                            .bind(&live.side)
                            .bind(live.qty.to_string())
                            .bind(live.entry_price.to_string())
                            .bind(live.leverage)
                            .bind(live.notional_usd.to_string())
                            .bind(&now_str)
                            .bind(pos.id)
                            .execute(&state.pool)
                            .await;
                        }
                    } else {
                        let _ = sqlx::query(
                            "UPDATE copy_trade_positions SET is_deleted = 1, updated_at = ?1 WHERE id = ?2",
                        )
                        .bind(&now_str)
                        .bind(pos.id)
                        .execute(&state.pool)
                        .await;
                    }
                }
            } else {
                // Re-query while holding symbol_lock so we don't clobber a row already closed with PnL.
                let still_open: Vec<crate::models::CopyTradePosition> = sqlx::query(
                    "SELECT * FROM copy_trade_positions WHERE binance_symbol = ?1 AND status = 'open' AND is_deleted = 0 AND user_id IN ('owner', 'default') ORDER BY id ASC",
                )
                .bind(&sym)
                .fetch_all(&state.pool)
                .await
                .unwrap_or_default()
                .iter()
                .map(row_to_copy_position)
                .collect();
                if !still_open.is_empty() {
                    CopyTradeService::close_flat_binance_positions_with_trades(
                        &state.pool,
                        state.binance.as_ref(),
                        &still_open,
                        &sym,
                        &now_str,
                    )
                    .await;
                }
            }
        }

        // Insert any live Binance position not yet tracked in DB
        let missing: Vec<&LiveBinancePositionInfo> = live_map
            .values()
            .filter(|live| !matched_symbols.contains(&live.symbol))
            .collect();
        if !missing.is_empty() {
            let okx_open_rows = sqlx::query(
                "SELECT trader_id, sub_pos_id, inst_id FROM trader_positions WHERE is_deleted = 0 AND sub_pos_status = 'open' ORDER BY id DESC",
            )
            .fetch_all(&state.pool)
            .await
            .unwrap_or_default();

            let aliases = state.config.snapshot().stock_token_aliases.clone();
            for live in missing {
                let matched_okx = okx_open_rows.iter().find_map(|r| {
                    let inst_id: String = r.try_get("inst_id").unwrap_or_default();
                    if CopyTradeService::convert_okx_inst_to_binance_with_aliases(&inst_id, &aliases) == live.symbol {
                        let trader_id: i64 = r.try_get("trader_id").unwrap_or(0);
                        let sub_pos_id: String = r.try_get("sub_pos_id").unwrap_or_default();
                        Some((trader_id, sub_pos_id, inst_id))
                    } else {
                        None
                    }
                });

                let (trader_id, sub_pos_id, inst_id) = matched_okx.unwrap_or_else(|| {
                    (
                        0,
                        format!("live-{}", live.symbol),
                        infer_okx_inst_id(&live.symbol),
                    )
                });

            let resolved_trader_id: Option<i64> = if trader_id > 0 {
                let exists: Option<(i64,)> = sqlx::query_as(
                    "SELECT id FROM monitored_traders WHERE id = ?1 LIMIT 1",
                )
                .bind(trader_id)
                .fetch_optional(&state.pool)
                .await
                .ok()
                .flatten();
                exists.map(|(id,)| id)
            } else {
                None
            };
            let resolved_trader_id = match resolved_trader_id {
                Some(id) => Some(id),
                None => sqlx::query_scalar::<_, i64>(
                    "SELECT id FROM monitored_traders WHERE is_deleted = 0 ORDER BY id ASC LIMIT 1",
                )
                .fetch_optional(&state.pool)
                .await
                .ok()
                .flatten(),
            };

            if let Some(valid_trader_id) = resolved_trader_id {
                if let Err(err) = sqlx::query(
                    r#"
                    INSERT INTO copy_trade_positions (
                        user_id, trader_id, sub_pos_id, inst_id, binance_symbol,
                        side, binance_qty, open_price, leverage, notional_usd,
                        status, created_at, updated_at, is_deleted
                    ) VALUES (
                        'owner', ?1, ?2, ?3, ?4,
                        ?5, ?6, ?7, ?8, ?9,
                        'open', ?10, ?10, 0
                    )
                    "#,
                )
                .bind(valid_trader_id)
                .bind(&sub_pos_id)
                .bind(&inst_id)
                .bind(&live.symbol)
                .bind(&live.side)
                .bind(live.qty.to_string())
                .bind(live.entry_price.to_string())
                .bind(live.leverage)
                .bind(live.notional_usd.to_string())
                .bind(&now_str)
                .execute(&state.pool)
                .await
                {
                    tracing::warn!(
                        symbol = %live.symbol,
                        trader_id = valid_trader_id,
                        error = %err,
                        "reconcile_with_binance failed inserting copy_trade_position"
                    );
                }
            } else {
                tracing::warn!(
                    symbol = %live.symbol,
                    "reconcile_with_binance skipped inserting unmatched live position: no monitored_traders row exists"
                );
            }
            }
        }
    }

    let (wallet_balance, unrealized_pnl, available_balance, margin_balance) = match acc_res {
        Ok(acc) => (
            Some(parse_dec_val(acc.get("totalWalletBalance"))),
            Some(parse_dec_val(acc.get("totalUnrealizedProfit"))),
            Some(parse_dec_val(acc.get("availableBalance"))),
            Some(parse_dec_val(acc.get("totalMarginBalance"))),
        ),
        Err(_) => {
            let sum_upl: Decimal = live_map.values().map(|p| p.unrealized_pnl).sum();
            (None, Some(sum_upl), None, None)
        }
    };

    let total_realized_pnl = match inc_res {
        Ok(items) => Some(
            items
                .iter()
                .map(|x| parse_dec_val(x.get("income")))
                .sum::<Decimal>(),
        ),
        Err(_) => None,
    };

    let snapshot = LiveBinanceSnapshot {
        synced: true,
        positions: live_map,
        total_realized_pnl,
        unrealized_pnl,
        wallet_balance,
        available_balance,
        margin_balance,
    };

    {
        let mut cache = state.live_binance_cache.write().await;
        *cache = (Utc::now().timestamp(), snapshot.clone());
    }
    backfill_recent_closed_missing_pnl(state).await;
    snapshot
}

async fn backfill_recent_closed_missing_pnl(state: &AppState) {
    static ATTEMPTED_PNL_BACKFILL: OnceLock<Mutex<HashSet<i64>>> = OnceLock::new();
    let rows = match sqlx::query(
        r#"
        SELECT * FROM copy_trade_positions
        WHERE user_id IN ('owner', 'default')
          AND status = 'closed'
          AND is_deleted = 0
          AND close_price IS NULL
          AND realized_pnl IS NULL
        ORDER BY id DESC
        LIMIT 5
        "#,
    )
    .fetch_all(&state.pool)
    .await
    {
        Ok(r) if !r.is_empty() => r,
        _ => return,
    };

    let now = Utc::now();
    let candidates: Vec<crate::models::CopyTradePosition> = {
        let mut attempted = ATTEMPTED_PNL_BACKFILL
            .get_or_init(|| Mutex::new(HashSet::new()))
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let mut picked = Vec::new();
        for row in &rows {
            let pos = row_to_copy_position(row);
            if (now - pos.updated_at).num_days() > 7 {
                continue;
            }
            if attempted.insert(pos.id) {
                picked.push(pos);
            }
        }
        picked
    };

    if candidates.is_empty() {
        return;
    }

    let mut by_symbol: HashMap<String, Vec<crate::models::CopyTradePosition>> = HashMap::new();
    for pos in candidates {
        by_symbol
            .entry(pos.binance_symbol.clone())
            .or_default()
            .push(pos);
    }

    let now_str = now.to_rfc3339();
    let mut updated_any = false;
    for (sym, list) in by_symbol {
        let trades = state.binance.get_user_trades(&sym, 50).await.unwrap_or_default();
        if trades.is_empty() {
            continue;
        }
        for pos in list {
            if let Some((close_px, delta_pnl, trade_closed_at)) =
                CopyTradeService::infer_closed_pnl_from_binance_trades(&pos, &trades)
            {
                let closed_at_val = trade_closed_at.as_deref().unwrap_or(&now_str);
                if let Ok(res) = sqlx::query(
                    r#"
                    UPDATE copy_trade_positions
                    SET close_price = ?1, realized_pnl = ?2,
                        closed_at = COALESCE(closed_at, ?3), updated_at = ?4
                    WHERE id = ?5 AND close_price IS NULL AND realized_pnl IS NULL
                    "#,
                )
                .bind(close_px.to_string())
                .bind(delta_pnl.to_string())
                .bind(closed_at_val)
                .bind(&now_str)
                .bind(pos.id)
                .execute(&state.pool)
                .await
                {
                    if res.rows_affected() > 0 {
                        updated_any = true;
                    }
                }
            }
        }
    }
    if updated_any {
        state.r2_backup.trigger_sync();
    }
}

#[derive(Deserialize)]
pub struct CopyPositionsQuery {
    pub status: Option<String>,
    #[serde(default = "default_page")]
    pub page: i64,
    #[serde(default = "default_page_size")]
    pub page_size: i64,
}

#[derive(Deserialize)]
pub struct CopyOrdersQuery {
    pub status: Option<String>,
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

async fn reconcile_for_user(state: &AppState, session: &AuthSession) -> LiveBinanceSnapshot {
    if session.is_owner() {
        return reconcile_with_binance(state).await;
    }
    let entry = state.user_runtimes.get_or_build_entry(&session.user_id).await;
    let Some(ref client) = entry.binance_client else {
        return LiveBinanceSnapshot::default();
    };
    let now_ts = Utc::now().timestamp();
    {
        let cache = entry.live_cache.read().await;
        if cache.1.synced && (now_ts - cache.0 < LIVE_CACHE_TTL_SECS) {
            return cache.1.clone();
        }
    }
    let _guard = entry.sync_lock.lock().await;
    let now_ts = Utc::now().timestamp();
    {
        let cache = entry.live_cache.read().await;
        if cache.1.synced && (now_ts - cache.0 < LIVE_CACHE_TTL_SECS) {
            return cache.1.clone();
        }
    }
    use crate::collectors::binance::BinanceApi;
    let (pos_res, acc_res, inc_res) = tokio::join!(
        client.get_position_risk(None),
        client.get_account_summary(),
        client.get_realized_pnl_income(1000),
    );
    let Ok(pos_list) = pos_res else {
        return entry.live_cache.read().await.1.clone();
    };
    let mut live_map: HashMap<String, LiveBinancePositionInfo> = HashMap::new();
    for p in pos_list {
        let amt = parse_dec_val(p.get("positionAmt"));
        if amt == Decimal::ZERO {
            continue;
        }
        let Some(sym) = p.get("symbol").and_then(|v| v.as_str()) else {
            continue;
        };
        let qty = amt.abs();
        let side = if amt < Decimal::ZERO { "short" } else { "long" }.to_string();
        let entry_price = parse_dec_val(p.get("entryPrice"));
        let mark_price = parse_dec_val(p.get("markPrice"));
        let unrealized_pnl = parse_dec_val(p.get("unRealizedProfit"));
        let leverage = p
            .get("leverage")
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse::<i64>().ok())
                    .or_else(|| v.as_i64())
            })
            .unwrap_or(20);
        let raw_notional = parse_dec_val(p.get("notional")).abs();
        let notional_usd = if raw_notional > Decimal::ZERO {
            raw_notional
        } else {
            qty * if mark_price > Decimal::ZERO { mark_price } else { entry_price }
        };
        let margin_type = p
            .get("marginType")
            .and_then(|v| v.as_str())
            .unwrap_or("cross")
            .to_string();
        live_map.insert(
            sym.to_string(),
            LiveBinancePositionInfo {
                symbol: sym.to_string(),
                side,
                qty,
                entry_price,
                mark_price,
                unrealized_pnl,
                leverage,
                notional_usd,
                margin_type,
            },
        );
    }
    let total_realized_pnl = inc_res.ok().map(|rows| {
        rows.iter()
            .filter_map(|r| {
                let s = r.get("income").and_then(|v| v.as_str())?;
                Decimal::from_str(s).ok()
            })
            .sum::<Decimal>()
    });
    let unrealized_pnl = Some(live_map.values().map(|p| p.unrealized_pnl).sum());
    let (wallet_balance, available_balance, margin_balance) = match acc_res {
        Ok(acct) => (
            acct.get("totalWalletBalance").map(|v| parse_dec_val(Some(v))),
            acct.get("availableBalance").map(|v| parse_dec_val(Some(v))),
            acct.get("totalMarginBalance").map(|v| parse_dec_val(Some(v))),
        ),
        Err(_) => (None, None, None),
    };
    let snap = LiveBinanceSnapshot {
        synced: true,
        positions: live_map,
        total_realized_pnl,
        unrealized_pnl,
        wallet_balance,
        available_balance,
        margin_balance,
    };
    *entry.live_cache.write().await = (now_ts, snap.clone());

    // Reconcile any member copy positions that are now flat on Binance so close_price/realized_pnl backfill cleanly.
    let open_member_rows = sqlx::query(
        "SELECT * FROM copy_trade_positions WHERE user_id = ?1 AND status = 'open' AND is_deleted = 0 ORDER BY id ASC",
    )
    .bind(&session.user_id)
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default();
    if !open_member_rows.is_empty() {
        let mut flat_by_symbol: HashMap<String, Vec<crate::models::CopyTradePosition>> =
            HashMap::new();
        for row in &open_member_rows {
            let pos = row_to_copy_position(row);
            if !snap.positions.contains_key(&pos.binance_symbol) {
                flat_by_symbol
                    .entry(pos.binance_symbol.clone())
                    .or_default()
                    .push(pos);
            }
        }
        let now_str = Utc::now().to_rfc3339();
        for (sym, flat_rows) in flat_by_symbol {
            CopyTradeService::close_flat_binance_positions_with_trades(
                &state.pool,
                client.as_ref(),
                &flat_rows,
                &sym,
                &now_str,
            )
            .await;
        }
    }

    snap
}

async fn get_copytrade_status(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let live_snap = reconcile_for_user(&state, &session).await;

    let (open_count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM copy_trade_positions WHERE status = 'open' AND is_deleted = 0 AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))",
    )
    .bind(&session.user_id)
    .fetch_one(&state.pool)
    .await?;

    let (orders_count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM copy_trade_orders WHERE is_deleted = 0 AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))",
    )
    .bind(&session.user_id)
    .fetch_one(&state.pool)
    .await?;

    let total_realized_pnl: Decimal = match live_snap.total_realized_pnl {
        Some(live_pnl) => live_pnl,
        None => {
            let pnl_rows = sqlx::query(
                "SELECT realized_pnl FROM copy_trade_positions WHERE is_deleted = 0 AND realized_pnl IS NOT NULL AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))",
            )
            .bind(&session.user_id)
            .fetch_all(&state.pool)
            .await?;
            pnl_rows
                .iter()
                .filter_map(|r| crate::db::get_opt_decimal(r, "realized_pnl"))
                .sum()
        }
    };

    let (pending_count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM copy_trade_pending_orders WHERE status IN ('PENDING', 'PARTIAL') AND is_deleted = 0 AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))",
    )
    .bind(&session.user_id)
    .fetch_one(&state.pool)
    .await?;

    let (dead_jobs_count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM outbox_jobs WHERE status = 'DEAD' AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))",
    )
    .bind(&session.user_id)
    .fetch_one(&state.pool)
    .await
    .unwrap_or((0,));

    let risk_cfg = state.risk.get_config_for(&session.user_id).await;
    let global_pause = state.config.global_pause();
    let ws_status = if session.is_owner() {
        Some(state.okx_ws.status().await)
    } else {
        None
    };

    let strat = state
        .user_runtimes
        .load_user_copytrade_strategy(&session.user_id)
        .await;
    let has_api_key = if session.is_owner() {
        let s = state.config.snapshot();
        !s.binance_api_key.is_empty() && !s.binance_secret_key.is_empty()
    } else {
        state
            .user_runtimes
            .user_has_binance_credentials(&session.user_id)
            .await
    };
    let s = state.config.snapshot();
    Ok(Json(ResponseEnvelope::ok(json!({
        "enabled": strat.enabled,
        "manual_paused": risk_cfg.manual_paused,
        "global_pause": global_pause,
        "circuit_broken": risk_cfg.circuit_broken,
        "circuit_reason": risk_cfg.circuit_reason,
        "dead_jobs_count": dead_jobs_count,
        "has_api_key": has_api_key,
        "target_trader_codes": strat.target_trader_codes,
        "margin_type": strat.margin_type,
        "notional_multiplier": strat.notional_multiplier,
        "sizing_mode": strat.sizing_mode,
        "fixed_notional_usd": strat.fixed_notional_usd,
        "copy_ratio": strat.copy_ratio,
        "max_order_notional_usd": strat.max_order_notional_usd,
        "below_min_action": strat.below_min_action,
        "leverage_mode": strat.leverage_mode,
        "fixed_leverage": strat.fixed_leverage,
        "invest_amount_usd": strat.invest_amount_usd,
        "smart_scale": strat.smart_scale,
        "max_open_age_sec": strat.max_open_age_sec,
        "max_add_multiplier": strat.max_add_multiplier,
        "avg_px_drift_warn_pct": strat.avg_px_drift_warn_pct,
        "symbol_leverage_caps": s.binance_symbol_leverage_caps,
        "copy_unfavorable_half_ratio": strat.unfavorable_half_ratio,
        "copy_limit_time_in_force": strat.limit_time_in_force,
        "copy_limit_max_wait_sec": strat.limit_max_wait_sec,
        "copy_limit_move_price_ticks": strat.limit_move_price_ticks,
        "copy_limit_expire_fallback_market": strat.limit_expire_fallback_market,
        "copy_limit_poll_interval_sec": strat.limit_poll_interval_sec,
        "open_positions_count": open_count,
        "total_orders_count": orders_count,
        "pending_orders_count": pending_count,
        "total_realized_pnl": total_realized_pnl.to_string(),
        "unrealized_pnl": live_snap.unrealized_pnl.map(|v| v.to_string()),
        "wallet_balance": live_snap.wallet_balance.map(|v| v.to_string()),
        "available_balance": live_snap.available_balance.map(|v| v.to_string()),
        "margin_balance": live_snap.margin_balance.map(|v| v.to_string()),
        "okx_ws": ws_status,
        "user_stream_connected": if session.is_owner() { state.user_stream.is_connected() } else { false },
    }))))
}

async fn list_copytrade_positions(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Query(q): Query<CopyPositionsQuery>,
) -> Result<Json<ResponseEnvelope<PageResult<Value>>>, AppError> {
    let live_snap = reconcile_for_user(&state, &session).await;

    let page = q.page.max(1);
    let page_size = q.page_size.clamp(1, 100);
    let offset = (page - 1) * page_size;

    let status_clean = q
        .status
        .as_deref()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty() && s != "all");

    let (total, rows) = match status_clean {
        Some(st) => {
            let (cnt,): (i64,) = sqlx::query_as(
                "SELECT COUNT(*) FROM copy_trade_positions WHERE is_deleted = 0 AND status = ?1 AND (user_id = ?2 OR (?2 = 'owner' AND user_id = 'default'))",
            )
            .bind(&st)
            .bind(&session.user_id)
            .fetch_one(&state.pool)
            .await?;
            let rows = sqlx::query(
                "SELECT * FROM copy_trade_positions WHERE is_deleted = 0 AND status = ?1 AND (user_id = ?2 OR (?2 = 'owner' AND user_id = 'default')) ORDER BY id DESC LIMIT ?3 OFFSET ?4",
            )
            .bind(&st)
            .bind(&session.user_id)
            .bind(page_size)
            .bind(offset)
            .fetch_all(&state.pool)
            .await?;
            (cnt, rows)
        }
        None => {
            let (cnt,): (i64,) = sqlx::query_as(
                "SELECT COUNT(*) FROM copy_trade_positions WHERE is_deleted = 0 AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))",
            )
            .bind(&session.user_id)
            .fetch_one(&state.pool)
            .await?;
            let rows = sqlx::query(
                "SELECT * FROM copy_trade_positions WHERE is_deleted = 0 AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default')) ORDER BY id DESC LIMIT ?2 OFFSET ?3",
            )
            .bind(&session.user_id)
            .bind(page_size)
            .bind(offset)
            .fetch_all(&state.pool)
            .await?;
            (cnt, rows)
        }
    };

    let trader_meta: HashMap<i64, (Option<i64>, String, String)> = sqlx::query(
        "SELECT id, slot_no, nick_name, exchange FROM monitored_traders",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|r| {
        let id: i64 = r.get("id");
        let slot_no: Option<i64> = r.try_get("slot_no").ok().flatten();
        let nick: String = r.try_get("nick_name").unwrap_or_default();
        let ex: String = r.try_get("exchange").unwrap_or_default();
        (id, (slot_no, nick, ex))
    })
    .collect();

    let items: Vec<Value> = rows
        .iter()
        .map(|row| {
            let p = row_to_copy_position(row);
            let live = if p.status == "open" {
                live_snap.positions.get(&p.binance_symbol)
            } else {
                None
            };
            let mut val = serde_json::to_value(&p).unwrap_or_else(|_| json!({}));
            if let Some(obj) = val.as_object_mut() {
                obj.insert(
                    "mark_price".to_string(),
                    live.map(|l| json!(l.mark_price.to_string())).unwrap_or(Value::Null),
                );
                obj.insert(
                    "unrealized_pnl".to_string(),
                    live.map(|l| json!(l.unrealized_pnl.to_string()))
                        .unwrap_or(Value::Null),
                );
                obj.insert(
                    "margin_type".to_string(),
                    live.map(|l| json!(l.margin_type)).unwrap_or(Value::Null),
                );
                if let Some((slot_no, nick, ex)) = trader_meta.get(&p.trader_id) {
                    obj.insert("trader_slot_no".to_string(), json!(slot_no));
                    obj.insert("trader_nick_name".to_string(), json!(nick));
                    obj.insert("trader_exchange".to_string(), json!(ex));
                }
            }
            val
        })
        .collect();

    Ok(Json(ResponseEnvelope::ok(PageResult {
        total,
        page,
        page_size,
        items,
    })))
}

async fn list_copytrade_orders(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Query(q): Query<CopyOrdersQuery>,
) -> Result<Json<ResponseEnvelope<PageResult<Value>>>, AppError> {
    let page = q.page.max(1);
    let page_size = q.page_size.clamp(1, 100);
    let offset = (page - 1) * page_size;

    let status_clean = q
        .status
        .as_deref()
        .map(|s| s.trim().to_uppercase())
        .filter(|s| !s.is_empty() && s != "ALL");

    let (total, rows) = match status_clean {
        Some(st) => {
            let (cnt,): (i64,) = sqlx::query_as(
                "SELECT COUNT(*) FROM copy_trade_orders WHERE is_deleted = 0 AND status = ?1 AND (user_id = ?2 OR (?2 = 'owner' AND user_id = 'default'))",
            )
            .bind(&st)
            .bind(&session.user_id)
            .fetch_one(&state.pool)
            .await?;
            let rows = sqlx::query(
                "SELECT * FROM copy_trade_orders WHERE is_deleted = 0 AND status = ?1 AND (user_id = ?2 OR (?2 = 'owner' AND user_id = 'default')) ORDER BY id DESC LIMIT ?3 OFFSET ?4",
            )
            .bind(&st)
            .bind(&session.user_id)
            .bind(page_size)
            .bind(offset)
            .fetch_all(&state.pool)
            .await?;
            (cnt, rows)
        }
        None => {
            let (cnt,): (i64,) = sqlx::query_as(
                "SELECT COUNT(*) FROM copy_trade_orders WHERE is_deleted = 0 AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))",
            )
            .bind(&session.user_id)
            .fetch_one(&state.pool)
            .await?;
            let rows = sqlx::query(
                "SELECT * FROM copy_trade_orders WHERE is_deleted = 0 AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default')) ORDER BY id DESC LIMIT ?2 OFFSET ?3",
            )
            .bind(&session.user_id)
            .bind(page_size)
            .bind(offset)
            .fetch_all(&state.pool)
            .await?;
            (cnt, rows)
        }
    };

    let trader_meta: HashMap<i64, (Option<i64>, String, String)> = sqlx::query(
        "SELECT id, slot_no, nick_name, exchange FROM monitored_traders",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|r| {
        let id: i64 = r.get("id");
        let slot_no: Option<i64> = r.try_get("slot_no").ok().flatten();
        let nick: String = r.try_get("nick_name").unwrap_or_default();
        let ex: String = r.try_get("exchange").unwrap_or_default();
        (id, (slot_no, nick, ex))
    })
    .collect();

    let items: Vec<Value> = rows
        .iter()
        .map(|row| {
            let o = row_to_copy_order(row);
            let mut val = serde_json::to_value(&o).unwrap_or_else(|_| json!({}));
            if let Some(obj) = val.as_object_mut() {
                if let Some((slot_no, nick, ex)) = trader_meta.get(&o.trader_id) {
                    obj.insert("trader_slot_no".to_string(), json!(slot_no));
                    obj.insert("trader_nick_name".to_string(), json!(nick));
                    obj.insert("trader_exchange".to_string(), json!(ex));
                }
            }
            val
        })
        .collect();
    Ok(Json(ResponseEnvelope::ok(PageResult {
        total,
        page,
        page_size,
        items,
    })))
}

async fn list_copytrade_pending_orders(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Query(q): Query<CopyOrdersQuery>,
) -> Result<Json<ResponseEnvelope<PageResult<CopyTradePendingOrder>>>, AppError> {
    let page = q.page.max(1);
    let page_size = q.page_size.clamp(1, 100);
    let offset = (page - 1) * page_size;

    let status_clean = q
        .status
        .as_deref()
        .map(|s| s.trim().to_uppercase())
        .filter(|s| !s.is_empty() && s != "ALL");

    let (total, rows) = match status_clean.as_deref() {
        Some("ACTIVE") => {
            let (cnt,): (i64,) = sqlx::query_as(
                "SELECT COUNT(*) FROM copy_trade_pending_orders WHERE is_deleted = 0 AND status IN ('PENDING', 'PARTIAL') AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))",
            )
            .bind(&session.user_id)
            .fetch_one(&state.pool)
            .await?;
            let rows = sqlx::query(
                "SELECT * FROM copy_trade_pending_orders WHERE is_deleted = 0 AND status IN ('PENDING', 'PARTIAL') AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default')) ORDER BY id DESC LIMIT ?2 OFFSET ?3",
            )
            .bind(&session.user_id)
            .bind(page_size)
            .bind(offset)
            .fetch_all(&state.pool)
            .await?;
            (cnt, rows)
        }
        Some(st) => {
            let (cnt,): (i64,) = sqlx::query_as(
                "SELECT COUNT(*) FROM copy_trade_pending_orders WHERE is_deleted = 0 AND status = ?1 AND (user_id = ?2 OR (?2 = 'owner' AND user_id = 'default'))",
            )
            .bind(st)
            .bind(&session.user_id)
            .fetch_one(&state.pool)
            .await?;
            let rows = sqlx::query(
                "SELECT * FROM copy_trade_pending_orders WHERE is_deleted = 0 AND status = ?1 AND (user_id = ?2 OR (?2 = 'owner' AND user_id = 'default')) ORDER BY id DESC LIMIT ?3 OFFSET ?4",
            )
            .bind(st)
            .bind(&session.user_id)
            .bind(page_size)
            .bind(offset)
            .fetch_all(&state.pool)
            .await?;
            (cnt, rows)
        }
        None => {
            let (cnt,): (i64,) = sqlx::query_as(
                "SELECT COUNT(*) FROM copy_trade_pending_orders WHERE is_deleted = 0 AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))",
            )
            .bind(&session.user_id)
            .fetch_one(&state.pool)
            .await?;
            let rows = sqlx::query(
                "SELECT * FROM copy_trade_pending_orders WHERE is_deleted = 0 AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default')) ORDER BY id DESC LIMIT ?2 OFFSET ?3",
            )
            .bind(&session.user_id)
            .bind(page_size)
            .bind(offset)
            .fetch_all(&state.pool)
            .await?;
            (cnt, rows)
        }
    };

    let items = rows.iter().map(row_to_pending_order).collect();
    Ok(Json(ResponseEnvelope::ok(PageResult {
        total,
        page,
        page_size,
        items,
    })))
}

async fn get_risk_status(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let cfg = state.risk.get_config_for(&session.user_id).await;
    let (_, total_exposure_usd, today_realized_loss_usd) = state
        .risk
        .get_exposure_snapshot_for(&session.user_id, "")
        .await;
    Ok(Json(ResponseEnvelope::ok(json!({
        "manual_paused": cfg.manual_paused,
        "global_pause": state.config.global_pause(),
        "circuit_broken": cfg.circuit_broken,
        "circuit_reason": cfg.circuit_reason,
        "circuit_broken_at": cfg.circuit_broken_at,
        "max_consecutive_failures": cfg.max_consecutive_failures,
        "consecutive_failures": cfg.consecutive_failures,
        "total_exposure_usd": total_exposure_usd.to_string(),
        "today_realized_loss_usd": today_realized_loss_usd.to_string(),
        "active_guards": state.risk.enabled_guard_ids_for(&session.user_id).await,
    }))))
}

async fn pause_copytrade(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let cfg = state
        .risk
        .set_manual_paused_for(&session.user_id, true)
        .await
        .map_err(AppError::Internal)?;
    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "PAUSE_COPY",
        "risk",
        Some(&session.user_id),
        None,
        Some(json!({ "manual_paused": true })),
        "SUCCESS",
    )
    .await;
    state
        .notifier
        .publish_user_app_alert(
            &session.user_id,
            "risk",
            "warning",
            "已人工暂停跟单",
            "仅拦截新开/加仓，平仓不受影响",
        )
        .await;
    state.r2_backup.trigger_sync();
    state.emit_user_state_delta(&session.user_id, "copytrade", "updated", None);
    Ok(Json(ResponseEnvelope::ok(json!({ "manual_paused": cfg.manual_paused }))))
}

async fn resume_copytrade(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let cfg = state
        .risk
        .set_manual_paused_for(&session.user_id, false)
        .await
        .map_err(AppError::Internal)?;
    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "RESUME_COPY",
        "risk",
        Some(&session.user_id),
        None,
        Some(json!({ "manual_paused": false })),
        "SUCCESS",
    )
    .await;
    state
        .notifier
        .publish_user_app_alert(
            &session.user_id,
            "risk",
            "info",
            "已恢复跟单",
            &format!("操作人: {}", session.username),
        )
        .await;
    state.r2_backup.trigger_sync();
    state.emit_user_state_delta(&session.user_id, "copytrade", "updated", None);
    Ok(Json(ResponseEnvelope::ok(json!({ "manual_paused": cfg.manual_paused }))))
}

async fn reset_risk_circuit(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let cfg = state
        .risk
        .reset_circuit_for(&session.user_id)
        .await
        .map_err(AppError::Internal)?;
    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "CIRCUIT_RESET",
        "risk",
        Some(&session.user_id),
        None,
        Some(json!({ "circuit_broken": false })),
        "SUCCESS",
    )
    .await;
    state
        .notifier
        .publish_user_app_alert(
            &session.user_id,
            "risk",
            "info",
            "已解除自动熔断",
            &format!("操作人: {}", session.username),
        )
        .await;
    state.r2_backup.trigger_sync();
    state.emit_user_state_delta(&session.user_id, "copytrade", "updated", None);
    Ok(Json(ResponseEnvelope::ok(json!({ "circuit_broken": cfg.circuit_broken }))))
}

#[derive(Deserialize, Default)]
struct EmergencyClosePayload {
    pub symbol: Option<String>,
}

async fn emergency_close_positions(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    payload: Option<Json<EmergencyClosePayload>>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let sym = payload.and_then(|p| p.0.symbol);
    let result = if session.is_owner() {
        let res = state
            .copytrade
            .emergency_close(sym.as_deref(), &session.username)
            .await
            .map_err(AppError::Internal)?;
        let mut cache = state.live_binance_cache.write().await;
        *cache = (0, LiveBinanceSnapshot::default());
        res
    } else {
        let member_ct = state
            .user_runtimes
            .get_or_build_copytrade(&session.user_id)
            .await
            .ok_or_else(|| AppError::bad_request(40010, "请先配置交易所 API 凭证"))?;
        let res = member_ct
            .emergency_close(sym.as_deref(), &session.username)
            .await
            .map_err(AppError::Internal)?;
        let entry = state.user_runtimes.get_or_build_entry(&session.user_id).await;
        *entry.live_cache.write().await = (0, LiveBinanceSnapshot::default());
        res
    };

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "EMERGENCY_CLOSE",
        "copytrade",
        sym.as_deref(),
        None,
        Some(result.clone()),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    state.emit_user_state_delta(&session.user_id, "copytrade", "updated", None);

    Ok(Json(ResponseEnvelope::ok(result)))
}

async fn list_dead_outbox_jobs(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
) -> Result<Json<ResponseEnvelope<Vec<Value>>>, AppError> {
    let rows = sqlx::query(
        r#"
        SELECT id, job_key, job_type, payload, attempts, max_attempts, last_error, updated_at
        FROM outbox_jobs
        WHERE status = 'DEAD'
          AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))
        ORDER BY id DESC LIMIT 50
        "#,
    )
    .bind(&session.user_id)
    .fetch_all(&state.pool)
    .await?;

    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get::<i64, _>("id"),
                "job_key": r.get::<String, _>("job_key"),
                "job_type": r.get::<String, _>("job_type"),
                "payload": r.get::<String, _>("payload"),
                "attempts": r.get::<i64, _>("attempts"),
                "max_attempts": r.get::<i64, _>("max_attempts"),
                "last_error": r.try_get::<Option<String>, _>("last_error").ok().flatten(),
                "updated_at": r.get::<String, _>("updated_at"),
            })
        })
        .collect();

    Ok(Json(ResponseEnvelope::ok(items)))
}

async fn retry_dead_outbox_job(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let now_str = Utc::now().to_rfc3339();
    let res = sqlx::query(
        r#"
        UPDATE outbox_jobs
        SET status = 'PENDING', attempts = 0, last_error = NULL,
            next_run_at = ?1, updated_at = ?1
        WHERE id = ?2 AND status = 'DEAD'
          AND (user_id = ?3 OR (?3 = 'owner' AND user_id = 'default'))
        "#,
    )
    .bind(&now_str)
    .bind(id)
    .bind(&session.user_id)
    .execute(&state.pool)
    .await?;

    if res.rows_affected() == 0 {
        return Err(AppError::not_found(format!("未找到 ID={id} 的 DEAD 任务")));
    }

    let ip = extract_client_ip(&headers);
    let id_str = id.to_string();
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "OUTBOX_RETRY",
        "outbox",
        Some(&id_str),
        Some(json!({ "status": "DEAD" })),
        Some(json!({ "status": "PENDING", "attempts": 0 })),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    state.emit_user_state_delta(&session.user_id, "copytrade", "updated", None);

    Ok(Json(ResponseEnvelope::ok(json!({
        "retried": true,
        "id": id,
    }))))
}

async fn dismiss_dead_outbox_job(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let res = sqlx::query(
        r#"
        DELETE FROM outbox_jobs
        WHERE id = ?1 AND status = 'DEAD'
          AND (user_id = ?2 OR (?2 = 'owner' AND user_id = 'default'))
        "#,
    )
    .bind(id)
    .bind(&session.user_id)
    .execute(&state.pool)
    .await?;

    if res.rows_affected() == 0 {
        return Err(AppError::not_found(format!("未找到 ID={id} 的 DEAD 任务")));
    }

    let ip = extract_client_ip(&headers);
    let id_str = id.to_string();
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "OUTBOX_DISMISS",
        "outbox",
        Some(&id_str),
        Some(json!({ "status": "DEAD" })),
        None,
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    state.emit_user_state_delta(&session.user_id, "copytrade", "updated", None);

    Ok(Json(ResponseEnvelope::ok(json!({
        "dismissed": true,
        "id": id,
    }))))
}

#[derive(Debug, Deserialize)]
struct CopyRuleUpdateDTO {
    pub direction_filter: Option<String>,
    pub symbol_whitelist: Option<Vec<String>>,
    pub symbol_blacklist: Option<Vec<String>>,
}

async fn get_copy_rules(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let cfg = state.rules.get_config_for(&session.user_id).await;
    Ok(Json(ResponseEnvelope::ok(json!({
        "direction_filter": cfg.direction_filter,
        "symbol_whitelist": cfg.symbol_whitelist,
        "symbol_blacklist": cfg.symbol_blacklist,
    }))))
}

async fn update_copy_rules(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Json(payload): Json<CopyRuleUpdateDTO>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let prev = state.rules.get_config_for(&session.user_id).await;
    let before = serde_json::to_value(&prev).ok();

    let next_cfg = CopyRuleConfig {
        direction_filter: payload
            .direction_filter
            .unwrap_or_else(|| prev.direction_filter.clone()),
        symbol_whitelist: payload
            .symbol_whitelist
            .unwrap_or_else(|| prev.symbol_whitelist.clone()),
        symbol_blacklist: payload
            .symbol_blacklist
            .unwrap_or_else(|| prev.symbol_blacklist.clone()),
    };

    let updated = state
        .rules
        .update_config_for(&session.user_id, next_cfg)
        .await
        .map_err(|e| AppError::bad_request(42200, e))?;
    let after = serde_json::to_value(&updated).ok();

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "RULE_UPDATE",
        "copy_rules",
        Some(&session.user_id),
        before,
        after,
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    state.emit_user_state_delta(&session.user_id, "copytrade", "updated", None);

    Ok(Json(ResponseEnvelope::ok(json!({
        "direction_filter": updated.direction_filter,
        "symbol_whitelist": updated.symbol_whitelist,
        "symbol_blacklist": updated.symbol_blacklist,
    }))))
}

async fn list_trader_copy_rules(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
) -> Result<Json<ResponseEnvelope<Vec<TraderCopyRule>>>, AppError> {
    Ok(Json(ResponseEnvelope::ok(
        state.rules.list_trader_rules_for(&session.user_id).await,
    )))
}

async fn upsert_trader_copy_rule(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Path(trader_id): Path<i64>,
    Json(mut payload): Json<TraderCopyRule>,
) -> Result<Json<ResponseEnvelope<TraderCopyRule>>, AppError> {
    let exists: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM monitored_traders WHERE id = ?1 AND is_deleted = 0 LIMIT 1",
    )
    .bind(trader_id)
    .fetch_optional(&state.pool)
    .await?;
    if exists.is_none() {
        return Err(AppError::not_found(format!("Trader #{trader_id} not found")));
    }
    if !session.is_owner() {
        let sub_exists: Option<(i64,)> = sqlx::query_as(
            "SELECT id FROM trader_subscriptions WHERE user_id = ?1 AND trader_id = ?2 LIMIT 1",
        )
        .bind(&session.user_id)
        .bind(trader_id)
        .fetch_optional(&state.pool)
        .await?;
        if sub_exists.is_none() {
            return Err(AppError::not_found(format!("Trader #{trader_id} not found")));
        }
    }

    payload.trader_id = trader_id;
    let updated = state
        .rules
        .upsert_trader_rule_for(&session.user_id, payload)
        .await
        .map_err(|e| AppError::bad_request(42200, e))?;

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "TRADER_RULE_UPDATE",
        "trader_copy_rules",
        Some(&trader_id.to_string()),
        None,
        serde_json::to_value(&updated).ok(),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    state.emit_user_state_delta(&session.user_id, "copytrade", "updated", None);

    Ok(Json(ResponseEnvelope::ok(updated)))
}

async fn delete_trader_copy_rule(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Path(trader_id): Path<i64>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let deleted = state
        .rules
        .delete_trader_rule_for(&session.user_id, trader_id)
        .await
        .map_err(AppError::Internal)?;

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "TRADER_RULE_DELETE",
        "trader_copy_rules",
        Some(&trader_id.to_string()),
        None,
        Some(json!({ "deleted": deleted })),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    state.emit_user_state_delta(&session.user_id, "copytrade", "updated", None);

    Ok(Json(ResponseEnvelope::ok(json!({
        "deleted": deleted,
        "trader_id": trader_id,
    }))))
}

#[derive(Debug, Deserialize)]
struct ToggleCopyTargetDTO {
    pub enabled: bool,
    #[serde(default)]
    pub auto_enable_engine: Option<bool>,
}

async fn toggle_copytrade_target(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Path(trader_id): Path<i64>,
    Json(payload): Json<ToggleCopyTargetDTO>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let row = sqlx::query(
        "SELECT id, unique_code, nick_name, exchange FROM monitored_traders WHERE id = ?1 AND is_deleted = 0 LIMIT 1",
    )
    .bind(trader_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found(format!("Trader #{trader_id} not found")))?;

    if !session.is_owner() {
        let sub_exists: Option<(i64,)> = sqlx::query_as(
            "SELECT id FROM trader_subscriptions WHERE user_id = ?1 AND trader_id = ?2 LIMIT 1",
        )
        .bind(&session.user_id)
        .bind(trader_id)
        .fetch_optional(&state.pool)
        .await?;
        if sub_exists.is_none() {
            return Err(AppError::not_found(format!("Trader #{trader_id} not found")));
        }
    }

    let unique_code: String = row.get("unique_code");
    let nick_name: String = row.try_get("nick_name").unwrap_or_default();
    let exchange: String = row.try_get("exchange").unwrap_or_default();
    let now_str = Utc::now().to_rfc3339();

    sqlx::query(
        "UPDATE trader_subscriptions SET copy_enabled = ?1, updated_at = ?2 WHERE user_id = ?3 AND trader_id = ?4",
    )
    .bind(i64::from(payload.enabled))
    .bind(&now_str)
    .bind(&session.user_id)
    .bind(trader_id)
    .execute(&state.pool)
    .await?;

    let mut st = state
        .user_runtimes
        .load_user_copytrade_strategy(&session.user_id)
        .await;
    st.target_trader_codes
        .retain(|c| !c.trim().eq_ignore_ascii_case(unique_code.trim()));
    if payload.enabled {
        st.target_trader_codes.push(unique_code.trim().to_string());
        if payload.auto_enable_engine == Some(true) {
            st.enabled = true;
        }
    }
    let norm = st.normalized();
    let raw_json =
        serde_json::to_string_pretty(&norm).map_err(|e| AppError::Internal(e.to_string()))?;
    sqlx::query(
        r#"
        INSERT INTO user_configs (user_id, key, value_json, is_encrypted, version, updated_at)
        VALUES (?1, ?2, ?3, 0, 1, ?4)
        ON CONFLICT(user_id, key) DO UPDATE SET
            value_json = excluded.value_json,
            version = user_configs.version + 1,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(&session.user_id)
    .bind(KEY_COPYTRADE_STRATEGY)
    .bind(&raw_json)
    .bind(&now_str)
    .execute(&state.pool)
    .await?;

    if session.is_owner() {
        upsert_pretty_config(
            &state.pool,
            KEY_COPYTRADE_STRATEGY,
            &norm,
            false,
            &session.username,
        )
        .await?;
        state
            .config
            .reload_from_db(&state.pool)
            .await
            .map_err(AppError::Internal)?;
    } else {
        state.user_runtimes.invalidate_user(&session.user_id).await;
    }

    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "COPYTRADE_TARGET_UPDATE",
        "copytrade_target",
        Some(&trader_id.to_string()),
        None,
        Some(json!({
            "unique_code": unique_code,
            "nick_name": nick_name,
            "exchange": exchange,
            "enabled": payload.enabled,
            "copytrade_enabled": norm.enabled,
        })),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();
    state.emit_user_state_delta(&session.user_id, "copytrade", "updated", None);
    state.emit_user_state_delta(&session.user_id, "traders", "updated", None);

    Ok(Json(ResponseEnvelope::ok(json!({
        "trader_id": trader_id,
        "unique_code": unique_code,
        "enabled": payload.enabled,
        "copytrade_enabled": norm.enabled,
        "target_trader_codes": norm.target_trader_codes,
    }))))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/copytrade/status", get(get_copytrade_status))
        .route("/copytrade/positions", get(list_copytrade_positions))
        .route("/copytrade/orders", get(list_copytrade_orders))
        .route("/copytrade/pending-orders", get(list_copytrade_pending_orders))
        .route("/copytrade/risk", get(get_risk_status))
        .route("/copytrade/risk/pause", post(pause_copytrade))
        .route("/copytrade/risk/resume", post(resume_copytrade))
        .route("/copytrade/risk/reset-circuit", post(reset_risk_circuit))
        .route("/copytrade/emergency-close", post(emergency_close_positions))
        .route("/copytrade/jobs/dead", get(list_dead_outbox_jobs))
        .route("/copytrade/jobs/:id/retry", post(retry_dead_outbox_job))
        .route("/copytrade/jobs/:id", delete(dismiss_dead_outbox_job))
        .route("/copytrade/rules", get(get_copy_rules).put(update_copy_rules))
        .route("/copytrade/targets/:trader_id", axum::routing::put(toggle_copytrade_target))
        .route("/copytrade/trader-rules", get(list_trader_copy_rules))
        .route(
            "/copytrade/trader-rules/:trader_id",
            axum::routing::put(upsert_trader_copy_rule).delete(delete_trader_copy_rule),
        )
}
