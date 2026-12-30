use chrono::Utc;
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};

use crate::{config_store::OWNER_USER_ID, db::get_opt_decimal};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CopyRuleConfig {
    pub direction_filter: String,
    pub symbol_whitelist: Vec<String>,
    pub symbol_blacklist: Vec<String>,
}

impl Default for CopyRuleConfig {
    fn default() -> Self {
        Self {
            direction_filter: "BOTH".to_string(),
            symbol_whitelist: Vec::new(),
            symbol_blacklist: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TraderCopyRule {
    pub trader_id: i64,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub notional_multiplier: Option<f64>,
    #[serde(default)]
    pub direction_filter: Option<String>,
    #[serde(default)]
    pub reverse_copy: bool,
    #[serde(default)]
    pub take_profit_pct: Option<f64>,
    #[serde(default)]
    pub stop_loss_pct: Option<f64>,
    #[serde(default)]
    pub symbol_whitelist: Vec<String>,
    #[serde(default)]
    pub symbol_blacklist: Vec<String>,
    #[serde(default)]
    pub sizing_mode: Option<String>,
    #[serde(default)]
    pub copy_ratio: Option<f64>,
    #[serde(default)]
    pub fixed_notional_usd: Option<f64>,
    #[serde(default)]
    pub max_order_notional_usd: Option<f64>,
    #[serde(default)]
    pub below_min_action: Option<String>,
    #[serde(default)]
    pub leverage_mode: Option<String>,
    #[serde(default)]
    pub fixed_leverage: Option<i64>,
    #[serde(default)]
    pub invest_amount_usd: Option<f64>,
    #[serde(default)]
    pub trader_ref_equity_usd: Option<f64>,
    #[serde(default)]
    pub smart_scale: Option<f64>,
    #[serde(default)]
    pub trader_stop_loss_usd: Option<f64>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug)]
pub struct EffectiveTraderRule {
    pub notional_multiplier: Option<f64>,
    pub direction_filter: String,
    pub reverse_copy: bool,
    pub take_profit_pct: Option<f64>,
    pub stop_loss_pct: Option<f64>,
    pub symbol_whitelist: Vec<String>,
    pub symbol_blacklist: Vec<String>,
    pub sizing_mode: Option<String>,
    pub copy_ratio: Option<f64>,
    pub fixed_notional_usd: Option<f64>,
    pub max_order_notional_usd: Option<f64>,
    pub below_min_action: Option<String>,
    pub leverage_mode: Option<String>,
    pub fixed_leverage: Option<i64>,
    pub invest_amount_usd: Option<f64>,
    pub trader_ref_equity_usd: Option<f64>,
    pub smart_scale: Option<f64>,
    pub trader_stop_loss_usd: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RuleVerdict {
    Allow,
    Skip(String),
}

pub struct CopyRuleEngine {
    pool: SqlitePool,
}

impl CopyRuleEngine {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    fn normalize_symbols(items: Vec<String>) -> Vec<String> {
        let mut out = Vec::new();
        for raw in items {
            let norm = raw.trim().to_uppercase();
            if !norm.is_empty() && !out.contains(&norm) {
                out.push(norm);
            }
        }
        out
    }

    fn parse_symbol_list(json_str: &str) -> Vec<String> {
        serde_json::from_str::<Vec<String>>(json_str)
            .map(Self::normalize_symbols)
            .unwrap_or_default()
    }

    pub async fn get_config_for(&self, user_id: &str) -> CopyRuleConfig {
        let Ok(Some(row)) = sqlx::query(
            "SELECT direction_filter, symbol_whitelist, symbol_blacklist FROM copy_rules WHERE user_id = ?1 LIMIT 1",
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        else {
            return CopyRuleConfig::default();
        };

        let direction_filter: String = row
            .try_get::<String, _>("direction_filter")
            .unwrap_or_else(|_| "BOTH".to_string());
        let whitelist_raw: String = row
            .try_get::<String, _>("symbol_whitelist")
            .unwrap_or_else(|_| "[]".to_string());
        let blacklist_raw: String = row
            .try_get::<String, _>("symbol_blacklist")
            .unwrap_or_else(|_| "[]".to_string());

        CopyRuleConfig {
            direction_filter,
            symbol_whitelist: Self::parse_symbol_list(&whitelist_raw),
            symbol_blacklist: Self::parse_symbol_list(&blacklist_raw),
        }
    }

    pub async fn get_config(&self) -> CopyRuleConfig {
        self.get_config_for(OWNER_USER_ID).await
    }

    pub async fn update_config_for(
        &self,
        user_id: &str,
        mut cfg: CopyRuleConfig,
    ) -> Result<CopyRuleConfig, String> {
        cfg.direction_filter = cfg.direction_filter.trim().to_ascii_uppercase();
        if !matches!(
            cfg.direction_filter.as_str(),
            "BOTH" | "LONG_ONLY" | "SHORT_ONLY"
        ) {
            return Err("direction_filter 必须为 BOTH、LONG_ONLY 或 SHORT_ONLY".to_string());
        }

        cfg.symbol_whitelist = Self::normalize_symbols(cfg.symbol_whitelist);
        cfg.symbol_blacklist = Self::normalize_symbols(cfg.symbol_blacklist);

        let whitelist_json =
            serde_json::to_string(&cfg.symbol_whitelist).unwrap_or_else(|_| "[]".to_string());
        let blacklist_json =
            serde_json::to_string(&cfg.symbol_blacklist).unwrap_or_else(|_| "[]".to_string());
        let now_str = Utc::now().to_rfc3339();

        sqlx::query(
            r#"
            INSERT INTO copy_rules (
                user_id, direction_filter, symbol_whitelist, symbol_blacklist, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(user_id) DO UPDATE SET
                direction_filter = excluded.direction_filter,
                symbol_whitelist = excluded.symbol_whitelist,
                symbol_blacklist = excluded.symbol_blacklist,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(user_id)
        .bind(&cfg.direction_filter)
        .bind(&whitelist_json)
        .bind(&blacklist_json)
        .bind(&now_str)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("保存跟单规则失败: {e}"))?;

        Ok(cfg)
    }

    pub async fn update_config(&self, cfg: CopyRuleConfig) -> Result<CopyRuleConfig, String> {
        self.update_config_for(OWNER_USER_ID, cfg).await
    }

    fn row_to_trader_rule(r: &sqlx::sqlite::SqliteRow) -> TraderCopyRule {
        let whitelist_raw: String = r
            .try_get::<String, _>("symbol_whitelist")
            .unwrap_or_else(|_| "[]".to_string());
        let blacklist_raw: String = r
            .try_get::<String, _>("symbol_blacklist")
            .unwrap_or_else(|_| "[]".to_string());
        let dec_to_opt = |col: &str| {
            get_opt_decimal(r, col).and_then(|d| d.to_string().parse::<f64>().ok())
        };
        TraderCopyRule {
            trader_id: r.try_get("trader_id").unwrap_or(0),
            enabled: r.try_get("enabled").unwrap_or(true),
            notional_multiplier: dec_to_opt("notional_multiplier"),
            direction_filter: r.try_get("direction_filter").ok().flatten(),
            reverse_copy: r.try_get("reverse_copy").unwrap_or(false),
            take_profit_pct: dec_to_opt("take_profit_pct"),
            stop_loss_pct: dec_to_opt("stop_loss_pct"),
            symbol_whitelist: Self::parse_symbol_list(&whitelist_raw),
            symbol_blacklist: Self::parse_symbol_list(&blacklist_raw),
            sizing_mode: r.try_get("sizing_mode").ok().flatten(),
            copy_ratio: dec_to_opt("copy_ratio"),
            fixed_notional_usd: dec_to_opt("fixed_notional_usd"),
            max_order_notional_usd: dec_to_opt("max_order_notional_usd"),
            below_min_action: r.try_get("below_min_action").ok().flatten(),
            leverage_mode: r.try_get("leverage_mode").ok().flatten(),
            fixed_leverage: r.try_get("fixed_leverage").ok().flatten(),
            invest_amount_usd: dec_to_opt("invest_amount_usd"),
            trader_ref_equity_usd: dec_to_opt("trader_ref_equity_usd"),
            smart_scale: dec_to_opt("smart_scale"),
            trader_stop_loss_usd: dec_to_opt("trader_stop_loss_usd"),
        }
    }

    pub async fn list_trader_rules_for(&self, user_id: &str) -> Vec<TraderCopyRule> {
        let rows = sqlx::query(
            "SELECT * FROM trader_copy_rules WHERE user_id = ?1 ORDER BY trader_id ASC",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        rows.iter().map(Self::row_to_trader_rule).collect()
    }

    pub async fn list_trader_rules(&self) -> Vec<TraderCopyRule> {
        self.list_trader_rules_for(OWNER_USER_ID).await
    }

    pub async fn get_trader_rule_for(
        &self,
        user_id: &str,
        trader_id: i64,
    ) -> Option<TraderCopyRule> {
        let row = sqlx::query(
            "SELECT * FROM trader_copy_rules WHERE user_id = ?1 AND trader_id = ?2 LIMIT 1",
        )
        .bind(user_id)
        .bind(trader_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()?;
        Some(Self::row_to_trader_rule(&row))
    }

    pub async fn get_trader_rule(&self, trader_id: i64) -> Option<TraderCopyRule> {
        self.get_trader_rule_for(OWNER_USER_ID, trader_id).await
    }

    pub async fn upsert_trader_rule_for(
        &self,
        user_id: &str,
        mut rule: TraderCopyRule,
    ) -> Result<TraderCopyRule, String> {
        if rule.trader_id <= 0 {
            return Err("trader_id must be positive".to_string());
        }
        if let Some(m) = rule.notional_multiplier {
            if !m.is_finite() || !(0.01..=100.0).contains(&m) {
                return Err("notional_multiplier must be in 0.01..=100.0".to_string());
            }
        }
        if let Some(ref dir) = rule.direction_filter {
            let norm = dir.trim().to_ascii_uppercase();
            if norm.is_empty() {
                rule.direction_filter = None;
            } else if matches!(norm.as_str(), "BOTH" | "LONG_ONLY" | "SHORT_ONLY") {
                rule.direction_filter = Some(norm);
            } else {
                return Err("direction_filter must be BOTH, LONG_ONLY, or SHORT_ONLY".to_string());
            }
        }
        for (label, opt) in [
            ("take_profit_pct", rule.take_profit_pct),
            ("stop_loss_pct", rule.stop_loss_pct),
        ] {
            if let Some(v) = opt {
                if !v.is_finite() || !(0.1..=500.0).contains(&v) {
                    return Err(format!("{label} must be in 0.1..=500.0"));
                }
            }
        }
        if let Some(ref mode) = rule.sizing_mode {
            let norm = mode.trim().to_ascii_lowercase();
            if norm.is_empty() {
                rule.sizing_mode = None;
            } else if matches!(
                norm.as_str(),
                "min_notional_mult" | "fixed_notional" | "proportional" | "smart_ratio"
            ) {
                rule.sizing_mode = Some(norm);
            } else {
                return Err(
                    "sizing_mode must be min_notional_mult, fixed_notional, proportional, or smart_ratio"
                        .to_string(),
                );
            }
        }
        if let Some(r) = rule.copy_ratio {
            if !r.is_finite() || !(0.0001..=100.0).contains(&r) {
                return Err("copy_ratio must be in 0.0001..=100.0".to_string());
            }
        }
        if let Some(v) = rule.fixed_notional_usd {
            if !v.is_finite() || !(1.0..=1_000_000.0).contains(&v) {
                return Err("fixed_notional_usd must be in 1.0..=1000000.0".to_string());
            }
        }
        if let Some(v) = rule.max_order_notional_usd {
            if !v.is_finite() || !(1.0..=10_000_000.0).contains(&v) {
                return Err("max_order_notional_usd must be in 1.0..=10000000.0".to_string());
            }
        }
        if let Some(ref act) = rule.below_min_action {
            let norm = act.trim().to_ascii_uppercase();
            if norm.is_empty() {
                rule.below_min_action = None;
            } else if matches!(norm.as_str(), "SKIP" | "CLAMP_MIN") {
                rule.below_min_action = Some(norm);
            } else {
                return Err("below_min_action must be SKIP or CLAMP_MIN".to_string());
            }
        }
        if let Some(ref lm) = rule.leverage_mode {
            let norm = lm.trim().to_ascii_uppercase();
            if norm.is_empty() {
                rule.leverage_mode = None;
            } else if matches!(norm.as_str(), "MAX_CAP" | "FOLLOW_TRADER" | "FIXED") {
                rule.leverage_mode = Some(norm);
            } else {
                return Err("leverage_mode must be MAX_CAP, FOLLOW_TRADER, or FIXED".to_string());
            }
        }
        if let Some(lev) = rule.fixed_leverage {
            if !(1..=125).contains(&lev) {
                return Err("fixed_leverage must be in 1..=125".to_string());
            }
        }
        if let Some(v) = rule.invest_amount_usd {
            if !v.is_finite() || !(1.0..=10_000_000.0).contains(&v) {
                return Err("invest_amount_usd must be in 1.0..=10000000.0".to_string());
            }
        }
        if let Some(v) = rule.trader_ref_equity_usd {
            if !v.is_finite() || !(1.0..=1_000_000_000.0).contains(&v) {
                return Err("trader_ref_equity_usd must be in 1.0..=1000000000.0".to_string());
            }
        }
        if let Some(v) = rule.smart_scale {
            if !v.is_finite() || !(0.1..=10.0).contains(&v) {
                return Err("smart_scale must be in 0.1..=10.0".to_string());
            }
        }
        if let Some(v) = rule.trader_stop_loss_usd {
            if !v.is_finite() || !(1.0..=10_000_000.0).contains(&v) {
                return Err("trader_stop_loss_usd must be in 1.0..=10000000.0".to_string());
            }
        }

        rule.symbol_whitelist = Self::normalize_symbols(rule.symbol_whitelist);
        rule.symbol_blacklist = Self::normalize_symbols(rule.symbol_blacklist);
        let wl_json =
            serde_json::to_string(&rule.symbol_whitelist).unwrap_or_else(|_| "[]".to_string());
        let bl_json =
            serde_json::to_string(&rule.symbol_blacklist).unwrap_or_else(|_| "[]".to_string());
        let now_str = Utc::now().to_rfc3339();

        sqlx::query(
            r#"
            INSERT INTO trader_copy_rules (
                user_id, trader_id, enabled, notional_multiplier, direction_filter,
                reverse_copy, take_profit_pct, stop_loss_pct,
                symbol_whitelist, symbol_blacklist,
                sizing_mode, copy_ratio, fixed_notional_usd, max_order_notional_usd,
                below_min_action, leverage_mode, fixed_leverage,
                invest_amount_usd, trader_ref_equity_usd, smart_scale, trader_stop_loss_usd,
                updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22)
            ON CONFLICT(user_id, trader_id) DO UPDATE SET
                enabled = excluded.enabled,
                notional_multiplier = excluded.notional_multiplier,
                direction_filter = excluded.direction_filter,
                reverse_copy = excluded.reverse_copy,
                take_profit_pct = excluded.take_profit_pct,
                stop_loss_pct = excluded.stop_loss_pct,
                symbol_whitelist = excluded.symbol_whitelist,
                symbol_blacklist = excluded.symbol_blacklist,
                sizing_mode = excluded.sizing_mode,
                copy_ratio = excluded.copy_ratio,
                fixed_notional_usd = excluded.fixed_notional_usd,
                max_order_notional_usd = excluded.max_order_notional_usd,
                below_min_action = excluded.below_min_action,
                leverage_mode = excluded.leverage_mode,
                fixed_leverage = excluded.fixed_leverage,
                invest_amount_usd = excluded.invest_amount_usd,
                trader_ref_equity_usd = excluded.trader_ref_equity_usd,
                smart_scale = excluded.smart_scale,
                trader_stop_loss_usd = excluded.trader_stop_loss_usd,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(user_id)
        .bind(rule.trader_id)
        .bind(rule.enabled)
        .bind(rule.notional_multiplier.map(|v| format!("{v:.4}")))
        .bind(rule.direction_filter.as_deref())
        .bind(rule.reverse_copy)
        .bind(rule.take_profit_pct.map(|v| format!("{v:.4}")))
        .bind(rule.stop_loss_pct.map(|v| format!("{v:.4}")))
        .bind(&wl_json)
        .bind(&bl_json)
        .bind(rule.sizing_mode.as_deref())
        .bind(rule.copy_ratio.map(|v| format!("{v:.6}")))
        .bind(rule.fixed_notional_usd.map(|v| format!("{v:.8}")))
        .bind(rule.max_order_notional_usd.map(|v| format!("{v:.8}")))
        .bind(rule.below_min_action.as_deref())
        .bind(rule.leverage_mode.as_deref())
        .bind(rule.fixed_leverage)
        .bind(rule.invest_amount_usd.map(|v| format!("{v:.8}")))
        .bind(rule.trader_ref_equity_usd.map(|v| format!("{v:.8}")))
        .bind(rule.smart_scale.map(|v| format!("{v:.4}")))
        .bind(rule.trader_stop_loss_usd.map(|v| format!("{v:.8}")))
        .bind(&now_str)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("Failed saving trader copy rule: {e}"))?;

        Ok(rule)
    }

    pub async fn upsert_trader_rule(
        &self,
        rule: TraderCopyRule,
    ) -> Result<TraderCopyRule, String> {
        self.upsert_trader_rule_for(OWNER_USER_ID, rule).await
    }

    pub async fn delete_trader_rule_for(
        &self,
        user_id: &str,
        trader_id: i64,
    ) -> Result<bool, String> {
        let res = sqlx::query(
            "DELETE FROM trader_copy_rules WHERE user_id = ?1 AND trader_id = ?2",
        )
        .bind(user_id)
        .bind(trader_id)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("Failed deleting trader copy rule: {e}"))?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn delete_trader_rule(&self, trader_id: i64) -> Result<bool, String> {
        self.delete_trader_rule_for(OWNER_USER_ID, trader_id).await
    }

    pub async fn resolve_for_trader_user(
        &self,
        user_id: &str,
        trader_id: i64,
    ) -> EffectiveTraderRule {
        let global = self.get_config_for(user_id).await;
        let Some(ov) = self
            .get_trader_rule_for(user_id, trader_id)
            .await
            .filter(|r| r.enabled)
        else {
            return EffectiveTraderRule {
                notional_multiplier: None,
                direction_filter: global.direction_filter,
                reverse_copy: false,
                take_profit_pct: None,
                stop_loss_pct: None,
                symbol_whitelist: global.symbol_whitelist,
                symbol_blacklist: global.symbol_blacklist,
                sizing_mode: None,
                copy_ratio: None,
                fixed_notional_usd: None,
                max_order_notional_usd: None,
                below_min_action: None,
                leverage_mode: None,
                fixed_leverage: None,
                invest_amount_usd: None,
                trader_ref_equity_usd: None,
                smart_scale: None,
                trader_stop_loss_usd: None,
            };
        };

        let mut merged_bl = global.symbol_blacklist;
        for sym in ov.symbol_blacklist {
            if !merged_bl.contains(&sym) {
                merged_bl.push(sym);
            }
        }
        let wl = if !ov.symbol_whitelist.is_empty() {
            ov.symbol_whitelist
        } else {
            global.symbol_whitelist
        };
        EffectiveTraderRule {
            notional_multiplier: ov.notional_multiplier,
            direction_filter: ov.direction_filter.unwrap_or(global.direction_filter),
            reverse_copy: ov.reverse_copy,
            take_profit_pct: ov.take_profit_pct,
            stop_loss_pct: ov.stop_loss_pct,
            symbol_whitelist: wl,
            symbol_blacklist: merged_bl,
            sizing_mode: ov.sizing_mode,
            copy_ratio: ov.copy_ratio,
            fixed_notional_usd: ov.fixed_notional_usd,
            max_order_notional_usd: ov.max_order_notional_usd,
            below_min_action: ov.below_min_action,
            leverage_mode: ov.leverage_mode,
            fixed_leverage: ov.fixed_leverage,
            invest_amount_usd: ov.invest_amount_usd,
            trader_ref_equity_usd: ov.trader_ref_equity_usd,
            smart_scale: ov.smart_scale,
            trader_stop_loss_usd: ov.trader_stop_loss_usd,
        }
    }

    pub async fn resolve_for_trader(&self, trader_id: i64) -> EffectiveTraderRule {
        self.resolve_for_trader_user(OWNER_USER_ID, trader_id).await
    }

    fn evaluate_against(
        direction_filter: &str,
        whitelist: &[String],
        blacklist: &[String],
        binance_symbol: &str,
        pos_side: &str,
    ) -> RuleVerdict {
        let sym = binance_symbol.trim().to_uppercase();
        if blacklist.iter().any(|s| s == &sym) {
            return RuleVerdict::Skip(format!("Symbol {sym} is in copy rule blacklist"));
        }
        if !whitelist.is_empty() && !whitelist.iter().any(|s| s == &sym) {
            return RuleVerdict::Skip(format!("Symbol {sym} is not in copy rule whitelist"));
        }
        let is_long = pos_side.eq_ignore_ascii_case("long");
        let is_short = pos_side.eq_ignore_ascii_case("short");
        if direction_filter == "LONG_ONLY" && is_short {
            return RuleVerdict::Skip("Direction filter is LONG_ONLY".to_string());
        }
        if direction_filter == "SHORT_ONLY" && is_long {
            return RuleVerdict::Skip("Direction filter is SHORT_ONLY".to_string());
        }
        RuleVerdict::Allow
    }

    /// Evaluate copy rules for OPEN / ADD entries only. REDUCE / CLOSE must never call this.
    pub async fn evaluate_entry(&self, binance_symbol: &str, pos_side: &str) -> RuleVerdict {
        let cfg = self.get_config().await;
        Self::evaluate_against(
            &cfg.direction_filter,
            &cfg.symbol_whitelist,
            &cfg.symbol_blacklist,
            binance_symbol,
            pos_side,
        )
    }

    pub async fn evaluate_entry_for_trader_user(
        &self,
        user_id: &str,
        trader_id: i64,
        binance_symbol: &str,
        effective_pos_side: &str,
    ) -> RuleVerdict {
        let eff = self.resolve_for_trader_user(user_id, trader_id).await;
        Self::evaluate_against(
            &eff.direction_filter,
            &eff.symbol_whitelist,
            &eff.symbol_blacklist,
            binance_symbol,
            effective_pos_side,
        )
    }

    pub async fn evaluate_entry_for_trader(
        &self,
        trader_id: i64,
        binance_symbol: &str,
        effective_pos_side: &str,
    ) -> RuleVerdict {
        self.evaluate_entry_for_trader_user(OWNER_USER_ID, trader_id, binance_symbol, effective_pos_side)
            .await
    }
}
