use std::{
    collections::{HashMap, HashSet},
    str::FromStr,
    sync::Arc,
    time::{Duration, Instant},
};

use chrono::Utc;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{Row, SqlitePool};
use tokio::sync::Mutex;

use crate::{
    error::AppError,
    models::{StandardPositionDTO, TraderProfileDTO},
    plugins::PluginRegistry,
};

pub const DEFAULT_BINANCE_LEAD_BASE_URL: &str = "https://www.binance.com";
pub const PLUGIN_BINANCE_LEAD: &str = "source.binance_lead";
const MAX_SEEN_FINGERPRINTS: usize = 500;
const COLD_START_LOOKBACK_MS: i64 = 7 * 24 * 3600 * 1000;
const INCREMENTAL_OVERLAP_MS: i64 = 60 * 1000;
const DETAIL_REFRESH_INTERVAL_SECS: u64 = 300;
const POSITION_HISTORY_SAFETY_INTERVAL_SECS: u64 = 300;
const ORDER_END_CLOCK_SKEW_MS: i64 = 60 * 1000;

fn parse_dec(v: Option<&Value>) -> Decimal {
    parse_opt_dec(v).unwrap_or(Decimal::ZERO)
}

fn parse_opt_dec(v: Option<&Value>) -> Option<Decimal> {
    v.and_then(|x| {
        if let Some(s) = x.as_str() {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Decimal::from_str(trimmed).ok()
            }
        } else if let Some(n) = x.as_i64() {
            Some(Decimal::from(n))
        } else if let Some(u) = x.as_u64() {
            Some(Decimal::from(u))
        } else if x.is_number() {
            Decimal::from_str(&x.to_string()).ok()
        } else {
            None
        }
    })
}

fn parse_i64(v: Option<&Value>) -> i64 {
    v.and_then(|x| {
        x.as_i64()
            .or_else(|| x.as_u64().map(|u| u as i64))
            .or_else(|| x.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
    })
    .unwrap_or(0)
}

pub fn extract_portfolio_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() >= 10 && trimmed.chars().all(|c| c.is_ascii_digit()) {
        return Some(trimmed.to_string());
    }
    for marker in ["/lead-details/", "portfolioId="] {
        if let Some(idx) = trimmed.find(marker) {
            let tail = &trimmed[idx + marker.len()..];
            let digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
            if digits.len() >= 10 {
                return Some(digits);
            }
        }
    }
    None
}

pub fn parse_lead_positions(data: &Value, ref_time_ms: i64) -> Vec<StandardPositionDTO> {
    let Some(items) = data.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let symbol = item
            .get("symbol")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_uppercase())
            .unwrap_or_default();
        if symbol.is_empty() {
            continue;
        }
        let amount = parse_dec(item.get("positionAmount"));
        if amount == Decimal::ZERO {
            continue;
        }
        let abs_qty = amount.abs();
        let raw_side = item
            .get("positionSide")
            .and_then(|v| v.as_str())
            .unwrap_or("BOTH")
            .trim()
            .to_uppercase();
        let pos_side = match raw_side.as_str() {
            "LONG" => "long",
            "SHORT" => "short",
            _ => {
                if amount > Decimal::ZERO {
                    "long"
                } else {
                    "short"
                }
            }
        };
        let entry_px = parse_dec(item.get("entryPrice"));
        let leverage = parse_dec(item.get("leverage"));
        let lev = if leverage > Decimal::ZERO {
            leverage
        } else {
            Decimal::ONE
        };
        let isolated = item
            .get("isolated")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let margin_mode = if isolated { "isolated" } else { "cross" };
        let open_time = {
            let u = parse_i64(item.get("updateTime"));
            if u > 0 { u } else { ref_time_ms }
        };

        out.push(StandardPositionDTO {
            sub_pos_id: format!("bn_{symbol}_{pos_side}"),
            inst_id: symbol.clone(),
            pos_side: pos_side.to_string(),
            open_avg_px: entry_px,
            open_time,
            sub_pos_status: "open".to_string(),
            margin_mode: margin_mode.to_string(),
            leverage: lev,
            mark_px: None,
            unrealized_pnl: None,
            pos_size: Some(abs_qty),
            // Exclude volatile markPrice/unrealizedProfit so SQLite isn't churned every tick
            raw_data: json!({
                "pos": abs_qty.normalize().to_string(),
                "uTime": open_time.to_string(),
                "source": "binance_lead",
                "mode": "positions",
                "symbol": symbol,
                "positionSide": raw_side,
                "entryPrice": entry_px.normalize().to_string(),
                "leverage": lev.normalize().to_string(),
            }),
        });
    }
    out
}

fn default_leverage_one() -> Decimal {
    Decimal::ONE
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ShadowPosition {
    pub symbol: String,
    pub pos_side: String,
    pub qty: Decimal,
    pub avg_price: Decimal,
    #[serde(default = "default_leverage_one")]
    pub leverage: Decimal,
    #[serde(default)]
    pub last_fill_price: Option<Decimal>,
    pub open_time: i64,
    pub last_update_time: i64,
}

#[derive(Clone, Debug)]
pub struct BinanceLeadFetchResult {
    pub positions: Vec<StandardPositionDTO>,
    pub recalibrated: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ShadowLedgerState {
    pub position_show: bool,
    pub initialized: bool,
    pub last_order_time: i64,
    pub seen_fingerprints: Vec<String>,
    pub positions: HashMap<String, ShadowPosition>,
    pub drift_flag: bool,
    pub drift_reason: Option<String>,
}

pub fn is_legacy_v1_shadow_ledger(state: &ShadowLedgerState) -> bool {
    state.initialized
        && !state.position_show
        && (!state.seen_fingerprints.is_empty() || !state.positions.is_empty())
        && !state.seen_fingerprints.iter().any(|f| f.starts_with("v2|"))
}

#[derive(Clone, Debug)]
pub struct LeadOrderItem {
    pub symbol: String,
    pub side: String,
    pub position_side: String,
    pub executed_qty: Decimal,
    pub avg_price: Decimal,
    pub total_pnl: Decimal,
    pub order_time: i64,
    pub order_update_time: i64,
}

impl LeadOrderItem {
    pub fn fingerprint(&self) -> String {
        format!(
            "v2|{}|{}|{}|{}|{}|{}",
            self.symbol,
            self.side,
            self.position_side,
            self.order_time,
            self.executed_qty.round_dp(8).normalize(),
            self.avg_price.round_dp(6).normalize()
        )
    }
}

#[derive(Clone, Debug, Default)]
pub struct LeadClosedPositionItem {
    pub symbol: String,
    pub pos_side: String,
    pub opened_ms: i64,
    pub closed_ms: i64,
    pub avg_cost: Decimal,
    pub avg_close_price: Decimal,
    pub closing_pnl: Option<Decimal>,
    pub closed_volume: Decimal,
    pub roi: Option<Decimal>,
    pub leverage: Decimal,
}

pub fn parse_order_history(data: &Value) -> Vec<LeadOrderItem> {
    let Some(list) = data.get("list").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(list.len());
    for item in list {
        let symbol = item
            .get("symbol")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_uppercase())
            .unwrap_or_default();
        if symbol.is_empty() {
            continue;
        }
        let executed_qty = parse_dec(item.get("executedQty"));
        if executed_qty <= Decimal::ZERO {
            continue;
        }
        let side = item
            .get("side")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_uppercase();
        if side != "BUY" && side != "SELL" {
            continue;
        }
        let position_side = item
            .get("positionSide")
            .and_then(|v| v.as_str())
            .unwrap_or("BOTH")
            .trim()
            .to_uppercase();
        let order_time = parse_i64(item.get("orderTime"));
        let order_update_time = parse_i64(item.get("orderUpdateTime")).max(order_time);
        out.push(LeadOrderItem {
            symbol,
            side,
            position_side,
            executed_qty,
            avg_price: parse_dec(item.get("avgPrice")),
            total_pnl: parse_dec(item.get("totalPnl")),
            order_time,
            order_update_time,
        });
    }
    out
}

pub fn parse_position_history(data: &Value) -> Vec<LeadClosedPositionItem> {
    let Some(list) = data.get("list").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(list.len());
    for item in list {
        let symbol = item
            .get("symbol")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_uppercase())
            .unwrap_or_default();
        if symbol.is_empty() {
            continue;
        }
        let closed_ms = parse_i64(item.get("closed"));
        if closed_ms <= 0 {
            continue;
        }
        let raw_side = item
            .get("side")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let pos_side = if raw_side.contains("short") {
            "short"
        } else if raw_side.contains("long") {
            "long"
        } else {
            continue;
        };
        let lev = parse_dec(item.get("leverage"));
        let opened_ms = parse_i64(item.get("opened"));
        let avg_cost = parse_dec(item.get("avgCost"));
        let avg_close_price = parse_dec(item.get("avgClosePrice"));
        let closing_pnl = parse_opt_dec(item.get("closingPnl"));
        let mut closed_volume = parse_dec(item.get("closedVolume"));
        if closed_volume <= Decimal::ZERO {
            closed_volume = parse_dec(item.get("maxOpenInterest"));
        }
        let roi = parse_opt_dec(item.get("roi"));
        out.push(LeadClosedPositionItem {
            symbol,
            pos_side: pos_side.to_string(),
            opened_ms,
            closed_ms,
            avg_cost,
            avg_close_price,
            closing_pnl,
            closed_volume,
            roi,
            leverage: if lev > Decimal::ZERO { lev } else { Decimal::ONE },
        });
    }
    out
}

