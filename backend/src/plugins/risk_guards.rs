use std::sync::Weak;

use chrono::{FixedOffset, Utc};
use futures::future::BoxFuture;
use rust_decimal::Decimal;
use serde_json::{json, Value};
use sqlx::{Row, SqlitePool};

use crate::db::{get_decimal, get_opt_decimal, parse_utc_datetime};

use super::{
    GuardVerdict, PluginKind, PluginMeta, PluginRegistry, PluginUiScope, RiskCheckContext,
    RiskGuardPlugin,
};

pub struct MartinConflictGuard {
    pool: SqlitePool,
    registry: Weak<PluginRegistry>,
}

impl MartinConflictGuard {
    pub fn new(pool: SqlitePool, registry: Weak<PluginRegistry>) -> Self {
        Self { pool, registry }
    }
}

impl RiskGuardPlugin for MartinConflictGuard {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "risk.martin_conflict".to_string(),
            kind: PluginKind::RiskGuard,
            name: "马丁冲突拦截".to_string(),
            version: "1.0.0".to_string(),
            default_enabled: true,
            configurable: true,
            core: false,
            ui_scope: PluginUiScope::CopytradeRisk,
        }
    }

    fn default_config(&self) -> Value {
        json!({
            "mode": "strict_reserve",
            "reserved_symbols": [],
        })
    }

    fn validate_config(&self, cfg: &Value) -> Result<(), String> {
        let Some(obj) = cfg.as_object() else {
            return Err("config must be a JSON object".to_string());
        };
        if let Some(m) = obj.get("mode") {
            let s = m
                .as_str()
                .ok_or_else(|| "mode must be a string".to_string())?;
            if !matches!(s, "strict_reserve" | "opposite_only") {
                return Err("mode must be 'strict_reserve' or 'opposite_only'".to_string());
            }
        }
        if let Some(r) = obj.get("reserved_symbols") {
            let arr = r
                .as_array()
                .ok_or_else(|| "reserved_symbols must be an array of strings".to_string())?;
            if arr.iter().any(|x| !x.is_string()) {
                return Err("reserved_symbols items must be strings".to_string());
            }
        }
        Ok(())
    }

    fn evaluate<'a>(
        &'a self,
        ctx: &'a RiskCheckContext,
        config: &'a Value,
    ) -> BoxFuture<'a, GuardVerdict> {
        self.evaluate_for_user(crate::config_store::OWNER_USER_ID, ctx, config)
    }

    fn evaluate_for_user<'a>(
        &'a self,
        user_id: &'a str,
        ctx: &'a RiskCheckContext,
        config: &'a Value,
    ) -> BoxFuture<'a, GuardVerdict> {
        Box::pin(async move {
            let sym_up = ctx.binance_symbol.trim().to_uppercase();
            let mode = config
                .get("mode")
                .and_then(|v| v.as_str())
                .unwrap_or("strict_reserve");

            let copy_side = if ctx.pos_side.eq_ignore_ascii_case("short")
                || ctx.order_side.eq_ignore_ascii_case("SELL")
            {
                "short"
            } else {
                "long"
            };

            let is_owner = user_id == crate::config_store::OWNER_USER_ID || user_id == "default";
            let positions = if is_owner {
                if let Some(reg) = self.registry.upgrade() {
                    reg.strategy_positions().await
                } else {
                    super::fallback_martin_positions(&self.pool).await
                }
            } else {
                Vec::new()
            };

            let extra_reserved: Vec<String> = config
                .get("reserved_symbols")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.trim().to_uppercase()))
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();

            let hedge_coexist = if is_owner && mode == "opposite_only" {
                if let Some(reg) = self.registry.upgrade() {
                    let vcfg = reg
                        .get_config_for_user(user_id, "venue.binance_futures")
                        .await;
                    let allow = vcfg
                        .get("allow_hedge_coexistence")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true);
                    if allow {
                        let pm = vcfg
                            .get("position_mode")
                            .and_then(|v| v.as_str())
                            .unwrap_or("auto");
                        if pm == "hedge" {
                            true
                        } else if pm == "auto" {
                            reg.is_owner_binance_hedge_mode().await
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            };

            for slot in &positions {
                if !slot.symbol.eq_ignore_ascii_case(&sym_up) {
                    continue;
                }
                if slot.has_active_position
                    && !slot.side.eq_ignore_ascii_case(copy_side)
                    && !hedge_coexist
                {
                    return GuardVerdict::Reject {
                        code: "MARTIN_OPPOSITE_CONFLICT".to_string(),
                        reason: format!(
                            "同币反向冲突拦截: {sym_up} 马丁({}) vs 跟单({copy_side})",
                            slot.side
                        ),
                        trip_circuit: false,
                    };
                }
                if mode == "strict_reserve" && slot.reserved {
                    return GuardVerdict::Reject {
                        code: "MARTIN_SYMBOL_RESERVED".to_string(),
                        reason: format!("标的 {sym_up} 由马丁策略占用，已拦截跟单开/加仓"),
                        trip_circuit: false,
                    };
                }
            }

            if mode == "strict_reserve" && extra_reserved.iter().any(|s| s == &sym_up) {
                return GuardVerdict::Reject {
                    code: "MARTIN_SYMBOL_RESERVED".to_string(),
                    reason: format!("标的 {sym_up} 处于保留名单，已拦截跟单开/加仓"),
                    trip_circuit: false,
                };
            }

            GuardVerdict::Approve
        })
    }
}

