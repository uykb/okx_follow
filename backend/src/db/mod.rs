use std::{path::Path, str::FromStr, time::Duration};

pub mod migrations;

use chrono::{DateTime, NaiveDateTime, Utc};
use rust_decimal::Decimal;
use serde_json::Value;
use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteRow, SqliteSynchronous},
    Row, SqlitePool,
};

use crate::models::{
    CopyTradeOrder, CopyTradePendingOrder, CopyTradePosition, MonitoredTrader,
    PositionEvent, TraderPosition,
};

pub async fn create_pool(database_url: &str) -> Result<SqlitePool, sqlx::Error> {
    let path_str = normalize_sqlite_path(database_url);

    let options = if path_str == ":memory:" {
        SqliteConnectOptions::new()
            .filename(":memory:")
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_millis(15000))
            .foreign_keys(true)
            .pragma("wal_autocheckpoint", "200")
            .pragma("journal_size_limit", "2097152")
            .pragma("temp_store", "MEMORY")
            .pragma("cache_size", "-16000")
    } else {
        let p = Path::new(&path_str);
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        SqliteConnectOptions::new()
            .filename(p)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_millis(15000))
            .foreign_keys(true)
            .pragma("wal_autocheckpoint", "200")
            .pragma("journal_size_limit", "2097152")
            .pragma("temp_store", "MEMORY")
            .pragma("cache_size", "-16000")
    };

    let pool = SqlitePoolOptions::new()
        .max_connections(8)
        .connect_with(options)
        .await?;

    init_schema(&pool).await?;
    Ok(pool)
}

pub fn normalize_sqlite_path(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed == ":memory:" || trimmed.ends_with(":memory:") {
        return ":memory:".to_string();
    }
    let stripped = trimmed
        .strip_prefix("sqlite:///")
        .or_else(|| trimmed.strip_prefix("sqlite://"))
        .unwrap_or(trimmed);

    // Strip query string if present
    let path_part = stripped.split('?').next().unwrap_or("./data/app.db");

    // If caller wrote 3 slashes with an absolute-looking Unix prefix (e.g. sqlite:///opt/... or sqlite:///app/...)
    // where /<parent> exists on disk, treat it as an absolute path.
    #[cfg(unix)]
    if !path_part.starts_with('/') && !path_part.starts_with('.') {
        let candidate = format!("/{path_part}");
        if Path::new(&candidate).exists()
            || Path::new(&candidate)
                .parent()
                .map(|p| p.exists())
                .unwrap_or(false)
        {
            return candidate;
        }
    }

    path_part.to_string()
}

