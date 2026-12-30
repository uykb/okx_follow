use std::{
    collections::{HashMap, HashSet},
    str::FromStr,
    sync::Arc,
    time::Duration,
};

use chrono::Utc;
use rust_decimal::Decimal;
use serde_json::{json, Value};
use sqlx::{Row, SqlitePool};
use tokio::sync::Mutex;
use tokio::time::sleep;

use crate::{
    collectors::{
        binance::{
            calculate_order_quantity, format_price, format_quantity, make_client_order_id,
            BinanceApi, OrderExecutionResult,
        },
        binance_lead::BinanceLeadAdapter,
        hyperliquid::HyperliquidAdapter,
        okx::OKXExchangeAdapter,
        okx_ws::OkxWsClient,
    },
    config::Settings,
    db::{row_to_copy_position, row_to_trader},
    models::{CopyTradePosition, PositionEvent},
    services::{
        detector::ChangeDetector,
        execution_router::{
            is_position_side_mismatch, ExecutionRequest, ExecutionRouter, VENUE_BINANCE_FUTURES,
            VENUE_HYPERLIQUID, VENUE_OKX_SWAP,
        },
        locks::SymbolLockRegistry,
        metrics::MetricsRegistry,
        notifier::{
            infer_severity_and_category, split_title_and_body, strip_html_tags, NotifierBackend,
            StateDeltaEvent,
        },
        outbox::OutboxWorker,
        pending::PendingOrderService,
        risk::{RiskEngine, RiskVerdict},
        rules::{CopyRuleEngine, RuleVerdict},
    },
};

pub struct CopyTradeService {
    user_id: String,
    pool: SqlitePool,
    config: Arc<crate::config_store::ConfigStore>,
    okx: Arc<OKXExchangeAdapter>,
    okx_ws: Arc<OkxWsClient>,
    hyperliquid: Option<Arc<HyperliquidAdapter>>,
    binance_lead: Option<Arc<BinanceLeadAdapter>>,
    binance: Arc<dyn BinanceApi>,
    notifier: Arc<dyn NotifierBackend>,
    pending_service: Arc<PendingOrderService>,
    symbol_locks: Arc<SymbolLockRegistry>,
    risk: Arc<RiskEngine>,
    outbox: Arc<OutboxWorker>,
    rules: Arc<CopyRuleEngine>,
    metrics: Arc<MetricsRegistry>,
    execution_router: Option<Arc<ExecutionRouter>>,
    state_delta_tx: Option<tokio::sync::broadcast::Sender<StateDeltaEvent>>,
    orphan_strikes: Mutex<HashMap<(i64, String), u8>>,
}

