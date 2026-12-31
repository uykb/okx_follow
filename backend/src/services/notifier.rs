use std::{
    collections::HashMap,
    sync::{Mutex, RwLock},
};

use chrono::{DateTime, FixedOffset, Timelike, Utc};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};
use tokio::sync::broadcast;

use crate::{config_store::OWNER_USER_ID, error::AppError, models::PositionEvent};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StateDeltaEvent {
    pub topic: String,
    pub action: String,
    pub symbol: Option<String>,
    pub ts: String,
    #[serde(skip_serializing, default)]
    pub target_user_id: Option<String>,
}

impl StateDeltaEvent {
    pub fn global(topic: &str, action: &str, symbol: Option<&str>) -> Self {
        Self {
            topic: topic.to_string(),
            action: action.to_string(),
            symbol: symbol.map(|s| s.to_string()),
            ts: Utc::now().to_rfc3339(),
            target_user_id: None,
        }
    }

    pub fn for_user(user_id: &str, topic: &str, action: &str, symbol: Option<&str>) -> Self {
        Self {
            topic: topic.to_string(),
            action: action.to_string(),
            symbol: symbol.map(|s| s.to_string()),
            ts: Utc::now().to_rfc3339(),
            target_user_id: Some(user_id.to_string()),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppNotification {
    pub id: i64,
    #[serde(skip_serializing, default = "default_owner_user_id")]
    pub user_id: String,
    pub category: String,
    pub severity: String,
    pub title: String,
    pub body: String,
    pub route: String,
    pub read_at: Option<String>,
    pub acked_at: Option<String>,
    pub created_at: String,
}

fn default_owner_user_id() -> String {
    OWNER_USER_ID.to_string()
}

pub fn route_for_category(category: &str) -> &'static str {
    match category {
        "martin" | "price_alert" => "/martin",
        "funding_rate" => "/analytics",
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
    let category = if plain_text.contains("信号源") {
        "signal"
    } else if plain_text.contains("马丁")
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

pub fn split_title_and_body(plain: &str) -> (String, String) {
    let mut lines = plain.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next().unwrap_or("系统通知");
    let title: String = first.chars().take(80).collect();
    let rest: Vec<&str> = lines
        .filter(|l| !l.chars().all(|c| c == '━' || c == '-'))
        .collect();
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
    let raw = event.raw_data.as_ref().and_then(|v| v.as_object());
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
    pub bark_enabled: bool,
    pub bark_url: String,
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
            bark_enabled: false,
            bark_url: String::new(),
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
        let bark_url = self.bark_url.trim().trim_end_matches('/').to_string();
        Self {
            muted_categories: muted,
            min_severity,
            quiet_hours_enabled: self.quiet_hours_enabled,
            quiet_start_hour: self.quiet_start_hour,
            quiet_end_hour: self.quiet_end_hour,
            quiet_allow_critical: self.quiet_allow_critical,
            bark_enabled: self.bark_enabled,
            bark_url,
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
        let bark_url = self.bark_url.trim();
        if self.bark_enabled && bark_url.is_empty() {
            return Err("开启 Bark 推送时必须填写 Bark 推送地址".to_string());
        }
        if !bark_url.is_empty() {
            let parsed = reqwest::Url::parse(bark_url)
                .map_err(|_| "Bark 推送地址格式无效，请填写完整 http(s):// 地址".to_string())?;
            if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
                return Err("Bark 推送地址必须为有效的 http:// 或 https:// URL".to_string());
            }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotifyOutcome {
    Sent,
    Suppressed,
    Failed,
}

pub trait NotifierBackend: Send + Sync {
    fn send_position_event(
        &self,
        event: &PositionEvent,
        trader_name: &str,
        exchange: &str,
    ) -> BoxFuture<'_, bool>;
    fn send_position_event_outcome(
        &self,
        event: &PositionEvent,
        trader_name: &str,
        exchange: &str,
    ) -> BoxFuture<'_, NotifyOutcome> {
        let fut = self.send_position_event(event, trader_name, exchange);
        Box::pin(async move {
            if fut.await {
                NotifyOutcome::Sent
            } else {
                NotifyOutcome::Failed
            }
        })
    }
    fn send_html_message(&self, html_text: &str) -> BoxFuture<'_, bool>;
    fn send_structured_alert(
        &self,
        _category: &str,
        _severity: &str,
        title: &str,
        body: &str,
    ) -> BoxFuture<'_, NotifyOutcome> {
        let text = format!("{title}\n{body}");
        let fut = self.send_html_message(&text);
        Box::pin(async move {
            if fut.await {
                NotifyOutcome::Sent
            } else {
                NotifyOutcome::Failed
            }
        })
    }
    fn send_user_structured_alert(
        &self,
        _user_id: &str,
        category: &str,
        severity: &str,
        title: &str,
        body: &str,
    ) -> BoxFuture<'_, NotifyOutcome> {
        self.send_structured_alert(category, severity, title, body)
    }
    fn send_alert_with_cooldown(
        &self,
        _dedup_key: &str,
        _cooldown_sec: i64,
        html_text: &str,
    ) -> BoxFuture<'_, bool> {
        self.send_html_message(html_text)
    }
}

pub struct AppNotifier {
    alert_cooldowns: Mutex<HashMap<String, DateTime<Utc>>>,
    alert_prefs: RwLock<AlertPreferences>,
    user_alert_prefs: RwLock<HashMap<String, AlertPreferences>>,
    pool: Option<SqlitePool>,
    app_tx: broadcast::Sender<AppNotification>,
    http_client: reqwest::Client,
}

impl Default for AppNotifier {
    fn default() -> Self {
        Self::new()
    }
}

impl AppNotifier {
    pub fn new() -> Self {
        let (app_tx, _) = broadcast::channel(128);
        let http_client = crate::net::build_ipv4_http_client(|b| {
            b.timeout(std::time::Duration::from_secs(8))
        });
        Self {
            alert_cooldowns: Mutex::new(HashMap::new()),
            alert_prefs: RwLock::new(AlertPreferences::default()),
            user_alert_prefs: RwLock::new(HashMap::new()),
            pool: None,
            app_tx,
            http_client,
        }
    }

    pub fn with_pool(pool: SqlitePool) -> Self {
        let mut notifier = Self::new();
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
                    *guard = norm.clone();
                    let mut uguard = self
                        .user_alert_prefs
                        .write()
                        .unwrap_or_else(|p| p.into_inner());
                    uguard.insert(OWNER_USER_ID.to_string(), norm);
                }
            }
        }