pub struct ExposureGuard {
    pool: SqlitePool,
}

impl ExposureGuard {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }
}

impl RiskGuardPlugin for ExposureGuard {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "risk.exposure_guard".to_string(),
            kind: PluginKind::RiskGuard,
            name: "敞口上限".to_string(),
            version: "1.0.0".to_string(),
            default_enabled: true,
            configurable: true,
            core: false,
            ui_scope: PluginUiScope::CopytradeRisk,
        }
    }

    fn default_config(&self) -> Value {
        json!({
            "max_symbol_exposure_usd": 0.0,
            "max_total_exposure_usd": 0.0,
        })
    }

    fn validate_config(&self, cfg: &Value) -> Result<(), String> {
        let Some(obj) = cfg.as_object() else {
            return Err("config must be a JSON object".to_string());
        };
        for key in ["max_symbol_exposure_usd", "max_total_exposure_usd"] {
            if let Some(v) = obj.get(key) {
                let f = v
                    .as_f64()
                    .ok_or_else(|| format!("{key} must be a number"))?;
                if !f.is_finite() || f < 0.0 {
                    return Err(format!("{key} must be a non-negative finite number"));
                }
            }
        }
        Ok(())
    }

    fn evaluate<'a>(
        &'a self,
        ctx: &'a RiskCheckContext,
        config: &'a Value,
    ) -> BoxFuture<'a, GuardVerdict> {
        self.evaluate_for_user(crate::config_store::OWNER_USER_ID, ctx, config)
    }

    fn evaluate_for_user<'a>(
        &'a self,
        user_id: &'a str,
        ctx: &'a RiskCheckContext,
        config: &'a Value,
    ) -> BoxFuture<'a, GuardVerdict> {
        Box::pin(async move {
            let max_sym = config
                .get("max_symbol_exposure_usd")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let max_total = config
                .get("max_total_exposure_usd")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);

            if max_sym <= 0.0 && max_total <= 0.0 {
                return GuardVerdict::Approve;
            }

            let norm_uid = if user_id == "default" || user_id.trim().is_empty() {
                crate::config_store::OWNER_USER_ID
            } else {
                user_id
            };
            let sym_up = ctx.binance_symbol.trim().to_uppercase();
            let rows = sqlx::query(
                "SELECT binance_symbol, notional_usd FROM copy_trade_positions WHERE status = 'open' AND is_deleted = 0 AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))",
            )
            .bind(norm_uid)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default();

            let mut sym_exp = Decimal::ZERO;
            let mut total_exp = Decimal::ZERO;
            for r in rows {
                let s: String = r.try_get("binance_symbol").unwrap_or_default();
                let notional = get_decimal(&r, "notional_usd").abs();
                total_exp += notional;
                if s.eq_ignore_ascii_case(&sym_up) {
                    sym_exp += notional;
                }
            }

            let projected_sym = sym_exp + ctx.order_notional_usd.abs();
            let projected_total = total_exp + ctx.order_notional_usd.abs();

            if max_sym > 0.0 {
                let max_sym_dec = Decimal::from_f64_retain(max_sym).unwrap_or(Decimal::MAX);
                if projected_sym > max_sym_dec {
                    return GuardVerdict::Reject {
                        code: "SYMBOL_EXPOSURE_LIMIT".to_string(),
                        reason: format!(
                            "{sym_up} 预计敞口 {projected_sym:.2}U 超过上限 {max_sym:.2}U"
                        ),
                        trip_circuit: false,
                    };
                }
            }

            if max_total > 0.0 {
                let max_total_dec = Decimal::from_f64_retain(max_total).unwrap_or(Decimal::MAX);
                if projected_total > max_total_dec {
                    return GuardVerdict::Reject {
                        code: "TOTAL_EXPOSURE_LIMIT".to_string(),
                        reason: format!(
                            "总预计敞口 {projected_total:.2}U 超过上限 {max_total:.2}U"
                        ),
                        trip_circuit: false,
                    };
                }
            }

            GuardVerdict::Approve
        })
    }
}

