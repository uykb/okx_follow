use std::{collections::HashMap, str::FromStr};

use chrono::Utc;
use rust_decimal::Decimal;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::models::{StandardPositionDTO, TraderPosition};

#[derive(Clone, Debug)]
pub struct ChangeEventItem {
    pub event_type: String,
    pub sub_pos_id: String,
    pub inst_id: String,
    pub pos_side: String,
    pub trigger_price: Decimal,
    pub current_price: Option<Decimal>,
    pub open_time: i64,
    pub dedup_id: String,
    pub pos_size: Option<Decimal>,
    pub delta_size: Option<Decimal>,
    pub raw_data: Value,
}

pub struct ChangeDetector;

fn parse_raw_price(raw: &Value, keys: &[&str]) -> Option<Decimal> {
    for k in keys {
        let Some(v) = raw.get(*k) else {
            continue;
        };
        let dec = if let Some(s) = v.as_str() {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Decimal::from_str(trimmed).ok()
            }
        } else if let Some(i) = v.as_i64() {
            Some(Decimal::from(i))
        } else if let Some(u) = v.as_u64() {
            Some(Decimal::from(u))
        } else if v.is_number() {
            Decimal::from_str(&v.to_string()).ok()
        } else {
            None
        };
        if let Some(d) = dec.filter(|&d| d > Decimal::ZERO) {
            return Some(d);
        }
    }
    None
}

fn derive_marginal_add_price(
    prev_size: Decimal,
    prev_px: Decimal,
    cur_size: Decimal,
    cur_px: Decimal,
    mark_px: Option<Decimal>,
) -> Option<Decimal> {
    if cur_size <= prev_size
        || prev_size <= Decimal::ZERO
        || prev_px <= Decimal::ZERO
        || cur_px <= Decimal::ZERO
    {
        return None;
    }
    let delta_qty = cur_size - prev_size;
    let implied = ((cur_size * cur_px) - (prev_size * prev_px)) / delta_qty;
    if implied <= Decimal::ZERO {
        return None;
    }
    let ref_px = mark_px.filter(|&p| p > Decimal::ZERO).unwrap_or(cur_px);
    let min_ok = ref_px * Decimal::from_str("0.5").unwrap();
    let max_ok = ref_px * Decimal::from(2);
    if implied < min_ok || implied > max_ok {
        return None;
    }
    Some(implied.round_dp(6).normalize())
}

impl ChangeDetector {
    pub fn generate_dedup_id(
        trader_id: i64,
        sub_pos_id: &str,
        event_type: &str,
        timestamp_or_state: &str,
    ) -> String {
        let raw_key = format!("{trader_id}:{sub_pos_id}:{event_type}:{timestamp_or_state}");
        let mut hasher = Sha256::new();
        hasher.update(raw_key.as_bytes());
        hex::encode(hasher.finalize())
    }

