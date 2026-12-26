use chrono::{DateTime, FixedOffset, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};

use crate::db::{get_decimal, get_opt_datetime, get_opt_decimal, parse_utc_datetime};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RiskConfig {
    pub manual_paused: bool,
    pub circuit_broken: bool,
    pub circuit_reason: Option<String>,
    pub circuit_broken_at: Option<DateTime<Utc>>,
    pub max_consecutive_failures: i64,
    pub consecutive_failures: i64,
    pub max_single_order_usd: Decimal,
    pub max_symbol_notional_usd: Decimal,
    pub max_total_notional_usd: Decimal,
    pub max_daily_loss_usd: Decimal,
    pub max_hard_slippage_pct: Decimal,
}

impl Default for RiskConfig {
    fn default() -> Self {
        Self {
            manual_paused: false,
            circuit_broken: false,
            circuit_reason: None,
            circuit_broken_at: None,
            max_consecutive_failures: 5,
            consecutive_failures: 0,
            max_single_order_usd: Decimal::ZERO,
            max_symbol_notional_usd: Decimal::ZERO,
            max_total_notional_usd: Decimal::ZERO,
            max_daily_loss_usd: Decimal::ZERO,
            max_hard_slippage_pct: Decimal::ZERO,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct RiskLimitsUpdate {
    pub max_consecutive_failures: Option<i64>,
    pub max_single_order_usd: Option<Decimal>,
    pub max_symbol_notional_usd: Option<Decimal>,
    pub max_total_notional_usd: Option<Decimal>,
    pub max_daily_loss_usd: Option<Decimal>,
    pub max_hard_slippage_pct: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RiskVerdict {
    Approve,
    Reject {
        code: String,
        reason: String,
        tripped_circuit: bool,
    },
}

pub struct RiskEngine {
    pool: SqlitePool,
}

impl RiskEngine {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    pub async fn ensure_initialized(&self) {
        let _ = sqlx::query("INSERT OR IGNORE INTO risk_limits (id) VALUES (1)")
            .execute(&self.pool)
            .await;
    }

    pub async fn get_config(&self) -> RiskConfig {
        self.ensure_initialized().await;
        let row = sqlx::query("SELECT * FROM risk_limits WHERE id = 1 LIMIT 1")
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten();

        let Some(r) = row else {
            return RiskConfig::default();
        };

        RiskConfig {
            manual_paused: r.try_get("manual_paused").unwrap_or(false),
            circuit_broken: r.try_get("circuit_broken").unwrap_or(false),
            circuit_reason: r.try_get("circuit_reason").ok().flatten(),
            circuit_broken_at: get_opt_datetime(&r, "circuit_broken_at"),
            max_consecutive_failures: r.try_get("max_consecutive_failures").unwrap_or(5),
            consecutive_failures: r.try_get("consecutive_failures").unwrap_or(0),
            max_single_order_usd: get_decimal(&r, "max_single_order_usd"),
            max_symbol_notional_usd: get_decimal(&r, "max_symbol_notional_usd"),
            max_total_notional_usd: get_decimal(&r, "max_total_notional_usd"),
            max_daily_loss_usd: get_decimal(&r, "max_daily_loss_usd"),
            max_hard_slippage_pct: get_decimal(&r, "max_hard_slippage_pct"),
        }
    }

    pub async fn update_limits(&self, update: RiskLimitsUpdate) -> Result<RiskConfig, String> {
        self.ensure_initialized().await;
        let current = self.get_config().await;

        let max_consecutive_failures = update
            .max_consecutive_failures
            .unwrap_or(current.max_consecutive_failures);
        let max_single_order_usd = update
            .max_single_order_usd
            .unwrap_or(current.max_single_order_usd);
        let max_symbol_notional_usd = update
            .max_symbol_notional_usd
            .unwrap_or(current.max_symbol_notional_usd);
        let max_total_notional_usd = update
            .max_total_notional_usd
            .unwrap_or(current.max_total_notional_usd);
        let max_daily_loss_usd = update
            .max_daily_loss_usd
            .unwrap_or(current.max_daily_loss_usd);
        let max_hard_slippage_pct = update
            .max_hard_slippage_pct
            .unwrap_or(current.max_hard_slippage_pct);

        if max_consecutive_failures < 0 {
            return Err("max_consecutive_failures 不能为负数".to_string());
        }
        if max_single_order_usd < Decimal::ZERO {
            return Err("max_single_order_usd 不能为负数".to_string());
        }
        if max_symbol_notional_usd < Decimal::ZERO {
            return Err("max_symbol_notional_usd 不能为负数".to_string());
        }
        if max_total_notional_usd < Decimal::ZERO {
            return Err("max_total_notional_usd 不能为负数".to_string());
        }
        if max_daily_loss_usd < Decimal::ZERO {
            return Err("max_daily_loss_usd 不能为负数".to_string());
        }
        if max_hard_slippage_pct < Decimal::ZERO {
            return Err("max_hard_slippage_pct 不能为负数".to_string());
        }

        let now_str = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            UPDATE risk_limits
            SET max_consecutive_failures = ?1,
                max_single_order_usd = ?2,
                max_symbol_notional_usd = ?3,
                max_total_notional_usd = ?4,
                max_daily_loss_usd = ?5,
                max_hard_slippage_pct = ?6,
                updated_at = ?7
            WHERE id = 1
            "#,
        )
        .bind(max_consecutive_failures)
        .bind(max_single_order_usd.to_string())
        .bind(max_symbol_notional_usd.to_string())
        .bind(max_total_notional_usd.to_string())
        .bind(max_daily_loss_usd.to_string())
        .bind(max_hard_slippage_pct.to_string())
        .bind(&now_str)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("保存风控限额失败: {e}"))?;

        Ok(self.get_config().await)
    }

    pub async fn set_manual_paused(&self, paused: bool) -> Result<RiskConfig, String> {
        self.ensure_initialized().await;
        let now_str = Utc::now().to_rfc3339();
        sqlx::query("UPDATE risk_limits SET manual_paused = ?1, updated_at = ?2 WHERE id = 1")
            .bind(paused)
            .bind(&now_str)
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        Ok(self.get_config().await)
    }

    pub async fn trip_circuit(&self, reason: &str) -> Result<RiskConfig, String> {
        self.ensure_initialized().await;
        let now_str = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            UPDATE risk_limits
            SET circuit_broken = 1, circuit_reason = ?1, circuit_broken_at = ?2, updated_at = ?2
            WHERE id = 1
            "#,
        )
        .bind(reason)
        .bind(&now_str)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(self.get_config().await)
    }

    pub async fn reset_circuit(&self) -> Result<RiskConfig, String> {
        self.ensure_initialized().await;
        let now_str = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            UPDATE risk_limits
            SET circuit_broken = 0, circuit_reason = NULL, circuit_broken_at = NULL,
                consecutive_failures = 0, updated_at = ?1
            WHERE id = 1
            "#,
        )
        .bind(&now_str)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(self.get_config().await)
    }

