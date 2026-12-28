use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::services::martin::MartinSlotConfig;

#[derive(Clone, Debug, Deserialize)]
pub struct MartinBacktestRequest {
    pub symbol: Option<String>,
    #[serde(default = "default_interval")]
    pub interval: String,
    #[serde(default = "default_limit")]
    pub limit: usize,
    #[serde(default = "default_initial_balance")]
    pub initial_balance: f64,
    #[serde(default = "default_leverage")]
    pub leverage: f64,
    #[serde(default = "default_maker_fee_bps")]
    pub maker_fee_bps: f64,
    #[serde(default = "default_taker_fee_bps")]
    pub taker_fee_bps: f64,
    pub base_ratio: Option<f64>,
    pub min_order_value: Option<f64>,
    pub tp_multiplier: Option<f64>,
    pub grid_pcts: Option<Vec<f64>>,
    pub safety_allocations: Option<Vec<f64>>,
}

fn default_interval() -> String {
    "15m".to_string()
}
fn default_limit() -> usize {
    500
}
fn default_initial_balance() -> f64 {
    1000.0
}
fn default_leverage() -> f64 {
    10.0
}
fn default_maker_fee_bps() -> f64 {
    2.0
}
fn default_taker_fee_bps() -> f64 {
    5.0
}

#[derive(Clone, Debug, Serialize)]
pub struct EquityPoint {
    pub time: i64,
    pub equity: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct MartinBacktestResult {
    pub symbol: String,
    pub interval: String,
    pub bars_tested: usize,
    pub initial_balance: f64,
    pub final_equity: f64,
    pub net_pnl: f64,
    pub return_pct: f64,
    pub annualized_return_pct: f64,
    pub completed_cycles: u64,
    pub total_safety_fills: u64,
    pub max_grid_level_reached: usize,
    pub total_fees: f64,
    pub max_drawdown_pct: f64,
    pub max_margin_used_pct: f64,
    pub unclosed_pnl: f64,
    pub liquidated: bool,
    pub equity_curve: Vec<EquityPoint>,
}

fn parse_bar(raw: &Value) -> Option<(i64, f64, f64, f64, f64)> {
    let arr = raw.as_array()?;
    if arr.len() < 5 {
        return None;
    }
    let open_ms = arr[0].as_i64()?;
    let parse_f = |v: &Value| -> Option<f64> {
        v.as_str()
            .and_then(|s| s.trim().parse::<f64>().ok())
            .or_else(|| v.as_f64())
            .filter(|f| f.is_finite())
    };
    let open = parse_f(&arr[1])?;
    let high = parse_f(&arr[2])?;
    let low = parse_f(&arr[3])?;
    let close = parse_f(&arr[4])?;
    if open <= 0.0 || high <= 0.0 || low <= 0.0 || close <= 0.0 {
        return None;
    }
    Some((open_ms / 1000, open, high, low, close))
}

fn interval_seconds(iv: &str) -> f64 {
    match iv.trim() {
        "1m" => 60.0,
        "3m" => 180.0,
        "5m" => 300.0,
        "15m" => 900.0,
        "30m" => 1800.0,
        "1h" => 3600.0,
        "2h" => 7200.0,
        "4h" => 14400.0,
        "6h" => 21600.0,
        "12h" => 43200.0,
        "1d" => 86400.0,
        "1w" => 604800.0,
        "1M" => 2592000.0,
        _ => 900.0,
    }
}

/// Pure deterministic discrete candle backtester for long Martin grid strategy.
pub fn run_martin_backtest(
    raw_bars: &[Value],
    req: &MartinBacktestRequest,
    fallback_cfg: &MartinSlotConfig,
) -> Result<MartinBacktestResult, String> {
    if !req.initial_balance.is_finite() || req.initial_balance <= 0.0 {
        return Err("initial_balance must be > 0".to_string());
    }
    if !req.leverage.is_finite() || !(1.0..=125.0).contains(&req.leverage) {
        return Err("leverage must be in 1..=125".to_string());
    }

    let mut cfg = fallback_cfg.clone();
    if let Some(ref sym) = req.symbol {
        let s = sym.trim().to_uppercase();
        if !s.is_empty() {
            cfg.symbol = s;
        }
    }
    if let Some(v) = req.base_ratio {
        cfg.base_ratio = v;
    }
    if let Some(v) = req.min_order_value {
        cfg.min_order_value = v;
    }
    if let Some(v) = req.tp_multiplier {
        cfg.tp_multiplier = v;
    }
    if let Some(ref v) = req.grid_pcts {
        cfg.grid_pcts = v.clone();
    }
    if let Some(ref v) = req.safety_allocations {
        cfg.safety_allocations = v.clone();
    }
    cfg.validate()?;

    let mut bars = Vec::with_capacity(raw_bars.len());
    for raw in raw_bars {
        if let Some(b) = parse_bar(raw) {
            bars.push(b);
        }
    }
    if bars.is_empty() {
        return Err("No valid historical klines available for backtest".to_string());
    }

    let maker_rate = req.maker_fee_bps.max(0.0) / 10_000.0;
    let maint_margin_rate = 0.005;

    let mut balance = req.initial_balance;
    let mut peak_equity = balance;
    let mut max_drawdown_pct = 0.0_f64;
    let mut max_margin_used_pct = 0.0_f64;
    let mut total_fees = 0.0_f64;
    let mut completed_cycles = 0_u64;
    let mut total_safety_fills = 0_u64;
    let mut max_grid_level_reached = 0_usize;
    let mut liquidated = false;

    let mut pos_qty = 0.0_f64;
    let mut avg_entry = 0.0_f64;
    let mut grid_prices: Vec<f64> = Vec::new();
    let mut grid_notionals: Vec<f64> = Vec::new();
    let mut next_grid_idx = 0_usize;

    let mut full_curve: Vec<EquityPoint> = Vec::with_capacity(bars.len());

    for &(ts, open, high, low, close) in &bars {
        if liquidated {
            full_curve.push(EquityPoint {
                time: ts,
                equity: 0.0,
            });
            continue;
        }

        // Open base position when flat
        if pos_qty == 0.0 {
            let base_notional = (balance * cfg.base_ratio).max(cfg.min_order_value);
            let fee = base_notional * maker_rate;
            balance -= fee;
            total_fees += fee;
            pos_qty = base_notional / open;
            avg_entry = open;
            next_grid_idx = 0;

            grid_prices.clear();
            grid_notionals.clear();
            let mut prev_px = open;
            for (i, pct) in cfg.grid_pcts.iter().enumerate() {
                let level_px = prev_px * (1.0 - pct / 100.0);
                prev_px = level_px;
                let level_notional = (balance * cfg.safety_allocations[i]).max(cfg.min_order_value);
                grid_prices.push(level_px);
                grid_notionals.push(level_notional);
            }
        }

        // Conservative ordering: evaluate adverse move (low) before favorable move (high)
        while next_grid_idx < grid_prices.len() && low <= grid_prices[next_grid_idx] {
            let fill_px = grid_prices[next_grid_idx];
            let notional = grid_notionals[next_grid_idx];
            let add_qty = notional / fill_px;
            let fee = notional * maker_rate;
            balance -= fee;
            total_fees += fee;

            let new_qty = pos_qty + add_qty;
            avg_entry = ((pos_qty * avg_entry) + (add_qty * fill_px)) / new_qty;
            pos_qty = new_qty;
            next_grid_idx += 1;
            total_safety_fills += 1;
            if next_grid_idx > max_grid_level_reached {
                max_grid_level_reached = next_grid_idx;
            }

            let eq_at_low = balance + pos_qty * (low - avg_entry);
            let maint_needed = pos_qty * low * maint_margin_rate;
            if eq_at_low <= maint_needed {
                liquidated = true;
                balance = 0.0;
                pos_qty = 0.0;
                max_drawdown_pct = 100.0;
                break;
            }
        }

        if !liquidated && pos_qty > 0.0 {
            let eq_at_low = balance + pos_qty * (low - avg_entry);
            let maint_needed = pos_qty * low * maint_margin_rate;
            if eq_at_low <= maint_needed {
                liquidated = true;
                balance = 0.0;
                pos_qty = 0.0;
                max_drawdown_pct = 100.0;
            } else {
                let margin_used = (pos_qty * close) / req.leverage;
                let eq_close = balance + pos_qty * (close - avg_entry);
                if eq_close > 0.0 {
                    let used_pct = (margin_used / eq_close) * 100.0;
                    if used_pct > max_margin_used_pct {
                        max_margin_used_pct = used_pct;
                    }
                }
            }
        }

        // Check take-profit fill on candle high
        if !liquidated && pos_qty > 0.0 {
            let tp_px = avg_entry * cfg.tp_multiplier;
            if high >= tp_px {
                let gross = pos_qty * (tp_px - avg_entry);
                let fee = pos_qty * tp_px * maker_rate;
                balance += gross - fee;
                total_fees += fee;
                pos_qty = 0.0;
                avg_entry = 0.0;
                next_grid_idx = 0;
                grid_prices.clear();
                grid_notionals.clear();
                completed_cycles += 1;
            }
        }

        let cur_eq = if liquidated {
            0.0
        } else {
            (balance + if pos_qty > 0.0 { pos_qty * (close - avg_entry) } else { 0.0 }).max(0.0)
        };
        if cur_eq > peak_equity {
            peak_equity = cur_eq;
        }
        if peak_equity > 0.0 {
            let dd = ((peak_equity - cur_eq) / peak_equity) * 100.0;
            if dd > max_drawdown_pct {
                max_drawdown_pct = dd;
            }
        }
        full_curve.push(EquityPoint {
            time: ts,
            equity: (cur_eq * 100.0).round() / 100.0,
        });
    }

    let last_close = bars.last().map(|b| b.4).unwrap_or(0.0);
    let unclosed_pnl = if liquidated || pos_qty == 0.0 {
        0.0
    } else {
        pos_qty * (last_close - avg_entry)
    };
    let final_equity = if liquidated {
        0.0
    } else {
        (balance + unclosed_pnl).max(0.0)
    };
    let net_pnl = final_equity - req.initial_balance;
    let return_pct = (net_pnl / req.initial_balance) * 100.0;

    let elapsed_secs = (bars.len() as f64) * interval_seconds(&req.interval);
    let days = (elapsed_secs / 86400.0).max(1.0 / 24.0);
    let annualized_return_pct = if final_equity <= 0.0 {
        -100.0
    } else {
        return_pct * (365.0 / days)
    };

    // Downsample equity curve to <= 60 points for compact UI rendering
    let max_pts = 60usize;
    let equity_curve = if full_curve.len() <= max_pts {
        full_curve
    } else {
        let mut sampled = Vec::with_capacity(max_pts);
        let last_idx = full_curve.len() - 1;
        for i in 0..max_pts {
            let idx = (i * last_idx) / (max_pts - 1);
            sampled.push(full_curve[idx].clone());
        }
        sampled
    };

    let round2 = |v: f64| (v * 100.0).round() / 100.0;
    Ok(MartinBacktestResult {
        symbol: cfg.symbol,
        interval: req.interval.clone(),
        bars_tested: bars.len(),
        initial_balance: round2(req.initial_balance),
        final_equity: round2(final_equity),
        net_pnl: round2(net_pnl),
        return_pct: round2(return_pct),
        annualized_return_pct: round2(annualized_return_pct),
        completed_cycles,
        total_safety_fills,
        max_grid_level_reached,
        total_fees: round2(total_fees),
        max_drawdown_pct: round2(max_drawdown_pct),
        max_margin_used_pct: round2(max_margin_used_pct),
        unclosed_pnl: round2(unclosed_pnl),
        liquidated,
        equity_curve,
    })
}
