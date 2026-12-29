use std::{collections::HashMap, sync::Arc};

use chrono::Utc;
use futures::future::BoxFuture;
use serde::Serialize;
use sqlx::{Row, SqlitePool};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use crate::{
    collectors::{binance::BinanceApi, binance_ws::BinanceUserStreamHub},
    config_store::ConfigStore,
    plugins::{ActiveStrategyPosition, StrategyPositionProvider},
    services::{
        martin::{MartinSlotConfig, MartinStrategyService},
        notifier::{NotifierBackend, StateDeltaEvent},
    },
};

#[derive(Clone, Debug, Serialize)]
pub struct MartinSlotSummary {
    pub slot_id: String,
    pub symbol: String,
    pub paused: bool,
    pub state: String,
    pub state_label: String,
    pub has_position: bool,
    pub unrealized_pnl: f64,
    pub cycle_id: u64,
    pub config: MartinSlotConfig,
}

struct SlotEntry {
    service: Arc<MartinStrategyService>,
    cancel: CancellationToken,
    handle: Option<tokio::task::JoinHandle<()>>,
}

pub struct MartinSlotManager {
    pool: SqlitePool,
    config: Arc<ConfigStore>,
    binance: Arc<dyn BinanceApi>,
    notifier: Arc<dyn NotifierBackend>,
    user_stream: Arc<BinanceUserStreamHub>,
    state_delta_tx: Option<tokio::sync::broadcast::Sender<StateDeltaEvent>>,
    default_slot: Arc<MartinStrategyService>,
    default_handle: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    custom_slots: RwLock<HashMap<String, SlotEntry>>,
    root_cancel: RwLock<Option<CancellationToken>>,
}

impl MartinSlotManager {
    pub fn new(
        pool: SqlitePool,
        config: Arc<ConfigStore>,
        binance: Arc<dyn BinanceApi>,
        notifier: Arc<dyn NotifierBackend>,
        user_stream: Arc<BinanceUserStreamHub>,
        default_slot: Arc<MartinStrategyService>,
    ) -> Arc<Self> {
        Arc::new(Self {
            pool,
            config,
            binance,
            notifier,
            user_stream,
            state_delta_tx: None,
            default_slot,
            default_handle: tokio::sync::Mutex::new(None),
            custom_slots: RwLock::new(HashMap::new()),
            root_cancel: RwLock::new(None),
        })
    }

    pub fn with_state_delta_tx(
        self: &Arc<Self>,
        tx: tokio::sync::broadcast::Sender<StateDeltaEvent>,
    ) -> Arc<Self> {
        Arc::new(Self {
            pool: self.pool.clone(),
            config: Arc::clone(&self.config),
            binance: Arc::clone(&self.binance),
            notifier: Arc::clone(&self.notifier),
            user_stream: Arc::clone(&self.user_stream),
            state_delta_tx: Some(tx),
            default_slot: Arc::clone(&self.default_slot),
            default_handle: tokio::sync::Mutex::new(None),
            custom_slots: RwLock::new(HashMap::new()),
            root_cancel: RwLock::new(None),
        })
    }

    pub fn default_slot(&self) -> Arc<MartinStrategyService> {
        Arc::clone(&self.default_slot)
    }

