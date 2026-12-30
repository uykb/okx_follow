use std::sync::Arc;

use chrono::{DateTime, FixedOffset, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};

use crate::{
    config_store::{ConfigStore, OWNER_USER_ID},
    db::{get_decimal, get_opt_datetime, get_opt_decimal, parse_utc_datetime},
    plugins::{GuardVerdict, PluginRegistry, RiskCheckContext},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RiskConfig {
    pub manual_paused: bool,
    pub circuit_broken: bool,
    pub circuit_reason: Option<String>,
    pub circuit_broken_at: Option<DateTime<Utc>>,
    pub max_consecutive_failures: i64,
    pub consecutive_failures: i64,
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
        }
    }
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
    plugins: Arc<PluginRegistry>,
    config: Option<Arc<ConfigStore>>,
}

impl RiskEngine {
    pub fn new(pool: SqlitePool) -> Self {
        let plugins = PluginRegistry::new(pool.clone());
        Self {
            pool,
            plugins,
            config: None,
        }
    }

    pub fn with_plugins(pool: SqlitePool, plugins: Arc<PluginRegistry>) -> Self {
        Self {
            pool,
            plugins,
            config: None,
        }
    }

    pub fn with_config(mut self, config: Arc<ConfigStore>) -> Self {
        self.config = Some(config);
        self
    }

    pub fn enabled_guard_ids(&self) -> Vec<String> {
        self.plugins.enabled_guard_ids()
    }

    pub async fn enabled_guard_ids_for(&self, user_id: &str) -> Vec<String> {
        self.plugins.enabled_guard_ids_for_user(user_id).await
    }

    pub fn is_plugin_enabled(&self, id: &str) -> bool {
        self.plugins.is_enabled(id)
    }

    pub async fn is_strategy_reserved_symbol(&self, symbol: &str) -> bool {
        self.plugins.is_strategy_reserved_symbol(symbol).await
    }

    pub async fn ensure_initialized_for(&self, user_id: &str) {
        let _ = sqlx::query("INSERT OR IGNORE INTO risk_limits (user_id) VALUES (?1)")
            .bind(user_id)
            .execute(&self.pool)
            .await;
    }

    pub async fn ensure_initialized(&self) {
        self.ensure_initialized_for(OWNER_USER_ID).await;
    }