pub async fn init_schema(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS monitored_traders (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id VARCHAR(64) NOT NULL DEFAULT 'default',
            exchange VARCHAR(32) NOT NULL DEFAULT 'okx',
            unique_code VARCHAR(64) NOT NULL,
            nick_name VARCHAR(128) NOT NULL DEFAULT '',
            is_active BOOLEAN NOT NULL DEFAULT 1,
            poll_interval INTEGER NOT NULL DEFAULT 3,
            last_polled_at DATETIME NULL,
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            is_deleted BOOLEAN NOT NULL DEFAULT 0
        )
        "#,
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r#"
        CREATE UNIQUE INDEX IF NOT EXISTS uq_trader_exchange_code_active
        ON monitored_traders (exchange, unique_code, user_id)
        WHERE is_deleted = 0
        "#,
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_trader_active ON monitored_traders (is_active, exchange)",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS trader_positions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id VARCHAR(64) NOT NULL DEFAULT 'default',
            trader_id INTEGER NOT NULL REFERENCES monitored_traders(id) ON DELETE CASCADE,
            sub_pos_id VARCHAR(64) NOT NULL,
            inst_id VARCHAR(32) NOT NULL,
            pos_side VARCHAR(16) NOT NULL,
            open_avg_px NUMERIC(24, 8) NOT NULL,
            open_time BIGINT NOT NULL,
            sub_pos_status VARCHAR(16) NOT NULL DEFAULT 'open',
            margin_mode VARCHAR(16) NOT NULL DEFAULT 'cross',
            leverage NUMERIC(8, 2) NOT NULL DEFAULT '1.0',
            raw_data TEXT NOT NULL DEFAULT '{}',
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            is_deleted BOOLEAN NOT NULL DEFAULT 0,
            CONSTRAINT uq_position_trader_subpos UNIQUE (trader_id, sub_pos_id)
        )
        "#,
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_pos_active_match ON trader_positions (trader_id, sub_pos_status)",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_trader_positions_active ON trader_positions (trader_id, is_deleted, sub_pos_status)",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS position_events (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id VARCHAR(64) NOT NULL DEFAULT 'default',
            dedup_id VARCHAR(128) NOT NULL UNIQUE,
            trader_id INTEGER NOT NULL REFERENCES monitored_traders(id) ON DELETE CASCADE,
            sub_pos_id VARCHAR(64) NOT NULL,
            event_type VARCHAR(32) NOT NULL,
            inst_id VARCHAR(32) NOT NULL,
            pos_side VARCHAR(16) NOT NULL,
            trigger_price NUMERIC(24, 8) NOT NULL,
            pos_size NUMERIC(24, 8) NULL,
            raw_data TEXT NULL,
            notify_status VARCHAR(16) NOT NULL DEFAULT 'PENDING',
            notify_error TEXT NULL,
            sent_at DATETIME NULL,
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            is_deleted BOOLEAN NOT NULL DEFAULT 0
        )
        "#,
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_event_notify_status ON position_events (notify_status, created_at)",
    )
    .execute(pool)
    .await?;

    // Upgrade legacy position_events tables if missing pos_size, raw_data, or current_price
    ensure_column_exists(pool, "position_events", "pos_size", "NUMERIC(24, 8) NULL").await?;
    ensure_column_exists(pool, "position_events", "raw_data", "TEXT NULL").await?;
    ensure_column_exists(pool, "position_events", "current_price", "NUMERIC(24, 8) NULL").await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS copy_trade_positions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id VARCHAR(64) NOT NULL DEFAULT 'default',
            trader_id INTEGER NOT NULL REFERENCES monitored_traders(id) ON DELETE CASCADE,
            sub_pos_id VARCHAR(64) NOT NULL,
            inst_id VARCHAR(32) NOT NULL,
            binance_symbol VARCHAR(32) NOT NULL,
            side VARCHAR(16) NOT NULL,
            binance_qty NUMERIC(24, 8) NOT NULL,
            open_price NUMERIC(24, 8) NOT NULL,
            close_price NUMERIC(24, 8) NULL,
            leverage INTEGER NOT NULL DEFAULT 20,
            notional_usd NUMERIC(24, 8) NOT NULL DEFAULT '0',
            status VARCHAR(16) NOT NULL DEFAULT 'open',
            realized_pnl NUMERIC(24, 8) NULL,
            closed_at DATETIME NULL,
            pending_qty NUMERIC(24, 8) NULL,
            pending_price NUMERIC(24, 8) NULL,
            pending_order_id VARCHAR(64) NULL,
            pending_status VARCHAR(24) NULL,
            pending_expire_at DATETIME NULL,
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            is_deleted BOOLEAN NOT NULL DEFAULT 0
        )
        "#,
    )
    .execute(pool)
    .await?;

    ensure_column_exists(pool, "copy_trade_positions", "pending_qty", "NUMERIC(24, 8) NULL").await?;
    ensure_column_exists(pool, "copy_trade_positions", "pending_price", "NUMERIC(24, 8) NULL").await?;
    ensure_column_exists(pool, "copy_trade_positions", "pending_order_id", "VARCHAR(64) NULL").await?;
    ensure_column_exists(pool, "copy_trade_positions", "pending_status", "VARCHAR(24) NULL").await?;
    ensure_column_exists(pool, "copy_trade_positions", "pending_expire_at", "DATETIME NULL").await?;
    ensure_column_exists(pool, "copy_trade_positions", "is_reversed", "BOOLEAN NOT NULL DEFAULT 0").await?;
    ensure_column_exists(pool, "copy_trade_positions", "tp_pct", "NUMERIC(10, 4) NULL").await?;
    ensure_column_exists(pool, "copy_trade_positions", "sl_pct", "NUMERIC(10, 4) NULL").await?;
    ensure_column_exists(pool, "copy_trade_positions", "tp_price", "NUMERIC(24, 8) NULL").await?;
    ensure_column_exists(pool, "copy_trade_positions", "sl_price", "NUMERIC(24, 8) NULL").await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS ix_copy_trade_trader_subpos ON copy_trade_positions (trader_id, sub_pos_id, status)",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS copy_trade_orders (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id VARCHAR(64) NOT NULL DEFAULT 'default',
            trader_id INTEGER NOT NULL REFERENCES monitored_traders(id) ON DELETE CASCADE,
            sub_pos_id VARCHAR(64) NOT NULL,
            action VARCHAR(16) NOT NULL,
            binance_symbol VARCHAR(32) NOT NULL,
            binance_order_id VARCHAR(64) NULL,
            client_order_id VARCHAR(64) NULL,
            side VARCHAR(16) NOT NULL,
            quantity NUMERIC(24, 8) NOT NULL,
            price NUMERIC(24, 8) NULL,
            notional_usd NUMERIC(24, 8) NULL,
            status VARCHAR(16) NOT NULL DEFAULT 'FILLED',
            error_message TEXT NULL,
            raw_response TEXT NOT NULL DEFAULT '{}',
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            is_deleted BOOLEAN NOT NULL DEFAULT 0
        )
        "#,
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS copy_trade_pending_orders (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id VARCHAR(64) NOT NULL DEFAULT 'default',
            trader_id INTEGER NOT NULL REFERENCES monitored_traders(id) ON DELETE CASCADE,
            sub_pos_id VARCHAR(64) NOT NULL,
            inst_id VARCHAR(32) NOT NULL,
            binance_symbol VARCHAR(32) NOT NULL,
            side VARCHAR(16) NOT NULL,
            pos_side VARCHAR(16) NOT NULL,
            trigger_price NUMERIC(24, 8) NOT NULL,
            limit_price NUMERIC(24, 8) NOT NULL,
            total_target_qty NUMERIC(24, 8) NOT NULL,
            filled_market_qty NUMERIC(24, 8) NOT NULL,
            pending_qty NUMERIC(24, 8) NOT NULL,
            filled_limit_qty NUMERIC(24, 8) NOT NULL DEFAULT '0',
            limit_avg_price NUMERIC(24, 8) NULL,
            binance_order_id VARCHAR(64) NULL,
            client_order_id VARCHAR(64) NULL,
            time_in_force VARCHAR(16) NOT NULL DEFAULT 'GTC',
            status VARCHAR(24) NOT NULL DEFAULT 'PENDING',
            error_message TEXT NULL,
            expire_at DATETIME NOT NULL,
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            is_deleted BOOLEAN NOT NULL DEFAULT 0
        )
        "#,
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS ix_pending_status_expire ON copy_trade_pending_orders (status, expire_at)",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS ix_pending_trader_subpos ON copy_trade_pending_orders (trader_id, sub_pos_id, status)",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS system_meta (
            key VARCHAR(64) PRIMARY KEY,
            value TEXT NOT NULL,
            updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        )
        "#,
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS auth_sessions (
            token_hash VARCHAR(64) PRIMARY KEY,
            username VARCHAR(64) NOT NULL,
            role VARCHAR(16) NOT NULL,
            ip_addr VARCHAR(64) NULL,
            expires_at DATETIME NOT NULL,
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        )
        "#,
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS ix_auth_sessions_expires ON auth_sessions (expires_at)",
    )
    .execute(pool)
    .await?;

    ensure_column_exists(pool, "auth_sessions", "device_name", "VARCHAR(128) NULL").await?;
    ensure_column_exists(pool, "auth_sessions", "device_id", "VARCHAR(128) NULL").await?;
    ensure_column_exists(pool, "auth_sessions", "platform", "VARCHAR(32) NULL").await?;
    ensure_column_exists(pool, "auth_sessions", "app_version", "VARCHAR(32) NULL").await?;
    ensure_column_exists(pool, "auth_sessions", "last_seen_at", "DATETIME NULL").await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS audit_logs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            actor VARCHAR(64) NOT NULL,
            role VARCHAR(16) NOT NULL,
            ip_addr VARCHAR(64) NULL,
            action VARCHAR(64) NOT NULL,
            target_type VARCHAR(32) NOT NULL,
            target_id VARCHAR(64) NULL,
            before_json TEXT NULL,
            after_json TEXT NULL,
            result VARCHAR(16) NOT NULL DEFAULT 'SUCCESS',
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        )
        "#,
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS ix_audit_logs_created ON audit_logs (created_at DESC)",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS runtime_configs (
            key VARCHAR(64) PRIMARY KEY,
            value_json TEXT NOT NULL,
            is_secret BOOLEAN NOT NULL DEFAULT 0,
            version INTEGER NOT NULL DEFAULT 1,
            updated_by VARCHAR(64) NOT NULL DEFAULT 'system',
            updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        )
        "#,
    )
    .execute(pool)
    .await?;

    let _ = sqlx::query("DROP TABLE IF EXISTS signal_tape")
        .execute(pool)
        .await;

    ensure_column_exists(pool, "copy_trade_orders", "executed_qty", "NUMERIC(24, 8) NULL").await?;
    ensure_column_exists(pool, "copy_trade_orders", "slippage_bps", "NUMERIC(12, 2) NULL").await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS risk_limits (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            manual_paused BOOLEAN NOT NULL DEFAULT 0,
            circuit_broken BOOLEAN NOT NULL DEFAULT 0,
            circuit_reason TEXT NULL,
            circuit_broken_at DATETIME NULL,
            max_consecutive_failures INTEGER NOT NULL DEFAULT 5,
            consecutive_failures INTEGER NOT NULL DEFAULT 0,
            updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        )
        "#,
    )
    .execute(pool)
    .await?;

    sqlx::query("INSERT OR IGNORE INTO risk_limits (id) VALUES (1)")
        .execute(pool)
        .await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS outbox_jobs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            job_key VARCHAR(128) NOT NULL UNIQUE,
            job_type VARCHAR(32) NOT NULL,
            payload TEXT NOT NULL,
            status VARCHAR(16) NOT NULL DEFAULT 'PENDING',
            attempts INTEGER NOT NULL DEFAULT 0,
            max_attempts INTEGER NOT NULL DEFAULT 6,
            next_run_at DATETIME NOT NULL,
            last_error TEXT NULL,
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        )
        "#,
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS ix_outbox_due ON outbox_jobs (status, next_run_at)",
    )
    .execute(pool)
    .await?;

    ensure_column_exists(pool, "monitored_traders", "consecutive_errors", "INTEGER NOT NULL DEFAULT 0").await?;
    ensure_column_exists(pool, "monitored_traders", "last_error", "TEXT NULL").await?;
    ensure_column_exists(pool, "monitored_traders", "slot_no", "INTEGER NULL").await?;

    // Clear stale display slot numbers on soft-deleted rows and backfill active rows cleanly.
    let _ = sqlx::query(
        "UPDATE monitored_traders SET slot_no = NULL WHERE is_deleted = 1 AND slot_no IS NOT NULL",
    )
    .execute(pool)
    .await;
    let missing_ids: Vec<(i64,)> = sqlx::query_as(
        "SELECT id FROM monitored_traders WHERE is_deleted = 0 AND slot_no IS NULL ORDER BY id ASC",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    if !missing_ids.is_empty() {
        let mut used: std::collections::HashSet<i64> = sqlx::query_scalar::<_, i64>(
            "SELECT slot_no FROM monitored_traders WHERE is_deleted = 0 AND slot_no IS NOT NULL",
        )
        .fetch_all(pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .collect();
        let mut next = 1i64;
        for (tid,) in missing_ids {
            while used.contains(&next) {
                next += 1;
            }
            let _ = sqlx::query("UPDATE monitored_traders SET slot_no = ?1 WHERE id = ?2")
                .bind(next)
                .bind(tid)
                .execute(pool)
                .await;
            used.insert(next);
            next += 1;
        }
    }

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS copy_rules (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            sizing_mode VARCHAR(32) NOT NULL DEFAULT 'min_notional_mult',
            sizing_value NUMERIC(24, 8) NOT NULL DEFAULT '0',
            direction_filter VARCHAR(16) NOT NULL DEFAULT 'BOTH',
            symbol_whitelist TEXT NOT NULL DEFAULT '[]',
            symbol_blacklist TEXT NOT NULL DEFAULT '[]',
            updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        )
        "#,
    )
    .execute(pool)
    .await?;

    sqlx::query("INSERT OR IGNORE INTO copy_rules (id) VALUES (1)")
        .execute(pool)
        .await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS martin_state (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            paused BOOLEAN NOT NULL DEFAULT 0,
            state VARCHAR(32) NOT NULL DEFAULT 'IDLE',
            cycle_id INTEGER NOT NULL DEFAULT 0,
            initial_entry_price NUMERIC(24, 8) NOT NULL DEFAULT '0',
            current_tp_order_id VARCHAR(64) NULL,
            last_tp_qty NUMERIC(24, 8) NOT NULL DEFAULT '0',
            last_tp_price NUMERIC(24, 8) NOT NULL DEFAULT '0',
            grid_placed BOOLEAN NOT NULL DEFAULT 0,
            grid_filled_count INTEGER NOT NULL DEFAULT 0,
            last_tp_fill_at DATETIME NULL,
            updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        )
        "#,
    )
    .execute(pool)
    .await?;

    sqlx::query("INSERT OR IGNORE INTO martin_state (id) VALUES (1)")
        .execute(pool)
        .await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS martin_fills (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            cycle_id INTEGER NOT NULL DEFAULT 0,
            side VARCHAR(16) NOT NULL,
            fill_type VARCHAR(16) NOT NULL,
            price NUMERIC(24, 8) NOT NULL,
            quantity NUMERIC(24, 8) NOT NULL,
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        )
        "#,
    )
    .execute(pool)
    .await?;

    ensure_column_exists(pool, "martin_fills", "order_id", "VARCHAR(64) NULL").await?;
    if !table_has_column(pool, "martin_fills", "user_id").await? {
        sqlx::query(
            "CREATE UNIQUE INDEX IF NOT EXISTS ux_martin_fills_order_id ON martin_fills (order_id) WHERE order_id IS NOT NULL",
        )
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS martin_alerts (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            level VARCHAR(16) NOT NULL DEFAULT 'INFO',
            message TEXT NOT NULL,
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        )
        "#,
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS app_notifications (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            category VARCHAR(32) NOT NULL DEFAULT 'system',
            severity VARCHAR(16) NOT NULL DEFAULT 'info',
            title TEXT NOT NULL,
            body TEXT NOT NULL,
            route VARCHAR(64) NOT NULL DEFAULT '/alerts',
            read_at DATETIME NULL,
            acked_at DATETIME NULL,
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        )
        "#,
    )
    .execute(pool)
    .await?;

    ensure_column_exists(
        pool,
        "app_notifications",
        "route",
        "VARCHAR(64) NOT NULL DEFAULT '/alerts'",
    )
    .await?;
    ensure_column_exists(pool, "app_notifications", "read_at", "DATETIME NULL").await?;
    ensure_column_exists(pool, "app_notifications", "acked_at", "DATETIME NULL").await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_copy_trade_orders_client_oid ON copy_trade_orders (client_order_id)",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_copy_trade_orders_active_status ON copy_trade_orders (is_deleted, status)",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_copy_trade_positions_open ON copy_trade_positions (status, is_deleted)",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_app_notifications_unread ON app_notifications (read_at)",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS martin_slots (
            slot_id VARCHAR(64) PRIMARY KEY,
            symbol VARCHAR(32) NOT NULL UNIQUE,
            config_json TEXT NOT NULL,
            paused BOOLEAN NOT NULL DEFAULT 1,
            state VARCHAR(32) NOT NULL DEFAULT 'IDLE',
            cycle_id INTEGER NOT NULL DEFAULT 0,
            initial_entry_price NUMERIC(24, 8) NOT NULL DEFAULT '0',
            current_tp_order_id VARCHAR(64) NULL,
            last_tp_qty NUMERIC(24, 8) NOT NULL DEFAULT '0',
            last_tp_price NUMERIC(24, 8) NOT NULL DEFAULT '0',
            grid_placed BOOLEAN NOT NULL DEFAULT 0,
            grid_filled_count INTEGER NOT NULL DEFAULT 0,
            last_tp_fill_at DATETIME NULL,
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        )
        "#,
    )
    .execute(pool)
    .await?;

    ensure_column_exists(pool, "martin_fills", "slot_id", "VARCHAR(64) NOT NULL DEFAULT 'default'").await?;
    ensure_column_exists(pool, "martin_alerts", "slot_id", "VARCHAR(64) NOT NULL DEFAULT 'default'").await?;
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_martin_fills_slot ON martin_fills (slot_id, id DESC)",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_martin_alerts_slot ON martin_alerts (slot_id, id DESC)",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS trader_copy_rules (
            trader_id INTEGER PRIMARY KEY REFERENCES monitored_traders(id) ON DELETE CASCADE,
            enabled BOOLEAN NOT NULL DEFAULT 1,
            notional_multiplier NUMERIC(12, 4) NULL,
            direction_filter VARCHAR(16) NULL,
            reverse_copy BOOLEAN NOT NULL DEFAULT 0,
            take_profit_pct NUMERIC(10, 4) NULL,
            stop_loss_pct NUMERIC(10, 4) NULL,
            symbol_whitelist TEXT NOT NULL DEFAULT '[]',
            symbol_blacklist TEXT NOT NULL DEFAULT '[]',
            updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        )
        "#,
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS price_alerts (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            symbol TEXT NOT NULL,
            condition TEXT NOT NULL CHECK (condition IN ('ABOVE', 'BELOW')),
            target_price TEXT NOT NULL,
            note TEXT NOT NULL DEFAULT '',
            triggered INTEGER NOT NULL DEFAULT 0,
            triggered_at TEXT,
            created_at TEXT NOT NULL
        )
        "#,
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_price_alerts_active ON price_alerts (triggered, symbol)",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS binance_shadow_ledger (
            portfolio_id VARCHAR(64) PRIMARY KEY,
            position_show BOOLEAN NOT NULL DEFAULT 1,
            initialized BOOLEAN NOT NULL DEFAULT 0,
            last_order_time INTEGER NOT NULL DEFAULT 0,
            seen_fingerprints_json TEXT NOT NULL DEFAULT '[]',
            positions_json TEXT NOT NULL DEFAULT '{}',
            drift_flag BOOLEAN NOT NULL DEFAULT 0,
            drift_reason TEXT NULL,
            updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        )
        "#,
    )
    .execute(pool)
    .await?;

    migrations::ensure_baseline_and_migrate(pool).await?;

    prune_historical_tables(pool).await;

    Ok(())
}

