use std::{
    str::FromStr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use chrono::{DateTime, Utc};
use futures::{SinkExt, StreamExt};
use rust_decimal::Decimal;
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, watch, RwLock};
use tokio::time::{interval, sleep, timeout};
use tokio_tungstenite::tungstenite::protocol::Message;
use tokio_util::sync::CancellationToken;

use crate::{collectors::binance::BinanceApi, config_store::BootMode};

#[derive(Clone, Debug)]
pub struct UserOrderUpdate {
    pub symbol: String,
    pub order_id: i64,
    pub client_order_id: String,
    pub side: String,
    pub order_type: String,
    pub status: String,
    pub avg_price: Decimal,
    pub last_filled_qty: Decimal,
    pub executed_qty: Decimal,
}

fn parse_dec(v: Option<&Value>) -> Decimal {
    v.and_then(|x| {
        x.as_str()
            .and_then(|s| Decimal::from_str(s.trim()).ok())
            .or_else(|| x.as_f64().and_then(Decimal::from_f64_retain))
    })
    .unwrap_or(Decimal::ZERO)
}

pub fn parse_any_user_order_update(val: &Value) -> Option<UserOrderUpdate> {
    let payload = val.get("data").filter(|d| d.is_object()).unwrap_or(val);
    let event = payload.get("e").and_then(|v| v.as_str())?;
    if event != "ORDER_TRADE_UPDATE" {
        return None;
    }
    let o = payload.get("o")?;
    let symbol = o.get("s").and_then(|v| v.as_str())?.trim().to_uppercase();
    if symbol.is_empty() {
        return None;
    }
    let order_id = o.get("i").and_then(|v| v.as_i64()).unwrap_or(0);
    let client_order_id = o
        .get("c")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let side = o
        .get("S")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_uppercase();
    let order_type = o
        .get("o")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_uppercase();
    let status = o
        .get("X")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_uppercase();
    let avg_price = parse_dec(o.get("ap"));
    let last_filled_qty = parse_dec(o.get("l"));
    let executed_qty = parse_dec(o.get("z"));

    Some(UserOrderUpdate {
        symbol,
        order_id,
        client_order_id,
        side,
        order_type,
        status,
        avg_price,
        last_filled_qty,
        executed_qty,
    })
}

pub fn parse_user_order_update(val: &Value, target_symbol: &str) -> Option<UserOrderUpdate> {
    let upd = parse_any_user_order_update(val)?;
    if upd.symbol != target_symbol {
        return None;
    }
    Some(upd)
}

/// Shared Binance Futures User Data Stream hub fanning out ORDER_TRADE_UPDATE to all subscribers
/// (CopyTrade PendingOrderService, MartinStrategyService, and future strategy plugins).
pub struct BinanceUserStreamHub {
    tx: broadcast::Sender<UserOrderUpdate>,
    connected: AtomicBool,
    reconnect_tx: watch::Sender<u64>,
    last_event_at: RwLock<Option<DateTime<Utc>>>,
}