    pub async fn get_config_for(&self, user_id: &str) -> RiskConfig {
        let row = sqlx::query("SELECT * FROM risk_limits WHERE user_id = ?1 LIMIT 1")
            .bind(user_id)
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
        }
    }

    pub async fn get_config(&self) -> RiskConfig {
        self.get_config_for(OWNER_USER_ID).await
    }

    pub async fn set_manual_paused_for(
        &self,
        user_id: &str,
        paused: bool,
    ) -> Result<RiskConfig, String> {
        self.ensure_initialized_for(user_id).await;
        let now_str = Utc::now().to_rfc3339();
        sqlx::query("UPDATE risk_limits SET manual_paused = ?1, updated_at = ?2 WHERE user_id = ?3")
            .bind(paused)
            .bind(&now_str)
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        Ok(self.get_config_for(user_id).await)
    }

    pub async fn set_manual_paused(&self, paused: bool) -> Result<RiskConfig, String> {
        self.set_manual_paused_for(OWNER_USER_ID, paused).await
    }

    pub async fn trip_circuit_for(
        &self,
        user_id: &str,
        reason: &str,
    ) -> Result<RiskConfig, String> {
        self.ensure_initialized_for(user_id).await;
        let now_str = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            UPDATE risk_limits
            SET circuit_broken = 1, circuit_reason = ?1, circuit_broken_at = ?2, updated_at = ?2
            WHERE user_id = ?3
            "#,
        )
        .bind(reason)
        .bind(&now_str)
        .bind(user_id)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(self.get_config_for(user_id).await)
    }

    pub async fn trip_circuit(&self, reason: &str) -> Result<RiskConfig, String> {
        self.trip_circuit_for(OWNER_USER_ID, reason).await
    }

    pub async fn reset_circuit_for(&self, user_id: &str) -> Result<RiskConfig, String> {
        self.ensure_initialized_for(user_id).await;
        let now_str = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            UPDATE risk_limits
            SET circuit_broken = 0, circuit_reason = NULL, circuit_broken_at = NULL,
                consecutive_failures = 0, updated_at = ?1
            WHERE user_id = ?2
            "#,
        )
        .bind(&now_str)
        .bind(user_id)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(self.get_config_for(user_id).await)
    }

    pub async fn reset_circuit(&self) -> Result<RiskConfig, String> {
        self.reset_circuit_for(OWNER_USER_ID).await
    }

    pub async fn record_order_success_for(&self, user_id: &str) {
        self.ensure_initialized_for(user_id).await;
        let now_str = Utc::now().to_rfc3339();
        let _ = sqlx::query(
            "UPDATE risk_limits SET consecutive_failures = 0, updated_at = ?1 WHERE user_id = ?2 AND consecutive_failures != 0",
        )
        .bind(&now_str)
        .bind(user_id)
        .execute(&self.pool)
        .await;
    }

    pub async fn record_order_success(&self) {
        self.record_order_success_for(OWNER_USER_ID).await;
    }

    pub async fn record_order_failure_for(&self, user_id: &str, reason: &str) -> Option<String> {
        let cfg = self.get_config_for(user_id).await;
        let new_count = cfg.consecutive_failures + 1;
        let now_str = Utc::now().to_rfc3339();
        let _ = sqlx::query(
            "UPDATE risk_limits SET consecutive_failures = ?1, updated_at = ?2 WHERE user_id = ?3",
        )
        .bind(new_count)
        .bind(&now_str)
        .bind(user_id)
        .execute(&self.pool)
        .await;

        if cfg.max_consecutive_failures > 0 && new_count >= cfg.max_consecutive_failures {
            let msg = format!(
                "连续下单失败 {new_count} 次 (上限 {}): {reason}",
                cfg.max_consecutive_failures
            );
            let _ = self.trip_circuit_for(user_id, &msg).await;
            return Some(msg);
        }
        None
    }

    pub async fn record_order_failure(&self, reason: &str) -> Option<String> {
        self.record_order_failure_for(OWNER_USER_ID, reason).await
    }

    pub async fn get_exposure_snapshot_for(
        &self,
        user_id: &str,
        symbol: &str,
    ) -> (Decimal, Decimal, Decimal) {
        let sym_up = symbol.trim().to_uppercase();
        let open_rows = sqlx::query(
            r#"
            SELECT binance_symbol, notional_usd
            FROM copy_trade_positions
            WHERE status = 'open' AND is_deleted = 0
              AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))
            "#,
        )
        .bind(user_id)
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
            r#"
            SELECT realized_pnl, closed_at
            FROM copy_trade_positions
            WHERE status = 'closed' AND is_deleted = 0 AND realized_pnl IS NOT NULL AND closed_at IS NOT NULL
              AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))
            "#,
        )
        .bind(user_id)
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

    pub async fn get_exposure_snapshot(&self, symbol: &str) -> (Decimal, Decimal, Decimal) {
        self.get_exposure_snapshot_for(OWNER_USER_ID, symbol).await
    }

    pub async fn evaluate_pre_trade_for(&self, user_id: &str, reduce_only: bool) -> RiskVerdict {
        // Reduce/close orders MUST NEVER be blocked by pause switches, Global Pause, or circuit breaker
        if reduce_only {
            return RiskVerdict::Approve;
        }

        if self
            .config
            .as_ref()
            .map(|c| c.global_pause().paused)
            .unwrap_or(false)
        {
            return RiskVerdict::Reject {
                code: "GLOBAL_PAUSED".to_string(),
                reason: "实例主管理员已开启全站暂停新开仓".to_string(),
                tripped_circuit: false,
            };
        }

        let cfg = self.get_config_for(user_id).await;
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

    pub async fn evaluate_pre_trade(&self, reduce_only: bool) -> RiskVerdict {
        self.evaluate_pre_trade_for(OWNER_USER_ID, reduce_only).await
    }

    pub async fn evaluate_pre_trade_ctx_for(
        &self,
        user_id: &str,
        ctx: &RiskCheckContext,
    ) -> RiskVerdict {
        // Reduce/close orders MUST NEVER be blocked by pause switches, circuit breaker, or risk guards
        if ctx.reduce_only {
            return RiskVerdict::Approve;
        }

        let base = self.evaluate_pre_trade_for(user_id, false).await;
        if base != RiskVerdict::Approve {
            return base;
        }

        match self.plugins.evaluate_risk_guards_for_user(user_id, ctx).await {
            GuardVerdict::Approve => RiskVerdict::Approve,
            GuardVerdict::Reject {
                code,
                reason,
                trip_circuit,
            } => {
                if trip_circuit {
                    let _ = self.trip_circuit_for(user_id, &reason).await;
                }
                RiskVerdict::Reject {
                    code,
                    reason,
                    tripped_circuit: trip_circuit,
                }
            }
        }
    }

    pub async fn evaluate_pre_trade_ctx(&self, ctx: &RiskCheckContext) -> RiskVerdict {
        self.evaluate_pre_trade_ctx_for(OWNER_USER_ID, ctx).await
    }
}