    pub async fn record_order_success(&self) {
        self.ensure_initialized().await;
        let now_str = Utc::now().to_rfc3339();
        let _ = sqlx::query(
            "UPDATE risk_limits SET consecutive_failures = 0, updated_at = ?1 WHERE id = 1 AND consecutive_failures != 0",
        )
        .bind(&now_str)
        .execute(&self.pool)
        .await;
    }

    pub async fn record_order_failure(&self, reason: &str) -> Option<String> {
        let cfg = self.get_config().await;
        let new_count = cfg.consecutive_failures + 1;
        let now_str = Utc::now().to_rfc3339();
        let _ = sqlx::query(
            "UPDATE risk_limits SET consecutive_failures = ?1, updated_at = ?2 WHERE id = 1",
        )
        .bind(new_count)
        .bind(&now_str)
        .execute(&self.pool)
        .await;

        if cfg.max_consecutive_failures > 0 && new_count >= cfg.max_consecutive_failures {
            let msg = format!(
                "连续下单失败 {new_count} 次 (上限 {}): {reason}",
                cfg.max_consecutive_failures
            );
            let _ = self.trip_circuit(&msg).await;
            return Some(msg);
        }
        None
    }

    pub async fn get_exposure_snapshot(&self, symbol: &str) -> (Decimal, Decimal, Decimal) {
        let sym_up = symbol.trim().to_uppercase();
        let open_rows = sqlx::query(
            "SELECT binance_symbol, notional_usd FROM copy_trade_positions WHERE status = 'open' AND is_deleted = 0",
        )
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let mut sym_exp = Decimal::ZERO;
        let mut total_exp = Decimal::ZERO;
        for r in open_rows {
            let s: String = r.try_get("binance_symbol").unwrap_or_default();
            let notional = get_decimal(&r, "notional_usd").abs();
            total_exp += notional;
            if s.eq_ignore_ascii_case(&sym_up) {
                sym_exp += notional;
            }
        }

        let gmt8 = FixedOffset::east_opt(8 * 3600).unwrap();
        let today_gmt8 = Utc::now().with_timezone(&gmt8).date_naive();
        let closed_rows = sqlx::query(
            "SELECT realized_pnl, closed_at FROM copy_trade_positions WHERE status = 'closed' AND is_deleted = 0 AND realized_pnl IS NOT NULL AND closed_at IS NOT NULL",
        )
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let mut today_loss = Decimal::ZERO;
        for r in closed_rows {
            let Some(pnl) = get_opt_decimal(&r, "realized_pnl") else {
                continue;
            };
            if pnl >= Decimal::ZERO {
                continue;
            }
            let closed_raw: String = r.try_get("closed_at").unwrap_or_default();
            if let Some(dt) = parse_utc_datetime(&closed_raw) {
                if dt.with_timezone(&gmt8).date_naive() == today_gmt8 {
                    today_loss += -pnl;
                }
            }
        }

        (sym_exp, total_exp, today_loss)
    }

    pub async fn evaluate_pre_trade(&self, reduce_only: bool) -> RiskVerdict {
        // Reduce/close orders MUST NEVER be blocked by pause switches or circuit breaker
        if reduce_only {
            return RiskVerdict::Approve;
        }

        let cfg = self.get_config().await;
        if cfg.manual_paused {
            return RiskVerdict::Reject {
                code: "MANUAL_PAUSED".to_string(),
                reason: "已人工暂停跟单开/加仓".to_string(),
                tripped_circuit: false,
            };
        }
        if cfg.circuit_broken {
            return RiskVerdict::Reject {
                code: "CIRCUIT_BROKEN".to_string(),
                reason: cfg
                    .circuit_reason
                    .unwrap_or_else(|| "风控自动熔断中".to_string()),
                tripped_circuit: false,
            };
        }

        RiskVerdict::Approve
    }
}
