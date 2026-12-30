use std::{
    collections::HashSet,
    str::FromStr,
    sync::{Arc, OnceLock, Weak},
    time::Duration,
};

use chrono::Utc;
use rust_decimal::Decimal;
use serde_json::{json, Value};
use sqlx::SqlitePool;
use tokio::time::{interval, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use crate::{
    collectors::{
        binance::{calculate_order_quantity, format_quantity, BinanceApi},
        binance_ws::{BinanceUserStreamHub, UserOrderUpdate},
    },
    config::Settings,
    config_store::{ConfigStore, OWNER_USER_ID},
    db::{row_to_copy_position, row_to_pending_order},
    models::CopyTradePendingOrder,
    services::{
        locks::SymbolLockRegistry,
        notifier::{
            infer_severity_and_category, split_title_and_body, strip_html_tags, NotifierBackend,
            StateDeltaEvent,
        },
        outbox::OutboxWorker,
        user_runtime::UserRuntimeManager,
    },
};

fn normalize_uid(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "default" {
        OWNER_USER_ID
    } else {
        trimmed
    }
}

pub struct PendingOrderService {
    pool: SqlitePool,
    config: Arc<ConfigStore>,
    binance: Arc<dyn BinanceApi>,
    notifier: Arc<dyn NotifierBackend>,
    symbol_locks: Arc<SymbolLockRegistry>,
    outbox: Arc<OutboxWorker>,
    user_stream: Option<Arc<BinanceUserStreamHub>>,
    state_delta_tx: Option<tokio::sync::broadcast::Sender<StateDeltaEvent>>,
    user_runtimes: Arc<OnceLock<Weak<UserRuntimeManager>>>,
}

impl PendingOrderService {
    pub fn new(
        pool: SqlitePool,
        settings: Settings,
        binance: Arc<dyn BinanceApi>,
        notifier: Arc<dyn NotifierBackend>,
        symbol_locks: Arc<SymbolLockRegistry>,
        outbox: Arc<OutboxWorker>,
    ) -> Self {
        Self::with_config(
            pool,
            Arc::new(ConfigStore::from_settings(settings)),
            binance,
            notifier,
            symbol_locks,
            outbox,
        )
    }

    pub fn with_config(
        pool: SqlitePool,
        config: Arc<ConfigStore>,
        binance: Arc<dyn BinanceApi>,
        notifier: Arc<dyn NotifierBackend>,
        symbol_locks: Arc<SymbolLockRegistry>,
        outbox: Arc<OutboxWorker>,
    ) -> Self {
        Self {
            pool,
            config,
            binance,
            notifier,
            symbol_locks,
            outbox,
            user_stream: None,
            state_delta_tx: None,
            user_runtimes: Arc::new(OnceLock::new()),
        }
    }

    pub fn bind_user_runtimes(&self, mgr: &Arc<UserRuntimeManager>) {
        let _ = self.user_runtimes.set(Arc::downgrade(mgr));
    }

    pub fn with_user_stream(mut self, user_stream: Arc<BinanceUserStreamHub>) -> Self {
        self.user_stream = Some(user_stream);
        self
    }

    pub fn with_state_delta_tx(
        mut self,
        tx: tokio::sync::broadcast::Sender<StateDeltaEvent>,
    ) -> Self {
        self.state_delta_tx = Some(tx);
        self
    }

    fn emit_delta(&self, topic: &str, action: &str, symbol: Option<&str>) {
        if let Some(ref tx) = self.state_delta_tx {
            let _ = tx.send(StateDeltaEvent::global(topic, action, symbol));
        }
    }

    fn emit_user_delta(&self, user_id: &str, topic: &str, action: &str, symbol: Option<&str>) {
        if let Some(ref tx) = self.state_delta_tx {
            let _ = tx.send(StateDeltaEvent::for_user(
                normalize_uid(user_id),
                topic,
                action,
                symbol,
            ));
        }
    }

    async fn resolve_binance_for_user(&self, user_id: &str) -> Option<Arc<dyn BinanceApi>> {
        let norm_uid = normalize_uid(user_id);
        if norm_uid == OWNER_USER_ID {
            return Some(self.binance.clone());
        }
        let mgr = self.user_runtimes.get()?.upgrade()?;
        mgr.load_user_binance_api(norm_uid).await
    }

    async fn resolve_expire_fallback_for_user(&self, user_id: &str) -> bool {
        let norm_uid = normalize_uid(user_id);
        if norm_uid == OWNER_USER_ID {
            return self.config.snapshot().copy_limit_expire_fallback_market;
        }
        if let Some(mgr) = self.user_runtimes.get().and_then(|w| w.upgrade()) {
            return mgr
                .load_user_copytrade_strategy(norm_uid)
                .await
                .limit_expire_fallback_market;
        }
        false
    }

    async fn notify_user_html(&self, user_id: &str, html_msg: &str) {
        let norm_uid = normalize_uid(user_id);
        if norm_uid == OWNER_USER_ID {
            self.notifier.send_html_message(html_msg).await;
            return;
        }
        let plain = strip_html_tags(html_msg);
        let (severity, category) = infer_severity_and_category(&plain);
        let (title, body) = split_title_and_body(&plain);
        let _ = self
            .notifier
            .send_user_structured_alert(norm_uid, category, severity, &title, &body)
            .await;
    }

    pub fn spawn_background(
        self: &Arc<Self>,
        cancel: CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        let svc = Arc::clone(self);
        let mut poll_sec = self.config.snapshot().copy_limit_poll_interval_sec.clamp(2, 60);
        let mut reload_rx = self.config.subscribe();
        let user_stream_opt = self.user_stream.clone();

        tokio::spawn(async move {
            if let Some(hub) = user_stream_opt {
                let mut ws_rx = hub.subscribe();
                let mut reconnect_rx = hub.subscribe_reconnect();
                let mut expiry_ticker = interval(Duration::from_secs(3));
                expiry_ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
                let mut fallback_poll_ticker = interval(Duration::from_secs(poll_sec));
                fallback_poll_ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
                let mut safety_ticker = interval(Duration::from_secs(60));
                safety_ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
                safety_ticker.tick().await; // consume immediate tick

                loop {
                    tokio::select! {
                        _ = cancel.cancelled() => {
                            tracing::info!("PendingOrderService (UserStream) stopped");
                            break;
                        }
                        res = reload_rx.changed() => {
                            if res.is_err() {
                                break;
                            }
                            let next_sec = svc.config.snapshot().copy_limit_poll_interval_sec.clamp(2, 60);
                            if next_sec != poll_sec {
                                poll_sec = next_sec;
                                fallback_poll_ticker = interval(Duration::from_secs(poll_sec));
                                fallback_poll_ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
                                tracing::info!(poll_sec, "PendingOrderService fallback poll interval updated live");
                            }
                        }
                        ws_res = ws_rx.recv() => {
                            match ws_res {
                                Ok(upd) => {
                                    if svc.handle_user_order_update(&upd).await {
                                        svc.emit_delta("copytrade", "pending", Some(&upd.symbol));
                                    }
                                }
                                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                                    tracing::warn!(skipped, "PendingOrderService user stream lagged; running REST catch-up");
                                    if svc.poll_once().await > 0 {
                                        svc.emit_delta("copytrade", "pending", None);
                                    }
                                }
                                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                    break;
                                }
                            }
                        }
                        rec = reconnect_rx.changed() => {
                            if rec.is_ok() {
                                tracing::info!("Binance User Stream reconnected; reconciling pending orders");
                                if svc.poll_once().await > 0 {
                                    svc.emit_delta("copytrade", "pending", None);
                                }
                            }
                        }
                        _ = expiry_ticker.tick() => {
                            if hub.is_connected() && svc.expire_due_orders().await > 0 {
                                svc.emit_delta("copytrade", "pending", None);
                            }
                        }
                        _ = fallback_poll_ticker.tick() => {
                            if !hub.is_connected() {
                                if svc.poll_once().await > 0 {
                                    svc.emit_delta("copytrade", "pending", None);
                                }
                            } else {
                                let _ = svc.poll_member_orders_once().await;
                            }
                        }
                        _ = safety_ticker.tick() => {
                            if hub.is_connected() && svc.poll_once().await > 0 {
                                svc.emit_delta("copytrade", "pending", None);
                            }
                        }
                    }
                }
                return;
            }

            let mut ticker = interval(Duration::from_secs(poll_sec));
            ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        tracing::info!("PendingOrderService stopped");
                        break;
                    }
                    res = reload_rx.changed() => {
                        if res.is_err() {
                            break;
                        }
                        let next_sec = svc.config.snapshot().copy_limit_poll_interval_sec.clamp(2, 60);
                        if next_sec != poll_sec {
                            poll_sec = next_sec;
                            ticker = interval(Duration::from_secs(poll_sec));
                            ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
                            tracing::info!(poll_sec, "PendingOrderService poll interval updated live");
                        }
                    }
                    _ = ticker.tick() => {
                        if svc.poll_once().await > 0 {
                            svc.emit_delta("copytrade", "pending", None);
                        }
                    }
                }
            }
        })
    }

    fn safe_decimal(val: Option<&Value>) -> Decimal {
        let Some(v) = val else {
            return Decimal::ZERO;
        };
        if let Some(s) = v.as_str() {
            return Decimal::from_str(s.trim()).unwrap_or(Decimal::ZERO);
        }
        if let Some(f) = v.as_f64() {
            return Decimal::from_f64_retain(f).unwrap_or(Decimal::ZERO);
        }
        if let Some(i) = v.as_i64() {
            return Decimal::from(i);
        }
        Decimal::ZERO
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_order_log(
        &self,
        user_id: &str,
        trader_id: i64,
        sub_pos_id: &str,
        action: &str,
        binance_symbol: &str,
        binance_order_id: Option<&str>,
        client_order_id: Option<&str>,
        side: &str,
        quantity: Decimal,
        price: Option<Decimal>,
        notional_usd: Option<Decimal>,
        status: &str,
        error_message: Option<&str>,
        raw_response: &Value,
    ) {
        let norm_uid = normalize_uid(user_id);
        let db_uid = if norm_uid == OWNER_USER_ID {
            "default"
        } else {
            norm_uid
        };
        let now_str = Utc::now().to_rfc3339();
        let _ = sqlx::query(
            r#"
            INSERT INTO copy_trade_orders (
                user_id, trader_id, sub_pos_id, action, binance_symbol,
                binance_order_id, client_order_id, side, quantity, price,
                notional_usd, status, error_message, raw_response,
                created_at, updated_at, is_deleted
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5,
                ?6, ?7, ?8, ?9, ?10,
                ?11, ?12, ?13, ?14,
                ?15, ?15, 0
            )
            "#,
        )
        .bind(db_uid)
        .bind(trader_id)
        .bind(sub_pos_id)
        .bind(action)
        .bind(binance_symbol)
        .bind(binance_order_id)
        .bind(client_order_id)
        .bind(side)
        .bind(quantity.to_string())
        .bind(price.map(|p| p.to_string()))
        .bind(notional_usd.map(|n| n.to_string()))
        .bind(status)
        .bind(error_message)
        .bind(raw_response.to_string())
        .bind(&now_str)
        .execute(&self.pool)
        .await;
    }

    /// Apply incremental limit fill quantity & weighted average open_price to copy_trade_positions.
    async fn apply_fill_to_position(
        &self,
        pending: &CopyTradePendingOrder,
        delta_qty: Decimal,
        fill_price: Decimal,
        remaining_pending: Decimal,
        new_pending_status: Option<&str>,
    ) -> Option<(Decimal, Decimal)> {
        if delta_qty <= Decimal::ZERO {
            return None;
        }
        let norm_uid = normalize_uid(&pending.user_id);
        let now_str = Utc::now().to_rfc3339();
        let row = sqlx::query(
            r#"
            SELECT * FROM copy_trade_positions
            WHERE trader_id = ?1 AND sub_pos_id = ?2 AND status = 'open' AND is_deleted = 0
              AND (user_id = ?3 OR (?3 = 'owner' AND user_id = 'default'))
            LIMIT 1
            "#,
        )
        .bind(pending.trader_id)
        .bind(&pending.sub_pos_id)
        .bind(norm_uid)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();

        let r = row?;
        let pos = row_to_copy_position(&r);
        let total_qty = pos.binance_qty + delta_qty;
        let weighted_px = if total_qty > Decimal::ZERO {
            ((pos.open_price * pos.binance_qty) + (delta_qty * fill_price)) / total_qty
        } else {
            fill_price
        };
        let new_notional = total_qty * weighted_px;
        let (recalc_tp, recalc_sl) = crate::services::copytrade::CopyTradeService::compute_tp_sl_prices(
            &pos.side,
            weighted_px,
            pos.tp_pct,
            pos.sl_pct,
        );

        let clear_order_id = remaining_pending <= Decimal::ZERO;
        let _ = if clear_order_id {
            sqlx::query(
                r#"
                UPDATE copy_trade_positions
                SET binance_qty = ?1, open_price = ?2, notional_usd = ?3,
                    pending_qty = '0', pending_status = ?4,
                    tp_price = ?5, sl_price = ?6, updated_at = ?7
                WHERE id = ?8
                "#,
            )
            .bind(total_qty.to_string())
            .bind(weighted_px.to_string())
            .bind(new_notional.to_string())
            .bind(new_pending_status)
            .bind(recalc_tp.map(|d| d.to_string()))
            .bind(recalc_sl.map(|d| d.to_string()))
            .bind(&now_str)
            .bind(pos.id)
            .execute(&self.pool)
            .await
        } else {
            sqlx::query(
                r#"
                UPDATE copy_trade_positions
                SET binance_qty = ?1, open_price = ?2, notional_usd = ?3,
                    pending_qty = ?4, pending_status = ?5,
                    tp_price = ?6, sl_price = ?7, updated_at = ?8
                WHERE id = ?9
                "#,
            )
            .bind(total_qty.to_string())
            .bind(weighted_px.to_string())
            .bind(new_notional.to_string())
            .bind(remaining_pending.to_string())
            .bind(new_pending_status)
            .bind(recalc_tp.map(|d| d.to_string()))
            .bind(recalc_sl.map(|d| d.to_string()))
            .bind(&now_str)
            .bind(pos.id)
            .execute(&self.pool)
            .await
        };

        self.insert_order_log(
            norm_uid,
            pending.trader_id,
            &pending.sub_pos_id,
            "LIMIT_FILL",
            &pending.binance_symbol,
            pending.binance_order_id.as_deref(),
            pending.client_order_id.as_deref(),
            &pending.side,
            delta_qty,
            Some(fill_price),
            Some(delta_qty * fill_price),
            "FILLED",
            None,
            &json!({ "pending_order_id": pending.id, "limit_price": pending.limit_price.to_string() }),
        )
        .await;

        Some((total_qty, weighted_px))
    }

    async fn update_position_pending_state(
        &self,
        pending: &CopyTradePendingOrder,
        pending_qty: Option<Decimal>,
        pending_status: Option<&str>,
    ) {
        let norm_uid = normalize_uid(&pending.user_id);
        let now_str = Utc::now().to_rfc3339();
        let _ = sqlx::query(
            r#"
            UPDATE copy_trade_positions
            SET pending_qty = ?1, pending_status = ?2, updated_at = ?3
            WHERE trader_id = ?4 AND sub_pos_id = ?5 AND is_deleted = 0
              AND (user_id = ?6 OR (?6 = 'owner' AND user_id = 'default'))
            "#,
        )
        .bind(pending_qty.map(|d| d.to_string()))
        .bind(pending_status)
        .bind(&now_str)
        .bind(pending.trader_id)
        .bind(&pending.sub_pos_id)
        .bind(norm_uid)
        .execute(&self.pool)
        .await;
    }

    pub async fn poll_member_orders_once(&self) -> usize {
        let rows = sqlx::query(
            r#"
            SELECT * FROM copy_trade_pending_orders
            WHERE status IN ('PENDING', 'PARTIAL') AND is_deleted = 0
              AND user_id NOT IN ('owner', 'default')
            ORDER BY id ASC
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let pendings: Vec<CopyTradePendingOrder> = rows.iter().map(row_to_pending_order).collect();
        let mut processed = 0usize;
        for pending in pendings {
            processed += 1;
            self.reconcile_one(&pending).await;
            self.emit_user_delta(&pending.user_id, "copytrade", "pending", Some(&pending.binance_symbol));
        }
        processed
    }

    pub async fn poll_once(&self) -> usize {
        let rows = sqlx::query(
            r#"
            SELECT * FROM copy_trade_pending_orders
            WHERE status IN ('PENDING', 'PARTIAL') AND is_deleted = 0
            ORDER BY id ASC
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let pendings: Vec<CopyTradePendingOrder> = rows.iter().map(row_to_pending_order).collect();
        let mut processed = 0usize;

        for pending in pendings {
            processed += 1;
            self.reconcile_one(&pending).await;
        }
        processed
    }

    /// Only reconcile locally-expired pending orders (zero REST calls when none are due).
    pub async fn expire_due_orders(&self) -> usize {
        let now_str = Utc::now().to_rfc3339();
        let rows = sqlx::query(
            r#"
            SELECT * FROM copy_trade_pending_orders
            WHERE status IN ('PENDING', 'PARTIAL') AND is_deleted = 0 AND expire_at <= ?1
            ORDER BY id ASC
            "#,
        )
        .bind(&now_str)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let pendings: Vec<CopyTradePendingOrder> = rows.iter().map(row_to_pending_order).collect();
        let count = pendings.len();
        for pending in pendings {
            self.reconcile_one(&pending).await;
        }
        count
    }

    /// Real-time ORDER_TRADE_UPDATE handler driven by the shared Binance User Data Stream hub.
    pub async fn handle_user_order_update(&self, upd: &UserOrderUpdate) -> bool {
        if upd.client_order_id.starts_with("martin_") {
            return false;
        }
        let oid_str = if upd.order_id > 0 {
            Some(upd.order_id.to_string())
        } else {
            None
        };
        let cid_opt = (!upd.client_order_id.trim().is_empty()).then_some(upd.client_order_id.trim());
        if oid_str.is_none() && cid_opt.is_none() {
            return false;
        }

        let candidate_row = match (oid_str.as_deref(), cid_opt) {
            (Some(oid), Some(cid)) => {
                sqlx::query(
                    r#"
                    SELECT * FROM copy_trade_pending_orders
                    WHERE status IN ('PENDING', 'PARTIAL') AND is_deleted = 0
                      AND user_id IN ('owner', 'default')
                      AND (binance_order_id = ?1 OR client_order_id = ?2)
                    LIMIT 1
                    "#,
                )
                .bind(oid)
                .bind(cid)
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten()
            }
            (Some(oid), None) => {
                sqlx::query(
                    r#"
                    SELECT * FROM copy_trade_pending_orders
                    WHERE status IN ('PENDING', 'PARTIAL') AND is_deleted = 0
                      AND user_id IN ('owner', 'default')
                      AND binance_order_id = ?1
                    LIMIT 1
                    "#,
                )
                .bind(oid)
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten()
            }
            (None, Some(cid)) => {
                sqlx::query(
                    r#"
                    SELECT * FROM copy_trade_pending_orders
                    WHERE status IN ('PENDING', 'PARTIAL') AND is_deleted = 0
                      AND user_id IN ('owner', 'default')
                      AND client_order_id = ?1
                    LIMIT 1
                    "#,
                )
                .bind(cid)
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten()
            }
            (None, None) => None,
        };

        let Some(row) = candidate_row else {
            return false;
        };
        let candidate = row_to_pending_order(&row);
        let lock = self
            .symbol_locks
            .get_for_user(OWNER_USER_ID, &candidate.binance_symbol)
            .await;
        let _guard = lock.lock().await;

        // Re-read inside the symbol lock to prevent duplicate delta accounting with REST reconciliation.
        let fresh_row = sqlx::query(
            r#"
            SELECT * FROM copy_trade_pending_orders
            WHERE id = ?1 AND status IN ('PENDING', 'PARTIAL') AND is_deleted = 0
            LIMIT 1
            "#,
        )
        .bind(candidate.id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        let Some(fresh_row) = fresh_row else {
            return true;
        };
        let pending = row_to_pending_order(&fresh_row);
        let effective_px = if upd.avg_price > Decimal::ZERO {
            upd.avg_price
        } else {
            pending.limit_price
        };
        let order_status = upd.status.trim().to_uppercase();
        let cum_filled = upd.executed_qty.max(Decimal::ZERO);

        self.reconcile_with_order_snapshot(&pending, &order_status, cum_filled, effective_px)
            .await;
        true
    }

    async fn reconcile_one(&self, pending: &CopyTradePendingOrder) {
        let norm_uid = normalize_uid(&pending.user_id).to_string();
        let Some(bn) = self.resolve_binance_for_user(&norm_uid).await else {
            tracing::warn!(
                pending_id = pending.id,
                user_id = %norm_uid,
                "Skipping pending order reconcile: user Binance client unavailable"
            );
            return;
        };
        let lock = self
            .symbol_locks
            .get_for_user(&norm_uid, &pending.binance_symbol)
            .await;
        let _guard = lock.lock().await;

        let now = Utc::now();

        let query_res = bn
            .query_order(
                &pending.binance_symbol,
                pending.binance_order_id.as_deref(),
                pending.client_order_id.as_deref(),
            )
            .await;

        if !query_res.success {
            // If expired and query keeps failing, still attempt cancel / mark expired
            if now >= pending.expire_at {
                self.handle_expire(pending, pending.filled_limit_qty, pending.limit_price)
                    .await;
            } else {
                tracing::debug!(
                    pending_id = pending.id,
                    symbol = %pending.binance_symbol,
                    error = ?query_res.error,
                    "Failed querying pending Binance limit order"
                );
            }
            return;
        }

        let order_status = query_res
            .data
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("NEW")
            .to_uppercase();
        let cum_filled = Self::safe_decimal(query_res.data.get("executedQty"));
        let avg_px = Self::safe_decimal(query_res.data.get("avgPrice"));
        let order_px = Self::safe_decimal(query_res.data.get("price"));
        let effective_px = if avg_px > Decimal::ZERO {
            avg_px
        } else if order_px > Decimal::ZERO {
            order_px
        } else {
            pending.limit_price
        };

        self.reconcile_with_order_snapshot(pending, &order_status, cum_filled, effective_px)
            .await;
    }

    async fn reconcile_with_order_snapshot(
        &self,
        pending: &CopyTradePendingOrder,
        order_status: &str,
        cum_filled: Decimal,
        effective_px: Decimal,
    ) {
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let delta_filled = (cum_filled - pending.filled_limit_qty).max(Decimal::ZERO);
        let remaining_after = (pending.pending_qty - cum_filled).max(Decimal::ZERO);

        if delta_filled > Decimal::ZERO {
            let pos_update = self
                .apply_fill_to_position(
                    pending,
                    delta_filled,
                    effective_px,
                    remaining_after,
                    if order_status == "FILLED" || remaining_after <= Decimal::ZERO {
                        Some("FILLED")
                    } else {
                        Some("PARTIAL")
                    },
                )
                .await;

            if order_status == "FILLED" || remaining_after <= Decimal::ZERO {
                let _ = sqlx::query(
                    r#"
                    UPDATE copy_trade_pending_orders
                    SET status = 'FILLED', filled_limit_qty = ?1, limit_avg_price = ?2, updated_at = ?3
                    WHERE id = ?4
                    "#,
                )
                .bind(cum_filled.to_string())
                .bind(effective_px.to_string())
                .bind(&now_str)
                .bind(pending.id)
                .execute(&self.pool)
                .await;

                let summary_line = pos_update
                    .map(|(tq, wp)| format!("\n📦 最新总仓位: <code>{tq}</code> | 新均价: <code>{wp:.4}</code>"))
                    .unwrap_or_default();
                let msg = format!(
                    "✅ <b>【币安自动跟单 - 挂单补齐成交】</b>\n\
                     ━━━━━━━━━━━━━━━━━━━━\n\
                     🪙 标的代码: <code>{}</code> ({})\n\
                     📊 补齐数量: <code>{}</code> @ <code>{}</code>{summary_line}\n\
                     ⏱ 成交时间: {} (GMT+8)\n\
                     ━━━━━━━━━━━━━━━━━━━━",
                    pending.binance_symbol,
                    pending.side,
                    delta_filled,
                    effective_px,
                    crate::services::notifier::format_gmt8(now)
                );
                self.notify_user_html(&pending.user_id, &msg).await;
                return;
            }
        }

        if order_status == "FILLED" {
            let _ = sqlx::query(
                r#"
                UPDATE copy_trade_pending_orders
                SET status = 'FILLED', filled_limit_qty = ?1, limit_avg_price = ?2, updated_at = ?3
                WHERE id = ?4
                "#,
            )
            .bind(cum_filled.to_string())
            .bind(effective_px.to_string())
            .bind(&now_str)
            .bind(pending.id)
            .execute(&self.pool)
            .await;
            self.update_position_pending_state(pending, Some(Decimal::ZERO), Some("FILLED"))
                .await;
            return;
        }

        if matches!(
            order_status,
            "CANCELED" | "CANCELLED" | "EXPIRED" | "REJECTED"
        ) {
            let final_status = if order_status == "CANCELED" || order_status == "CANCELLED" {
                "CANCELLED"
            } else if order_status == "EXPIRED" {
                "EXPIRED"
            } else {
                "FAILED"
            };
            let _ = sqlx::query(
                r#"
                UPDATE copy_trade_pending_orders
                SET status = ?1, filled_limit_qty = ?2, limit_avg_price = ?3, updated_at = ?4
                WHERE id = ?5
                "#,
            )
            .bind(final_status)
            .bind(cum_filled.to_string())
            .bind((effective_px > Decimal::ZERO).then(|| effective_px.to_string()))
            .bind(&now_str)
            .bind(pending.id)
            .execute(&self.pool)
            .await;
            self.update_position_pending_state(pending, Some(Decimal::ZERO), Some(final_status))
                .await;
            return;
        }

        // Order is still NEW or PARTIALLY_FILLED on Binance
        if cum_filled > pending.filled_limit_qty {
            let _ = sqlx::query(
                r#"
                UPDATE copy_trade_pending_orders
                SET status = 'PARTIAL', filled_limit_qty = ?1, limit_avg_price = ?2, updated_at = ?3
                WHERE id = ?4
                "#,
            )
            .bind(cum_filled.to_string())
            .bind(effective_px.to_string())
            .bind(&now_str)
            .bind(pending.id)
            .execute(&self.pool)
            .await;
        }

        if now >= pending.expire_at {
            self.handle_expire(pending, cum_filled, effective_px).await;
        }
    }

    async fn handle_expire(
        &self,
        pending: &CopyTradePendingOrder,
        known_filled: Decimal,
        known_px: Decimal,
    ) {
        let norm_uid = normalize_uid(&pending.user_id);
        let Some(bn) = self.resolve_binance_for_user(norm_uid).await else {
            return;
        };
        let cancel_res = bn
            .cancel_order(
                &pending.binance_symbol,
                pending.binance_order_id.as_deref(),
                pending.client_order_id.as_deref(),
            )
            .await;

        let mut latest_filled = known_filled;
        let mut latest_px = known_px;
        if cancel_res.success {
            let exec_from_cancel = Self::safe_decimal(cancel_res.data.get("executedQty"));
            if exec_from_cancel > latest_filled {
                let extra = exec_from_cancel - latest_filled;
                let px = Self::safe_decimal(cancel_res.data.get("avgPrice"));
                let fill_px = if px > Decimal::ZERO { px } else { pending.limit_price };
                latest_filled = exec_from_cancel;
                latest_px = fill_px;
                let _ = self
                    .apply_fill_to_position(
                        pending,
                        extra,
                        fill_px,
                        (pending.pending_qty - latest_filled).max(Decimal::ZERO),
                        Some("PARTIAL"),
                    )
                    .await;
            }
        }

        let mut unfilled_qty = (pending.pending_qty - latest_filled).max(Decimal::ZERO);
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let mut final_status = "EXPIRED";

        if self.resolve_expire_fallback_for_user(norm_uid).await && unfilled_qty > Decimal::ZERO {
            if let Some(rules) = bn.get_symbol_rules(&pending.binance_symbol).await {
                let mkt_px = bn
                    .get_symbol_price(&pending.binance_symbol)
                    .await
                    .unwrap_or(pending.limit_price);
                unfilled_qty = format_quantity(unfilled_qty, rules.step_size);
                if unfilled_qty >= rules.min_qty && unfilled_qty * mkt_px >= rules.min_notional {
                    let mkt_res = bn
                        .place_market_order(
                            &pending.binance_symbol,
                            &pending.side,
                            unfilled_qty,
                            "BOTH",
                            false,
                        )
                        .await;
                    if mkt_res.success {
                        let fill_px = Self::safe_decimal(mkt_res.data.get("avgPrice"));
                        let used_px = if fill_px > Decimal::ZERO { fill_px } else { mkt_px };
                        let _ = self
                            .apply_fill_to_position(
                                pending,
                                unfilled_qty,
                                used_px,
                                Decimal::ZERO,
                                Some("EXPIRED_FILLED"),
                            )
                            .await;
                        let mkt_oid = mkt_res.data.get("orderId").and_then(|v| {
                            v.as_str()
                                .map(|s| s.to_string())
                                .or_else(|| v.as_i64().map(|n| n.to_string()))
                                .or_else(|| v.as_u64().map(|n| n.to_string()))
                        });
                        self.insert_order_log(
                            norm_uid,
                            pending.trader_id,
                            &pending.sub_pos_id,
                            "LIMIT_EXPIRE_MARKET",
                            &pending.binance_symbol,
                            mkt_oid.as_deref(),
                            mkt_res.data.get("clientOrderId").and_then(|v| v.as_str()),
                            &pending.side,
                            unfilled_qty,
                            Some(used_px),
                            Some(unfilled_qty * used_px),
                            "FILLED",
                            None,
                            &mkt_res.data,
                        )
                        .await;
                        final_status = "EXPIRED_FILLED";
                    }
                } else {
                    let padded = calculate_order_quantity(
                        rules.min_notional,
                        mkt_px,
                        rules.min_qty,
                        rules.step_size,
                        rules.min_notional,
                    );
                    tracing::info!(
                        symbol = %pending.binance_symbol,
                        unfilled_qty = %unfilled_qty,
                        min_viable = %padded,
                        "Expired pending remainder below min_notional, skipping fallback market"
                    );
                }
            }
        }

        let _ = sqlx::query(
            r#"
            UPDATE copy_trade_pending_orders
            SET status = ?1, filled_limit_qty = ?2, limit_avg_price = ?3, updated_at = ?4
            WHERE id = ?5
            "#,
        )
        .bind(final_status)
        .bind(latest_filled.to_string())
        .bind((latest_px > Decimal::ZERO).then(|| latest_px.to_string()))
        .bind(&now_str)
        .bind(pending.id)
        .execute(&self.pool)
        .await;

        self.update_position_pending_state(pending, Some(Decimal::ZERO), Some(final_status))
            .await;

        if final_status == "EXPIRED" {
            self.insert_order_log(
                norm_uid,
                pending.trader_id,
                &pending.sub_pos_id,
                "LIMIT_EXPIRE",
                &pending.binance_symbol,
                pending.binance_order_id.as_deref(),
                pending.client_order_id.as_deref(),
                &pending.side,
                unfilled_qty,
                Some(pending.limit_price),
                None,
                "SKIPPED",
                Some("Limit pending order expired and cancelled"),
                &cancel_res.raw,
            )
            .await;

            let msg = format!(
                "🕒 <b>【币安自动跟单 - 挂单超时已撤单】</b>\n\
                 ━━━━━━━━━━━━━━━━━━━━\n\
                 🪙 标的代码: <code>{}</code> ({})\n\
                 🎯 原定挂单价: <code>{}</code>\n\
                 📊 撤单剩余量: <code>{}</code> (已补齐: <code>{}</code>)\n\
                 ⏱ 处理时间: {} (GMT+8)\n\
                 ━━━━━━━━━━━━━━━━━━━━",
                pending.binance_symbol,
                pending.side,
                pending.limit_price,
                unfilled_qty,
                latest_filled,
                crate::services::notifier::format_gmt8(now)
            );
            self.notify_user_html(norm_uid, &msg).await;
        }
    }

    /// Cancel all active pending limit orders for a sub_pos_id (and optionally same trader/symbol on full CLOSE).
    pub async fn cancel_for_sub_pos(
        &self,
        trader_id: i64,
        sub_pos_id: &str,
        binance_symbol_fallback: Option<&str>,
    ) -> usize {
        self.cancel_for_sub_pos_for_user(
            OWNER_USER_ID,
            trader_id,
            sub_pos_id,
            binance_symbol_fallback,
        )
        .await
    }

    pub async fn cancel_for_sub_pos_for_user(
        &self,
        user_id: &str,
        trader_id: i64,
        sub_pos_id: &str,
        binance_symbol_fallback: Option<&str>,
    ) -> usize {
        let norm_uid = normalize_uid(user_id);
        let Some(bn) = self.resolve_binance_for_user(norm_uid).await else {
            return 0;
        };
        let mut rows = sqlx::query(
            r#"
            SELECT * FROM copy_trade_pending_orders
            WHERE trader_id = ?1 AND sub_pos_id = ?2 AND status IN ('PENDING', 'PARTIAL') AND is_deleted = 0
              AND (user_id = ?3 OR (?3 = 'owner' AND user_id = 'default'))
            ORDER BY id ASC
            "#,
        )
        .bind(trader_id)
        .bind(sub_pos_id)
        .bind(norm_uid)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        if rows.is_empty() {
            if let Some(sym) = binance_symbol_fallback {
                rows = sqlx::query(
                    r#"
                    SELECT * FROM copy_trade_pending_orders
                    WHERE trader_id = ?1 AND binance_symbol = ?2 AND status IN ('PENDING', 'PARTIAL') AND is_deleted = 0
                      AND (user_id = ?3 OR (?3 = 'owner' AND user_id = 'default'))
                    ORDER BY id ASC
                    "#,
                )
                .bind(trader_id)
                .bind(sym)
                .bind(norm_uid)
                .fetch_all(&self.pool)
                .await
                .unwrap_or_default();
            }
        }

        let pendings: Vec<CopyTradePendingOrder> = rows.iter().map(row_to_pending_order).collect();
        let mut cancelled_count = 0usize;
        let now_str = Utc::now().to_rfc3339();

        for pending in pendings {
            let cancel_res = bn
                .cancel_order(
                    &pending.binance_symbol,
                    pending.binance_order_id.as_deref(),
                    pending.client_order_id.as_deref(),
                )
                .await;

            let is_missing_order = cancel_res
                .error
                .as_deref()
                .map(|e| e.contains("-2011") || e.contains("Unknown order"))
                .unwrap_or(false);

            if !cancel_res.success && !is_missing_order {
                let err_msg = cancel_res
                    .error
                    .clone()
                    .unwrap_or_else(|| "Cancel order failed".to_string());
                tracing::warn!(
                    pending_id = pending.id,
                    symbol = %pending.binance_symbol,
                    error = %err_msg,
                    "Failed cancelling pending order; enqueueing RETRY_CANCEL in outbox"
                );
                self.outbox
                    .enqueue_for_user(
                        norm_uid,
                        &format!("retry_cancel:{}", pending.id),
                        "RETRY_CANCEL",
                        json!({
                            "symbol": pending.binance_symbol,
                            "pending_id": pending.id,
                            "order_id": pending.binance_order_id,
                            "client_order_id": pending.client_order_id,
                        }),
                        6,
                    )
                    .await;
                self.insert_order_log(
                    norm_uid,
                    pending.trader_id,
                    &pending.sub_pos_id,
                    "LIMIT_CANCEL",
                    &pending.binance_symbol,
                    pending.binance_order_id.as_deref(),
                    pending.client_order_id.as_deref(),
                    &pending.side,
                    pending.pending_qty,
                    Some(pending.limit_price),
                    None,
                    "FAILED",
                    Some(&err_msg),
                    &cancel_res.raw,
                )
                .await;
                continue;
            }

            let mut filled_qty = pending.filled_limit_qty;
            if cancel_res.success {
                let exec_qty = Self::safe_decimal(cancel_res.data.get("executedQty"));
                if exec_qty > filled_qty {
                    let delta = exec_qty - filled_qty;
                    let avg_px = Self::safe_decimal(cancel_res.data.get("avgPrice"));
                    let fill_px = if avg_px > Decimal::ZERO {
                        avg_px
                    } else {
                        pending.limit_price
                    };
                    filled_qty = exec_qty;
                    let _ = self
                        .apply_fill_to_position(&pending, delta, fill_px, Decimal::ZERO, Some("CANCELLED"))
                        .await;
                }
            }

            let cancelled_qty = (pending.pending_qty - filled_qty).max(Decimal::ZERO);
            let _ = sqlx::query(
                r#"
                UPDATE copy_trade_pending_orders
                SET status = 'CANCELLED', filled_limit_qty = ?1, updated_at = ?2
                WHERE id = ?3
                "#,
            )
            .bind(filled_qty.to_string())
            .bind(&now_str)
            .bind(pending.id)
            .execute(&self.pool)
            .await;

            self.update_position_pending_state(&pending, Some(Decimal::ZERO), Some("CANCELLED"))
                .await;

            self.insert_order_log(
                norm_uid,
                pending.trader_id,
                &pending.sub_pos_id,
                "LIMIT_CANCEL",
                &pending.binance_symbol,
                pending.binance_order_id.as_deref(),
                pending.client_order_id.as_deref(),
                &pending.side,
                cancelled_qty,
                Some(pending.limit_price),
                None,
                "CANCELLED",
                Some("Cancelled on trader close/reduce/add"),
                &cancel_res.data,
            )
            .await;

            cancelled_count += 1;
        }

        cancelled_count
    }

    /// Sweep open orders on Binance that carry the system `okx_` clientOrderId prefix
    /// but are no longer tracked as active pending orders for an open target symbol.
    pub async fn sweep_orphan_open_orders(&self, open_target_symbols: &HashSet<String>) -> usize {
        self.sweep_orphan_open_orders_for_user(OWNER_USER_ID, open_target_symbols)
            .await
    }

    pub async fn sweep_orphan_open_orders_for_user(
        &self,
        user_id: &str,
        open_target_symbols: &HashSet<String>,
    ) -> usize {
        let norm_uid = normalize_uid(user_id);
        let Some(bn) = self.resolve_binance_for_user(norm_uid).await else {
            return 0;
        };
        let open_orders = bn.query_open_orders(None).await;
        if open_orders.is_empty() {
            return 0;
        }

        let active_rows = sqlx::query_as::<_, (Option<String>, Option<String>, String)>(
            "SELECT binance_order_id, client_order_id, binance_symbol FROM copy_trade_pending_orders WHERE status IN ('PENDING', 'PARTIAL') AND is_deleted = 0 AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))",
        )
        .bind(norm_uid)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let mut active_oids: HashSet<String> = HashSet::new();
        let mut active_cids: HashSet<String> = HashSet::new();
        for (oid, cid, _) in active_rows {
            if let Some(o) = oid.filter(|s| !s.is_empty()) {
                active_oids.insert(o);
            }
            if let Some(c) = cid.filter(|s| !s.is_empty()) {
                active_cids.insert(c);
            }
        }

        let mut cancelled = 0usize;
        for ord in open_orders {
            let cid = ord
                .get("clientOrderId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if !cid.starts_with("okx_") {
                continue;
            }
            let sym = ord
                .get("symbol")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_uppercase();
            if sym.is_empty() {
                continue;
            }
            let oid_opt = ord
                .get("orderId")
                .map(|v| v.to_string().trim_matches('"').to_string())
                .filter(|s| !s.is_empty());

            let tracked_active = active_cids.contains(&cid)
                || oid_opt.as_ref().map(|o| active_oids.contains(o)).unwrap_or(false);
            let symbol_still_open = open_target_symbols.contains(&sym);
            if tracked_active && symbol_still_open {
                continue;
            }

            let lock = self.symbol_locks.get_for_user(norm_uid, &sym).await;
            let _guard = lock.lock().await;
            let res = bn.cancel_order(&sym, oid_opt.as_deref(), Some(&cid)).await;
            if res.success {
                cancelled += 1;
                tracing::warn!(
                    user_id = norm_uid,
                    symbol = %sym,
                    client_order_id = %cid,
                    tracked_active,
                    symbol_still_open,
                    "Auto-cancelled orphan okx_ open order on Binance"
                );
                let msg = format!(
                    "🧹 <b>【币安自动跟单 - 孤儿挂单已自动撤销】</b>\n\
                     ━━━━━━━━━━━━━━━━━━━━\n\
                     🪙 标的代码: <code>{sym}</code>\n\
                     🔖 订单号: <code>{cid}</code>\n\
                     ℹ️ 说明: 检测到遗留系统挂单且无对应活跃跟单仓位，已自动撤单。\n\
                     ━━━━━━━━━━━━━━━━━━━━"
                );
                self.notify_user_html(norm_uid, &msg).await;
            }
        }
        cancelled
    }
}
