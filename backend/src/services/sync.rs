use std::{collections::HashMap, sync::Arc, time::Duration};

use chrono::Utc;
use sqlx::{Row, SqlitePool};
use tokio::sync::Mutex;

use crate::{
    collectors::{
        binance_lead::BinanceLeadAdapter,
        hyperliquid::HyperliquidAdapter,
        okx::OKXExchangeAdapter,
        okx_ws::OkxWsClient,
    },
    config_store::{BootMode, ConfigStore},
    db::{row_to_event, row_to_position, row_to_trader},
    error::AppError,
    models::{PositionEvent, StandardPositionDTO, TraderPosition},
    plugins::PluginRegistry,
    services::{
        copytrade::CopyTradeService,
        detector::ChangeDetector,
        metrics::MetricsRegistry,
        notifier::{format_gmt8_now, NotifierBackend, NotifyOutcome, StateDeltaEvent},
        user_runtime::UserRuntimeManager,
    },
};

struct ExchangePositionsFetch {
    positions: Vec<StandardPositionDTO>,
    suppress_events: bool,
}

#[derive(Clone, Debug, Default)]
pub struct SyncTickOutcome {
    pub events: Vec<PositionEvent>,
    pub open_positions_count: usize,
    pub max_volatility_pct: f64,
}

pub struct SyncService {
    pool: SqlitePool,
    config: Option<Arc<ConfigStore>>,
    okx: Arc<OKXExchangeAdapter>,
    okx_ws: Arc<OkxWsClient>,
    hyperliquid: Option<Arc<HyperliquidAdapter>>,
    binance_lead: Option<Arc<BinanceLeadAdapter>>,
    plugins: Option<Arc<PluginRegistry>>,
    copytrade: Arc<CopyTradeService>,
    notifier: Arc<dyn NotifierBackend>,
    metrics: Arc<MetricsRegistry>,
    trader_locks: Mutex<HashMap<i64, Arc<Mutex<()>>>>,
    error_streaks: Mutex<HashMap<i64, u32>>,
    last_polled_write: Mutex<HashMap<i64, i64>>,
    state_delta_tx: Option<tokio::sync::broadcast::Sender<StateDeltaEvent>>,
    user_runtimes: Option<Arc<UserRuntimeManager>>,
}

impl SyncService {
    pub fn new(
        pool: SqlitePool,
        okx: Arc<OKXExchangeAdapter>,
        okx_ws: Arc<OkxWsClient>,
        copytrade: Arc<CopyTradeService>,
        notifier: Arc<dyn NotifierBackend>,
        metrics: Arc<MetricsRegistry>,
    ) -> Self {
        Self {
            pool,
            config: None,
            okx,
            okx_ws,
            hyperliquid: None,
            binance_lead: None,
            plugins: None,
            copytrade,
            notifier,
            metrics,
            trader_locks: Mutex::new(HashMap::new()),
            error_streaks: Mutex::new(HashMap::new()),
            last_polled_write: Mutex::new(HashMap::new()),
            state_delta_tx: None,
            user_runtimes: None,
        }
    }

    pub fn with_config(
        pool: SqlitePool,
        config: Arc<ConfigStore>,
        okx: Arc<OKXExchangeAdapter>,
        okx_ws: Arc<OkxWsClient>,
        copytrade: Arc<CopyTradeService>,
        notifier: Arc<dyn NotifierBackend>,
        metrics: Arc<MetricsRegistry>,
    ) -> Self {
        Self {
            pool,
            config: Some(config),
            okx,
            okx_ws,
            hyperliquid: None,
            binance_lead: None,
            plugins: None,
            copytrade,
            notifier,
            metrics,
            trader_locks: Mutex::new(HashMap::new()),
            error_streaks: Mutex::new(HashMap::new()),
            last_polled_write: Mutex::new(HashMap::new()),
            state_delta_tx: None,
            user_runtimes: None,
        }
    }

    pub fn with_user_runtimes(mut self, runtimes: Arc<UserRuntimeManager>) -> Self {
        self.user_runtimes = Some(runtimes);
        self
    }