    pub async fn load_and_spawn_slots(&self, cancel: CancellationToken) {
        *self.root_cancel.write().await = Some(cancel.clone());

        // Hydrate custom config for default slot if present (owner-only)
        if let Ok(Some(row)) = sqlx::query(
            "SELECT config_json FROM martin_slots WHERE slot_id = 'default' AND (user_id = 'owner' OR user_id = 'default') LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await
        {
            let raw: String = row.try_get("config_json").unwrap_or_default();
            if let Ok(cfg) = serde_json::from_str::<MartinSlotConfig>(&raw) {
                if cfg.validate().is_ok() {
                    let _ = self.default_slot.update_slot_config(cfg);
                }
            }
        }

        *self.default_handle.lock().await = Some(self.default_slot.spawn_background(cancel.clone()));

        let rows = sqlx::query(
            "SELECT slot_id, symbol, config_json FROM martin_slots WHERE slot_id != 'default' AND (user_id = 'owner' OR user_id = 'default') ORDER BY created_at ASC",
        )
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        for r in rows {
            let slot_id: String = r.try_get("slot_id").unwrap_or_default();
            let raw: String = r.try_get("config_json").unwrap_or_default();
            let Ok(mut cfg) = serde_json::from_str::<MartinSlotConfig>(&raw) else {
                continue;
            };
            cfg.slot_id = slot_id.clone();
            if cfg.validate().is_err() {
                continue;
            }
            let mut svc_inner = MartinStrategyService::with_slot_config(
                self.pool.clone(),
                self.config.clone(),
                self.binance.clone(),
                self.notifier.clone(),
                cfg,
            )
            .with_user_stream(self.user_stream.clone());
            if let Some(ref tx) = self.state_delta_tx {
                svc_inner = svc_inner.with_state_delta_tx(tx.clone());
            }
            let svc = Arc::new(svc_inner);
            let child = cancel.child_token();
            let handle = svc.spawn_background(child.clone());
            self.custom_slots.write().await.insert(
                slot_id,
                SlotEntry {
                    service: svc,
                    cancel: child,
                    handle: Some(handle),
                },
            );
        }
    }

    pub async fn get_slot(&self, slot_or_symbol: Option<&str>) -> Option<Arc<MartinStrategyService>> {
        let Some(raw) = slot_or_symbol.map(str::trim).filter(|s| !s.is_empty()) else {
            return Some(Arc::clone(&self.default_slot));
        };
        if raw.eq_ignore_ascii_case("default")
            || raw.eq_ignore_ascii_case(&self.default_slot.symbol())
        {
            return Some(Arc::clone(&self.default_slot));
        }
        let guard = self.custom_slots.read().await;
        if let Some(entry) = guard.get(raw) {
            return Some(Arc::clone(&entry.service));
        }
        guard
            .values()
            .find(|e| e.service.symbol().eq_ignore_ascii_case(raw))
            .map(|e| Arc::clone(&e.service))
    }

    pub async fn list_slots(&self) -> Vec<MartinSlotSummary> {
        let mut out = Vec::new();
        let def_snap = self.default_slot.snapshot().await;
        out.push(MartinSlotSummary {
            slot_id: def_snap.slot_id,
            symbol: def_snap.symbol,
            paused: def_snap.paused,
            state: def_snap.state,
            state_label: def_snap.state_label,
            has_position: def_snap.position.has_position,
            unrealized_pnl: def_snap.position.unrealized_pnl,
            cycle_id: def_snap.cycle_id,
            config: def_snap.config,
        });

        let entries: Vec<Arc<MartinStrategyService>> = self
            .custom_slots
            .read()
            .await
            .values()
            .map(|e| Arc::clone(&e.service))
            .collect();
        let mut custom_list = Vec::with_capacity(entries.len());
        for svc in entries {
            let snap = svc.snapshot().await;
            custom_list.push(MartinSlotSummary {
                slot_id: snap.slot_id,
                symbol: snap.symbol,
                paused: snap.paused,
                state: snap.state,
                state_label: snap.state_label,
                has_position: snap.position.has_position,
                unrealized_pnl: snap.position.unrealized_pnl,
                cycle_id: snap.cycle_id,
                config: snap.config,
            });
        }
        custom_list.sort_by(|a, b| a.symbol.cmp(&b.symbol));
        out.extend(custom_list);
        out
    }

    pub async fn create_slot(&self, mut cfg: MartinSlotConfig) -> Result<MartinSlotSummary, String> {
        cfg.symbol = cfg.symbol.trim().to_uppercase();
        if cfg.slot_id.trim().is_empty() {
            cfg.slot_id = format!("slot_{}", cfg.symbol.to_ascii_lowercase());
        } else {
            cfg.slot_id = cfg
                .slot_id
                .trim()
                .to_ascii_lowercase()
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .collect();
        }
        if cfg.slot_id == "default" {
            return Err("slot_id 'default' is reserved".to_string());
        }
        cfg.validate()?;

        if self.default_slot.symbol().eq_ignore_ascii_case(&cfg.symbol) {
            return Err(format!("Symbol '{}' is already used by default slot", cfg.symbol));
        }
        {
            let guard = self.custom_slots.read().await;
            if guard.contains_key(&cfg.slot_id) {
                return Err(format!("Slot '{}' already exists", cfg.slot_id));
            }
            if guard
                .values()
                .any(|e| e.service.symbol().eq_ignore_ascii_case(&cfg.symbol))
            {
                return Err(format!("Symbol '{}' already has a Martin slot", cfg.symbol));
            }
        }

        let cfg_json =
            serde_json::to_string(&cfg).map_err(|e| format!("Failed serializing slot config: {e}"))?;
        let now_str = Utc::now().to_rfc3339();
        // New custom slots ALWAYS start paused=1 (fail-closed)
        sqlx::query(
            r#"
            INSERT INTO martin_slots (
                slot_id, symbol, config_json, paused, state, cycle_id,
                created_at, updated_at
            ) VALUES (?1, ?2, ?3, 1, 'IDLE', 0, ?4, ?4)
            "#,
        )
        .bind(&cfg.slot_id)
        .bind(&cfg.symbol)
        .bind(&cfg_json)
        .bind(&now_str)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("Failed inserting martin_slot: {e}"))?;

        let mut svc_inner = MartinStrategyService::with_slot_config(
            self.pool.clone(),
            self.config.clone(),
            self.binance.clone(),
            self.notifier.clone(),
            cfg.clone(),
        )
        .with_user_stream(self.user_stream.clone());
        if let Some(ref tx) = self.state_delta_tx {
            svc_inner = svc_inner.with_state_delta_tx(tx.clone());
        }
        let svc = Arc::new(svc_inner);
        svc.pause().await;

        let child = self
            .root_cancel
            .read()
            .await
            .as_ref()
            .map(CancellationToken::child_token)
            .unwrap_or_default();
        let handle = if self.root_cancel.read().await.is_some() {
            Some(svc.spawn_background(child.clone()))
        } else {
            None
        };
        self.custom_slots.write().await.insert(
            cfg.slot_id.clone(),
            SlotEntry {
                service: Arc::clone(&svc),
                cancel: child,
                handle,
            },
        );

        let snap = svc.snapshot().await;
        Ok(MartinSlotSummary {
            slot_id: snap.slot_id,
            symbol: snap.symbol,
            paused: snap.paused,
            state: snap.state,
            state_label: snap.state_label,
            has_position: snap.position.has_position,
            unrealized_pnl: snap.position.unrealized_pnl,
            cycle_id: snap.cycle_id,
            config: snap.config,
        })
    }