pub fn match_closed_position<'a>(
    pos: &crate::models::TraderPosition,
    history: &'a [LeadClosedPositionItem],
) -> Option<&'a LeadClosedPositionItem> {
    let sym = pos.inst_id.trim().to_uppercase();
    let candidates: Vec<&LeadClosedPositionItem> = history
        .iter()
        .filter(|item| {
            item.symbol == sym
                && item.pos_side.eq_ignore_ascii_case(&pos.pos_side)
                && item.closed_ms >= pos.open_time - 60_000
        })
        .collect();
    if candidates.is_empty() {
        return None;
    }

    if let Some(best) = candidates
        .iter()
        .filter(|item| item.opened_ms > 0 && (item.opened_ms - pos.open_time).abs() <= 600_000)
        .min_by_key(|item| (item.opened_ms - pos.open_time).abs())
    {
        return Some(*best);
    }

    let updated_ms = pos.updated_at.timestamp_millis();
    candidates
        .into_iter()
        .filter(|item| {
            (item.closed_ms - updated_ms).abs() <= 3_600_000
                && (item.opened_ms == 0 || item.opened_ms <= pos.open_time + 600_000)
        })
        .min_by_key(|item| (item.closed_ms - updated_ms).abs())
}

pub fn apply_closed_history_to_position(
    pos: &mut crate::models::TraderPosition,
    item: &LeadClosedPositionItem,
) -> bool {
    let before_raw = pos.raw_data.clone();
    let before_lev = pos.leverage;

    let lev = if item.leverage > Decimal::ZERO {
        item.leverage
    } else if pos.leverage > Decimal::ZERO {
        pos.leverage
    } else {
        Decimal::ONE
    };
    if pos.leverage <= Decimal::ONE && lev > Decimal::ONE {
        pos.leverage = lev;
    }

    let existing_qty = pos
        .raw_data
        .get("pos")
        .or_else(|| pos.raw_data.get("subPos"))
        .and_then(|v| parse_opt_dec(Some(v)))
        .map(|d| d.abs())
        .unwrap_or(Decimal::ZERO);
    let qty = if item.closed_volume > Decimal::ZERO {
        item.closed_volume.abs()
    } else {
        existing_qty
    };
    let open_px = if item.avg_cost > Decimal::ZERO {
        item.avg_cost
    } else {
        pos.open_avg_px
    };
    let notional = if qty > Decimal::ZERO && open_px > Decimal::ZERO {
        qty * open_px
    } else {
        Decimal::ZERO
    };
    let margin = if notional > Decimal::ZERO && lev > Decimal::ZERO {
        notional / lev
    } else {
        Decimal::ZERO
    };
    let is_long = pos.pos_side.eq_ignore_ascii_case("long");
    let pnl_opt = item.closing_pnl.or_else(|| {
        if item.avg_close_price > Decimal::ZERO && open_px > Decimal::ZERO && qty > Decimal::ZERO {
            if is_long {
                Some((item.avg_close_price - open_px) * qty)
            } else {
                Some((open_px - item.avg_close_price) * qty)
            }
        } else {
            None
        }
    });
    let roi_opt = item.roi.or_else(|| {
        if margin > Decimal::ZERO {
            pnl_opt.map(|p| p / margin)
        } else {
            None
        }
    });

    let sym_up = pos.inst_id.trim().to_uppercase();
    let base_ccy = sym_up
        .strip_suffix("-USDT-SWAP")
        .or_else(|| sym_up.strip_suffix("-USDC-SWAP"))
        .or_else(|| sym_up.strip_suffix("USDT"))
        .or_else(|| sym_up.strip_suffix("USDC"))
        .unwrap_or(&sym_up)
        .to_string();

    if !pos.raw_data.is_object() {
        pos.raw_data = json!({});
    }
    if let Some(obj) = pos.raw_data.as_object_mut() {
        obj.entry("posCcy".to_string())
            .or_insert_with(|| json!(base_ccy));
        if qty > Decimal::ZERO && existing_qty <= Decimal::ZERO {
            obj.insert(
                "pos".to_string(),
                json!(qty.round_dp(8).normalize().to_string()),
            );
        }
        if item.avg_close_price > Decimal::ZERO {
            let close_str = item.avg_close_price.round_dp(6).normalize().to_string();
            obj.insert("closePx".to_string(), json!(close_str));
            obj.insert("avgClosePrice".to_string(), json!(close_str));
            // Keep markPx populated so existing v0.9.2 APK clients display close price immediately.
            obj.insert("markPx".to_string(), json!(close_str));
        }
        if notional > Decimal::ZERO {
            obj.insert(
                "notionalUsd".to_string(),
                json!(notional.round_dp(2).to_string()),
            );
        }
        if margin > Decimal::ZERO {
            obj.insert("margin".to_string(), json!(margin.round_dp(2).to_string()));
        }
        if let Some(pnl) = pnl_opt {
            let pnl_str = pnl.round_dp(4).normalize().to_string();
            obj.insert("upl".to_string(), json!(pnl_str));
            obj.insert("pnl".to_string(), json!(pnl_str));
        }
        if let Some(roi) = roi_opt {
            let roi_str = roi.round_dp(6).normalize().to_string();
            obj.insert("uplRatio".to_string(), json!(roi_str));
            obj.insert("roi".to_string(), json!(roi_str));
        }
        obj.insert("closedTime".to_string(), json!(item.closed_ms));
        obj.insert("lever".to_string(), json!(lev.normalize().to_string()));
        obj.remove("pnlEstimated");
    }

    pos.raw_data != before_raw || pos.leverage != before_lev
}

fn classify_order_leg(order: &LeadOrderItem) -> (&'static str, bool) {
    match (order.side.as_str(), order.position_side.as_str()) {
        ("BUY", "LONG") => ("long", true),
        ("SELL", "LONG") => ("long", false),
        ("SELL", "SHORT") => ("short", true),
        ("BUY", "SHORT") => ("short", false),
        ("BUY", _) => {
            if order.total_pnl != Decimal::ZERO {
                ("short", false)
            } else {
                ("long", true)
            }
        }
        _ => {
            if order.total_pnl != Decimal::ZERO {
                ("long", false)
            } else {
                ("short", true)
            }
        }
    }
}