        if let Ok(rows) = sqlx::query(
            "SELECT user_id, value_json FROM user_configs WHERE key = 'alert_prefs'",
        )
        .fetch_all(pool)
        .await
        {
            let mut uguard = self
                .user_alert_prefs
                .write()
                .unwrap_or_else(|p| p.into_inner());
            for row in rows {
                let uid: String = row.try_get("user_id").unwrap_or_default();
                let raw: String = row.try_get("value_json").unwrap_or_default();
                if let Ok(parsed) = serde_json::from_str::<AlertPreferences>(&raw) {
                    let norm = parsed.normalized();
                    if norm.validate().is_ok() {
                        if uid == OWNER_USER_ID {
                            *self.alert_prefs.write().unwrap_or_else(|p| p.into_inner()) =
                                norm.clone();
                        }
                        uguard.insert(uid, norm);
                    }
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

    pub async fn get_user_alert_prefs(&self, user_id: &str) -> AlertPreferences {
        if let Some(p) = self
            .user_alert_prefs
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(user_id)
            .cloned()
        {
            return p;
        }
        if user_id == OWNER_USER_ID {
            return self
                .alert_prefs
                .read()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
        }
        AlertPreferences::default()
    }

    pub async fn set_user_alert_prefs(
        &self,
        user_id: &str,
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
                INSERT INTO user_configs (user_id, key, value_json, is_encrypted, version, updated_at)
                VALUES (?1, 'alert_prefs', ?2, 0, 1, ?3)
                ON CONFLICT(user_id, key) DO UPDATE SET
                    value_json = excluded.value_json,
                    version = user_configs.version + 1,
                    updated_at = excluded.updated_at
                "#,
            )
            .bind(user_id)
            .bind(&value_json)
            .bind(&now_str)
            .execute(pool)
            .await
            .map_err(|e| format!("保存用户告警配置失败: {e}"))?;

            if user_id == OWNER_USER_ID {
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
        }

        {
            self.user_alert_prefs
                .write()
                .unwrap_or_else(|p| p.into_inner())
                .insert(user_id.to_string(), norm.clone());
        }
        if user_id == OWNER_USER_ID {
            let mut guard = self
                .alert_prefs
                .write()
                .unwrap_or_else(|p| p.into_inner());
            *guard = norm.clone();
        }
        Ok(norm)
    }

    pub async fn get_alert_prefs(&self) -> AlertPreferences {
        self.get_user_alert_prefs(OWNER_USER_ID).await
    }

    pub async fn set_alert_prefs(
        &self,
        prefs: AlertPreferences,
        updated_by: &str,
    ) -> Result<AlertPreferences, String> {
        self.set_user_alert_prefs(OWNER_USER_ID, prefs, updated_by)
            .await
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

    pub async fn insert_and_broadcast_user_alert(
        &self,
        user_id: &str,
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
                INSERT INTO app_notifications (user_id, category, severity, title, body, route, created_at)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                "#,
            )
            .bind(user_id)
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
            user_id: user_id.to_string(),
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
        if user_id == OWNER_USER_ID {
            let prefs = self.get_user_alert_prefs(user_id).await;
            if prefs.bark_enabled && !prefs.bark_url.trim().is_empty() {
            let client = self.http_client.clone();
            let bark_url = prefs.bark_url.trim().trim_end_matches('/').to_string();
            let title = alert.title.clone();
            let body = alert.body.clone();
            let level = if alert.severity.eq_ignore_ascii_case("critical")
                || alert.severity.eq_ignore_ascii_case("warning")
            {
                "timeSensitive"
            } else {
                "active"
            };
            tokio::spawn(async move {
                let payload = serde_json::json!({
                    "title": title,
                    "body": body,
                    "group": "CoinSent",
                    "level": level,
                });
                match client.post(&bark_url).json(&payload).send().await {
                    Ok(resp) if !resp.status().is_success() => {
                        tracing::warn!(
                            status = %resp.status(),
                            "Bark push returned non-success status"
                        );
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "Failed to send Bark push notification");
                    }
                    _ => {}
                }
            });
            }
        }
        alert
    }

    async fn insert_and_broadcast_alert(
        &self,
        category: &str,
        severity: &str,
        title: &str,
        body: &str,
    ) -> AppNotification {
        self.insert_and_broadcast_user_alert(OWNER_USER_ID, category, severity, title, body)
            .await
    }

    pub async fn publish_user_app_alert(
        &self,
        user_id: &str,
        category: &str,
        severity: &str,
        title: &str,
        body: &str,
    ) -> AppNotification {
        let prefs = self.get_user_alert_prefs(user_id).await;
        if !prefs.should_deliver(category, severity, current_gmt8_hour()) {
            tracing::debug!(user_id, category, severity, title, "Suppressed app alert by preferences");
            return AppNotification {
                id: 0,
                user_id: user_id.to_string(),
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
        self.insert_and_broadcast_user_alert(user_id, category, severity, title, body)
            .await
    }

    pub async fn publish_app_alert(
        &self,
        category: &str,
        severity: &str,
        title: &str,
        body: &str,
    ) -> AppNotification {
        self.publish_user_app_alert(OWNER_USER_ID, category, severity, title, body)
            .await
    }

    pub async fn list_user_app_alerts_since(
        &self,
        user_id: &str,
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
                SELECT id, user_id, category, severity, title, body, route, read_at, acked_at, created_at
                FROM app_notifications
                WHERE user_id = ?1 AND id > ?2
                ORDER BY id ASC
                LIMIT ?3
                "#,
            )
            .bind(user_id)
            .bind(since_id)
            .bind(capped)
            .fetch_all(pool)
            .await?
        } else {
            sqlx::query(
                r#"
                SELECT id, user_id, category, severity, title, body, route, read_at, acked_at, created_at
                FROM app_notifications
                WHERE user_id = ?1
                ORDER BY id DESC
                LIMIT ?2
                "#,
            )
            .bind(user_id)
            .bind(capped)
            .fetch_all(pool)
            .await?
        };
        let items = rows.into_iter().map(Self::row_to_app_notification).collect();
        let (latest_id,): (i64,) = sqlx::query_as(
            "SELECT COALESCE(MAX(id), 0) FROM app_notifications WHERE user_id = ?1",
        )
        .bind(user_id)
        .fetch_one(pool)
        .await?;
        Ok((items, latest_id))
    }

    pub async fn list_app_alerts_since(
        &self,
        since_id: i64,
        limit: i64,
    ) -> Result<(Vec<AppNotification>, i64), AppError> {
        self.list_user_app_alerts_since(OWNER_USER_ID, since_id, limit)
            .await
    }

    pub async fn list_user_app_alerts_before(
        &self,
        user_id: &str,
        before_id: i64,
        limit: i64,
    ) -> Result<(Vec<AppNotification>, i64), AppError> {
        let Some(ref pool) = self.pool else {
            return Ok((Vec::new(), 0));
        };
        let capped = limit.clamp(1, 100);
        let rows = sqlx::query(
            r#"
            SELECT id, user_id, category, severity, title, body, route, read_at, acked_at, created_at
            FROM app_notifications
            WHERE user_id = ?1 AND id < ?2
            ORDER BY id DESC
            LIMIT ?3
            "#,
        )
        .bind(user_id)
        .bind(before_id)
        .bind(capped)
        .fetch_all(pool)
        .await?;
        let items = rows.into_iter().map(Self::row_to_app_notification).collect();
        let (latest_id,): (i64,) = sqlx::query_as(
            "SELECT COALESCE(MAX(id), 0) FROM app_notifications WHERE user_id = ?1",
        )
        .bind(user_id)
        .fetch_one(pool)
        .await?;
        Ok((items, latest_id))
    }

    pub async fn list_app_alerts_before(
        &self,
        before_id: i64,
        limit: i64,
    ) -> Result<(Vec<AppNotification>, i64), AppError> {
        self.list_user_app_alerts_before(OWNER_USER_ID, before_id, limit)
            .await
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
            user_id: row
                .try_get::<String, _>("user_id")
                .unwrap_or_else(|_| OWNER_USER_ID.to_string()),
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

    pub async fn unread_user_app_alerts_count(&self, user_id: &str) -> Result<i64, AppError> {
        let Some(ref pool) = self.pool else {
            return Ok(0);
        };
        let (cnt,): (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM app_notifications WHERE user_id = ?1 AND read_at IS NULL",
        )
        .bind(user_id)
        .fetch_one(pool)
        .await?;
        Ok(cnt)
    }

    pub async fn unread_app_alerts_count(&self) -> Result<i64, AppError> {
        self.unread_user_app_alerts_count(OWNER_USER_ID).await
    }

    pub async fn mark_user_app_alerts_read(
        &self,
        user_id: &str,
        up_to_id: Option<i64>,
    ) -> Result<u64, AppError> {
        let Some(ref pool) = self.pool else {
            return Ok(0);
        };
        let now_str = Utc::now().to_rfc3339();
        let res = if let Some(max_id) = up_to_id {
            sqlx::query(
                "UPDATE app_notifications SET read_at = ?1 WHERE user_id = ?2 AND read_at IS NULL AND id <= ?3",
            )
            .bind(&now_str)
            .bind(user_id)
            .bind(max_id)
            .execute(pool)
            .await?
        } else {
            sqlx::query(
                "UPDATE app_notifications SET read_at = ?1 WHERE user_id = ?2 AND read_at IS NULL",
            )
            .bind(&now_str)
            .bind(user_id)
            .execute(pool)
            .await?
        };
        Ok(res.rows_affected())
    }

    pub async fn mark_app_alerts_read(&self, up_to_id: Option<i64>) -> Result<u64, AppError> {
        self.mark_user_app_alerts_read(OWNER_USER_ID, up_to_id).await
    }

    pub async fn ack_user_app_alert(&self, user_id: &str, id: i64) -> Result<bool, AppError> {
        let Some(ref pool) = self.pool else {
            return Ok(false);
        };
        let now_str = Utc::now().to_rfc3339();
        let res = sqlx::query(
            "UPDATE app_notifications SET acked_at = ?1, read_at = COALESCE(read_at, ?1) WHERE id = ?2 AND user_id = ?3",
        )
        .bind(&now_str)
        .bind(id)
        .bind(user_id)
        .execute(pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn ack_app_alert(&self, id: i64) -> Result<bool, AppError> {
        self.ack_user_app_alert(OWNER_USER_ID, id).await
    }

    pub async fn delete_user_app_alert(&self, user_id: &str, id: i64) -> Result<bool, AppError> {
        let Some(ref pool) = self.pool else {
            return Ok(false);
        };
        let res = sqlx::query("DELETE FROM app_notifications WHERE id = ?1 AND user_id = ?2")
            .bind(id)
            .bind(user_id)
            .execute(pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn delete_app_alert(&self, id: i64) -> Result<bool, AppError> {
        self.delete_user_app_alert(OWNER_USER_ID, id).await
    }

    pub async fn clear_user_app_alerts(
        &self,
        user_id: &str,
        read_only: bool,
    ) -> Result<u64, AppError> {
        let Some(ref pool) = self.pool else {
            return Ok(0);
        };
        let res = if read_only {
            sqlx::query("DELETE FROM app_notifications WHERE user_id = ?1 AND read_at IS NOT NULL")
                .bind(user_id)
                .execute(pool)
                .await?
        } else {
            sqlx::query("DELETE FROM app_notifications WHERE user_id = ?1")
                .bind(user_id)
                .execute(pool)
                .await?
        };
        Ok(res.rows_affected())
    }

    pub async fn clear_app_alerts(&self, read_only: bool) -> Result<u64, AppError> {
        self.clear_user_app_alerts(OWNER_USER_ID, read_only).await
    }

    pub async fn send_user_app_test_alert(&self, user_id: &str) -> AppNotification {
        let body = format!(
            "本机提醒通道已就绪，可实时接收交易与风控通知。\n时间: {} (GMT+8)",
            format_gmt8_now()
        );
        self.insert_and_broadcast_user_alert(user_id, "system", "info", "CoinSent 测试提醒", &body)
            .await
    }

    pub async fn send_app_test_alert(&self) -> AppNotification {
        self.send_user_app_test_alert(OWNER_USER_ID).await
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
}

impl NotifierBackend for AppNotifier {
    fn send_position_event_outcome(
        &self,
        event: &PositionEvent,
        trader_name: &str,
        exchange: &str,
    ) -> BoxFuture<'_, NotifyOutcome> {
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
                return NotifyOutcome::Suppressed;
            }
            self.insert_and_broadcast_alert("signal", &app_severity, &app_title, &app_body)
                .await;
            tracing::info!(event_id, trader = %tname, dedup_id = %dedup_id, "Published position alert");
            NotifyOutcome::Sent
        })
    }

    fn send_position_event(
        &self,
        event: &PositionEvent,
        trader_name: &str,
        exchange: &str,
    ) -> BoxFuture<'_, bool> {
        let fut = self.send_position_event_outcome(event, trader_name, exchange);
        Box::pin(async move { fut.await == NotifyOutcome::Sent })
    }

    fn send_structured_alert(
        &self,
        category: &str,
        severity: &str,
        title: &str,
        body: &str,
    ) -> BoxFuture<'_, NotifyOutcome> {
        self.send_user_structured_alert(OWNER_USER_ID, category, severity, title, body)
    }

    fn send_user_structured_alert(
        &self,
        user_id: &str,
        category: &str,
        severity: &str,
        title: &str,
        body: &str,
    ) -> BoxFuture<'_, NotifyOutcome> {
        let uid = user_id.to_string();
        let cat = category.to_string();
        let sev = severity.to_string();
        let t = title.to_string();
        let b = body.to_string();
        Box::pin(async move {
            let notif = self
                .publish_user_app_alert(&uid, &cat, &sev, &t, &b)
                .await;
            if notif.id == 0 && self.pool.is_some() {
                NotifyOutcome::Suppressed
            } else {
                tracing::info!(user_id = %uid, category = %cat, severity = %sev, title = %t, "Published structured alert");
                NotifyOutcome::Sent
            }
        })
    }

    fn send_html_message(&self, html_text: &str) -> BoxFuture<'_, bool> {
        let plain = strip_html_tags(html_text);
        let (severity, category) = infer_severity_and_category(&plain);
        let (title, body) = split_title_and_body(&plain);
        let fut = self.send_structured_alert(category, severity, &title, &body);
        Box::pin(async move { fut.await == NotifyOutcome::Sent })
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