impl BinanceUserStreamHub {
    pub fn new() -> Arc<Self> {
        let (tx, _) = broadcast::channel(256);
        let (reconnect_tx, _) = watch::channel(0u64);
        Arc::new(Self {
            tx,
            connected: AtomicBool::new(false),
            reconnect_tx,
            last_event_at: RwLock::new(None),
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<UserOrderUpdate> {
        self.tx.subscribe()
    }

    pub fn subscribe_reconnect(&self) -> watch::Receiver<u64> {
        self.reconnect_tx.subscribe()
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    pub async fn last_event_age_sec(&self) -> Option<i64> {
        self.last_event_at
            .read()
            .await
            .map(|dt| (Utc::now() - dt).num_seconds().max(0))
    }

    pub async fn publish(&self, upd: UserOrderUpdate) {
        *self.last_event_at.write().await = Some(Utc::now());
        let _ = self.tx.send(upd);
    }

    pub fn spawn_background(
        self: &Arc<Self>,
        binance: Arc<dyn BinanceApi>,
        config: Arc<crate::config_store::ConfigStore>,
        cancel: CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        let hub = Arc::clone(self);
        let mut reload_rx = config.subscribe();
        tokio::spawn(async move {
            let mut backoff_sec = 2u64;
            let snapshot_binance = |store: &Arc<crate::config_store::ConfigStore>| {
                let s = store.snapshot();
                (
                    s.binance_api_key.clone(),
                    s.binance_secret_key.clone(),
                    s.binance_futures_base_url.clone(),
                )
            };
            let mut last_binance_fp = snapshot_binance(&config);

            loop {
                if cancel.is_cancelled() {
                    hub.connected.store(false, Ordering::Relaxed);
                    break;
                }
                if config.boot_mode() == BootMode::SetupRequired || !binance.has_credentials() {
                    hub.connected.store(false, Ordering::Relaxed);
                    tokio::select! {
                        _ = cancel.cancelled() => break,
                        _ = reload_rx.changed() => {
                            last_binance_fp = snapshot_binance(&config);
                            continue;
                        }
                        _ = sleep(Duration::from_secs(30)) => continue,
                    }
                }

                let listen_key_res = tokio::select! {
                    _ = cancel.cancelled() => {
                        hub.connected.store(false, Ordering::Relaxed);
                        break;
                    }
                    res = binance.create_listen_key() => res,
                };
                let listen_key = match listen_key_res {
                    Ok(k) => k,
                    Err(err) => {
                        hub.connected.store(false, Ordering::Relaxed);
                        tracing::warn!(error = %err, backoff_sec, "Failed creating shared Binance user listenKey");
                        tokio::select! {
                            _ = cancel.cancelled() => break,
                            _ = reload_rx.changed() => {
                                last_binance_fp = snapshot_binance(&config);
                                continue;
                            }
                            _ = sleep(Duration::from_secs(backoff_sec)) => {}
                        }
                        backoff_sec = (backoff_sec * 2).min(30);
                        continue;
                    }
                };

                let ws_url = format!("{}/ws/{}", binance.ws_stream_base_url(), listen_key);
                tracing::info!("Connecting shared Binance User Data Stream hub");

                let connect_res = tokio::select! {
                    _ = cancel.cancelled() => {
                        hub.connected.store(false, Ordering::Relaxed);
                        break;
                    }
                    res = timeout(Duration::from_secs(12), crate::net::connect_ws_ipv4(&ws_url)) => res,
                };
                match connect_res {
                    Ok(Ok((ws_stream, _))) => {
                        backoff_sec = 2;
                        hub.connected.store(true, Ordering::Relaxed);
                        let seq = hub.reconnect_tx.borrow().wrapping_add(1);
                        let _ = hub.reconnect_tx.send(seq);
                        tracing::info!(seq, "Shared Binance User Data Stream hub connected");

                        let (mut write, mut read) = ws_stream.split();
                        let mut keepalive_tick = interval(Duration::from_secs(15 * 60));
                        keepalive_tick.tick().await;

                        loop {
                            tokio::select! {
                                _ = cancel.cancelled() => {
                                    hub.connected.store(false, Ordering::Relaxed);
                                    let _ = write.send(Message::Close(None)).await;
                                    return;
                                }
                                res = reload_rx.changed() => {
                                    if res.is_ok() {
                                        let next_fp = snapshot_binance(&config);
                                        if next_fp != last_binance_fp {
                                            last_binance_fp = next_fp;
                                            tracing::info!("Binance config changed; reconnecting shared User Data Stream hub");
                                            let _ = write.send(Message::Close(None)).await;
                                            backoff_sec = 1;
                                            break;
                                        }
                                    }
                                }
                                _ = keepalive_tick.tick() => {
                                    if let Err(err) = binance.keepalive_listen_key(&listen_key).await {
                                        tracing::warn!(error = %err, "Shared Binance listenKey keepalive failed, reconnecting");
                                        break;
                                    }
                                }
                                msg_opt = read.next() => {
                                    match msg_opt {
                                        Some(Ok(Message::Text(text))) => {
                                            if let Ok(val) = serde_json::from_str::<Value>(&text) {
                                                if let Some(upd) = parse_any_user_order_update(&val) {
                                                    tracing::info!(
                                                        symbol = %upd.symbol,
                                                        order_id = upd.order_id,
                                                        side = %upd.side,
                                                        status = %upd.status,
                                                        "Shared Binance user order update received"
                                                    );
                                                    hub.publish(upd).await;
                                                }
                                            }
                                        }
                                        Some(Ok(Message::Ping(payload))) => {
                                            if write.send(Message::Pong(payload)).await.is_err() {
                                                break;
                                            }
                                        }
                                        Some(Ok(Message::Close(_))) | None => {
                                            tracing::warn!("Shared Binance User Data Stream closed, reconnecting");
                                            break;
                                        }
                                        Some(Err(err)) => {
                                            tracing::warn!(error = %err, "Shared Binance User Data Stream error, reconnecting");
                                            break;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                        hub.connected.store(false, Ordering::Relaxed);
                    }
                    Ok(Err(err)) => {
                        hub.connected.store(false, Ordering::Relaxed);
                        tracing::warn!(error = %err, backoff_sec, "Shared Binance User Data Stream connect failed");
                    }
                    Err(_) => {
                        hub.connected.store(false, Ordering::Relaxed);
                        tracing::warn!(backoff_sec, "Shared Binance User Data Stream connect timeout");
                    }
                }

                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = sleep(Duration::from_secs(backoff_sec)) => {}
                }
                backoff_sec = (backoff_sec * 2).min(30);
            }
        })
    }
}

pub fn spawn_binance_user_stream_with_reload(
    binance: Arc<dyn BinanceApi>,
    config: Option<Arc<crate::config_store::ConfigStore>>,
    target_symbol: String,
    tx: mpsc::Sender<UserOrderUpdate>,
    cancel: CancellationToken,
    mut reload_rx: tokio::sync::watch::Receiver<u64>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut backoff_sec = 2u64;
        let snapshot_binance = |store: &Option<Arc<crate::config_store::ConfigStore>>| {
            store.as_ref().map(|c| {
                let s = c.snapshot();
                (
                    s.binance_api_key.clone(),
                    s.binance_secret_key.clone(),
                    s.binance_futures_base_url.clone(),
                )
            })
        };
        let mut last_binance_fp = snapshot_binance(&config);
        loop {
            if cancel.is_cancelled() {
                break;
            }
            if !binance.has_credentials() {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = reload_rx.changed() => {
                        last_binance_fp = snapshot_binance(&config);
                        continue;
                    }
                    _ = sleep(Duration::from_secs(30)) => continue,
                }
            }

            let listen_key_res = tokio::select! {
                _ = cancel.cancelled() => break,
                res = binance.create_listen_key() => res,
            };
            let listen_key = match listen_key_res {
                Ok(k) => k,
                Err(err) => {
                    tracing::warn!(error = %err, backoff_sec, "Failed creating Binance user listenKey");
                    tokio::select! {
                        _ = cancel.cancelled() => break,
                        _ = sleep(Duration::from_secs(backoff_sec)) => {}
                    }
                    backoff_sec = (backoff_sec * 2).min(30);
                    continue;
                }
            };

            let ws_url = format!("{}/ws/{}", binance.ws_stream_base_url(), listen_key);
            tracing::info!(symbol = %target_symbol, "Connecting Binance User Data Stream");

            let connect_res = tokio::select! {
                _ = cancel.cancelled() => break,
                res = timeout(Duration::from_secs(12), crate::net::connect_ws_ipv4(&ws_url)) => res,
            };
            match connect_res {
                Ok(Ok((ws_stream, _))) => {
                    backoff_sec = 2;
                    tracing::info!(symbol = %target_symbol, "Binance User Data Stream connected");
                    let (mut write, mut read) = ws_stream.split();
                    let mut keepalive_tick = interval(Duration::from_secs(15 * 60));
                    keepalive_tick.tick().await; // consume immediate tick

                    loop {
                        tokio::select! {
                            _ = cancel.cancelled() => {
                                let _ = write.send(Message::Close(None)).await;
                                return;
                            }
                            res = reload_rx.changed() => {
                                if res.is_ok() {
                                    let next_fp = snapshot_binance(&config);
                                    if next_fp != last_binance_fp {
                                        last_binance_fp = next_fp;
                                        tracing::info!(symbol = %target_symbol, "Binance config changed; reconnecting User Data Stream with fresh listenKey");
                                        let _ = write.send(Message::Close(None)).await;
                                        backoff_sec = 1;
                                        break;
                                    }
                                }
                            }
                            _ = keepalive_tick.tick() => {
                                if let Err(err) = binance.keepalive_listen_key(&listen_key).await {
                                    tracing::warn!(error = %err, "Binance listenKey keepalive failed, reconnecting");
                                    break;
                                }
                            }
                            msg_opt = read.next() => {
                                match msg_opt {
                                    Some(Ok(Message::Text(text))) => {
                                        if let Ok(val) = serde_json::from_str::<Value>(&text) {
                                            if let Some(upd) = parse_user_order_update(&val, &target_symbol) {
                                                tracing::info!(
                                                    symbol = %upd.symbol,
                                                    order_id = upd.order_id,
                                                    side = %upd.side,
                                                    status = %upd.status,
                                                    "Binance user order update received"
                                                );
                                                let _ = tx.send(upd).await;
                                            }
                                        }
                                    }
                                    Some(Ok(Message::Ping(payload))) => {
                                        if write.send(Message::Pong(payload)).await.is_err() {
                                            break;
                                        }
                                    }
                                    Some(Ok(Message::Close(_))) | None => {
                                        tracing::warn!("Binance User Data Stream closed, reconnecting");
                                        break;
                                    }
                                    Some(Err(err)) => {
                                        tracing::warn!(error = %err, "Binance User Data Stream error, reconnecting");
                                        break;
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                Ok(Err(err)) => {
                    tracing::warn!(error = %err, backoff_sec, "Binance User Data Stream connect failed");
                }
                Err(_) => {
                    tracing::warn!(backoff_sec, "Binance User Data Stream connect timeout");
                }
            }

            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = sleep(Duration::from_secs(backoff_sec)) => {}
            }
            backoff_sec = (backoff_sec * 2).min(30);
        }
    })
}

fn parse_f64_val(v: Option<&Value>) -> Option<f64> {
    let f = v.and_then(|x| {
        x.as_str()
            .and_then(|s| s.trim().parse::<f64>().ok())
            .or_else(|| x.as_f64())
    })?;
    if f.is_finite() {
        Some(f)
    } else {
        None
    }
}

pub fn normalize_kline_interval(raw: Option<&str>) -> &'static str {
    match raw.unwrap_or("1h").trim() {
        "1m" => "1m",
        "3m" => "3m",
        "5m" => "5m",
        "15m" => "15m",
        "30m" => "30m",
        "1h" => "1h",
        "2h" => "2h",
        "4h" => "4h",
        "6h" => "6h",
        "12h" => "12h",
        "1d" => "1d",
        "1w" => "1w",
        "1M" => "1M",
        _ => "1h",
    }
}

pub fn binance_market_kline_ws_url(symbol: &str, interval: &str) -> String {
    binance_market_kline_ws_url_for_base("wss://fstream.binance.com", symbol, interval)
}

pub fn binance_market_kline_ws_url_for_base(
    ws_base_url: &str,
    symbol: &str,
    interval: &str,
) -> String {
    let base = ws_base_url.trim().trim_end_matches('/');
    let path_prefix = if base.contains("binancefuture.com") || base.contains("testnet") {
        "/ws"
    } else {
        "/market/ws"
    };
    format!(
        "{base}{path_prefix}/{}@kline_{}",
        symbol.trim().to_ascii_lowercase(),
        interval.trim()
    )
}

pub fn parse_binance_kline_event(val: &Value) -> Option<Value> {
    let payload = val.get("data").filter(|d| d.is_object()).unwrap_or(val);
    let event = payload.get("e").and_then(|v| v.as_str())?;
    if event != "kline" {
        return None;
    }
    let k = payload.get("k")?;
    let t = k.get("t").and_then(|v| v.as_i64())?;
    if t <= 0 {
        return None;
    }
    let open = parse_f64_val(k.get("o"))?;
    let high = parse_f64_val(k.get("h"))?;
    let low = parse_f64_val(k.get("l"))?;
    let close = parse_f64_val(k.get("c"))?;
    let volume = parse_f64_val(k.get("v")).unwrap_or(0.0);
    let closed = k.get("x").and_then(|v| v.as_bool()).unwrap_or(false);

    Some(json!({
        "time": t / 1000,
        "timestamp": t,
        "open": open,
        "high": high,
        "low": low,
        "close": close,
        "volume": volume,
        "closed": closed,
    }))
}

pub fn spawn_binance_kline_proxy(
    symbol: String,
    interval_str: String,
    tx: mpsc::Sender<Value>,
) {
    spawn_binance_kline_proxy_for_base(
        "wss://fstream.binance.com".to_string(),
        symbol,
        interval_str,
        tx,
    );
}

pub fn spawn_binance_kline_proxy_for_base(
    ws_base_url: String,
    symbol: String,
    interval_str: String,
    tx: mpsc::Sender<Value>,
) {
    tokio::spawn(async move {
        let ws_url = binance_market_kline_ws_url_for_base(&ws_base_url, &symbol, &interval_str);
        let mut backoff_sec = 2u64;

        loop {
            if tx.is_closed() {
                break;
            }

            match timeout(Duration::from_secs(12), crate::net::connect_ws_ipv4(&ws_url)).await {
                Ok(Ok((ws_stream, _))) => {
                    backoff_sec = 2;
                    let (mut write, mut read) = ws_stream.split();

                    loop {
                        tokio::select! {
                            _ = tx.closed() => {
                                let _ = write.send(Message::Close(None)).await;
                                return;
                            }
                            msg_opt = read.next() => {
                                match msg_opt {
                                    Some(Ok(Message::Text(text))) => {
                                        if let Ok(val) = serde_json::from_str::<Value>(&text) {
                                            if let Some(bar) = parse_binance_kline_event(&val) {
                                                if tx.send(bar).await.is_err() {
                                                    return;
                                                }
                                            }
                                        }
                                    }
                                    Some(Ok(Message::Ping(payload))) => {
                                        if write.send(Message::Pong(payload)).await.is_err() {
                                            break;
                                        }
                                    }
                                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                                        break;
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                Ok(Err(err)) => {
                    tracing::debug!(error = %err, backoff_sec, "Binance market kline WS connect failed");
                }
                Err(_) => {
                    tracing::debug!(backoff_sec, "Binance market kline WS connect timeout");
                }
            }

            tokio::select! {
                _ = tx.closed() => break,
                _ = sleep(Duration::from_secs(backoff_sec)) => {}
            }
            backoff_sec = (backoff_sec * 2).min(15);
        }
    });
}