    pub async fn update_slot_config(
        &self,
        slot_id: &str,
        mut cfg: MartinSlotConfig,
    ) -> Result<MartinSlotSummary, String> {
        let target = self
            .get_slot(Some(slot_id))
            .await
            .ok_or_else(|| format!("Martin slot '{slot_id}' not found"))?;
        let canonical_id = target.slot_id();
        cfg.slot_id = canonical_id.clone();
        cfg.symbol = target.symbol();
        cfg.validate()?;

        let cfg_json =
            serde_json::to_string(&cfg).map_err(|e| format!("Failed serializing slot config: {e}"))?;
        let now_str = Utc::now().to_rfc3339();
        if canonical_id == "default" {
            let snap = target.snapshot().await;
            sqlx::query(
                r#"
                INSERT INTO martin_slots (
                    slot_id, symbol, config_json, paused, state, cycle_id,
                    created_at, updated_at
                ) VALUES ('default', ?1, ?2, ?3, ?4, ?5, ?6, ?6)
                ON CONFLICT(slot_id) DO UPDATE SET
                    config_json = excluded.config_json,
                    updated_at = excluded.updated_at
                "#,
            )
            .bind(&cfg.symbol)
            .bind(&cfg_json)
            .bind(snap.paused)
            .bind(&snap.state)
            .bind(snap.cycle_id as i64)
            .bind(&now_str)
            .execute(&self.pool)
            .await
            .map_err(|e| format!("Failed saving default slot config: {e}"))?;
        } else {
            sqlx::query(
                "UPDATE martin_slots SET config_json = ?1, updated_at = ?2 WHERE slot_id = ?3",
            )
            .bind(&cfg_json)
            .bind(&now_str)
            .bind(&canonical_id)
            .execute(&self.pool)
            .await
            .map_err(|e| format!("Failed updating slot config: {e}"))?;
        }

        target.update_slot_config(cfg)?;
        let snap = target.snapshot().await;
        Ok(MartinSlotSummary {
            slot_id: snap.slot_id,
            symbol: snap.symbol,
            paused: snap.paused,
            state: snap.state,
            state_label: snap.state_label,
            has_position: snap.position.has_position,
            unrealized_pnl: snap.position.unrealized_pnl,
            cycle_id: snap.cycle_id,
            config: snap.config,
        })
    }