/// Keep at most `keep_limit` most recent active rows per `trader_id` in `position_events` and purge soft-deleted rows.
pub async fn prune_position_events(pool: &SqlitePool, keep_limit: i64) {
    let limit = keep_limit.max(1);
    let _ = sqlx::query(
        r#"
        DELETE FROM position_events
        WHERE is_deleted = 1
           OR id IN (
               SELECT id FROM (
                   SELECT id, ROW_NUMBER() OVER (PARTITION BY trader_id ORDER BY id DESC) AS rn
                   FROM position_events
                   WHERE is_deleted = 0
               ) WHERE rn > ?1
           )
        "#,
    )
    .bind(limit)
    .execute(pool)
    .await;
}

/// Cap historical/closed records per user/trader across SQLite tables and truncate WAL to bound disk & memory usage.
pub async fn prune_historical_tables(pool: &SqlitePool) {
    prune_position_events(pool, 20).await;

    let _ = sqlx::query(
        r#"
        DELETE FROM copy_trade_orders
        WHERE is_deleted = 1
           OR id IN (
               SELECT id FROM (
                   SELECT id, ROW_NUMBER() OVER (PARTITION BY user_id ORDER BY id DESC) AS rn
                   FROM copy_trade_orders
                   WHERE is_deleted = 0
               ) WHERE rn > 200
           )
        "#,
    )
    .execute(pool)
    .await;

    let _ = sqlx::query(
        r#"
        DELETE FROM copy_trade_pending_orders
        WHERE is_deleted = 1
           OR (
               status NOT IN ('PENDING', 'PARTIAL')
               AND id IN (
                   SELECT id FROM (
                       SELECT id, ROW_NUMBER() OVER (PARTITION BY user_id ORDER BY id DESC) AS rn
                       FROM copy_trade_pending_orders
                       WHERE is_deleted = 0 AND status NOT IN ('PENDING', 'PARTIAL')
                   ) WHERE rn > 50
               )
           )
        "#,
    )
    .execute(pool)
    .await;

    let _ = sqlx::query(
        r#"
        DELETE FROM trader_positions
        WHERE is_deleted = 1
           OR (
               sub_pos_status != 'open'
               AND id IN (
                   SELECT id FROM (
                       SELECT id, ROW_NUMBER() OVER (PARTITION BY trader_id ORDER BY id DESC) AS rn
                       FROM trader_positions
                       WHERE is_deleted = 0 AND sub_pos_status != 'open'
                   ) WHERE rn > 50
               )
           )
        "#,
    )
    .execute(pool)
    .await;

    let _ = sqlx::query(
        r#"
        DELETE FROM copy_trade_positions
        WHERE is_deleted = 1
           OR (
               status != 'open'
               AND id IN (
                   SELECT id FROM (
                       SELECT id, ROW_NUMBER() OVER (PARTITION BY user_id ORDER BY id DESC) AS rn
                       FROM copy_trade_positions
                       WHERE is_deleted = 0 AND status != 'open'
                   ) WHERE rn > 100
               )
           )
        "#,
    )
    .execute(pool)
    .await;

    let now_str = Utc::now().to_rfc3339();
    let _ = sqlx::query("DELETE FROM auth_sessions WHERE expires_at <= ?1")
        .bind(&now_str)
        .execute(pool)
        .await;

    let stale_code_cutoff = (Utc::now() - chrono::Duration::days(7)).to_rfc3339();
    let _ = sqlx::query(
        "DELETE FROM enrollment_codes WHERE expires_at <= ?1 OR (consumed_at IS NOT NULL AND consumed_at <= ?1)",
    )
    .bind(&stale_code_cutoff)
    .execute(pool)
    .await;

    let _ = sqlx::query(
        r#"
        DELETE FROM audit_logs
        WHERE id NOT IN (
            SELECT id FROM audit_logs
            ORDER BY id DESC
            LIMIT 1000
        )
        "#,
    )
    .execute(pool)
    .await;

    let _ = sqlx::query(
        r#"
        DELETE FROM outbox_jobs
        WHERE status = 'DONE'
          AND id IN (
              SELECT id FROM (
                  SELECT id, ROW_NUMBER() OVER (PARTITION BY user_id ORDER BY id DESC) AS rn
                  FROM outbox_jobs
                  WHERE status = 'DONE'
              ) WHERE rn > 200
          )
        "#,
    )
    .execute(pool)
    .await;

    let _ = sqlx::query(
        r#"
        DELETE FROM martin_fills
        WHERE id IN (
            SELECT id FROM (
                SELECT id, ROW_NUMBER() OVER (PARTITION BY user_id ORDER BY id DESC) AS rn
                FROM martin_fills
            ) WHERE rn > 100
        )
        "#,
    )
    .execute(pool)
    .await;

    let _ = sqlx::query(
        r#"
        DELETE FROM martin_alerts
        WHERE id IN (
            SELECT id FROM (
                SELECT id, ROW_NUMBER() OVER (PARTITION BY user_id ORDER BY id DESC) AS rn
                FROM martin_alerts
            ) WHERE rn > 100
        )
        "#,
    )
    .execute(pool)
    .await;

    let _ = sqlx::query(
        r#"
        DELETE FROM app_notifications
        WHERE id IN (
            SELECT id FROM (
                SELECT id, ROW_NUMBER() OVER (PARTITION BY user_id ORDER BY id DESC) AS rn
                FROM app_notifications
            ) WHERE rn > 300
        )
        "#,
    )
    .execute(pool)
    .await;

    let _ = sqlx::query("PRAGMA wal_checkpoint(PASSIVE)").execute(pool).await;
}