pub struct DailyLossGuard {
    pool: SqlitePool,
}

impl DailyLossGuard {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }
}

impl RiskGuardPlugin for DailyLossGuard {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "risk.daily_loss_guard".to_string(),
            kind: PluginKind::RiskGuard,
            name: "日亏熔断".to_string(),
            version: "1.0.0".to_string(),
            default_enabled: true,
            configurable: true,
            core: false,
            ui_scope: PluginUiScope::CopytradeRisk,
        }
    }

    fn default_config(&self) -> Value {
        json!({
            "max_daily_loss_usd": 0.0,
            "auto_trip_circuit": true,
        })
    }

    fn validate_config(&self, cfg: &Value) -> Result<(), String> {
        let Some(obj) = cfg.as_object() else {
            return Err("config must be a JSON object".to_string());
        };
        if let Some(v) = obj.get("max_daily_loss_usd") {
            let f = v
                .as_f64()
                .ok_or_else(|| "max_daily_loss_usd must be a number".to_string())?;
            if !f.is_finite() || f < 0.0 {
                return Err("max_daily_loss_usd must be a non-negative finite number".to_string());
            }
        }
        if let Some(v) = obj.get("auto_trip_circuit") {
            if !v.is_boolean() {
                return Err("auto_trip_circuit must be a boolean".to_string());
            }
        }
        Ok(())
    }

    fn evaluate<'a>(
        &'a self,
        ctx: &'a RiskCheckContext,
        config: &'a Value,
    ) -> BoxFuture<'a, GuardVerdict> {
        self.evaluate_for_user(crate::config_store::OWNER_USER_ID, ctx, config)
    }

    fn evaluate_for_user<'a>(
        &'a self,
        user_id: &'a str,
        _ctx: &'a RiskCheckContext,
        config: &'a Value,
    ) -> BoxFuture<'a, GuardVerdict> {
        Box::pin(async move {
            let max_loss = config
                .get("max_daily_loss_usd")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            if max_loss <= 0.0 {
                return GuardVerdict::Approve;
            }
            let auto_trip = config
                .get("auto_trip_circuit")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);

            let norm_uid = if user_id == "default" || user_id.trim().is_empty() {
                crate::config_store::OWNER_USER_ID
            } else {
                user_id
            };
            let gmt8 = FixedOffset::east_opt(8 * 3600).unwrap();
            let today_gmt8 = Utc::now().with_timezone(&gmt8).date_naive();
            let rows = sqlx::query(
                "SELECT realized_pnl, closed_at FROM copy_trade_positions WHERE status = 'closed' AND is_deleted = 0 AND realized_pnl IS NOT NULL AND closed_at IS NOT NULL AND (user_id = ?1 OR (?1 = 'owner' AND user_id = 'default'))",
            )
            .bind(norm_uid)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default();

            let mut today_loss = Decimal::ZERO;
            for r in rows {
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

            let max_loss_dec = Decimal::from_f64_retain(max_loss).unwrap_or(Decimal::MAX);
            if today_loss >= max_loss_dec {
                return GuardVerdict::Reject {
                    code: "DAILY_LOSS_LIMIT".to_string(),
                    reason: format!(
                        "今日已实现亏损 {today_loss:.2}U 达到日亏上限 {max_loss:.2}U"
                    ),
                    trip_circuit: auto_trip,
                };
            }

            GuardVerdict::Approve
        })
    }
}