pub fn apply_shadow_reconciliation(
    state: &mut ShadowLedgerState,
    orders: &[LeadOrderItem],
    closed: &[LeadClosedPositionItem],
) {
    let was_initialized = state.initialized;
    let mut latest_closed: HashMap<String, i64> = HashMap::new();
    let mut symbol_leverage: HashMap<String, Decimal> = HashMap::new();
    let mut closed_sorted = closed.to_vec();
    closed_sorted.sort_by_key(|c| c.closed_ms);
    for c in &closed_sorted {
        let key = format!("{}_{}", c.symbol, c.pos_side);
        let entry = latest_closed.entry(key).or_insert(0);
        if c.closed_ms > *entry {
            *entry = c.closed_ms;
        }
        if c.leverage > Decimal::ZERO {
            symbol_leverage.insert(c.symbol.clone(), c.leverage);
        }
    }

    let mut seen: HashSet<String> = state.seen_fingerprints.iter().cloned().collect();
    let mut sorted = orders.to_vec();
    sorted.sort_by_key(|o| (o.order_update_time.max(o.order_time), o.order_time));

    let over_close_tolerance = Decimal::from_str("1.02").unwrap_or(Decimal::ONE);
    let dust_ratio = Decimal::from_str("0.0001").unwrap_or(Decimal::ZERO);
    let mut batch_add: HashMap<String, (Decimal, Decimal)> = HashMap::new();
    let mut batch_reduce: HashMap<String, (Decimal, Decimal)> = HashMap::new();

    for order in &sorted {
        let fp = order.fingerprint();
        if seen.contains(&fp) {
            continue;
        }
        let (pos_side, is_increase) = classify_order_leg(order);
        let key = format!("{}_{pos_side}", order.symbol);

        let ord_ts = order.order_update_time.max(order.order_time);
        if ord_ts > state.last_order_time {
            state.last_order_time = ord_ts;
        }

        // Skip history that precedes a confirmed closed position for this key
        if !was_initialized {
            if let Some(&closed_ms) = latest_closed.get(&key) {
                if ord_ts <= closed_ms + 2_000 {
                    seen.insert(fp.clone());
                    state.seen_fingerprints.push(fp);
                    continue;
                }
            }
        }

        if is_increase {
            if order.avg_price > Decimal::ZERO && order.executed_qty > Decimal::ZERO {
                let acc = batch_add
                    .entry(key.clone())
                    .or_insert((Decimal::ZERO, Decimal::ZERO));
                acc.0 += order.avg_price * order.executed_qty;
                acc.1 += order.executed_qty;
            }
            if let Some(pos) = state.positions.get_mut(&key) {
                let total_qty = pos.qty + order.executed_qty;
                let new_avg = if total_qty > Decimal::ZERO && order.avg_price > Decimal::ZERO {
                    ((pos.avg_price * pos.qty) + (order.avg_price * order.executed_qty)) / total_qty
                } else {
                    pos.avg_price
                };
                pos.qty = total_qty;
                pos.avg_price = new_avg;
                if let Some(&lev) = symbol_leverage.get(&order.symbol) {
                    if lev > Decimal::ZERO {
                        pos.leverage = lev;
                    }
                }
                if ord_ts > pos.last_update_time {
                    pos.last_update_time = ord_ts;
                }
            } else {
                let lev = symbol_leverage
                    .get(&order.symbol)
                    .copied()
                    .filter(|&l| l > Decimal::ZERO)
                    .unwrap_or(Decimal::ONE);
                state.positions.insert(
                    key,
                    ShadowPosition {
                        symbol: order.symbol.clone(),
                        pos_side: pos_side.to_string(),
                        qty: order.executed_qty,
                        avg_price: order.avg_price,
                        leverage: lev,
                        last_fill_price: (order.avg_price > Decimal::ZERO)
                            .then(|| order.avg_price.round_dp(6).normalize()),
                        open_time: ord_ts,
                        last_update_time: ord_ts,
                    },
                );
            }
        } else if let Some(existing) = state.positions.get(&key).cloned() {
            let max_allowed = existing.qty * over_close_tolerance;
            if order.executed_qty > max_allowed {
                state.positions.remove(&key);
                if was_initialized {
                    state.drift_flag = true;
                    state.drift_reason = Some(format!(
                        "Over-reduce on {} {pos_side}: closed {} > tracked {}",
                        order.symbol,
                        order.executed_qty.normalize(),
                        existing.qty.normalize()
                    ));
                }
            } else {
                let rem = existing.qty - order.executed_qty;
                if rem <= existing.qty * dust_ratio || rem <= Decimal::ZERO {
                    state.positions.remove(&key);
                } else if let Some(pos) = state.positions.get_mut(&key) {
                    if order.avg_price > Decimal::ZERO && order.executed_qty > Decimal::ZERO {
                        let acc = batch_reduce
                            .entry(key.clone())
                            .or_insert((Decimal::ZERO, Decimal::ZERO));
                        acc.0 += order.avg_price * order.executed_qty;
                        acc.1 += order.executed_qty;
                    }
                    pos.qty = rem;
                    if ord_ts > pos.last_update_time {
                        pos.last_update_time = ord_ts;
                    }
                }
            }
        } else if was_initialized {
            // If position-history already confirmed this position closed (e.g. an earlier
            // safety sweep pruned it before close fills arrived), absorb the fills safely.
            let covered_by_confirmed_close = latest_closed
                .get(&key)
                .map(|&closed_ms| ord_ts <= closed_ms + 2_000)
                .unwrap_or(false);
            if !covered_by_confirmed_close {
                // Incremental mode saw a reduce/close for an untracked position -> missed open -> drift!
                state.drift_flag = true;
                state.drift_reason = Some(format!(
                    "Untracked reduce/close on {} {pos_side} qty={}",
                    order.symbol,
                    order.executed_qty.normalize()
                ));
            }
        }

        seen.insert(fp.clone());
        state.seen_fingerprints.push(fp);
    }

    // Reconcile confirmed closed positions from position-history
    for (key, closed_ms) in latest_closed {
        let should_remove = state
            .positions
            .get(&key)
            .map(|p| p.last_update_time <= closed_ms + 2_000)
            .unwrap_or(false);
        if should_remove {
            state.positions.remove(&key);
        }
    }

    // Backfill latest known symbol leverage, batch fill price & normalize precision onto all open shadow positions
    for (key, pos) in state.positions.iter_mut() {
        pos.qty = pos.qty.round_dp(8).normalize();
        pos.avg_price = pos.avg_price.round_dp(6).normalize();
        if let Some(&lev) = symbol_leverage.get(&pos.symbol) {
            if lev > Decimal::ZERO {
                pos.leverage = lev;
            }
        }
        let (add_notional, add_qty) = batch_add
            .get(key)
            .copied()
            .unwrap_or((Decimal::ZERO, Decimal::ZERO));
        let (red_notional, red_qty) = batch_reduce
            .get(key)
            .copied()
            .unwrap_or((Decimal::ZERO, Decimal::ZERO));
        if add_qty > Decimal::ZERO && add_qty >= red_qty {
            pos.last_fill_price = Some((add_notional / add_qty).round_dp(6).normalize());
        } else if red_qty > Decimal::ZERO {
            pos.last_fill_price = Some((red_notional / red_qty).round_dp(6).normalize());
        }
    }

    if state.seen_fingerprints.len() > MAX_SEEN_FINGERPRINTS {
        let drop_cnt = state.seen_fingerprints.len() - MAX_SEEN_FINGERPRINTS;
        state.seen_fingerprints.drain(0..drop_cnt);
    }
    state.initialized = true;
}

pub fn shadow_positions_to_dtos(state: &ShadowLedgerState) -> Vec<StandardPositionDTO> {
    let mut keys: Vec<&String> = state.positions.keys().collect();
    keys.sort();
    keys.into_iter()
        .filter_map(|k| state.positions.get(k))
        .filter(|p| p.qty > Decimal::ZERO)
        .map(|p| {
            let clean_qty = p.qty.round_dp(8).normalize();
            let clean_avg = p.avg_price.round_dp(6).normalize();
            StandardPositionDTO {
                sub_pos_id: format!("bn_{}_{}", p.symbol, p.pos_side),
                inst_id: p.symbol.clone(),
                pos_side: p.pos_side.clone(),
                open_avg_px: clean_avg,
                open_time: p.open_time,
                sub_pos_status: "open".to_string(),
                margin_mode: "cross".to_string(),
                leverage: if p.leverage > Decimal::ZERO {
                    p.leverage
                } else {
                    Decimal::ONE
                },
                mark_px: None,
                unrealized_pnl: None,
                pos_size: Some(clean_qty),
                raw_data: {
                    let mut obj = serde_json::Map::new();
                    obj.insert("pos".to_string(), json!(clean_qty.to_string()));
                    obj.insert("uTime".to_string(), json!(p.last_update_time.to_string()));
                    obj.insert("source".to_string(), json!("binance_lead"));
                    obj.insert("mode".to_string(), json!("shadow_ledger"));
                    obj.insert("symbol".to_string(), json!(p.symbol));
                    obj.insert("positionSide".to_string(), json!(p.pos_side.to_uppercase()));
                    obj.insert("entryPrice".to_string(), json!(clean_avg.to_string()));
                    obj.insert(
                        "leverage".to_string(),
                        json!(p.leverage.normalize().to_string()),
                    );
                    if let Some(lfp) = p.last_fill_price.filter(|&d| d > Decimal::ZERO) {
                        obj.insert(
                            "lastFillPx".to_string(),
                            json!(lfp.round_dp(6).normalize().to_string()),
                        );
                    }
                    Value::Object(obj)
                },
            }
        })
        .collect()
}

struct PortfolioPollCache {
    last_fetch_at: Instant,
    last_full_reconcile_at: Instant,
    last_detail_fetch_at: Instant,
    last_positions: Vec<StandardPositionDTO>,
    backoff_until: Option<Instant>,
    consecutive_429: u32,
}

fn is_rate_limit_error(err: &AppError) -> bool {
    let s = err.to_string();
    s.contains("90801003")
        || s.contains("11012005")
        || s.contains("currently busy")
        || s.contains("Too many requests")
        || s.contains("HTTP 429")
        || s.contains("429 Too Many Requests")
}

pub fn parse_lead_margin_balance(detail: &Value) -> Option<Decimal> {
    // Strictly use lead trader's own marginBalance; NEVER fall back to follower AUM (`aum`).
    let val = parse_dec(detail.get("marginBalance"));
    if val > Decimal::ZERO {
        Some(val)
    } else {
        None
    }
}

pub struct BinanceLeadAdapter {
    pool: SqlitePool,
    http: reqwest::Client,
    plugins: Arc<PluginRegistry>,
    override_base_url: Option<String>,
    poll_cache: Mutex<HashMap<String, PortfolioPollCache>>,
    equity_cache: tokio::sync::RwLock<HashMap<String, (i64, Decimal)>>,
    closed_history_cache: tokio::sync::RwLock<HashMap<String, (Instant, Vec<LeadClosedPositionItem>)>>,
}