/// Force all users' copy-trading, Martin state, and Martin slots into paused state (fail-closed safety guard).
pub async fn force_fail_closed_pause(pool: &SqlitePool, reason: &str) {
    let now_str = Utc::now().to_rfc3339();
    let _ = sqlx::query("INSERT OR IGNORE INTO risk_limits (id) VALUES (1)")
        .execute(pool)
        .await;
    let _ = sqlx::query("UPDATE risk_limits SET manual_paused = 1, updated_at = ?1")
        .bind(&now_str)
        .execute(pool)
        .await;
    let _ = sqlx::query("INSERT OR IGNORE INTO martin_state (id) VALUES (1)")
        .execute(pool)
        .await;
    let _ = sqlx::query("UPDATE martin_state SET paused = 1, updated_at = ?1")
        .bind(&now_str)
        .execute(pool)
        .await;
    let _ = sqlx::query("UPDATE martin_slots SET paused = 1, updated_at = ?1")
        .bind(&now_str)
        .execute(pool)
        .await;
    tracing::error!(reason = %reason, "Fail-closed guard engaged: all risk_limits, martin_state, and martin_slots paused");
}

async fn table_has_column(
    pool: &SqlitePool,
    table: &str,
    col: &str,
) -> Result<bool, sqlx::Error> {
    let pragma = format!("PRAGMA table_info({table})");
    let rows = sqlx::query(&pragma).fetch_all(pool).await?;
    Ok(rows.iter().any(|r| {
        r.try_get::<String, _>("name")
            .map(|n| n.eq_ignore_ascii_case(col))
            .unwrap_or(false)
    }))
}

