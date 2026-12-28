use std::{
    collections::{HashMap, HashSet},
    str::FromStr,
    sync::Arc,
    time::Duration,
};

use chrono::{DateTime, Utc};
use futures::{SinkExt, StreamExt};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{Row, SqlitePool};
use tokio::sync::{Notify, RwLock};
use tokio::time::{interval, sleep, timeout, Instant};
use tokio_tungstenite::{connect_async, tungstenite::protocol::Message};
use tokio_util::sync::CancellationToken;

use crate::{
    config::Settings,
    config_store::ConfigStore,
    services::notifier::{format_gmt8_now, NotifierBackend},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OkxTicker {
    pub inst_id: String,
    pub last: Decimal,
    pub mark_px: Option<Decimal>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OkxWsStatus {
    pub connected: bool,
    pub auto_subscribe: bool,
    pub ws_url: String,
    pub subscribed_count: usize,
    pub subscribed_inst_ids: Vec<String>,
    pub cached_ticker_count: usize,
    pub last_rx_age_sec: Option<i64>,
}

struct PriceWindow {
    window_start: DateTime<Utc>,
    min_px: Decimal,
    max_px: Decimal,
}

pub struct OkxWsClient {
    config: Arc<ConfigStore>,
    tickers: RwLock<HashMap<String, OkxTicker>>,
    price_windows: RwLock<HashMap<String, PriceWindow>>,
    subscriptions: RwLock<HashSet<String>>,
    sub_notify: Notify,
    connected: RwLock<bool>,
    last_rx_at: RwLock<Option<DateTime<Utc>>>,
}

impl OkxWsClient {
    pub fn new(ws_url: impl Into<String>, auto_subscribe: bool) -> Arc<Self> {
        let mut settings = Settings::from_env();
        settings.okx_ws_url = ws_url.into();
        settings.okx_ws_auto_subscribe = auto_subscribe;
        Self::with_config(Arc::new(ConfigStore::from_settings(settings)))
    }

    pub fn with_config(config: Arc<ConfigStore>) -> Arc<Self> {
        Arc::new(Self {
            config,
            tickers: RwLock::new(HashMap::new()),
            price_windows: RwLock::new(HashMap::new()),
            subscriptions: RwLock::new(HashSet::new()),
            sub_notify: Notify::new(),
            connected: RwLock::new(false),
            last_rx_at: RwLock::new(None),
        })
    }

    pub fn normalize_inst_id(inst_id: &str) -> String {
        inst_id.trim().to_uppercase()
    }

    async fn record_price_sample(&self, norm_inst: &str, px: Decimal, now: DateTime<Utc>) {
        if norm_inst.is_empty() || px <= Decimal::ZERO {
            return;
        }
        let mut windows = self.price_windows.write().await;
        match windows.get_mut(norm_inst) {
            Some(w) if (now - w.window_start).num_seconds() <= 60 => {
                if px < w.min_px {
                    w.min_px = px;
                }
                if px > w.max_px {
                    w.max_px = px;
                }
            }
            _ => {
                windows.insert(
                    norm_inst.to_string(),
                    PriceWindow {
                        window_start: now,
                        min_px: px,
                        max_px: px,
                    },
                );
            }
        }
        if windows.len() > 96 {
            let cutoff = now - chrono::Duration::seconds(120);
            windows.retain(|_, w| w.window_start > cutoff);
        }
    }

    /// Return intraday 60s move range `(max - min) / min * 100` for adaptive polling.
    pub async fn get_recent_move_pct(&self, inst_id: &str) -> f64 {
        let norm = Self::normalize_inst_id(inst_id);
        let now = Utc::now();
        let guard = self.price_windows.read().await;
        let Some(w) = guard.get(&norm) else {
            return 0.0;
        };
        if (now - w.window_start).num_seconds() > 60 || w.min_px <= Decimal::ZERO {
            return 0.0;
        }
        let pct = ((w.max_px - w.min_px) / w.min_px) * Decimal::from(100);
        pct.to_string().parse::<f64>().unwrap_or(0.0)
    }

    /// Directly seed a ticker into cache (useful for tests or REST fallback hydration).
    pub async fn seed_ticker(&self, inst_id: &str, last: Decimal, mark_px: Option<Decimal>) {
        let norm = Self::normalize_inst_id(inst_id);
        if norm.is_empty() || last <= Decimal::ZERO {
            return;
        }
        let now = Utc::now();
        self.tickers.write().await.insert(
            norm.clone(),
            OkxTicker {
                inst_id: norm.clone(),
                last,
                mark_px,
                updated_at: now,
            },
        );
        self.record_price_sample(&norm, last, now).await;
    }

    pub async fn get_ticker(&self, inst_id: &str) -> Option<OkxTicker> {
        let norm = Self::normalize_inst_id(inst_id);
        self.tickers.read().await.get(&norm).cloned()
    }

    /// Return cached real-time OKX price (preferring `last`, fallback `mark_px`) if within 25s.
    pub async fn get_price(&self, inst_id: &str) -> Option<Decimal> {
        self.get_fresh_price(inst_id, 25).await
    }

    pub async fn get_fresh_price(&self, inst_id: &str, max_age_sec: i64) -> Option<Decimal> {
        let ticker = self.get_ticker(inst_id).await?;
        let age = (Utc::now() - ticker.updated_at).num_seconds();
        if max_age_sec > 0 && age > max_age_sec {
            return None;
        }
        if ticker.last > Decimal::ZERO {
            Some(ticker.last)
        } else {
            ticker.mark_px.filter(|&p| p > Decimal::ZERO)
        }
    }

    pub async fn ensure_subscribed(&self, inst_ids: &[String]) {
        if !self.config.snapshot().okx_ws_auto_subscribe {
            return;
        }
        let mut changed = false;
        let mut active_set = std::collections::HashSet::new();
        for raw in inst_ids {
            let norm = Self::normalize_inst_id(raw);
            if !norm.is_empty() {
                active_set.insert(norm);
            }
        }
        {
            let mut subs = self.subscriptions.write().await;
            for norm in &active_set {
                if subs.insert(norm.clone()) {
                    changed = true;
                }
            }
            if subs.len() > 64 {
                let before = subs.len();
                subs.retain(|k| active_set.contains(k));
                if subs.len() != before {
                    changed = true;
                }
            }
        }
        {
            let mut tickers = self.tickers.write().await;
            if tickers.len() > 64 {
                let cutoff = Utc::now() - chrono::Duration::minutes(30);
                tickers.retain(|k, v| active_set.contains(k) || v.updated_at > cutoff);
            }
        }
        if changed {
            self.sub_notify.notify_one();
        }
    }

    pub async fn status(&self) -> OkxWsStatus {
        let connected = *self.connected.read().await;
        let mut subscribed_inst_ids: Vec<String> =
            self.subscriptions.read().await.iter().cloned().collect();
        subscribed_inst_ids.sort();
        let cached_ticker_count = self.tickers.read().await.len();
        let last_rx_age_sec = self
            .last_rx_at
            .read()
            .await
            .map(|ts| (Utc::now() - ts).num_seconds().max(0));
        let cfg = self.config.snapshot();
        OkxWsStatus {
            connected,
            auto_subscribe: cfg.okx_ws_auto_subscribe,
            ws_url: cfg.okx_ws_url.clone(),
            subscribed_count: subscribed_inst_ids.len(),
            subscribed_inst_ids,
            cached_ticker_count,
            last_rx_age_sec,
        }
    }

    pub fn spawn_background(
        self: &Arc<Self>,
        pool: SqlitePool,
        notifier: Arc<dyn NotifierBackend>,
        cancel: CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        let client = Arc::clone(self);
        tokio::spawn(async move {
            client.seed_subscriptions_from_db(&pool).await;
            client.run_loop(notifier, cancel).await;
        })
    }

    async fn seed_subscriptions_from_db(&self, pool: &SqlitePool) {
        let mut insts: Vec<String> = Vec::new();
        if let Ok(rows) = sqlx::query(
            "SELECT DISTINCT inst_id FROM trader_positions WHERE sub_pos_status = 'open' AND is_deleted = 0",
        )
        .fetch_all(pool)
        .await
        {
            for r in rows {
                if let Ok(id) = r.try_get::<String, _>("inst_id") {
                    insts.push(id);
                }
            }
        }
        if let Ok(rows) = sqlx::query(
            "SELECT DISTINCT inst_id FROM copy_trade_pending_orders WHERE status IN ('PENDING', 'PARTIAL') AND is_deleted = 0",
        )
        .fetch_all(pool)
        .await
        {
            for r in rows {
                if let Ok(id) = r.try_get::<String, _>("inst_id") {
                    insts.push(id);
                }
            }
        }
        if !insts.is_empty() {
            self.ensure_subscribed(&insts).await;
        }
    }

    async fn run_loop(
        self: Arc<Self>,
        notifier: Arc<dyn NotifierBackend>,
        cancel: CancellationToken,
    ) {
        let mut backoff_sec = 1u64;
        let mut disconnected_since: Option<Instant> = None;
        let mut alerted_disconnect = false;
        let mut reload_rx = self.config.subscribe();
        loop {
            if cancel.is_cancelled() {
                break;
            }
            let cfg = self.config.snapshot();
            if !cfg.okx_ws_auto_subscribe {
                *self.connected.write().await = false;
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    res = reload_rx.changed() => {
                        if res.is_err() { break; }
                        continue;
                    }
                }
            }
            // Do not open an idle connection until we have at least one instrument to subscribe,
            // or wait cleanly until notified / cancelled.
            if self.subscriptions.read().await.is_empty() {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = self.sub_notify.notified() => {}
                    res = reload_rx.changed() => {
                        if res.is_err() { break; }
                        continue;
                    }
                }
                if cancel.is_cancelled() {
                    break;
                }
            }

            let ws_url = cfg.okx_ws_url.clone();
            tracing::info!(ws_url = %ws_url, "Connecting to OKX Public WebSocket");
            match timeout(Duration::from_secs(12), connect_async(&ws_url)).await {
                Ok(Ok((ws_stream, _))) => {
                    *self.connected.write().await = true;
                    backoff_sec = 1;
                    disconnected_since = None;
                    tracing::info!(ws_url = %ws_url, "OKX Public WebSocket connected");
                    if alerted_disconnect {
                        let msg = format!(
                            "✅ <b>【信号源恢复 - OKX WebSocket】</b>\nOKX 实时行情连接已恢复。\n⏱ 恢复时间: {} (GMT+8)",
                            format_gmt8_now()
                        );
                        notifier
                            .send_alert_with_cooldown("okx_ws_recovered", 60, &msg)
                            .await;
                        alerted_disconnect = false;
                    }

                    let (mut write, mut read) = ws_stream.split();
                    let mut sent_subs: HashSet<String> = HashSet::new();
                    if let Err(err) = self.flush_pending_subscriptions(&mut write, &mut sent_subs).await {
                        tracing::warn!(error = %err, "Failed sending initial OKX WS subscriptions");
                    }

                    let mut ping_ticker = interval(Duration::from_secs(20));
                    ping_ticker.tick().await; // consume immediate tick
                    let mut last_frame_at = Instant::now();
                    *self.last_rx_at.write().await = Some(Utc::now());

                    loop {
                        tokio::select! {
                            _ = cancel.cancelled() => {
                                let _ = write.send(Message::Close(None)).await;
                                *self.connected.write().await = false;
                                return;
                            }
                            res = reload_rx.changed() => {
                                if res.is_err() {
                                    let _ = write.send(Message::Close(None)).await;
                                    *self.connected.write().await = false;
                                    return;
                                }
                                let next_cfg = self.config.snapshot();
                                if !next_cfg.okx_ws_auto_subscribe || next_cfg.okx_ws_url != ws_url {
                                    tracing::info!("OKX WS config changed; reconnecting");
                                    let _ = write.send(Message::Close(None)).await;
                                    break;
                                }
                            }
                            _ = self.sub_notify.notified() => {
                                if let Err(err) = self.flush_pending_subscriptions(&mut write, &mut sent_subs).await {
                                    tracing::warn!(error = %err, "Failed sending incremental OKX WS subscription");
                                    break;
                                }
                            }
                            _ = ping_ticker.tick() => {
                                if last_frame_at.elapsed() >= Duration::from_secs(45) {
                                    tracing::warn!(
                                        elapsed_sec = last_frame_at.elapsed().as_secs(),
                                        "OKX WS zombie connection detected (no frame >=45s), forcing reconnect"
                                    );
                                    break;
                                }
                                if let Err(err) = write.send(Message::Text("ping".to_string())).await {
                                    tracing::warn!(error = %err, "OKX WS ping send failed");
                                    break;
                                }
                            }
                            msg_opt = read.next() => {
                                match msg_opt {
                                    Some(Ok(Message::Text(text))) => {
                                        last_frame_at = Instant::now();
                                        *self.last_rx_at.write().await = Some(Utc::now());
                                        self.handle_text_frame(&text).await;
                                    }
                                    Some(Ok(Message::Ping(payload))) => {
                                        last_frame_at = Instant::now();
                                        *self.last_rx_at.write().await = Some(Utc::now());
                                        if write.send(Message::Pong(payload)).await.is_err() {
                                            break;
                                        }
                                    }
                                    Some(Ok(Message::Pong(_))) | Some(Ok(Message::Binary(_))) => {
                                        last_frame_at = Instant::now();
                                        *self.last_rx_at.write().await = Some(Utc::now());
                                    }
                                    Some(Ok(Message::Close(_))) | None => {
                                        tracing::warn!("OKX WS connection closed");
                                        break;
                                    }
                                    Some(Err(err)) => {
                                        tracing::warn!(error = %err, "OKX WS read error");
                                        break;
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    *self.connected.write().await = false;
                }
                Ok(Err(err)) => {
                    *self.connected.write().await = false;
                    tracing::warn!(error = %err, backoff_sec, "OKX WS connection error");
                }
                Err(_) => {
                    *self.connected.write().await = false;
                    tracing::warn!(backoff_sec, "OKX WS connection timed out");
                }
            }

            if !self.subscriptions.read().await.is_empty() {
                let since = disconnected_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= Duration::from_secs(60) {
                    let msg = format!(
                        "⚠️ <b>【信号源告警 - OKX WebSocket 断线】</b>\nOKX 实时行情连接已持续断开超过 60 秒，系统正在退避重连。\n⏱ 告警时间: {} (GMT+8)",
                        format_gmt8_now()
                    );
                    if notifier
                        .send_alert_with_cooldown("okx_ws_disconnect", 300, &msg)
                        .await
                    {
                        alerted_disconnect = true;
                    }
                }
            }

            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = sleep(Duration::from_secs(backoff_sec)) => {}
            }
            backoff_sec = (backoff_sec * 2).min(30);
        }
    }

    async fn flush_pending_subscriptions<S>(
        &self,
        write: &mut S,
        sent_subs: &mut HashSet<String>,
    ) -> Result<(), String>
    where
        S: futures::Sink<Message> + Unpin,
        S::Error: std::fmt::Display,
    {
        let pending: Vec<String> = {
            let subs = self.subscriptions.read().await;
            subs.difference(sent_subs).cloned().collect()
        };
        if pending.is_empty() {
            return Ok(());
        }
        for chunk in pending.chunks(50) {
            let args: Vec<Value> = chunk
                .iter()
                .map(|inst| json!({ "channel": "tickers", "instId": inst }))
                .collect();
            let payload = json!({
                "op": "subscribe",
                "args": args,
            })
            .to_string();
            write
                .send(Message::Text(payload))
                .await
                .map_err(|e| e.to_string())?;
            for inst in chunk {
                sent_subs.insert(inst.clone());
            }
        }
        tracing::info!(count = pending.len(), "Subscribed OKX WS tickers");
        Ok(())
    }

    pub async fn handle_text_frame(&self, text: &str) {
        let trimmed = text.trim();
        if trimmed.is_empty() || trimmed == "pong" {
            return;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            return;
        };
        if let Some(ev) = val.get("event").and_then(|v| v.as_str()) {
            if ev == "error" {
                tracing::warn!(payload = %val, "OKX WS error event");
            }
            return;
        }
        let channel = val
            .get("arg")
            .and_then(|a| a.get("channel"))
            .and_then(|c| c.as_str())
            .unwrap_or("");
        if channel != "tickers" {
            return;
        }
        let Some(data) = val.get("data").and_then(|d| d.as_array()) else {
            return;
        };
        let now = Utc::now();
        let mut updates: Vec<(String, OkxTicker)> = Vec::new();
        for item in data {
            let Some(inst_id) = item.get("instId").and_then(|v| v.as_str()) else {
                continue;
            };
            let norm = Self::normalize_inst_id(inst_id);
            let last = item
                .get("last")
                .and_then(|v| v.as_str())
                .and_then(|s| Decimal::from_str(s.trim()).ok())
                .unwrap_or(Decimal::ZERO);
            let mark_px = item
                .get("markPx")
                .and_then(|v| v.as_str())
                .and_then(|s| Decimal::from_str(s.trim()).ok())
                .filter(|&p| p > Decimal::ZERO);
            let effective_last = if last > Decimal::ZERO {
                last
            } else {
                mark_px.unwrap_or(Decimal::ZERO)
            };
            if norm.is_empty() || effective_last <= Decimal::ZERO {
                continue;
            }
            updates.push((
                norm.clone(),
                OkxTicker {
                    inst_id: norm,
                    last: effective_last,
                    mark_px,
                    updated_at: now,
                },
            ));
        }
        if !updates.is_empty() {
            let mut map = self.tickers.write().await;
            let mut samples: Vec<(String, Decimal)> = Vec::with_capacity(updates.len());
            for (k, v) in updates {
                samples.push((k.clone(), v.last));
                map.insert(k, v);
            }
            drop(map);
            for (k, px) in samples {
                self.record_price_sample(&k, px, now).await;
            }
        }
    }
}