impl BinanceLeadAdapter {
    pub fn new(pool: SqlitePool, plugins: Arc<PluginRegistry>) -> Self {
        let http = crate::net::build_ipv4_http_client(|b| {
            b.connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(10))
                .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36")
        });
        Self {
            pool,
            http,
            plugins,
            override_base_url: None,
            poll_cache: Mutex::new(HashMap::new()),
            equity_cache: tokio::sync::RwLock::new(HashMap::new()),
            closed_history_cache: tokio::sync::RwLock::new(HashMap::new()),
        }
    }

    pub async fn seed_equity_cache(&self, portfolio_id: &str, equity_usd: Decimal) {
        let key = extract_portfolio_id(portfolio_id).unwrap_or_else(|| portfolio_id.trim().to_string());
        if !key.is_empty() && equity_usd > Decimal::ZERO {
            self.equity_cache
                .write()
                .await
                .insert(key, (Utc::now().timestamp(), equity_usd));
        }
    }

    pub async fn get_cached_equity(&self, portfolio_id: &str) -> Option<Decimal> {
        let key = extract_portfolio_id(portfolio_id).unwrap_or_else(|| portfolio_id.trim().to_string());
        let now = Utc::now().timestamp();
        let guard = self.equity_cache.read().await;
        let (ts, eq) = guard.get(&key).copied()?;
        if now - ts <= 600 && eq > Decimal::ZERO {
            Some(eq)
        } else {
            None
        }
    }

    pub async fn get_all_cached_equities(&self) -> HashMap<String, Decimal> {
        let now = Utc::now().timestamp();
        self.equity_cache
            .read()
            .await
            .iter()
            .filter(|(_, (ts, eq))| now - *ts <= 600 && *eq > Decimal::ZERO)
            .map(|(k, (_, eq))| (k.clone(), *eq))
            .collect()
    }

    pub async fn get_or_fetch_equity(&self, raw_portfolio_id: &str) -> Option<Decimal> {
        let portfolio_id = extract_portfolio_id(raw_portfolio_id)?;
        if let Some(cached) = self.get_cached_equity(&portfolio_id).await {
            return Some(cached);
        }
        let detail = self
            .get_bapi_json(
                "/bapi/futures/v1/friendly/future/copy-trade/lead-portfolio/detail",
                &[("portfolioId", &portfolio_id)],
            )
            .await
            .ok()?;
        let eq = parse_lead_margin_balance(&detail)?;
        self.seed_equity_cache(&portfolio_id, eq).await;
        Some(eq)
    }

    pub async fn invalidate_poll_cache(&self, portfolio_id: &str) {
        let key = portfolio_id.trim();
        self.poll_cache.lock().await.remove(key);
        self.closed_history_cache.write().await.remove(key);
    }

    pub async fn get_or_fetch_position_history(
        &self,
        raw_portfolio_id: &str,
        force_refresh: bool,
    ) -> Vec<LeadClosedPositionItem> {
        let Some(portfolio_id) = extract_portfolio_id(raw_portfolio_id) else {
            return Vec::new();
        };
        if !force_refresh {
            let guard = self.closed_history_cache.read().await;
            if let Some((fetched_at, items)) = guard.get(&portfolio_id) {
                if fetched_at.elapsed() < Duration::from_secs(60) {
                    return items.clone();
                }
            }
        }
        match self
            .post_bapi_json(
                "/bapi/futures/v1/friendly/future/copy-trade/lead-portfolio/position-history",
                json!({
                    "portfolioId": portfolio_id,
                    "pageNumber": 1,
                    "pageSize": 50
                }),
            )
            .await
        {
            Ok(data) => {
                let items = parse_position_history(&data);
                self.closed_history_cache
                    .write()
                    .await
                    .insert(portfolio_id, (Instant::now(), items.clone()));
                items
            }
            Err(err) => {
                tracing::debug!(
                    portfolio_id = %portfolio_id,
                    error = %err,
                    "Failed to fetch binance_lead position history for closed PnL backfill"
                );
                let mut guard = self.closed_history_cache.write().await;
                let existing = guard
                    .get(&portfolio_id)
                    .map(|(_, items)| items.clone())
                    .unwrap_or_default();
                guard.insert(portfolio_id, (Instant::now(), existing.clone()));
                existing
            }
        }
    }

    async fn apply_rate_limit_backoff(
        &self,
        portfolio_id: &str,
        err: &AppError,
    ) -> Option<Vec<StandardPositionDTO>> {
        let mut fallback_positions = {
            let mut cache = self.poll_cache.lock().await;
            let entry = cache
                .entry(portfolio_id.to_string())
                .or_insert_with(|| PortfolioPollCache {
                    last_fetch_at: Instant::now() - Duration::from_secs(600),
                    last_full_reconcile_at: Instant::now() - Duration::from_secs(600),
                    last_detail_fetch_at: Instant::now() - Duration::from_secs(600),
                    last_positions: Vec::new(),
                    backoff_until: None,
                    consecutive_429: 0,
                });
            entry.consecutive_429 = entry.consecutive_429.saturating_add(1);
            let backoff_secs = match entry.consecutive_429 {
                1 => 15u64,
                2 => 30,
                3 => 60,
                _ => 120,
            };
            entry.backoff_until = Some(Instant::now() + Duration::from_secs(backoff_secs));
            tracing::warn!(
                portfolio_id,
                backoff_secs,
                consecutive_429 = entry.consecutive_429,
                error = %err,
                "Binance bapi transient throttle/busy; backing off and serving cached positions if available"
            );
            if !entry.last_positions.is_empty() {
                Some(entry.last_positions.clone())
            } else {
                None
            }
        };

        // On cold boot after restart, seed cache from persisted SQLite shadow ledger
        if fallback_positions.is_none() {
            let ledger = self.load_ledger(portfolio_id).await;
            if ledger.initialized && !ledger.drift_flag {
                let dtos = shadow_positions_to_dtos(&ledger);
                let mut cache = self.poll_cache.lock().await;
                if let Some(entry) = cache.get_mut(portfolio_id) {
                    entry.last_positions = dtos.clone();
                }
                fallback_positions = Some(dtos);
            }
        }
        fallback_positions
    }

    pub fn with_base_url(mut self, url: impl Into<String>) -> Self {
        self.override_base_url = Some(url.into());
        self
    }

    fn base_url(&self) -> String {
        if let Some(ref u) = self.override_base_url {
            return u.trim_end_matches('/').to_string();
        }
        let cfg = self.plugins.get_config(PLUGIN_BINANCE_LEAD);
        cfg.get("base_url")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
            .unwrap_or(DEFAULT_BINANCE_LEAD_BASE_URL)
            .trim_end_matches('/')
            .to_string()
    }

    async fn get_bapi_json(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, AppError> {
        let url = format!("{}{path}", self.base_url());
        let resp = self
            .http
            .get(&url)
            .query(query)
            .header("clienttype", "web")
            .header("lang", "en")
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|e| AppError::upstream(502, format!("Binance lead GET failed: {e}")))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(AppError::upstream(
                status.as_u16() as i32,
                format!("Binance lead HTTP {status}"),
            ));
        }
        let payload: Value = resp
            .json()
            .await
            .map_err(|e| AppError::upstream(502, format!("Binance lead JSON error: {e}")))?;
        let code = payload.get("code").and_then(|v| v.as_str()).unwrap_or("");
        if code != "000000" {
            let msg = payload
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Binance bapi error");
            return Err(AppError::upstream(502, format!("Binance bapi {code}: {msg}")));
        }
        Ok(payload.get("data").cloned().unwrap_or(Value::Null))
    }

    async fn post_bapi_json(&self, path: &str, body: Value) -> Result<Value, AppError> {
        let url = format!("{}{path}", self.base_url());
        let resp = self
            .http
            .post(&url)
            .header("clienttype", "web")
            .header("lang", "en")
            .header("Accept", "application/json")
            .json(&body)
            .send()
            .await
            .map_err(|e| AppError::upstream(502, format!("Binance lead POST failed: {e}")))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(AppError::upstream(
                status.as_u16() as i32,
                format!("Binance lead HTTP {status}"),
            ));
        }
        let payload: Value = resp
            .json()
            .await
            .map_err(|e| AppError::upstream(502, format!("Binance lead JSON error: {e}")))?;
        let code = payload.get("code").and_then(|v| v.as_str()).unwrap_or("");
        if code != "000000" {
            let msg = payload
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Binance bapi error");
            return Err(AppError::upstream(502, format!("Binance bapi {code}: {msg}")));
        }
        Ok(payload.get("data").cloned().unwrap_or(Value::Null))
    }

    pub async fn verify_portfolio(&self, raw_input: &str) -> TraderProfileDTO {
        let Some(portfolio_id) = extract_portfolio_id(raw_input) else {
            return TraderProfileDTO {
                unique_code: raw_input.trim().to_string(),
                nick_name: String::new(),
                is_valid: false,
                avatar_url: None,
            };
        };
        let tail = &portfolio_id[portfolio_id.len().saturating_sub(4)..];
        match self
            .get_bapi_json(
                "/bapi/futures/v1/friendly/future/copy-trade/lead-portfolio/detail",
                &[("portfolioId", &portfolio_id)],
            )
            .await
        {
            Ok(data) if data.is_object() => {
                if let Some(eq) = parse_lead_margin_balance(&data) {
                    self.seed_equity_cache(&portfolio_id, eq).await;
                }
                let nick = data
                    .get("nickname")
                    .or_else(|| data.get("nickName"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("BN_{tail}"));
                let avatar = data
                    .get("avatarUrl")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                TraderProfileDTO {
                    unique_code: portfolio_id,
                    nick_name: nick,
                    is_valid: true,
                    avatar_url: avatar,
                }
            }
            _ => TraderProfileDTO {
                unique_code: portfolio_id,
                nick_name: String::new(),
                is_valid: false,
                avatar_url: None,
            },
        }
    }

    async fn load_ledger(&self, portfolio_id: &str) -> ShadowLedgerState {
        let row = sqlx::query(
            "SELECT position_show, initialized, last_order_time, seen_fingerprints_json, positions_json, drift_flag, drift_reason FROM binance_shadow_ledger WHERE portfolio_id = ?1 LIMIT 1",
        )
        .bind(portfolio_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        let Some(r) = row else {
            return ShadowLedgerState::default();
        };
        let seen_raw: String = r.try_get("seen_fingerprints_json").unwrap_or_default();
        let pos_raw: String = r.try_get("positions_json").unwrap_or_default();
        ShadowLedgerState {
            position_show: r.try_get("position_show").unwrap_or(false),
            initialized: r.try_get("initialized").unwrap_or(false),
            last_order_time: r.try_get("last_order_time").unwrap_or(0),
            seen_fingerprints: serde_json::from_str(&seen_raw).unwrap_or_default(),
            positions: serde_json::from_str(&pos_raw).unwrap_or_default(),
            drift_flag: r.try_get("drift_flag").unwrap_or(false),
            drift_reason: r.try_get("drift_reason").ok().flatten(),
        }
    }

    async fn save_ledger(&self, portfolio_id: &str, state: &ShadowLedgerState) {
        let seen_json = serde_json::to_string(&state.seen_fingerprints).unwrap_or_else(|_| "[]".to_string());
        let pos_json = serde_json::to_string(&state.positions).unwrap_or_else(|_| "{}".to_string());
        let now_str = Utc::now().to_rfc3339();
        let _ = sqlx::query(
            r#"
            INSERT INTO binance_shadow_ledger (
                portfolio_id, position_show, initialized, last_order_time,
                seen_fingerprints_json, positions_json, drift_flag, drift_reason, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
            ON CONFLICT(portfolio_id) DO UPDATE SET
                position_show = excluded.position_show,
                initialized = excluded.initialized,
                last_order_time = excluded.last_order_time,
                seen_fingerprints_json = excluded.seen_fingerprints_json,
                positions_json = excluded.positions_json,
                drift_flag = excluded.drift_flag,
                drift_reason = excluded.drift_reason,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(portfolio_id)
        .bind(state.position_show)
        .bind(state.initialized)
        .bind(state.last_order_time)
        .bind(&seen_json)
        .bind(&pos_json)
        .bind(state.drift_flag)
        .bind(&state.drift_reason)
        .bind(&now_str)
        .execute(&self.pool)
        .await;
    }

    pub async fn clear_ledger(&self, portfolio_id: &str) {
        self.invalidate_poll_cache(portfolio_id).await;
        let _ = sqlx::query("DELETE FROM binance_shadow_ledger WHERE portfolio_id = ?1")
            .bind(portfolio_id)
            .execute(&self.pool)
            .await;
    }

    pub async fn get_ledger_modes(&self) -> HashMap<String, String> {
        let rows = sqlx::query(
            "SELECT portfolio_id, position_show, drift_flag FROM binance_shadow_ledger",
        )
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let mut map = HashMap::new();
        for r in rows {
            let pid: String = r.try_get("portfolio_id").unwrap_or_default();
            let pos_show: bool = r.try_get("position_show").unwrap_or(true);
            let drift: bool = r.try_get("drift_flag").unwrap_or(false);
            let mode = if drift {
                "drift"
            } else if !pos_show {
                "shadow_ledger"
            } else {
                "positions"
            };
            map.insert(pid, mode.to_string());
        }
        map
    }

    pub async fn get_current_positions(
        &self,
        raw_portfolio_id: &str,
    ) -> Result<Vec<StandardPositionDTO>, AppError> {
        self.get_current_positions_with_meta(raw_portfolio_id)
            .await
            .map(|r| r.positions)
    }

    pub async fn get_current_positions_with_meta(
        &self,
        raw_portfolio_id: &str,
    ) -> Result<BinanceLeadFetchResult, AppError> {
        let portfolio_id = extract_portfolio_id(raw_portfolio_id)
            .ok_or_else(|| AppError::bad_request(42200, "Invalid Binance portfolioId"))?;

        let cfg = self.plugins.get_config(PLUGIN_BINANCE_LEAD);
        let mode = cfg.get("mode").and_then(|v| v.as_str()).unwrap_or("auto");
        let fail_closed = cfg
            .get("fail_closed_on_drift")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let min_poll_sec = cfg
            .get("min_poll_interval_sec")
            .and_then(|v| v.as_u64())
            .unwrap_or(12);

        if min_poll_sec > 0 {
            let guard = self.poll_cache.lock().await;
            if let Some(cached) = guard.get(&portfolio_id) {
                if let Some(until) = cached.backoff_until {
                    if Instant::now() < until {
                        return Ok(BinanceLeadFetchResult {
                            positions: cached.last_positions.clone(),
                            recalibrated: false,
                        });
                    }
                }
                if cached.last_fetch_at.elapsed() < Duration::from_secs(min_poll_sec) {
                    return Ok(BinanceLeadFetchResult {
                        positions: cached.last_positions.clone(),
                        recalibrated: false,
                    });
                }
            }
        }

        let mut ledger = self.load_ledger(&portfolio_id).await;
        let (cached_detail_fresh, should_full_reconcile) = {
            let guard = self.poll_cache.lock().await;
            if let Some(c) = guard.get(&portfolio_id) {
                (
                    c.last_detail_fetch_at.elapsed()
                        < Duration::from_secs(DETAIL_REFRESH_INTERVAL_SECS),
                    c.last_full_reconcile_at.elapsed()
                        >= Duration::from_secs(POSITION_HISTORY_SAFETY_INTERVAL_SECS),
                )
            } else {
                (false, true)
            }
        };

        let can_skip_detail = min_poll_sec > 0
            && mode != "positions"
            && ledger.initialized
            && !ledger.position_show
            && !ledger.drift_flag
            && cached_detail_fresh;

        let (position_show, last_trade_ms, detail_fetched_now) = if can_skip_detail {
            (false, 0, false)
        } else {
            let detail = match self
                .get_bapi_json(
                    "/bapi/futures/v1/friendly/future/copy-trade/lead-portfolio/detail",
                    &[("portfolioId", &portfolio_id)],
                )
                .await
            {
                Ok(d) => d,
                Err(err) => {
                    if min_poll_sec > 0 && is_rate_limit_error(&err) {
                        if let Some(cached) =
                            self.apply_rate_limit_backoff(&portfolio_id, &err).await
                        {
                            return Ok(BinanceLeadFetchResult {
                                positions: cached,
                                recalibrated: false,
                            });
                        }
                    }
                    return Err(err);
                }
            };
            let pos_show = detail
                .get("positionShow")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            if let Some(eq) = parse_lead_margin_balance(&detail) {
                self.seed_equity_cache(&portfolio_id, eq).await;
            }
            let ltm = parse_i64(detail.get("lastTradeTime"));
            (pos_show, ltm, true)
        };

        let use_shadow = match mode {
            "shadow_ledger" => true,
            "positions" => {
                if !position_show {
                    return Err(AppError::upstream(
                        503,
                        "Binance portfolio hides live positions (positionShow=false)",
                    ));
                }
                false
            }
            _ => !position_show,
        };

        if !use_shadow {
            let pos_data = match self
                .get_bapi_json(
                    "/bapi/futures/v1/friendly/future/copy-trade/lead-data/positions",
                    &[("portfolioId", &portfolio_id)],
                )
                .await
            {
                Ok(d) => d,
                Err(err) => {
                    if min_poll_sec > 0 && is_rate_limit_error(&err) {
                        if let Some(cached) = self.apply_rate_limit_backoff(&portfolio_id, &err).await {
                            return Ok(BinanceLeadFetchResult {
                                positions: cached,
                                recalibrated: false,
                            });
                        }
                    }
                    return Err(err);
                }
            };
            let ref_ms = if last_trade_ms > 0 {
                last_trade_ms
            } else {
                Utc::now().timestamp_millis()
            };
            let ledger_row = ShadowLedgerState {
                position_show: true,
                initialized: true,
                last_order_time: last_trade_ms,
                seen_fingerprints: Vec::new(),
                positions: HashMap::new(),
                drift_flag: false,
                drift_reason: None,
            };
            self.save_ledger(&portfolio_id, &ledger_row).await;
            let result = parse_lead_positions(&pos_data, ref_ms);
            let now = Instant::now();
            self.poll_cache.lock().await.insert(
                portfolio_id,
                PortfolioPollCache {
                    last_fetch_at: now,
                    last_full_reconcile_at: now,
                    last_detail_fetch_at: now,
                    last_positions: result.clone(),
                    backoff_until: None,
                    consecutive_429: 0,
                },
            );
            return Ok(BinanceLeadFetchResult {
                positions: result,
                recalibrated: false,
            });
        }

        // Hidden-position path: always poll order-history directly because Binance's
        // detail.lastTradeTime can lag/freeze for days even after new opens & closes.
        ledger.position_show = false;

        let recalibrated = is_legacy_v1_shadow_ledger(&ledger);
        if recalibrated {
            tracing::warn!(
                portfolio_id,
                "Detected legacy v1 Binance shadow ledger fingerprints; rebuilding cleanly from order/position history"
            );
            // Reset in-memory only so a transient upstream error preserves the prior DB row and retries next tick
            ledger = ShadowLedgerState {
                position_show: false,
                ..Default::default()
            };
        }

        let now_ms = Utc::now().timestamp_millis();
        let lookback_floor_ms = now_ms.saturating_sub(COLD_START_LOOKBACK_MS);
        let start_ms = if ledger.initialized && ledger.last_order_time > 0 {
            ledger
                .last_order_time
                .saturating_sub(INCREMENTAL_OVERLAP_MS)
                .max(lookback_floor_ms)
        } else {
            lookback_floor_ms
        };
        let end_ms = now_ms + ORDER_END_CLOCK_SKEW_MS;

        let order_data = match self
            .post_bapi_json(
                "/bapi/futures/v1/friendly/future/copy-trade/lead-portfolio/order-history",
                json!({
                    "portfolioId": portfolio_id,
                    "startTime": start_ms,
                    "endTime": end_ms,
                    "pageSize": 50
                }),
            )
            .await
        {
            Ok(d) => d,
            Err(err) => {
                if min_poll_sec > 0 && is_rate_limit_error(&err) {
                    if let Some(cached) = self.apply_rate_limit_backoff(&portfolio_id, &err).await {
                        return Ok(BinanceLeadFetchResult {
                            positions: cached,
                            recalibrated: false,
                        });
                    }
                }
                return Err(err);
            }
        };

        let orders = parse_order_history(&order_data);
        let seen_set: HashSet<&str> = ledger
            .seen_fingerprints
            .iter()
            .map(String::as_str)
            .collect();
        let has_unseen_orders = orders
            .iter()
            .any(|o| !seen_set.contains(o.fingerprint().as_str()));

        let need_position_history = !ledger.initialized
            || recalibrated
            || ledger.drift_flag
            || min_poll_sec == 0
            || has_unseen_orders
            || should_full_reconcile;

        if !need_position_history {
            let dtos = shadow_positions_to_dtos(&ledger);
            let now = Instant::now();
            let mut guard = self.poll_cache.lock().await;
            let entry = guard
                .entry(portfolio_id)
                .or_insert_with(|| PortfolioPollCache {
                    last_fetch_at: now,
                    last_full_reconcile_at: now,
                    last_detail_fetch_at: now,
                    last_positions: dtos.clone(),
                    backoff_until: None,
                    consecutive_429: 0,
                });
            entry.last_fetch_at = now;
            if detail_fetched_now {
                entry.last_detail_fetch_at = now;
            }
            entry.last_positions = dtos.clone();
            entry.backoff_until = None;
            entry.consecutive_429 = 0;
            return Ok(BinanceLeadFetchResult {
                positions: dtos,
                recalibrated: false,
            });
        }

        let pos_hist_data = match self
            .post_bapi_json(
                "/bapi/futures/v1/friendly/future/copy-trade/lead-portfolio/position-history",
                json!({
                    "portfolioId": portfolio_id,
                    "pageNumber": 1,
                    "pageSize": 30
                }),
            )
            .await
        {
            Ok(d) => d,
            Err(err) => {
                if min_poll_sec > 0 && is_rate_limit_error(&err) {
                    if let Some(cached) = self.apply_rate_limit_backoff(&portfolio_id, &err).await {
                        return Ok(BinanceLeadFetchResult {
                            positions: cached,
                            recalibrated: false,
                        });
                    }
                }
                return Err(err);
            }
        };

        let closed = parse_position_history(&pos_hist_data);
        self.closed_history_cache
            .write()
            .await
            .insert(portfolio_id.clone(), (Instant::now(), closed.clone()));
        apply_shadow_reconciliation(&mut ledger, &orders, &closed);
        self.save_ledger(&portfolio_id, &ledger).await;

        let dtos = shadow_positions_to_dtos(&ledger);
        let now = Instant::now();
        {
            let mut guard = self.poll_cache.lock().await;
            if let Some(entry) = guard.get_mut(&portfolio_id) {
                entry.last_fetch_at = now;
                entry.last_full_reconcile_at = now;
                if detail_fetched_now {
                    entry.last_detail_fetch_at = now;
                }
                entry.last_positions = dtos.clone();
                entry.backoff_until = None;
                entry.consecutive_429 = 0;
            } else {
                guard.insert(
                    portfolio_id,
                    PortfolioPollCache {
                        last_fetch_at: now,
                        last_full_reconcile_at: now,
                        last_detail_fetch_at: now,
                        last_positions: dtos.clone(),
                        backoff_until: None,
                        consecutive_429: 0,
                    },
                );
            }
        }

        if ledger.drift_flag && fail_closed {
            return Err(AppError::upstream(
                503,
                format!(
                    "Binance shadow ledger drift: {}",
                    ledger.drift_reason.as_deref().unwrap_or("unknown")
                ),
            ));
        }

        Ok(BinanceLeadFetchResult {
            positions: dtos,
            recalibrated,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_portfolio_id_variants() {
        assert_eq!(
            extract_portfolio_id("5075281354358777856"),
            Some("5075281354358777856".to_string())
        );
        assert_eq!(
            extract_portfolio_id("https://www.binance.com/zh-CN/copy-trading/lead-details/5365500429297838337?timeRange=30D"),
            Some("5365500429297838337".to_string())
        );
        assert_eq!(
            extract_portfolio_id("https://www.binance.com/en/copy-trading/lead-details/5075281354358777856"),
            Some("5075281354358777856".to_string())
        );
        assert_eq!(
            extract_portfolio_id("https://example.com/?portfolioId=5075281354358777856&x=1"),
            Some("5075281354358777856".to_string())
        );
        assert_eq!(extract_portfolio_id("invalid-input"), None);
    }

    #[test]
    fn test_parse_lead_positions_filters_zero_and_normalizes() {
        let data = json!([
            {
                "symbol": "BTCUSDT",
                "positionAmount": "0.0",
                "positionSide": "LONG",
                "entryPrice": "90000",
                "leverage": 10
            },
            {
                "symbol": "1000PEPEUSDT",
                "positionAmount": "-5000",
                "positionSide": "SHORT",
                "entryPrice": "0.0185",
                "leverage": 5,
                "isolated": true
            }
        ]);
        let parsed = parse_lead_positions(&data, 1735300000000);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].sub_pos_id, "bn_1000PEPEUSDT_short");
        assert_eq!(parsed[0].inst_id, "1000PEPEUSDT");
        assert_eq!(parsed[0].pos_side, "short");
        assert_eq!(parsed[0].margin_mode, "isolated");
        assert_eq!(parsed[0].raw_data["pos"], "5000");
    }

    #[test]
    fn test_parse_lead_margin_balance_ignores_aum() {
        let with_aum_only = json!({ "aum": "3500000.00", "positionShow": true });
        assert_eq!(parse_lead_margin_balance(&with_aum_only), None);

        let with_both = json!({
            "aum": "3500000.00",
            "marginBalance": "12450.75",
            "positionShow": true
        });
        assert_eq!(
            parse_lead_margin_balance(&with_both),
            Some(Decimal::from_str("12450.75").unwrap())
        );

        let zero_bal = json!({ "marginBalance": "0" });
        assert_eq!(parse_lead_margin_balance(&zero_bal), None);
    }

    #[test]
    fn test_shadow_ledger_cold_start_reconcile_and_drift() {
        let mut st = ShadowLedgerState::default();
        let closed = vec![LeadClosedPositionItem {
            symbol: "BTCUSDT".to_string(),
            pos_side: "short".to_string(),
            closed_ms: 10_000,
            leverage: Decimal::from(5),
            ..Default::default()
        }];
        let orders = vec![
            // Historical close before closed_ms -> ignored on cold start
            LeadOrderItem {
                symbol: "BTCUSDT".to_string(),
                side: "BUY".to_string(),
                position_side: "SHORT".to_string(),
                executed_qty: Decimal::from(1),
                avg_price: Decimal::from(91000),
                total_pnl: Decimal::from(100),
                order_time: 9_000,
                order_update_time: 9_000,
            },
            // New short open after last closed_ms
            LeadOrderItem {
                symbol: "BTCUSDT".to_string(),
                side: "SELL".to_string(),
                position_side: "SHORT".to_string(),
                executed_qty: Decimal::from(2),
                avg_price: Decimal::from(95000),
                total_pnl: Decimal::ZERO,
                order_time: 20_000,
                order_update_time: 20_000,
            },
            // Weighted-average add
            LeadOrderItem {
                symbol: "BTCUSDT".to_string(),
                side: "SELL".to_string(),
                position_side: "SHORT".to_string(),
                executed_qty: Decimal::from(2),
                avg_price: Decimal::from(97000),
                total_pnl: Decimal::ZERO,
                order_time: 30_000,
                order_update_time: 30_000,
            },
        ];

        apply_shadow_reconciliation(&mut st, &orders, &closed);
        assert!(st.initialized);
        assert!(!st.drift_flag);
        let pos = st.positions.get("BTCUSDT_short").unwrap();
        assert_eq!(pos.qty, Decimal::from(4));
        assert_eq!(pos.avg_price, Decimal::from(96000));
        assert_eq!(pos.last_fill_price, Some(Decimal::from(96000)));

        // Partial reduce
        let reduce = vec![LeadOrderItem {
            symbol: "BTCUSDT".to_string(),
            side: "BUY".to_string(),
            position_side: "SHORT".to_string(),
            executed_qty: Decimal::from(1),
            avg_price: Decimal::from(94000),
            total_pnl: Decimal::from(2000),
            order_time: 40_000,
            order_update_time: 40_000,
        }];
        apply_shadow_reconciliation(&mut st, &reduce, &closed);
        assert!(!st.drift_flag);
        assert_eq!(st.positions.get("BTCUSDT_short").unwrap().qty, Decimal::from(3));
        assert_eq!(
            st.positions.get("BTCUSDT_short").unwrap().last_fill_price,
            Some(Decimal::from(94000))
        );

        // Existing open position with stale leverage=1 gets backfilled when position-history updates
        st.positions.get_mut("BTCUSDT_short").unwrap().leverage = Decimal::ONE;
        let closed_10x = vec![LeadClosedPositionItem {
            symbol: "BTCUSDT".to_string(),
            pos_side: "short".to_string(),
            closed_ms: 10_000,
            leverage: Decimal::from(10),
            ..Default::default()
        }];
        apply_shadow_reconciliation(&mut st, &[], &closed_10x);
        assert_eq!(
            st.positions.get("BTCUSDT_short").unwrap().leverage,
            Decimal::from(10)
        );

        // Over-reduce sets drift_flag in incremental mode
        let bad_reduce = vec![LeadOrderItem {
            symbol: "BTCUSDT".to_string(),
            side: "BUY".to_string(),
            position_side: "SHORT".to_string(),
            executed_qty: Decimal::from(5),
            avg_price: Decimal::from(94000),
            total_pnl: Decimal::from(1000),
            order_time: 50_000,
            order_update_time: 50_000,
        }];
        apply_shadow_reconciliation(&mut st, &bad_reduce, &closed);
        assert!(st.drift_flag);
        assert!(!st.positions.contains_key("BTCUSDT_short"));
    }

    #[test]
    fn test_shadow_ledger_v2_fingerprint_idempotent_and_legacy_v1_detection() {
        let a = LeadOrderItem {
            symbol: "BTCUSDT".to_string(),
            side: "SELL".to_string(),
            position_side: "SHORT".to_string(),
            executed_qty: Decimal::from_str("142.883000000001").unwrap(),
            avg_price: Decimal::from_str("49726.5565224").unwrap(),
            total_pnl: Decimal::ZERO,
            order_time: 100_000,
            order_update_time: 100_050,
        };
        let b = LeadOrderItem {
            symbol: "BTCUSDT".to_string(),
            side: "SELL".to_string(),
            position_side: "SHORT".to_string(),
            executed_qty: Decimal::from_str("142.883").unwrap(),
            avg_price: Decimal::from_str("49726.556522").unwrap(),
            total_pnl: Decimal::ZERO,
            order_time: 100_000,
            order_update_time: 100_050,
        };
        assert!(a.fingerprint().starts_with("v2|"));
        assert_eq!(a.fingerprint(), b.fingerprint());

        // Empty uninitialized or empty initialized state is NOT legacy v1
        assert!(!is_legacy_v1_shadow_ledger(&ShadowLedgerState::default()));
        let empty_init = ShadowLedgerState {
            initialized: true,
            position_show: false,
            ..Default::default()
        };
        assert!(!is_legacy_v1_shadow_ledger(&empty_init));

        // Legacy v1 state with non-v2 fingerprint triggers recalibration detection
        let legacy = ShadowLedgerState {
            initialized: true,
            position_show: false,
            last_order_time: 100_000,
            seen_fingerprints: vec!["BTCUSDT|SELL|SHORT|100000|142.883000000001|49726.5565224".to_string()],
            ..Default::default()
        };
        assert!(is_legacy_v1_shadow_ledger(&legacy));

        // Replaying overlapping orders under v2 never double-counts
        let mut st = ShadowLedgerState::default();
        apply_shadow_reconciliation(&mut st, &[a], &[]);
        assert!(!is_legacy_v1_shadow_ledger(&st));
        assert_eq!(st.last_order_time, 100_050);
        apply_shadow_reconciliation(&mut st, &[b], &[]);
        assert_eq!(
            st.positions.get("BTCUSDT_short").unwrap().qty,
            Decimal::from_str("142.883").unwrap()
        );
    }

    #[test]
    fn test_shadow_ledger_absorbs_confirmed_close_fills_after_position_history_pruned() {
        let mut st = ShadowLedgerState {
            position_show: false,
            initialized: true,
            last_order_time: 1_798_374_345_990,
            seen_fingerprints: vec!["v2|BTCUSDT|SELL|SHORT|1798374345987|71.179|49761.90644".to_string()],
            positions: HashMap::new(), // Simulates BTCUSDT_short already pruned by position-history
            drift_flag: false,
            drift_reason: None,
        };
        let closed = vec![LeadClosedPositionItem {
            symbol: "BTCUSDT".to_string(),
            pos_side: "short".to_string(),
            closed_ms: 1_798_607_252_274,
            leverage: Decimal::from(10),
            ..Default::default()
        }];
        let orders = vec![
            LeadOrderItem {
                symbol: "BTCUSDT".to_string(),
                side: "BUY".to_string(),
                position_side: "SHORT".to_string(),
                executed_qty: Decimal::from_str("60").unwrap(),
                avg_price: Decimal::from_str("48231.0816").unwrap(),
                total_pnl: Decimal::from_str("88257.87605027").unwrap(),
                order_time: 1_798_607_252_266,
                order_update_time: 1_798_607_252_268,
            },
            LeadOrderItem {
                symbol: "BTCUSDT".to_string(),
                side: "BUY".to_string(),
                position_side: "SHORT".to_string(),
                executed_qty: Decimal::from_str("60").unwrap(),
                avg_price: Decimal::from_str("48244.56838").unwrap(),
                total_pnl: Decimal::from_str("87448.66905044").unwrap(),
                order_time: 1_798_607_252_267,
                order_update_time: 1_798_607_252_269,
            },
            LeadOrderItem {
                symbol: "BTCUSDT".to_string(),
                side: "BUY".to_string(),
                position_side: "SHORT".to_string(),
                executed_qty: Decimal::from_str("60").unwrap(),
                avg_price: Decimal::from_str("48249.89293").unwrap(),
                total_pnl: Decimal::from_str("87129.19645157").unwrap(),
                order_time: 1_798_607_252_270,
                order_update_time: 1_798_607_252_272,
            },
            LeadOrderItem {
                symbol: "BTCUSDT".to_string(),
                side: "BUY".to_string(),
                position_side: "SHORT".to_string(),
                executed_qty: Decimal::from_str("57.217").unwrap(),
                avg_price: Decimal::from_str("48249.67562").unwrap(),
                total_pnl: Decimal::from_str("83100.28736031").unwrap(),
                order_time: 1_798_607_252_273,
                order_update_time: 1_798_607_252_273,
            },
            LeadOrderItem {
                symbol: "BTCUSDT".to_string(),
                side: "BUY".to_string(),
                position_side: "SHORT".to_string(),
                executed_qty: Decimal::from_str("60").unwrap(),
                avg_price: Decimal::from_str("48249.97089").unwrap(),
                total_pnl: Decimal::from_str("87124.51875157").unwrap(),
                order_time: 1_798_607_252_274,
                order_update_time: 1_798_607_252_274,
            },
            LeadOrderItem {
                symbol: "ZECUSDT".to_string(),
                side: "BUY".to_string(),
                position_side: "LONG".to_string(),
                executed_qty: Decimal::from_str("558.659").unwrap(),
                avg_price: Decimal::from_str("894.76399").unwrap(),
                total_pnl: Decimal::ZERO,
                order_time: 1_798_607_372_453,
                order_update_time: 1_798_607_372_460,
            },
            LeadOrderItem {
                symbol: "ZECUSDT".to_string(),
                side: "BUY".to_string(),
                position_side: "LONG".to_string(),
                executed_qty: Decimal::from_str("488.986").unwrap(),
                avg_price: Decimal::from_str("907.38649").unwrap(),
                total_pnl: Decimal::ZERO,
                order_time: 1_798_607_580_873,
                order_update_time: 1_798_607_580_874,
            },
        ];

        apply_shadow_reconciliation(&mut st, &orders, &closed);
        assert!(!st.drift_flag, "confirmed close fills should not trigger drift: {:?}", st.drift_reason);
        assert_eq!(st.positions.len(), 1);
        let zec = st.positions.get("ZECUSDT_long").expect("ZECUSDT_long must be opened");
        assert_eq!(zec.qty, Decimal::from_str("1047.645").unwrap());
        assert_eq!(st.last_order_time, 1_798_607_580_874);

        // An untracked reduce/close WITHOUT matching position-history close must still fail closed.
        let unclosed_reduce = vec![LeadOrderItem {
            symbol: "ETHUSDT".to_string(),
            side: "SELL".to_string(),
            position_side: "LONG".to_string(),
            executed_qty: Decimal::from_str("10").unwrap(),
            avg_price: Decimal::from_str("3000").unwrap(),
            total_pnl: Decimal::from_str("200").unwrap(),
            order_time: 1_798_607_600_000,
            order_update_time: 1_798_607_600_000,
        }];
        apply_shadow_reconciliation(&mut st, &unclosed_reduce, &closed);
        assert!(st.drift_flag);
    }

    #[test]
    fn test_parse_position_history_and_closed_pnl_enrichment() {
        let data = json!({
            "list": [
                {
                    "id": 1798366258891i64,
                    "positionId": "1189510733434028032",
                    "symbol": "BTCUSDT",
                    "opened": 1798366258891i64,
                    "closed": 1798607252274i64,
                    "avgCost": 49702.04620597,
                    "avgClosePrice": 48244.99446364,
                    "closingPnl": 430260.81449243,
                    "maxOpenInterest": 297.217,
                    "closedVolume": 297.217,
                    "isolated": "Cross",
                    "side": "Short",
                    "status": "All Closed",
                    "updateTime": 1798607252274i64,
                    "leverage": "10",
                    "roi": "0.29126203"
                },
                {
                    "symbol": "BTCUSDT",
                    "opened": 1797000000000i64,
                    "closed": 1797100000000i64,
                    "avgCost": "50000",
                    "avgClosePrice": "51000",
                    "closingPnl": "-1000",
                    "closedVolume": "1",
                    "side": "Short",
                    "leverage": "5",
                    "roi": "-0.1"
                }
            ]
        });

        let parsed = parse_position_history(&data);
        assert_eq!(parsed.len(), 2);
        let first = &parsed[0];
        assert_eq!(first.symbol, "BTCUSDT");
        assert_eq!(first.pos_side, "short");
        assert_eq!(first.opened_ms, 1798366258891i64);
        assert_eq!(first.closed_ms, 1798607252274i64);
        assert_eq!(
            first.avg_cost,
            Decimal::from_str("49702.04620597").unwrap()
        );
        assert_eq!(
            first.avg_close_price,
            Decimal::from_str("48244.99446364").unwrap()
        );
        assert_eq!(
            first.closing_pnl,
            Some(Decimal::from_str("430260.81449243").unwrap())
        );
        assert_eq!(
            first.closed_volume,
            Decimal::from_str("297.217").unwrap()
        );
        assert_eq!(
            first.roi,
            Some(Decimal::from_str("0.29126203").unwrap())
        );
        assert_eq!(first.leverage, Decimal::from(10));

        let mut pos = crate::models::TraderPosition {
            id: 1,
            trader_id: 1,
            sub_pos_id: "bn_BTCUSDT_short".to_string(),
            inst_id: "BTCUSDT".to_string(),
            pos_side: "short".to_string(),
            open_avg_px: Decimal::from_str("49702.04620597").unwrap(),
            open_time: 1798366258891i64 + 5_000,
            sub_pos_status: "closed".to_string(),
            margin_mode: "cross".to_string(),
            leverage: Decimal::ONE,
            raw_data: json!({ "pos": "297.217", "source": "binance_lead" }),
            created_at: chrono::DateTime::from_timestamp_millis(1798366258891i64).unwrap(),
            updated_at: chrono::DateTime::from_timestamp_millis(1798607252274i64).unwrap(),
        };

        let matched = match_closed_position(&pos, &parsed).expect("must match nearest opened_ms");
        assert_eq!(matched.closed_ms, 1798607252274i64);
        assert!(apply_closed_history_to_position(&mut pos, matched));
        assert_eq!(pos.leverage, Decimal::from(10));
        assert_eq!(pos.raw_data["upl"], "430260.8145");
        assert_eq!(pos.raw_data["pnl"], "430260.8145");
        assert_eq!(pos.raw_data["uplRatio"], "0.291262");
        assert_eq!(pos.raw_data["margin"], "1477229.31");
        assert_eq!(pos.raw_data["closePx"], "48244.994464");
        assert_eq!(pos.raw_data["markPx"], "48244.994464");
        assert_eq!(pos.raw_data["posCcy"], "BTC");
        assert_eq!(pos.raw_data["closedTime"], 1798607252274i64);
        assert!(pos.raw_data.get("pnlEstimated").is_none());

        // Second application is idempotent (no further mutations)
        assert!(!apply_closed_history_to_position(&mut pos, matched));

        // Tier 2 fallback: match by updated_at when opened_ms differs significantly (e.g. tracker started after open)
        let mut tier2_pos = pos.clone();
        tier2_pos.open_time = 1798366258891i64 + 7_200_000;
        tier2_pos.updated_at =
            chrono::DateTime::from_timestamp_millis(1798607252274i64 + 30_000).unwrap();
        let matched_t2 =
            match_closed_position(&tier2_pos, &parsed).expect("tier2 must match by updated_at");
        assert_eq!(matched_t2.closed_ms, 1798607252274i64);
    }

    #[test]
    fn test_shadow_ledger_last_fill_price_on_separate_add_and_reduce() {
        let mut st = ShadowLedgerState::default();
        let open = vec![LeadOrderItem {
            symbol: "BTCUSDT".to_string(),
            side: "SELL".to_string(),
            position_side: "SHORT".to_string(),
            executed_qty: Decimal::from(2),
            avg_price: Decimal::from(95000),
            total_pnl: Decimal::ZERO,
            order_time: 20_000,
            order_update_time: 20_000,
        }];
        apply_shadow_reconciliation(&mut st, &open, &[]);
        let dtos1 = shadow_positions_to_dtos(&st);
        assert_eq!(dtos1[0].raw_data["lastFillPx"], "95000");

        let add = vec![LeadOrderItem {
            symbol: "BTCUSDT".to_string(),
            side: "SELL".to_string(),
            position_side: "SHORT".to_string(),
            executed_qty: Decimal::from(2),
            avg_price: Decimal::from(97000),
            total_pnl: Decimal::ZERO,
            order_time: 30_000,
            order_update_time: 30_000,
        }];
        apply_shadow_reconciliation(&mut st, &add, &[]);
        let pos = st.positions.get("BTCUSDT_short").unwrap();
        assert_eq!(pos.avg_price, Decimal::from(96000));
        assert_eq!(pos.last_fill_price, Some(Decimal::from(97000)));
        let dtos2 = shadow_positions_to_dtos(&st);
        assert_eq!(dtos2[0].raw_data["lastFillPx"], "97000");

        let reduce = vec![LeadOrderItem {
            symbol: "BTCUSDT".to_string(),
            side: "BUY".to_string(),
            position_side: "SHORT".to_string(),
            executed_qty: Decimal::from(1),
            avg_price: Decimal::from(94000),
            total_pnl: Decimal::from(2000),
            order_time: 40_000,
            order_update_time: 40_000,
        }];
        apply_shadow_reconciliation(&mut st, &reduce, &[]);
        let pos_after = st.positions.get("BTCUSDT_short").unwrap();
        assert_eq!(pos_after.avg_price, Decimal::from(96000));
        assert_eq!(pos_after.last_fill_price, Some(Decimal::from(94000)));
        let dtos3 = shadow_positions_to_dtos(&st);
        assert_eq!(dtos3[0].raw_data["lastFillPx"], "94000");
    }

    #[test]
    fn test_shadow_ledger_uses_order_update_time_for_resting_limit_fills() {
        let mut st = ShadowLedgerState::default();
        // Resting LIMIT placed before closed_ms (1_798_607_200_000) but filled after -> must NOT be skipped
        let closed = vec![LeadClosedPositionItem {
            symbol: "ZECUSDT".to_string(),
            pos_side: "long".to_string(),
            closed_ms: 1_798_607_200_000,
            leverage: Decimal::from(5),
            ..Default::default()
        }];
        let open = vec![LeadOrderItem {
            symbol: "ZECUSDT".to_string(),
            side: "BUY".to_string(),
            position_side: "LONG".to_string(),
            executed_qty: Decimal::from(10),
            avg_price: Decimal::from(900),
            total_pnl: Decimal::ZERO,
            order_time: 1_798_607_000_000,
            order_update_time: 1_798_607_500_000,
        }];
        apply_shadow_reconciliation(&mut st, &open, &closed);
        let pos = st
            .positions
            .get("ZECUSDT_long")
            .expect("limit filled after closed_ms must be kept");
        assert_eq!(pos.open_time, 1_798_607_500_000);
        assert_eq!(pos.last_update_time, 1_798_607_500_000);

        // Real resting LIMIT add sample: placed 16:04:34, filled 16:24:51 (~20 min later)
        let add = vec![LeadOrderItem {
            symbol: "ZECUSDT".to_string(),
            side: "BUY".to_string(),
            position_side: "LONG".to_string(),
            executed_qty: Decimal::from_str("35.312").unwrap(),
            avg_price: Decimal::from_str("952.37445").unwrap(),
            total_pnl: Decimal::ZERO,
            order_time: 1_798_617_874_837,
            order_update_time: 1_798_619_091_042,
        }];
        apply_shadow_reconciliation(&mut st, &add, &closed);
        let pos2 = st.positions.get("ZECUSDT_long").unwrap();
        assert_eq!(pos2.last_update_time, 1_798_619_091_042);
        let dtos = shadow_positions_to_dtos(&st);
        assert_eq!(dtos[0].raw_data["uTime"], "1798619091042");
    }
}