async fn ensure_column_exists(
    pool: &SqlitePool,
    table: &str,
    col: &str,
    col_def: &str,
) -> Result<(), sqlx::Error> {
    if !table_has_column(pool, table, col).await? {
        let alter = format!("ALTER TABLE {table} ADD COLUMN {col} {col_def}");
        sqlx::query(&alter).execute(pool).await?;
    }
    Ok(())
}

pub fn get_decimal(row: &SqliteRow, col: &str) -> Decimal {
    get_opt_decimal(row, col).unwrap_or(Decimal::ZERO)
}

pub fn get_opt_decimal(row: &SqliteRow, col: &str) -> Option<Decimal> {
    if let Ok(opt) = row.try_get::<Option<String>, _>(col) {
        let s = opt?;
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            if let Ok(d) = Decimal::from_str(trimmed) {
                return Some(d);
            }
        }
    }
    if let Ok(opt) = row.try_get::<Option<f64>, _>(col) {
        return opt.and_then(|f| Decimal::from_str(&f.to_string()).ok());
    }
    if let Ok(opt) = row.try_get::<Option<i64>, _>(col) {
        return opt.map(Decimal::from);
    }
    None
}

pub fn get_json(row: &SqliteRow, col: &str) -> Value {
    get_opt_json(row, col).unwrap_or_else(|| Value::Object(Default::default()))
}

