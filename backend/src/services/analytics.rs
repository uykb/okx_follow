use std::collections::BTreeMap;

use chrono::{Duration, FixedOffset, Utc};
use rust_decimal::Decimal;
use serde::Serialize;
use sqlx::{Row, SqlitePool};

use crate::{
    db::{get_datetime, get_opt_datetime, get_opt_decimal},
    services::metrics::MetricsRegistry,
};

#[derive(Clone, Debug, Serialize)]
pub struct DailyPnlPoint {
    pub date: String,
    pub pnl: f64,
    pub trades: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct SymbolAttribution {
    pub symbol: String,
    pub trades: u64,
    pub win_rate_pct: f64,
    pub realized_pnl: f64,
    pub avg_slippage_bps: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct AnalyticsOverview {
    pub days: i64,
    pub total_realized_pnl: f64,
    pub win_trades: u64,
    pub loss_trades: u64,
    pub win_rate_pct: f64,
    pub profit_factor: f64,
    pub avg_slippage_bps: f64,
    pub p50_slippage_bps: f64,
    pub p95_slippage_bps: f64,
    pub filled_orders: u64,
    pub skipped_orders: u64,
    pub failed_orders: u64,
    pub latency_p50_ms: Option<u64>,
    pub latency_p95_ms: Option<u64>,
    pub daily_pnl: Vec<DailyPnlPoint>,
    pub symbol_breakdown: Vec<SymbolAttribution>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TraderDimensionScores {
    pub win_rate: f64,
    pub profit_factor: f64,
    pub stability: f64,
    pub slippage_friendliness: f64,
    pub holding_discipline: f64,
    pub activity: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct TraderScoreCard {
    pub trader_id: i64,
    pub exchange: String,
    pub nick_name: String,
    pub unique_code: String,
    pub overall_score: f64,
    pub dimensions: TraderDimensionScores,
    pub trades_count: u64,
    pub open_positions: u64,
    pub realized_pnl: f64,
    pub win_rate_pct: f64,
    pub avg_slippage_bps: f64,
}

fn round2(v: f64) -> f64 {
    if v.is_finite() {
        (v * 100.0).round() / 100.0
    } else {
        0.0
    }
}

fn round1(v: f64) -> f64 {
    if v.is_finite() {
        (v * 10.0).round() / 10.0
    } else {
        0.0
    }
}

fn dec_f64(d: Decimal) -> f64 {
    d.to_string().parse::<f64>().unwrap_or(0.0)
}

fn percentile_f64(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((p * (sorted.len() - 1) as f64).round() as usize).min(sorted.len() - 1);
    round2(sorted[idx])
}

pub async fn compute_analytics_overview(
    pool: &SqlitePool,
    metrics: &MetricsRegistry,
    days: i64,
) -> AnalyticsOverview {
    compute_analytics_overview_for_user(pool, metrics, crate::config_store::OWNER_USER_ID, days)
        .await
}

pub async fn compute_analytics_overview_for_user(
    pool: &SqlitePool,
    metrics: &MetricsRegistry,
    user_id: &str,
    days: i64,
) -> AnalyticsOverview {
    let window_days = days.clamp(1, 365);
    let cutoff = Utc::now() - Duration::days(window_days);
    let gmt8 = FixedOffset::east_opt(8 * 3600).unwrap();

    let pos_rows = sqlx::query(
        r#"
        SELECT binance_symbol, realized_pnl, closed_at
        FROM copy_trade_positions
        WHERE status = 'closed' AND is_deleted = 0 AND realized_pnl IS NOT NULL
          AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))
        "#,
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut total_pnl = 0.0_f64;
    let mut gross_win = 0.0_f64;
    let mut gross_loss = 0.0_f64;
    let mut win_trades = 0_u64;
    let mut loss_trades = 0_u64;
    let mut daily_map: BTreeMap<String, (f64, u64)> = BTreeMap::new();
    let mut sym_map: BTreeMap<String, (u64, u64, f64)> = BTreeMap::new();

    for r in &pos_rows {
        let Some(pnl_dec) = get_opt_decimal(r, "realized_pnl") else {
            continue;
        };
        let closed_dt = get_opt_datetime(r, "closed_at").unwrap_or_else(Utc::now);
        if closed_dt < cutoff {
            continue;
        }
        let pnl = dec_f64(pnl_dec);
        let sym: String = r.try_get("binance_symbol").unwrap_or_default();
        total_pnl += pnl;
        if pnl > 0.0 {
            win_trades += 1;
            gross_win += pnl;
        } else if pnl < 0.0 {
            loss_trades += 1;
            gross_loss += -pnl;
        }
        let day_key = closed_dt.with_timezone(&gmt8).format("%Y-%m-%d").to_string();
        let d_entry = daily_map.entry(day_key).or_insert((0.0, 0));
        d_entry.0 += pnl;
        d_entry.1 += 1;

        let s_entry = sym_map.entry(sym).or_insert((0, 0, 0.0));
        s_entry.0 += 1;
        if pnl > 0.0 {
            s_entry.1 += 1;
        }
        s_entry.2 += pnl;
    }

    let order_rows = sqlx::query(
        r#"
        SELECT binance_symbol, status, slippage_bps, created_at
        FROM copy_trade_orders
        WHERE is_deleted = 0
          AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))
        "#,
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut filled_orders = 0_u64;
    let mut skipped_orders = 0_u64;
    let mut failed_orders = 0_u64;
    let mut slip_samples: Vec<f64> = Vec::new();
    let mut sym_slip: BTreeMap<String, (f64, u64)> = BTreeMap::new();

    for r in &order_rows {
        let dt = get_datetime(r, "created_at");
        if dt < cutoff {
            continue;
        }
        let status: String = r.try_get("status").unwrap_or_default();
        match status.to_ascii_uppercase().as_str() {
            "FILLED" => filled_orders += 1,
            "SKIPPED" => skipped_orders += 1,
            "FAILED" => failed_orders += 1,
            _ => {}
        }
        if let Some(slip_dec) = get_opt_decimal(r, "slippage_bps") {
            let s = dec_f64(slip_dec);
            if s.is_finite() {
                slip_samples.push(s);
                let sym: String = r.try_get("binance_symbol").unwrap_or_default();
                let e = sym_slip.entry(sym).or_insert((0.0, 0));
                e.0 += s;
                e.1 += 1;
            }
        }
    }

    slip_samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let avg_slip = if slip_samples.is_empty() {
        0.0
    } else {
        round2(slip_samples.iter().sum::<f64>() / slip_samples.len() as f64)
    };
    let p50_slip = percentile_f64(&slip_samples, 0.50);
    let p95_slip = percentile_f64(&slip_samples, 0.95);

    let total_trades = win_trades + loss_trades;
    let win_rate_pct = if total_trades > 0 {
        round1((win_trades as f64 / total_trades as f64) * 100.0)
    } else {
        0.0
    };
    let profit_factor = if gross_loss > 0.0 {
        round2((gross_win / gross_loss).min(99.9))
    } else if gross_win > 0.0 {
        99.9
    } else {
        0.0
    };

    let daily_pnl = daily_map
        .into_iter()
        .map(|(date, (pnl, trades))| DailyPnlPoint {
            date,
            pnl: round2(pnl),
            trades,
        })
        .collect();

    let mut symbol_breakdown: Vec<SymbolAttribution> = sym_map
        .into_iter()
        .map(|(symbol, (trades, wins, pnl))| {
            let avg_s = sym_slip
                .get(&symbol)
                .map(|&(sum, cnt)| if cnt > 0 { round2(sum / cnt as f64) } else { 0.0 })
                .unwrap_or(0.0);
            SymbolAttribution {
                symbol,
                trades,
                win_rate_pct: if trades > 0 {
                    round1((wins as f64 / trades as f64) * 100.0)
                } else {
                    0.0
                },
                realized_pnl: round2(pnl),
                avg_slippage_bps: avg_s,
            }
        })
        .collect();
    symbol_breakdown.sort_by(|a, b| {
        b.realized_pnl
            .abs()
            .partial_cmp(&a.realized_pnl.abs())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    symbol_breakdown.truncate(12);

    let m = metrics.snapshot();
    AnalyticsOverview {
        days: window_days,
        total_realized_pnl: round2(total_pnl),
        win_trades,
        loss_trades,
        win_rate_pct,
        profit_factor,
        avg_slippage_bps: avg_slip,
        p50_slippage_bps: p50_slip,
        p95_slippage_bps: p95_slip,
        filled_orders,
        skipped_orders,
        failed_orders,
        latency_p50_ms: m.signal_latency_p50_ms,
        latency_p95_ms: m.signal_latency_p95_ms,
        daily_pnl,
        symbol_breakdown,
    }
}

pub async fn compute_trader_scores(pool: &SqlitePool, days: i64) -> Vec<TraderScoreCard> {
    compute_trader_scores_for_user(pool, crate::config_store::OWNER_USER_ID, days).await
}

pub async fn compute_trader_scores_for_user(
    pool: &SqlitePool,
    user_id: &str,
    days: i64,
) -> Vec<TraderScoreCard> {
    let window_days = days.clamp(1, 365);
    let cutoff = Utc::now() - Duration::days(window_days);

    let traders = sqlx::query(
        r#"
        SELECT t.id, t.exchange,
               COALESCE(NULLIF(s.alias, ''), t.nick_name) AS nick_name,
               t.unique_code
        FROM trader_subscriptions s
        INNER JOIN monitored_traders t ON t.id = s.trader_id
        WHERE s.user_id = ?1 AND t.is_deleted = 0
        ORDER BY t.id ASC
        "#,
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut cards = Vec::with_capacity(traders.len());
    for tr in &traders {
        let trader_id: i64 = tr.get("id");
        let exchange: String = tr.get("exchange");
        let nick_name: String = tr.try_get("nick_name").unwrap_or_default();
        let unique_code: String = tr.get("unique_code");

        let open_positions: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*) FROM copy_trade_positions
            WHERE trader_id = ?1 AND status = 'open' AND is_deleted = 0
              AND (user_id = ?2 OR (?2 = 'owner' AND user_id = 'default'))
            "#,
        )
        .bind(trader_id)
        .bind(user_id)
        .fetch_one(pool)
        .await
        .unwrap_or(0);

        let closed_rows = sqlx::query(
            r#"
            SELECT realized_pnl, created_at, closed_at
            FROM copy_trade_positions
            WHERE trader_id = ?1 AND status = 'closed' AND is_deleted = 0 AND realized_pnl IS NOT NULL
              AND (user_id = ?2 OR (?2 = 'owner' AND user_id = 'default'))
            ORDER BY closed_at ASC, id ASC
            "#,
        )
        .bind(trader_id)
        .bind(user_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        let mut wins = 0_u64;
        let mut losses = 0_u64;
        let mut gross_win = 0.0_f64;
        let mut gross_loss = 0.0_f64;
        let mut max_loss_streak = 0_u64;
        let mut cur_loss_streak = 0_u64;
        let mut total_hold_hours = 0.0_f64;
        let mut hold_samples = 0_u64;
        let mut net_pnl = 0.0_f64;

        for r in &closed_rows {
            let closed_dt = get_opt_datetime(r, "closed_at").unwrap_or_else(Utc::now);
            if closed_dt < cutoff {
                continue;
            }
            let Some(pnl_dec) = get_opt_decimal(r, "realized_pnl") else {
                continue;
            };
            let pnl = dec_f64(pnl_dec);
            net_pnl += pnl;
            if pnl > 0.0 {
                wins += 1;
                gross_win += pnl;
                cur_loss_streak = 0;
            } else if pnl < 0.0 {
                losses += 1;
                gross_loss += -pnl;
                cur_loss_streak += 1;
                if cur_loss_streak > max_loss_streak {
                    max_loss_streak = cur_loss_streak;
                }
            }
            let created_dt = get_datetime(r, "created_at");
            let hold_h = (closed_dt - created_dt).num_minutes().max(0) as f64 / 60.0;
            total_hold_hours += hold_h;
            hold_samples += 1;
        }

        let slip_rows = sqlx::query(
            r#"
            SELECT slippage_bps, created_at FROM copy_trade_orders
            WHERE trader_id = ?1 AND is_deleted = 0 AND slippage_bps IS NOT NULL
              AND (user_id = ?2 OR (?2 = 'owner' AND user_id = 'default'))
            "#,
        )
        .bind(trader_id)
        .bind(user_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        let mut slip_sum = 0.0_f64;
        let mut slip_cnt = 0_u64;
        for r in &slip_rows {
            if get_datetime(r, "created_at") < cutoff {
                continue;
            }
            if let Some(d) = get_opt_decimal(r, "slippage_bps") {
                let f = dec_f64(d);
                if f.is_finite() {
                    slip_sum += f;
                    slip_cnt += 1;
                }
            }
        }
        let avg_slip = if slip_cnt > 0 {
            slip_sum / slip_cnt as f64
        } else {
            0.0
        };

        let event_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM position_events WHERE trader_id = ?1 AND is_deleted = 0",
        )
        .bind(trader_id)
        .fetch_one(pool)
        .await
        .unwrap_or(0);

        let trades_count = wins + losses;
        let win_rate_pct = if trades_count > 0 {
            (wins as f64 / trades_count as f64) * 100.0
        } else {
            50.0
        };
        let pf = if gross_loss > 0.0 {
            gross_win / gross_loss
        } else if gross_win > 0.0 {
            2.5
        } else {
            1.0
        };

        let s_win_rate = round1(win_rate_pct.clamp(0.0, 100.0));
        let s_profit_factor = round1(((pf / 2.5) * 100.0).clamp(0.0, 100.0));
        let s_stability = round1((100.0 - (max_loss_streak as f64) * 18.0).clamp(10.0, 100.0));
        // Slippage friendliness: favorable (<=0 bps) => 100, >=50 bps worse => 0
        let s_slippage = if slip_cnt == 0 {
            70.0
        } else {
            round1((100.0 - avg_slip.max(0.0) * 2.0).clamp(0.0, 100.0))
        };
        let s_holding = if hold_samples == 0 {
            60.0
        } else {
            let avg_h = total_hold_hours / hold_samples as f64;
            if (4.0..=168.0).contains(&avg_h) {
                90.0
            } else if avg_h >= 1.0 {
                75.0
            } else {
                45.0
            }
        };
        let s_activity = round1(((event_count as f64 / 20.0).min(1.0) * 100.0).clamp(10.0, 100.0));

        let overall = round1(
            s_win_rate * 0.25
                + s_profit_factor * 0.25
                + s_stability * 0.20
                + s_slippage * 0.15
                + s_holding * 0.10
                + s_activity * 0.05,
        );

        cards.push(TraderScoreCard {
            trader_id,
            exchange,
            nick_name,
            unique_code,
            overall_score: overall,
            dimensions: TraderDimensionScores {
                win_rate: s_win_rate,
                profit_factor: s_profit_factor,
                stability: s_stability,
                slippage_friendliness: s_slippage,
                holding_discipline: s_holding,
                activity: s_activity,
            },
            trades_count,
            open_positions: open_positions.max(0) as u64,
            realized_pnl: round2(net_pnl),
            win_rate_pct: if trades_count > 0 {
                round1(win_rate_pct)
            } else {
                0.0
            },
            avg_slippage_bps: round2(avg_slip),
        });
    }

    cards.sort_by(|a, b| {
        b.overall_score
            .partial_cmp(&a.overall_score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    cards
}
