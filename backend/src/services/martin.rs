use std::{
    collections::{HashMap, VecDeque},
    str::FromStr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, SqlitePool};
use tokio::sync::{mpsc, Mutex, RwLock};
use tokio::time::{interval, sleep};
use tokio_util::sync::CancellationToken;

use crate::{
    collectors::{
        binance::{format_price, format_quantity, BinanceApi, SymbolRules},
        binance_ws::{spawn_binance_user_stream_with_reload, BinanceUserStreamHub, UserOrderUpdate},
    },
    db::{get_decimal, get_opt_datetime},
    plugins::{ActiveStrategyPosition, StrategyPositionProvider},
    services::notifier::{format_gmt8, format_gmt8_now, NotifierBackend, StateDeltaEvent},
};

pub const MARTIN_SYMBOL: &str = "HYPEUSDT";
pub const BASE_RATIO_STR: &str = "0.06";
pub const MIN_ORDER_VALUE_STR: &str = "6.0";
pub const TP_MULTIPLIER_STR: &str = "1.008";
pub const MAX_SAFETY_ORDERS: usize = 9;
pub const ENTRY_TIMEOUT_SECS: u64 = 10;
pub const TP_COOLDOWN_SECS: i64 = 30;

/// Grid distances relative to the previous order (%).
pub const GRID_PCTS: [&str; MAX_SAFETY_ORDERS] =
    ["1.0", "1.0", "1.0", "1.1", "2.1", "2.2", "4.5", "4.8", "7.7"];

/// Fixed balance allocation ratios for Levels 2-10 (Grids 1-9).
pub const SAFETY_ORDER_ALLOCATIONS: [&str; MAX_SAFETY_ORDERS] = [
    "0.03", "0.03", "0.05", "0.05", "0.18", "0.32", "0.567", "0.578", "1.16",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(non_camel_case_types)]
pub enum MartinState {
    IDLE,
    WAITING_ENTRY,
    PLACING_GRID,
    IN_POSITION,
    CLOSING,
}