pub fn get_opt_json(row: &SqliteRow, col: &str) -> Option<Value> {
    row.try_get::<Option<String>, _>(col)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
}

pub fn parse_utc_datetime(raw: &str) -> Option<DateTime<Utc>> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&Utc));
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
    ] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(s, fmt) {
            return Some(DateTime::<Utc>::from_naive_utc_and_offset(ndt, Utc));
        }
    }
    None
}

pub fn get_datetime(row: &SqliteRow, col: &str) -> DateTime<Utc> {
    get_opt_datetime(row, col).unwrap_or_else(Utc::now)
}

pub fn get_opt_datetime(row: &SqliteRow, col: &str) -> Option<DateTime<Utc>> {
    if let Ok(opt) = row.try_get::<Option<DateTime<Utc>>, _>(col) {
        if opt.is_some() {
            return opt;
        }
    }
    if let Ok(Some(s)) = row.try_get::<Option<String>, _>(col) {
        return parse_utc_datetime(&s);
    }
    None
}

pub fn row_to_trader(row: &SqliteRow) -> MonitoredTrader {
    MonitoredTrader {
        id: row.get("id"),
        slot_no: row.try_get("slot_no").ok().flatten(),
        user_id: row.try_get("user_id").unwrap_or_else(|_| "default".to_string()),
        exchange: row.get("exchange"),
        unique_code: row.get("unique_code"),
        nick_name: row.get("nick_name"),
        is_active: row.get("is_active"),
        poll_interval: row.get("poll_interval"),
        last_polled_at: get_opt_datetime(row, "last_polled_at"),
        created_at: get_datetime(row, "created_at"),
        updated_at: get_datetime(row, "updated_at"),
        is_deleted: row.try_get("is_deleted").unwrap_or(false),
    }
}

