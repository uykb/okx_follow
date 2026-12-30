use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize)]
pub struct ResponseEnvelope<T: Serialize> {
    pub code: i32,
    pub msg: String,
    pub data: T,
}

impl<T: Serialize> ResponseEnvelope<T> {
    pub fn ok(data: T) -> Self {
        Self {
            code: 0,
            msg: "success".to_string(),
            data,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PageResult<T: Serialize> {
    pub total: i64,
    pub page: i64,
    pub page_size: i64,
    pub items: Vec<T>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitoredTrader {
    pub id: i64,
    #[serde(default)]
    pub slot_no: Option<i64>,
    pub user_id: String,
    pub exchange: String,
    pub unique_code: String,
    pub nick_name: String,
    pub is_active: bool,
    pub poll_interval: i64,
    pub last_polled_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub is_deleted: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct TraderListItemDTO {
    pub id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot_no: Option<i64>,
    pub exchange: String,
    pub unique_code: String,
    pub nick_name: String,
    pub is_active: bool,
    pub poll_interval: i64,
    pub last_polled_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub active_position_count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poll_tier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_poll_interval: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_mode: Option<String>,
    pub is_copy_target: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_rule: Option<crate::services::rules::TraderCopyRule>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detected_equity_usd: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TraderCreateDTO {
    #[serde(default = "default_exchange")]
    pub exchange: String,
    pub unique_code: String,
    #[serde(default)]
    pub nick_name: Option<String>,
    pub poll_interval: Option<i64>,
}

fn default_exchange() -> String {
    "okx".to_string()
}

#[derive(Debug, Clone, Deserialize)]
pub struct TraderUpdateDTO {
    pub nick_name: Option<String>,
    pub is_active: Option<bool>,
    pub poll_interval: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraderPosition {
    pub id: i64,
    pub trader_id: i64,
    pub sub_pos_id: String,
    pub inst_id: String,
    pub pos_side: String,
    pub open_avg_px: Decimal,
    pub open_time: i64,
    pub sub_pos_status: String,
    pub margin_mode: String,
    pub leverage: Decimal,
    pub raw_data: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TraderPositionsResponseDTO {
    pub trader_id: i64,
    pub positions: Vec<TraderPosition>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SyncResultDTO {
    pub synced: bool,
    pub changes_detected: usize,
    pub notified: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PositionEvent {
    pub id: i64,
    pub dedup_id: String,
    pub trader_id: i64,
    pub sub_pos_id: String,
    pub event_type: String,
    pub inst_id: String,
    pub pos_side: String,
    pub trigger_price: Decimal,
    pub current_price: Option<Decimal>,
    pub pos_size: Option<Decimal>,
    pub raw_data: Option<Value>,
    pub notify_status: String,
    pub notify_error: Option<String>,
    pub sent_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CopyTradePosition {
    pub id: i64,
    pub trader_id: i64,
    pub sub_pos_id: String,
    pub inst_id: String,
    pub binance_symbol: String,
    pub side: String,
    pub binance_qty: Decimal,
    pub open_price: Decimal,
    pub close_price: Option<Decimal>,
    pub leverage: i64,
    pub notional_usd: Decimal,
    pub status: String,
    pub realized_pnl: Option<Decimal>,
    pub closed_at: Option<DateTime<Utc>>,
    pub pending_qty: Option<Decimal>,
    pub pending_price: Option<Decimal>,
    pub pending_order_id: Option<String>,
    pub pending_status: Option<String>,
    pub pending_expire_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub is_reversed: bool,
    #[serde(default)]
    pub tp_pct: Option<Decimal>,
    #[serde(default)]
    pub sl_pct: Option<Decimal>,
    #[serde(default)]
    pub tp_price: Option<Decimal>,
    #[serde(default)]
    pub sl_price: Option<Decimal>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

fn default_pending_user_id() -> String {
    "default".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CopyTradePendingOrder {
    pub id: i64,
    #[serde(default = "default_pending_user_id")]
    pub user_id: String,
    pub trader_id: i64,
    pub sub_pos_id: String,
    pub inst_id: String,
    pub binance_symbol: String,
    pub side: String,
    pub pos_side: String,
    pub trigger_price: Decimal,
    pub limit_price: Decimal,
    pub total_target_qty: Decimal,
    pub filled_market_qty: Decimal,
    pub pending_qty: Decimal,
    pub filled_limit_qty: Decimal,
    pub limit_avg_price: Option<Decimal>,
    pub binance_order_id: Option<String>,
    pub client_order_id: Option<String>,
    pub time_in_force: String,
    pub status: String,
    pub error_message: Option<String>,
    pub expire_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CopyTradeOrder {
    pub id: i64,
    pub trader_id: i64,
    pub sub_pos_id: String,
    pub action: String,
    pub binance_symbol: String,
    pub binance_order_id: Option<String>,
    pub client_order_id: Option<String>,
    pub side: String,
    pub quantity: Decimal,
    pub price: Option<Decimal>,
    pub notional_usd: Option<Decimal>,
    pub status: String,
    pub error_message: Option<String>,
    pub raw_response: Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StandardPositionDTO {
    pub sub_pos_id: String,
    pub inst_id: String,
    pub pos_side: String,
    pub open_avg_px: Decimal,
    pub open_time: i64,
    pub sub_pos_status: String,
    pub margin_mode: String,
    pub leverage: Decimal,
    pub mark_px: Option<Decimal>,
    pub unrealized_pnl: Option<Decimal>,
    pub pos_size: Option<Decimal>,
    pub raw_data: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraderProfileDTO {
    pub unique_code: String,
    pub nick_name: String,
    pub is_valid: bool,
    pub avatar_url: Option<String>,
}