impl CopyTradeService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        pool: SqlitePool,
        settings: Settings,
        okx: Arc<OKXExchangeAdapter>,
        okx_ws: Arc<OkxWsClient>,
        binance: Arc<dyn BinanceApi>,
        notifier: Arc<dyn NotifierBackend>,
        pending_service: Arc<PendingOrderService>,
        symbol_locks: Arc<SymbolLockRegistry>,
        risk: Arc<RiskEngine>,
        outbox: Arc<OutboxWorker>,
        rules: Arc<CopyRuleEngine>,
        metrics: Arc<MetricsRegistry>,
    ) -> Self {
        Self::with_config(
            pool,
            Arc::new(crate::config_store::ConfigStore::from_settings(settings)),
            okx,
            okx_ws,
            binance,
            notifier,
            pending_service,
            symbol_locks,
            risk,
            outbox,
            rules,
            metrics,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_config(
        pool: SqlitePool,
        config: Arc<crate::config_store::ConfigStore>,
        okx: Arc<OKXExchangeAdapter>,
        okx_ws: Arc<OkxWsClient>,
        binance: Arc<dyn BinanceApi>,
        notifier: Arc<dyn NotifierBackend>,
        pending_service: Arc<PendingOrderService>,
        symbol_locks: Arc<SymbolLockRegistry>,
        risk: Arc<RiskEngine>,
        outbox: Arc<OutboxWorker>,
        rules: Arc<CopyRuleEngine>,
        metrics: Arc<MetricsRegistry>,
    ) -> Self {
        Self {
            user_id: crate::config_store::OWNER_USER_ID.to_string(),
            pool,
            config,
            okx,
            okx_ws,
            hyperliquid: None,
            binance_lead: None,
            binance,
            notifier,
            pending_service,
            symbol_locks,
            risk,
            outbox,
            rules,
            metrics,
            execution_router: None,
            state_delta_tx: None,
            orphan_strikes: Mutex::new(HashMap::new()),
        }
    }

    pub fn with_execution_router(mut self, router: Arc<ExecutionRouter>) -> Self {
        self.execution_router = Some(router);
        self
    }

    pub fn with_signal_sources(
        mut self,
        hyperliquid: Arc<HyperliquidAdapter>,
        binance_lead: Arc<BinanceLeadAdapter>,
    ) -> Self {
        self.hyperliquid = Some(hyperliquid);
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

    pub fn with_user_id(mut self, user_id: impl Into<String>) -> Self {
        let uid = user_id.into();
        self.user_id = if uid.trim().is_empty() || uid == "default" {
            crate::config_store::OWNER_USER_ID.to_string()
        } else {
            uid
        };
        self
    }

    pub fn is_owner(&self) -> bool {
        self.user_id == crate::config_store::OWNER_USER_ID
    }

    fn db_user_id(&self) -> &str {
        if self.is_owner() {
            "default"
        } else {
            &self.user_id
        }
    }

    fn emit_delta(&self, topic: &str, action: &str, symbol: Option<&str>) {
        if let Some(ref tx) = self.state_delta_tx {
            let _ = tx.send(StateDeltaEvent::for_user(&self.user_id, topic, action, symbol));
        }
    }

    async fn notify_html(&self, html_msg: &str) {
        if self.is_owner() {
            self.notifier.send_html_message(html_msg).await;
            return;
        }
        let plain = strip_html_tags(html_msg);
        let (severity, category) = infer_severity_and_category(&plain);
        let (title, body) = split_title_and_body(&plain);
        let _ = self
            .notifier
            .send_user_structured_alert(&self.user_id, category, severity, &title, &body)
            .await;
    }

    async fn notify_structured(&self, category: &str, severity: &str, title: &str, body: &str) {
        if self.is_owner() {
            self.notifier
                .send_structured_alert(category, severity, title, body)
                .await;
        } else {
            let _ = self
                .notifier
                .send_user_structured_alert(&self.user_id, category, severity, title, body)
                .await;
        }
    }

    async fn has_open_copy_position_for_trader(&self, trader_id: i64) -> bool {
        let cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM copy_trade_positions WHERE trader_id = ?1 AND status = 'open' AND is_deleted = 0 AND (user_id = ?2 OR (?2 = 'owner' AND user_id = 'default'))",
        )
        .bind(trader_id)
        .bind(&self.user_id)
        .fetch_one(&self.pool)
        .await
        .unwrap_or(0);
        cnt > 0
    }

    async fn resolve_trader_source_exchange(&self, trader_id: i64) -> String {
        sqlx::query_scalar::<_, String>(
            "SELECT exchange FROM monitored_traders WHERE id = ?1 LIMIT 1",
        )
        .bind(trader_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "okx".to_string())
    }

    pub fn compute_tp_sl_prices(
        side: &str,
        entry_price: Decimal,
        tp_pct: Option<Decimal>,
        sl_pct: Option<Decimal>,
    ) -> (Option<Decimal>, Option<Decimal>) {
        if entry_price <= Decimal::ZERO {
            return (None, None);
        }
        let hundred = Decimal::from(100);
        let is_short = side.eq_ignore_ascii_case("short") || side.eq_ignore_ascii_case("SELL");
        let tp_price = tp_pct.filter(|&p| p > Decimal::ZERO).map(|p| {
            let ratio = p / hundred;
            if is_short {
                (entry_price * (Decimal::ONE - ratio)).max(Decimal::ZERO)
            } else {
                entry_price * (Decimal::ONE + ratio)
            }
        });
        let sl_price = sl_pct.filter(|&p| p > Decimal::ZERO).map(|p| {
            let ratio = p / hundred;
            if is_short {
                entry_price * (Decimal::ONE + ratio)
            } else {
                (entry_price * (Decimal::ONE - ratio)).max(Decimal::ZERO)
            }
        });
        (tp_price, sl_price)
    }

    pub fn is_favorable_price(
        order_side: &str,
        okx_price: Decimal,
        trigger_price: Decimal,
    ) -> bool {
        if trigger_price <= Decimal::ZERO || okx_price <= Decimal::ZERO {
            return true;
        }
        if order_side.eq_ignore_ascii_case("BUY") {
            okx_price <= trigger_price
        } else {
            okx_price >= trigger_price
        }
    }

    async fn get_symbol_lock(&self, binance_symbol: &str) -> Arc<Mutex<()>> {
        self.symbol_locks
            .get_for_user(&self.user_id, binance_symbol)
            .await
    }

    fn is_transport_or_unknown_error(raw: &Value, err_msg: &str) -> bool {
        if let Some(code) = raw.get("code").and_then(|c| c.as_i64()) {
            if code < 0 {
                return false;
            }
        }
        let low = err_msg.to_ascii_lowercase();
        !(low.contains("-2019")
            || low.contains("-2022")
            || low.contains("-1111")
            || low.contains("-4164")
            || low.contains("insufficient"))
    }

    pub fn convert_okx_inst_to_binance(inst_id: &str) -> String {
        Self::convert_okx_inst_to_binance_with_aliases(
            inst_id,
            &crate::config_store::default_stock_token_aliases(),
        )
    }

    pub fn convert_okx_inst_to_binance_with_aliases(
        inst_id: &str,
        aliases: &std::collections::HashMap<String, String>,
    ) -> String {
        crate::services::symbols::to_binance_futures_symbol(inst_id, aliases)
    }

    pub fn is_trader_target(&self, trader_unique_code: &str) -> bool {
        let cfg = self.config.snapshot();
        if !cfg.binance_copy_trade_enabled {
            return false;
        }
        let code = trader_unique_code.trim();
        cfg.binance_target_trader_codes
            .iter()
            .any(|t| t.trim().eq_ignore_ascii_case(code))
    }

    async fn determine_leverage(&self, binance_symbol: &str) -> i64 {
        let max_lev = self.binance.get_symbol_max_leverage(binance_symbol).await;
        if let Some(&cap) = self.config.snapshot().binance_symbol_leverage_caps.get(binance_symbol) {
            max_lev.min(cap).max(1)
        } else {
            max_lev.max(1)
        }
    }

    fn dec_from_f64_clean(val: f64) -> Option<Decimal> {
        if !val.is_finite() {
            return None;
        }
        Decimal::from_str(&format!("{val}"))
            .ok()
            .or_else(|| Decimal::from_f64_retain(val))
            .map(|d| d.normalize())
    }

    pub fn extract_trader_leverage(event: &PositionEvent) -> Option<i64> {
        let raw = event.raw_data.as_ref()?.as_object()?;
        if raw
            .get("mode")
            .and_then(|v| v.as_str())
            .map(|m| m.eq_ignore_ascii_case("shadow_ledger"))
            .unwrap_or(false)
        {
            return None;
        }
        let candidate = raw
            .get("trader_leverage")
            .or_else(|| raw.get("lever"))
            .or_else(|| raw.get("leverage"))
            .or_else(|| {
                raw.get("position")
                    .and_then(|p| p.get("leverage"))
                    .and_then(|l| l.get("value"))
            });
        let dec = Self::safe_decimal_val(candidate);
        if dec < Decimal::ONE {
            return None;
        }
        let rounded = dec.round();
        rounded.to_string().parse::<i64>().ok().filter(|&v| v >= 1)
    }

    async fn determine_leverage_for(
        &self,
        binance_symbol: &str,
        leverage_mode: &str,
        fixed_leverage: i64,
        trader_leverage: Option<i64>,
    ) -> i64 {
        let cap_lev = self.determine_leverage(binance_symbol).await;
        match leverage_mode.trim().to_ascii_uppercase().as_str() {
            "FOLLOW_TRADER" => trader_leverage
                .map(|l| l.min(cap_lev).max(1))
                .unwrap_or(cap_lev),
            "FIXED" => fixed_leverage.clamp(1, 125).min(cap_lev).max(1),
            _ => cap_lev,
        }
    }

    async fn resolve_trader_equity_usd(
        &self,
        trader_id: i64,
        source_exchange: &str,
        ref_override: Option<f64>,
    ) -> Option<(Decimal, &'static str)> {
        if let Some(ov) = ref_override.filter(|v| v.is_finite() && *v > 0.0) {
            if let Some(dec) = Self::dec_from_f64_clean(ov).filter(|&d| d > Decimal::ZERO) {
                return Some((dec, "manual_ref"));
            }
        }
        let unique_code: String = sqlx::query_scalar(
            "SELECT unique_code FROM monitored_traders WHERE id = ?1 LIMIT 1",
        )
        .bind(trader_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()?;

        match source_exchange.trim().to_ascii_lowercase().as_str() {
            "binance" | "binance_lead" => self
                .binance_lead
                .as_ref()?
                .get_or_fetch_equity(&unique_code)
                .await
                .map(|eq| (eq, "binance_live")),
            "hyperliquid" => self
                .hyperliquid
                .as_ref()?
                .get_or_fetch_equity(&unique_code)
                .await
                .map(|eq| (eq, "hl_live")),
            _ => None,
        }
    }

    async fn estimate_trader_trade_notional(
        &self,
        event: &PositionEvent,
        source_exchange: &str,
        fallback_price: Decimal,
    ) -> Option<Decimal> {
        let raw_opt = event.raw_data.as_ref().and_then(|v| v.as_object());
        let is_subpos_add = raw_opt
            .and_then(|m| m.get("is_subpos_add"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let is_same_subpos_add = event.event_type == "ADD" && !is_subpos_add;
        let (trade_qty, cur_size_opt, prev_size_opt) = if is_same_subpos_add {
            let prev_size = Self::safe_decimal_val(raw_opt.and_then(|m| m.get("prev_size")));
            let cur_size = Self::safe_decimal_val(raw_opt.and_then(|m| m.get("cur_size")))
                .max(event.pos_size.unwrap_or(Decimal::ZERO));
            if prev_size > Decimal::ZERO && cur_size > prev_size {
                (cur_size - prev_size, Some(cur_size), Some(prev_size))
            } else {
                (Decimal::ZERO, Some(cur_size), Some(prev_size))
            }
        } else {
            let qty = event
                .pos_size
                .filter(|&d| d > Decimal::ZERO)
                .unwrap_or_else(|| {
                    event
                        .raw_data
                        .as_ref()
                        .map(|r| ChangeDetector::extract_pos_size(r, None))
                        .unwrap_or(Decimal::ZERO)
                });
            (qty, Some(qty), None)
        };

        let px = if event.trigger_price > Decimal::ZERO {
            event.trigger_price
        } else {
            fallback_price
        };

        let src = source_exchange.trim().to_ascii_lowercase();
        let notional = match src.as_str() {
            "okx" => {
                if trade_qty > Decimal::ZERO && px > Decimal::ZERO {
                    if let Some(ct_val) = self.okx.get_swap_ct_val(&event.inst_id).await {
                        if ct_val > Decimal::ZERO {
                            let val = trade_qty * ct_val * px;
                            if val > Decimal::ZERO {
                                return Some(val);
                            }
                        }
                    }
                }
                let raw_notional = {
                    let n = Self::safe_decimal_val(raw_opt.and_then(|m| m.get("notionalUsd")));
                    if n > Decimal::ZERO {
                        n
                    } else {
                        let margin = Self::safe_decimal_val(
                            raw_opt.and_then(|m| m.get("margin").or_else(|| m.get("imr"))),
                        );
                        let lever = Self::safe_decimal_val(
                            raw_opt
                                .and_then(|m| m.get("lever").or_else(|| m.get("trader_leverage"))),
                        );
                        if margin > Decimal::ZERO && lever > Decimal::ZERO {
                            margin * lever
                        } else {
                            Decimal::ZERO
                        }
                    }
                };
                if raw_notional > Decimal::ZERO {
                    if is_same_subpos_add {
                        if let (Some(cur), Some(prev)) = (cur_size_opt, prev_size_opt) {
                            if cur > prev && prev > Decimal::ZERO {
                                raw_notional * (cur - prev) / cur
                            } else {
                                Decimal::ZERO
                            }
                        } else {
                            Decimal::ZERO
                        }
                    } else {
                        raw_notional
                    }
                } else {
                    Decimal::ZERO
                }
            }
            "binance" | "binance_lead" => {
                if trade_qty > Decimal::ZERO && px > Decimal::ZERO {
                    trade_qty * px
                } else {
                    Decimal::ZERO
                }
            }
            "hyperliquid" => {
                if trade_qty > Decimal::ZERO && px > Decimal::ZERO {
                    trade_qty * px
                } else if !is_same_subpos_add {
                    Self::safe_decimal_val(
                        raw_opt
                            .and_then(|m| m.get("position"))
                            .and_then(|p| p.get("positionValue")),
                    )
                } else {
                    Decimal::ZERO
                }
            }
            _ => {
                let explicit = Self::safe_decimal_val(
                    raw_opt.and_then(|m| m.get("notional_usd").or_else(|| m.get("notionalUsd"))),
                );
                if explicit > Decimal::ZERO {
                    explicit
                } else if trade_qty > Decimal::ZERO && px > Decimal::ZERO {
                    trade_qty * px
                } else {
                    Decimal::ZERO
                }
            }
        };

        if notional > Decimal::ZERO {
            Some(notional)
        } else {
            None
        }
    }

    fn safe_decimal_val(val: Option<&Value>) -> Decimal {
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

    pub fn get_signal_age_seconds(event: &PositionEvent, now_ms: Option<i64>) -> Option<f64> {
        let current_ms = now_ms.unwrap_or_else(|| Utc::now().timestamp_millis());
        let raw = event.raw_data.as_ref().and_then(|v| v.as_object());
        let is_subpos_add = raw
            .and_then(|m| m.get("is_subpos_add"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let candidate = raw.and_then(|m| {
            m.get("signal_time_ms").or_else(|| {
                if event.event_type == "OPEN" || is_subpos_add {
                    m.get("open_time_ms")
                        .or_else(|| m.get("openTime"))
                        .or_else(|| m.get("cTime"))
                } else {
                    m.get("uTime")
                }
            })
        });

        if let Some(v) = candidate {
            let parsed = v.as_i64().or_else(|| {
                v.as_str()
                    .and_then(|s| s.split('.').next())
                    .and_then(|h| h.trim().parse::<i64>().ok())
            });
            if let Some(mut ts_num) = parsed {
                if ts_num > 0 {
                    if ts_num < 1_000_000_000_000 {
                        ts_num *= 1000;
                    }
                    return Some((current_ms - ts_num) as f64 / 1000.0);
                }
            }
        }

        let created_ms = event.created_at.timestamp_millis();
        Some((current_ms - created_ms) as f64 / 1000.0)
    }

    fn calculate_add_target_notional(
        &self,
        event: &PositionEvent,
        base_notional: Decimal,
        current_price: Decimal,
        same_subpos_open: Option<&CopyTradePosition>,
        symbol_open_positions: &[CopyTradePosition],
    ) -> (Decimal, Option<Decimal>) {
        let raw = event.raw_data.as_ref().and_then(|v| v.as_object());
        let mut add_ratio: Option<Decimal> = None;

        let mut target_notional = if let Some(pos) = same_subpos_open.filter(|p| p.binance_qty > Decimal::ZERO) {
            let prev_size = Self::safe_decimal_val(raw.and_then(|m| m.get("prev_size")));
            let cur_size = Self::safe_decimal_val(raw.and_then(|m| m.get("cur_size")))
                .max(event.pos_size.unwrap_or(Decimal::ZERO));
            if prev_size > Decimal::ZERO && cur_size > prev_size {
                let r = (cur_size - prev_size) / prev_size;
                add_ratio = Some(r);
                pos.binance_qty * r * current_price
            } else {
                base_notional
            }
        } else if raw
            .and_then(|m| m.get("is_subpos_add"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            && !symbol_open_positions.is_empty()
        {
            let prev_total = Self::safe_decimal_val(raw.and_then(|m| m.get("prev_total_size")));
            let cur_size = event.pos_size.unwrap_or_else(|| {
                Self::safe_decimal_val(
                    raw.and_then(|m| m.get("subPos").or_else(|| m.get("pos"))),
                )
            });
            let existing_qty: Decimal = symbol_open_positions.iter().map(|p| p.binance_qty).sum();
            if prev_total > Decimal::ZERO && cur_size > Decimal::ZERO && existing_qty > Decimal::ZERO {
                let r = cur_size / prev_total;
                add_ratio = Some(r);
                existing_qty * r * current_price
            } else {
                base_notional
            }
        } else {
            base_notional
        };

        if target_notional <= Decimal::ZERO {
            target_notional = base_notional;
        }

        let max_mult = Decimal::from_f64_retain(self.config.snapshot().binance_max_add_multiplier)
            .unwrap_or(Decimal::from(5));
        let max_add_notional = base_notional * max_mult;
        if max_mult > Decimal::ZERO && target_notional > max_add_notional {
            tracing::warn!(
                target = %target_notional,
                cap = %max_add_notional,
                "Dynamic ADD notional clamped to BINANCE_MAX_ADD_MULTIPLIER"
            );
            target_notional = max_add_notional;
        }

        (target_notional, add_ratio)
    }

    fn calculate_worse_drift_pct(
        order_side: &str,
        our_avg_price: Decimal,
        trader_price: Decimal,
    ) -> Decimal {
        if trader_price <= Decimal::ZERO || our_avg_price <= Decimal::ZERO {
            return Decimal::ZERO;
        }
        if order_side == "BUY" {
            (our_avg_price - trader_price) / trader_price
        } else {
            (trader_price - our_avg_price) / trader_price
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_order_log(
        &self,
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
        self.insert_order_log_ext(
            trader_id,
            sub_pos_id,
            action,
            binance_symbol,
            binance_order_id,
            client_order_id,
            side,
            quantity,
            None,
            price,
            notional_usd,
            None,
            status,
            error_message,
            raw_response,
        )
        .await;
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_order_log_ext(
        &self,
        trader_id: i64,
        sub_pos_id: &str,
        action: &str,
        binance_symbol: &str,
        binance_order_id: Option<&str>,
        client_order_id: Option<&str>,
        side: &str,
        quantity: Decimal,
        executed_qty: Option<Decimal>,
        price: Option<Decimal>,
        notional_usd: Option<Decimal>,
        slippage_bps: Option<Decimal>,
        status: &str,
        error_message: Option<&str>,
        raw_response: &Value,
    ) {
        let now_str = Utc::now().to_rfc3339();
        let raw_str = raw_response.to_string();
        if let Err(err) = sqlx::query(
            r#"
            INSERT INTO copy_trade_orders (
                user_id, trader_id, sub_pos_id, action, binance_symbol,
                binance_order_id, client_order_id, side, quantity, executed_qty,
                price, notional_usd, slippage_bps, status, error_message, raw_response,
                created_at, updated_at, is_deleted
            ) VALUES (
                ?17, ?1, ?2, ?3, ?4,
                ?5, ?6, ?7, ?8, ?9,
                ?10, ?11, ?12, ?13, ?14, ?15,
                ?16, ?16, 0
            )
            "#,
        )
        .bind(trader_id)
        .bind(sub_pos_id)
        .bind(action)
        .bind(binance_symbol)
        .bind(binance_order_id)
        .bind(client_order_id)
        .bind(side)
        .bind(quantity.to_string())
        .bind(executed_qty.map(|q| q.to_string()))
        .bind(price.map(|p| p.to_string()))
        .bind(notional_usd.map(|n| n.to_string()))
        .bind(slippage_bps.map(|s| s.to_string()))
        .bind(status)
        .bind(error_message)
        .bind(raw_str)
        .bind(&now_str)
        .bind(self.db_user_id())
        .execute(&self.pool)
        .await
        {
            tracing::error!(error = %err, symbol = %binance_symbol, "Failed inserting copy_trade_orders row");
        }
        self.emit_delta("copytrade", action, Some(binance_symbol));
    }

    pub async fn process_event(
        &self,
        event: &PositionEvent,
        trader_unique_code: &str,
        trader_name: &str,
    ) {
        if !self.is_trader_target(trader_unique_code) {
            let is_exit = matches!(event.event_type.as_str(), "CLOSE" | "REDUCE");
            if !(is_exit && self.has_open_copy_position_for_trader(event.trader_id).await) {
                return;
            }
        }
        self.process_event_inner(event, trader_name).await;
    }

    pub async fn process_webhook_event(&self, event: &PositionEvent, trader_name: &str) {
        self.process_event_inner(event, trader_name).await;
    }

    async fn process_event_inner(&self, event: &PositionEvent, trader_name: &str) {
        let binance_symbol = Self::convert_okx_inst_to_binance_with_aliases(
            &event.inst_id,
            &self.config.snapshot().stock_token_aliases,
        );
        let lock = self.get_symbol_lock(&binance_symbol).await;
        let _guard = lock.lock().await;

        let source_exchange = self.resolve_trader_source_exchange(event.trader_id).await;
        let target_venue = if let Some(ref router) = self.execution_router {
            router
                .resolve_venue_id(&binance_symbol, &source_exchange)
                .await
        } else {
            VENUE_BINANCE_FUTURES.to_string()
        };

        if target_venue == VENUE_BINANCE_FUTURES {
            let exchange_info = self.binance.get_exchange_info().await;
            if !exchange_info.contains_key(&binance_symbol) {
                tracing::info!(
                    binance_symbol = %binance_symbol,
                    inst_id = %event.inst_id,
                    "Skip copy trade: contract not listed on Binance Futures"
                );
                self.insert_order_log(
                    event.trader_id,
                    &event.sub_pos_id,
                    &event.event_type,
                    &binance_symbol,
                    None,
                    None,
                    "NONE",
                    Decimal::ZERO,
                    None,
                    None,
                    "SKIPPED",
                    Some("Binance Futures does not support this contract."),
                    &json!({}),
                )
                .await;

                let msg = format!(
                    "⚠️ <b>【币安自动跟单 - 未上线跳过】</b>\n\
                     ━━━━━━━━━━━━━━━━━━━━\n\
                     👤 交易员: <b>{trader_name}</b>\n\
                     🪙 标的代码: <code>{}</code>\n\
                     ℹ️ 说明: 币安合约未上线该代币，已跳过自动跟单，仅作消息提醒。\n\
                     ━━━━━━━━━━━━━━━━━━━━",
                    event.inst_id
                );
                self.notify_html(&msg).await;
                return;
            }
        }

        match event.event_type.as_str() {
            "OPEN" | "ADD" => {
                self.handle_open_or_add(event, &binance_symbol, trader_name)
                    .await;
            }
            "CLOSE" | "REDUCE" => {
                if self.is_owner() && self.risk.is_strategy_reserved_symbol(&binance_symbol).await {
                    let open_cnt: i64 = sqlx::query_scalar(
                        "SELECT COUNT(*) FROM copy_trade_positions WHERE binance_symbol = ?1 AND status = 'open' AND is_deleted = 0 AND user_id IN ('owner', 'default')",
                    )
                    .bind(&binance_symbol)
                    .fetch_one(&self.pool)
                    .await
                    .unwrap_or(0);
                    if open_cnt == 0 {
                        tracing::info!(
                            binance_symbol = %binance_symbol,
                            event_type = %event.event_type,
                            "Skip CLOSE/REDUCE for strategy-reserved symbol with no open copy position"
                        );
                        return;
                    }
                }
                self.handle_close_or_reduce(event, &binance_symbol, trader_name)
                    .await;
            }
            _ => {}
        }
    }

    async fn handle_open_or_add(
        &self,
        event: &PositionEvent,
        binance_symbol: &str,
        trader_name: &str,
    ) {
        let cfg = self.config.snapshot();
        // 0. Stale signal guard
        let max_age_sec = cfg.binance_max_open_age_sec;
        if max_age_sec > 0 {
            if let Some(age_sec) = Self::get_signal_age_seconds(event, None) {
                if age_sec > max_age_sec as f64 {
                    let err_msg =
                        format!("Stale signal rejected: age {age_sec:.1}s > {max_age_sec}s");
                    tracing::warn!(symbol = %binance_symbol, age_sec, max_age_sec, "Stale open/add signal intercepted");
                    self.metrics.inc_order_skipped();
                    self.insert_order_log(
                        event.trader_id,
                        &event.sub_pos_id,
                        &event.event_type,
                        binance_symbol,
                        None,
                        None,
                        "NONE",
                        Decimal::ZERO,
                        None,
                        None,
                        "SKIPPED",
                        Some(&err_msg),
                        &json!({}),
                    )
                    .await;

                    let msg = format!(
                        "⚠️ <b>【币安自动跟单 - 信号超时拦截】</b>\n\
                         ━━━━━━━━━━━━━━━━━━━━\n\
                         👤 交易员: <b>{trader_name}</b>\n\
                         🪙 标的: <code>{binance_symbol}</code> ({})\n\
                         ⏱ 信号延迟: <b>{age_sec:.1} 秒</b> (上限 {max_age_sec} 秒)\n\
                         🛡 已自动放弃追单，避免劣势点位建仓。\n\
                         ━━━━━━━━━━━━━━━━━━━━",
                        event.event_type
                    );
                    self.notify_html(&msg).await;
                    return;
                }
            }
        }

        // 1. Rules + source-aware real-time price (WS -> event -> REST only for OKX signals)
        let source_exchange = self.resolve_trader_source_exchange(event.trader_id).await;
        let target_venue = if let Some(ref router) = self.execution_router {
            router
                .resolve_venue_id(binance_symbol, &source_exchange)
                .await
        } else {
            VENUE_BINANCE_FUTURES.to_string()
        };
        let rules = match self.binance.get_symbol_rules(binance_symbol).await {
            Some(r) if target_venue == VENUE_BINANCE_FUTURES => r,
            _ if target_venue == VENUE_OKX_SWAP => {
                let okx_inst = crate::services::execution_router::OkxSwapVenue::symbol_to_swap_inst(
                    binance_symbol,
                    &event.inst_id,
                );
                match self.okx.get_swap_instrument_rules(&okx_inst).await {
                    Some(ir) => {
                        let min_qty = (ir.min_sz * ir.ct_val).normalize();
                        let step_size = (ir.lot_sz * ir.ct_val).normalize();
                        crate::collectors::binance::SymbolRules {
                            min_qty: if min_qty > Decimal::ZERO { min_qty } else { Decimal::from_str("0.001").unwrap() },
                            step_size: if step_size > Decimal::ZERO { step_size } else { Decimal::from_str("0.001").unwrap() },
                            min_notional: Decimal::from(5),
                            tick_size: ir.tick_sz,
                        }
                    }
                    None => crate::collectors::binance::SymbolRules {
                        min_qty: Decimal::from_str("0.001").unwrap_or(Decimal::ONE),
                        step_size: Decimal::from_str("0.001").unwrap_or(Decimal::ONE),
                        min_notional: Decimal::from(5),
                        tick_size: Decimal::from_str("0.01").unwrap_or(Decimal::ONE),
                    },
                }
            }
            _ if target_venue == VENUE_HYPERLIQUID => {
                let coin = crate::services::execution_router::HyperliquidVenue::symbol_to_coin(
                    binance_symbol,
                );
                let step = if let Some(ref hl) = self.hyperliquid {
                    let info_url = self.config.snapshot().hyperliquid_info_url.clone();
                    hl.get_asset_meta_at(&info_url, &coin)
                        .await
                        .map(|m| Decimal::new(1, m.sz_decimals))
                        .unwrap_or_else(|| Decimal::from_str("0.001").unwrap())
                } else {
                    Decimal::from_str("0.001").unwrap()
                };
                crate::collectors::binance::SymbolRules {
                    min_qty: step,
                    step_size: step,
                    min_notional: Decimal::from(10),
                    tick_size: Decimal::from_str("0.01").unwrap_or(Decimal::ONE),
                }
            }
            Some(r) => r,
            None => {
                tracing::error!(symbol = %binance_symbol, "Cannot get symbol rules");
                return;
            }
        };
        let eff_rule = self
            .rules
            .resolve_for_trader_user(&self.user_id, event.trader_id)
            .await;
        let raw_side_lower = event.pos_side.to_lowercase();
        let base_side = if raw_side_lower == "short" || raw_side_lower == "net" {
            "short"
        } else {
            "long"
        };
        let effective_pos_side = if eff_rule.reverse_copy {
            if base_side == "short" { "long" } else { "short" }
        } else {
            base_side
        };
        let tp_pct_dec = eff_rule.take_profit_pct.and_then(Decimal::from_f64_retain);
        let sl_pct_dec = eff_rule.stop_loss_pct.and_then(Decimal::from_f64_retain);

        if let RuleVerdict::Skip(reason) = self
            .rules
            .evaluate_entry_for_trader_user(
                &self.user_id,
                event.trader_id,
                binance_symbol,
                effective_pos_side,
            )
            .await
        {
            tracing::warn!(symbol = %binance_symbol, reason = %reason, "Copy rule skipped open/add signal");
            self.metrics.inc_order_skipped();
            self.insert_order_log(
                event.trader_id,
                &event.sub_pos_id,
                &event.event_type,
                binance_symbol,
                None,
                None,
                "NONE",
                Decimal::ZERO,
                None,
                None,
                "SKIPPED",
                Some(&reason),
                &json!({ "rule_skip": true }),
            )
            .await;
            return;
        }
        let eff_sizing_mode = eff_rule
            .sizing_mode
            .as_deref()
            .unwrap_or(cfg.copy_sizing_mode.as_str())
            .trim()
            .to_ascii_lowercase();
        let eff_mult_f64 = eff_rule
            .notional_multiplier
            .unwrap_or(cfg.binance_notional_multiplier);
        let eff_fixed_notional_f64 = eff_rule
            .fixed_notional_usd
            .unwrap_or(cfg.copy_fixed_notional_usd);
        let eff_copy_ratio_f64 = eff_rule.copy_ratio.unwrap_or(cfg.copy_ratio);
        let eff_max_notional_f64 = eff_rule
            .max_order_notional_usd
            .or(cfg.copy_max_order_notional_usd);
        let eff_below_min_action = eff_rule
            .below_min_action
            .as_deref()
            .unwrap_or(cfg.copy_below_min_action.as_str())
            .trim()
            .to_ascii_uppercase();
        let eff_leverage_mode = eff_rule
            .leverage_mode
            .as_deref()
            .unwrap_or(cfg.copy_leverage_mode.as_str())
            .trim()
            .to_ascii_uppercase();
        let eff_fixed_leverage = eff_rule.fixed_leverage.unwrap_or(cfg.copy_fixed_leverage);
        let eff_invest_amount_f64 = eff_rule
            .invest_amount_usd
            .unwrap_or(cfg.copy_invest_amount_usd);
        let eff_smart_scale_f64 = eff_rule.smart_scale.unwrap_or(cfg.copy_smart_scale);
        let eff_trader_ref_equity_f64 = eff_rule.trader_ref_equity_usd;

        let mult = Self::dec_from_f64_clean(eff_mult_f64).unwrap_or(Decimal::from(10));
        let base_notional = match eff_sizing_mode.as_str() {
            "fixed_notional" => {
                Self::dec_from_f64_clean(eff_fixed_notional_f64).unwrap_or(Decimal::from(50))
            }
            _ => rules.min_notional * mult,
        };

        let is_okx_source = source_exchange.eq_ignore_ascii_case("okx");
        if is_okx_source {
            self.okx_ws
                .ensure_subscribed(std::slice::from_ref(&event.inst_id))
                .await;
        }

        let binance_price_opt = self
            .binance
            .get_symbol_price(binance_symbol)
            .await
            .filter(|&p| p > Decimal::ZERO);

        let mut okx_price_source = "ws";
        let okx_price = if is_okx_source {
            if let Some(p) = self.okx_ws.get_price(&event.inst_id).await {
                p
            } else if let Some(p) = event.current_price.filter(|&p| p > Decimal::ZERO) {
                okx_price_source = "event";
                self.okx_ws.seed_ticker(&event.inst_id, p, None).await;
                p
            } else if let Some(p) = self.okx.get_ticker_price(&event.inst_id).await {
                okx_price_source = "rest";
                self.okx_ws.seed_ticker(&event.inst_id, p, None).await;
                p
            } else if event.trigger_price > Decimal::ZERO {
                okx_price_source = "trigger_fallback";
                event.trigger_price
            } else {
                okx_price_source = "binance_fallback";
                binance_price_opt.unwrap_or(Decimal::ZERO)
            }
        } else if let Some(p) = event.current_price.filter(|&p| p > Decimal::ZERO) {
            okx_price_source = "event";
            p
        } else if let Some(p) = binance_price_opt {
            okx_price_source = "binance_fallback";
            p
        } else {
            okx_price_source = "trigger_fallback";
            event.trigger_price
        };

        let sizing_price = binance_price_opt.unwrap_or(okx_price);
        if sizing_price <= Decimal::ZERO {
            tracing::error!(symbol = %binance_symbol, "Cannot determine valid price for copy trade");
            return;
        }

        let order_side = if effective_pos_side == "short" {
            "SELL"
        } else {
            "BUY"
        };
        let favorable = Self::is_favorable_price(order_side, okx_price, event.trigger_price);

        // On ADD with unfavorable split, cancel stale active pending orders on the same sub_pos_id first
        if event.event_type == "ADD" && !favorable {
            let _ = self
                .pending_service
                .cancel_for_sub_pos_for_user(&self.user_id, event.trader_id, &event.sub_pos_id, None)
                .await;
        }

        // 2. Load existing active copy positions for this trader & symbol
        let rows = sqlx::query(
            r#"
            SELECT * FROM copy_trade_positions
            WHERE trader_id = ?1 AND binance_symbol = ?2 AND status = 'open' AND is_deleted = 0
              AND (user_id = ?3 OR (?3 = 'owner' AND user_id = 'default'))
            "#,
        )
        .bind(event.trader_id)
        .bind(binance_symbol)
        .bind(&self.user_id)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let symbol_open_positions: Vec<CopyTradePosition> =
            rows.iter().map(row_to_copy_position).collect();
        let same_subpos_open = symbol_open_positions
            .iter()
            .find(|p| p.sub_pos_id == event.sub_pos_id);

        // 3. Compute dynamic order size & favorable/unfavorable split
        let mut sizing_note: Option<String> = None;
        let (mut target_notional, add_ratio) = if eff_sizing_mode == "smart_ratio" {
            let Some(trader_notional) = self
                .estimate_trader_trade_notional(event, &source_exchange, sizing_price)
                .await
            else {
                let err_msg = "智能跟单无法计算交易员仓位名义价值，已安全跳过";
                self.metrics.inc_order_skipped();
                self.insert_order_log(
                    event.trader_id,
                    &event.sub_pos_id,
                    &event.event_type,
                    binance_symbol,
                    None,
                    None,
                    order_side,
                    Decimal::ZERO,
                    None,
                    None,
                    "SKIPPED",
                    Some(err_msg),
                    &json!({ "sizing_mode": "smart_ratio", "reason": "missing_trader_notional" }),
                )
                .await;
                let msg = format!(
                    "⚠️ <b>【跟单跳过 - 无法计算智能仓位】</b>\n\
                     ━━━━━━━━━━━━━━━━━━━━\n\
                     👤 交易员: <b>{trader_name}</b>\n\
                     🪙 标的: <code>{binance_symbol}</code> ({})\n\
                     📝 原因: {err_msg}\n\
                     ━━━━━━━━━━━━━━━━━━━━",
                    event.event_type
                );
                self.notify_html(&msg).await;
                return;
            };
            let Some((trader_equity, eq_source)) = self
                .resolve_trader_equity_usd(
                    event.trader_id,
                    &source_exchange,
                    eff_trader_ref_equity_f64,
                )
                .await
            else {
                let err_msg = "智能跟单缺少交易员账户权益（BN/HL 未采集到且未设置参考权益），已安全跳过";
                self.metrics.inc_order_skipped();
                self.insert_order_log(
                    event.trader_id,
                    &event.sub_pos_id,
                    &event.event_type,
                    binance_symbol,
                    None,
                    None,
                    order_side,
                    Decimal::ZERO,
                    None,
                    None,
                    "SKIPPED",
                    Some(err_msg),
                    &json!({ "sizing_mode": "smart_ratio", "reason": "missing_trader_equity" }),
                )
                .await;
                let msg = format!(
                    "⚠️ <b>【跟单跳过 - 缺少交易员权益】</b>\n\
                     ━━━━━━━━━━━━━━━━━━━━\n\
                     👤 交易员: <b>{trader_name}</b>\n\
                     🪙 标的: <code>{binance_symbol}</code> ({})\n\
                     📝 原因: {err_msg}\n\
                     ━━━━━━━━━━━━━━━━━━━━",
                    event.event_type
                );
                self.notify_html(&msg).await;
                return;
            };
            let invest_dec =
                Self::dec_from_f64_clean(eff_invest_amount_f64).unwrap_or(Decimal::from(500));
            let scale_dec = Self::dec_from_f64_clean(eff_smart_scale_f64).unwrap_or(Decimal::ONE);
            let weight = trader_notional / trader_equity;
            let scaled = invest_dec * weight * scale_dec;
            let scale_suffix = if scale_dec != Decimal::ONE {
                format!(" × {scale_dec}x")
            } else {
                String::new()
            };
            sizing_note = Some(format!(
                "智能跟单 投资 {:.0} U × 占比 {:.2}% (权益 {:.0} U · {eq_source}){scale_suffix}",
                invest_dec,
                weight * Decimal::from(100),
                trader_equity
            ));
            (scaled, None)
        } else if eff_sizing_mode == "proportional" {
            let Some(trader_notional) = self
                .estimate_trader_trade_notional(event, &source_exchange, sizing_price)
                .await
            else {
                let err_msg = "等比跟单无法计算交易员仓位名义价值，已安全跳过";
                tracing::warn!(
                    symbol = %binance_symbol,
                    inst_id = %event.inst_id,
                    source = %source_exchange,
                    "Proportional sizing failed closed: missing trader notional"
                );
                self.metrics.inc_order_skipped();
                self.insert_order_log(
                    event.trader_id,
                    &event.sub_pos_id,
                    &event.event_type,
                    binance_symbol,
                    None,
                    None,
                    order_side,
                    Decimal::ZERO,
                    None,
                    None,
                    "SKIPPED",
                    Some(err_msg),
                    &json!({ "sizing_mode": "proportional", "reason": "missing_trader_notional" }),
                )
                .await;
                let msg = format!(
                    "⚠️ <b>【跟单跳过 - 无法计算等比仓位】</b>\n\
                     ━━━━━━━━━━━━━━━━━━━━\n\
                     👤 交易员: <b>{trader_name}</b>\n\
                     🪙 标的: <code>{binance_symbol}</code> ({})\n\
                     📝 原因: {err_msg}\n\
                     ━━━━━━━━━━━━━━━━━━━━",
                    event.event_type
                );
                self.notify_html(&msg).await;
                return;
            };
            let ratio_dec =
                Self::dec_from_f64_clean(eff_copy_ratio_f64).unwrap_or_else(|| Decimal::from_str("0.1").unwrap());
            let scaled = trader_notional * ratio_dec;
            sizing_note = Some(format!(
                "等比 {:.2}% (交易员约 {:.1} U)",
                ratio_dec * Decimal::from(100),
                trader_notional
            ));
            (scaled, None)
        } else if event.event_type == "ADD" {
            self.calculate_add_target_notional(
                event,
                base_notional,
                sizing_price,
                same_subpos_open,
                &symbol_open_positions,
            )
        } else {
            if eff_sizing_mode == "fixed_notional" {
                sizing_note = Some(format!("定额 {:.1} U", base_notional));
            }
            (base_notional, None)
        };

        if let Some(cap_f64) = eff_max_notional_f64 {
            if let Some(cap_dec) = Self::dec_from_f64_clean(cap_f64).filter(|&d| d > Decimal::ZERO) {
                if target_notional > cap_dec {
                    tracing::warn!(
                        symbol = %binance_symbol,
                        target = %target_notional,
                        cap = %cap_dec,
                        "Order notional clamped to max_order_notional_usd"
                    );
                    target_notional = cap_dec;
                    sizing_note = Some(match sizing_note {
                        Some(n) => format!("{n} · 上限封顶 {:.1} U", cap_dec),
                        None => format!("上限封顶 {:.1} U", cap_dec),
                    });
                }
            }
        }

        if eff_below_min_action == "SKIP" {
            let raw_qty = format_quantity(target_notional / sizing_price, rules.step_size);
            if target_notional < rules.min_notional
                || raw_qty < rules.min_qty
                || raw_qty * sizing_price < rules.min_notional
            {
                let err_msg = format!(
                    "目标名义 {:.2} U 低于最小下单门槛 {:.2} U，已按策略跳过",
                    target_notional, rules.min_notional
                );
                tracing::info!(
                    symbol = %binance_symbol,
                    target = %target_notional,
                    min_notional = %rules.min_notional,
                    raw_qty = %raw_qty,
                    min_qty = %rules.min_qty,
                    "Skipped copy order below min notional/qty"
                );
                self.metrics.inc_order_skipped();
                self.insert_order_log(
                    event.trader_id,
                    &event.sub_pos_id,
                    &event.event_type,
                    binance_symbol,
                    None,
                    None,
                    order_side,
                    Decimal::ZERO,
                    None,
                    Some(target_notional),
                    "SKIPPED",
                    Some(&err_msg),
                    &json!({
                        "sizing_mode": eff_sizing_mode,
                        "below_min_action": "SKIP",
                        "target_notional": target_notional.to_string(),
                        "min_notional": rules.min_notional.to_string(),
                    }),
                )
                .await;
                let msg = format!(
                    "ℹ️ <b>【跟单跳过 - 低于最小下单额】</b>\n\
                     ━━━━━━━━━━━━━━━━━━━━\n\
                     👤 交易员: <b>{trader_name}</b>\n\
                     🪙 标的: <code>{binance_symbol}</code> ({})\n\
                     📝 说明: {err_msg}\n\
                     ━━━━━━━━━━━━━━━━━━━━",
                    event.event_type
                );
                self.notify_html(&msg).await;
                return;
            }
        }

        let total_qty = calculate_order_quantity(
            target_notional,
            sizing_price,
            rules.min_qty,
            rules.step_size,
            rules.min_notional,
        );

        let ticks = cfg.copy_limit_move_price_ticks;
        let raw_limit_px = if ticks > 0 && rules.tick_size > Decimal::ZERO {
            let offset = rules.tick_size * Decimal::from(ticks);
            if order_side == "BUY" {
                event.trigger_price + offset
            } else {
                (event.trigger_price - offset).max(rules.tick_size)
            }
        } else {
            event.trigger_price
        };
        let limit_price = format_price(raw_limit_px, rules.tick_size);

        let (formatted_qty, pending_limit_qty, split_fallback_reason) =
            if target_venue != VENUE_BINANCE_FUTURES {
                (total_qty, None, None)
            } else if !favorable && limit_price > Decimal::ZERO {
                let half_ratio =
                    Decimal::from_f64_retain(cfg.copy_unfavorable_half_ratio)
                        .unwrap_or_else(|| Decimal::from_str("0.5").unwrap());
                let mkt_qty = format_quantity(total_qty * half_ratio, rules.step_size);
                let rem_qty = format_quantity(total_qty - mkt_qty, rules.step_size);
                if mkt_qty >= rules.min_qty
                    && mkt_qty * sizing_price >= rules.min_notional
                    && rem_qty >= rules.min_qty
                    && rem_qty * limit_price >= rules.min_notional
                {
                    (mkt_qty, Some(rem_qty), None)
                } else {
                    tracing::info!(
                        symbol = %binance_symbol,
                        total_qty = %total_qty,
                        mkt_qty = %mkt_qty,
                        rem_qty = %rem_qty,
                        "Split leg below Binance min_qty/min_notional; falling back to full market order"
                    );
                    (total_qty, None, Some("拆单后低于币安最小下单名义金额/精度，已降级全额市价跟随"))
                }
            } else {
                (total_qty, None, None)
            };

        let risk_ctx = crate::plugins::RiskCheckContext {
            trader_id: event.trader_id,
            binance_symbol: binance_symbol.to_string(),
            pos_side: effective_pos_side.to_string(),
            order_side: order_side.to_string(),
            order_notional_usd: total_qty * sizing_price,
            reduce_only: false,
            event_type: event.event_type.clone(),
        };
        if let RiskVerdict::Reject {
            code,
            reason,
            tripped_circuit,
        } = self
            .risk
            .evaluate_pre_trade_ctx_for(&self.user_id, &risk_ctx)
            .await
        {
            let full_reason = format!("[{code}] {reason}");
            tracing::warn!(symbol = %binance_symbol, code = %code, reason = %reason, "Pre-trade risk rejected order");
            self.metrics.inc_risk_rejected();
            self.metrics.inc_order_skipped();
            self.insert_order_log(
                event.trader_id,
                &event.sub_pos_id,
                &event.event_type,
                binance_symbol,
                None,
                None,
                order_side,
                total_qty,
                None,
                Some(total_qty * sizing_price),
                "SKIPPED",
                Some(&full_reason),
                &json!({ "risk_code": code, "tripped_circuit": tripped_circuit }),
            )
            .await;

            let circuit_note = if tripped_circuit {
                "\n🚨 <b>系统已触发自动熔断，暂停新开/加仓</b>"
            } else {
                ""
            };
            let msg = format!(
                "🛡️ <b>【币安自动跟单 - 风控拦截】</b>\n\
                 ━━━━━━━━━━━━━━━━━━━━\n\
                 👤 交易员: <b>{trader_name}</b>\n\
                 🪙 标的: <code>{binance_symbol}</code> ({})\n\
                 🚫 拦截规则: <code>{code}</code>\n\
                 📝 说明: {reason}{circuit_note}\n\
                 ━━━━━━━━━━━━━━━━━━━━",
                event.event_type
            );
            if matches!(
                code.as_str(),
                "MARTIN_OPPOSITE_CONFLICT"
                    | "DAILY_LOSS_LIMIT"
                    | "SYMBOL_EXPOSURE_LIMIT"
                    | "TOTAL_EXPOSURE_LIMIT"
            ) || tripped_circuit
            {
                let severity = if tripped_circuit || code == "DAILY_LOSS_LIMIT" {
                    "critical"
                } else {
                    "warning"
                };
                self.notify_structured("risk", severity, &format!("风控拦截 · {code}"), &reason)
                    .await;
            } else {
                self.notify_html(&msg).await;
            }
            return;
        }

        // 4. Only set margin type & leverage after risk guards pass (never churn or touch reserved symbols)
        let actual_leverage = if symbol_open_positions.is_empty() {
            let trader_lev = Self::extract_trader_leverage(event);
            if target_venue == VENUE_BINANCE_FUTURES {
                self.binance
                    .set_margin_type(binance_symbol, &cfg.binance_margin_type)
                    .await;
                let target_lev = self
                    .determine_leverage_for(
                        binance_symbol,
                        &eff_leverage_mode,
                        eff_fixed_leverage,
                        trader_lev,
                    )
                    .await;
                self.binance.set_leverage(binance_symbol, target_lev).await
            } else {
                let cap_lev = cfg
                    .binance_symbol_leverage_caps
                    .get(binance_symbol)
                    .copied()
                    .unwrap_or(20)
                    .max(1);
                match eff_leverage_mode.as_str() {
                    "FOLLOW_TRADER" => trader_lev.map(|l| l.min(cap_lev).max(1)).unwrap_or(cap_lev),
                    "FIXED" => eff_fixed_leverage.clamp(1, 125).min(cap_lev).max(1),
                    _ => cap_lev,
                }
            }
        } else {
            symbol_open_positions[0].leverage
        };

        let mkt_cid = make_client_order_id(
            if event.event_type == "ADD" { "a" } else { "o" },
            &event.dedup_id,
        );
        let open_pos_side_label = if order_side == "SELL" { "short" } else { "long" };
        let order_res = if let Some(ref router) = self.execution_router {
            if target_venue == VENUE_BINANCE_FUTURES {
                let mut pos_side_param = router
                    .resolve_binance_position_side(open_pos_side_label)
                    .await;
                let mut res = self
                    .binance
                    .place_market_order_with_cid(
                        binance_symbol,
                        order_side,
                        formatted_qty,
                        pos_side_param,
                        false,
                        Some(&mkt_cid),
                    )
                    .await;
                if is_position_side_mismatch(&res) {
                    let refreshed = router
                        .refresh_binance_position_side(open_pos_side_label)
                        .await;
                    if refreshed != pos_side_param {
                        pos_side_param = refreshed;
                        tracing::warn!(
                            symbol = %binance_symbol,
                            pos_side = pos_side_param,
                            "Binance -4061 mismatch on market open/add; refreshed mode and retrying once"
                        );
                        res = self
                            .binance
                            .place_market_order_with_cid(
                                binance_symbol,
                                order_side,
                                formatted_qty,
                                pos_side_param,
                                false,
                                Some(&mkt_cid),
                            )
                            .await;
                    }
                }
                res
            } else {
                let req = ExecutionRequest {
                    symbol: binance_symbol.to_string(),
                    inst_id: event.inst_id.clone(),
                    order_side: order_side.to_string(),
                    pos_side: open_pos_side_label.to_string(),
                    quantity: formatted_qty,
                    price: None,
                    reference_price: Some(sizing_price),
                    time_in_force: None,
                    reduce_only: false,
                    leverage: Some(actual_leverage),
                    client_order_id: Some(mkt_cid.clone()),
                    source_exchange: source_exchange.clone(),
                };
                router.execute(&target_venue, &req).await
            }
        } else {
            self.binance
                .place_market_order_with_cid(
                    binance_symbol,
                    order_side,
                    formatted_qty,
                    "BOTH",
                    false,
                    Some(&mkt_cid),
                )
                .await
        };

        let now_str = Utc::now().to_rfc3339();
        if order_res.success {
            self.risk.record_order_success_for(&self.user_id).await;
            let avg_px = order_res
                .data
                .get("avgPrice")
                .and_then(|v| v.as_str())
                .and_then(|s| Decimal::from_str(s).ok())
                .filter(|&p| p > Decimal::ZERO)
                .unwrap_or(sizing_price);
            let exec_qty = Self::safe_decimal_val(order_res.data.get("executedQty"));
            let filled_qty = if exec_qty > Decimal::ZERO {
                exec_qty
            } else {
                formatted_qty
            };
            let real_notional = filled_qty * avg_px;
            let slippage_bps = -Self::calculate_worse_drift_pct(
                order_side,
                avg_px,
                event.trigger_price,
            ) * Decimal::from(10_000);
            self.metrics.inc_order_filled();
            if let Ok(bps_f) = slippage_bps.to_string().parse::<f64>() {
                self.metrics.record_slippage_bps(bps_f);
            }

            let tracked_open_price = if let Some(existing) = same_subpos_open {
                let total_pos_qty = existing.binance_qty + filled_qty;
                let weighted_px = if total_pos_qty > Decimal::ZERO {
                    ((existing.open_price * existing.binance_qty) + real_notional) / total_pos_qty
                } else {
                    avg_px
                };
                let new_notional = total_pos_qty * weighted_px;
                let (tp_px, sl_px) = Self::compute_tp_sl_prices(
                    &existing.side,
                    weighted_px,
                    existing.tp_pct.or(tp_pct_dec),
                    existing.sl_pct.or(sl_pct_dec),
                );
                let _ = sqlx::query(
                    r#"
                    UPDATE copy_trade_positions
                    SET binance_qty = ?1, open_price = ?2, notional_usd = ?3,
                        tp_pct = ?4, sl_pct = ?5, tp_price = ?6, sl_price = ?7,
                        updated_at = ?8
                    WHERE id = ?9
                    "#,
                )
                .bind(total_pos_qty.to_string())
                .bind(weighted_px.to_string())
                .bind(new_notional.to_string())
                .bind(existing.tp_pct.or(tp_pct_dec).map(|d| d.to_string()))
                .bind(existing.sl_pct.or(sl_pct_dec).map(|d| d.to_string()))
                .bind(tp_px.map(|d| d.to_string()))
                .bind(sl_px.map(|d| d.to_string()))
                .bind(&now_str)
                .bind(existing.id)
                .execute(&self.pool)
                .await;
                weighted_px
            } else {
                let side_label = if order_side == "SELL" { "short" } else { "long" };
                let (tp_px, sl_px) =
                    Self::compute_tp_sl_prices(side_label, avg_px, tp_pct_dec, sl_pct_dec);
                let _ = sqlx::query(
                    r#"
                    INSERT INTO copy_trade_positions (
                        user_id, trader_id, sub_pos_id, inst_id, binance_symbol,
                        side, binance_qty, open_price, leverage, notional_usd,
                        status, is_reversed, tp_pct, sl_pct, tp_price, sl_price,
                        created_at, updated_at, is_deleted
                    ) VALUES (
                        ?16, ?1, ?2, ?3, ?4,
                        ?5, ?6, ?7, ?8, ?9,
                        'open', ?10, ?11, ?12, ?13, ?14,
                        ?15, ?15, 0
                    )
                    "#,
                )
                .bind(event.trader_id)
                .bind(&event.sub_pos_id)
                .bind(&event.inst_id)
                .bind(binance_symbol)
                .bind(side_label)
                .bind(filled_qty.to_string())
                .bind(avg_px.to_string())
                .bind(actual_leverage)
                .bind(real_notional.to_string())
                .bind(eff_rule.reverse_copy)
                .bind(tp_pct_dec.map(|d| d.to_string()))
                .bind(sl_pct_dec.map(|d| d.to_string()))
                .bind(tp_px.map(|d| d.to_string()))
                .bind(sl_px.map(|d| d.to_string()))
                .bind(&now_str)
                .bind(self.db_user_id())
                .execute(&self.pool)
                .await;
                avg_px
            };

            let order_id_str = order_res
                .data
                .get("orderId")
                .map(|v| v.to_string().trim_matches('"').to_string());
            let client_oid_str = order_res
                .data
                .get("clientOrderId")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or(Some(mkt_cid.clone()));

            self.insert_order_log_ext(
                event.trader_id,
                &event.sub_pos_id,
                &event.event_type,
                binance_symbol,
                order_id_str.as_deref(),
                client_oid_str.as_deref(),
                order_side,
                formatted_qty,
                Some(filled_qty),
                Some(avg_px),
                Some(real_notional),
                Some(slippage_bps),
                "FILLED",
                None,
                &order_res.data,
            )
            .await;

            // Place complementary LIMIT order when price is unfavorable
            let mut limit_summary_line = String::new();
            let mut split_mode_tag = "全仓立即跟随";
            if let Some(rem_qty) = pending_limit_qty {
                let tif = &cfg.copy_limit_time_in_force;
                let lim_req_cid = make_client_order_id("l", &event.dedup_id);
                let limit_res = if let Some(ref router) = self.execution_router {
                    let target_venue = router
                        .resolve_venue_id(binance_symbol, &source_exchange)
                        .await;
                    if target_venue == VENUE_BINANCE_FUTURES {
                        let mut pos_side_param = router
                            .resolve_binance_position_side(open_pos_side_label)
                            .await;
                        let mut res = self
                            .binance
                            .place_limit_order_with_cid(
                                binance_symbol,
                                order_side,
                                rem_qty,
                                limit_price,
                                pos_side_param,
                                tif,
                                false,
                                Some(&lim_req_cid),
                            )
                            .await;
                        if is_position_side_mismatch(&res) {
                            let refreshed = router
                                .refresh_binance_position_side(open_pos_side_label)
                                .await;
                            if refreshed != pos_side_param {
                                pos_side_param = refreshed;
                                tracing::warn!(
                                    symbol = %binance_symbol,
                                    pos_side = pos_side_param,
                                    "Binance -4061 mismatch on limit open/add; refreshed mode and retrying once"
                                );
                                res = self
                                    .binance
                                    .place_limit_order_with_cid(
                                        binance_symbol,
                                        order_side,
                                        rem_qty,
                                        limit_price,
                                        pos_side_param,
                                        tif,
                                        false,
                                        Some(&lim_req_cid),
                                    )
                                    .await;
                            }
                        }
                        res
                    } else {
                        let req = ExecutionRequest {
                            symbol: binance_symbol.to_string(),
                            inst_id: event.inst_id.clone(),
                            order_side: order_side.to_string(),
                            pos_side: open_pos_side_label.to_string(),
                            quantity: rem_qty,
                            price: Some(limit_price),
                            reference_price: Some(sizing_price),
                            time_in_force: Some(tif.to_string()),
                            reduce_only: false,
                            leverage: Some(actual_leverage),
                            client_order_id: Some(lim_req_cid.clone()),
                            source_exchange: source_exchange.clone(),
                        };
                        router.execute(&target_venue, &req).await
                    }
                } else {
                    self.binance
                        .place_limit_order_with_cid(
                            binance_symbol,
                            order_side,
                            rem_qty,
                            limit_price,
                            "BOTH",
                            tif,
                            false,
                            Some(&lim_req_cid),
                        )
                        .await
                };
                let limit_action = if event.event_type == "ADD" {
                    "LIMIT_ADD"
                } else {
                    "LIMIT_OPEN"
                };
                if limit_res.success {
                    split_mode_tag = "半仓跟随 + 挂单";
                    let lim_oid = limit_res
                        .data
                        .get("orderId")
                        .map(|v| v.to_string().trim_matches('"').to_string());
                    let lim_cid = limit_res
                        .data
                        .get("clientOrderId")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let expire_at = Utc::now()
                        + chrono::Duration::seconds(cfg.copy_limit_max_wait_sec);
                    let expire_str = expire_at.to_rfc3339();
                    let pos_side_label = if order_side == "SELL" { "short" } else { "long" };

                    let _ = sqlx::query(
                        r#"
                        INSERT INTO copy_trade_pending_orders (
                            user_id, trader_id, sub_pos_id, inst_id, binance_symbol,
                            side, pos_side, trigger_price, limit_price, total_target_qty,
                            filled_market_qty, pending_qty, filled_limit_qty, binance_order_id,
                            client_order_id, time_in_force, status, expire_at,
                            created_at, updated_at, is_deleted
                        ) VALUES (
                            ?17, ?1, ?2, ?3, ?4,
                            ?5, ?6, ?7, ?8, ?9,
                            ?10, ?11, '0', ?12,
                            ?13, ?14, 'PENDING', ?15,
                            ?16, ?16, 0
                        )
                        "#,
                    )
                    .bind(event.trader_id)
                    .bind(&event.sub_pos_id)
                    .bind(&event.inst_id)
                    .bind(binance_symbol)
                    .bind(order_side)
                    .bind(pos_side_label)
                    .bind(event.trigger_price.to_string())
                    .bind(limit_price.to_string())
                    .bind(total_qty.to_string())
                    .bind(formatted_qty.to_string())
                    .bind(rem_qty.to_string())
                    .bind(lim_oid.as_deref())
                    .bind(lim_cid.as_deref())
                    .bind(tif)
                    .bind(&expire_str)
                    .bind(&now_str)
                    .bind(self.db_user_id())
                    .execute(&self.pool)
                    .await;

                    let _ = sqlx::query(
                        r#"
                        UPDATE copy_trade_positions
                        SET pending_qty = ?1, pending_price = ?2, pending_order_id = ?3,
                            pending_status = 'PENDING', pending_expire_at = ?4, updated_at = ?5
                        WHERE trader_id = ?6 AND sub_pos_id = ?7 AND status = 'open' AND is_deleted = 0
                          AND (user_id = ?8 OR (?8 = 'owner' AND user_id = 'default'))
                        "#,
                    )
                    .bind(rem_qty.to_string())
                    .bind(limit_price.to_string())
                    .bind(lim_oid.as_deref())
                    .bind(&expire_str)
                    .bind(&now_str)
                    .bind(event.trader_id)
                    .bind(&event.sub_pos_id)
                    .bind(&self.user_id)
                    .execute(&self.pool)
                    .await;

                    self.insert_order_log(
                        event.trader_id,
                        &event.sub_pos_id,
                        limit_action,
                        binance_symbol,
                        lim_oid.as_deref(),
                        lim_cid.as_deref(),
                        order_side,
                        rem_qty,
                        Some(limit_price),
                        Some(rem_qty * limit_price),
                        "PENDING",
                        None,
                        &limit_res.data,
                    )
                    .await;

                    limit_summary_line = format!(
                        "\n🎯 剩余挂单: <code>{rem_qty}</code> @ <code>{limit_price}</code> ({tif}, 有效期 {}s)",
                        cfg.copy_limit_max_wait_sec
                    );
                } else {
                    split_mode_tag = "半仓跟随 (挂单失败)";
                    let err_lim = limit_res
                        .error
                        .clone()
                        .unwrap_or_else(|| "Unknown limit order error".to_string());
                    self.insert_order_log(
                        event.trader_id,
                        &event.sub_pos_id,
                        limit_action,
                        binance_symbol,
                        None,
                        None,
                        order_side,
                        rem_qty,
                        Some(limit_price),
                        None,
                        "FAILED",
                        Some(&err_lim),
                        &limit_res.raw,
                    )
                    .await;
                    limit_summary_line = format!("\n⚠️ 剩余挂单失败: {err_lim}");
                }
            } else if let Some(reason) = split_fallback_reason {
                limit_summary_line = format!("\nℹ️ 策略回退: {reason}");
            }

            // Post-fill avgPx drift warning
            let warn_threshold =
                Decimal::from_f64_retain(cfg.binance_avg_px_drift_warn_pct)
                    .unwrap_or_else(|| Decimal::from_str("0.01").unwrap());
            let worse_pct = Self::calculate_worse_drift_pct(
                order_side,
                tracked_open_price,
                event.trigger_price,
            );
            let drift_warning_line = if warn_threshold > Decimal::ZERO && worse_pct > warn_threshold {
                tracing::warn!(
                    symbol = %binance_symbol,
                    ours = %tracked_open_price,
                    trader = %event.trigger_price,
                    "AvgPx drift warning triggered"
                );
                format!(
                    "\n⚠️ <b>均价偏离预警</b>: 我方持仓均价 <code>{:.4}</code> 劣于交易员 <code>{}</code> 达 <b>{:.2}%</b>，平仓时可能存在亏损风险",
                    tracked_open_price,
                    event.trigger_price,
                    worse_pct * Decimal::from(100)
                )
            } else {
                String::new()
            };

            let action_title = if event.event_type == "ADD" {
                "加仓"
            } else {
                "开仓"
            };
            let header_emoji = if pending_limit_qty.is_some() { "⚠️" } else { "🤖" };
            let ratio_line = add_ratio
                .map(|r| format!("\n📐 动态权重: <b>{:.2}x</b> (按交易员增量等比放大)", r))
                .unwrap_or_default();
            let sizing_line = sizing_note
                .map(|n| format!("\n⚖️ 仓位策略: <b>{n}</b>"))
                .unwrap_or_default();
            let direction_text = if order_side == "SELL" {
                "做空 🔴 (SELL)"
            } else {
                "做多 🟢 (BUY)"
            };
            let okx_judge_line = format!(
                "\n📡 OKX实时价 ({okx_price_source}): <code>{okx_price}</code> | 交易员开仓价: <code>{}</code> ({})",
                event.trigger_price,
                if favorable { "优势价位" } else { "劣势价位" }
            );
            let msg = format!(
                "{header_emoji} <b>【{split_mode_tag} - {action_title}】</b>\n\
                 ━━━━━━━━━━━━━━━━━━━━\n\
                 👤 交易员: <b>{trader_name}</b>\n\
                 🪙 标的代码: <code>{binance_symbol}</code>\n\
                 🧭 持仓方向: <b>{direction_text}</b>{okx_judge_line}\n\
                 📊 立即成交: <code>{formatted_qty}</code> (名义价值约 {real_notional:.1} USDT){sizing_line}{ratio_line}{limit_summary_line}\n\
                 💲 成交均价: <code>{avg_px}</code> (持仓均价: <code>{tracked_open_price:.4}</code>)\n\
                 ⚡ 杠杆模式: <b>{actual_leverage}x</b> ({} 全仓){drift_warning_line}\n\
                 ⏱ 发生时间: {} (GMT+8)\n\
                 ━━━━━━━━━━━━━━━━━━━━",
                cfg.binance_margin_type,
                crate::services::notifier::format_gmt8_now()
            );
            self.notify_html(&msg).await;
        } else {
            let err_msg = order_res
                .error
                .clone()
                .unwrap_or_else(|| "Unknown error".to_string());
            let unknown_state = Self::is_transport_or_unknown_error(&order_res.raw, &err_msg);
            let log_status = if unknown_state { "UNKNOWN" } else { "FAILED" };
            let tripped = self.risk.record_order_failure_for(&self.user_id, &err_msg).await;
            self.metrics.inc_order_failed();

            self.insert_order_log(
                event.trader_id,
                &event.sub_pos_id,
                &event.event_type,
                binance_symbol,
                None,
                Some(&mkt_cid),
                order_side,
                formatted_qty,
                None,
                None,
                log_status,
                Some(&err_msg),
                &order_res.raw,
            )
            .await;

            if unknown_state {
                self.outbox
                    .enqueue_for_user(
                        &self.user_id,
                        &format!("qry_unk:{mkt_cid}"),
                        "QUERY_UNKNOWN_ORDER",
                        json!({
                            "symbol": binance_symbol,
                            "client_order_id": mkt_cid,
                            "is_close": false,
                            "trader_id": event.trader_id,
                            "sub_pos_id": event.sub_pos_id,
                        }),
                        6,
                    )
                    .await;
            }

            let circuit_line = tripped
                .map(|r| format!("\n🚨 <b>触发连续失败自动熔断</b>: {r}"))
                .unwrap_or_default();
            let msg = format!(
                "❌ <b>【币安自动跟单 - 开仓失败】</b>\n\
                 ━━━━━━━━━━━━━━━━━━━━\n\
                 👤 交易员: <b>{trader_name}</b>\n\
                 🪙 标的: <code>{binance_symbol}</code>\n\
                 🚨 错误原因: {err_msg}{circuit_line}\n\
                 ━━━━━━━━━━━━━━━━━━━━"
            );
            self.notify_html(&msg).await;
        }
    }

    async fn fetch_live_position_with_retry(
        &self,
        binance_symbol: &str,
    ) -> Result<Option<(Decimal, Decimal)>, String> {
        let backoff_ms = [0u64, 400, 1200];
        let mut last_err = String::new();
        for (attempt, delay) in backoff_ms.iter().enumerate() {
            if *delay > 0 {
                sleep(Duration::from_millis(*delay)).await;
            }
            match self.binance.get_position_risk(Some(binance_symbol)).await {
                Ok(list) => {
                    for p in list {
                        let amt = Self::safe_decimal_val(p.get("positionAmt"));
                        if amt != Decimal::ZERO {
                            let entry_price = Self::safe_decimal_val(p.get("entryPrice"));
                            return Ok(Some((amt, entry_price)));
                        }
                    }
                    return Ok(None);
                }
                Err(err) => {
                    tracing::warn!(
                        symbol = %binance_symbol,
                        attempt,
                        error = %err,
                        "Binance get_position_risk failed"
                    );
                    last_err = err;
                }
            }
        }
        Err(last_err)
    }

    async fn place_reduce_only_market_with_retry(
        &self,
        binance_symbol: &str,
        close_side: &str,
        close_qty: Decimal,
        client_order_id: Option<&str>,
    ) -> OrderExecutionResult {
        let backoff_ms = [0u64, 500, 1500];
        let mut last_res = OrderExecutionResult {
            success: false,
            data: json!({}),
            error: Some("Not attempted".to_string()),
            raw: json!({}),
        };
        let closing_pos_side = if close_side.eq_ignore_ascii_case("SELL") {
            "long"
        } else {
            "short"
        };
        let mut pos_side_param = if let Some(ref router) = self.execution_router {
            router
                .resolve_binance_position_side(closing_pos_side)
                .await
        } else {
            "BOTH"
        };
        for (attempt, delay) in backoff_ms.iter().enumerate() {
            if *delay > 0 {
                sleep(Duration::from_millis(*delay)).await;
            }
            let res = self
                .binance
                .place_market_order_with_cid(
                    binance_symbol,
                    close_side,
                    close_qty,
                    pos_side_param,
                    true,
                    client_order_id,
                )
                .await;
            if res.success {
                self.emit_delta("copytrade", "close", Some(binance_symbol));
                return res;
            }
            if is_position_side_mismatch(&res) {
                if let Some(ref router) = self.execution_router {
                    let refreshed = router
                        .refresh_binance_position_side(closing_pos_side)
                        .await;
                    if refreshed != pos_side_param {
                        pos_side_param = refreshed;
                        tracing::warn!(
                            symbol = %binance_symbol,
                            pos_side = pos_side_param,
                            "Binance -4061 mismatch on close; refreshed mode and retrying"
                        );
                        last_res = res;
                        continue;
                    }
                }
            }
            let is_reduce_rejected = res.raw.get("code").and_then(|c| c.as_i64()) == Some(-2022)
                || res
                    .error
                    .as_deref()
                    .map(|e| e.contains("-2022") || e.contains("ReduceOnly Order is rejected"))
                    .unwrap_or(false);
            last_res = res;
            if is_reduce_rejected {
                break;
            }
            tracing::warn!(
                symbol = %binance_symbol,
                side = %close_side,
                qty = %close_qty,
                attempt,
                error = ?last_res.error,
                "Binance reduceOnly close order failed; retrying"
            );
        }
        last_res
    }

    async fn has_any_target_trader_open_okx_symbol(&self, binance_symbol: &str) -> bool {
        let rows = sqlx::query(
            r#"
            SELECT t.unique_code, p.inst_id
            FROM trader_positions p
            JOIN monitored_traders t ON p.trader_id = t.id
            WHERE p.sub_pos_status = 'open'
              AND p.is_deleted = 0
              AND t.is_deleted = 0
              AND t.is_active = 1
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let aliases = self.config.snapshot().stock_token_aliases.clone();
        for row in rows {
            let unique_code: String = row.try_get("unique_code").unwrap_or_default();
            let inst_id: String = row.try_get("inst_id").unwrap_or_default();
            if self.is_trader_target(&unique_code)
                && Self::convert_okx_inst_to_binance_with_aliases(&inst_id, &aliases) == binance_symbol
            {
                return true;
            }
        }
        false
    }

    async fn handle_close_or_reduce(
        &self,
        event: &PositionEvent,
        binance_symbol: &str,
        trader_name: &str,
    ) {
        let sibling_okx_rows = if event.event_type == "CLOSE" {
            sqlx::query(
                "SELECT raw_data FROM trader_positions WHERE trader_id = ?1 AND inst_id = ?2 AND sub_pos_id != ?3 AND sub_pos_status = 'open' AND is_deleted = 0",
            )
            .bind(event.trader_id)
            .bind(&event.inst_id)
            .bind(&event.sub_pos_id)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default()
        } else {
            vec![]
        };

        // Cancel active pending limit orders; only cancel by symbol if no other sub-position remains open
        let symbol_fallback = if event.event_type == "CLOSE" && sibling_okx_rows.is_empty() {
            Some(binance_symbol)
        } else {
            None
        };
        let cancelled_pending = self
            .pending_service
            .cancel_for_sub_pos_for_user(
                &self.user_id,
                event.trader_id,
                &event.sub_pos_id,
                symbol_fallback,
            )
            .await;
        if cancelled_pending > 0 {
            tracing::info!(
                symbol = %binance_symbol,
                sub_pos_id = %event.sub_pos_id,
                cancelled_pending,
                "Cancelled pending limit orders before close/reduce"
            );
        }

        // 1. Short DB read
        let exact_row = sqlx::query(
            r#"
            SELECT * FROM copy_trade_positions
            WHERE trader_id = ?1 AND sub_pos_id = ?2 AND status = 'open' AND is_deleted = 0
              AND (user_id = ?3 OR (?3 = 'owner' AND user_id = 'default'))
            LIMIT 1
            "#,
        )
        .bind(event.trader_id)
        .bind(&event.sub_pos_id)
        .bind(&self.user_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();

        let open_pos = match exact_row {
            Some(r) => Some(row_to_copy_position(&r)),
            None => sqlx::query(
                r#"
                SELECT * FROM copy_trade_positions
                WHERE trader_id = ?1 AND binance_symbol = ?2 AND status = 'open' AND is_deleted = 0
                  AND (user_id = ?3 OR (?3 = 'owner' AND user_id = 'default'))
                LIMIT 1
                "#,
            )
            .bind(event.trader_id)
            .bind(binance_symbol)
            .bind(&self.user_id)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten()
            .map(|r| row_to_copy_position(&r)),
        };

        // Non-Binance venues query live venue position before routing reduce/close
        if let Some(ref router) = self.execution_router {
            let source_exchange = self.resolve_trader_source_exchange(event.trader_id).await;
            let target_venue = router
                .resolve_venue_id(binance_symbol, &source_exchange)
                .await;
            if target_venue != VENUE_BINANCE_FUTURES {
                let Some(pos) = open_pos else {
                    return;
                };
                let now_check = Utc::now().to_rfc3339();
                let live_venue_qty_opt: Option<Decimal> = match target_venue.as_str() {
                    VENUE_OKX_SWAP => {
                        let okx_inst =
                            crate::services::execution_router::OkxSwapVenue::symbol_to_swap_inst(
                                binance_symbol,
                                &event.inst_id,
                            );
                        let ct_val = self
                            .okx
                            .get_swap_ct_val(&okx_inst)
                            .await
                            .unwrap_or(Decimal::ONE);
                        match self.okx.get_account_positions(Some(&okx_inst)).await {
                            Ok(list) => {
                                let mut matched = Decimal::ZERO;
                                for item in list {
                                    let pos_val = Self::safe_decimal_val(item.get("pos"));
                                    if pos_val == Decimal::ZERO {
                                        continue;
                                    }
                                    let ps = item
                                        .get("posSide")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("net")
                                        .to_ascii_lowercase();
                                    let side_matches = match ps.as_str() {
                                        "long" => pos.side.eq_ignore_ascii_case("long"),
                                        "short" => pos.side.eq_ignore_ascii_case("short"),
                                        _ => {
                                            (pos.side.eq_ignore_ascii_case("long")
                                                && pos_val > Decimal::ZERO)
                                                || (pos.side.eq_ignore_ascii_case("short")
                                                    && pos_val < Decimal::ZERO)
                                        }
                                    };
                                    if side_matches {
                                        matched += pos_val.abs() * ct_val;
                                    }
                                }
                                Some(matched.normalize())
                            }
                            Err(err_msg) => {
                                let full_err =
                                    format!("平仓前查询 OKX 实时持仓失败，已保留本地仓位: {err_msg}");
                                self.insert_order_log(
                                    event.trader_id,
                                    &event.sub_pos_id,
                                    &event.event_type,
                                    binance_symbol,
                                    None,
                                    None,
                                    "NONE",
                                    Decimal::ZERO,
                                    None,
                                    None,
                                    "FAILED",
                                    Some(&full_err),
                                    &json!({ "venue": VENUE_OKX_SWAP }),
                                )
                                .await;
                                return;
                            }
                        }
                    }
                    VENUE_HYPERLIQUID => {
                        let snap = self.config.snapshot();
                        let query_addr = if !snap.hyperliquid_vault_address.trim().is_empty() {
                            snap.hyperliquid_vault_address.trim().to_ascii_lowercase()
                        } else if !snap.hyperliquid_wallet_address.trim().is_empty() {
                            snap.hyperliquid_wallet_address.trim().to_ascii_lowercase()
                        } else {
                            crate::collectors::hyperliquid::derive_eth_address(
                                &snap.hyperliquid_private_key,
                            )
                            .unwrap_or_default()
                        };
                        if let (Some(ref hl), false) = (&self.hyperliquid, query_addr.is_empty()) {
                            let coin =
                                crate::services::execution_router::HyperliquidVenue::symbol_to_coin(
                                    binance_symbol,
                                );
                            match hl
                                .get_account_state_at(&snap.hyperliquid_info_url, &query_addr)
                                .await
                            {
                                Ok(acct) => {
                                    let mut matched = Decimal::ZERO;
                                    if let Some(items) =
                                        acct.get("assetPositions").and_then(|v| v.as_array())
                                    {
                                        for entry in items {
                                            let Some(p) = entry.get("position") else {
                                                continue;
                                            };
                                            let c = p
                                                .get("coin")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or("")
                                                .trim()
                                                .to_uppercase();
                                            if c != coin {
                                                continue;
                                            }
                                            let szi = Self::safe_decimal_val(p.get("szi"));
                                            let side_matches = (pos
                                                .side
                                                .eq_ignore_ascii_case("long")
                                                && szi > Decimal::ZERO)
                                                || (pos.side.eq_ignore_ascii_case("short")
                                                    && szi < Decimal::ZERO);
                                            if side_matches {
                                                matched += szi.abs();
                                            }
                                        }
                                    }
                                    Some(matched.normalize())
                                }
                                Err(err_msg) => {
                                    let full_err = format!(
                                        "平仓前查询 Hyperliquid 实时持仓失败，已保留本地仓位: {err_msg}"
                                    );
                                    self.insert_order_log(
                                        event.trader_id,
                                        &event.sub_pos_id,
                                        &event.event_type,
                                        binance_symbol,
                                        None,
                                        None,
                                        "NONE",
                                        Decimal::ZERO,
                                        None,
                                        None,
                                        "FAILED",
                                        Some(&full_err),
                                        &json!({ "venue": VENUE_HYPERLIQUID }),
                                    )
                                    .await;
                                    return;
                                }
                            }
                        } else {
                            None
                        }
                    }
                    _ => None,
                };

                if let Some(live_qty) = live_venue_qty_opt {
                    if live_qty <= Decimal::ZERO {
                        let _ = sqlx::query(
                            "UPDATE copy_trade_positions SET status = 'closed', closed_at = COALESCE(closed_at, ?1), updated_at = ?1 WHERE id = ?2",
                        )
                        .bind(&now_check)
                        .bind(pos.id)
                        .execute(&self.pool)
                        .await;
                        self.emit_delta("copytrade", "close", Some(binance_symbol));
                        return;
                    }
                }
                let avail_qty = live_venue_qty_opt
                    .map(|l| l.min(pos.binance_qty))
                    .unwrap_or(pos.binance_qty);

                let close_side = if pos.side.eq_ignore_ascii_case("long") {
                    "SELL"
                } else {
                    "BUY"
                };
                let is_partial = event.event_type == "REDUCE" && avail_qty > Decimal::ZERO;
                let close_qty = if is_partial {
                    let raw = event.raw_data.as_ref().and_then(|v| v.as_object());
                    let prev_size = Self::safe_decimal_val(raw.and_then(|m| m.get("prev_size")));
                    let cur_size = Self::safe_decimal_val(raw.and_then(|m| m.get("cur_size")))
                        .max(event.pos_size.unwrap_or(Decimal::ZERO));
                    if prev_size <= Decimal::ZERO
                        || cur_size <= Decimal::ZERO
                        || cur_size >= prev_size
                    {
                        self.insert_order_log(
                            event.trader_id,
                            &event.sub_pos_id,
                            &event.event_type,
                            binance_symbol,
                            None,
                            None,
                            close_side,
                            Decimal::ZERO,
                            None,
                            None,
                            "SKIPPED",
                            Some("REDUCE 事件缺少有效的仓位缩减比例，已跳过以免误减仓"),
                            &json!({ "prev_size": prev_size.to_string(), "cur_size": cur_size.to_string() }),
                        )
                        .await;
                        return;
                    }
                    let q = ((avail_qty * (prev_size - cur_size)) / prev_size)
                        .round_dp(8)
                        .normalize();
                    if q <= Decimal::ZERO {
                        self.insert_order_log(
                            event.trader_id,
                            &event.sub_pos_id,
                            &event.event_type,
                            binance_symbol,
                            None,
                            None,
                            close_side,
                            Decimal::ZERO,
                            None,
                            None,
                            "SKIPPED",
                            Some("计算出的等比减仓数量为 0，已跳过"),
                            &json!({ "prev_size": prev_size.to_string(), "cur_size": cur_size.to_string() }),
                        )
                        .await;
                        return;
                    }
                    q
                } else {
                    avail_qty
                };
                let close_cid = make_client_order_id("c", &event.dedup_id);
                let ref_px = event
                    .current_price
                    .filter(|&p| p > Decimal::ZERO)
                    .or_else(|| (event.trigger_price > Decimal::ZERO).then_some(event.trigger_price));
                let req = ExecutionRequest {
                    symbol: binance_symbol.to_string(),
                    inst_id: event.inst_id.clone(),
                    order_side: close_side.to_string(),
                    pos_side: pos.side.clone(),
                    quantity: close_qty,
                    price: None,
                    reference_price: ref_px,
                    time_in_force: None,
                    reduce_only: true,
                    leverage: Some(pos.leverage),
                    client_order_id: Some(close_cid.clone()),
                    source_exchange,
                };
                let order_res = router.execute(&target_venue, &req).await;
                let now_str = Utc::now().to_rfc3339();
                if order_res.success {
                    self.risk.record_order_success_for(&self.user_id).await;
                    let close_px = order_res
                        .data
                        .get("avgPrice")
                        .and_then(|v| v.as_str())
                        .and_then(|s| Decimal::from_str(s).ok())
                        .filter(|&p| p > Decimal::ZERO)
                        .or_else(|| event.current_price.filter(|&p| p > Decimal::ZERO))
                        .unwrap_or(event.trigger_price);
                    let filled_close = Self::safe_decimal_val(order_res.data.get("executedQty"));
                    let real_close_qty = if filled_close > Decimal::ZERO {
                        filled_close
                    } else {
                        close_qty
                    };
                    let pnl = if pos.open_price > Decimal::ZERO && close_px > Decimal::ZERO {
                        if close_side == "BUY" {
                            (pos.open_price - close_px) * real_close_qty
                        } else {
                            (close_px - pos.open_price) * real_close_qty
                        }
                    } else {
                        Decimal::ZERO
                    };
                    let new_realized = pos.realized_pnl.unwrap_or(Decimal::ZERO) + pnl;
                    if is_partial {
                        let rem = (pos.binance_qty - real_close_qty).max(Decimal::ZERO);
                        let rem_notional = (rem * pos.open_price).round_dp(8).normalize();
                        let _ = sqlx::query(
                            "UPDATE copy_trade_positions SET binance_qty = ?1, notional_usd = ?2, realized_pnl = ?3, updated_at = ?4 WHERE id = ?5",
                        )
                        .bind(rem.to_string())
                        .bind(rem_notional.to_string())
                        .bind(new_realized.to_string())
                        .bind(&now_str)
                        .bind(pos.id)
                        .execute(&self.pool)
                        .await;
                    } else {
                        let _ = sqlx::query(
                            "UPDATE copy_trade_positions SET status = 'closed', close_price = ?1, realized_pnl = ?2, closed_at = ?3, updated_at = ?3 WHERE id = ?4",
                        )
                        .bind(close_px.to_string())
                        .bind(new_realized.to_string())
                        .bind(&now_str)
                        .bind(pos.id)
                        .execute(&self.pool)
                        .await;
                    }
                    self.insert_order_log(
                        event.trader_id,
                        &event.sub_pos_id,
                        &event.event_type,
                        binance_symbol,
                        order_res.data.get("orderId").and_then(|v| v.as_str()),
                        Some(&close_cid),
                        close_side,
                        real_close_qty,
                        Some(close_px),
                        None,
                        "FILLED",
                        None,
                        &order_res.data,
                    )
                    .await;
                    self.emit_delta("copytrade", "close", Some(binance_symbol));
                } else {
                    let err_msg = order_res
                        .error
                        .clone()
                        .unwrap_or_else(|| "Venue close failed".to_string());
                    self.insert_order_log(
                        event.trader_id,
                        &event.sub_pos_id,
                        &event.event_type,
                        binance_symbol,
                        None,
                        Some(&close_cid),
                        close_side,
                        close_qty,
                        None,
                        None,
                        "FAILED",
                        Some(&err_msg),
                        &order_res.raw,
                    )
                    .await;
                    let _ = self.risk.record_order_failure_for(&self.user_id, &err_msg).await;
                }
                return;
            }
        }

        // 2. External HTTP I/O outside any transaction (never swallow errors as empty position)
        let live_pos = match self.fetch_live_position_with_retry(binance_symbol).await {
            Ok(pos) => pos,
            Err(err_msg) => {
                tracing::error!(
                    symbol = %binance_symbol,
                    sub_pos_id = %event.sub_pos_id,
                    error = %err_msg,
                    "Failed to query live Binance position before close/reduce; keeping DB position open for safety-net"
                );
                let full_err = format!("平仓前查询币安实时持仓失败，已保留持仓等待兜底: {err_msg}");
                self.insert_order_log(
                    event.trader_id,
                    &event.sub_pos_id,
                    &event.event_type,
                    binance_symbol,
                    None,
                    None,
                    "NONE",
                    Decimal::ZERO,
                    None,
                    None,
                    "FAILED",
                    Some(&full_err),
                    &json!({}),
                )
                .await;
                let msg = format!(
                    "❌ <b>【币安自动跟单 - 平仓前查仓失败】</b>\n\
                     ━━━━━━━━━━━━━━━━━━━━\n\
                     👤 交易员: <b>{trader_name}</b>\n\
                     🪙 标的: <code>{binance_symbol}</code>\n\
                     🚨 错误原因: {err_msg}\n\
                     🛡 已保留本地持仓记录，等待对账兜底自动补平。\n\
                     ━━━━━━━━━━━━━━━━━━━━"
                );
                self.notify_html(&msg).await;
                return;
            }
        };

        let now_str = Utc::now().to_rfc3339();
        let Some((live_amt, live_entry_price)) = live_pos else {
            let positions_to_close: Vec<CopyTradePosition> =
                if event.event_type == "CLOSE" && sibling_okx_rows.is_empty() {
                    sqlx::query(
                        "SELECT * FROM copy_trade_positions WHERE trader_id = ?1 AND binance_symbol = ?2 AND status = 'open' AND is_deleted = 0 AND (user_id = ?3 OR (?3 = 'owner' AND user_id = 'default')) ORDER BY id ASC",
                    )
                    .bind(event.trader_id)
                    .bind(binance_symbol)
                    .bind(&self.user_id)
                    .fetch_all(&self.pool)
                    .await
                    .unwrap_or_default()
                    .iter()
                    .map(row_to_copy_position)
                    .collect()
                } else if let Some(pos) = open_pos {
                    vec![pos]
                } else {
                    Vec::new()
                };
            self.close_already_flat_binance_positions(&positions_to_close, binance_symbol, &now_str)
                .await;
            return;
        };

        let is_full_symbol_close = event.event_type == "CLOSE"
            && sibling_okx_rows.is_empty()
            && !self.has_any_target_trader_open_okx_symbol(binance_symbol).await;

        let close_side = if live_amt < Decimal::ZERO {
            "BUY"
        } else {
            "SELL"
        };
        let (avail_qty, base_open_price) = if is_full_symbol_close {
            let entry_px = open_pos
                .as_ref()
                .map(|p| p.open_price)
                .filter(|&p| p > Decimal::ZERO)
                .unwrap_or(live_entry_price);
            (live_amt.abs(), entry_px)
        } else if let Some(ref pos) = open_pos {
            (pos.binance_qty.min(live_amt.abs()), pos.open_price)
        } else {
            (live_amt.abs(), live_entry_price)
        };

        let rules = self.binance.get_symbol_rules(binance_symbol).await;
        let (step_size, min_qty, min_notional) = rules
            .as_ref()
            .map(|r| (r.step_size, r.min_qty, r.min_notional))
            .unwrap_or((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));

        let mut is_partial_reduce = false;
        let mut target_qty = avail_qty;
        if event.event_type == "REDUCE" {
            let raw = event.raw_data.as_ref().and_then(|v| v.as_object());
            let prev_size = Self::safe_decimal_val(raw.and_then(|m| m.get("prev_size")));
            let cur_size = Self::safe_decimal_val(raw.and_then(|m| m.get("cur_size")))
                .max(event.pos_size.unwrap_or(Decimal::ZERO));

            if prev_size <= Decimal::ZERO || cur_size <= Decimal::ZERO || cur_size >= prev_size {
                self.insert_order_log(
                    event.trader_id,
                    &event.sub_pos_id,
                    &event.event_type,
                    binance_symbol,
                    None,
                    None,
                    close_side,
                    Decimal::ZERO,
                    None,
                    None,
                    "SKIPPED",
                    Some("REDUCE 事件缺少有效的仓位缩减比例，已跳过以免误全平"),
                    &json!({ "prev_size": prev_size.to_string(), "cur_size": cur_size.to_string() }),
                )
                .await;
                return;
            }

            let desired_qty = (avail_qty * (prev_size - cur_size)) / prev_size;
            let mut formatted_reduce = if step_size > Decimal::ZERO {
                format_quantity(desired_qty, step_size)
            } else {
                desired_qty
            };

            let cur_price = self
                .binance
                .get_symbol_price(binance_symbol)
                .await
                .unwrap_or(base_open_price);
            let mut min_valid_qty = min_qty;
            if cur_price > Decimal::ZERO && min_notional > Decimal::ZERO {
                let notional_qty = calculate_order_quantity(
                    min_notional,
                    cur_price,
                    min_qty,
                    step_size,
                    min_notional,
                );
                if notional_qty > min_valid_qty {
                    min_valid_qty = notional_qty;
                }
            }

            let below_min = formatted_reduce < min_qty
                || (cur_price > Decimal::ZERO
                    && min_notional > Decimal::ZERO
                    && formatted_reduce * cur_price < min_notional);

            if below_min {
                let safe_to_bump = desired_qty > Decimal::ZERO
                    && min_valid_qty > Decimal::ZERO
                    && min_valid_qty < avail_qty
                    && (avail_qty - min_valid_qty) >= min_qty
                    && min_valid_qty <= desired_qty * Decimal::from(2);
                if safe_to_bump {
                    formatted_reduce = min_valid_qty;
                } else {
                    self.insert_order_log(
                        event.trader_id,
                        &event.sub_pos_id,
                        &event.event_type,
                        binance_symbol,
                        None,
                        None,
                        close_side,
                        Decimal::ZERO,
                        None,
                        None,
                        "SKIPPED",
                        Some("按比例减仓数量低于币安最小下单门槛，已跳过本次减仓以保留仓位"),
                        &json!({
                            "desired_qty": desired_qty.to_string(),
                            "min_valid_qty": min_valid_qty.to_string(),
                            "avail_qty": avail_qty.to_string()
                        }),
                    )
                    .await;
                    return;
                }
            }

            let remaining_after = avail_qty - formatted_reduce;
            if formatted_reduce <= Decimal::ZERO
                || remaining_after < min_qty
                || remaining_after <= Decimal::ZERO
            {
                self.insert_order_log(
                    event.trader_id,
                    &event.sub_pos_id,
                    &event.event_type,
                    binance_symbol,
                    None,
                    None,
                    close_side,
                    Decimal::ZERO,
                    None,
                    None,
                    "SKIPPED",
                    Some("减仓后剩余仓位不足最小保留门槛，已跳过以免误全平"),
                    &json!({
                        "formatted_reduce": formatted_reduce.to_string(),
                        "remaining_after": remaining_after.to_string(),
                        "avail_qty": avail_qty.to_string()
                    }),
                )
                .await;
                return;
            }

            target_qty = formatted_reduce;
            is_partial_reduce = true;
        } else if !sibling_okx_rows.is_empty() {
            // Trader closed one sub-position while other sub-positions for the same symbol remain open on OKX.
            let open_symbol_rows: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM copy_trade_positions WHERE trader_id = ?1 AND binance_symbol = ?2 AND status = 'open' AND is_deleted = 0 AND (user_id = ?3 OR (?3 = 'owner' AND user_id = 'default'))",
            )
            .bind(event.trader_id)
            .bind(binance_symbol)
            .bind(&self.user_id)
            .fetch_one(&self.pool)
            .await
            .unwrap_or(0);

            if open_symbol_rows <= 1 {
                let remaining_okx_size: Decimal = sibling_okx_rows
                    .iter()
                    .filter_map(|r| r.try_get::<String, _>("raw_data").ok())
                    .filter_map(|s| serde_json::from_str::<Value>(&s).ok())
                    .map(|v| ChangeDetector::extract_pos_size(&v, None))
                    .sum();
                let closed_okx_size = event.pos_size.unwrap_or(Decimal::ZERO);
                let total_okx_size = closed_okx_size + remaining_okx_size;
                if closed_okx_size > Decimal::ZERO
                    && remaining_okx_size > Decimal::ZERO
                    && total_okx_size > Decimal::ZERO
                {
                    let desired_qty = (avail_qty * closed_okx_size) / total_okx_size;
                    let formatted_reduce = if step_size > Decimal::ZERO {
                        format_quantity(desired_qty, step_size)
                    } else {
                        desired_qty
                    };
                    let remaining_after = avail_qty - formatted_reduce;
                    if formatted_reduce >= min_qty
                        && formatted_reduce > Decimal::ZERO
                        && remaining_after >= min_qty
                        && remaining_after > Decimal::ZERO
                    {
                        target_qty = formatted_reduce;
                        is_partial_reduce = true;
                    }
                }
            }
        }

        let mut close_qty = if step_size > Decimal::ZERO {
            format_quantity(target_qty, step_size)
        } else {
            target_qty
        };
        if close_qty <= Decimal::ZERO {
            if is_partial_reduce || event.event_type == "REDUCE" {
                return;
            }
            close_qty = avail_qty;
        }

        let close_cid = make_client_order_id("c", &event.dedup_id);
        let order_res = self
            .place_reduce_only_market_with_retry(
                binance_symbol,
                close_side,
                close_qty,
                Some(&close_cid),
            )
            .await;

        if order_res.success {
            self.risk.record_order_success_for(&self.user_id).await;
            let exec_qty_raw = Self::safe_decimal_val(order_res.data.get("executedQty"));
            let actual_close_qty = if exec_qty_raw > Decimal::ZERO {
                exec_qty_raw
            } else {
                close_qty
            };
            let mut close_px = order_res
                .data
                .get("avgPrice")
                .and_then(|v| v.as_str())
                .and_then(|s| Decimal::from_str(s).ok())
                .filter(|&p| p > Decimal::ZERO)
                .unwrap_or(Decimal::ZERO);
            if close_px <= Decimal::ZERO {
                let order_id_opt = order_res
                    .data
                    .get("orderId")
                    .map(|v| v.to_string().trim_matches('"').to_string())
                    .filter(|s| !s.is_empty());
                let q_res = self
                    .binance
                    .query_order(binance_symbol, order_id_opt.as_deref(), Some(&close_cid))
                    .await;
                if q_res.success {
                    close_px = q_res
                        .data
                        .get("avgPrice")
                        .and_then(|v| v.as_str())
                        .and_then(|s| Decimal::from_str(s).ok())
                        .filter(|&p| p > Decimal::ZERO)
                        .unwrap_or(Decimal::ZERO);
                }
            }
            if close_px <= Decimal::ZERO {
                close_px = self
                    .binance
                    .get_symbol_price(binance_symbol)
                    .await
                    .unwrap_or(event.trigger_price);
            }

            let pnl = if close_side == "BUY" {
                (base_open_price - close_px) * actual_close_qty
            } else {
                (close_px - base_open_price) * actual_close_qty
            };
            let slippage_bps = -Self::calculate_worse_drift_pct(
                close_side,
                close_px,
                event.trigger_price,
            ) * Decimal::from(10_000);
            self.metrics.inc_order_filled();
            if let Ok(bps_f) = slippage_bps.to_string().parse::<f64>() {
                self.metrics.record_slippage_bps(bps_f);
            }

            let fully_closed = !is_partial_reduce
                || (actual_close_qty >= live_amt.abs())
                || open_pos
                    .as_ref()
                    .map(|p| (p.binance_qty - actual_close_qty) <= Decimal::ZERO)
                    .unwrap_or(false);

            let mut remaining_qty = Decimal::ZERO;
            if let Some(pos) = open_pos {
                let new_realized = pos.realized_pnl.unwrap_or(Decimal::ZERO) + pnl;
                if fully_closed {
                    let _ = sqlx::query(
                        r#"
                        UPDATE copy_trade_positions
                        SET status = 'closed', close_price = ?1, realized_pnl = ?2, closed_at = ?3, updated_at = ?3
                        WHERE id = ?4
                        "#,
                    )
                    .bind(close_px.to_string())
                    .bind(new_realized.to_string())
                    .bind(&now_str)
                    .bind(pos.id)
                    .execute(&self.pool)
                    .await;

                    if is_full_symbol_close {
                        let _ = sqlx::query(
                            r#"
                            UPDATE copy_trade_positions
                            SET status = 'closed', close_price = COALESCE(close_price, ?1), closed_at = COALESCE(closed_at, ?2), updated_at = ?2
                            WHERE trader_id = ?3 AND binance_symbol = ?4 AND status = 'open' AND is_deleted = 0 AND id != ?5
                              AND (user_id = ?6 OR (?6 = 'owner' AND user_id = 'default'))
                            "#,
                        )
                        .bind(close_px.to_string())
                        .bind(&now_str)
                        .bind(event.trader_id)
                        .bind(binance_symbol)
                        .bind(pos.id)
                        .bind(&self.user_id)
                        .execute(&self.pool)
                        .await;
                    }
                } else {
                    remaining_qty = pos.binance_qty - actual_close_qty;
                    let new_notional = remaining_qty * pos.open_price;
                    let _ = sqlx::query(
                        r#"
                        UPDATE copy_trade_positions
                        SET binance_qty = ?1, notional_usd = ?2, realized_pnl = ?3, updated_at = ?4
                        WHERE id = ?5
                        "#,
                    )
                    .bind(remaining_qty.to_string())
                    .bind(new_notional.to_string())
                    .bind(new_realized.to_string())
                    .bind(&now_str)
                    .bind(pos.id)
                    .execute(&self.pool)
                    .await;
                }
            } else {
                let tracked_qty = if fully_closed {
                    actual_close_qty
                } else {
                    let rem = (live_amt.abs() - actual_close_qty).max(Decimal::ZERO);
                    remaining_qty = rem;
                    rem
                };
                let side_label = if close_side == "BUY" { "short" } else { "long" };
                let status_label = if fully_closed { "closed" } else { "open" };
                let close_px_opt = if fully_closed {
                    Some(close_px.to_string())
                } else {
                    None
                };
                let closed_at_opt = if fully_closed {
                    Some(now_str.clone())
                } else {
                    None
                };
                let _ = sqlx::query(
                    r#"
                    INSERT INTO copy_trade_positions (
                        user_id, trader_id, sub_pos_id, inst_id, binance_symbol,
                        side, binance_qty, open_price, close_price, leverage,
                        notional_usd, status, realized_pnl, closed_at,
                        created_at, updated_at, is_deleted
                    ) VALUES (
                        ?14, ?1, ?2, ?3, ?4,
                        ?5, ?6, ?7, ?8, 20,
                        ?9, ?10, ?11, ?12,
                        ?13, ?13, 0
                    )
                    "#,
                )
                .bind(event.trader_id)
                .bind(&event.sub_pos_id)
                .bind(&event.inst_id)
                .bind(binance_symbol)
                .bind(side_label)
                .bind(tracked_qty.to_string())
                .bind(base_open_price.to_string())
                .bind(close_px_opt)
                .bind((tracked_qty * base_open_price).to_string())
                .bind(status_label)
                .bind(pnl.to_string())
                .bind(closed_at_opt)
                .bind(&now_str)
                .bind(self.db_user_id())
                .execute(&self.pool)
                .await;
            }

            let order_id_str = order_res
                .data
                .get("orderId")
                .map(|v| v.to_string().trim_matches('"').to_string());
            let client_oid_str = order_res
                .data
                .get("clientOrderId")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or(Some(close_cid));

            self.insert_order_log_ext(
                event.trader_id,
                &event.sub_pos_id,
                &event.event_type,
                binance_symbol,
                order_id_str.as_deref(),
                client_oid_str.as_deref(),
                close_side,
                close_qty,
                Some(actual_close_qty),
                Some(close_px),
                Some(actual_close_qty * close_px),
                Some(slippage_bps),
                "FILLED",
                None,
                &order_res.data,
            )
            .await;

            let pnl_sign = if pnl >= Decimal::ZERO { "+" } else { "" };
            let pnl_emoji = if pnl >= Decimal::ZERO { "🎉" } else { "📉" };
            let action_label = if fully_closed {
                "平仓成功"
            } else {
                "部分减仓成功"
            };
            let remain_line = if !fully_closed {
                format!("\n📦 剩余持仓: <code>{remaining_qty}</code>")
            } else {
                String::new()
            };
            let side_action = if close_side == "BUY" {
                "买入平空 (BUY)"
            } else {
                "卖出平多 (SELL)"
            };
            let msg = format!(
                "🤖 <b>【币安自动跟单 - {action_label}】</b>\n\
                 ━━━━━━━━━━━━━━━━━━━━\n\
                 👤 交易员: <b>{trader_name}</b>\n\
                 🪙 标的代码: <code>{binance_symbol}</code>\n\
                 🧭 执行动作: <b>{side_action}</b>\n\
                 📊 执行数量: <code>{actual_close_qty}</code>{remain_line}\n\
                 💲 开仓均价: <code>{base_open_price}</code>\n\
                 💲 平仓均价: <code>{close_px}</code>\n\
                 {pnl_emoji} 本次盈亏: <b>{pnl_sign}{pnl:.2} USDT</b>\n\
                 ⏱ 发生时间: {} (GMT+8)\n\
                 ━━━━━━━━━━━━━━━━━━━━",
                crate::services::notifier::format_gmt8_now()
            );
            self.notify_html(&msg).await;
        } else {
            let err_msg = order_res
                .error
                .clone()
                .unwrap_or_else(|| "Unknown error".to_string());
            let unknown_state = Self::is_transport_or_unknown_error(&order_res.raw, &err_msg);
            let log_status = if unknown_state { "UNKNOWN" } else { "FAILED" };
            let tripped = self.risk.record_order_failure_for(&self.user_id, &err_msg).await;
            self.metrics.inc_order_failed();

            self.insert_order_log(
                event.trader_id,
                &event.sub_pos_id,
                &event.event_type,
                binance_symbol,
                None,
                Some(&close_cid),
                close_side,
                close_qty,
                None,
                None,
                log_status,
                Some(&err_msg),
                &order_res.raw,
            )
            .await;

            if unknown_state {
                self.outbox
                    .enqueue_for_user(
                        &self.user_id,
                        &format!("qry_unk:{close_cid}"),
                        "QUERY_UNKNOWN_ORDER",
                        json!({
                            "symbol": binance_symbol,
                            "client_order_id": close_cid,
                            "is_close": event.event_type == "CLOSE",
                            "trader_id": event.trader_id,
                            "sub_pos_id": event.sub_pos_id,
                        }),
                        6,
                    )
                    .await;
            } else if event.event_type == "CLOSE" && !err_msg.contains("-2022") {
                self.outbox
                    .enqueue_for_user(
                        &self.user_id,
                        &format!("retry_close:{}:{}:{binance_symbol}", event.trader_id, event.sub_pos_id),
                        "RETRY_CLOSE",
                        json!({
                            "symbol": binance_symbol,
                            "trader_id": event.trader_id,
                            "sub_pos_id": event.sub_pos_id,
                        }),
                        6,
                    )
                    .await;
            }

            let circuit_line = tripped
                .map(|r| format!("\n🚨 <b>触发连续失败自动熔断</b>: {r}"))
                .unwrap_or_default();
            let msg = format!(
                "❌ <b>【币安自动跟单 - 平仓失败】</b>\n\
                 ━━━━━━━━━━━━━━━━━━━━\n\
                 👤 交易员: <b>{trader_name}</b>\n\
                 🪙 标的: <code>{binance_symbol}</code>\n\
                 🚨 错误原因: {err_msg}{circuit_line}\n\
                 🛡 已加入持久化补偿队列自动重试。\n\
                 ━━━━━━━━━━━━━━━━━━━━"
            );
            self.notify_html(&msg).await;
        }
    }

    /// Level-triggered safety-net: close Binance copy-trade positions whose target trader
    /// has zero open OKX positions on that symbol (guarded by freshness, grace period, 2-strike & live OKX recheck).
    pub async fn reconcile_orphan_positions(&self) -> usize {
        self.reconcile_orphan_positions_inner(2, true).await
    }

    pub async fn reconcile_orphan_positions_inner(
        &self,
        required_strikes: u8,
        verify_live_okx: bool,
    ) -> usize {
        let cfg = self.config.snapshot();
        if !cfg.binance_copy_trade_enabled || cfg.binance_target_trader_codes.is_empty() {
            return 0;
        }

        let rows = sqlx::query(
            "SELECT * FROM copy_trade_positions WHERE status = 'open' AND is_deleted = 0 AND trader_id > 0 AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default')) ORDER BY id DESC",
        )
        .bind(&self.user_id)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let mut grouped: HashMap<(i64, String), Vec<CopyTradePosition>> = HashMap::new();
        for r in &rows {
            let pos = row_to_copy_position(r);
            grouped
                .entry((pos.trader_id, pos.binance_symbol.clone()))
                .or_default()
                .push(pos);
        }

        {
            let mut strikes = self.orphan_strikes.lock().await;
            strikes.retain(|k, _| grouped.contains_key(k));
        }

        let mut closed_count = 0usize;
        let needed_strikes = required_strikes.max(1);

        for ((trader_id, binance_symbol), group) in grouped {
            if self.is_owner() && self.risk.is_strategy_reserved_symbol(&binance_symbol).await {
                continue;
            }
            let key = (trader_id, binance_symbol.clone());

            let trader_row = sqlx::query(
                "SELECT * FROM monitored_traders WHERE id = ?1 AND is_deleted = 0 AND is_active = 1 LIMIT 1",
            )
            .bind(trader_id)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten();

            let Some(tr_row) = trader_row else {
                continue;
            };
            let trader = row_to_trader(&tr_row);
            if !self.is_trader_target(&trader.unique_code) {
                continue;
            }

            let now = Utc::now();
            let poll_fresh = trader
                .last_polled_at
                .map(|dt| (now - dt).num_seconds() <= 30)
                .unwrap_or(false);
            if !poll_fresh {
                self.orphan_strikes.lock().await.remove(&key);
                continue;
            }

            let in_grace = group
                .iter()
                .any(|p| (now - p.created_at).num_seconds() < 15);
            if in_grace {
                continue;
            }

            if self.has_any_target_trader_open_okx_symbol(&binance_symbol).await {
                self.orphan_strikes.lock().await.remove(&key);
                continue;
            }

            let strike = {
                let mut strikes = self.orphan_strikes.lock().await;
                let entry = strikes.entry(key.clone()).or_insert(0);
                *entry = entry.saturating_add(1);
                *entry
            };
            if strike < needed_strikes {
                tracing::info!(
                    trader_id,
                    symbol = %binance_symbol,
                    strike,
                    needed_strikes,
                    "Orphan position candidate detected; waiting for confirmation cycle"
                );
                continue;
            }

            if verify_live_okx {
                let exchange_lc = trader.exchange.trim().to_ascii_lowercase();
                let live_res = match exchange_lc.as_str() {
                    "webhook" => None,
                    "binance" | "binance_lead" => {
                        if let Some(ref bn) = self.binance_lead {
                            Some(bn.get_current_positions(&trader.unique_code).await)
                        } else {
                            continue;
                        }
                    }
                    "hyperliquid" => {
                        if let Some(ref hl) = self.hyperliquid {
                            Some(hl.get_current_positions(&trader.unique_code).await)
                        } else {
                            continue;
                        }
                    }
                    _ => Some(self.okx.get_current_positions(&trader.unique_code).await),
                };
                if let Some(res) = live_res {
                    match res {
                        Ok(live_positions) => {
                            let aliases = self.config.snapshot().stock_token_aliases.clone();
                            let still_open = live_positions.iter().any(|p| {
                                Self::convert_okx_inst_to_binance_with_aliases(&p.inst_id, &aliases)
                                    == binance_symbol
                            });
                            if still_open {
                                self.orphan_strikes.lock().await.remove(&key);
                                continue;
                            }
                        }
                        Err(err) => {
                            tracing::warn!(
                                trader_id,
                                exchange = %exchange_lc,
                                symbol = %binance_symbol,
                                error = %err,
                                "Live signal-source verification failed during orphan check; skipping close"
                            );
                            continue;
                        }
                    }
                }
            }

            let lock = self.get_symbol_lock(&binance_symbol).await;
            let _guard = lock.lock().await;

            // Re-check OKX DB state inside symbol lock in case an event arrived concurrently
            if self.has_any_target_trader_open_okx_symbol(&binance_symbol).await {
                self.orphan_strikes.lock().await.remove(&key);
                continue;
            }

            let primary = &group[0];
            let _ = self
                .pending_service
                .cancel_for_sub_pos_for_user(
                    &self.user_id,
                    trader_id,
                    &primary.sub_pos_id,
                    Some(&binance_symbol),
                )
                .await;

            let live_pos = match self.fetch_live_position_with_retry(&binance_symbol).await {
                Ok(p) => p,
                Err(err) => {
                    tracing::warn!(
                        trader_id,
                        symbol = %binance_symbol,
                        error = %err,
                        "Binance get_position_risk failed in orphan reconciler"
                    );
                    continue;
                }
            };

            let now_str = Utc::now().to_rfc3339();
            let Some((live_amt, live_entry_price)) = live_pos else {
                self.close_already_flat_binance_positions(&group, &binance_symbol, &now_str)
                    .await;
                self.orphan_strikes.lock().await.remove(&key);
                continue;
            };

            let close_side = if live_amt < Decimal::ZERO {
                "BUY"
            } else {
                "SELL"
            };
            let rules = self.binance.get_symbol_rules(&binance_symbol).await;
            let step_size = rules
                .as_ref()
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

            let trader_name = if trader.nick_name.trim().is_empty() {
                trader.unique_code.clone()
            } else {
                trader.nick_name.clone()
            };

            let orph_cid = make_client_order_id("oc", &format!("{}_{}", primary.sub_pos_id, Utc::now().timestamp_millis()));
            let order_res = self
                .place_reduce_only_market_with_retry(
                    &binance_symbol,
                    close_side,
                    close_qty,
                    Some(&orph_cid),
                )
                .await;

            if order_res.success {
                self.metrics.inc_order_filled();
                let mut close_px = order_res
                    .data
                    .get("avgPrice")
                    .and_then(|v| v.as_str())
                    .and_then(|s| Decimal::from_str(s).ok())
                    .filter(|&p| p > Decimal::ZERO)
                    .unwrap_or(Decimal::ZERO);
                if close_px <= Decimal::ZERO {
                    close_px = self
                        .binance
                        .get_symbol_price(&binance_symbol)
                        .await
                        .unwrap_or(live_entry_price);
                }

                let base_open_price = if primary.open_price > Decimal::ZERO {
                    primary.open_price
                } else {
                    live_entry_price
                };
                let pnl = if close_side == "BUY" {
                    (base_open_price - close_px) * close_qty
                } else {
                    (close_px - base_open_price) * close_qty
                };
                let new_realized = primary.realized_pnl.unwrap_or(Decimal::ZERO) + pnl;

                let _ = sqlx::query(
                    r#"
                    UPDATE copy_trade_positions
                    SET status = 'closed', close_price = ?1, realized_pnl = ?2, closed_at = COALESCE(closed_at, ?3), updated_at = ?3
                    WHERE id = ?4
                    "#,
                )
                .bind(close_px.to_string())
                .bind(new_realized.to_string())
                .bind(&now_str)
                .bind(primary.id)
                .execute(&self.pool)
                .await;

                let _ = sqlx::query(
                    r#"
                    UPDATE copy_trade_positions
                    SET status = 'closed', close_price = COALESCE(close_price, ?1), closed_at = COALESCE(closed_at, ?2), updated_at = ?2
                    WHERE trader_id = ?3 AND binance_symbol = ?4 AND status = 'open' AND is_deleted = 0 AND id != ?5
                      AND (user_id = ?6 OR (?6 = 'owner' AND user_id = 'default'))
                    "#,
                )
                .bind(close_px.to_string())
                .bind(&now_str)
                .bind(trader_id)
                .bind(&binance_symbol)
                .bind(primary.id)
                .bind(&self.user_id)
                .execute(&self.pool)
                .await;

                let order_id_str = order_res
                    .data
                    .get("orderId")
                    .map(|v| v.to_string().trim_matches('"').to_string());
                let client_oid_str = order_res
                    .data
                    .get("clientOrderId")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());

                self.insert_order_log(
                    trader_id,
                    &primary.sub_pos_id,
                    "ORPHAN_CLOSE",
                    &binance_symbol,
                    order_id_str.as_deref(),
                    client_oid_str.as_deref(),
                    close_side,
                    close_qty,
                    Some(close_px),
                    Some(close_qty * close_px),
                    "FILLED",
                    None,
                    &order_res.data,
                )
                .await;

                let pnl_sign = if pnl >= Decimal::ZERO { "+" } else { "" };
                let pnl_emoji = if pnl >= Decimal::ZERO { "🎉" } else { "📉" };
                let side_action = if close_side == "BUY" {
                    "买入平空 (BUY)"
                } else {
                    "卖出平多 (SELL)"
                };
                let msg = format!(
                    "🛡️ <b>【币安自动跟单 - 对账兜底平仓成功】</b>\n\
                     ━━━━━━━━━━━━━━━━━━━━\n\
                     👤 交易员: <b>{trader_name}</b>\n\
                     🪙 标的代码: <code>{binance_symbol}</code>\n\
                     🧭 执行动作: <b>{side_action}</b>\n\
                     📊 平仓数量: <code>{close_qty}</code>\n\
                     💲 开仓均价: <code>{base_open_price}</code>\n\
                     💲 平仓均价: <code>{close_px}</code>\n\
                     {pnl_emoji} 本次盈亏: <b>{pnl_sign}{pnl:.2} USDT</b>\n\
                     ℹ️ 说明: 检测到带单员已无该标的实盘持仓，系统已自动兜底平仓。\n\
                     ⏱ 发生时间: {} (GMT+8)\n\
                     ━━━━━━━━━━━━━━━━━━━━",
                    crate::services::notifier::format_gmt8_now()
                );
                self.notify_html(&msg).await;
                self.orphan_strikes.lock().await.remove(&key);
                closed_count += 1;
            } else {
                self.metrics.inc_order_failed();
                let err_msg = order_res
                    .error
                    .clone()
                    .unwrap_or_else(|| "Unknown error".to_string());
                self.insert_order_log(
                    trader_id,
                    &primary.sub_pos_id,
                    "ORPHAN_CLOSE",
                    &binance_symbol,
                    None,
                    None,
                    close_side,
                    close_qty,
                    None,
                    None,
                    "FAILED",
                    Some(&err_msg),
                    &order_res.raw,
                )
                .await;
                let msg = format!(
                    "❌ <b>【币安自动跟单 - 对账兜底平仓失败】</b>\n\
                     ━━━━━━━━━━━━━━━━━━━━\n\
                     👤 交易员: <b>{trader_name}</b>\n\
                     🪙 标的: <code>{binance_symbol}</code>\n\
                     🚨 错误原因: {err_msg}\n\
                     ━━━━━━━━━━━━━━━━━━━━"
                );
                self.notify_html(&msg).await;
            }
        }

        closed_count
    }

    pub async fn get_active_target_symbols(&self) -> HashSet<String> {
        let rows = sqlx::query(
            r#"
            SELECT t.unique_code, p.inst_id
            FROM trader_positions p
            JOIN monitored_traders t ON p.trader_id = t.id
            WHERE p.sub_pos_status = 'open'
              AND p.is_deleted = 0
              AND t.is_deleted = 0
              AND t.is_active = 1
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let aliases = self.config.snapshot().stock_token_aliases.clone();
        let mut set = HashSet::new();
        for r in rows {
            let code: String = r.try_get("unique_code").unwrap_or_default();
            let inst: String = r.try_get("inst_id").unwrap_or_default();
            if self.is_trader_target(&code) {
                set.insert(Self::convert_okx_inst_to_binance_with_aliases(&inst, &aliases));
            }
        }
        set
    }

    pub async fn emergency_close(
        &self,
        symbol_filter: Option<&str>,
        actor: &str,
    ) -> Result<Value, String> {
        let filter_up = symbol_filter
            .map(|s| s.trim().to_uppercase())
            .filter(|s| !s.is_empty());

        let live_list = self.binance.get_position_risk(filter_up.as_deref()).await?;
        let mut closed_symbols: Vec<Value> = Vec::new();
        let mut failed_symbols: Vec<Value> = Vec::new();
        let now_str = Utc::now().to_rfc3339();

        for p in live_list {
            let amt = Self::safe_decimal_val(p.get("positionAmt"));
            if amt == Decimal::ZERO {
                continue;
            }
            let Some(sym) = p.get("symbol").and_then(|v| v.as_str()).map(|s| s.to_uppercase()) else {
                continue;
            };
            if let Some(ref f) = filter_up {
                if &sym != f {
                    continue;
                }
            } else if self.is_owner() && self.risk.is_strategy_reserved_symbol(&sym).await {
                continue;
            }

            let lock = self.get_symbol_lock(&sym).await;
            let _guard = lock.lock().await;

            // Cancel all active pending orders for this symbol across any trader first
            let pending_tids: Vec<i64> = sqlx::query_scalar(
                "SELECT DISTINCT trader_id FROM copy_trade_pending_orders WHERE binance_symbol = ?1 AND status IN ('PENDING', 'PARTIAL') AND is_deleted = 0 AND (user_id = ?2 OR (?2 = 'owner' AND user_id = 'default'))",
            )
            .bind(&sym)
            .bind(&self.user_id)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default();
            for tid in pending_tids {
                let _ = self
                    .pending_service
                    .cancel_for_sub_pos_for_user(&self.user_id, tid, "__emergency__", Some(&sym))
                    .await;
            }

            let close_side = if amt < Decimal::ZERO { "BUY" } else { "SELL" };
            let step_size = self
                .binance
                .get_symbol_rules(&sym)
                .await
                .map(|r| r.step_size)
                .unwrap_or(Decimal::ZERO);
            let mut close_qty = if step_size > Decimal::ZERO {
                format_quantity(amt.abs(), step_size)
            } else {
                amt.abs()
            };
            if close_qty <= Decimal::ZERO {
                close_qty = amt.abs();
            }

            let cid = make_client_order_id("emg", &format!("{sym}{}", Utc::now().timestamp_millis()));
            let res = self
                .place_reduce_only_market_with_retry(&sym, close_side, close_qty, Some(&cid))
                .await;

            if res.success {
                let exec_qty = Self::safe_decimal_val(res.data.get("executedQty"));
                let used_qty = if exec_qty > Decimal::ZERO { exec_qty } else { close_qty };
                let mut avg_px = Self::safe_decimal_val(res.data.get("avgPrice"));
                let oid = res
                    .data
                    .get("orderId")
                    .map(|v| v.to_string().trim_matches('"').to_string());
                if avg_px <= Decimal::ZERO {
                    let q_res = self
                        .binance
                        .query_order(&sym, oid.as_deref(), Some(&cid))
                        .await;
                    if q_res.success {
                        avg_px = Self::safe_decimal_val(q_res.data.get("avgPrice"));
                    }
                }
                if avg_px <= Decimal::ZERO {
                    avg_px = self
                        .binance
                        .get_symbol_price(&sym)
                        .await
                        .unwrap_or(Decimal::ZERO);
                }
                let px_opt = (avg_px > Decimal::ZERO).then_some(avg_px);
                let open_rows: Vec<CopyTradePosition> = sqlx::query(
                    "SELECT * FROM copy_trade_positions WHERE binance_symbol = ?1 AND status = 'open' AND is_deleted = 0 AND (user_id = ?2 OR (?2 = 'owner' AND user_id = 'default')) ORDER BY id ASC",
                )
                .bind(&sym)
                .bind(&self.user_id)
                .fetch_all(&self.pool)
                .await
                .unwrap_or_default()
                .iter()
                .map(row_to_copy_position)
                .collect();
                if let Some(px) = px_opt {
                    Self::close_binance_positions_with_fill(
                        &self.pool,
                        &open_rows,
                        px,
                        close_side,
                        used_qty,
                        &now_str,
                    )
                    .await;
                } else {
                    Self::close_flat_binance_positions_with_trades(
                        &self.pool,
                        self.binance.as_ref(),
                        &open_rows,
                        &sym,
                        &now_str,
                    )
                    .await;
                }
                self.insert_order_log_ext(
                    1,
                    "emergency",
                    "EMERGENCY_CLOSE",
                    &sym,
                    oid.as_deref(),
                    Some(&cid),
                    close_side,
                    close_qty,
                    Some(used_qty),
                    px_opt,
                    px_opt.map(|d| d * used_qty),
                    None,
                    "FILLED",
                    Some(&format!("Triggered by {actor}")),
                    &res.data,
                )
                .await;
                closed_symbols.push(json!({ "symbol": sym, "side": close_side, "qty": used_qty.to_string() }));
            } else {
                let err_msg = res.error.unwrap_or_else(|| "Unknown error".to_string());
                self.insert_order_log(
                    1,
                    "emergency",
                    "EMERGENCY_CLOSE",
                    &sym,
                    None,
                    Some(&cid),
                    close_side,
                    close_qty,
                    None,
                    None,
                    "FAILED",
                    Some(&err_msg),
                    &res.raw,
                )
                .await;
                failed_symbols.push(json!({ "symbol": sym, "error": err_msg }));
            }
        }

        let msg = format!(
            "🚨 <b>【币安自动跟单 - 一键紧急平仓完成】</b>\n\
             ━━━━━━━━━━━━━━━━━━━━\n\
             👤 操作人: <b>{actor}</b>\n\
             ✅ 成功平仓: {} 个标的\n\
             ❌ 平仓失败: {} 个标的\n\
             ━━━━━━━━━━━━━━━━━━━━",
            closed_symbols.len(),
            failed_symbols.len()
        );
        self.notify_html(&msg).await;

        Ok(json!({
            "closed": closed_symbols,
            "failed": failed_symbols,
        }))
    }

    /// Monitor open copy-trade positions with local TP/SL prices and close immediately on trigger.
    pub async fn check_local_tp_sl_triggers(&self) -> usize {
        let mut triggered = 0usize;
        if self.risk.is_plugin_enabled("risk.local_tpsl_monitor") {
            let rows = sqlx::query(
                r#"
                SELECT * FROM copy_trade_positions
                WHERE status = 'open' AND is_deleted = 0
                  AND (tp_price IS NOT NULL OR sl_price IS NOT NULL)
                  AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))
                ORDER BY id ASC
                "#,
            )
            .bind(&self.user_id)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default();

            for row in &rows {
                let pos = row_to_copy_position(row);
                let live_px = match self.okx_ws.get_price(&pos.inst_id).await {
                    Some(p) if p > Decimal::ZERO => p,
                    _ => match self.binance.get_symbol_price(&pos.binance_symbol).await {
                        Some(p) if p > Decimal::ZERO => p,
                        _ => continue,
                    },
                };

                let is_short = pos.side.eq_ignore_ascii_case("short");
                let hit_tp = pos.tp_price.map(|tp| {
                    if is_short { live_px <= tp } else { live_px >= tp }
                }).unwrap_or(false);
                let hit_sl = pos.sl_price.map(|sl| {
                    if is_short { live_px >= sl } else { live_px <= sl }
                }).unwrap_or(false);

                if !hit_tp && !hit_sl {
                    continue;
                }
                let action = if hit_tp { "LOCAL_TP" } else { "LOCAL_SL" };
                let lock = self.get_symbol_lock(&pos.binance_symbol).await;
                let _guard = lock.lock().await;

                // Cancel pending legs first
                let _ = self
                    .pending_service
                    .cancel_for_sub_pos_for_user(
                        &self.user_id,
                        pos.trader_id,
                        &pos.sub_pos_id,
                        None,
                    )
                    .await;

                let step_size = self
                    .binance
                    .get_symbol_rules(&pos.binance_symbol)
                    .await
                    .map(|r| r.step_size)
                    .unwrap_or(Decimal::ZERO);

                let close_qty_raw = match self.fetch_live_position_with_retry(&pos.binance_symbol).await {
                    Ok(Some((amt, _))) => amt.abs().min(pos.binance_qty),
                    Ok(None) => pos.binance_qty,
                    Err(_) => continue,
                };
                let close_qty = if step_size > Decimal::ZERO {
                    format_quantity(close_qty_raw, step_size).max(close_qty_raw)
                } else {
                    close_qty_raw
                };
                if close_qty <= Decimal::ZERO {
                    continue;
                }
                let close_side = if is_short { "BUY" } else { "SELL" };
                let cid = make_client_order_id(
                    if hit_tp { "ltp" } else { "lsl" },
                    &format!("{}_{}", pos.id, Utc::now().timestamp()),
                );

                let res = self
                    .place_reduce_only_market_with_retry(
                        &pos.binance_symbol,
                        close_side,
                        close_qty,
                        Some(&cid),
                    )
                    .await;
                if !res.success {
                    tracing::error!(
                        symbol = %pos.binance_symbol,
                        action,
                        error = ?res.error,
                        "Local TP/SL market close failed"
                    );
                    continue;
                }

                let fill_px = res
                    .data
                    .get("avgPrice")
                    .and_then(|v| v.as_str())
                    .and_then(|s| Decimal::from_str(s).ok())
                    .filter(|&p| p > Decimal::ZERO)
                    .unwrap_or(live_px);
                let pnl = if is_short {
                    (pos.open_price - fill_px) * close_qty
                } else {
                    (fill_px - pos.open_price) * close_qty
                };
                let now_str = Utc::now().to_rfc3339();
                let _ = sqlx::query(
                    r#"
                    UPDATE copy_trade_positions
                    SET status = 'closed', close_price = ?1, realized_pnl = ?2,
                        closed_at = ?3, updated_at = ?3
                    WHERE id = ?4
                    "#,
                )
                .bind(fill_px.to_string())
                .bind(pnl.to_string())
                .bind(&now_str)
                .bind(pos.id)
                .execute(&self.pool)
                .await;

                self.insert_order_log(
                    pos.trader_id,
                    &pos.sub_pos_id,
                    action,
                    &pos.binance_symbol,
                    res.data.get("orderId").and_then(|v| v.as_str()),
                    Some(&cid),
                    close_side,
                    close_qty,
                    Some(fill_px),
                    Some(close_qty * fill_px),
                    "FILLED",
                    None,
                    &res.data,
                )
                .await;

                let title = if hit_tp { "本地止盈成交" } else { "本地止损成交" };
                let body = format!(
                    "{} {} @ {:.4} | PnL {:.2}U",
                    pos.binance_symbol, close_side, fill_px, pnl
                );
                self.notify_structured(
                        "copytrade",
                        if hit_tp { "info" } else { "warning" },
                        title,
                        &body,
                    )
                    .await;
                triggered += 1;
            }
        }

        triggered + self.check_trader_smart_stop_losses().await
    }

    /// Close all open positions and disable copying for traders whose net loss hits `trader_stop_loss_usd`.
    pub async fn check_trader_smart_stop_losses(&self) -> usize {
        let rule_rows = sqlx::query(
            r#"
            SELECT r.trader_id, CAST(r.trader_stop_loss_usd AS TEXT) AS sl_usd,
                   r.updated_at, t.unique_code, t.nick_name, t.exchange
            FROM trader_copy_rules r
            JOIN monitored_traders t ON t.id = r.trader_id
            WHERE r.enabled = 1
              AND r.user_id = ?1
              AND r.trader_stop_loss_usd IS NOT NULL
              AND t.is_deleted = 0
            "#,
        )
        .bind(&self.user_id)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        if rule_rows.is_empty() {
            return 0;
        }

        let mut triggered = 0usize;
        for rr in rule_rows {
            let trader_id: i64 = rr.try_get("trader_id").unwrap_or(0);
            let sl_raw: Option<String> = rr.try_get("sl_usd").ok().flatten();
            let Some(stop_loss_dec) = sl_raw
                .as_deref()
                .and_then(|s| Decimal::from_str(s.trim()).ok())
                .filter(|&d| d > Decimal::ZERO)
            else {
                continue;
            };
            let rule_updated_at: String = rr.try_get("updated_at").unwrap_or_default();
            let unique_code: String = rr.try_get("unique_code").unwrap_or_default();
            let nick_name: String = rr.try_get("nick_name").unwrap_or_default();
            let source_exchange: String = rr.try_get("exchange").unwrap_or_else(|_| "okx".to_string());

            let open_rows = sqlx::query(
                "SELECT * FROM copy_trade_positions WHERE trader_id = ?1 AND status = 'open' AND is_deleted = 0 AND (user_id = ?2 OR (?2 = 'owner' AND user_id = 'default')) ORDER BY id ASC",
            )
            .bind(trader_id)
            .bind(&self.user_id)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default();
            if open_rows.is_empty() {
                continue;
            }
            let open_positions: Vec<CopyTradePosition> =
                open_rows.iter().map(row_to_copy_position).collect();

            let mut unrealized = Decimal::ZERO;
            let mut price_map: HashMap<i64, Decimal> = HashMap::new();
            for pos in &open_positions {
                let live_px_opt = match self.okx_ws.get_price(&pos.inst_id).await {
                    Some(p) if p > Decimal::ZERO => Some(p),
                    _ => match self.binance.get_symbol_price(&pos.binance_symbol).await {
                        Some(p) if p > Decimal::ZERO => Some(p),
                        _ => {
                            if let Some(ref hl) = self.hyperliquid {
                                let coin =
                                    crate::services::execution_router::HyperliquidVenue::symbol_to_coin(
                                        &pos.binance_symbol,
                                    );
                                let info_url = self.config.snapshot().hyperliquid_info_url.clone();
                                hl.get_mid_price_at(&info_url, &coin).await
                            } else {
                                None
                            }
                        }
                    },
                };
                if let Some(px) = live_px_opt {
                    price_map.insert(pos.id, px);
                    let is_short = pos.side.eq_ignore_ascii_case("short");
                    unrealized += if is_short {
                        (pos.open_price - px) * pos.binance_qty
                    } else {
                        (px - pos.open_price) * pos.binance_qty
                    };
                }
            }

            let closed_pnl_rows = sqlx::query(
                "SELECT CAST(realized_pnl AS TEXT) AS pnl FROM copy_trade_positions WHERE trader_id = ?1 AND status = 'closed' AND is_deleted = 0 AND realized_pnl IS NOT NULL AND closed_at >= ?2 AND (user_id = ?3 OR (?3 = 'owner' AND user_id = 'default'))",
            )
            .bind(trader_id)
            .bind(&rule_updated_at)
            .bind(&self.user_id)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default();
            let mut realized = Decimal::ZERO;
            for cr in closed_pnl_rows {
                if let Ok(Some(s)) = cr.try_get::<Option<String>, _>("pnl") {
                    if let Ok(d) = Decimal::from_str(s.trim()) {
                        realized += d;
                    }
                }
            }

            let net_loss = -(realized + unrealized);
            if net_loss < stop_loss_dec {
                continue;
            }

            let now_str = Utc::now().to_rfc3339();
            let mut closed_cnt = 0usize;
            for pos in open_positions {
                let lock = self.get_symbol_lock(&pos.binance_symbol).await;
                let _guard = lock.lock().await;
                let _ = self
                    .pending_service
                    .cancel_for_sub_pos_for_user(
                        &self.user_id,
                        pos.trader_id,
                        &pos.sub_pos_id,
                        None,
                    )
                    .await;
                let is_short = pos.side.eq_ignore_ascii_case("short");
                let close_side = if is_short { "BUY" } else { "SELL" };
                let cid = make_client_order_id(
                    "ssl",
                    &format!("{}_{}", pos.id, Utc::now().timestamp()),
                );
                let ref_px = price_map
                    .get(&pos.id)
                    .copied()
                    .filter(|&p| p > Decimal::ZERO)
                    .unwrap_or(pos.open_price);

                let target_venue = if let Some(ref router) = self.execution_router {
                    router
                        .resolve_venue_id(&pos.binance_symbol, &source_exchange)
                        .await
                } else {
                    VENUE_BINANCE_FUTURES.to_string()
                };

                let res = if let (Some(ref router), true) =
                    (&self.execution_router, target_venue != VENUE_BINANCE_FUTURES)
                {
                    let req = ExecutionRequest {
                        symbol: pos.binance_symbol.clone(),
                        inst_id: pos.inst_id.clone(),
                        order_side: close_side.to_string(),
                        pos_side: pos.side.clone(),
                        quantity: pos.binance_qty,
                        price: None,
                        reference_price: Some(ref_px),
                        time_in_force: None,
                        reduce_only: true,
                        leverage: Some(pos.leverage),
                        client_order_id: Some(cid.clone()),
                        source_exchange: source_exchange.clone(),
                    };
                    router.execute(&target_venue, &req).await
                } else {
                    let close_qty_raw = match self.fetch_live_position_with_retry(&pos.binance_symbol).await {
                        Ok(Some((amt, _))) => amt.abs().min(pos.binance_qty),
                        Ok(None) => pos.binance_qty,
                        Err(_) => continue,
                    };
                    let step_size = self
                        .binance
                        .get_symbol_rules(&pos.binance_symbol)
                        .await
                        .map(|r| r.step_size)
                        .unwrap_or(Decimal::ZERO);
                    let close_qty = if step_size > Decimal::ZERO {
                        format_quantity(close_qty_raw, step_size).max(close_qty_raw)
                    } else {
                        close_qty_raw
                    };
                    if close_qty <= Decimal::ZERO {
                        continue;
                    }
                    self.place_reduce_only_market_with_retry(
                        &pos.binance_symbol,
                        close_side,
                        close_qty,
                        Some(&cid),
                    )
                    .await
                };

                if !res.success {
                    tracing::error!(
                        trader_id,
                        symbol = %pos.binance_symbol,
                        error = ?res.error,
                        "SMART_SL close failed"
                    );
                    continue;
                }

                let fill_px = res
                    .data
                    .get("avgPrice")
                    .and_then(|v| v.as_str())
                    .and_then(|s| Decimal::from_str(s).ok())
                    .filter(|&p| p > Decimal::ZERO)
                    .unwrap_or(ref_px);
                let exec_qty = Self::safe_decimal_val(res.data.get("executedQty"));
                let closed_qty = if exec_qty > Decimal::ZERO {
                    exec_qty
                } else {
                    pos.binance_qty
                };
                let pos_pnl = if is_short {
                    (pos.open_price - fill_px) * closed_qty
                } else {
                    (fill_px - pos.open_price) * closed_qty
                };

                let _ = sqlx::query(
                    r#"
                    UPDATE copy_trade_positions
                    SET status = 'closed', close_price = ?1, realized_pnl = ?2,
                        closed_at = ?3, updated_at = ?3
                    WHERE id = ?4
                    "#,
                )
                .bind(fill_px.to_string())
                .bind(pos_pnl.to_string())
                .bind(&now_str)
                .bind(pos.id)
                .execute(&self.pool)
                .await;

                self.insert_order_log(
                    pos.trader_id,
                    &pos.sub_pos_id,
                    "SMART_SL",
                    &pos.binance_symbol,
                    res.data.get("orderId").and_then(|v| v.as_str()),
                    Some(&cid),
                    close_side,
                    closed_qty,
                    Some(fill_px),
                    Some(closed_qty * fill_px),
                    "FILLED",
                    None,
                    &res.data,
                )
                .await;
                closed_cnt += 1;
            }

            // Disable copying for this trader so subsequent signals cannot re-open
            let _ = sqlx::query(
                "UPDATE trader_subscriptions SET copy_enabled = 0, updated_at = ?1 WHERE user_id = ?2 AND trader_id = ?3",
            )
            .bind(&now_str)
            .bind(&self.user_id)
            .bind(trader_id)
            .execute(&self.pool)
            .await;

            let mut strat = crate::config_store::CopyTradeStrategyConfig::from_settings(
                &self.config.snapshot(),
            );
            let before_len = strat.target_trader_codes.len();
            strat
                .target_trader_codes
                .retain(|c| !c.trim().eq_ignore_ascii_case(unique_code.trim()));
            if strat.target_trader_codes.len() != before_len {
                let norm = strat.normalized();
                if let Ok(raw) = serde_json::to_string_pretty(&norm) {
                    let _ = sqlx::query(
                        r#"
                        INSERT INTO user_configs (user_id, key, value_json, is_encrypted, version, updated_at)
                        VALUES (?1, ?2, ?3, 0, 1, ?4)
                        ON CONFLICT(user_id, key) DO UPDATE SET
                            value_json = excluded.value_json,
                            version = user_configs.version + 1,
                            updated_at = excluded.updated_at
                        "#,
                    )
                    .bind(&self.user_id)
                    .bind(crate::config_store::KEY_COPYTRADE_STRATEGY)
                    .bind(&raw)
                    .bind(&now_str)
                    .execute(&self.pool)
                    .await;
                }
                if self.is_owner() {
                    let _ = crate::config_store::upsert_pretty_config(
                        &self.pool,
                        crate::config_store::KEY_COPYTRADE_STRATEGY,
                        &norm,
                        false,
                        "smart_sl",
                    )
                    .await;
                    let _ = self.config.reload_from_db(&self.pool).await;
                } else {
                    let mut next_settings = (*self.config.snapshot()).clone();
                    norm.apply_to(&mut next_settings);
                    self.config.apply_settings_snapshot(next_settings);
                }
            }

            let title = format!("智能跟单总止损触发 · {nick_name}");
            let body = format!(
                "累计亏损 {:.2} U 已触及止损线 {:.2} U，已平仓 {closed_cnt} 笔并停跟",
                net_loss, stop_loss_dec
            );
            self.notify_structured("risk", "critical", &title, &body)
                .await;
            self.emit_delta("copytrade", "smart_sl", None);
            triggered += closed_cnt.max(1);
        }
        triggered
    }

    pub fn infer_closed_pnl_from_binance_trades(
        pos: &CopyTradePosition,
        trades: &[Value],
    ) -> Option<(Decimal, Decimal, Option<String>)> {
        let expected_close_side = if pos.side.eq_ignore_ascii_case("short") {
            "BUY"
        } else {
            "SELL"
        };
        let opened_ms = pos.created_at.timestamp_millis() - 5_000;
        let qty_target = pos.binance_qty * Decimal::from_str("0.9999").unwrap();

        let mut matched_qty = Decimal::ZERO;
        let mut total_notional = Decimal::ZERO;
        let mut total_exchange_pnl = Decimal::ZERO;
        let mut has_nonzero_pnl = false;
        let mut latest_time_ms: i64 = 0;

        for t in trades.iter().rev() {
            let side = t
                .get("side")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_ascii_uppercase();
            if side != expected_close_side {
                continue;
            }
            let time_ms = t.get("time").and_then(|v| v.as_i64()).unwrap_or(0);
            if time_ms > 0 && time_ms < opened_ms {
                continue;
            }
            let px = Self::safe_decimal_val(t.get("price"));
            let qty = Self::safe_decimal_val(t.get("qty"));
            if px <= Decimal::ZERO || qty <= Decimal::ZERO {
                continue;
            }
            matched_qty += qty;
            total_notional += px * qty;
            let rpnl = Self::safe_decimal_val(t.get("realizedPnl"));
            if rpnl != Decimal::ZERO {
                has_nonzero_pnl = true;
                total_exchange_pnl += rpnl;
            }
            if time_ms > latest_time_ms {
                latest_time_ms = time_ms;
            }
            if pos.binance_qty > Decimal::ZERO && matched_qty >= qty_target {
                break;
            }
        }

        if matched_qty <= Decimal::ZERO {
            return None;
        }
        let close_px = (total_notional / matched_qty).round_dp(8).normalize();
        let delta_pnl = if has_nonzero_pnl {
            total_exchange_pnl
        } else if pos.open_price > Decimal::ZERO {
            if expected_close_side == "BUY" {
                (pos.open_price - close_px) * matched_qty
            } else {
                (close_px - pos.open_price) * matched_qty
            }
        } else {
            Decimal::ZERO
        };
        let closed_at = (latest_time_ms > 0)
            .then(|| chrono::DateTime::from_timestamp_millis(latest_time_ms))
            .flatten()
            .map(|dt| dt.to_rfc3339());
        Some((close_px, delta_pnl, closed_at))
    }

    pub async fn close_binance_positions_with_fill(
        pool: &SqlitePool,
        positions: &[CopyTradePosition],
        close_px: Decimal,
        close_side: &str,
        close_qty: Decimal,
        now_str: &str,
    ) {
        if positions.is_empty() {
            return;
        }
        let primary = &positions[0];
        let pnl = if primary.open_price > Decimal::ZERO
            && close_px > Decimal::ZERO
            && close_qty > Decimal::ZERO
        {
            if close_side.eq_ignore_ascii_case("BUY") {
                (primary.open_price - close_px) * close_qty
            } else {
                (close_px - primary.open_price) * close_qty
            }
        } else {
            Decimal::ZERO
        };
        let total_pnl = primary.realized_pnl.unwrap_or(Decimal::ZERO) + pnl;
        let _ = sqlx::query(
            r#"
            UPDATE copy_trade_positions
            SET status = 'closed', close_price = ?1, realized_pnl = ?2,
                closed_at = COALESCE(closed_at, ?3), updated_at = ?3
            WHERE id = ?4
            "#,
        )
        .bind(close_px.to_string())
        .bind(total_pnl.to_string())
        .bind(now_str)
        .bind(primary.id)
        .execute(pool)
        .await;
        for sibling in &positions[1..] {
            let _ = sqlx::query(
                r#"
                UPDATE copy_trade_positions
                SET status = 'closed', close_price = COALESCE(close_price, ?1),
                    closed_at = COALESCE(closed_at, ?2), updated_at = ?2
                WHERE id = ?3
                "#,
            )
            .bind(close_px.to_string())
            .bind(now_str)
            .bind(sibling.id)
            .execute(pool)
            .await;
        }
    }

    pub async fn close_flat_binance_positions_with_trades(
        pool: &SqlitePool,
        binance: &dyn BinanceApi,
        positions: &[CopyTradePosition],
        binance_symbol: &str,
        now_str: &str,
    ) {
        if positions.is_empty() {
            return;
        }
        let trades = binance
            .get_user_trades(binance_symbol, 50)
            .await
            .unwrap_or_default();
        if let Some((close_px, delta_pnl, trade_closed_at)) =
            Self::infer_closed_pnl_from_binance_trades(&positions[0], &trades)
        {
            let total_pnl = positions[0].realized_pnl.unwrap_or(Decimal::ZERO) + delta_pnl;
            let closed_at_val = trade_closed_at.as_deref().unwrap_or(now_str);
            let _ = sqlx::query(
                r#"
                UPDATE copy_trade_positions
                SET status = 'closed', close_price = ?1, realized_pnl = ?2,
                    closed_at = COALESCE(closed_at, ?3), updated_at = ?4
                WHERE id = ?5
                "#,
            )
            .bind(close_px.to_string())
            .bind(total_pnl.to_string())
            .bind(closed_at_val)
            .bind(now_str)
            .bind(positions[0].id)
            .execute(pool)
            .await;
            for sibling in &positions[1..] {
                let _ = sqlx::query(
                    r#"
                    UPDATE copy_trade_positions
                    SET status = 'closed', close_price = COALESCE(close_price, ?1),
                        closed_at = COALESCE(closed_at, ?2), updated_at = ?3
                    WHERE id = ?4
                    "#,
                )
                .bind(close_px.to_string())
                .bind(closed_at_val)
                .bind(now_str)
                .bind(sibling.id)
                .execute(pool)
                .await;
            }
        } else {
            for pos in positions {
                let _ = sqlx::query(
                    "UPDATE copy_trade_positions SET status = 'closed', closed_at = COALESCE(closed_at, ?1), updated_at = ?1 WHERE id = ?2",
                )
                .bind(now_str)
                .bind(pos.id)
                .execute(pool)
                .await;
            }
        }
    }

    async fn close_already_flat_binance_positions(
        &self,
        positions: &[CopyTradePosition],
        binance_symbol: &str,
        now_str: &str,
    ) {
        if positions.is_empty() {
            return;
        }
        Self::close_flat_binance_positions_with_trades(
            &self.pool,
            self.binance.as_ref(),
            positions,
            binance_symbol,
            now_str,
        )
        .await;
        self.emit_delta("copytrade", "close", Some(binance_symbol));
    }
}