pub fn row_to_position(row: &SqliteRow) -> TraderPosition {
    TraderPosition {
        id: row.get("id"),
        trader_id: row.get("trader_id"),
        sub_pos_id: row.get("sub_pos_id"),
        inst_id: row.get("inst_id"),
        pos_side: row.get("pos_side"),
        open_avg_px: get_decimal(row, "open_avg_px"),
        open_time: row.get("open_time"),
        sub_pos_status: row.get("sub_pos_status"),
        margin_mode: row.get("margin_mode"),
        leverage: get_decimal(row, "leverage"),
        raw_data: get_json(row, "raw_data"),
        created_at: get_datetime(row, "created_at"),
        updated_at: get_datetime(row, "updated_at"),
    }
}

pub fn row_to_event(row: &SqliteRow) -> PositionEvent {
    PositionEvent {
        id: row.get("id"),
        dedup_id: row.get("dedup_id"),
        trader_id: row.get("trader_id"),
        sub_pos_id: row.get("sub_pos_id"),
        event_type: row.get("event_type"),
        inst_id: row.get("inst_id"),
        pos_side: row.get("pos_side"),
        trigger_price: get_decimal(row, "trigger_price"),
        current_price: get_opt_decimal(row, "current_price"),
        pos_size: get_opt_decimal(row, "pos_size"),
        raw_data: get_opt_json(row, "raw_data"),
        notify_status: row.get("notify_status"),
        notify_error: row.try_get("notify_error").ok().flatten(),
        sent_at: get_opt_datetime(row, "sent_at"),
        created_at: get_datetime(row, "created_at"),
    }
}