    async fn dispatch_copytrade_for_all_users(
        &self,
        ev: &PositionEvent,
        trader_unique_code: &str,
        trader_name: &str,
    ) {
        self.copytrade
            .process_event(ev, trader_unique_code, trader_name)
            .await;

        let Some(ref runtimes) = self.user_runtimes else {
            return;
        };

        let is_exit = matches!(ev.event_type.as_str(), "CLOSE" | "REDUCE");
        let member_ids: Vec<String> = if is_exit {
            sqlx::query_scalar::<_, String>(
                r#"
                SELECT DISTINCT u.id
                FROM users u
                WHERE u.status = 'active' AND u.role != 'owner'
                  AND (
                    EXISTS (
                        SELECT 1 FROM trader_subscriptions s
                        JOIN user_configs c ON c.user_id = u.id AND c.key = 'copytrade.strategy'
                        WHERE s.user_id = u.id AND s.trader_id = ?1 AND s.is_active = 1
                    )
                    OR EXISTS (
                        SELECT 1 FROM copy_trade_positions p
                        WHERE p.user_id = u.id AND p.trader_id = ?1 AND p.status = 'open' AND p.is_deleted = 0
                    )
                  )
                "#,
            )
            .bind(ev.trader_id)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default()
        } else {
            sqlx::query_scalar::<_, String>(
                r#"
                SELECT DISTINCT u.id
                FROM users u
                JOIN trader_subscriptions s ON s.user_id = u.id AND s.trader_id = ?1 AND s.is_active = 1
                JOIN user_configs c ON c.user_id = u.id AND c.key = 'copytrade.strategy'
                WHERE u.status = 'active' AND u.role != 'owner'
                "#,
            )
            .bind(ev.trader_id)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default()
        };

        if member_ids.is_empty() {
            return;
        }

        let futs = member_ids.into_iter().map(|uid| async move {
            if let Some(member_ct) = runtimes.get_or_build_copytrade(&uid).await {
                member_ct
                    .process_event(ev, trader_unique_code, trader_name)
                    .await;
            }
        });
        futures::future::join_all(futs).await;
    }

    pub fn with_hyperliquid(
        mut self,
        hyperliquid: Arc<HyperliquidAdapter>,
        plugins: Arc<PluginRegistry>,
    ) -> Self {
        self.hyperliquid = Some(hyperliquid);
        self.plugins = Some(plugins);
        self
    }

