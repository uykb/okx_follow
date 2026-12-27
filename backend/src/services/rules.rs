use chrono::Utc;
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};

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

    pub async fn get_config(&self) -> CopyRuleConfig {
        let Ok(Some(row)) = sqlx::query(
            "SELECT direction_filter, symbol_whitelist, symbol_blacklist FROM copy_rules WHERE id = 1 LIMIT 1",
        )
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

    pub async fn update_config(&self, mut cfg: CopyRuleConfig) -> Result<CopyRuleConfig, String> {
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
                id, direction_filter, symbol_whitelist, symbol_blacklist, updated_at
            ) VALUES (1, ?1, ?2, ?3, ?4)
            ON CONFLICT(id) DO UPDATE SET
                direction_filter = excluded.direction_filter,
                symbol_whitelist = excluded.symbol_whitelist,
                symbol_blacklist = excluded.symbol_blacklist,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(&cfg.direction_filter)
        .bind(&whitelist_json)
        .bind(&blacklist_json)
        .bind(&now_str)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("保存跟单规则失败: {e}"))?;

        Ok(cfg)
    }

    /// Evaluate copy rules for OPEN / ADD entries only. REDUCE / CLOSE must never call this.
    pub async fn evaluate_entry(&self, binance_symbol: &str, pos_side: &str) -> RuleVerdict {
        let cfg = self.get_config().await;
        let sym = binance_symbol.trim().to_uppercase();

        if cfg.symbol_blacklist.iter().any(|s| s == &sym) {
            return RuleVerdict::Skip(format!("Symbol {sym} is in copy rule blacklist"));
        }

        if !cfg.symbol_whitelist.is_empty() && !cfg.symbol_whitelist.iter().any(|s| s == &sym) {
            return RuleVerdict::Skip(format!("Symbol {sym} is not in copy rule whitelist"));
        }

        let is_long = pos_side.eq_ignore_ascii_case("long");
        let is_short = pos_side.eq_ignore_ascii_case("short");
        if cfg.direction_filter == "LONG_ONLY" && is_short {
            return RuleVerdict::Skip("Direction filter is LONG_ONLY".to_string());
        }
        if cfg.direction_filter == "SHORT_ONLY" && is_long {
            return RuleVerdict::Skip("Direction filter is SHORT_ONLY".to_string());
        }

        RuleVerdict::Allow
    }
}