pub fn row_to_copy_position(row: &SqliteRow) -> CopyTradePosition {
    CopyTradePosition {
        id: row.get("id"),
        trader_id: row.get("trader_id"),
        sub_pos_id: row.get("sub_pos_id"),
        inst_id: row.get("inst_id"),
        binance_symbol: row.get("binance_symbol"),
        side: row.get("side"),
        binance_qty: get_decimal(row, "binance_qty"),
        open_price: get_decimal(row, "open_price"),
        close_price: get_opt_decimal(row, "close_price"),
        leverage: row.get("leverage"),
        notional_usd: get_decimal(row, "notional_usd"),
        status: row.get("status"),
        realized_pnl: get_opt_decimal(row, "realized_pnl"),
        closed_at: get_opt_datetime(row, "closed_at"),
        pending_qty: get_opt_decimal(row, "pending_qty"),
        pending_price: get_opt_decimal(row, "pending_price"),
        pending_order_id: row.try_get("pending_order_id").ok().flatten(),
        pending_status: row.try_get("pending_status").ok().flatten(),
        pending_expire_at: get_opt_datetime(row, "pending_expire_at"),
        is_reversed: row.try_get("is_reversed").unwrap_or(false),
        tp_pct: get_opt_decimal(row, "tp_pct"),
        sl_pct: get_opt_decimal(row, "sl_pct"),
        tp_price: get_opt_decimal(row, "tp_price"),
        sl_price: get_opt_decimal(row, "sl_price"),
        created_at: get_datetime(row, "created_at"),
        updated_at: get_datetime(row, "updated_at"),
    }
}

pub fn row_to_copy_order(row: &SqliteRow) -> CopyTradeOrder {
    CopyTradeOrder {
        id: row.get("id"),
        trader_id: row.get("trader_id"),
        sub_pos_id: row.get("sub_pos_id"),
        action: row.get("action"),
        binance_symbol: row.get("binance_symbol"),
        binance_order_id: row.try_get("binance_order_id").ok().flatten(),
        client_order_id: row.try_get("client_order_id").ok().flatten(),
        side: row.get("side"),
        quantity: get_decimal(row, "quantity"),
        price: get_opt_decimal(row, "price"),
        notional_usd: get_opt_decimal(row, "notional_usd"),
        status: row.get("status"),
        error_message: row.try_get("error_message").ok().flatten(),
        raw_response: get_json(row, "raw_response"),
        created_at: get_datetime(row, "created_at"),
    }
}

pub fn row_to_pending_order(row: &SqliteRow) -> CopyTradePendingOrder {
    CopyTradePendingOrder {
        id: row.get("id"),
        user_id: row
            .try_get::<String, _>("user_id")
            .unwrap_or_else(|_| "default".to_string()),
        trader_id: row.get("trader_id"),
        sub_pos_id: row.get("sub_pos_id"),
        inst_id: row.get("inst_id"),
        binance_symbol: row.get("binance_symbol"),
        side: row.get("side"),
        pos_side: row.get("pos_side"),
        trigger_price: get_decimal(row, "trigger_price"),
        limit_price: get_decimal(row, "limit_price"),
        total_target_qty: get_decimal(row, "total_target_qty"),
        filled_market_qty: get_decimal(row, "filled_market_qty"),
        pending_qty: get_decimal(row, "pending_qty"),
        filled_limit_qty: get_decimal(row, "filled_limit_qty"),
        limit_avg_price: get_opt_decimal(row, "limit_avg_price"),
        binance_order_id: row.try_get("binance_order_id").ok().flatten(),
        client_order_id: row.try_get("client_order_id").ok().flatten(),
        time_in_force: row.get("time_in_force"),
        status: row.get("status"),
        error_message: row.try_get("error_message").ok().flatten(),
        expire_at: get_datetime(row, "expire_at"),
        created_at: get_datetime(row, "created_at"),
        updated_at: get_datetime(row, "updated_at"),
    }
}
