use std::{
    collections::HashMap,
    str::FromStr,
    sync::Arc,
    time::{Duration, Instant},
};

use chrono::Utc;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, SqlitePool};
use tokio::sync::{broadcast, RwLock};
use tokio_util::sync::CancellationToken;

use crate::{
    collectors::{binance::BinanceApi, okx_ws::OkxWsClient},
    config_store::ConfigStore,
    error::AppError,
    plugins::PluginRegistry,
    services::{
        notifier::{AppNotifier, NotifierBackend, StateDeltaEvent},
        r2_backup::R2BackupService,
    },
};

pub const PLUGIN_PRICE_ALERTS: &str = "sentinel.price_alerts";
pub const PLUGIN_FUNDING_RADAR: &str = "sentinel.funding_radar";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PriceAlertRow {
    pub id: i64,
    #[serde(skip_serializing, default = "default_owner_uid")]
    pub user_id: String,
    pub symbol: String,
    pub condition: String,
    pub target_price: String,
    pub note: String,
    pub triggered: bool,
    pub triggered_at: Option<String>,
    pub created_at: String,
}

fn default_owner_uid() -> String {
    crate::config_store::OWNER_USER_ID.to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FundingRateItem {
    pub symbol: String,
    pub funding_rate: f64,
    pub rate_pct: f64,
    pub annualized_pct: f64,
    pub mark_price: f64,
    pub next_funding_time: i64,
    pub is_extreme: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FundingRadarSnapshot {
    pub items: Vec<FundingRateItem>,
    pub extreme_count: usize,
    pub threshold_pct: f64,
    pub updated_at: String,
}

pub fn normalize_alert_symbol(raw: &str) -> String {
    let up = raw.trim().to_uppercase().replace('-', "");
    if up.ends_with("SWAP") {
        up.trim_end_matches("SWAP").to_string()
    } else {
        up
    }
}

pub fn symbol_to_okx_inst_id(symbol: &str) -> String {
    let up = normalize_alert_symbol(symbol);
    if let Some(base) = up.strip_suffix("USDT") {
        format!("{base}-USDT-SWAP")
    } else if let Some(base) = up.strip_suffix("USDC") {
        format!("{base}-USDC-SWAP")
    } else {
        up
    }
}

pub struct SentinelsService {
    pool: SqlitePool,
    config: Arc<ConfigStore>,
    okx_ws: Arc<OkxWsClient>,
    binance: Arc<dyn BinanceApi>,
    notifier: Arc<AppNotifier>,
    plugins: Arc<PluginRegistry>,
    r2_backup: Arc<R2BackupService>,
    state_delta_tx: broadcast::Sender<StateDeltaEvent>,
    http_client: reqwest::Client,
    funding_cache: RwLock<Option<(Instant, Vec<FundingRateItem>)>>,
}

impl SentinelsService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        pool: SqlitePool,
        config: Arc<ConfigStore>,
        okx_ws: Arc<OkxWsClient>,
        binance: Arc<dyn BinanceApi>,
        notifier: Arc<AppNotifier>,
        plugins: Arc<PluginRegistry>,
        r2_backup: Arc<R2BackupService>,
        state_delta_tx: broadcast::Sender<StateDeltaEvent>,
        http_client: reqwest::Client,
    ) -> Arc<Self> {
        Arc::new(Self {
            pool,
            config,
            okx_ws,
            binance,
            notifier,
            plugins,
            r2_backup,
            state_delta_tx,
            http_client,
            funding_cache: RwLock::new(None),
        })
    }

    fn emit_user_delta(&self, user_id: &str, topic: &str, action: &str, symbol: Option<&str>) {
        let _ = self
            .state_delta_tx
            .send(StateDeltaEvent::for_user(user_id, topic, action, symbol));
    }

    fn row_to_price_alert(row: &sqlx::sqlite::SqliteRow) -> PriceAlertRow {
        let triggered_int: i64 = row.try_get("triggered").unwrap_or(0);
        PriceAlertRow {
            id: row.try_get("id").unwrap_or(0),
            user_id: row
                .try_get::<String, _>("user_id")
                .unwrap_or_else(|_| crate::config_store::OWNER_USER_ID.to_string()),
            symbol: row.try_get("symbol").unwrap_or_default(),
            condition: row.try_get("condition").unwrap_or_default(),
            target_price: row.try_get("target_price").unwrap_or_default(),
            note: row.try_get("note").unwrap_or_default(),
            triggered: triggered_int != 0,
            triggered_at: row.try_get("triggered_at").ok().flatten(),
            created_at: row.try_get("created_at").unwrap_or_default(),
        }
    }

    pub async fn list_user_price_alerts(
        &self,
        user_id: &str,
        symbol: Option<&str>,
        include_triggered: bool,
    ) -> Result<Vec<PriceAlertRow>, AppError> {
        let sym_filter = symbol
            .map(normalize_alert_symbol)
            .filter(|s| !s.is_empty());

        let rows = match (sym_filter, include_triggered) {
            (Some(sym), true) => {
                sqlx::query(
                    "SELECT * FROM price_alerts WHERE user_id = ?1 AND symbol = ?2 ORDER BY triggered ASC, id DESC",
                )
                .bind(user_id)
                .bind(sym)
                .fetch_all(&self.pool)
                .await?
            }
            (Some(sym), false) => {
                sqlx::query(
                    "SELECT * FROM price_alerts WHERE user_id = ?1 AND symbol = ?2 AND triggered = 0 ORDER BY id DESC",
                )
                .bind(user_id)
                .bind(sym)
                .fetch_all(&self.pool)
                .await?
            }
            (None, true) => {
                sqlx::query(
                    "SELECT * FROM price_alerts WHERE user_id = ?1 ORDER BY triggered ASC, id DESC",
                )
                .bind(user_id)
                .fetch_all(&self.pool)
                .await?
            }
            (None, false) => {
                sqlx::query(
                    "SELECT * FROM price_alerts WHERE user_id = ?1 AND triggered = 0 ORDER BY id DESC",
                )
                .bind(user_id)
                .fetch_all(&self.pool)
                .await?
            }
        };
        Ok(rows.iter().map(Self::row_to_price_alert).collect())
    }

    pub async fn list_price_alerts(
        &self,
        symbol: Option<&str>,
        include_triggered: bool,
    ) -> Result<Vec<PriceAlertRow>, AppError> {
        self.list_user_price_alerts(
            crate::config_store::OWNER_USER_ID,
            symbol,
            include_triggered,
        )
        .await
    }

    pub async fn create_user_price_alert(
        &self,
        user_id: &str,
        symbol: &str,
        condition: &str,
        target_price: Decimal,
        note: &str,
    ) -> Result<PriceAlertRow, AppError> {
        let norm_sym = normalize_alert_symbol(symbol);
        if norm_sym.is_empty() {
            return Err(AppError::bad_request(42200, "symbol 不能为空"));
        }
        let cond = condition.trim().to_uppercase();
        if !matches!(cond.as_str(), "ABOVE" | "BELOW") {
            return Err(AppError::bad_request(42200, "condition 仅支持 ABOVE 或 BELOW"));
        }
        if target_price <= Decimal::ZERO {
            return Err(AppError::bad_request(42200, "target_price 必须大于 0"));
        }

        let max_alerts: i64 = sqlx::query_scalar(
            "SELECT quota_max_price_alerts FROM users WHERE id = ?1 LIMIT 1",
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
        .flatten()
        .unwrap_or_else(|| self.config.default_quotas().max_price_alerts);
        let active_cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM price_alerts WHERE user_id = ?1 AND triggered = 0",
        )
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
        .unwrap_or(0);
        if active_cnt >= max_alerts {
            return Err(AppError::conflict(format!(
                "已达到最大价格警报上限（{max_alerts} 条）"
            )));
        }

        let price_str = target_price.normalize().to_string();
        let clean_note = note.trim().chars().take(64).collect::<String>();
        let now_str = Utc::now().to_rfc3339();

        let res = sqlx::query(
            r#"
            INSERT INTO price_alerts (user_id, symbol, condition, target_price, note, triggered, created_at)
            VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6)
            "#,
        )
        .bind(user_id)
        .bind(&norm_sym)
        .bind(&cond)
        .bind(&price_str)
        .bind(&clean_note)
        .bind(&now_str)
        .execute(&self.pool)
        .await?;

        self.r2_backup.trigger_sync();
        self.emit_user_delta(user_id, "price_alerts", "created", Some(&norm_sym));

        Ok(PriceAlertRow {
            id: res.last_insert_rowid(),
            user_id: user_id.to_string(),
            symbol: norm_sym,
            condition: cond,
            target_price: price_str,
            note: clean_note,
            triggered: false,
            triggered_at: None,
            created_at: now_str,
        })
    }

    pub async fn create_price_alert(
        &self,
        symbol: &str,
        condition: &str,
        target_price: Decimal,
        note: &str,
    ) -> Result<PriceAlertRow, AppError> {
        self.create_user_price_alert(
            crate::config_store::OWNER_USER_ID,
            symbol,
            condition,
            target_price,
            note,
        )
        .await
    }

    pub async fn delete_user_price_alert(&self, user_id: &str, id: i64) -> Result<bool, AppError> {
        let sym: Option<String> = sqlx::query_scalar(
            "SELECT symbol FROM price_alerts WHERE id = ?1 AND user_id = ?2 LIMIT 1",
        )
        .bind(id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?;
        let res = sqlx::query("DELETE FROM price_alerts WHERE id = ?1 AND user_id = ?2")
            .bind(id)
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        if res.rows_affected() > 0 {
            self.r2_backup.trigger_sync();
            self.emit_user_delta(user_id, "price_alerts", "deleted", sym.as_deref());
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub async fn delete_price_alert(&self, id: i64) -> Result<bool, AppError> {
        self.delete_user_price_alert(crate::config_store::OWNER_USER_ID, id)
            .await
    }

    pub async fn evaluate_price_alerts(&self) -> usize {
        if !self.plugins.is_enabled(PLUGIN_PRICE_ALERTS) {
            return 0;
        }
        let rows = match sqlx::query(
            "SELECT * FROM price_alerts WHERE triggered = 0 ORDER BY id ASC",
        )
        .fetch_all(&self.pool)
        .await
        {
            Ok(r) => r,
            Err(_) => return 0,
        };
        if rows.is_empty() {
            return 0;
        }

        let mut grouped: HashMap<String, Vec<PriceAlertRow>> = HashMap::new();
        for r in &rows {
            let alert = Self::row_to_price_alert(r);
            grouped.entry(alert.symbol.clone()).or_default().push(alert);
        }

        let mut fired = 0usize;
        for (symbol, alerts) in grouped {
            let inst_id = symbol_to_okx_inst_id(&symbol);
            let live_px = match self.okx_ws.get_price(&inst_id).await {
                Some(p) if p > Decimal::ZERO => Some(p),
                _ => self.binance.get_mark_price(&symbol).await,
            };
            let Some(price) = live_px.filter(|p| *p > Decimal::ZERO) else {
                continue;
            };

            for alert in alerts {
                let Ok(target) = Decimal::from_str(&alert.target_price) else {
                    continue;
                };
                let hit = match alert.condition.as_str() {
                    "ABOVE" => price >= target,
                    "BELOW" => price <= target,
                    _ => false,
                };
                if !hit {
                    continue;
                }
                let now_str = Utc::now().to_rfc3339();
                let updated = sqlx::query(
                    "UPDATE price_alerts SET triggered = 1, triggered_at = ?1 WHERE id = ?2 AND triggered = 0",
                )
                .bind(&now_str)
                .bind(alert.id)
                .execute(&self.pool)
                .await;
                if let Ok(res) = updated {
                    if res.rows_affected() == 1 {
                        fired += 1;
                        let dir = if alert.condition == "ABOVE" {
                            "上穿"
                        } else {
                            "下破"
                        };
                        let title = format!("价格警报 · {symbol} {dir} {}", alert.target_price);
                        let body = if alert.note.is_empty() {
                            format!("当前价格 {} 已{dir}目标 {}", price.normalize(), alert.target_price)
                        } else {
                            format!(
                                "{} · 当前 {} 已{dir}目标 {}",
                                alert.note,
                                price.normalize(),
                                alert.target_price
                            )
                        };
                        self.notifier
                            .publish_user_app_alert(&alert.user_id, "price_alert", "warning", &title, &body)
                            .await;
                        self.r2_backup.trigger_sync();
                        self.emit_user_delta(&alert.user_id, "price_alerts", "triggered", Some(&symbol));
                    }
                }
            }
        }
        fired
    }

    pub async fn fetch_funding_rates(
        &self,
        limit: usize,
        threshold_override: Option<f64>,
        force: bool,
    ) -> Result<FundingRadarSnapshot, AppError> {
        let cfg_val = self.plugins.get_config(PLUGIN_FUNDING_RADAR);
        let default_threshold = cfg_val
            .get("abs_rate_warn_pct")
            .and_then(|v| v.as_f64())
            .filter(|f| f.is_finite() && *f > 0.0)
            .unwrap_or(0.08);
        let threshold = threshold_override
            .filter(|f| f.is_finite() && *f > 0.0)
            .unwrap_or(default_threshold);

        let raw_items: Vec<FundingRateItem> = {
            let cached = if !force {
                let guard = self.funding_cache.read().await;
                guard
                    .as_ref()
                    .filter(|(at, _)| at.elapsed() < Duration::from_secs(30))
                    .map(|(_, items)| items.clone())
            } else {
                None
            };

            if let Some(items) = cached {
                items
            } else {
                let base_url = self.config.snapshot().binance_futures_base_url.clone();
                let url = format!("{base_url}/fapi/v1/premiumIndex");
                let resp = self
                    .http_client
                    .get(&url)
                    .timeout(Duration::from_secs(8))
                    .send()
                    .await
                    .map_err(|e| AppError::upstream(502, format!("拉取资金费率失败: {e}")))?;
                if !resp.status().is_success() {
                    return Err(AppError::upstream(
                        resp.status().as_u16() as i32,
                        format!("premiumIndex HTTP {}", resp.status()),
                    ));
                }
                let arr: Value = resp
                    .json()
                    .await
                    .map_err(|e| AppError::upstream(502, format!("解析资金费率失败: {e}")))?;
                let list = arr.as_array().cloned().unwrap_or_default();
                let mut parsed = Vec::with_capacity(list.len());
                for item in list {
                    let symbol = item
                        .get("symbol")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_uppercase();
                    if !symbol.ends_with("USDT") {
                        continue;
                    }
                    let funding_rate = item
                        .get("lastFundingRate")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<f64>().ok())
                        .unwrap_or(0.0);
                    let mark_price = item
                        .get("markPrice")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<f64>().ok())
                        .unwrap_or(0.0);
                    let next_funding_time = item
                        .get("nextFundingTime")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0);
                    let rate_pct = (funding_rate * 100.0 * 10_000.0).round() / 10_000.0;
                    let annualized_pct = (rate_pct * 3.0 * 365.0 * 100.0).round() / 100.0;
                    parsed.push(FundingRateItem {
                        symbol,
                        funding_rate,
                        rate_pct,
                        annualized_pct,
                        mark_price,
                        next_funding_time,
                        is_extreme: false,
                    });
                }
                parsed.sort_by(|a, b| {
                    b.rate_pct
                        .abs()
                        .partial_cmp(&a.rate_pct.abs())
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                let mut guard = self.funding_cache.write().await;
                *guard = Some((Instant::now(), parsed.clone()));
                parsed
            }
        };

        let mut items: Vec<FundingRateItem> = raw_items
            .into_iter()
            .map(|mut it| {
                it.is_extreme = it.rate_pct.abs() >= threshold;
                it
            })
            .collect();
        let extreme_count = items.iter().filter(|it| it.is_extreme).count();
        items.truncate(limit.clamp(1, 100));

        Ok(FundingRadarSnapshot {
            items,
            extreme_count,
            threshold_pct: threshold,
            updated_at: Utc::now().to_rfc3339(),
        })
    }

    pub async fn scan_funding_extremes(&self) -> usize {
        if !self.plugins.is_enabled(PLUGIN_FUNDING_RADAR) {
            return 0;
        }
        let cfg_val = self.plugins.get_config(PLUGIN_FUNDING_RADAR);
        let cooldown_sec = cfg_val
            .get("cooldown_sec")
            .and_then(|v| v.as_i64())
            .unwrap_or(3600)
            .clamp(60, 86400);

        let Ok(snap) = self.fetch_funding_rates(10, None, true).await else {
            return 0;
        };

        let mut alerted = 0usize;
        for item in snap.items.iter().filter(|i| i.is_extreme).take(5) {
            let dedup_key = format!("funding_extreme:{}", item.symbol);
            let dir = if item.rate_pct >= 0.0 {
                "多头付费"
            } else {
                "空头付费"
            };
            let html = format!(
                "⚠️ <b>【资金费率哨兵】</b>\n\
                 🪙 <code>{}</code> · {dir}\n\
                 费率: <b>{:+.4}%</b> (年化 {:+.1}%)",
                item.symbol, item.rate_pct, item.annualized_pct
            );
            if self
                .notifier
                .send_alert_with_cooldown(&dedup_key, cooldown_sec, &html)
                .await
            {
                alerted += 1;
            }
        }
        alerted
    }

    pub fn spawn_background(
        self: &Arc<Self>,
        cancel: CancellationToken,
    ) -> Vec<tokio::task::JoinHandle<()>> {
        let price_svc = self.clone();
        let price_cancel = cancel.clone();
        let price_handle = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(3));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = price_cancel.cancelled() => break,
                    _ = interval.tick() => {
                        price_svc.evaluate_price_alerts().await;
                    }
                }
            }
        });

        let funding_svc = self.clone();
        let funding_handle = tokio::spawn(async move {
            loop {
                let poll_sec = funding_svc
                    .plugins
                    .get_config(PLUGIN_FUNDING_RADAR)
                    .get("poll_interval_sec")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(300)
                    .clamp(30, 3600);
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_secs(poll_sec)) => {
                        funding_svc.scan_funding_extremes().await;
                    }
                }
            }
        });

        vec![price_handle, funding_handle]
    }
}