impl MartinState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::IDLE => "IDLE",
            Self::WAITING_ENTRY => "WAITING_ENTRY",
            Self::PLACING_GRID => "PLACING_GRID",
            Self::IN_POSITION => "IN_POSITION",
            Self::CLOSING => "CLOSING",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::IDLE => "空闲",
            Self::WAITING_ENTRY => "等待入场",
            Self::PLACING_GRID => "放置网格",
            Self::IN_POSITION => "持仓中",
            Self::CLOSING => "平仓中",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(raw: &str) -> Self {
        match raw.trim().to_ascii_uppercase().as_str() {
            "WAITING_ENTRY" => Self::WAITING_ENTRY,
            "PLACING_GRID" => Self::PLACING_GRID,
            "IN_POSITION" => Self::IN_POSITION,
            "CLOSING" => Self::CLOSING,
            _ => Self::IDLE,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MartinPositionInfo {
    pub has_position: bool,
    pub side: String,
    pub size: f64,
    pub entry_price: f64,
    pub initial_entry_price: f64,
    pub mark_price: f64,
    pub leverage: i64,
    pub unrealized_pnl: f64,
    pub unrealized_pct: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MartinOrderInfo {
    pub order_id: String,
    pub client_order_id: String,
    pub side: String,
    #[serde(rename = "type")]
    pub order_type: String,
    pub price: f64,
    pub quantity: f64,
    pub status: String,
    pub reduce_only: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MartinGridInfo {
    pub placed: bool,
    pub max_levels: usize,
    pub filled_levels: usize,
    pub placed_levels: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MartinFillInfo {
    pub time: String,
    pub side: String,
    pub price: f64,
    pub quantity: f64,
    #[serde(rename = "type")]
    pub fill_type: String,
    pub cycle_id: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MartinAlertInfo {
    pub time: String,
    pub level: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MartinSlotConfig {
    #[serde(default = "default_slot_id")]
    pub slot_id: String,
    pub symbol: String,
    #[serde(default = "default_base_ratio")]
    pub base_ratio: f64,
    #[serde(default = "default_min_order_value")]
    pub min_order_value: f64,
    #[serde(default = "default_tp_multiplier")]
    pub tp_multiplier: f64,
    #[serde(default = "default_grid_pcts")]
    pub grid_pcts: Vec<f64>,
    #[serde(default = "default_safety_allocations")]
    pub safety_allocations: Vec<f64>,
    #[serde(default = "default_entry_timeout_secs")]
    pub entry_timeout_secs: u64,
    #[serde(default = "default_tp_cooldown_secs")]
    pub tp_cooldown_secs: i64,
}

fn default_slot_id() -> String {
    "default".to_string()
}
fn default_base_ratio() -> f64 {
    0.06
}
fn default_min_order_value() -> f64 {
    6.0
}
fn default_tp_multiplier() -> f64 {
    1.008
}
fn default_grid_pcts() -> Vec<f64> {
    vec![1.0, 1.0, 1.0, 1.1, 2.1, 2.2, 4.5, 4.8, 7.7]
}
fn default_safety_allocations() -> Vec<f64> {
    vec![0.03, 0.03, 0.05, 0.05, 0.18, 0.32, 0.567, 0.578, 1.16]
}
fn default_entry_timeout_secs() -> u64 {
    ENTRY_TIMEOUT_SECS
}
fn default_tp_cooldown_secs() -> i64 {
    TP_COOLDOWN_SECS
}

impl MartinSlotConfig {
    pub fn default_hype() -> Self {
        Self {
            slot_id: default_slot_id(),
            symbol: MARTIN_SYMBOL.to_string(),
            base_ratio: default_base_ratio(),
            min_order_value: default_min_order_value(),
            tp_multiplier: default_tp_multiplier(),
            grid_pcts: default_grid_pcts(),
            safety_allocations: default_safety_allocations(),
            entry_timeout_secs: default_entry_timeout_secs(),
            tp_cooldown_secs: default_tp_cooldown_secs(),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        let sym = self.symbol.trim().to_uppercase();
        if sym.len() < 5 || !sym.ends_with("USDT") || !sym.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err("symbol must be an uppercase alphanumeric USDT perpetual (e.g. SOLUSDT)".to_string());
        }
        if !self.base_ratio.is_finite() || !(0.005..=0.5).contains(&self.base_ratio) {
            return Err("base_ratio must be in 0.005..=0.5".to_string());
        }
        if !self.min_order_value.is_finite() || self.min_order_value < 5.0 {
            return Err("min_order_value must be >= 5.0".to_string());
        }
        if !self.tp_multiplier.is_finite() || !(1.001..=1.20).contains(&self.tp_multiplier) {
            return Err("tp_multiplier must be in 1.001..=1.20".to_string());
        }
        if self.grid_pcts.is_empty() || self.grid_pcts.len() > 15 {
            return Err("grid_pcts length must be in 1..=15".to_string());
        }
        if self.grid_pcts.len() != self.safety_allocations.len() {
            return Err("grid_pcts and safety_allocations must have equal length".to_string());
        }
        if self.grid_pcts.iter().any(|p| !p.is_finite() || *p <= 0.0 || *p > 50.0) {
            return Err("grid_pcts items must be in (0, 50]".to_string());
        }
        if self.safety_allocations.iter().any(|a| !a.is_finite() || *a <= 0.0 || *a > 10.0) {
            return Err("safety_allocations items must be in (0, 10]".to_string());
        }
        Ok(())
    }

    pub fn max_safety_orders(&self) -> usize {
        self.grid_pcts.len()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MartinDashboardState {
    #[serde(default = "default_slot_id")]
    pub slot_id: String,
    pub running: bool,
    pub paused: bool,
    pub state: String,
    pub state_label: String,
    pub symbol: String,
    pub cycle_id: u64,
    pub balance: f64,
    pub equity: f64,
    pub position: MartinPositionInfo,
    pub open_orders: Vec<MartinOrderInfo>,
    pub tp_order: Option<MartinOrderInfo>,
    pub grid: MartinGridInfo,
    pub fills: Vec<MartinFillInfo>,
    pub alerts: Vec<MartinAlertInfo>,
    pub config: MartinSlotConfig,
    pub updated_at: i64,
}

#[derive(Clone, Debug)]
struct MartinRuntimeState {
    paused: bool,
    state: MartinState,
    cycle_id: u64,
    entry_gen: u64,
    base_order_id: Option<String>,
    current_tp_order_id: Option<String>,
    last_tp_qty: Decimal,
    last_tp_price: Decimal,
    grid_placed: bool,
    grid_filled_count: usize,
    last_tp_fill: Option<DateTime<Utc>>,
    initial_entry_price: Decimal,
    rules: Option<SymbolRules>,
    cached_balance: Decimal,
    cached_position: Option<Value>,
    cached_orders: Vec<Value>,
    cached_mark_price: Decimal,
    fills: VecDeque<MartinFillInfo>,
    alerts: VecDeque<MartinAlertInfo>,
}

impl Default for MartinRuntimeState {
    fn default() -> Self {
        Self {
            paused: false,
            state: MartinState::IDLE,
            cycle_id: 0,
            entry_gen: 0,
            base_order_id: None,
            current_tp_order_id: None,
            last_tp_qty: Decimal::ZERO,
            last_tp_price: Decimal::ZERO,
            grid_placed: false,
            grid_filled_count: 0,
            last_tp_fill: None,
            initial_entry_price: Decimal::ZERO,
            rules: None,
            cached_balance: Decimal::ZERO,
            cached_position: None,
            cached_orders: Vec::new(),
            cached_mark_price: Decimal::ZERO,
            fills: VecDeque::with_capacity(20),
            alerts: VecDeque::with_capacity(60),
        }
    }
}

pub struct MartinStrategyService {
    pool: SqlitePool,
    config: Option<Arc<crate::config_store::ConfigStore>>,
    binance: Arc<dyn BinanceApi>,
    notifier: Arc<dyn NotifierBackend>,
    user_stream: Option<Arc<BinanceUserStreamHub>>,
    state_delta_tx: Option<tokio::sync::broadcast::Sender<StateDeltaEvent>>,
    slot_config: std::sync::RwLock<MartinSlotConfig>,
    state_mu: RwLock<MartinRuntimeState>,
    grid_mu: Mutex<()>,
    tp_mu: Mutex<()>,
    tp_dirty: AtomicBool,
}

impl MartinStrategyService {
    pub fn new(
        pool: SqlitePool,
        binance: Arc<dyn BinanceApi>,
        notifier: Arc<dyn NotifierBackend>,
    ) -> Self {
        Self {
            pool,
            config: None,
            binance,
            notifier,
            user_stream: None,
            state_delta_tx: None,
            slot_config: std::sync::RwLock::new(MartinSlotConfig::default_hype()),
            state_mu: RwLock::new(MartinRuntimeState::default()),
            grid_mu: Mutex::new(()),
            tp_mu: Mutex::new(()),
            tp_dirty: AtomicBool::new(false),
        }
    }

    pub fn with_config(
        pool: SqlitePool,
        config: Arc<crate::config_store::ConfigStore>,
        binance: Arc<dyn BinanceApi>,
        notifier: Arc<dyn NotifierBackend>,
    ) -> Self {
        Self::with_slot_config(pool, config, binance, notifier, MartinSlotConfig::default_hype())
    }

    pub fn with_slot_config(
        pool: SqlitePool,
        config: Arc<crate::config_store::ConfigStore>,
        binance: Arc<dyn BinanceApi>,
        notifier: Arc<dyn NotifierBackend>,
        mut slot_cfg: MartinSlotConfig,
    ) -> Self {
        slot_cfg.symbol = slot_cfg.symbol.trim().to_uppercase();
        if slot_cfg.slot_id.trim().is_empty() {
            slot_cfg.slot_id = default_slot_id();
        }
        Self {
            pool,
            config: Some(config),
            binance,
            notifier,
            user_stream: None,
            state_delta_tx: None,
            slot_config: std::sync::RwLock::new(slot_cfg),
            state_mu: RwLock::new(MartinRuntimeState::default()),
            grid_mu: Mutex::new(()),
            tp_mu: Mutex::new(()),
            tp_dirty: AtomicBool::new(false),
        }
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

    pub fn slot_id(&self) -> String {
        self.slot_config.read().unwrap().slot_id.clone()
    }

    pub fn symbol(&self) -> String {
        self.slot_config.read().unwrap().symbol.clone()
    }

    pub fn slot_config(&self) -> MartinSlotConfig {
        self.slot_config.read().unwrap().clone()
    }

    pub fn update_slot_config(&self, mut next: MartinSlotConfig) -> Result<(), String> {
        next.symbol = self.symbol();
        next.slot_id = self.slot_id();
        next.validate()?;
        *self.slot_config.write().unwrap() = next;
        Ok(())
    }

    pub fn make_slot_cid(slot_id: &str, leg: &str, cycle_id: u64) -> String {
        if slot_id == "default" {
            return Self::make_martin_cid(leg, cycle_id);
        }
        let slot_clean: String = slot_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(6)
            .collect();
        let leg_clean: String = leg
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(4)
            .collect();
        let ts = Utc::now().timestamp_millis() % 100_000_000;
        let raw = format!("martin_{slot_clean}_{leg_clean}_{cycle_id}_{ts}");
        raw.chars().take(32).collect()
    }

    pub fn make_martin_cid(leg: &str, cycle_id: u64) -> String {
        let leg_clean: String = leg
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(4)
            .collect();
        let ts = Utc::now().timestamp_millis() % 1_000_000_000;
        format!("martin_{leg_clean}_{cycle_id}_{ts}")
    }

    fn is_copytrade_order(o: &Value) -> bool {
        o.get("clientOrderId")
            .and_then(|v| v.as_str())
            .map(|s| s.starts_with("okx_"))
            .unwrap_or(false)
    }

    fn parse_dec(v: Option<&Value>) -> Decimal {
        v.and_then(|x| {
            x.as_str()
                .and_then(|s| Decimal::from_str(s.trim()).ok())
                .or_else(|| x.as_f64().and_then(Decimal::from_f64_retain))
                .or_else(|| x.as_i64().map(Decimal::from))
        })
        .unwrap_or(Decimal::ZERO)
    }

    fn dec_to_f64(d: Decimal) -> f64 {
        d.to_string().parse::<f64>().unwrap_or(0.0)
    }

    fn extract_order_id(val: &Value) -> Option<String> {
        val.get("orderId")
            .map(|v| v.to_string().trim_matches('"').to_string())
            .filter(|s| !s.is_empty() && s != "null" && s != "0")
    }

    fn default_rules() -> SymbolRules {
        SymbolRules {
            min_qty: Decimal::from_str("0.01").unwrap(),
            step_size: Decimal::from_str("0.01").unwrap(),
            min_notional: Decimal::from_str("5.0").unwrap(),
            tick_size: Decimal::from_str("0.001").unwrap(),
        }
    }

    async fn get_rules(&self) -> SymbolRules {
        if let Some(r) = self.state_mu.read().await.rules.clone() {
            return r;
        }
        let sym = self.symbol();
        if let Some(fetched) = self.binance.get_symbol_rules(&sym).await {
            self.state_mu.write().await.rules = Some(fetched.clone());
            return fetched;
        }
        Self::default_rules()
    }

    fn compute_qty_with_min(
        notional: Decimal,
        price: Decimal,
        rules: &SymbolRules,
        cfg_min_val: Decimal,
    ) -> Decimal {
        if price <= Decimal::ZERO {
            return Decimal::ZERO;
        }
        let min_val = cfg_min_val.max(rules.min_notional);
        let mut qty = format_quantity(notional / price, rules.step_size);
        if qty < rules.min_qty {
            qty = rules.min_qty;
        }
        if qty * price < min_val {
            let needed = min_val / price;
            qty = format_quantity(needed, rules.step_size);
            if qty * price < min_val && rules.step_size > Decimal::ZERO {
                qty += rules.step_size;
            }
        }
        qty
    }

    async fn persist_state(&self) {
        let slot_id = self.slot_id();
        let sym = self.symbol();
        let cfg_json = serde_json::to_string(&self.slot_config()).unwrap_or_else(|_| "{}".to_string());
        let snap = {
            let g = self.state_mu.read().await;
            (
                g.paused,
                g.state.as_str().to_string(),
                g.cycle_id as i64,
                g.initial_entry_price.to_string(),
                g.current_tp_order_id.clone(),
                g.last_tp_qty.to_string(),
                g.last_tp_price.to_string(),
                g.grid_placed,
                g.grid_filled_count as i64,
                g.last_tp_fill.map(|dt| dt.to_rfc3339()),
            )
        };
        let now_str = Utc::now().to_rfc3339();
        if slot_id == "default" {
            let _ = sqlx::query(
                r#"
                INSERT INTO martin_state (
                    id, paused, state, cycle_id, initial_entry_price,
                    current_tp_order_id, last_tp_qty, last_tp_price,
                    grid_placed, grid_filled_count, last_tp_fill_at, updated_at
                ) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                ON CONFLICT(id) DO UPDATE SET
                    paused = excluded.paused,
                    state = excluded.state,
                    cycle_id = excluded.cycle_id,
                    initial_entry_price = excluded.initial_entry_price,
                    current_tp_order_id = excluded.current_tp_order_id,
                    last_tp_qty = excluded.last_tp_qty,
                    last_tp_price = excluded.last_tp_price,
                    grid_placed = excluded.grid_placed,
                    grid_filled_count = excluded.grid_filled_count,
                    last_tp_fill_at = excluded.last_tp_fill_at,
                    updated_at = excluded.updated_at
                "#,
            )
            .bind(snap.0)
            .bind(&snap.1)
            .bind(snap.2)
            .bind(&snap.3)
            .bind(&snap.4)
            .bind(&snap.5)
            .bind(&snap.6)
            .bind(snap.7)
            .bind(snap.8)
            .bind(&snap.9)
            .bind(&now_str)
            .execute(&self.pool)
            .await;
        } else {
            let _ = sqlx::query(
                r#"
                INSERT INTO martin_slots (
                    slot_id, symbol, config_json, paused, state, cycle_id, initial_entry_price,
                    current_tp_order_id, last_tp_qty, last_tp_price,
                    grid_placed, grid_filled_count, last_tp_fill_at, created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?14)
                ON CONFLICT(slot_id) DO UPDATE SET
                    paused = excluded.paused,
                    state = excluded.state,
                    cycle_id = excluded.cycle_id,
                    initial_entry_price = excluded.initial_entry_price,
                    current_tp_order_id = excluded.current_tp_order_id,
                    last_tp_qty = excluded.last_tp_qty,
                    last_tp_price = excluded.last_tp_price,
                    grid_placed = excluded.grid_placed,
                    grid_filled_count = excluded.grid_filled_count,
                    last_tp_fill_at = excluded.last_tp_fill_at,
                    updated_at = excluded.updated_at
                "#,
            )
            .bind(&slot_id)
            .bind(&sym)
            .bind(&cfg_json)
            .bind(snap.0)
            .bind(&snap.1)
            .bind(snap.2)
            .bind(&snap.3)
            .bind(&snap.4)
            .bind(&snap.5)
            .bind(&snap.6)
            .bind(snap.7)
            .bind(snap.8)
            .bind(&snap.9)
            .bind(&now_str)
            .execute(&self.pool)
            .await;
        }
    }

    async fn load_persisted_from_db(&self) {
        let slot_id = self.slot_id();
        let row_opt = if slot_id == "default" {
            sqlx::query("SELECT * FROM martin_state WHERE id = 1 LIMIT 1")
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten()
        } else {
            sqlx::query("SELECT * FROM martin_slots WHERE slot_id = ?1 LIMIT 1")
                .bind(&slot_id)
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten()
        };
        if let Some(r) = row_opt {
            let mut g = self.state_mu.write().await;
            g.paused = r.try_get("paused").unwrap_or(slot_id != "default");
            g.cycle_id = r.try_get::<i64, _>("cycle_id").unwrap_or(0).max(0) as u64;
            g.initial_entry_price = get_decimal(&r, "initial_entry_price");
            g.current_tp_order_id = r.try_get("current_tp_order_id").ok().flatten();
            g.last_tp_qty = get_decimal(&r, "last_tp_qty");
            g.last_tp_price = get_decimal(&r, "last_tp_price");
            g.grid_placed = r.try_get("grid_placed").unwrap_or(false);
            g.grid_filled_count = r.try_get::<i64, _>("grid_filled_count").unwrap_or(0).max(0) as usize;
            g.last_tp_fill = get_opt_datetime(&r, "last_tp_fill_at");
        }

        if let Ok(fill_rows) = sqlx::query(
            "SELECT * FROM martin_fills WHERE slot_id = ?1 ORDER BY created_at DESC, id DESC LIMIT 20",
        )
        .bind(&slot_id)
        .fetch_all(&self.pool)
        .await
        {
            let mut list: Vec<MartinFillInfo> = fill_rows
                .into_iter()
                .rev()
                .map(|r| {
                    let dt = crate::db::get_datetime(&r, "created_at");
                    MartinFillInfo {
                        time: format_gmt8(dt),
                        side: r.get("side"),
                        price: Self::dec_to_f64(get_decimal(&r, "price")),
                        quantity: Self::dec_to_f64(get_decimal(&r, "quantity")),
                        fill_type: r.get("fill_type"),
                        cycle_id: r.try_get::<i64, _>("cycle_id").unwrap_or(0).max(0) as u64,
                    }
                })
                .collect();
            let mut g = self.state_mu.write().await;
            g.fills = VecDeque::from(std::mem::take(&mut list));
        }

        if let Ok(alert_rows) = sqlx::query(
            "SELECT * FROM martin_alerts WHERE slot_id = ?1 ORDER BY id DESC LIMIT 50",
        )
        .bind(&slot_id)
        .fetch_all(&self.pool)
        .await
        {
            let list: Vec<MartinAlertInfo> = alert_rows
                .into_iter()
                .rev()
                .map(|r| {
                    let dt = crate::db::get_datetime(&r, "created_at");
                    MartinAlertInfo {
                        time: format_gmt8(dt),
                        level: r.try_get("level").unwrap_or_else(|_| "INFO".to_string()),
                        message: r.get("message"),
                    }
                })
                .collect();
            let mut g = self.state_mu.write().await;
            g.alerts = VecDeque::from(list);
        }
    }

    async fn add_fill(
        &self,
        side: &str,
        fill_type: &str,
        price: Decimal,
        quantity: Decimal,
        order_id: Option<&str>,
    ) {
        let now = Utc::now();
        let cycle_id = self.state_mu.read().await.cycle_id;
        let slot_id = self.slot_id();

        let res = sqlx::query(
            "INSERT OR IGNORE INTO martin_fills (slot_id, cycle_id, side, fill_type, price, quantity, created_at, order_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )
        .bind(&slot_id)
        .bind(cycle_id as i64)
        .bind(side)
        .bind(fill_type)
        .bind(price.to_string())
        .bind(quantity.to_string())
        .bind(now.to_rfc3339())
        .bind(order_id)
        .execute(&self.pool)
        .await;

        let should_push = match res {
            Ok(done) => order_id.is_none() || done.rows_affected() > 0,
            Err(_) => order_id.is_none(),
        };

        if should_push {
            let mut g = self.state_mu.write().await;
            g.fills.push_back(MartinFillInfo {
                time: format_gmt8(now),
                side: side.to_string(),
                price: Self::dec_to_f64(price),
                quantity: Self::dec_to_f64(quantity),
                fill_type: fill_type.to_string(),
                cycle_id,
            });
            while g.fills.len() > 20 {
                g.fills.pop_front();
            }
            drop(g);
            let sym = self.symbol();
            self.emit_delta("martin", "fill", Some(&sym));
        }
    }

    pub async fn sync_fills_from_exchange(&self) {
        if !self.binance.has_credentials() {
            return;
        }
        let sym = self.symbol();
        let trades = match self.binance.get_user_trades(&sym, 50).await {
            Ok(list) => list,
            Err(err) => {
                tracing::debug!(error = %err, symbol = %sym, "Failed fetching userTrades for Martin fill sync");
                return;
            }
        };
        if trades.is_empty() {
            return;
        }

        #[derive(Clone)]
        struct GroupedFill {
            order_id: String,
            side: String,
            total_qty: Decimal,
            total_notional: Decimal,
            time_ms: i64,
        }

        let mut grouped: HashMap<String, GroupedFill> = HashMap::new();
        for t in trades {
            let oid = match t.get("orderId").and_then(|v| {
                v.as_i64()
                    .map(|n| n.to_string())
                    .or_else(|| v.as_str().map(|s| s.trim().to_string()))
            }) {
                Some(s) if !s.is_empty() => s,
                _ => continue,
            };
            let side = t
                .get("side")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_uppercase();
            if side != "BUY" && side != "SELL" {
                continue;
            }
            let px = Self::parse_dec(t.get("price"));
            let qty = Self::parse_dec(t.get("qty"));
            if px <= Decimal::ZERO || qty <= Decimal::ZERO {
                continue;
            }
            let time_ms = t.get("time").and_then(|v| v.as_i64()).unwrap_or(0);

            let entry = grouped.entry(oid.clone()).or_insert(GroupedFill {
                order_id: oid,
                side: side.clone(),
                total_qty: Decimal::ZERO,
                total_notional: Decimal::ZERO,
                time_ms,
            });
            entry.total_qty += qty;
            entry.total_notional += px * qty;
            if time_ms > entry.time_ms {
                entry.time_ms = time_ms;
            }
        }

        let mut orders: Vec<GroupedFill> = grouped
            .into_values()
            .filter(|g| g.total_qty > Decimal::ZERO)
            .collect();
        if orders.is_empty() {
            return;
        }
        orders.sort_by(|a, b| a.time_ms.cmp(&b.time_ms).then_with(|| a.order_id.cmp(&b.order_id)));

        let start_idx = orders.len().saturating_sub(20);
        let recent = &orders[start_idx..];

        let cycle_id = self.state_mu.read().await.cycle_id as i64;
        let mut next_buy_is_base = true;
        let mut inserted = 0u64;

        for ord in recent {
            let fill_type = if ord.side == "SELL" {
                next_buy_is_base = true;
                "TP"
            } else if next_buy_is_base {
                next_buy_is_base = false;
                "BASE"
            } else {
                "SAFETY"
            };
            let avg_px = (ord.total_notional / ord.total_qty).round_dp(6).normalize();
            let qty_norm = ord.total_qty.normalize();
            let created_at = DateTime::from_timestamp_millis(ord.time_ms)
                .unwrap_or_else(Utc::now)
                .to_rfc3339();

            if let Ok(done) = sqlx::query(
                "INSERT OR IGNORE INTO martin_fills (cycle_id, side, fill_type, price, quantity, created_at, order_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )
            .bind(cycle_id)
            .bind(&ord.side)
            .bind(fill_type)
            .bind(avg_px.to_string())
            .bind(qty_norm.to_string())
            .bind(&created_at)
            .bind(&ord.order_id)
            .execute(&self.pool)
            .await
            {
                inserted += done.rows_affected();
            }
        }

        if inserted > 0 || self.state_mu.read().await.fills.is_empty() {
            if let Ok(fill_rows) =
                sqlx::query("SELECT * FROM martin_fills ORDER BY created_at DESC, id DESC LIMIT 20")
                    .fetch_all(&self.pool)
                    .await
            {
                let list: Vec<MartinFillInfo> = fill_rows
                    .into_iter()
                    .rev()
                    .map(|r| {
                        let dt = crate::db::get_datetime(&r, "created_at");
                        MartinFillInfo {
                            time: format_gmt8(dt),
                            side: r.get("side"),
                            price: Self::dec_to_f64(get_decimal(&r, "price")),
                            quantity: Self::dec_to_f64(get_decimal(&r, "quantity")),
                            fill_type: r.get("fill_type"),
                            cycle_id: r.try_get::<i64, _>("cycle_id").unwrap_or(0).max(0) as u64,
                        }
                    })
                    .collect();
                let mut g = self.state_mu.write().await;
                g.fills = VecDeque::from(list);
            }
        }
    }

    pub async fn add_alert(&self, level: &str, message: impl Into<String>) {
        let msg = message.into();
        let now = Utc::now();
        {
            let mut g = self.state_mu.write().await;
            g.alerts.push_back(MartinAlertInfo {
                time: format_gmt8(now),
                level: level.to_string(),
                message: msg.clone(),
            });
            while g.alerts.len() > 50 {
                g.alerts.pop_front();
            }
        }
        let slot_id = self.slot_id();
        let _ = sqlx::query(
            "INSERT INTO martin_alerts (slot_id, level, message, created_at) VALUES (?1, ?2, ?3, ?4)",
        )
        .bind(&slot_id)
        .bind(level)
        .bind(&msg)
        .bind(now.to_rfc3339())
        .execute(&self.pool)
        .await;
        let sym = self.symbol();
        self.emit_delta("martin", "alert", Some(&sym));
    }

    async fn get_wallet_balance(&self) -> Result<Decimal, String> {
        let acc = self.binance.get_account_summary().await?;
        Ok(Self::parse_dec(acc.get("totalWalletBalance")))
    }

    async fn calc_base_notional(&self) -> Decimal {
        let cfg = self.slot_config();
        let ratio = Decimal::from_f64_retain(cfg.base_ratio)
            .unwrap_or_else(|| Decimal::from_str(BASE_RATIO_STR).unwrap());
        let min_val = Decimal::from_f64_retain(cfg.min_order_value)
            .unwrap_or_else(|| Decimal::from_str(MIN_ORDER_VALUE_STR).unwrap());
        match self.get_wallet_balance().await {
            Ok(bal) if bal > Decimal::ZERO => (bal * ratio).max(min_val),
            Ok(_) => min_val,
            Err(err) => {
                tracing::warn!(error = %err, "Martin calc_base_notional fallback to MinOrderValue");
                min_val
            }
        }
    }

    async fn get_live_hype_position(&self) -> Result<Option<(Decimal, Decimal, Value)>, String> {
        let sym_target = self.symbol();
        let list = self.binance.get_position_risk(Some(&sym_target)).await?;
        for p in list {
            let sym = p.get("symbol").and_then(|v| v.as_str()).unwrap_or("");
            if !sym.eq_ignore_ascii_case(&sym_target) {
                continue;
            }
            let amt = Self::parse_dec(p.get("positionAmt"));
            if amt != Decimal::ZERO {
                let entry_px = Self::parse_dec(p.get("entryPrice"));
                return Ok(Some((amt, entry_px, p)));
            }
        }
        Ok(None)
    }

    async fn cancel_martin_open_orders(&self) -> usize {
        let sym = self.symbol();
        let open_orders = self.binance.query_open_orders(Some(&sym)).await;
        let mut cancelled = 0usize;
        for o in open_orders {
            if Self::is_copytrade_order(&o) {
                continue;
            }
            if let Some(oid) = Self::extract_order_id(&o) {
                let res = self.binance.cancel_order(&sym, Some(&oid), None).await;
                if res.success {
                    cancelled += 1;
                }
            }
        }
        cancelled
    }

    pub async fn init_and_sync_state(self: &Arc<Self>) {
        self.load_persisted_from_db().await;
        let sym = self.symbol();
        let max_so = self.slot_config().max_safety_orders();
        if let Some(rules) = self.binance.get_symbol_rules(&sym).await {
            self.state_mu.write().await.rules = Some(rules);
        }

        if !self.binance.has_credentials() {
            self.add_alert("WARN", "未检测到币安 API 凭据，马丁策略暂等待凭据配置").await;
            return;
        }

        let live_pos = match self.get_live_hype_position().await {
            Ok(p) => p,
            Err(err) => {
                tracing::error!(error = %err, symbol = %sym, "Martin init_and_sync_state: failed querying position");
                self.add_alert("ERROR", format!("冷启动查询持仓失败: {err}")).await;
                return;
            }
        };

        let rules = self.get_rules().await;

        if let Some((amt, entry_px, pos_val)) = live_pos {
            let open_orders = self.binance.query_open_orders(Some(&sym)).await;
            let mut valid_tp: Option<(String, Decimal, Decimal)> = None;
            let mut extra_tp_ids: Vec<String> = Vec::new();
            let mut buy_ids: Vec<String> = Vec::new();

            for o in &open_orders {
                if Self::is_copytrade_order(o) {
                    continue;
                }
                let side = o.get("side").and_then(|v| v.as_str()).unwrap_or("");
                let otype = o.get("type").and_then(|v| v.as_str()).unwrap_or("");
                let Some(oid) = Self::extract_order_id(o) else {
                    continue;
                };
                if side.eq_ignore_ascii_case("SELL") && otype.eq_ignore_ascii_case("LIMIT") {
                    let tp_qty = Self::parse_dec(o.get("origQty"));
                    let tp_px = Self::parse_dec(o.get("price"));
                    let half_step = rules.step_size / Decimal::from(2);
                    if valid_tp.is_none() && (tp_qty - amt.abs()).abs() <= half_step {
                        valid_tp = Some((oid, tp_qty, tp_px));
                    } else {
                        extra_tp_ids.push(oid);
                    }
                } else if side.eq_ignore_ascii_case("BUY") {
                    buy_ids.push(oid);
                }
            }

            for oid in extra_tp_ids {
                let _ = self.binance.cancel_order(&sym, Some(&oid), None).await;
            }

            let filled_count = if buy_ids.len() > max_so {
                for oid in &buy_ids[max_so..] {
                    let _ = self.binance.cancel_order(&sym, Some(oid), None).await;
                }
                0
            } else if buy_ids.is_empty() && valid_tp.is_none() {
                0
            } else {
                max_so.saturating_sub(buy_ids.len())
            };

            let need_tp_repair = valid_tp.is_none();
            {
                let mut g = self.state_mu.write().await;
                g.state = MartinState::IN_POSITION;
                g.grid_placed = true;
                if g.initial_entry_price <= Decimal::ZERO {
                    g.initial_entry_price = entry_px;
                }
                g.grid_filled_count = filled_count;
                g.cached_position = Some(pos_val);
                g.cached_orders = open_orders;
                if let Some((tp_id, tp_qty, tp_px)) = valid_tp {
                    g.current_tp_order_id = Some(tp_id);
                    g.last_tp_qty = tp_qty;
                    g.last_tp_price = tp_px;
                } else {
                    g.current_tp_order_id = None;
                    g.last_tp_qty = Decimal::ZERO;
                    g.last_tp_price = Decimal::ZERO;
                }
            }
            self.persist_state().await;
            self.add_alert(
                "INFO",
                format!(
                    "冷启动同步到持仓 {} {sym}（均价 {}），已保留安全网格 ({} 买单)",
                    amt.abs(),
                    entry_px,
                    buy_ids.len().min(max_so)
                ),
            )
            .await;

            if need_tp_repair {
                self.safe_update_tp().await;
            }
        } else {
            {
                let mut g = self.state_mu.write().await;
                g.state = MartinState::IDLE;
                g.grid_placed = false;
                g.base_order_id = None;
                g.current_tp_order_id = None;
                g.last_tp_qty = Decimal::ZERO;
                g.last_tp_price = Decimal::ZERO;
                g.grid_filled_count = 0;
                g.initial_entry_price = Decimal::ZERO;
                g.cached_position = None;
            }
            self.persist_state().await;
            self.add_alert("INFO", "马丁策略启动就绪（空闲待命）").await;
        }
    }

    pub async fn handle_tick(self: &Arc<Self>, price: Decimal) {
        if price <= Decimal::ZERO {
            return;
        }

        let cfg = self.slot_config();
        let sym = cfg.symbol.clone();
        let slot_id = cfg.slot_id.clone();
        let cooldown = cfg.tp_cooldown_secs;
        let (cycle_id, entry_gen) = {
            let mut g = self.state_mu.write().await;
            if g.state != MartinState::IDLE || g.paused {
                return;
            }
            if self
                .config
                .as_ref()
                .map(|c| c.global_pause().paused)
                .unwrap_or(false)
            {
                return;
            }
            if let Some(last_tp) = g.last_tp_fill {
                if (Utc::now() - last_tp).num_seconds() < cooldown {
                    return;
                }
            }
            g.cycle_id = g.cycle_id.saturating_add(1);
            g.entry_gen = g.entry_gen.saturating_add(1);
            g.state = MartinState::WAITING_ENTRY;
            g.grid_placed = false;
            g.base_order_id = None;
            (g.cycle_id, g.entry_gen)
        };
        self.persist_state().await;

        let rules = self.get_rules().await;
        let base_notional = self.calc_base_notional().await;
        let limit_px = format_price(price + Decimal::from(2) * rules.tick_size, rules.tick_size);
        let min_val = Decimal::from_f64_retain(cfg.min_order_value)
            .unwrap_or_else(|| Decimal::from_str(MIN_ORDER_VALUE_STR).unwrap());
        let base_qty = Self::compute_qty_with_min(base_notional, limit_px, &rules, min_val);

        let cid = Self::make_slot_cid(&slot_id, "b", cycle_id);
        let limit_res = self
            .binance
            .place_limit_order_with_cid(
                &sym,
                "BUY",
                base_qty,
                limit_px,
                "BOTH",
                "GTC",
                false,
                Some(&cid),
            )
            .await;

        if !limit_res.success {
            tracing::warn!(
                error = ?limit_res.error,
                symbol = %sym,
                "Martin base Maker limit failed; falling back to Market BUY"
            );
            let mkt_cid = Self::make_slot_cid(&slot_id, "bm", cycle_id);
            let mkt_res = self
                .binance
                .place_market_order_with_cid(
                    &sym,
                    "BUY",
                    base_qty,
                    "BOTH",
                    false,
                    Some(&mkt_cid),
                )
                .await;
            if !mkt_res.success {
                let err_msg = mkt_res
                    .error
                    .unwrap_or_else(|| "Unknown market fallback error".to_string());
                {
                    let mut g = self.state_mu.write().await;
                    if g.cycle_id == cycle_id {
                        g.state = MartinState::IDLE;
                        g.initial_entry_price = Decimal::ZERO;
                    }
                }
                self.persist_state().await;
                self.add_alert("ERROR", format!("首仓开仓失败，已回退 IDLE: {err_msg}")).await;
                return;
            }
            self.add_alert(
                "INFO",
                format!("首仓限价挂单失败，已市价补开 {base_qty} {sym}"),
            )
            .await;
        } else {
            let oid = Self::extract_order_id(&limit_res.data);
            {
                let mut g = self.state_mu.write().await;
                g.base_order_id = oid.clone();
            }
            self.add_alert(
                "INFO",
                format!("首仓 Maker 限价买单已挂出: {base_qty} @ {limit_px}"),
            )
            .await;

            // Spawn entry timeout fallback
            let svc = Arc::clone(self);
            tokio::spawn(async move {
                svc.wait_for_entry_timeout(cycle_id, entry_gen, base_qty, oid)
                    .await;
            });
        }

        // Poll up to 30s for fill in case WS is delayed
        let svc2 = Arc::clone(self);
        tokio::spawn(async move {
            svc2.wait_for_fill_and_place_grid(cycle_id, entry_gen).await;
        });
    }

    async fn wait_for_entry_timeout(
        &self,
        cycle_id: u64,
        entry_gen: u64,
        base_qty: Decimal,
        my_order_id_opt: Option<String>,
    ) {
        let cfg = self.slot_config();
        let sym = cfg.symbol;
        let slot_id = cfg.slot_id;
        let timeout_secs = cfg.entry_timeout_secs.max(3);
        sleep(Duration::from_secs(timeout_secs)).await;

        let should_proceed = {
            let g = self.state_mu.read().await;
            g.state == MartinState::WAITING_ENTRY
                && g.cycle_id == cycle_id
                && g.entry_gen == entry_gen
                && g.base_order_id == my_order_id_opt
        };
        if !should_proceed {
            return;
        }

        if let Some(ref oid) = my_order_id_opt {
            let cancel_res = self
                .binance
                .cancel_order(&sym, Some(oid), None)
                .await;
            if !cancel_res.success {
                if let Ok(Some(_)) = self.get_live_hype_position().await {
                    return;
                }
            }
        }

        let still_waiting = {
            let g = self.state_mu.read().await;
            g.state == MartinState::WAITING_ENTRY
                && g.cycle_id == cycle_id
                && g.entry_gen == entry_gen
        };
        if !still_waiting {
            return;
        }

        let mkt_cid = Self::make_slot_cid(&slot_id, "bm", cycle_id);
        let res = self
            .binance
            .place_market_order_with_cid(
                &sym,
                "BUY",
                base_qty,
                "BOTH",
                false,
                Some(&mkt_cid),
            )
            .await;
        if !res.success {
            let err_msg = res.error.unwrap_or_else(|| "market fallback failed".to_string());
            let mut g = self.state_mu.write().await;
            if g.cycle_id == cycle_id {
                g.state = MartinState::IDLE;
                g.initial_entry_price = Decimal::ZERO;
                g.base_order_id = None;
            }
            drop(g);
            self.persist_state().await;
            self.add_alert("ERROR", format!("首仓超时回退市价失败: {err_msg}")).await;
        } else {
            self.add_alert(
                "INFO",
                format!("首仓 {timeout_secs}s 未成交，已撤单并市价追单 {base_qty} {sym}"),
            )
            .await;
        }
    }

    async fn wait_for_fill_and_place_grid(self: Arc<Self>, cycle_id: u64, entry_gen: u64) {
        for _ in 0..15 {
            sleep(Duration::from_secs(2)).await;
            {
                let g = self.state_mu.read().await;
                if g.cycle_id != cycle_id
                    || g.entry_gen != entry_gen
                    || g.grid_placed
                    || !matches!(g.state, MartinState::WAITING_ENTRY | MartinState::PLACING_GRID)
                {
                    return;
                }
            }

            if let Ok(Some((amt, entry_px, _))) = self.get_live_hype_position().await {
                if amt.abs() > Decimal::ZERO {
                    {
                        let mut g = self.state_mu.write().await;
                        if g.cycle_id != cycle_id || g.grid_placed {
                            return;
                        }
                        g.state = MartinState::IN_POSITION;
                        if g.initial_entry_price <= Decimal::ZERO {
                            g.initial_entry_price = entry_px;
                        }
                    }
                    self.persist_state().await;
                    self.safe_place_grid_orders(entry_px).await;
                    return;
                }
            }
        }

        let reset_needed = {
            let mut g = self.state_mu.write().await;
            if g.cycle_id == cycle_id
                && g.entry_gen == entry_gen
                && !g.grid_placed
                && g.state == MartinState::WAITING_ENTRY
            {
                g.state = MartinState::IDLE;
                g.initial_entry_price = Decimal::ZERO;
                g.base_order_id = None;
                true
            } else {
                false
            }
        };
        if reset_needed {
            self.persist_state().await;
        }
    }

    pub async fn handle_order_update(self: &Arc<Self>, upd: UserOrderUpdate) {
        let cfg = self.slot_config();
        let sym = cfg.symbol.clone();
        let max_so = cfg.max_safety_orders();
        if !upd.symbol.eq_ignore_ascii_case(&sym) {
            return;
        }
        if upd.status != "FILLED" {
            return;
        }
        if upd.client_order_id.starts_with("okx_") {
            return;
        }

        let order_id_str = upd.order_id.to_string();
        if upd.side == "BUY" {
            let exec_px = upd.avg_price;
            let exec_qty = if upd.last_filled_qty > Decimal::ZERO {
                upd.last_filled_qty
            } else {
                upd.executed_qty
            };
            let is_base = {
                let g = self.state_mu.read().await;
                !g.grid_placed || g.base_order_id.as_deref() == Some(order_id_str.as_str())
            };

            if is_base {
                self.add_fill("BUY", "BASE", exec_px, exec_qty, Some(&order_id_str))
                    .await;
                {
                    let mut g = self.state_mu.write().await;
                    g.base_order_id = None;
                    g.initial_entry_price = exec_px;
                    g.state = MartinState::IN_POSITION;
                }
                self.persist_state().await;
                self.add_alert(
                    "SUCCESS",
                    format!("马丁首仓成交 {exec_qty} @ {exec_px}，开始放置 {max_so} 层网格"),
                )
                .await;
                let msg = format!(
                    "🎯 <b>【马丁策略 - 首仓成交】</b>\n🪙 标的: <code>{sym}</code>\n📊 数量: <code>{exec_qty}</code> @ <code>{exec_px}</code>\n⏱ 时间: {} (GMT+8)",
                    format_gmt8_now()
                );
                self.notifier.send_html_message(&msg).await;

                let svc = Arc::clone(self);
                tokio::spawn(async move {
                    svc.safe_place_grid_orders(exec_px).await;
                });
            } else {
                self.add_fill("BUY", "SAFETY", exec_px, exec_qty, Some(&order_id_str))
                    .await;
                let filled_lvl = {
                    let mut g = self.state_mu.write().await;
                    if g.grid_filled_count < max_so {
                        g.grid_filled_count += 1;
                    }
                    g.state = MartinState::IN_POSITION;
                    g.grid_filled_count
                };
                self.persist_state().await;
                self.add_alert(
                    "SUCCESS",
                    format!("安全单 L{filled_lvl} 补仓成交 {exec_qty} @ {exec_px}，重算全额止盈"),
                )
                .await;
                let msg = format!(
                    "🧱 <b>【马丁策略 - 安全单 L{filled_lvl} 成交】</b>\n🪙 标的: <code>{sym}</code>\n📊 补仓: <code>{exec_qty}</code> @ <code>{exec_px}</code>\n⏱ 时间: {} (GMT+8)",
                    format_gmt8_now()
                );
                self.notifier.send_html_message(&msg).await;

                let svc = Arc::clone(self);
                tokio::spawn(async move {
                    svc.safe_update_tp().await;
                });
            }
        } else if upd.side == "SELL" {
            let exec_px = upd.avg_price;
            let exec_qty = if upd.last_filled_qty > Decimal::ZERO {
                upd.last_filled_qty
            } else {
                upd.executed_qty
            };
            self.add_fill("SELL", "TP", exec_px, exec_qty, Some(&order_id_str))
                .await;
            let cid = self.state_mu.read().await.cycle_id;
            self.add_alert("SUCCESS", format!("止盈/平仓成交 {exec_qty} @ {exec_px}"))
                .await;
            let msg = format!(
                "🎉 <b>【马丁策略 - 止盈平仓成交】</b>\n🪙 标的: <code>{sym}</code>\n📊 平仓: <code>{exec_qty}</code> @ <code>{exec_px}</code>\n⏱ 时间: {} (GMT+8)",
                format_gmt8_now()
            );
            self.notifier.send_html_message(&msg).await;

            let svc = Arc::clone(self);
            tokio::spawn(async move {
                svc.wait_position_zero_then_reset(cid).await;
            });
        }
    }

    pub async fn safe_place_grid_orders(&self, exec_price: Decimal) {
        if self.state_mu.read().await.grid_placed {
            return;
        }
        let cfg = self.slot_config();
        let sym = cfg.symbol.clone();
        let slot_id = cfg.slot_id.clone();
        let max_so = cfg.max_safety_orders();

        let open_orders = self.binance.query_open_orders(Some(&sym)).await;
        let existing_buys: Vec<String> = open_orders
            .iter()
            .filter(|o| !Self::is_copytrade_order(o))
            .filter(|o| {
                o.get("side")
                    .and_then(|v| v.as_str())
                    .map(|s| s.eq_ignore_ascii_case("BUY"))
                    .unwrap_or(false)
            })
            .filter_map(Self::extract_order_id)
            .collect();

        if existing_buys.len() == max_so {
            {
                let mut g = self.state_mu.write().await;
                g.grid_placed = true;
                g.state = MartinState::IN_POSITION;
            }
            self.persist_state().await;
            self.safe_update_tp().await;
            return;
        }

        let Ok(_grid_guard) = self.grid_mu.try_lock() else {
            return;
        };
        if self.state_mu.read().await.grid_placed {
            return;
        }

        for oid in existing_buys {
            let _ = self.binance.cancel_order(&sym, Some(&oid), None).await;
        }

        let entry_price = if exec_price > Decimal::ZERO {
            exec_price
        } else {
            match self.get_live_hype_position().await {
                Ok(Some((_, px, _))) if px > Decimal::ZERO => px,
                _ => return,
            }
        };

        let rules = self.get_rules().await;
        let min_val = Decimal::from_f64_retain(cfg.min_order_value)
            .unwrap_or_else(|| Decimal::from_str(MIN_ORDER_VALUE_STR).unwrap());
        let base_ratio = Decimal::from_f64_retain(cfg.base_ratio)
            .unwrap_or_else(|| Decimal::from_str(BASE_RATIO_STR).unwrap());
        let balance = match self.get_wallet_balance().await {
            Ok(b) if b > Decimal::ZERO => b,
            _ => min_val / base_ratio,
        };

        let cycle_id = self.state_mu.read().await.cycle_id;
        let hundred = Decimal::from(100);
        let mut current_px_level = entry_price;
        let mut success_count = 0usize;

        for idx in 0..max_so {
            let pct = Decimal::from_f64_retain(cfg.grid_pcts[idx]).unwrap_or(Decimal::ONE);
            let raw_px = current_px_level * (Decimal::ONE - pct / hundred);
            current_px_level = raw_px;
            let grid_px = format_price(raw_px, rules.tick_size);

            let alloc = Decimal::from_f64_retain(cfg.safety_allocations[idx]).unwrap_or(Decimal::ZERO);
            let order_notional = balance * alloc;
            let qty = Self::compute_qty_with_min(order_notional, grid_px, &rules, min_val);

            let mut placed = false;
            for attempt in 0..3u64 {
                let cid = Self::make_slot_cid(&slot_id, &format!("g{}", idx + 1), cycle_id);
                let res = self
                    .binance
                    .place_limit_order_with_cid(
                        &sym,
                        "BUY",
                        qty,
                        grid_px,
                        "BOTH",
                        "GTC",
                        false,
                        Some(&cid),
                    )
                    .await;
                if res.success {
                    placed = true;
                    break;
                }
                if attempt < 2 {
                    sleep(Duration::from_millis(200 * (1 << attempt))).await;
                }
            }
            if placed {
                success_count += 1;
            }
            sleep(Duration::from_millis(200)).await;
        }

        {
            let mut g = self.state_mu.write().await;
            if success_count == max_so {
                g.grid_placed = true;
                g.state = MartinState::IN_POSITION;
                g.grid_filled_count = 0;
            } else {
                g.grid_placed = false;
            }
        }
        self.persist_state().await;

        if success_count == max_so {
            self.add_alert("INFO", format!("{max_so} 层安全单网格全部放置完成")).await;
        } else {
            self.add_alert(
                "WARN",
                format!("网格放置不完整 ({success_count}/{max_so})，允许下次重试"),
            )
            .await;
        }

        self.safe_update_tp().await;
    }

    pub async fn safe_update_tp(&self) {
        let Ok(_tp_guard) = self.tp_mu.try_lock() else {
            self.tp_dirty.store(true, Ordering::Release);
            return;
        };

        self.tp_dirty.store(false, Ordering::Release);
        self.update_tp().await;

        for _ in 0..3 {
            if !self.tp_dirty.swap(false, Ordering::AcqRel) {
                break;
            }
            self.update_tp().await;
        }
    }

    async fn find_live_tp(&self) -> Option<(String, Decimal, Decimal)> {
        let sym = self.symbol();
        let open_orders = self.binance.query_open_orders(Some(&sym)).await;
        let mut tp_list: Vec<(String, Decimal, Decimal)> = Vec::new();
        for o in open_orders {
            if Self::is_copytrade_order(&o) {
                continue;
            }
            let side = o.get("side").and_then(|v| v.as_str()).unwrap_or("");
            let otype = o.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if side.eq_ignore_ascii_case("SELL") && otype.eq_ignore_ascii_case("LIMIT") {
                if let Some(oid) = Self::extract_order_id(&o) {
                    let qty = Self::parse_dec(o.get("origQty"));
                    let px = Self::parse_dec(o.get("price"));
                    tp_list.push((oid, qty, px));
                }
            }
        }
        if tp_list.is_empty() {
            return None;
        }
        if tp_list.len() > 1 {
            for (extra_id, _, _) in tp_list.iter().skip(1) {
                let _ = self
                    .binance
                    .cancel_order(&sym, Some(extra_id), None)
                    .await;
            }
        }
        Some(tp_list.remove(0))
    }

    async fn update_tp(&self) {
        let cfg = self.slot_config();
        let sym = cfg.symbol.clone();
        let slot_id = cfg.slot_id.clone();
        let live_pos = match self.get_live_hype_position().await {
            Ok(p) => p,
            Err(err) => {
                tracing::error!(error = %err, symbol = %sym, "Martin update_tp failed getting position");
                return;
            }
        };

        let Some((amt, avg_price, _)) = live_pos else {
            {
                let mut g = self.state_mu.write().await;
                g.current_tp_order_id = None;
                g.last_tp_qty = Decimal::ZERO;
                g.last_tp_price = Decimal::ZERO;
            }
            self.persist_state().await;
            return;
        };

        let (is_idle, mut old_tp_id, mut prev_qty, cycle_id) = {
            let g = self.state_mu.read().await;
            (
                g.state == MartinState::IDLE,
                g.current_tp_order_id.clone(),
                g.last_tp_qty,
                g.cycle_id,
            )
        };
        if is_idle {
            return;
        }

        if old_tp_id.is_none() {
            if let Some((live_id, live_qty, live_px)) = self.find_live_tp().await {
                {
                    let mut g = self.state_mu.write().await;
                    g.current_tp_order_id = Some(live_id.clone());
                    g.last_tp_qty = live_qty;
                    g.last_tp_price = live_px;
                }
                old_tp_id = Some(live_id);
                prev_qty = live_qty;
            }
        }

        let rules = self.get_rules().await;
        let new_qty = format_quantity(amt.abs(), rules.step_size).max(rules.min_qty);

        if old_tp_id.is_some() && new_qty == prev_qty {
            return;
        }

        let tp_mult = Decimal::from_f64_retain(cfg.tp_multiplier)
            .unwrap_or_else(|| Decimal::from_str(TP_MULTIPLIER_STR).unwrap());
        let tp_price = format_price(avg_price * tp_mult, rules.tick_size);

        // Anti-chasing guard: skip if tpPrice <= marketPrice so reduceOnly limit SELL won't cross spread immediately
        let Some(market_px) = self.binance.get_symbol_price(&sym).await else {
            return;
        };
        if tp_price <= market_px {
            tracing::warn!(
                symbol = %sym,
                tp_price = %tp_price,
                market_px = %market_px,
                "Martin TP price <= market price, skipping update to avoid taker chase"
            );
            return;
        }

        if let Some(ref oid) = old_tp_id {
            let mod_res = self
                .binance
                .modify_limit_order(&sym, oid, "SELL", new_qty, tp_price)
                .await;
            if mod_res.success {
                let new_oid = Self::extract_order_id(&mod_res.data).unwrap_or_else(|| oid.clone());
                let idle_now = {
                    let mut g = self.state_mu.write().await;
                    if g.state == MartinState::IDLE {
                        true
                    } else {
                        g.current_tp_order_id = Some(new_oid.clone());
                        g.last_tp_qty = new_qty;
                        g.last_tp_price = tp_price;
                        false
                    }
                };
                if idle_now {
                    let _ = self
                        .binance
                        .cancel_order(&sym, Some(&new_oid), None)
                        .await;
                } else {
                    self.persist_state().await;
                    self.add_alert(
                        "INFO",
                        format!("止盈单已原子更新: {new_qty} @ {tp_price} (均价 {avg_price})"),
                    )
                    .await;
                }
                return;
            }

            if let Some((live_id, live_qty, live_px)) = self.find_live_tp().await {
                if &live_id != oid {
                    let idle_now = {
                        let mut g = self.state_mu.write().await;
                        if g.state == MartinState::IDLE {
                            true
                        } else {
                            g.current_tp_order_id = Some(live_id.clone());
                            g.last_tp_qty = live_qty;
                            g.last_tp_price = live_px;
                            false
                        }
                    };
                    if idle_now {
                        let _ = self
                            .binance
                            .cancel_order(&sym, Some(&live_id), None)
                            .await;
                    } else {
                        self.persist_state().await;
                    }
                    return;
                }
                let _ = self.binance.cancel_order(&sym, Some(oid), None).await;
            }
        }

        let cid = Self::make_slot_cid(&slot_id, "tp", cycle_id);
        let mut res = self
            .binance
            .place_limit_order_with_cid(
                &sym,
                "SELL",
                new_qty,
                tp_price,
                "BOTH",
                "GTC",
                true,
                Some(&cid),
            )
            .await;
        if !res.success {
            sleep(Duration::from_millis(500)).await;
            let retry_cid = Self::make_slot_cid(&slot_id, "tp2", cycle_id);
            res = self
                .binance
                .place_limit_order_with_cid(
                    &sym,
                    "SELL",
                    new_qty,
                    tp_price,
                    "BOTH",
                    "GTC",
                    true,
                    Some(&retry_cid),
                )
                .await;
            if !res.success {
                let err_msg = res.error.unwrap_or_else(|| "TP placement failed".to_string());
                self.add_alert("ERROR", format!("止盈挂单失败: {err_msg}")).await;
                return;
            }
        }

        if let Some(new_oid) = Self::extract_order_id(&res.data) {
            let idle_now = {
                let mut g = self.state_mu.write().await;
                if g.state == MartinState::IDLE {
                    true
                } else {
                    g.current_tp_order_id = Some(new_oid.clone());
                    g.last_tp_qty = new_qty;
                    g.last_tp_price = tp_price;
                    false
                }
            };
            if idle_now {
                let _ = self
                    .binance
                    .cancel_order(&sym, Some(&new_oid), None)
                    .await;
            } else {
                self.persist_state().await;
                self.add_alert(
                    "INFO",
                    format!("已挂出全额止盈单: {new_qty} @ {tp_price} (均价 {avg_price})"),
                )
                .await;
            }
        }
    }

    pub async fn wait_position_zero_then_reset(&self, cycle_id: u64) {
        for _ in 0..15 {
            if let Ok(None) = self.get_live_hype_position().await {
                self.clean_cycle_and_reset_to_idle(cycle_id).await;
                return;
            }
            sleep(Duration::from_secs(2)).await;
        }
        if self.state_mu.read().await.state == MartinState::IN_POSITION {
            self.safe_update_tp().await;
        }
    }

    pub async fn clean_cycle_and_reset_to_idle(&self, cycle_id: u64) {
        let cancelled = self.cancel_martin_open_orders().await;
        let reset = {
            let mut g = self.state_mu.write().await;
            if g.state == MartinState::IDLE || g.cycle_id != cycle_id {
                false
            } else {
                g.state = MartinState::IDLE;
                g.entry_gen = g.entry_gen.saturating_add(1);
                g.base_order_id = None;
                g.current_tp_order_id = None;
                g.grid_placed = false;
                g.grid_filled_count = 0;
                g.last_tp_qty = Decimal::ZERO;
                g.last_tp_price = Decimal::ZERO;
                g.last_tp_fill = Some(Utc::now());
                g.initial_entry_price = Decimal::ZERO;
                g.cached_position = None;
                g.cached_orders.clear();
                true
            }
        };
        if reset {
            self.persist_state().await;
            self.sync_fills_from_exchange().await;
            self.add_alert(
                "INFO",
                format!("本轮周期结束 (#{cycle_id})，清理 {cancelled} 笔剩余挂单并进入 30s 冷却"),
            )
            .await;
        }
    }

    pub async fn pause(&self) {
        {
            let mut g = self.state_mu.write().await;
            g.paused = true;
        }
        self.persist_state().await;
        self.add_alert("WARN", "马丁策略已暂停 — 不再开新仓，持仓与挂单保留").await;
    }

    pub async fn resume(&self) {
        {
            let mut g = self.state_mu.write().await;
            g.paused = false;
        }
        self.persist_state().await;
        self.add_alert("INFO", "马丁策略已恢复运行").await;
    }

    pub async fn emergency_close(&self, actor: &str) -> Result<Value, String> {
        let cfg = self.slot_config();
        let sym = cfg.symbol;
        let slot_id = cfg.slot_id;
        {
            let mut g = self.state_mu.write().await;
            g.paused = true;
            g.state = MartinState::CLOSING;
            g.entry_gen = g.entry_gen.saturating_add(1);
        }
        self.persist_state().await;

        let cancelled = self.cancel_martin_open_orders().await;
        let live_pos = self.get_live_hype_position().await?;
        let mut closed_qty = Decimal::ZERO;
        let mut close_px = Decimal::ZERO;

        if let Some((amt, _, _)) = live_pos {
            let rules = self.get_rules().await;
            let qty = format_quantity(amt.abs(), rules.step_size).max(amt.abs());
            let side = if amt > Decimal::ZERO { "SELL" } else { "BUY" };
            let cid = Self::make_slot_cid(&slot_id, "emg", self.state_mu.read().await.cycle_id);
            let res = self
                .binance
                .place_market_order_with_cid(
                    &sym,
                    side,
                    qty,
                    "BOTH",
                    true,
                    Some(&cid),
                )
                .await;
            if !res.success {
                let err_msg = res.error.unwrap_or_else(|| "Emergency close order failed".to_string());
                self.add_alert("ERROR", format!("紧急全平失败: {err_msg}")).await;
                return Err(err_msg);
            }
            closed_qty = qty;
            close_px = Self::parse_dec(res.data.get("avgPrice"));
        }

        {
            let mut g = self.state_mu.write().await;
            g.state = MartinState::IDLE;
            g.base_order_id = None;
            g.current_tp_order_id = None;
            g.grid_placed = false;
            g.grid_filled_count = 0;
            g.last_tp_qty = Decimal::ZERO;
            g.last_tp_price = Decimal::ZERO;
            g.last_tp_fill = Some(Utc::now());
            g.initial_entry_price = Decimal::ZERO;
            g.cached_position = None;
            g.cached_orders.clear();
        }
        self.persist_state().await;

        let summary = format!(
            "操作人 {actor} 执行紧急平仓撤单：撤单 {cancelled} 笔，市价平仓 {closed_qty} {sym}"
        );
        self.add_alert("WARN", summary.clone()).await;
        let tg = format!(
            "🚨 <b>【马丁策略 - 紧急平仓撤单】</b>\n👤 操作人: <b>{actor}</b>\n🪙 标的: <code>{sym}</code>\n🧹 撤销挂单: <b>{cancelled} 笔</b>\n📊 平仓数量: <code>{closed_qty}</code>\n⏸ 已自动暂停新开仓。\n⏱ 时间: {} (GMT+8)",
            format_gmt8_now()
        );
        self.notifier.send_html_message(&tg).await;

        Ok(serde_json::json!({
            "slot_id": slot_id,
            "symbol": sym,
            "cancelled_orders": cancelled,
            "closed_qty": closed_qty.to_string(),
            "close_price": close_px.to_string(),
            "paused": true,
        }))
    }

    pub async fn graceful_shutdown(&self) {
        if !self.binance.has_credentials() {
            return;
        }
        match self.get_live_hype_position().await {
            Ok(None) => {
                let cancelled = self.cancel_martin_open_orders().await;
                tracing::info!(cancelled, "Martin shutdown: position zero, cancelled lingering martin orders");
            }
            Ok(Some((amt, _, _))) => {
                tracing::info!(
                    position_amt = %amt,
                    "Martin shutdown: open position detected, preserving all positions and orders"
                );
            }
            Err(err) => {
                tracing::warn!(error = %err, "Martin shutdown: position check failed, preserving all orders");
            }
        }
    }

    pub async fn refresh_cache(&self) {
        if !self.binance.has_credentials() {
            return;
        }
        let sym = self.symbol();
        let (bal_res, pos_res, orders, mark_opt) = tokio::join!(
            self.get_wallet_balance(),
            self.binance.get_position_risk(Some(&sym)),
            self.binance.query_open_orders(Some(&sym)),
            self.binance.get_mark_price(&sym),
        );
        self.apply_cache_snapshot(bal_res, pos_res, orders, mark_opt).await;
    }

    async fn apply_cache_snapshot(
        &self,
        bal_res: Result<Decimal, String>,
        pos_res: Result<Vec<Value>, String>,
        orders: Vec<Value>,
        mark_opt: Option<Decimal>,
    ) {
        let sym_target = self.symbol();
        let pos_opt = pos_res.ok().and_then(|list| {
            list.into_iter().find(|p| {
                p.get("symbol")
                    .and_then(|v| v.as_str())
                    .map(|s| s.eq_ignore_ascii_case(&sym_target))
                    .unwrap_or(false)
            })
        });

        let mut g = self.state_mu.write().await;
        if let Ok(b) = bal_res {
            g.cached_balance = b;
        }
        g.cached_position = pos_opt;
        g.cached_orders = orders
            .into_iter()
            .filter(|o| !Self::is_copytrade_order(o))
            .collect();
        if let Some(mp) = mark_opt {
            if mp > Decimal::ZERO {
                g.cached_mark_price = mp;
            }
        }
    }

    async fn monitor_and_refresh_tick(&self) {
        if !self.binance.has_credentials() {
            return;
        }
        let sym_target = self.symbol();
        let max_so = self.slot_config().max_safety_orders();
        let (bal_res, pos_res, orders, mark_opt) = tokio::join!(
            self.get_wallet_balance(),
            self.binance.get_position_risk(Some(&sym_target)),
            self.binance.query_open_orders(Some(&sym_target)),
            self.binance.get_mark_price(&sym_target),
        );

        let pos_ok = pos_res.is_ok();
        let parsed_pos = pos_res.as_ref().ok().and_then(|list| {
            list.iter().find_map(|p| {
                let sym = p.get("symbol").and_then(|v| v.as_str()).unwrap_or("");
                if !sym.eq_ignore_ascii_case(&sym_target) {
                    return None;
                }
                let amt = Self::parse_dec(p.get("positionAmt"));
                if amt == Decimal::ZERO {
                    return None;
                }
                let entry_px = Self::parse_dec(p.get("entryPrice"));
                let mark_px = Self::parse_dec(p.get("markPrice"));
                Some((amt, entry_px, mark_px))
            })
        });

        self.apply_cache_snapshot(bal_res, pos_res, orders.clone(), mark_opt)
            .await;

        if !pos_ok {
            return;
        }

        let (state, cycle_id, grid_placed, tp_order_id) = {
            let g = self.state_mu.read().await;
            (
                g.state,
                g.cycle_id,
                g.grid_placed,
                g.current_tp_order_id.clone(),
            )
        };
        if state != MartinState::IN_POSITION {
            return;
        }

        let Some((amt, _, _)) = parsed_pos else {
            self.clean_cycle_and_reset_to_idle(cycle_id).await;
            return;
        };

        let rules = self.get_rules().await;
        let half_step = rules.step_size / Decimal::from(2);

        let mut sell_tps: Vec<(String, Decimal)> = Vec::new();
        let mut buy_count = 0usize;
        for o in &orders {
            if Self::is_copytrade_order(o) {
                continue;
            }
            let side = o.get("side").and_then(|v| v.as_str()).unwrap_or("");
            let otype = o.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if side.eq_ignore_ascii_case("SELL") && otype.eq_ignore_ascii_case("LIMIT") {
                if let Some(oid) = Self::extract_order_id(o) {
                    sell_tps.push((oid, Self::parse_dec(o.get("origQty"))));
                }
            } else if side.eq_ignore_ascii_case("BUY") {
                buy_count += 1;
            }
        }

        // Sync grid_filled_count if WS missed a safety fill (only when exchange returned orders)
        if grid_placed && !orders.is_empty() {
            let inferred_filled = max_so.saturating_sub(buy_count);
            let mut g = self.state_mu.write().await;
            if inferred_filled > g.grid_filled_count {
                g.grid_filled_count = inferred_filled;
            }
        }

        let need_tp_repair = if sell_tps.len() != 1 {
            true
        } else {
            let (ref oid, tp_qty) = sell_tps[0];
            tp_order_id.as_deref() != Some(oid.as_str())
                || (tp_qty - amt.abs()).abs() > half_step
        };

        if need_tp_repair {
            self.safe_update_tp().await;
        }
    }

    pub async fn get_klines(&self, interval_str: &str, limit: usize) -> Result<Vec<Value>, String> {
        let sym = self.symbol();
        let raw = self
            .binance
            .get_klines(&sym, interval_str, limit)
            .await?;
        let mut out = Vec::with_capacity(raw.len());
        for bar in raw {
            let Some(arr) = bar.as_array() else {
                continue;
            };
            if arr.len() < 6 {
                continue;
            }
            let open_ms = arr[0].as_i64().unwrap_or(0);
            let open = Self::dec_to_f64(Self::parse_dec(arr.get(1)));
            let high = Self::dec_to_f64(Self::parse_dec(arr.get(2)));
            let low = Self::dec_to_f64(Self::parse_dec(arr.get(3)));
            let close = Self::dec_to_f64(Self::parse_dec(arr.get(4)));
            let volume = Self::dec_to_f64(Self::parse_dec(arr.get(5)));
            out.push(serde_json::json!({
                "time": open_ms / 1000,
                "open": open,
                "high": high,
                "low": low,
                "close": close,
                "volume": volume,
            }));
        }
        Ok(out)
    }

    pub async fn snapshot(&self) -> MartinDashboardState {
        let g = self.state_mu.read().await;

        let balance = Self::dec_to_f64(g.cached_balance);
        let mut equity = balance;
        let mut mark_px = Self::dec_to_f64(g.cached_mark_price);

        let pos_info = if let Some(ref p) = g.cached_position {
            let amt = Self::parse_dec(p.get("positionAmt"));
            if amt.abs() > Decimal::ZERO {
                let entry_px = Self::dec_to_f64(Self::parse_dec(p.get("entryPrice")));
                let upnl = Self::dec_to_f64(Self::parse_dec(p.get("unRealizedProfit")));
                let lev = p
                    .get("leverage")
                    .and_then(|v| {
                        v.as_str()
                            .and_then(|s| s.parse::<i64>().ok())
                            .or_else(|| v.as_i64())
                    })
                    .unwrap_or(20);
                let live_mark = Self::dec_to_f64(Self::parse_dec(p.get("markPrice")));
                if live_mark > 0.0 {
                    mark_px = live_mark;
                }
                let init_px = if g.initial_entry_price > Decimal::ZERO {
                    Self::dec_to_f64(g.initial_entry_price)
                } else {
                    entry_px
                };
                let upct = if entry_px > 0.0 && mark_px > 0.0 {
                    (mark_px - entry_px) / entry_px * 100.0
                } else {
                    0.0
                };
                equity = balance + upnl;
                MartinPositionInfo {
                    has_position: true,
                    side: "LONG".to_string(),
                    size: Self::dec_to_f64(amt.abs()),
                    entry_price: entry_px,
                    initial_entry_price: init_px,
                    mark_price: mark_px,
                    leverage: lev,
                    unrealized_pnl: upnl,
                    unrealized_pct: upct,
                }
            } else {
                MartinPositionInfo {
                    has_position: false,
                    side: String::new(),
                    size: 0.0,
                    entry_price: 0.0,
                    initial_entry_price: 0.0,
                    mark_price: mark_px,
                    leverage: 0,
                    unrealized_pnl: 0.0,
                    unrealized_pct: 0.0,
                }
            }
        } else {
            MartinPositionInfo {
                has_position: false,
                side: String::new(),
                size: 0.0,
                entry_price: 0.0,
                initial_entry_price: 0.0,
                mark_price: mark_px,
                leverage: 0,
                unrealized_pnl: 0.0,
                unrealized_pct: 0.0,
            }
        };

        let mut open_orders = Vec::new();
        let mut tp_order = None;
        let mut pending_buys = 0usize;

        for o in &g.cached_orders {
            let oid = Self::extract_order_id(o).unwrap_or_default();
            let cid = o
                .get("clientOrderId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let side = o
                .get("side")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_uppercase();
            let otype = o
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("LIMIT")
                .to_uppercase();
            let price = Self::dec_to_f64(Self::parse_dec(o.get("price")));
            let quantity = Self::dec_to_f64(Self::parse_dec(o.get("origQty")));
            let status = o
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("NEW")
                .to_string();
            let reduce_only = o
                .get("reduceOnly")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            let info = MartinOrderInfo {
                order_id: oid.clone(),
                client_order_id: cid,
                side: side.clone(),
                order_type: otype,
                price,
                quantity,
                status,
                reduce_only,
            };

            if g.current_tp_order_id.as_deref() == Some(oid.as_str()) && !oid.is_empty() {
                tp_order = Some(info);
            } else {
                if side == "BUY" && g.grid_placed {
                    pending_buys += 1;
                }
                open_orders.push(info);
            }
        }

        let cfg = self.slot_config();
        let max_so = cfg.max_safety_orders();
        let (filled_levels, placed_levels) = if pos_info.has_position {
            let filled = g.grid_filled_count.min(max_so);
            let placed = if g.grid_placed {
                (filled + pending_buys).min(max_so)
            } else {
                0
            };
            (filled, placed)
        } else {
            (0, 0)
        };

        MartinDashboardState {
            slot_id: cfg.slot_id.clone(),
            running: !g.paused,
            paused: g.paused,
            state: g.state.as_str().to_string(),
            state_label: g.state.label().to_string(),
            symbol: cfg.symbol.clone(),
            cycle_id: g.cycle_id,
            balance,
            equity,
            position: pos_info,
            open_orders,
            tp_order,
            grid: MartinGridInfo {
                placed: g.grid_placed,
                max_levels: max_so,
                filled_levels,
                placed_levels,
            },
            fills: g.fills.iter().cloned().collect(),
            alerts: g.alerts.iter().cloned().collect(),
            config: cfg,
            updated_at: Utc::now().timestamp(),
        }
    }

    pub fn spawn_background(
        self: &Arc<Self>,
        cancel: CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        let svc = Arc::clone(self);
        tokio::spawn(async move {
            if cancel.is_cancelled() {
                return;
            }
            let (dummy_tx, dummy_rx) = tokio::sync::watch::channel(0u64);
            let ws_reload_rx = svc
                .config
                .as_ref()
                .map(|c| c.subscribe())
                .unwrap_or_else(|| dummy_rx.clone());
            let mut loop_reload_rx = svc
                .config
                .as_ref()
                .map(|c| c.subscribe())
                .unwrap_or(dummy_rx);
            let _keep_dummy = dummy_tx;

            let binance_fingerprint = |store: &Option<Arc<crate::config_store::ConfigStore>>| {
                store.as_ref().map(|c| {
                    let s = c.snapshot();
                    (
                        s.binance_api_key.clone(),
                        s.binance_secret_key.clone(),
                        s.binance_futures_base_url.clone(),
                    )
                })
            };

            // Gate initial sync on BootMode::Ready so SetupRequired never spams Binance/alerts
            while svc
                .config
                .as_ref()
                .map(|c| c.boot_mode() == crate::config_store::BootMode::SetupRequired)
                .unwrap_or(false)
            {
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    res = loop_reload_rx.changed() => {
                        if res.is_err() {
                            return;
                        }
                    }
                }
            }

            let mut last_binance_fp = binance_fingerprint(&svc.config);
            svc.init_and_sync_state().await;
            svc.refresh_cache().await;
            svc.sync_fills_from_exchange().await;

            let (tx, mut rx) = mpsc::channel::<UserOrderUpdate>(128);
            let sym_stream = svc.symbol();
            let ws_or_fanout_handle = if let Some(hub) = svc.user_stream.clone() {
                let mut hub_rx = hub.subscribe();
                let cancel_fan = cancel.clone();
                let tx_fan = tx.clone();
                let sym_filter = sym_stream.clone();
                tokio::spawn(async move {
                    loop {
                        tokio::select! {
                            _ = cancel_fan.cancelled() => break,
                            res = hub_rx.recv() => {
                                match res {
                                    Ok(upd) => {
                                        if upd.symbol.eq_ignore_ascii_case(&sym_filter) {
                                            let _ = tx_fan.send(upd).await;
                                        }
                                    }
                                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                                }
                            }
                        }
                    }
                })
            } else {
                spawn_binance_user_stream_with_reload(
                    svc.binance.clone(),
                    svc.config.clone(),
                    sym_stream.clone(),
                    tx.clone(),
                    cancel.clone(),
                    ws_reload_rx,
                )
            };

            let svc_ws = Arc::clone(&svc);
            let cancel_ws = cancel.clone();
            let order_update_handle = tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = cancel_ws.cancelled() => break,
                        opt = rx.recv() => {
                            let Some(upd) = opt else { break; };
                            svc_ws.handle_order_update(upd).await;
                        }
                    }
                }
            });

            let mut price_tick = interval(Duration::from_secs(10));
            price_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            price_tick.tick().await;

            let mut monitor_tick = interval(Duration::from_secs(5));
            monitor_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            monitor_tick.tick().await;
            let mut monitor_count: u64 = 0;

            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    res = loop_reload_rx.changed() => {
                        if res.is_ok() {
                            let next_fp = binance_fingerprint(&svc.config);
                            if next_fp != last_binance_fp {
                                last_binance_fp = next_fp;
                                tracing::info!("MartinStrategyService reloading state after Binance config change");
                                svc.state_mu.write().await.rules = None;
                                svc.init_and_sync_state().await;
                                svc.refresh_cache().await;
                                svc.sync_fills_from_exchange().await;
                            }
                        }
                    }
                    _ = price_tick.tick() => {
                        if svc.binance.has_credentials() {
                            let sym_now = svc.symbol();
                            if let Some(px) = svc.binance.get_symbol_price(&sym_now).await {
                                svc.handle_tick(px).await;
                            }
                        }
                    }
                    _ = monitor_tick.tick() => {
                        monitor_count = monitor_count.wrapping_add(1);
                        svc.monitor_and_refresh_tick().await;
                        if monitor_count.is_multiple_of(6) {
                            svc.sync_fills_from_exchange().await;
                        }
                    }
                }
            }

            drop(tx);
            let ws_abort = ws_or_fanout_handle.abort_handle();
            let order_abort = order_update_handle.abort_handle();
            if tokio::time::timeout(Duration::from_secs(2), async {
                let _ = tokio::join!(ws_or_fanout_handle, order_update_handle);
            })
            .await
            .is_err()
            {
                if !ws_abort.is_finished() {
                    ws_abort.abort();
                }
                if !order_abort.is_finished() {
                    order_abort.abort();
                }
            }
        })
    }
}

impl StrategyPositionProvider for MartinStrategyService {
    fn strategy_id(&self) -> &'static str {
        "martin"
    }

    fn active_positions(&self) -> futures::future::BoxFuture<'_, Vec<ActiveStrategyPosition>> {
        Box::pin(async move {
            let g = self.state_mu.read().await;
            let has_pos = g
                .cached_position
                .as_ref()
                .map(|p| Self::parse_dec(p.get("positionAmt")).abs() > Decimal::ZERO)
                .unwrap_or(false);
            let active = has_pos || g.grid_placed || g.state != MartinState::IDLE;
            vec![ActiveStrategyPosition {
                strategy_id: format!("martin:{}", self.slot_id()),
                symbol: self.symbol(),
                side: "long".to_string(),
                has_active_position: active,
                reserved: true,
            }]
        })
    }
}