    pub async fn delete_slot(&self, slot_id: &str) -> Result<(), String> {
        let trimmed = slot_id.trim();
        if trimmed.eq_ignore_ascii_case("default") {
            return Err("Cannot delete the default Martin slot".to_string());
        }
        let target = {
            let guard = self.custom_slots.read().await;
            guard.get(trimmed).map(|e| Arc::clone(&e.service))
        }
        .ok_or_else(|| format!("Martin slot '{trimmed}' not found"))?;

        let snap = target.snapshot().await;
        if snap.position.has_position {
            return Err("Cannot delete slot with an open position; close it first".to_string());
        }

        if let Some(entry) = self.custom_slots.write().await.remove(trimmed) {
            entry.cancel.cancel();
        }
        let _ = sqlx::query("DELETE FROM martin_slots WHERE slot_id = ?1")
            .bind(trimmed)
            .execute(&self.pool)
            .await;
        Ok(())
    }

    pub async fn graceful_shutdown_with_timeout(&self, drain_timeout: std::time::Duration) -> usize {
        if let Some(root) = self.root_cancel.write().await.take() {
            root.cancel();
        }
        let entries: Vec<SlotEntry> = self
            .custom_slots
            .write()
            .await
            .drain()
            .map(|(_, v)| v)
            .collect();

        let mut join_handles = Vec::new();
        let mut abort_handles = Vec::new();
        if let Some(dh) = self.default_handle.lock().await.take() {
            abort_handles.push(("default".to_string(), dh.abort_handle()));
            join_handles.push(dh);
        }
        let mut services = Vec::with_capacity(entries.len());
        for entry in entries {
            entry.cancel.cancel();
            let slot_id = entry.service.slot_id().to_string();
            if let Some(h) = entry.handle {
                abort_handles.push((slot_id, h.abort_handle()));
                join_handles.push(h);
            }
            services.push(entry.service);
        }

        let mut timed_out_count = 0usize;
        if !join_handles.is_empty()
            && tokio::time::timeout(drain_timeout, futures::future::join_all(join_handles))
                .await
                .is_err()
        {
            for (slot_id, ah) in abort_handles {
                if !ah.is_finished() {
                    tracing::warn!(slot_id, "Martin slot loop timed out during shutdown; aborting");
                    ah.abort();
                    timed_out_count += 1;
                }
            }
        }

        // Only inspect/cancel open orders after background loops have stopped ticking.
        self.default_slot.graceful_shutdown().await;
        for service in services {
            service.graceful_shutdown().await;
        }
        timed_out_count
    }

    pub async fn graceful_shutdown(&self) {
        let _ = self
            .graceful_shutdown_with_timeout(std::time::Duration::from_secs(10))
            .await;
    }
}

impl StrategyPositionProvider for MartinSlotManager {
    fn strategy_id(&self) -> &'static str {
        "martin"
    }

    fn active_positions(&self) -> BoxFuture<'_, Vec<ActiveStrategyPosition>> {
        Box::pin(async move {
            let mut out = self.default_slot.active_positions().await;
            let services: Vec<Arc<MartinStrategyService>> = self
                .custom_slots
                .read()
                .await
                .values()
                .map(|e| Arc::clone(&e.service))
                .collect();
            for svc in services {
                out.extend(svc.active_positions().await);
            }
            out
        })
    }
}
