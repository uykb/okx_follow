use std::{collections::HashMap, sync::Mutex, time::Duration};

use chrono::{DateTime, FixedOffset, Utc};
use futures::future::BoxFuture;
use reqwest::Client;
use serde_json::json;
use tokio::time::sleep;

use crate::{config::Settings, error::AppError, models::PositionEvent};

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
}

impl TelegramNotifier {
    pub fn new(settings: &Settings) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            bot_token: settings.telegram_bot_token.clone(),
            chat_id: settings.telegram_chat_id.clone(),
            client,
            alert_cooldowns: Mutex::new(HashMap::new()),
        }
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
        let dedup_id = event.dedup_id.clone();
        let event_id = event.id;
        let tname = trader_name.to_string();
        Box::pin(async move {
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
        Box::pin(async move {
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
        self.send_html_message(html_text)
    }
}