    pub fn with_binance_lead(mut self, binance_lead: Arc<BinanceLeadAdapter>) -> Self {
        self.binance_lead = Some(binance_lead);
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

    async fn fetch_positions_for_exchange(
        &self,
        exchange_lc: &str,
        unique_code: &str,
    ) -> Result<Option<ExchangePositionsFetch>, AppError> {
        match exchange_lc {
            "webhook" => Ok(None),
            "hyperliquid" => {
                let Some(ref hl) = self.hyperliquid else {
                    return Ok(None);
                };
                hl.get_current_positions(unique_code)
                    .await
                    .map(|positions| Some(ExchangePositionsFetch {
                        positions,
                        suppress_events: false,
                    }))
            }
            "binance" | "binance_lead" => {
                let Some(ref bn) = self.binance_lead else {
                    return Ok(None);
                };
                bn.get_current_positions_with_meta(unique_code)
                    .await
                    .map(|res| Some(ExchangePositionsFetch {
                        positions: res.positions,
                        suppress_events: res.recalibrated,
                    }))
            }
            _ => self
                .okx
                .get_current_positions(unique_code)
                .await
                .map(|positions| Some(ExchangePositionsFetch {
                    positions,
                    suppress_events: false,
                })),
        }
    }

    async fn get_trader_lock(&self, trader_id: i64) -> Arc<Mutex<()>> {
        let mut map = self.trader_locks.lock().await;
        map.entry(trader_id)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn exchange_label(exchange_lc: &str) -> &'static str {
        match exchange_lc {
            "binance" | "binance_lead" => "Binance",
            "hyperliquid" => "Hyperliquid",
            _ => "OKX",
        }
    }

    async fn record_poll_error(
        &self,
        trader_id: i64,
        display_no: i64,
        exchange_lc: &str,
        trader_name: &str,
        err_msg: &str,
    ) {
        self.metrics.inc_okx_poll_error();
        let streak = {
            let mut map = self.error_streaks.lock().await;
            let entry = map.entry(trader_id).or_insert(0);
            *entry = entry.saturating_add(1);
            *entry
        };
        let now_str = Utc::now().to_rfc3339();
        let _ = sqlx::query(
            "UPDATE monitored_traders SET consecutive_errors = ?1, last_error = ?2, updated_at = ?3 WHERE id = ?4",
        )
        .bind(streak as i64)
        .bind(err_msg)
        .bind(&now_str)
        .bind(trader_id)
        .execute(&self.pool)
        .await;

        if streak >= 3 {
            let label = Self::exchange_label(exchange_lc);
            let msg = format!(
                "⚠️ <b>【信号源告警 - {label} 轮询连续异常】</b>\n\
                 ━━━━━━━━━━━━━━━━━━━━\n\
                 👤 交易员: <b>{trader_name}</b> (#{display_no})\n\
                 🔁 连续失败: <b>{streak} 次</b>\n\
                 🚨 最近错误: <code>{err_msg}</code>\n\
                 ⏱ 告警时间: {} (GMT+8)\n\
                 ━━━━━━━━━━━━━━━━━━━━",
                format_gmt8_now()
            );
            self.notifier
                .send_alert_with_cooldown(&format!("{exchange_lc}_poll_err_{trader_id}"), 300, &msg)
                .await;
        }
    }

    async fn clear_poll_error(
        &self,
        trader_id: i64,
        display_no: i64,
        exchange_lc: &str,
        trader_name: &str,
    ) {
        let prev_streak = {
            let mut map = self.error_streaks.lock().await;
            map.remove(&trader_id).unwrap_or(0)
        };
        if prev_streak > 0 {
            let now_str = Utc::now().to_rfc3339();
            let _ = sqlx::query(
                "UPDATE monitored_traders SET consecutive_errors = 0, last_error = NULL, updated_at = ?1 WHERE id = ?2",
            )
            .bind(&now_str)
            .bind(trader_id)
            .execute(&self.pool)
            .await;

            if prev_streak >= 3 {
                let label = Self::exchange_label(exchange_lc);
                let msg = format!(
                    "✅ <b>【信号源恢复 - {label} 轮询正常】</b>\n\
                     👤 交易员: <b>{trader_name}</b> (#{display_no}) 已恢复正常仓位抓取（此前连续异常 {prev_streak} 次）。\n\
                     ⏱ 恢复时间: {} (GMT+8)",
                    format_gmt8_now()
                );
                self.notifier
                    .send_alert_with_cooldown(&format!("{exchange_lc}_poll_ok_{trader_id}"), 60, &msg)
                    .await;
            }
        }
    }

    pub async fn sync_trader_positions(&self, trader_id: i64) -> Vec<PositionEvent> {
        self.sync_trader_positions_detailed(trader_id).await.events
    }

    pub async fn sync_trader_positions_detailed(&self, trader_id: i64) -> SyncTickOutcome {
        if self.config.as_ref().map(|c| c.boot_mode()) == Some(BootMode::SetupRequired) {
            return SyncTickOutcome::default();
        }

        let tlock = self.get_trader_lock(trader_id).await;
        let _trader_guard = tlock.lock().await;

        let trader_row = sqlx::query(
            "SELECT * FROM monitored_traders WHERE id = ?1 AND is_deleted = 0 LIMIT 1",
        )
        .bind(trader_id)
        .fetch_optional(&self.pool)
        .await;

        let Ok(Some(row)) = trader_row else {
            return SyncTickOutcome::default();
        };
        let trader = row_to_trader(&row);
        if !trader.is_active {
            return SyncTickOutcome::default();
        }

        let trader_name = if trader.nick_name.trim().is_empty() {
            trader.unique_code.clone()
        } else {
            trader.nick_name.clone()
        };

        // 1. Dispatch position fetch by signal source exchange outside DB transaction
        let exchange_lc = trader.exchange.trim().to_ascii_lowercase();
        let display_no = trader.slot_no.unwrap_or(trader_id);
        let (mut current_positions, mut suppress_events) = match self
            .fetch_positions_for_exchange(&exchange_lc, &trader.unique_code)
            .await
        {
            Ok(Some(fetched)) => (fetched.positions, fetched.suppress_events),
            Ok(None) => return SyncTickOutcome::default(),
            Err(err) => {
                let err_str = err.to_string();
                if exchange_lc == "okx" && err_str.contains("OKX_API_KEY is not configured") {
                    tracing::debug!(
                        trader_id,
                        unique_code = %trader.unique_code,
                        "Skipping OKX Orbit poll error alert: OKX API credentials not configured yet"
                    );
                    return SyncTickOutcome::default();
                }
                tracing::error!(
                    trader_id,
                    exchange = %exchange_lc,
                    unique_code = %trader.unique_code,
                    error = %err_str,
                    "Failed to fetch trader positions"
                );
                self.record_poll_error(trader_id, display_no, &exchange_lc, &trader_name, &err_str).await;
                return SyncTickOutcome::default();
            }
        };

        // Guard against transient bulk-empty responses when >= 2 positions were open
        if current_positions.is_empty() {
            let prev_open_count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM trader_positions WHERE trader_id = ?1 AND sub_pos_status = 'open' AND is_deleted = 0",
            )
            .bind(trader_id)
            .fetch_one(&self.pool)
            .await
            .unwrap_or(0);

            if prev_open_count >= 2 {
                tokio::time::sleep(Duration::from_millis(1500)).await;
                match self
                    .fetch_positions_for_exchange(&exchange_lc, &trader.unique_code)
                    .await
                {
                    Ok(Some(rechecked)) => {
                        if !rechecked.positions.is_empty() {
                            tracing::warn!(
                                trader_id,
                                exchange = %exchange_lc,
                                prev_open_count,
                                recovered_count = rechecked.positions.len(),
                                "Transient empty position list recovered on recheck"
                            );
                            current_positions = rechecked.positions;
                            suppress_events |= rechecked.suppress_events;
                        }
                    }
                    Ok(None) => return SyncTickOutcome::default(),
                    Err(err) => {
                        let err_str = err.to_string();
                        tracing::warn!(
                            trader_id,
                            exchange = %exchange_lc,
                            error = %err_str,
                            "Recheck after empty position list failed; aborting sync to prevent false CLOSE"
                        );
                        self.record_poll_error(trader_id, display_no, &exchange_lc, &trader_name, &err_str).await;
                        return SyncTickOutcome::default();
                    }
                }
            }
        }

        self.clear_poll_error(trader_id, display_no, &exchange_lc, &trader_name).await;

        let active_insts: Vec<String> = current_positions
            .iter()
            .map(|p| p.inst_id.clone())
            .collect();
        let open_positions_count = current_positions.len();
        if !active_insts.is_empty() && exchange_lc == "okx" {
            self.okx_ws.ensure_subscribed(&active_insts).await;
        }
        let mut ws_price_cache: HashMap<String, rust_decimal::Decimal> = HashMap::new();
        let mut max_volatility_pct: f64 = 0.0;
        for inst in &active_insts {
            if let Some(px) = self.okx_ws.get_price(inst).await {
                ws_price_cache.insert(inst.clone(), px);
            }
            let vol = self.okx_ws.get_recent_move_pct(inst).await;
            if vol > max_volatility_pct {
                max_volatility_pct = vol;
            }
        }

        let now_ts = Utc::now().timestamp();
        let should_update_last_polled = {
            let map = self.last_polled_write.lock().await;
            map.get(&trader_id)
                .map(|last| now_ts - *last >= 30)
                .unwrap_or(true)
        };

        // 2. Read previous positions outside write lock first; skip empty writes when unchanged
        let existing_rows = sqlx::query(
            "SELECT * FROM trader_positions WHERE trader_id = ?1 AND is_deleted = 0",
        )
        .bind(trader_id)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let all_db_positions: HashMap<String, TraderPosition> = existing_rows
            .iter()
            .map(row_to_position)
            .map(|p| (p.sub_pos_id.clone(), p))
            .collect();

        let previous_open: HashMap<String, TraderPosition> = all_db_positions
            .iter()
            .filter(|(_, p)| p.sub_pos_status == "open")
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();

        let is_initial_baseline = trader.last_polled_at.is_none() && all_db_positions.is_empty();
        let should_suppress_events = is_initial_baseline || suppress_events;

        let (mut change_events, closed_sub_pos_ids) =
            ChangeDetector::detect_changes(trader_id, &previous_open, &current_positions);

        if should_suppress_events && !change_events.is_empty() {
            tracing::info!(
                trader_id,
                exchange = %exchange_lc,
                is_initial_baseline,
                recalibrated = suppress_events,
                suppressed_count = change_events.len(),
                "Suppressing position change alerts during initial baseline sync or ledger recalibration"
            );
            change_events.clear();
        }

        let positions_to_upsert: Vec<(&crate::models::StandardPositionDTO, bool, String)> =
            current_positions
                .iter()
                .filter_map(|pos| {
                    if let Some(prev) = all_db_positions.get(&pos.sub_pos_id) {
                        let unchanged = prev.sub_pos_status == "open"
                            && prev.open_avg_px == pos.open_avg_px
                            && prev.open_time == pos.open_time
                            && prev.leverage == pos.leverage
                            && prev.margin_mode == pos.margin_mode
                            && prev.pos_side == pos.pos_side
                            && prev.raw_data == pos.raw_data;
                        if unchanged {
                            None
                        } else {
                            Some((pos, true, pos.raw_data.to_string()))
                        }
                    } else {
                        Some((pos, false, pos.raw_data.to_string()))
                    }
                })
                .collect();

        let has_db_mutations = !closed_sub_pos_ids.is_empty()
            || !positions_to_upsert.is_empty()
            || !change_events.is_empty();

        if !has_db_mutations && !should_update_last_polled {
            return SyncTickOutcome {
                events: vec![],
                open_positions_count,
                max_volatility_pct,
            };
        }

        let mut persisted_events: Vec<PositionEvent> = Vec::new();
        let mut dedup_fallback_closes: Vec<PositionEvent> = Vec::new();
        let now_dt = Utc::now();
        let now_str = now_dt.to_rfc3339();
        let now_ms = now_dt.timestamp_millis();

        let mut closed_enrichments: HashMap<String, (String, String)> = HashMap::new();
        let mut closed_exit_prices: HashMap<String, (rust_decimal::Decimal, &'static str)> =
            HashMap::new();
        let mut closed_raw_snapshots: HashMap<String, serde_json::Value> = HashMap::new();
        if !closed_sub_pos_ids.is_empty() {
            let bn_closed_history = if exchange_lc == "binance_lead" {
                match &self.binance_lead {
                    Some(bn_lead) => {
                        bn_lead
                            .get_or_fetch_position_history(&trader.unique_code, true)
                            .await
                    }
                    None => Vec::new(),
                }
            } else {
                Vec::new()
            };

            for closed_id in &closed_sub_pos_ids {
                let Some(orig) = previous_open.get(closed_id) else {
                    continue;
                };
                let mut prev = orig.clone();
                prev.updated_at = now_dt;
                prev.sub_pos_status = "closed".to_string();

                let matched_bn = if exchange_lc == "binance_lead" {
                    crate::collectors::binance_lead::match_closed_position(&prev, &bn_closed_history)
                } else {
                    None
                };

                if let Some(matched) = matched_bn {
                    crate::collectors::binance_lead::apply_closed_history_to_position(
                        &mut prev, matched,
                    );
                    if matched.avg_close_price > rust_decimal::Decimal::ZERO {
                        closed_exit_prices.insert(
                            closed_id.clone(),
                            (
                                matched.avg_close_price.round_dp(6).normalize(),
                                "position_history",
                            ),
                        );
                    }
                } else {
                    if exchange_lc == "hyperliquid" {
                        crate::collectors::hyperliquid::normalize_hl_raw_data(&mut prev.raw_data);
                    }
                    let has_pnl = ["upl", "pnl"].iter().any(|k| {
                        prev.raw_data
                            .get(*k)
                            .map(|v| {
                                !v.is_null()
                                    && v.as_str().map(|s| !s.trim().is_empty()).unwrap_or(true)
                            })
                            .unwrap_or(false)
                    });
                    let okx_inst =
                        crate::services::sentinels::symbol_to_okx_inst_id(&prev.inst_id);
                    let live_px_opt = self
                        .okx_ws
                        .get_price(&okx_inst)
                        .await
                        .filter(|p| *p > rust_decimal::Decimal::ZERO);
                    if !has_pnl {
                        if let Some(px) = live_px_opt {
                            use std::str::FromStr;
                            let qty = prev
                                .raw_data
                                .get("pos")
                                .or_else(|| prev.raw_data.get("subPos"))
                                .and_then(|v| {
                                    if let Some(s) = v.as_str() {
                                        rust_decimal::Decimal::from_str(s.trim()).ok()
                                    } else if v.is_number() {
                                        rust_decimal::Decimal::from_str(&v.to_string()).ok()
                                    } else {
                                        None
                                    }
                                })
                                .map(|d| d.abs())
                                .unwrap_or(rust_decimal::Decimal::ZERO);
                            let open_px = prev.open_avg_px;
                            let lev = if prev.leverage > rust_decimal::Decimal::ZERO {
                                prev.leverage
                            } else {
                                rust_decimal::Decimal::ONE
                            };
                            let notional = qty * px;
                            let margin = if lev > rust_decimal::Decimal::ZERO {
                                notional / lev
                            } else {
                                rust_decimal::Decimal::ZERO
                            };
                            let is_long = prev.pos_side.eq_ignore_ascii_case("long");
                            let upl = if open_px > rust_decimal::Decimal::ZERO
                                && qty > rust_decimal::Decimal::ZERO
                            {
                                if is_long {
                                    (px - open_px) * qty
                                } else {
                                    (open_px - px) * qty
                                }
                            } else {
                                rust_decimal::Decimal::ZERO
                            };
                            let upl_ratio = if margin > rust_decimal::Decimal::ZERO {
                                upl / margin
                            } else {
                                rust_decimal::Decimal::ZERO
                            };
                            let clean_px = px.round_dp(6).normalize();
                            closed_exit_prices.insert(closed_id.clone(), (clean_px, "ws_live"));
                            if let Some(obj) = prev.raw_data.as_object_mut() {
                                let px_str = clean_px.to_string();
                                let upl_str = upl.round_dp(4).normalize().to_string();
                                obj.insert("closePx".to_string(), serde_json::json!(px_str));
                                obj.insert("markPx".to_string(), serde_json::json!(px_str));
                                obj.insert(
                                    "notionalUsd".to_string(),
                                    serde_json::json!(notional.round_dp(2).to_string()),
                                );
                                obj.insert(
                                    "margin".to_string(),
                                    serde_json::json!(margin.round_dp(2).to_string()),
                                );
                                obj.insert("upl".to_string(), serde_json::json!(upl_str));
                                obj.insert("pnl".to_string(), serde_json::json!(upl_str));
                                obj.insert(
                                    "uplRatio".to_string(),
                                    serde_json::json!(upl_ratio.round_dp(6).normalize().to_string()),
                                );
                                obj.entry("closedTime".to_string())
                                    .or_insert_with(|| serde_json::json!(now_ms));
                                if exchange_lc == "binance_lead" {
                                    obj.insert(
                                        "pnlEstimated".to_string(),
                                        serde_json::json!(true),
                                    );
                                }
                            }
                        }
                    } else if let Some(obj) = prev.raw_data.as_object_mut() {
                        obj.entry("closedTime".to_string())
                            .or_insert_with(|| serde_json::json!(now_ms));
                        let has_close_px = obj
                            .get("closePx")
                            .map(|v| {
                                !v.is_null()
                                    && v.as_str().map(|s| !s.trim().is_empty()).unwrap_or(true)
                            })
                            .unwrap_or(false);
                        if !has_close_px {
                            if let Some(live_px) = live_px_opt {
                                let clean_px = live_px.round_dp(6).normalize();
                                obj.insert(
                                    "closePx".to_string(),
                                    serde_json::json!(clean_px.to_string()),
                                );
                                closed_exit_prices
                                    .insert(closed_id.clone(), (clean_px, "ws_live"));
                            } else if let Some(fallback_px) =
                                obj.get("markPx").or_else(|| obj.get("last")).cloned()
                            {
                                obj.insert("closePx".to_string(), fallback_px.clone());
                                use std::str::FromStr;
                                let parsed_px = fallback_px
                                    .as_str()
                                    .and_then(|s| rust_decimal::Decimal::from_str(s.trim()).ok())
                                    .or_else(|| {
                                        fallback_px.is_number().then(|| {
                                            rust_decimal::Decimal::from_str(
                                                &fallback_px.to_string(),
                                            )
                                            .ok()
                                        })?
                                    });
                                if let Some(px) =
                                    parsed_px.filter(|&d| d > rust_decimal::Decimal::ZERO)
                                {
                                    closed_exit_prices.insert(
                                        closed_id.clone(),
                                        (px.round_dp(6).normalize(), "last_mark"),
                                    );
                                }
                            }
                        }
                    }
                }

                closed_raw_snapshots.insert(closed_id.clone(), prev.raw_data.clone());
                if prev.raw_data != orig.raw_data || prev.leverage != orig.leverage {
                    closed_enrichments.insert(
                        closed_id.clone(),
                        (prev.raw_data.to_string(), prev.leverage.to_string()),
                    );
                }
            }
        }

        // Refine CLOSE / REDUCE / fallback-ADD trigger_price using real exit or live WS price
        for item in &mut change_events {
            if item.event_type == "CLOSE" {
                if let Some(&(exit_px, src)) = closed_exit_prices.get(&item.sub_pos_id) {
                    if exit_px > rust_decimal::Decimal::ZERO {
                        item.trigger_price = exit_px;
                        item.current_price = Some(exit_px);
                        if !item.raw_data.is_object() {
                            item.raw_data = serde_json::json!({});
                        }
                        if let Some(obj) = item.raw_data.as_object_mut() {
                            obj.insert(
                                "closePx".to_string(),
                                serde_json::json!(exit_px.to_string()),
                            );
                            obj.insert(
                                "trigger_price_source".to_string(),
                                serde_json::json!(src),
                            );
                            if let Some(snap) = closed_raw_snapshots.get(&item.sub_pos_id) {
                                for k in ["upl", "pnl", "uplRatio"] {
                                    if let Some(v) = snap.get(k) {
                                        obj.insert(k.to_string(), v.clone());
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                let is_fallback_add = item.event_type == "ADD"
                    && item
                        .raw_data
                        .get("trigger_price_source")
                        .and_then(|v| v.as_str())
                        == Some("open_avg_fallback");
                if item.event_type == "REDUCE" || is_fallback_add {
                    let okx_inst =
                        crate::services::sentinels::symbol_to_okx_inst_id(&item.inst_id);
                    if let Some(live_px) = self
                        .okx_ws
                        .get_price(&okx_inst)
                        .await
                        .filter(|p| *p > rust_decimal::Decimal::ZERO)
                    {
                        let clean = live_px.round_dp(6).normalize();
                        item.trigger_price = clean;
                        item.current_price = Some(clean);
                        if let Some(obj) = item.raw_data.as_object_mut() {
                            obj.insert(
                                "trigger_price_source".to_string(),
                                serde_json::json!("ws_live"),
                            );
                        }
                    }
                }
            }
        }

        if !has_db_mutations {
            let _ = sqlx::query(
                "UPDATE monitored_traders SET last_polled_at = ?1, updated_at = ?1 WHERE id = ?2",
            )
            .bind(&now_str)
            .bind(trader_id)
            .execute(&self.pool)
            .await;
            self.last_polled_write.lock().await.insert(trader_id, now_ts);
            return SyncTickOutcome {
                events: vec![],
                open_positions_count,
                max_volatility_pct,
            };
        }

        let Ok(mut tx) = self.pool.begin().await else {
            return SyncTickOutcome {
                events: vec![],
                open_positions_count,
                max_volatility_pct,
            };
        };

        for closed_id in &closed_sub_pos_ids {
            if let Some((raw_str, lev_str)) = closed_enrichments.get(closed_id) {
                let _ = sqlx::query(
                    "UPDATE trader_positions SET sub_pos_status = 'closed', raw_data = ?1, leverage = ?2, updated_at = ?3 WHERE trader_id = ?4 AND sub_pos_id = ?5",
                )
                .bind(raw_str)
                .bind(lev_str)
                .bind(&now_str)
                .bind(trader_id)
                .bind(closed_id)
                .execute(&mut *tx)
                .await;
            } else {
                let _ = sqlx::query(
                    "UPDATE trader_positions SET sub_pos_status = 'closed', updated_at = ?1 WHERE trader_id = ?2 AND sub_pos_id = ?3",
                )
                .bind(&now_str)
                .bind(trader_id)
                .bind(closed_id)
                .execute(&mut *tx)
                .await;
            }
        }

        for (pos, exists, raw_str) in &positions_to_upsert {
            if *exists {
                let _ = sqlx::query(
                    r#"
                    UPDATE trader_positions
                    SET sub_pos_status = 'open', open_avg_px = ?1, open_time = ?2,
                        leverage = ?3, margin_mode = ?4, pos_side = ?5,
                        raw_data = ?6, updated_at = ?7
                    WHERE trader_id = ?8 AND sub_pos_id = ?9
                    "#,
                )
                .bind(pos.open_avg_px.to_string())
                .bind(pos.open_time)
                .bind(pos.leverage.to_string())
                .bind(&pos.margin_mode)
                .bind(&pos.pos_side)
                .bind(raw_str)
                .bind(&now_str)
                .bind(trader_id)
                .bind(&pos.sub_pos_id)
                .execute(&mut *tx)
                .await;
            } else {
                let _ = sqlx::query(
                    r#"
                    INSERT INTO trader_positions (
                        user_id, trader_id, sub_pos_id, inst_id, pos_side,
                        open_avg_px, open_time, sub_pos_status, margin_mode,
                        leverage, raw_data, created_at, updated_at, is_deleted
                    ) VALUES (
                        'default', ?1, ?2, ?3, ?4,
                        ?5, ?6, 'open', ?7,
                        ?8, ?9, ?10, ?10, 0
                    )
                    "#,
                )
                .bind(trader_id)
                .bind(&pos.sub_pos_id)
                .bind(&pos.inst_id)
                .bind(&pos.pos_side)
                .bind(pos.open_avg_px.to_string())
                .bind(pos.open_time)
                .bind(&pos.margin_mode)
                .bind(pos.leverage.to_string())
                .bind(raw_str)
                .bind(&now_str)
                .execute(&mut *tx)
                .await;
            }
        }

        for item in change_events {
            let exists: Option<(i64,)> =
                sqlx::query_as("SELECT id FROM position_events WHERE dedup_id = ?1 LIMIT 1")
                    .bind(&item.dedup_id)
                    .fetch_optional(&mut *tx)
                    .await
                    .ok()
                    .flatten();
            if exists.is_some() {
                tracing::warn!(
                    trader_id,
                    sub_pos_id = %item.sub_pos_id,
                    event_type = %item.event_type,
                    "Event dedup_id already exists in position_events"
                );
                if item.event_type == "CLOSE" {
                    dedup_fallback_closes.push(PositionEvent {
                        id: 0,
                        dedup_id: item.dedup_id.clone(),
                        trader_id,
                        sub_pos_id: item.sub_pos_id.clone(),
                        event_type: item.event_type.clone(),
                        inst_id: item.inst_id.clone(),
                        pos_side: item.pos_side.clone(),
                        trigger_price: item.trigger_price,
                        current_price: item.current_price,
                        pos_size: item.pos_size,
                        raw_data: Some(item.raw_data.clone()),
                        notify_status: "SKIPPED_DEDUP".to_string(),
                        notify_error: None,
                        sent_at: None,
                        created_at: Utc::now(),
                    });
                }
                continue;
            }

            let raw_str = item.raw_data.to_string();
            let res = sqlx::query(
                r#"
                INSERT INTO position_events (
                    user_id, dedup_id, trader_id, sub_pos_id, event_type,
                    inst_id, pos_side, trigger_price, current_price, pos_size, raw_data,
                    notify_status, created_at, updated_at, is_deleted
                ) VALUES (
                    'default', ?1, ?2, ?3, ?4,
                    ?5, ?6, ?7, ?8, ?9, ?10,
                    'PENDING', ?11, ?11, 0
                ) RETURNING *
                "#,
            )
            .bind(&item.dedup_id)
            .bind(trader_id)
            .bind(&item.sub_pos_id)
            .bind(&item.event_type)
            .bind(&item.inst_id)
            .bind(&item.pos_side)
            .bind(item.trigger_price.to_string())
            .bind(item.current_price.map(|d| d.to_string()))
            .bind(item.pos_size.map(|d| d.to_string()))
            .bind(&raw_str)
            .bind(&now_str)
            .fetch_one(&mut *tx)
            .await;

            if let Ok(ev_row) = res {
                let ev = row_to_event(&ev_row);
                persisted_events.push(ev);
            }
        }

        let _ = sqlx::query(
            "UPDATE monitored_traders SET last_polled_at = ?1, updated_at = ?1 WHERE id = ?2",
        )
        .bind(&now_str)
        .bind(trader_id)
        .execute(&mut *tx)
        .await;

        if tx.commit().await.is_err() {
            return SyncTickOutcome {
                events: vec![],
                open_positions_count,
                max_volatility_pct,
            };
        }
        self.last_polled_write.lock().await.insert(trader_id, now_ts);

        // 3. Dispatch copy-trading + in-app alert outside DB transaction
        for ev in &dedup_fallback_closes {
            self.dispatch_copytrade_for_all_users(ev, &trader.unique_code, &trader_name)
                .await;
        }

        for ev in &persisted_events {
            if let Some(age_sec) = CopyTradeService::get_signal_age_seconds(ev, None) {
                let ms = (age_sec.clamp(0.0, 600.0) * 1000.0).round() as u64;
                self.metrics.record_signal_latency_ms(ms);
            }
            self.dispatch_copytrade_for_all_users(ev, &trader.unique_code, &trader_name)
                .await;

            let subs = sqlx::query(
                r#"
                SELECT s.user_id, s.alert_enabled, COALESCE(NULLIF(s.alias, ''), ?2) AS display_name
                FROM trader_subscriptions s
                INNER JOIN users u ON u.id = s.user_id
                WHERE s.trader_id = ?1 AND s.is_active = 1 AND u.status = 'active'
                "#,
            )
            .bind(trader_id)
            .bind(&trader_name)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default();

            let outcome = if subs.is_empty() {
                // Fallback for standalone unit tests / unmigrated rows without trader_subscriptions
                let res = self
                    .notifier
                    .send_position_event_outcome(ev, &trader_name, &trader.exchange)
                    .await;
                self.emit_delta("traders", "sync", None);
                self.emit_delta("notifications", "created", None);
                res
            } else {
                let title = format!("{} · {}", ev.event_type, ev.inst_id);
                let body = format!(
                    "{} {} @ {}",
                    ev.pos_side.to_uppercase(),
                    ev.event_type,
                    ev.trigger_price
                );
                let severity = if ev.event_type == "CLOSE" {
                    "warning"
                } else {
                    "info"
                };
                let mut sent_any = false;
                for sr in subs {
                    let uid: String = sr.get("user_id");
                    let alert_on: i64 = sr.try_get("alert_enabled").unwrap_or(1);
                    let display_name: String = sr
                        .try_get::<String, _>("display_name")
                        .unwrap_or_else(|_| trader_name.clone());
                    if alert_on != 0 {
                        let full_title = format!("{display_name} · {title}");
                        let res = self
                            .notifier
                            .send_user_structured_alert(&uid, "signal", severity, &full_title, &body)
                            .await;
                        if res == NotifyOutcome::Sent {
                            sent_any = true;
                        }
                    }
                    if let Some(ref tx) = self.state_delta_tx {
                        let _ = tx.send(StateDeltaEvent::for_user(&uid, "traders", "sync", None));
                        if alert_on != 0 {
                            let _ = tx.send(StateDeltaEvent::for_user(
                                &uid,
                                "notifications",
                                "created",
                                None,
                            ));
                        }
                    }
                }
                if sent_any {
                    NotifyOutcome::Sent
                } else {
                    NotifyOutcome::Suppressed
                }
            };
            let sent_now = Utc::now().to_rfc3339();
            let (status_str, err_opt, sent_at_opt) = match outcome {
                NotifyOutcome::Sent => ("SENT", None, Some(sent_now.as_str())),
                NotifyOutcome::Suppressed => (
                    "SUPPRESSED",
                    Some("Suppressed by alert preferences"),
                    None,
                ),
                NotifyOutcome::Failed => ("FAILED", Some("Notification dispatch failed"), None),
            };

            let _ = sqlx::query(
                "UPDATE position_events SET notify_status = ?1, sent_at = ?2, notify_error = ?3, updated_at = ?4 WHERE id = ?5",
            )
            .bind(status_str)
            .bind(sent_at_opt)
            .bind(err_opt)
            .bind(&sent_now)
            .bind(ev.id)
            .execute(&self.pool)
            .await;
        }

        if !persisted_events.is_empty() {
            crate::db::prune_position_events(&self.pool, 20).await;
        }

        SyncTickOutcome {
            events: persisted_events,
            open_positions_count,
            max_volatility_pct,
        }
    }
}
