use std::{collections::HashMap, sync::{Mutex, RwLock}, time::Duration};

use chrono::{DateTime, FixedOffset, Timelike, Utc};
use futures::future::BoxFuture;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Row, SqlitePool};
use tokio::{sync::broadcast, time::sleep};

use crate::{config::Settings, error::AppError, models::PositionEvent};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppNotification {
    pub id: i64,
    pub category: String,
    pub severity: String,
    pub title: String,
    pub body: String,
    pub route: String,
    pub read_at: Option<String>,
    pub acked_at: Option<String>,
    pub created_at: String,
}

pub fn route_for_category(category: &str) -> &'static str {
    match category {
        "martin" => "/martin",
        "copytrade" | "risk" => "/copytrade",
        "signal" => "/positions",
        _ => "/alerts",
    }
}

pub fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    let decoded = out
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    decoded
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn infer_severity_and_category(plain_text: &str) -> (&'static str, &'static str) {
    let severity = if [
        "熔断",
        "失败",
        "紧急",
        "🚨",
        "告警",
        "断线",
        "异常",
    ]
    .iter()
    .any(|kw| plain_text.contains(kw))
    {
        "critical"
    } else if ["⚠️", "暂停", "偏移"]
        .iter()
        .any(|kw| plain_text.contains(kw))
    {
        "warning"
    } else {
        "info"
    };

    let lower = plain_text.to_lowercase();
    let category = if plain_text.contains("马丁")
        || lower.contains("hypeusdt")
        || lower.contains("martin")
    {
        "martin"
    } else if ["熔断", "风控", "急停", "风险"]
        .iter()
        .any(|kw| plain_text.contains(kw))
    {
        "risk"
    } else if plain_text.contains("跟单")
        || plain_text.contains("币安")
        || lower.contains("binance")
    {
        "copytrade"
    } else if [
        "开多",
        "开空",
        "加仓",
        "减仓",
        "平多",
        "平空",
        "仓位",
        "交易员",
    ]
    .iter()
    .any(|kw| plain_text.contains(kw))
    {
        "signal"
    } else {
        "system"
    };

    (severity, category)
}

fn split_title_and_body(plain: &str) -> (String, String) {
    let mut lines = plain.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next().unwrap_or("系统通知");
    let title: String = first.chars().take(80).collect();
    let rest: Vec<&str> = lines.filter(|l| !l.chars().all(|c| c == '━' || c == '-')).collect();
    let body = if rest.is_empty() {
        plain.to_string()
    } else {
        rest.join("\n")
    };
    (title, body)
}

fn format_position_event_plain(
    event: &PositionEvent,
    trader_name: &str,
    exchange: &str,
) -> (String, String, String) {
    let raw = event
        .raw_data
        .as_ref()
        .and_then(|v| v.as_object());
    let raw_side = event.pos_side.to_lowercase();
    let is_long = if raw_side == "net" || raw_side == "both" {
        raw.and_then(|m| m.get("subPos").or_else(|| m.get("pos")))
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse::<f64>().ok())
                    .or_else(|| v.as_f64())
            })
            .unwrap_or(0.0)
            >= 0.0
    } else {
        raw_side == "long"
    };

    let (action, severity) = match event.event_type.as_str() {
        "OPEN" => (if is_long { "新开多单" } else { "新开空单" }, "info"),
        "ADD" => (if is_long { "多单加仓" } else { "空单加仓" }, "info"),
        "REDUCE" => (if is_long { "多单减仓" } else { "空单减仓" }, "warning"),
        "CLOSE" => (if is_long { "平多仓" } else { "平空仓" }, "info"),
        _ => ("仓位变动", "info"),
    };
    let inst = event
        .inst_id
        .strip_suffix("-SWAP")
        .unwrap_or(&event.inst_id);
    let emoji = match (event.event_type.as_str(), is_long) {
        ("OPEN", true) => "🟢",
        ("OPEN", false) => "🔴",
        ("ADD", _) => "⚡️",
        ("REDUCE", _) => "⚠️",
        ("CLOSE", _) => "🏁",
        _ => "🔄",
    };
    let title = format!("{emoji} {action} · {inst}");
    let trader_display = if trader_name.trim().is_empty() {
        "匿名交易员"
    } else {
        trader_name
    };
    let price_str = event.trigger_price.normalize().to_string();
    let time_str = format_gmt8(event.created_at);
    let size_part = event
        .pos_size
        .map(|d| format!(" · 数量 {}", d.normalize()))
        .unwrap_or_default();
    let body = format!(
        "{trader_display} ({}){size_part}\n参考价 {price_str} · {time_str} (GMT+8)",
        exchange.to_uppercase()
    );
    (severity.to_string(), title, body)
}