    pub fn extract_pos_size(raw: &Value, fallback_size: Option<Decimal>) -> Decimal {
        let val = raw.get("pos").or_else(|| raw.get("subPos"));
        if let Some(v) = val {
            if let Some(s) = v.as_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    if let Ok(d) = Decimal::from_str(trimmed) {
                        return d.abs();
                    }
                }
            } else if let Some(i) = v.as_i64() {
                return Decimal::from(i.abs());
            } else if let Some(u) = v.as_u64() {
                return Decimal::from(u);
            } else if v.is_number() {
                if let Ok(d) = Decimal::from_str(&v.to_string()) {
                    return d.abs();
                }
            }
        }
        fallback_size.map(|d| d.abs()).unwrap_or(Decimal::ZERO)
    }

    pub fn detect_changes(
        trader_id: i64,
        previous_positions: &HashMap<String, TraderPosition>,
        current_positions: &[StandardPositionDTO],
    ) -> (Vec<ChangeEventItem>, Vec<String>) {
        let mut events = Vec::new();
        let mut closed_sub_pos_ids = Vec::new();
        let current_map: HashMap<&str, &StandardPositionDTO> = current_positions
            .iter()
            .map(|p| (p.sub_pos_id.as_str(), p))
            .collect();
        let now_ms = Utc::now().timestamp_millis();

        for cur_pos in current_positions {
            if let Some(prev_pos) = previous_positions.get(&cur_pos.sub_pos_id) {
                let prev_size = Self::extract_pos_size(&prev_pos.raw_data, None);
                let cur_size = Self::extract_pos_size(&cur_pos.raw_data, cur_pos.pos_size);

                let prev_px = prev_pos.open_avg_px;
                let cur_px = cur_pos.open_avg_px;
                let px_diff = (cur_px - prev_px).abs();
                let px_tol = Decimal::from_str("0.0001").unwrap();
                let size_diff = (cur_size - prev_size).abs();
                let size_tol = (prev_size * Decimal::from_str("0.000001").unwrap())
                    .max(Decimal::from_str("0.00000001").unwrap());
                let side_changed = !prev_pos.pos_side.eq_ignore_ascii_case(&cur_pos.pos_side);

                let event_type = if cur_size > Decimal::ZERO && prev_size > Decimal::ZERO {
                    if cur_size > prev_size && size_diff > size_tol {
                        Some("ADD")
                    } else if cur_size < prev_size && size_diff > size_tol {
                        Some("REDUCE")
                    } else if side_changed || px_diff > px_tol {
                        Some("UPDATE")
                    } else {
                        None
                    }
                } else if side_changed || px_diff > px_tol {
                    Some("UPDATE")
                } else {
                    None
                };

                if let Some(ev_type) = event_type {
                    let state_str = format!("{cur_size}:{cur_px}");
                    let dedup_id =
                        Self::generate_dedup_id(trader_id, &cur_pos.sub_pos_id, ev_type, &state_str);

                    let mut event_raw = match cur_pos.raw_data.clone() {
                        Value::Object(m) => m,
                        _ => serde_json::Map::new(),
                    };
                    event_raw.insert("prev_size".to_string(), json!(prev_size.to_string()));
                    event_raw.insert("cur_size".to_string(), json!(cur_size.to_string()));
                    event_raw.insert("open_time_ms".to_string(), json!(cur_pos.open_time));
                    if cur_pos.leverage > Decimal::ZERO {
                        event_raw.insert(
                            "trader_leverage".to_string(),
                            json!(cur_pos.leverage.normalize().to_string()),
                        );
                    }

                    let u_time_ms = cur_pos
                        .raw_data
                        .get("uTime")
                        .and_then(|v| {
                            v.as_i64().or_else(|| {
                                v.as_str()
                                    .and_then(|s| s.split('.').next())
                                    .and_then(|h| h.trim().parse::<i64>().ok())
                            })
                        })
                        .unwrap_or(0);
                    let signal_ms = if u_time_ms > 0 { u_time_ms } else { now_ms };
                    event_raw.insert("signal_time_ms".to_string(), json!(signal_ms));

                    let delta = if cur_size > Decimal::ZERO && prev_size > Decimal::ZERO {
                        Some((cur_size - prev_size).abs())
                    } else {
                        None
                    };

                    let (trigger_price, trigger_price_source) = match ev_type {
                        "ADD" => {
                            if let Some(lfp) = parse_raw_price(&cur_pos.raw_data, &["lastFillPx"]) {
                                (lfp, "last_fill")
                            } else if let Some(mpx) = derive_marginal_add_price(
                                prev_size,
                                prev_px,
                                cur_size,
                                cur_px,
                                cur_pos.mark_px,
                            ) {
                                (mpx, "marginal_avg")
                            } else if let Some(mk) = cur_pos.mark_px.filter(|&p| p > Decimal::ZERO)
                            {
                                (mk, "mark_px")
                            } else {
                                (cur_pos.open_avg_px, "open_avg_fallback")
                            }
                        }
                        "REDUCE" => {
                            if let Some(lfp) = parse_raw_price(&cur_pos.raw_data, &["lastFillPx"]) {
                                (lfp, "last_fill")
                            } else if let Some(mk) = cur_pos
                                .mark_px
                                .filter(|&p| p > Decimal::ZERO)
                                .or_else(|| {
                                    parse_raw_price(&cur_pos.raw_data, &["markPx", "last"])
                                })
                            {
                                (mk, "mark_px")
                            } else {
                                (cur_pos.open_avg_px, "open_avg_fallback")
                            }
                        }
                        _ => (cur_pos.open_avg_px, "open_avg"),
                    };
                    let clean_trigger = trigger_price.round_dp(6).normalize();
                    event_raw.insert(
                        "open_avg_px".to_string(),
                        json!(cur_pos.open_avg_px.normalize().to_string()),
                    );
                    event_raw.insert(
                        "trigger_price_source".to_string(),
                        json!(trigger_price_source),
                    );

                    events.push(ChangeEventItem {
                        event_type: ev_type.to_string(),
                        sub_pos_id: cur_pos.sub_pos_id.clone(),
                        inst_id: cur_pos.inst_id.clone(),
                        pos_side: cur_pos.pos_side.clone(),
                        trigger_price: clean_trigger,
                        current_price: cur_pos.mark_px.filter(|&p| p > Decimal::ZERO),
                        open_time: cur_pos.open_time,
                        dedup_id,
                        pos_size: Some(cur_size),
                        delta_size: delta,
                        raw_data: Value::Object(event_raw),
                    });
                }
            } else {
                let same_side_existing: Vec<&TraderPosition> = previous_positions
                    .values()
                    .filter(|p| {
                        p.inst_id == cur_pos.inst_id
                            && p.pos_side.eq_ignore_ascii_case(&cur_pos.pos_side)
                    })
                    .collect();
                let existing_count = same_side_existing.len();
                let is_subpos_add = existing_count > 0;
                let ev_type = if is_subpos_add { "ADD" } else { "OPEN" };
                let prev_total_size: Decimal = same_side_existing
                    .iter()
                    .map(|p| Self::extract_pos_size(&p.raw_data, None))
                    .sum();

                let dedup_id = Self::generate_dedup_id(
                    trader_id,
                    &cur_pos.sub_pos_id,
                    ev_type,
                    &cur_pos.open_time.to_string(),
                );

                let mut event_raw = match cur_pos.raw_data.clone() {
                    Value::Object(m) => m,
                    _ => serde_json::Map::new(),
                };
                event_raw.insert("existing_count".to_string(), json!(existing_count));
                event_raw.insert("is_subpos_add".to_string(), json!(is_subpos_add));
                event_raw.insert("prev_total_size".to_string(), json!(prev_total_size.to_string()));
                event_raw.insert("open_time_ms".to_string(), json!(cur_pos.open_time));
                if cur_pos.leverage > Decimal::ZERO {
                    event_raw.insert(
                        "trader_leverage".to_string(),
                        json!(cur_pos.leverage.normalize().to_string()),
                    );
                }
                let signal_ms = if cur_pos.open_time > 0 {
                    cur_pos.open_time
                } else {
                    now_ms
                };
                event_raw.insert("signal_time_ms".to_string(), json!(signal_ms));

                events.push(ChangeEventItem {
                    event_type: ev_type.to_string(),
                    sub_pos_id: cur_pos.sub_pos_id.clone(),
                    inst_id: cur_pos.inst_id.clone(),
                    pos_side: cur_pos.pos_side.clone(),
                    trigger_price: cur_pos.open_avg_px,
                    current_price: cur_pos.mark_px.filter(|&p| p > Decimal::ZERO),
                    open_time: cur_pos.open_time,
                    dedup_id,
                    pos_size: cur_pos.pos_size,
                    delta_size: if is_subpos_add {
                        cur_pos.pos_size
                    } else {
                        None
                    },
                    raw_data: Value::Object(event_raw),
                });
            }
        }

        for (sub_pos_id, prev_pos) in previous_positions {
            if !current_map.contains_key(sub_pos_id.as_str()) {
                let prev_size = Self::extract_pos_size(&prev_pos.raw_data, None);
                let close_cycle_key = format!(
                    "{}:{}:{}",
                    prev_pos.open_time,
                    prev_pos.updated_at.timestamp_millis(),
                    prev_size
                );
                let dedup_id = Self::generate_dedup_id(
                    trader_id,
                    sub_pos_id,
                    "CLOSE",
                    &close_cycle_key,
                );
                let (trigger_price, current_price, trigger_price_source) =
                    if let Some(px) = parse_raw_price(
                        &prev_pos.raw_data,
                        &["closePx", "avgClosePrice", "markPx", "last"],
                    ) {
                        let clean = px.round_dp(6).normalize();
                        (clean, Some(clean), "last_mark")
                    } else {
                        (prev_pos.open_avg_px, None, "open_avg_fallback")
                    };
                let mut close_raw = match prev_pos.raw_data.clone() {
                    Value::Object(m) => m,
                    _ => serde_json::Map::new(),
                };
                close_raw.insert(
                    "open_avg_px".to_string(),
                    json!(prev_pos.open_avg_px.normalize().to_string()),
                );
                close_raw.insert(
                    "trigger_price_source".to_string(),
                    json!(trigger_price_source),
                );
                events.push(ChangeEventItem {
                    event_type: "CLOSE".to_string(),
                    sub_pos_id: sub_pos_id.clone(),
                    inst_id: prev_pos.inst_id.clone(),
                    pos_side: prev_pos.pos_side.clone(),
                    trigger_price,
                    current_price,
                    open_time: prev_pos.open_time,
                    dedup_id,
                    pos_size: Some(prev_size),
                    delta_size: Some(prev_size),
                    raw_data: Value::Object(close_raw),
                });
                closed_sub_pos_ids.push(sub_pos_id.clone());
            }
        }

        (events, closed_sub_pos_ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_prev(size: &str, px: &str) -> TraderPosition {
        let now = Utc::now();
        TraderPosition {
            id: 1,
            trader_id: 1,
            sub_pos_id: "bn_BTCUSDT_short".to_string(),
            inst_id: "BTCUSDT".to_string(),
            pos_side: "short".to_string(),
            open_avg_px: Decimal::from_str(px).unwrap(),
            open_time: 1_700_000_000_000,
            sub_pos_status: "open".to_string(),
            margin_mode: "cross".to_string(),
            leverage: Decimal::from(10),
            raw_data: json!({ "pos": size }),
            created_at: now,
            updated_at: now,
        }
    }

    fn make_cur(size: &str, px: &str) -> StandardPositionDTO {
        let qty = Decimal::from_str(size).unwrap();
        StandardPositionDTO {
            sub_pos_id: "bn_BTCUSDT_short".to_string(),
            inst_id: "BTCUSDT".to_string(),
            pos_side: "short".to_string(),
            open_avg_px: Decimal::from_str(px).unwrap(),
            open_time: 1_700_000_000_000,
            sub_pos_status: "open".to_string(),
            margin_mode: "cross".to_string(),
            leverage: Decimal::from(10),
            mark_px: None,
            unrealized_pnl: None,
            pos_size: Some(qty),
            raw_data: json!({ "pos": size }),
        }
    }

    #[test]
    fn test_size_epsilon_suppresses_float_cleanup_noise() {
        let mut prev = HashMap::new();
        prev.insert(
            "bn_BTCUSDT_short".to_string(),
            make_prev("297.2169999999999386446347654", "49702.046204"),
        );
        let cur_noise = make_cur("297.217", "49702.046204");
        let (evs, closed) = ChangeDetector::detect_changes(1, &prev, &[cur_noise]);
        assert!(evs.is_empty());
        assert!(closed.is_empty());

        let cur_real_add = make_cur("300.0", "49702.046204");
        let (evs_add, _) = ChangeDetector::detect_changes(1, &prev, &[cur_real_add]);
        assert_eq!(evs_add.len(), 1);
        assert_eq!(evs_add[0].event_type, "ADD");
    }

    #[test]
    fn test_trigger_prices_for_add_reduce_and_close() {
        // 1. ADD with lastFillPx prefers exact last fill price
        let mut prev = HashMap::new();
        prev.insert("bn_BTCUSDT_short".to_string(), make_prev("2", "95000"));
        let mut cur_with_fill = make_cur("4", "96000");
        cur_with_fill.raw_data = json!({ "pos": "4", "lastFillPx": "97000" });
        let (evs, _) = ChangeDetector::detect_changes(1, &prev, &[cur_with_fill]);
        assert_eq!(evs[0].event_type, "ADD");
        assert_eq!(evs[0].trigger_price, Decimal::from(97000));
        assert_eq!(evs[0].raw_data["trigger_price_source"], "last_fill");
        assert_eq!(evs[0].raw_data["open_avg_px"], "96000");

        // 2. ADD without lastFillPx derives marginal add price (real ZECUSDT sample ~952.37)
        let mut prev_zec = HashMap::new();
        let mut pzec = make_prev("2107.521", "915.234182");
        pzec.sub_pos_id = "bn_ZECUSDT_long".to_string();
        pzec.inst_id = "ZECUSDT".to_string();
        pzec.pos_side = "long".to_string();
        prev_zec.insert("bn_ZECUSDT_long".to_string(), pzec);
        let mut czec = make_cur("2142.833", "915.8462");
        czec.sub_pos_id = "bn_ZECUSDT_long".to_string();
        czec.inst_id = "ZECUSDT".to_string();
        czec.pos_side = "long".to_string();
        let (evs_zec, _) = ChangeDetector::detect_changes(1, &prev_zec, &[czec]);
        assert_eq!(evs_zec[0].event_type, "ADD");
        assert_eq!(evs_zec[0].raw_data["trigger_price_source"], "marginal_avg");
        assert!(
            (evs_zec[0].trigger_price - Decimal::from_str("952.37").unwrap()).abs()
                < Decimal::from_str("0.1").unwrap(),
            "got {}",
            evs_zec[0].trigger_price
        );

        // 3. ADD with extreme rounding spike falls back safely to mark_px / open_avg_px
        let mut prev_spike = HashMap::new();
        prev_spike.insert("bn_BTCUSDT_short".to_string(), make_prev("100", "50000"));
        let mut cur_spike = make_cur("100.01", "50020");
        cur_spike.mark_px = Some(Decimal::from(50100));
        let (evs_spike, _) = ChangeDetector::detect_changes(1, &prev_spike, &[cur_spike]);
        assert_eq!(evs_spike[0].trigger_price, Decimal::from(50100));
        assert_eq!(evs_spike[0].raw_data["trigger_price_source"], "mark_px");

        // 4. REDUCE prefers lastFillPx, then mark_px, then open_avg_fallback
        let mut red_fill = make_cur("1", "95000");
        red_fill.raw_data = json!({ "pos": "1", "lastFillPx": "94000" });
        let (evs_rf, _) = ChangeDetector::detect_changes(1, &prev, &[red_fill]);
        assert_eq!(evs_rf[0].event_type, "REDUCE");
        assert_eq!(evs_rf[0].trigger_price, Decimal::from(94000));
        assert_eq!(evs_rf[0].raw_data["trigger_price_source"], "last_fill");

        let mut red_mk = make_cur("1", "95000");
        red_mk.mark_px = Some(Decimal::from(93500));
        let (evs_rm, _) = ChangeDetector::detect_changes(1, &prev, &[red_mk]);
        assert_eq!(evs_rm[0].trigger_price, Decimal::from(93500));
        assert_eq!(evs_rm[0].raw_data["trigger_price_source"], "mark_px");

        let red_fb = make_cur("1", "95000");
        let (evs_rfb, _) = ChangeDetector::detect_changes(1, &prev, &[red_fb]);
        assert_eq!(evs_rfb[0].trigger_price, Decimal::from(95000));
        assert_eq!(
            evs_rfb[0].raw_data["trigger_price_source"],
            "open_avg_fallback"
        );

        // 5. CLOSE prefers closePx/markPx over open_avg_px
        let mut prev_close = HashMap::new();
        let mut pc = make_prev("297.217", "49702.0462");
        pc.raw_data = json!({ "pos": "297.217", "markPx": "48245.5" });
        prev_close.insert("bn_BTCUSDT_short".to_string(), pc);
        let (evs_c, _) = ChangeDetector::detect_changes(1, &prev_close, &[]);
        assert_eq!(evs_c[0].event_type, "CLOSE");
        assert_eq!(
            evs_c[0].trigger_price,
            Decimal::from_str("48245.5").unwrap()
        );
        assert_eq!(evs_c[0].raw_data["trigger_price_source"], "last_mark");
        assert_eq!(evs_c[0].raw_data["open_avg_px"], "49702.0462");
    }
}
