use std::{
    str::FromStr,
    sync::{Arc, OnceLock, Weak},
    time::Duration,
};

use chrono::Utc;
use rust_decimal::Decimal;
use serde_json::{json, Value};
use sqlx::{Row, SqlitePool};
use tokio::time::{interval, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use crate::{
    collectors::binance::{format_quantity, make_client_order_id, BinanceApi},
    config_store::OWNER_USER_ID,
    db::row_to_copy_position,
    services::{
        copytrade::CopyTradeService,
        locks::SymbolLockRegistry,
        notifier::{
            infer_severity_and_category, split_title_and_body, strip_html_tags, NotifierBackend,
            StateDeltaEvent,
        },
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

pub struct OutboxWorker {
    pool: SqlitePool,
    binance: Arc<dyn BinanceApi>,
    notifier: Arc<dyn NotifierBackend>,
    symbol_locks: Arc<SymbolLockRegistry>,
    state_delta_tx: Option<tokio::sync::broadcast::Sender<StateDeltaEvent>>,
    user_runtimes: Arc<OnceLock<Weak<UserRuntimeManager>>>,
}

impl OutboxWorker {
    pub fn new(
        pool: SqlitePool,
        binance: Arc<dyn BinanceApi>,
        notifier: Arc<dyn NotifierBackend>,
        symbol_locks: Arc<SymbolLockRegistry>,
    ) -> Self {
        Self {
            pool,
            binance,
            notifier,
            symbol_locks,
            state_delta_tx: None,
            user_runtimes: Arc::new(OnceLock::new()),
        }
    }

    pub fn bind_user_runtimes(&self, mgr: &Arc<UserRuntimeManager>) {
        let _ = self.user_runtimes.set(Arc::downgrade(mgr));
    }

    pub fn with_state_delta_tx(
        mut self,
        tx: tokio::sync::broadcast::Sender<StateDeltaEvent>,
    ) -> Self {
        self.state_delta_tx = Some(tx);
        self
    }

    fn emit_delta_for_user(&self, user_id: &str, topic: &str, action: &str) {
        if let Some(ref tx) = self.state_delta_tx {
            let _ = tx.send(StateDeltaEvent::for_user(
                normalize_uid(user_id),
                topic,
                action,
                None,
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
        let worker = Arc::clone(self);
        tokio::spawn(async move {
            worker.recover_stale_running_jobs().await;
            let mut ticker = interval(Duration::from_secs(3));
            ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        tracing::info!("OutboxWorker stopped");
                        break;
                    }
                    _ = ticker.tick() => {
                        let _ = worker.process_due_jobs().await;
                    }
                }
            }
        })
    }

    pub async fn enqueue(&self, job_key: &str, job_type: &str, payload: Value, max_attempts: i64) {
        self.enqueue_for_user(OWNER_USER_ID, job_key, job_type, payload, max_attempts)
            .await;
    }

    pub async fn enqueue_for_user(
        &self,
        user_id: &str,
        job_key: &str,
        job_type: &str,
        payload: Value,
        max_attempts: i64,
    ) {
        let norm_uid = normalize_uid(user_id);
        let scoped_key = if norm_uid == OWNER_USER_ID {
            job_key.to_string()
        } else {
            format!("u:{norm_uid}:{job_key}")
        };
        let now_str = Utc::now().to_rfc3339();
        if let Err(err) = sqlx::query(
            r#"
            INSERT OR IGNORE INTO outbox_jobs (
                user_id, job_key, job_type, payload, status, attempts, max_attempts,
                next_run_at, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, 'PENDING', 0, ?5, ?6, ?6, ?6)
            "#,
        )
        .bind(norm_uid)
        .bind(&scoped_key)
        .bind(job_type)
        .bind(payload.to_string())
        .bind(max_attempts.max(1))
        .bind(&now_str)
        .execute(&self.pool)
        .await
        {
            tracing::error!(error = %err, user_id = norm_uid, job_key = %scoped_key, job_type, "Failed enqueueing outbox job");
        }
    }

    pub async fn recover_stale_running_jobs(&self) {
        let cutoff = (Utc::now() - chrono::Duration::seconds(60)).to_rfc3339();
        let now_str = Utc::now().to_rfc3339();
        let _ = sqlx::query(
            "UPDATE outbox_jobs SET status = 'PENDING', updated_at = ?1 WHERE status = 'RUNNING' AND updated_at < ?2",
        )
        .bind(&now_str)
        .bind(&cutoff)
        .execute(&self.pool)
        .await;
    }

    pub async fn process_due_jobs(&self) -> usize {
        let now_str = Utc::now().to_rfc3339();
        let rows = sqlx::query(
            r#"
            SELECT id, user_id, job_key, job_type, payload, attempts, max_attempts
            FROM outbox_jobs
            WHERE status = 'PENDING' AND next_run_at <= ?1
            ORDER BY id ASC
            LIMIT 10
            "#,
        )
        .bind(&now_str)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let mut processed = 0usize;
        for row in rows {
            let id: i64 = row.get("id");
            let raw_uid: String = row
                .try_get::<String, _>("user_id")
                .unwrap_or_else(|_| OWNER_USER_ID.to_string());
            let norm_uid = normalize_uid(&raw_uid).to_string();
            let job_key: String = row.get("job_key");
            let job_type: String = row.get("job_type");
            let payload_str: String = row.get("payload");
            let attempts: i64 = row.get("attempts");
            let max_attempts: i64 = row.get("max_attempts");

            let claim_now = Utc::now().to_rfc3339();
            let claimed = sqlx::query(
                "UPDATE outbox_jobs SET status = 'RUNNING', updated_at = ?1 WHERE id = ?2 AND status = 'PENDING'",
            )
            .bind(&claim_now)
            .bind(id)
            .execute(&self.pool)
            .await
            .map(|r| r.rows_affected() == 1)
            .unwrap_or(false);

            if !claimed {
                continue;
            }
            processed += 1;

            let payload: Value = serde_json::from_str(&payload_str).unwrap_or_else(|_| json!({}));
            let res = match self.resolve_binance_for_user(&norm_uid).await {
                None => Err("Member Binance client not configured".to_string()),
                Some(bn_api) => match job_type.as_str() {
                    "QUERY_UNKNOWN_ORDER" => {
                        self.run_query_unknown_order(&norm_uid, bn_api.as_ref(), &payload)
                            .await
                    }
                    "RETRY_CLOSE" => {
                        self.run_retry_close(&norm_uid, bn_api.as_ref(), &job_key, &payload)
                            .await
                    }
                    "RETRY_CANCEL" => {
                        self.run_retry_cancel(&norm_uid, bn_api.as_ref(), &payload)
                            .await
                    }
                    _ => Err(format!("Unsupported outbox job_type: {job_type}")),
                },
            };

            let done_now = Utc::now().to_rfc3339();
            match res {
                Ok(()) => {
                    let _ = sqlx::query(
                        "UPDATE outbox_jobs SET status = 'DONE', last_error = NULL, updated_at = ?1 WHERE id = ?2",
                    )
                    .bind(&done_now)
                    .bind(id)
                    .execute(&self.pool)
                    .await;
                    self.emit_delta_for_user(&norm_uid, "copytrade", "outbox_done");
                }
                Err(err_msg) => {
                    let next_attempts = attempts + 1;
                    if next_attempts >= max_attempts {
                        let _ = sqlx::query(
                            "UPDATE outbox_jobs SET status = 'DEAD', attempts = ?1, last_error = ?2, updated_at = ?3 WHERE id = ?4",
                        )
                        .bind(next_attempts)
                        .bind(&err_msg)
                        .bind(&done_now)
                        .bind(id)
                        .execute(&self.pool)
                        .await;
                        self.emit_delta_for_user(&norm_uid, "copytrade", "outbox_dead");
                        let msg = format!(
                            "🚨 <b>【补偿队列死信告警】</b>\n\
                             ━━━━━━━━━━━━━━━━━━━━\n\
                             🔖 任务类型: <code>{job_type}</code>\n\
                             🔑 任务键: <code>{job_key}</code>\n\
                             🔁 重试次数: {next_attempts}/{max_attempts}\n\
                             ❌ 最后错误: {err_msg}\n\
                             ━━━━━━━━━━━━━━━━━━━━"
                        );
                        self.notify_user_html(&norm_uid, &msg).await;
                    } else {
                        let backoff_sec = (1i64 << next_attempts.min(6)).min(60);
                        let next_run =
                            (Utc::now() + chrono::Duration::seconds(backoff_sec)).to_rfc3339();
                        let _ = sqlx::query(
                            "UPDATE outbox_jobs SET status = 'PENDING', attempts = ?1, next_run_at = ?2, last_error = ?3, updated_at = ?4 WHERE id = ?5",
                        )
                        .bind(next_attempts)
                        .bind(&next_run)
                        .bind(&err_msg)
                        .bind(&done_now)
                        .bind(id)
                        .execute(&self.pool)
                        .await;
                    }
                }
            }
        }
        processed
    }

    async fn run_query_unknown_order(
        &self,
        user_id: &str,
        binance: &dyn BinanceApi,
        payload: &Value,
    ) -> Result<(), String> {
        let symbol = payload
            .get("symbol")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let cid = payload
            .get("client_order_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let is_close = payload
            .get("is_close")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let trader_id = payload.get("trader_id").and_then(|v| v.as_i64()).unwrap_or(0);
        let sub_pos_id = payload
            .get("sub_pos_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        if symbol.is_empty() || cid.is_empty() {
            return Err("Missing symbol or client_order_id".to_string());
        }

        let res = binance.query_order(&symbol, None, Some(&cid)).await;
        let now_str = Utc::now().to_rfc3339();
        if res.success {
            let st = res
                .data
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_uppercase();
            if st == "FILLED" {
                let exec_qty = res
                    .data
                    .get("executedQty")
                    .and_then(|v| v.as_str())
                    .unwrap_or("0");
                let avg_px = res
                    .data
                    .get("avgPrice")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty() && *s != "0");
                let _ = sqlx::query(
                    "UPDATE copy_trade_orders SET status = 'FILLED', executed_qty = ?1, price = COALESCE(price, ?2), error_message = NULL, updated_at = ?3 WHERE client_order_id = ?4 AND (user_id = ?5 OR (?5 = 'owner' AND user_id = 'default'))",
                )
                .bind(exec_qty)
                .bind(avg_px)
                .bind(&now_str)
                .bind(&cid)
                .bind(user_id)
                .execute(&self.pool)
                .await;
                if is_close && trader_id > 0 {
                    let lock = self.symbol_locks.get_for_user(user_id, &symbol).await;
                    let _guard = lock.lock().await;
                    let open_positions: Vec<crate::models::CopyTradePosition> = sqlx::query(
                        "SELECT * FROM copy_trade_positions WHERE trader_id = ?1 AND binance_symbol = ?2 AND status = 'open' AND is_deleted = 0 AND (user_id = ?3 OR (?3 = 'owner' AND user_id = 'default')) ORDER BY id ASC",
                    )
                    .bind(trader_id)
                    .bind(&symbol)
                    .bind(user_id)
                    .fetch_all(&self.pool)
                    .await
                    .unwrap_or_default()
                    .iter()
                    .map(row_to_copy_position)
                    .collect();
                    let parsed_px = avg_px
                        .and_then(|s| Decimal::from_str(s).ok())
                        .filter(|&p| p > Decimal::ZERO);
                    let parsed_qty = Decimal::from_str(exec_qty)
                        .ok()
                        .filter(|&q| q > Decimal::ZERO);
                    if let (Some(px), Some(qty)) = (parsed_px, parsed_qty) {
                        if !open_positions.is_empty() {
                            let close_side = res
                                .data
                                .get("side")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or_else(|| {
                                    if open_positions[0].side.eq_ignore_ascii_case("short") {
                                        "BUY"
                                    } else {
                                        "SELL"
                                    }
                                });
                            CopyTradeService::close_binance_positions_with_fill(
                                &self.pool,
                                &open_positions,
                                px,
                                close_side,
                                qty,
                                &now_str,
                            )
                            .await;
                        }
                    } else if !open_positions.is_empty() {
                        CopyTradeService::close_flat_binance_positions_with_trades(
                            &self.pool,
                            binance,
                            &open_positions,
                            &symbol,
                            &now_str,
                        )
                        .await;
                    }
                }
                return Ok(());
            } else if matches!(st.as_str(), "CANCELED" | "CANCELLED" | "EXPIRED" | "REJECTED") {
                let _ = sqlx::query(
                    "UPDATE copy_trade_orders SET status = 'FAILED', error_message = ?1, updated_at = ?2 WHERE client_order_id = ?3 AND (user_id = ?4 OR (?4 = 'owner' AND user_id = 'default'))",
                )
                .bind(format!("Order ended with status {st}"))
                .bind(&now_str)
                .bind(&cid)
                .bind(user_id)
                .execute(&self.pool)
                .await;
                if is_close && trader_id > 0 {
                    self.enqueue_for_user(
                        user_id,
                        &format!("retry_close:{trader_id}:{symbol}:{cid}"),
                        "RETRY_CLOSE",
                        json!({ "symbol": symbol, "trader_id": trader_id, "sub_pos_id": sub_pos_id }),
                        6,
                    )
                    .await;
                }
                return Ok(());
            }
            return Err(format!("Order {cid} still in non-terminal status: {st}"));
        }

        let err = res.error.unwrap_or_else(|| "Unknown query_order error".into());
        let missing_on_exchange = err.contains("-2013") || err.contains("Order does not exist");
        if missing_on_exchange {
            let _ = sqlx::query(
                "UPDATE copy_trade_orders SET status = 'FAILED', error_message = ?1, updated_at = ?2 WHERE client_order_id = ?3 AND (user_id = ?4 OR (?4 = 'owner' AND user_id = 'default'))",
            )
            .bind(&err)
            .bind(&now_str)
            .bind(&cid)
            .bind(user_id)
            .execute(&self.pool)
            .await;
            if is_close && trader_id > 0 {
                self.enqueue_for_user(
                    user_id,
                    &format!("retry_close:{trader_id}:{symbol}:{cid}"),
                    "RETRY_CLOSE",
                    json!({ "symbol": symbol, "trader_id": trader_id, "sub_pos_id": sub_pos_id }),
                    6,
                )
                .await;
            }
            return Ok(());
        }

        Err(err)
    }

    async fn run_retry_close(
        &self,
        user_id: &str,
        binance: &dyn BinanceApi,
        job_key: &str,
        payload: &Value,
    ) -> Result<(), String> {
        let symbol = payload
            .get("symbol")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_uppercase();
        let trader_id = payload.get("trader_id").and_then(|v| v.as_i64()).unwrap_or(0);
        let sub_pos_id = payload
            .get("sub_pos_id")
            .and_then(|v| v.as_str())
            .unwrap_or("retry");

        if symbol.is_empty() {
            return Err("Missing symbol in RETRY_CLOSE".to_string());
        }

        let lock = self.symbol_locks.get_for_user(user_id, &symbol).await;
        let _guard = lock.lock().await;

        let pos_list = binance.get_position_risk(Some(&symbol)).await?;
        let mut live_amt = Decimal::ZERO;
        for p in pos_list {
            let amt = p
                .get("positionAmt")
                .and_then(|v| v.as_str())
                .and_then(|s| Decimal::from_str(s.trim()).ok())
                .unwrap_or(Decimal::ZERO);
            if amt != Decimal::ZERO {
                live_amt = amt;
                break;
            }
        }

        let now_str = Utc::now().to_rfc3339();
        if live_amt == Decimal::ZERO {
            if trader_id > 0 {
                let open_positions: Vec<crate::models::CopyTradePosition> = sqlx::query(
                    "SELECT * FROM copy_trade_positions WHERE trader_id = ?1 AND binance_symbol = ?2 AND status = 'open' AND is_deleted = 0 AND (user_id = ?3 OR (?3 = 'owner' AND user_id = 'default')) ORDER BY id ASC",
                )
                .bind(trader_id)
                .bind(&symbol)
                .bind(user_id)
                .fetch_all(&self.pool)
                .await
                .unwrap_or_default()
                .iter()
                .map(row_to_copy_position)
                .collect();
                CopyTradeService::close_flat_binance_positions_with_trades(
                    &self.pool,
                    binance,
                    &open_positions,
                    &symbol,
                    &now_str,
                )
                .await;
            }
            return Ok(());
        }

        let close_side = if live_amt < Decimal::ZERO { "BUY" } else { "SELL" };
        let step_size = binance
            .get_symbol_rules(&symbol)
            .await
            .map(|r| r.step_size)
            .unwrap_or(Decimal::ZERO);
        let mut close_qty = if step_size > Decimal::ZERO {
            format_quantity(live_amt.abs(), step_size)
        } else {
            live_amt.abs()
        };
        if close_qty <= Decimal::ZERO {
            close_qty = live_amt.abs();
        }

        let cid = make_client_order_id("rc", job_key);
        let res = binance
            .place_market_order_with_cid(&symbol, close_side, close_qty, "BOTH", true, Some(&cid))
            .await;

        if res.success {
            let mut avg_px = res
                .data
                .get("avgPrice")
                .and_then(|v| v.as_str())
                .and_then(|s| Decimal::from_str(s).ok())
                .filter(|&p| p > Decimal::ZERO);
            let exec_qty = res
                .data
                .get("executedQty")
                .and_then(|v| v.as_str())
                .and_then(|s| Decimal::from_str(s).ok())
                .filter(|&q| q > Decimal::ZERO)
                .unwrap_or(close_qty);
            let oid = res
                .data
                .get("orderId")
                .map(|v| v.to_string().trim_matches('"').to_string());
            if avg_px.is_none() {
                let q_res = binance
                    .query_order(&symbol, oid.as_deref(), Some(&cid))
                    .await;
                if q_res.success {
                    avg_px = q_res
                        .data
                        .get("avgPrice")
                        .and_then(|v| v.as_str())
                        .and_then(|s| Decimal::from_str(s).ok())
                        .filter(|&p| p > Decimal::ZERO);
                }
            }
            if avg_px.is_none() {
                avg_px = binance.get_symbol_price(&symbol).await;
            }

            if trader_id > 0 {
                let open_positions: Vec<crate::models::CopyTradePosition> = sqlx::query(
                    "SELECT * FROM copy_trade_positions WHERE trader_id = ?1 AND binance_symbol = ?2 AND status = 'open' AND is_deleted = 0 AND (user_id = ?3 OR (?3 = 'owner' AND user_id = 'default')) ORDER BY id ASC",
                )
                .bind(trader_id)
                .bind(&symbol)
                .bind(user_id)
                .fetch_all(&self.pool)
                .await
                .unwrap_or_default()
                .iter()
                .map(row_to_copy_position)
                .collect();
                if let Some(px) = avg_px {
                    CopyTradeService::close_binance_positions_with_fill(
                        &self.pool,
                        &open_positions,
                        px,
                        close_side,
                        exec_qty,
                        &now_str,
                    )
                    .await;
                } else {
                    CopyTradeService::close_flat_binance_positions_with_trades(
                        &self.pool,
                        binance,
                        &open_positions,
                        &symbol,
                        &now_str,
                    )
                    .await;
                }
            }

            let valid_trader_id: Option<i64> = if trader_id > 0 {
                let exists: Option<(i64,)> =
                    sqlx::query_as("SELECT id FROM monitored_traders WHERE id = ?1 LIMIT 1")
                        .bind(trader_id)
                        .fetch_optional(&self.pool)
                        .await
                        .ok()
                        .flatten();
                exists.map(|(id,)| id)
            } else {
                None
            };
            let valid_trader_id = match valid_trader_id {
                Some(id) => Some(id),
                None => sqlx::query_scalar::<_, i64>(
                    "SELECT id FROM monitored_traders WHERE is_deleted = 0 ORDER BY id ASC LIMIT 1",
                )
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten(),
            };

            let db_uid = if user_id == OWNER_USER_ID { "default" } else { user_id };
            if let Some(tid) = valid_trader_id {
                if let Err(err) = sqlx::query(
                    r#"
                    INSERT INTO copy_trade_orders (
                        user_id, trader_id, sub_pos_id, action, binance_symbol,
                        binance_order_id, client_order_id, side, quantity, executed_qty,
                        price, notional_usd, status, raw_response,
                        created_at, updated_at, is_deleted
                    ) VALUES (
                        ?1, ?2, ?3, 'RETRY_CLOSE', ?4,
                        ?5, ?6, ?7, ?8, ?9,
                        ?10, ?11, 'FILLED', ?12,
                        ?13, ?13, 0
                    )
                    "#,
                )
                .bind(db_uid)
                .bind(tid)
                .bind(sub_pos_id)
                .bind(&symbol)
                .bind(oid)
                .bind(&cid)
                .bind(close_side)
                .bind(close_qty.to_string())
                .bind(exec_qty.to_string())
                .bind(avg_px.map(|p| p.to_string()))
                .bind(avg_px.map(|p| (p * exec_qty).to_string()))
                .bind(res.data.to_string())
                .bind(&now_str)
                .execute(&self.pool)
                .await
                {
                    tracing::warn!(symbol = %symbol, trader_id = tid, error = %err, "RETRY_CLOSE order log insert failed");
                }
            } else {
                tracing::warn!(symbol = %symbol, "RETRY_CLOSE skipped copy_trade_orders log: no monitored_traders row exists");
            }

            let msg = format!(
                "✅ <b>【币安自动跟单 - 补偿重试平仓成功】</b>\n\
                 ━━━━━━━━━━━━━━━━━━━━\n\
                 🪙 标的代码: <code>{symbol}</code>\n\
                 🧭 执行方向: <b>{close_side}</b>\n\
                 📊 成交数量: <code>{exec_qty}</code>\n\
                 ━━━━━━━━━━━━━━━━━━━━"
            );
            self.notify_user_html(user_id, &msg).await;
            return Ok(());
        }

        Err(res.error.unwrap_or_else(|| "RETRY_CLOSE failed".to_string()))
    }

    async fn run_retry_cancel(
        &self,
        user_id: &str,
        binance: &dyn BinanceApi,
        payload: &Value,
    ) -> Result<(), String> {
        let symbol = payload
            .get("symbol")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_uppercase();
        let pending_id = payload.get("pending_id").and_then(|v| v.as_i64()).unwrap_or(0);
        let oid = payload.get("order_id").and_then(|v| v.as_str());
        let cid = payload.get("client_order_id").and_then(|v| v.as_str());

        if symbol.is_empty() {
            return Err("Missing symbol in RETRY_CANCEL".to_string());
        }

        let lock = self.symbol_locks.get_for_user(user_id, &symbol).await;
        let _guard = lock.lock().await;

        let res = binance.cancel_order(&symbol, oid, cid).await;
        let missing = res
            .error
            .as_deref()
            .map(|e| e.contains("-2011") || e.contains("Unknown order"))
            .unwrap_or(false);

        if res.success || missing {
            if pending_id > 0 {
                let now_str = Utc::now().to_rfc3339();
                let _ = sqlx::query(
                    "UPDATE copy_trade_pending_orders SET status = 'CANCELLED', updated_at = ?1 WHERE id = ?2 AND status IN ('PENDING', 'PARTIAL') AND (user_id = ?3 OR (?3 = 'owner' AND user_id = 'default'))",
                )
                .bind(&now_str)
                .bind(pending_id)
                .bind(user_id)
                .execute(&self.pool)
                .await;
            }
            return Ok(());
        }

        Err(res.error.unwrap_or_else(|| "RETRY_CANCEL failed".to_string()))
    }
}