pub fn gmt8_offset() -> FixedOffset {
    FixedOffset::east_opt(8 * 3600).unwrap()
}

pub fn format_gmt8(dt: DateTime<Utc>) -> String {
    dt.with_timezone(&gmt8_offset())
        .format("%m-%d %H:%M:%S")
        .to_string()
}

pub fn format_gmt8_now() -> String {
    format_gmt8(Utc::now())
}

pub fn current_gmt8_hour() -> u8 {
    Utc::now().with_timezone(&gmt8_offset()).hour() as u8
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AlertPreferences {
    pub muted_categories: Vec<String>,
    pub min_severity: String,
    pub quiet_hours_enabled: bool,
    pub quiet_start_hour: u8,
    pub quiet_end_hour: u8,
    pub quiet_allow_critical: bool,
    pub telegram_enabled: bool,
}

impl Default for AlertPreferences {
    fn default() -> Self {
        Self {
            muted_categories: Vec::new(),
            min_severity: "info".to_string(),
            quiet_hours_enabled: false,
            quiet_start_hour: 23,
            quiet_end_hour: 7,
            quiet_allow_critical: true,
            telegram_enabled: true,
        }
    }
}

impl AlertPreferences {
    pub fn severity_rank(severity: &str) -> u8 {
        match severity.trim().to_ascii_lowercase().as_str() {
            "critical" => 2,
            "warning" => 1,
            _ => 0,
        }
    }

    pub fn normalized(&self) -> Self {
        let mut muted = Vec::new();
        for cat in &self.muted_categories {
            let norm = cat.trim().to_ascii_lowercase();
            if !norm.is_empty() && !muted.contains(&norm) {
                muted.push(norm);
            }
        }
        let min_severity = self.min_severity.trim().to_ascii_lowercase();
        Self {
            muted_categories: muted,
            min_severity,
            quiet_hours_enabled: self.quiet_hours_enabled,
            quiet_start_hour: self.quiet_start_hour,
            quiet_end_hour: self.quiet_end_hour,
            quiet_allow_critical: self.quiet_allow_critical,
            telegram_enabled: self.telegram_enabled,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        let sev = self.min_severity.trim().to_ascii_lowercase();
        if !matches!(sev.as_str(), "info" | "warning" | "critical") {
            return Err("alerts.min_severity 必须为 info、warning 或 critical".to_string());
        }
        if self.quiet_start_hour > 23 {
            return Err("alerts.quiet_start_hour 必须在 0..=23 之间".to_string());
        }
        if self.quiet_end_hour > 23 {
            return Err("alerts.quiet_end_hour 必须在 0..=23 之间".to_string());
        }
        Ok(())
    }

    pub fn is_in_quiet_hours(&self, hour_gmt8: u8) -> bool {
        if !self.quiet_hours_enabled {
            return false;
        }
        let s = self.quiet_start_hour;
        let e = self.quiet_end_hour;
        if s == e {
            false
        } else if s < e {
            hour_gmt8 >= s && hour_gmt8 < e
        } else {
            hour_gmt8 >= s || hour_gmt8 < e
        }
    }

    pub fn should_deliver(&self, category: &str, severity: &str, hour_gmt8: u8) -> bool {
        let cat_low = category.trim().to_ascii_lowercase();
        if self
            .muted_categories
            .iter()
            .any(|c| c.eq_ignore_ascii_case(&cat_low))
        {
            return false;
        }
        let sev_rank = Self::severity_rank(severity);
        if sev_rank < Self::severity_rank(&self.min_severity) {
            return false;
        }
        if self.is_in_quiet_hours(hour_gmt8) {
            return self.quiet_allow_critical && sev_rank >= 2;
        }
        true
    }
}

pub trait NotifierBackend: Send + Sync {
    fn send_position_event(
        &self,
        event: &PositionEvent,
        trader_name: &str,
        exchange: &str,
    ) -> BoxFuture<'_, bool>;
    fn send_html_message(&self, html_text: &str) -> BoxFuture<'_, bool>;
    fn send_alert_with_cooldown(
        &self,
        _dedup_key: &str,
        _cooldown_sec: i64,
        html_text: &str,
    ) -> BoxFuture<'_, bool> {
        self.send_html_message(html_text)
    }
}

pub fn escape_markdown_v2(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for ch in text.chars() {
        if matches!(
            ch,
            '_' | '*'
                | '['
                | ']'
                | '('
                | ')'
                | '~'
                | '`'
                | '>'
                | '#'
                | '+'
                | '-'
                | '='
                | '|'
                | '{'
                | '}'
                | '.'
                | '!'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

pub struct MessageFormatter;

impl MessageFormatter {
    fn gmt8() -> FixedOffset {
        gmt8_offset()
    }

    pub fn format_event_markdown(
        event: &PositionEvent,
        trader_name: &str,
        exchange: &str,
    ) -> String {
        let raw = event
            .raw_data
            .as_ref()
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();

        let raw_side = event.pos_side.to_lowercase();
        let is_long = if raw_side == "net" || raw_side == "both" {
            let sub_pos_val = raw
                .get("subPos")
                .or_else(|| raw.get("pos"))
                .and_then(|v| v.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| v.as_f64()))
                .unwrap_or(0.0);
            sub_pos_val >= 0.0
        } else {
            raw_side == "long"
        };

        let side_tag = if is_long {
            "🟢 做多 (LONG)"
        } else {
            "🔴 做空 (SHORT)"
        };

        let existing_count = raw
            .get("existing_count")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let action_tag = match event.event_type.as_str() {
            "OPEN" => {
                if is_long {
                    "🟢 新开多单".to_string()
                } else {
                    "🔴 新开空单".to_string()
                }
            }
            "ADD" => {
                if existing_count > 0 {
                    if is_long {
                        format!("⚡️ 多单加仓 (分笔 #{})", existing_count + 1)
                    } else {
                        format!("⚡️ 空单加仓 (分笔 #{})", existing_count + 1)
                    }
                } else if is_long {
                    "⚡️ 多单加仓".to_string()
                } else {
                    "⚡️ 空单加仓".to_string()
                }
            }
            "REDUCE" => {
                if is_long {
                    "⚠️ 多单减仓".to_string()
                } else {
                    "⚠️ 空单减仓".to_string()
                }
            }
            "CLOSE" => {
                if is_long {
                    "🏁 平多仓".to_string()
                } else {
                    "🏁 平空仓".to_string()
                }
            }
            _ => "🔄 仓位变动".to_string(),
        };

        let inst_display = if let Some(base) = event.inst_id.strip_suffix("-SWAP") {
            format!("{base} 永续")
        } else {
            event.inst_id.clone()
        };

        let pos_size_num = event
            .pos_size
            .map(|d| d.to_string().parse::<f64>().unwrap_or(0.0))
            .or_else(|| {
                raw.get("subPos")
                    .or_else(|| raw.get("pos"))
                    .and_then(|v| v.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| v.as_f64()))
                    .map(|f| f.abs())
            });
        let size_text = pos_size_num
            .map(|n| format!("{:.4} 张", n).trim_end_matches('0').to_string())
            .map(|s| {
                if s.ends_with(". 张") {
                    s.replace(". 张", " 张")
                } else {
                    s
                }
            });

        let lever = raw.get("lever").and_then(|v| v.as_str().map(|s| s.to_string()).or_else(|| v.as_f64().map(|n| n.to_string())));
        let mgn_mode = raw.get("mgnMode").and_then(|v| v.as_str());
        let mode_text = match mgn_mode {
            Some("cross") => "全仓",
            Some("isolated") => "逐仓",
            _ => "",
        };
        let lever_text = match (lever, mode_text) {
            (Some(l), m) if !m.is_empty() => Some(format!("{l}x ({m})")),
            (Some(l), _) => Some(format!("{l}x")),
            _ => None,
        };

        let price_str = event.trigger_price.normalize().to_string();
        let time_str = event
            .created_at
            .with_timezone(&Self::gmt8())
            .format("%m-%d %H:%M:%S")
            .to_string();

        let trader_display = if trader_name.trim().is_empty() {
            "匿名交易员"
        } else {
            trader_name
        };

        let mut lines = vec![
            format!("*{}*", escape_markdown_v2(&action_tag)),
            "━━━━━━━━━━━━━━━━━━━━".to_string(),
            format!("👤 *交易员*: `{}`", escape_markdown_v2(trader_display)),
            format!("🏛 *交易所*: `{}`", escape_markdown_v2(&exchange.to_uppercase())),
            format!("🪙 *标的代码*: `{}`", escape_markdown_v2(&inst_display)),
            format!("🧭 *持仓方向*: *{}*", escape_markdown_v2(side_tag)),
        ];

        if let Some(st) = size_text {
            let label = match event.event_type.as_str() {
                "CLOSE" => "平仓数量",
                "OPEN" => "开仓数量",
                _ => "变动数量",
            };
            lines.push(format!("📊 *{label}*: `{}`", escape_markdown_v2(&st)));
        }
        if let Some(lt) = lever_text {
            lines.push(format!("⚙️ *杠杆模式*: `{}`", escape_markdown_v2(&lt)));
        }

        let price_label = match event.event_type.as_str() {
            "OPEN" | "ADD" => "开仓均价",
            "CLOSE" => "平仓参考价",
            _ => "触发价格",
        };
        lines.push(format!("💲 *{price_label}*: `{}`", escape_markdown_v2(&price_str)));
        lines.push(format!("⏱ *发生时间*: {}", escape_markdown_v2(&time_str)));
        lines.push("━━━━━━━━━━━━━━━━━━━━".to_string());
        let fp = &event.dedup_id[..event.dedup_id.len().min(16)];
        lines.push(format!("🔖 *事件指纹*: `{}`\\.\\.\\.", escape_markdown_v2(fp)));
        lines.join("\n")
    }

    pub fn format_test_message(bot_username: &str) -> String {
        let now_str = Utc::now()
            .with_timezone(&Self::gmt8())
            .format("%m-%d %H:%M:%S")
            .to_string();
        [
            "🤖 *Telegram Bot 连通性测试成功*".to_string(),
            "━━━━━━━━━━━━━━━━━━━━".to_string(),
            format!("📡 *Bot 账号*: @{}", escape_markdown_v2(bot_username)),
            format!("⏱ *测试时间*: {}", escape_markdown_v2(&now_str)),
            "✅ *系统状态*: 监控守护进程运行正常，消息通道就绪".to_string(),
        ]
        .join("\n")
    }
}

pub struct TelegramNotifier {
    bot_token: String,
    chat_id: String,
    client: Client,
    alert_cooldowns: Mutex<HashMap<String, DateTime<Utc>>>,
    alert_prefs: RwLock<AlertPreferences>,
    pool: Option<SqlitePool>,
    app_tx: broadcast::Sender<AppNotification>,
}

impl TelegramNotifier {
    pub fn new(settings: &Settings) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| Client::new());
        let (app_tx, _) = broadcast::channel(128);
        Self {
            bot_token: settings.telegram_bot_token.clone(),
            chat_id: settings.telegram_chat_id.clone(),
            client,
            alert_cooldowns: Mutex::new(HashMap::new()),
            alert_prefs: RwLock::new(AlertPreferences::default()),
            pool: None,
            app_tx,
        }
    }

    pub fn with_pool(settings: &Settings, pool: SqlitePool) -> Self {
        let mut notifier = Self::new(settings);
        notifier.pool = Some(pool);
        notifier
    }

    pub async fn load_persisted_state(&self) {
        let Some(ref pool) = self.pool else {
            return;
        };

        if let Ok(Some(row)) = sqlx::query(
            "SELECT value_json FROM runtime_configs WHERE key = 'alert_prefs' LIMIT 1",
        )
        .fetch_optional(pool)
        .await
        {
            let raw: String = row.try_get("value_json").unwrap_or_default();
            if let Ok(parsed) = serde_json::from_str::<AlertPreferences>(&raw) {
                let norm = parsed.normalized();
                if norm.validate().is_ok() {
                    let mut guard = self
                        .alert_prefs
                        .write()
                        .unwrap_or_else(|p| p.into_inner());
                    *guard = norm;
                }
            }
        }

        if let Ok(Some(row)) =
            sqlx::query("SELECT value FROM system_meta WHERE key = 'alert_cooldowns' LIMIT 1")
                .fetch_optional(pool)
                .await
        {
            let raw: String = row.try_get("value").unwrap_or_default();
            if let Ok(map) = serde_json::from_str::<HashMap<String, String>>(&raw) {
                let now = Utc::now();
                let mut guard = self
                    .alert_cooldowns
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                for (k, v) in map {
                    if let Ok(dt) = DateTime::parse_from_rfc3339(&v) {
                        let utc = dt.with_timezone(&Utc);
                        if (now - utc).num_seconds() < 3600 {
                            guard.insert(k, utc);
                        }
                    }
                }
            }
        }
    }

    pub async fn get_alert_prefs(&self) -> AlertPreferences {
        self.alert_prefs
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub async fn set_alert_prefs(
        &self,
        prefs: AlertPreferences,
        updated_by: &str,
    ) -> Result<AlertPreferences, String> {
        let norm = prefs.normalized();
        norm.validate()?;

        if let Some(ref pool) = self.pool {
            let value_json = serde_json::to_string(&norm)
                .map_err(|e| format!("序列化告警配置失败: {e}"))?;
            let now_str = Utc::now().to_rfc3339();
            sqlx::query(
                r#"
                INSERT INTO runtime_configs (key, value_json, is_secret, version, updated_by, updated_at)
                VALUES ('alert_prefs', ?1, 0, 1, ?2, ?3)
                ON CONFLICT(key) DO UPDATE SET
                    value_json = excluded.value_json,
                    is_secret = 0,
                    version = runtime_configs.version + 1,
                    updated_by = excluded.updated_by,
                    updated_at = excluded.updated_at
                "#,
            )
            .bind(&value_json)
            .bind(updated_by)
            .bind(&now_str)
            .execute(pool)
            .await
            .map_err(|e| format!("保存告警配置失败: {e}"))?;
        }

        {
            let mut guard = self
                .alert_prefs
                .write()
                .unwrap_or_else(|p| p.into_inner());
            *guard = norm.clone();
        }
        Ok(norm)
    }

    pub async fn save_alert_cooldowns(&self) {
        let Some(ref pool) = self.pool else {
            return;
        };
        let snapshot: HashMap<String, String> = {
            let now = Utc::now();
            let guard = self
                .alert_cooldowns
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            guard
                .iter()
                .filter(|(_, ts)| (now - **ts).num_seconds() < 3600)
                .map(|(k, ts)| (k.clone(), ts.to_rfc3339()))
                .collect()
        };
        let Ok(value) = serde_json::to_string(&snapshot) else {
            return;
        };
        let now_str = Utc::now().to_rfc3339();
        let _ = sqlx::query(
            r#"
            INSERT INTO system_meta (key, value, updated_at)
            VALUES ('alert_cooldowns', ?1, ?2)
            ON CONFLICT(key) DO UPDATE SET
                value = excluded.value,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(&value)
        .bind(&now_str)
        .execute(pool)
        .await;
    }

    pub fn subscribe_app_alerts(&self) -> broadcast::Receiver<AppNotification> {
        self.app_tx.subscribe()
    }

    async fn insert_and_broadcast_alert(
        &self,
        category: &str,
        severity: &str,
        title: &str,
        body: &str,
    ) -> AppNotification {
        let created_at = Utc::now().to_rfc3339();
        let route = route_for_category(category).to_string();
        let mut id = 0i64;
        if let Some(ref pool) = self.pool {
            match sqlx::query(
                r#"
                INSERT INTO app_notifications (category, severity, title, body, route, created_at)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                "#,
            )
            .bind(category)
            .bind(severity)
            .bind(title)
            .bind(body)
            .bind(&route)
            .bind(&created_at)
            .execute(pool)
            .await
            {
                Ok(res) => {
                    id = res.last_insert_rowid();
                }
                Err(err) => {
                    tracing::warn!(error = %err, "Failed to persist app notification");
                }
            }
        }
        let alert = AppNotification {
            id,
            category: category.to_string(),
            severity: severity.to_string(),
            title: title.to_string(),
            body: body.to_string(),
            route,
            read_at: None,
            acked_at: None,
            created_at,
        };
        let _ = self.app_tx.send(alert.clone());
        alert
    }

    pub async fn publish_app_alert(
        &self,
        category: &str,
        severity: &str,
        title: &str,
        body: &str,
    ) -> AppNotification {
        let prefs = self.get_alert_prefs().await;
        if !prefs.should_deliver(category, severity, current_gmt8_hour()) {
            tracing::debug!(category, severity, title, "Suppressed app alert by preferences");
            return AppNotification {
                id: 0,
                category: category.to_string(),
                severity: severity.to_string(),
                title: title.to_string(),
                body: body.to_string(),
                route: route_for_category(category).to_string(),
                read_at: None,
                acked_at: None,
                created_at: Utc::now().to_rfc3339(),
            };
        }
        self.insert_and_broadcast_alert(category, severity, title, body)
            .await
    }

    pub async fn list_app_alerts_since(
        &self,
        since_id: i64,
        limit: i64,
    ) -> Result<(Vec<AppNotification>, i64), AppError> {
        let Some(ref pool) = self.pool else {
            return Ok((Vec::new(), 0));
        };
        let capped = limit.clamp(1, 100);
        let rows = if since_id > 0 {
            sqlx::query(
                r#"
                SELECT id, category, severity, title, body, route, read_at, acked_at, created_at
                FROM app_notifications
                WHERE id > ?1
                ORDER BY id ASC
                LIMIT ?2
                "#,
            )
            .bind(since_id)
            .bind(capped)
            .fetch_all(pool)
            .await?
        } else {
            sqlx::query(
                r#"
                SELECT id, category, severity, title, body, route, read_at, acked_at, created_at
                FROM app_notifications
                ORDER BY id DESC
                LIMIT ?1
                "#,
            )
            .bind(capped)
            .fetch_all(pool)
            .await?
        };
        let items = rows.into_iter().map(Self::row_to_app_notification).collect();
        let (latest_id,): (i64,) =
            sqlx::query_as("SELECT COALESCE(MAX(id), 0) FROM app_notifications")
                .fetch_one(pool)
                .await?;
        Ok((items, latest_id))
    }

    pub async fn list_app_alerts_before(
        &self,
        before_id: i64,
        limit: i64,
    ) -> Result<(Vec<AppNotification>, i64), AppError> {
        let Some(ref pool) = self.pool else {
            return Ok((Vec::new(), 0));
        };
        let capped = limit.clamp(1, 100);
        let rows = sqlx::query(
            r#"
            SELECT id, category, severity, title, body, route, read_at, acked_at, created_at
            FROM app_notifications
            WHERE id < ?1
            ORDER BY id DESC
            LIMIT ?2
            "#,
        )
        .bind(before_id)
        .bind(capped)
        .fetch_all(pool)
        .await?;
        let items = rows.into_iter().map(Self::row_to_app_notification).collect();
        let (latest_id,): (i64,) =
            sqlx::query_as("SELECT COALESCE(MAX(id), 0) FROM app_notifications")
                .fetch_one(pool)
                .await?;
        Ok((items, latest_id))
    }

    fn row_to_app_notification(row: sqlx::sqlite::SqliteRow) -> AppNotification {
        let category: String = row.get("category");
        let route = row
            .try_get::<Option<String>, _>("route")
            .ok()
            .flatten()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| route_for_category(&category).to_string());
        AppNotification {
            id: row.get("id"),
            category,
            severity: row.get("severity"),
            title: row.get("title"),
            body: row.get("body"),
            route,
            read_at: row.try_get::<Option<String>, _>("read_at").ok().flatten(),
            acked_at: row.try_get::<Option<String>, _>("acked_at").ok().flatten(),
            created_at: row.get("created_at"),
        }
    }

    pub async fn unread_app_alerts_count(&self) -> Result<i64, AppError> {
        let Some(ref pool) = self.pool else {
            return Ok(0);
        };
        let (cnt,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM app_notifications WHERE read_at IS NULL")
                .fetch_one(pool)
                .await?;
        Ok(cnt)
    }

    pub async fn mark_app_alerts_read(&self, up_to_id: Option<i64>) -> Result<u64, AppError> {
        let Some(ref pool) = self.pool else {
            return Ok(0);
        };
        let now_str = Utc::now().to_rfc3339();
        let res = if let Some(max_id) = up_to_id {
            sqlx::query(
                "UPDATE app_notifications SET read_at = ?1 WHERE read_at IS NULL AND id <= ?2",
            )
            .bind(&now_str)
            .bind(max_id)
            .execute(pool)
            .await?
        } else {
            sqlx::query("UPDATE app_notifications SET read_at = ?1 WHERE read_at IS NULL")
                .bind(&now_str)
                .execute(pool)
                .await?
        };
        Ok(res.rows_affected())
    }

    pub async fn ack_app_alert(&self, id: i64) -> Result<bool, AppError> {
        let Some(ref pool) = self.pool else {
            return Ok(false);
        };
        let now_str = Utc::now().to_rfc3339();
        let res = sqlx::query(
            "UPDATE app_notifications SET acked_at = ?1, read_at = COALESCE(read_at, ?1) WHERE id = ?2",
        )
        .bind(&now_str)
        .bind(id)
        .execute(pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn send_app_test_alert(&self) -> AppNotification {
        let body = format!(
            "本机提醒通道已就绪，无需 Telegram 也可实时接收交易与告警通知。\n时间: {} (GMT+8)",
            format_gmt8_now()
        );
        self.insert_and_broadcast_alert("system", "info", "OKX Sentinel 测试提醒", &body)
            .await
    }

    pub fn is_configured(&self) -> bool {
        !self.bot_token.is_empty() && !self.chat_id.is_empty()
    }

    pub fn allow_alert_key(&self, dedup_key: &str, cooldown_sec: i64) -> bool {
        let now = Utc::now();
        let mut guard = self.alert_cooldowns.lock().unwrap_or_else(|p| p.into_inner());
        if cooldown_sec > 0 {
            if let Some(last) = guard.get(dedup_key) {
                if (now - *last).num_seconds() < cooldown_sec {
                    return false;
                }
            }
        }
        if guard.len() > 256 {
            guard.retain(|_, ts| (now - *ts).num_seconds() < 3600);
        }
        guard.insert(dedup_key.to_string(), now);
        true
    }

    async fn send_message_with_mode(&self, text: &str, parse_mode: &str) -> Result<(), String> {
        let url = format!("https://api.telegram.org/bot{}/sendMessage", self.bot_token);
        let mut last_err = String::new();
        for attempt in 0..3u64 {
            match self
                .client
                .post(&url)
                .json(&json!({
                    "chat_id": self.chat_id,
                    "text": text,
                    "parse_mode": parse_mode,
                }))
                .send()
                .await
            {
                Ok(resp) => {
                    let status = resp.status();
                    if status.is_success() {
                        return Ok(());
                    }
                    let body = resp.text().await.unwrap_or_default();
                    last_err = format!("HTTP {}: {}", status.as_u16(), body);
                    if status.as_u16() == 429 && attempt < 2 {
                        let retry_after = serde_json::from_str::<serde_json::Value>(&body)
                            .ok()
                            .and_then(|v| v.pointer("/parameters/retry_after").and_then(|n| n.as_u64()))
                            .unwrap_or(1)
                            .clamp(1, 5);
                        sleep(Duration::from_secs(retry_after)).await;
                        continue;
                    }
                    if status.is_server_error() && attempt < 2 {
                        sleep(Duration::from_millis(300 * (attempt + 1))).await;
                        continue;
                    }
                    return Err(last_err);
                }
                Err(err) => {
                    last_err = err.to_string();
                    if attempt < 2 {
                        sleep(Duration::from_millis(300 * (attempt + 1))).await;
                    }
                }
            }
        }
        Err(last_err)
    }

    pub async fn test_connection(&self) -> Result<(), AppError> {
        if !self.is_configured() {
            tracing::info!("[Telegram Dry-run] test_connection simulated OK");
            return Ok(());
        }
        let me_url = format!("https://api.telegram.org/bot{}/getMe", self.bot_token);
        let resp = self.client.get(&me_url).send().await?;
        let data: serde_json::Value = resp.json().await?;
        if !data.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
            return Err(AppError::Internal(format!("Telegram getMe failed: {data}")));
        }
        let bot_username = data["result"]["username"]
            .as_str()
            .unwrap_or("UnknownBot");
        let msg = MessageFormatter::format_test_message(bot_username);
        self.send_message_with_mode(&msg, "MarkdownV2")
            .await
            .map_err(AppError::Internal)?;
        Ok(())
    }
}

impl NotifierBackend for TelegramNotifier {
    fn send_position_event(
        &self,
        event: &PositionEvent,
        trader_name: &str,
        exchange: &str,
    ) -> BoxFuture<'_, bool> {
        let msg = MessageFormatter::format_event_markdown(event, trader_name, exchange);
        let (app_severity, app_title, app_body) =
            format_position_event_plain(event, trader_name, exchange);
        let dedup_id = event.dedup_id.clone();
        let event_id = event.id;
        let tname = trader_name.to_string();
        Box::pin(async move {
            let prefs = self.get_alert_prefs().await;
            if !prefs.should_deliver("signal", &app_severity, current_gmt8_hour()) {
                tracing::debug!(
                    trader = %tname,
                    dedup_id = %dedup_id,
                    severity = %app_severity,
                    "Suppressed position event alert by preferences"
                );
                return false;
            }
            self.insert_and_broadcast_alert("signal", &app_severity, &app_title, &app_body)
                .await;
            if !prefs.telegram_enabled {
                tracing::debug!(
                    trader = %tname,
                    dedup_id = %dedup_id,
                    "Skipped Telegram dispatch because telegram_enabled=false"
                );
                return true;
            }
            if !self.is_configured() {
                tracing::info!(
                    trader = %tname,
                    dedup_id = %dedup_id,
                    "[Telegram Dry-run] Position event preview:\n{}",
                    msg
                );
                return true;
            }
            match self.send_message_with_mode(&msg, "MarkdownV2").await {
                Ok(_) => {
                    tracing::info!(event_id, "Dispatched Telegram alert");
                    true
                }
                Err(err) => {
                    tracing::error!(event_id, error = %err, "Failed to send Telegram alert");
                    false
                }
            }
        })
    }

    fn send_html_message(&self, html_text: &str) -> BoxFuture<'_, bool> {
        let text = html_text.to_string();
        let plain = strip_html_tags(html_text);
        let (severity, category) = infer_severity_and_category(&plain);
        let (title, body) = split_title_and_body(&plain);
        Box::pin(async move {
            let prefs = self.get_alert_prefs().await;
            if !prefs.should_deliver(category, severity, current_gmt8_hour()) {
                tracing::debug!(
                    category,
                    severity,
                    "Suppressed HTML alert by preferences"
                );
                return false;
            }
            self.insert_and_broadcast_alert(category, severity, &title, &body)
                .await;
            if !prefs.telegram_enabled {
                tracing::debug!(
                    category,
                    severity,
                    "Skipped Telegram HTML dispatch because telegram_enabled=false"
                );
                return true;
            }
            if !self.is_configured() {
                tracing::info!("[Telegram Dry-run] HTML preview:\n{}", text);
                return true;
            }
            match self.send_message_with_mode(&text, "HTML").await {
                Ok(_) => true,
                Err(err) => {
                    tracing::error!(error = %err, "Telegram HTML dispatch failed");
                    false
                }
            }
        })
    }

    fn send_alert_with_cooldown(
        &self,
        dedup_key: &str,
        cooldown_sec: i64,
        html_text: &str,
    ) -> BoxFuture<'_, bool> {
        if !self.allow_alert_key(dedup_key, cooldown_sec) {
            return Box::pin(async move { false });
        }
        let html = html_text.to_string();
        Box::pin(async move {
            self.save_alert_cooldowns().await;
            self.send_html_message(&html).await
        })
    }
}
