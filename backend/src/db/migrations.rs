use std::collections::{BTreeMap, HashSet};

use chrono::Utc;
use sha2::{Digest, Sha256};
use sqlx::{Row, SqlitePool};

pub const BASELINE_VERSION: i64 = 1;
pub const BASELINE_NAME: &str = "0001_initial_baseline";
pub const BASELINE_SQL: &str = "-- v1 baseline managed idempotently by db::init_schema";
pub const LATEST_SCHEMA_VERSION: i64 = 4;

const V2_MULTI_USER_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS users (
    id TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('owner', 'member')),
    status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'suspended', 'deleted')),
    quota_max_traders INTEGER NULL,
    quota_max_martin_slots INTEGER NULL,
    quota_max_price_alerts INTEGER NULL,
    quota_max_devices INTEGER NULL,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    suspended_at TEXT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_users_single_owner ON users(role) WHERE role = 'owner';

CREATE TABLE IF NOT EXISTS user_devices (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    public_key TEXT NOT NULL UNIQUE,
    fingerprint TEXT NOT NULL UNIQUE,
    device_id TEXT NULL,
    device_name TEXT NULL,
    platform TEXT NULL,
    app_version TEXT NULL,
    bound_at TEXT NOT NULL,
    last_seen_at TEXT NULL,
    revoked_at TEXT NULL
);
CREATE INDEX IF NOT EXISTS idx_user_devices_user ON user_devices(user_id);

CREATE TABLE IF NOT EXISTS enrollment_codes (
    id TEXT PRIMARY KEY,
    code_hash TEXT NOT NULL UNIQUE,
    target_user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    issued_by_user_id TEXT NOT NULL REFERENCES users(id),
    purpose TEXT NOT NULL CHECK (purpose IN ('member_onboard', 'member_recovery', 'self_device_link')),
    expires_at TEXT NOT NULL,
    consumed_at TEXT NULL,
    revoked_at TEXT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_enrollment_codes_target ON enrollment_codes(target_user_id, expires_at);

CREATE TABLE IF NOT EXISTS trader_subscriptions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    trader_id INTEGER NOT NULL REFERENCES monitored_traders(id) ON DELETE CASCADE,
    slot_no INTEGER NOT NULL,
    alias TEXT NULL,
    alert_enabled INTEGER NOT NULL DEFAULT 1,
    copy_enabled INTEGER NOT NULL DEFAULT 0,
    is_active INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE(user_id, trader_id),
    UNIQUE(user_id, slot_no)
);
CREATE INDEX IF NOT EXISTS idx_trader_subs_trader ON trader_subscriptions(trader_id, is_active);

CREATE TABLE IF NOT EXISTS user_configs (
    user_id TEXT NOT NULL,
    key TEXT NOT NULL,
    value_json TEXT NOT NULL,
    is_encrypted INTEGER NOT NULL DEFAULT 0,
    version INTEGER NOT NULL DEFAULT 1,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (user_id, key)
);

CREATE TABLE IF NOT EXISTS exchange_account_claims (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    venue TEXT NOT NULL,
    api_key_fingerprint TEXT NOT NULL,
    exchange_uid_fingerprint TEXT NULL,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE(venue, api_key_fingerprint)
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_exchange_claims_uid
    ON exchange_account_claims(venue, exchange_uid_fingerprint)
    WHERE exchange_uid_fingerprint IS NOT NULL;

ALTER TABLE auth_sessions ADD COLUMN user_id TEXT NOT NULL DEFAULT 'owner';
CREATE INDEX IF NOT EXISTS idx_auth_sessions_user_device ON auth_sessions(user_id, device_id);

ALTER TABLE audit_logs ADD COLUMN actor_user_id TEXT NULL;
ALTER TABLE audit_logs ADD COLUMN target_user_id TEXT NULL;

ALTER TABLE monitored_traders ADD COLUMN is_featured BOOLEAN NOT NULL DEFAULT 0;
ALTER TABLE monitored_traders ADD COLUMN created_by_user_id TEXT NULL;
CREATE INDEX IF NOT EXISTS idx_monitored_traders_featured ON monitored_traders(is_featured, is_deleted);

ALTER TABLE outbox_jobs ADD COLUMN user_id TEXT NOT NULL DEFAULT 'owner';
CREATE INDEX IF NOT EXISTS idx_outbox_jobs_user ON outbox_jobs(user_id, status, next_run_at);

ALTER TABLE martin_fills ADD COLUMN user_id TEXT NOT NULL DEFAULT 'owner';
ALTER TABLE martin_alerts ADD COLUMN user_id TEXT NOT NULL DEFAULT 'owner';

ALTER TABLE app_notifications ADD COLUMN user_id TEXT NOT NULL DEFAULT 'owner';
CREATE INDEX IF NOT EXISTS idx_app_notifications_user_id ON app_notifications(user_id, id DESC);

ALTER TABLE price_alerts ADD COLUMN user_id TEXT NOT NULL DEFAULT 'owner';
CREATE INDEX IF NOT EXISTS idx_price_alerts_user ON price_alerts(user_id, triggered, symbol);

CREATE TABLE risk_limits_v2 (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id TEXT NOT NULL DEFAULT 'owner' UNIQUE,
    manual_paused BOOLEAN NOT NULL DEFAULT 0,
    circuit_broken BOOLEAN NOT NULL DEFAULT 0,
    circuit_reason TEXT NULL,
    circuit_broken_at DATETIME NULL,
    max_consecutive_failures INTEGER NOT NULL DEFAULT 5,
    consecutive_failures INTEGER NOT NULL DEFAULT 0,
    updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);
INSERT INTO risk_limits_v2 (id, user_id, manual_paused, circuit_broken, circuit_reason, circuit_broken_at, max_consecutive_failures, consecutive_failures, updated_at)
SELECT id, 'owner', manual_paused, circuit_broken, circuit_reason, circuit_broken_at, max_consecutive_failures, consecutive_failures, updated_at
FROM risk_limits;
DROP TABLE risk_limits;
ALTER TABLE risk_limits_v2 RENAME TO risk_limits;

CREATE TABLE copy_rules_v2 (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id TEXT NOT NULL DEFAULT 'owner' UNIQUE,
    sizing_mode VARCHAR(32) NOT NULL DEFAULT 'min_notional_mult',
    sizing_value NUMERIC(24, 8) NOT NULL DEFAULT '0',
    direction_filter VARCHAR(16) NOT NULL DEFAULT 'BOTH',
    symbol_whitelist TEXT NOT NULL DEFAULT '[]',
    symbol_blacklist TEXT NOT NULL DEFAULT '[]',
    updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);
INSERT INTO copy_rules_v2 (id, user_id, sizing_mode, sizing_value, direction_filter, symbol_whitelist, symbol_blacklist, updated_at)
SELECT id, 'owner', sizing_mode, sizing_value, direction_filter, symbol_whitelist, symbol_blacklist, updated_at
FROM copy_rules;
DROP TABLE copy_rules;
ALTER TABLE copy_rules_v2 RENAME TO copy_rules;

CREATE TABLE martin_state_v2 (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id TEXT NOT NULL DEFAULT 'owner' UNIQUE,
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
);
INSERT INTO martin_state_v2 (id, user_id, paused, state, cycle_id, initial_entry_price, current_tp_order_id, last_tp_qty, last_tp_price, grid_placed, grid_filled_count, last_tp_fill_at, updated_at)
SELECT id, 'owner', paused, state, cycle_id, initial_entry_price, current_tp_order_id, last_tp_qty, last_tp_price, grid_placed, grid_filled_count, last_tp_fill_at, updated_at
FROM martin_state;
DROP TABLE martin_state;
ALTER TABLE martin_state_v2 RENAME TO martin_state;

CREATE TABLE martin_slots_v2 (
    slot_id VARCHAR(64) PRIMARY KEY,
    user_id TEXT NOT NULL DEFAULT 'owner',
    symbol VARCHAR(32) NOT NULL,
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
    updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE(user_id, symbol)
);
INSERT INTO martin_slots_v2 (slot_id, user_id, symbol, config_json, paused, state, cycle_id, initial_entry_price, current_tp_order_id, last_tp_qty, last_tp_price, grid_placed, grid_filled_count, last_tp_fill_at, created_at, updated_at)
SELECT slot_id, 'owner', symbol, config_json, paused, state, cycle_id, initial_entry_price, current_tp_order_id, last_tp_qty, last_tp_price, grid_placed, grid_filled_count, last_tp_fill_at, created_at, updated_at
FROM martin_slots;
DROP TABLE martin_slots;
ALTER TABLE martin_slots_v2 RENAME TO martin_slots;

CREATE TABLE trader_copy_rules_v2 (
    user_id TEXT NOT NULL DEFAULT 'owner',
    trader_id INTEGER NOT NULL REFERENCES monitored_traders(id) ON DELETE CASCADE,
    enabled BOOLEAN NOT NULL DEFAULT 1,
    notional_multiplier NUMERIC(12, 4) NULL,
    direction_filter VARCHAR(16) NULL,
    reverse_copy BOOLEAN NOT NULL DEFAULT 0,
    take_profit_pct NUMERIC(10, 4) NULL,
    stop_loss_pct NUMERIC(10, 4) NULL,
    symbol_whitelist TEXT NOT NULL DEFAULT '[]',
    symbol_blacklist TEXT NOT NULL DEFAULT '[]',
    updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (user_id, trader_id)
);
INSERT INTO trader_copy_rules_v2 (user_id, trader_id, enabled, notional_multiplier, direction_filter, reverse_copy, take_profit_pct, stop_loss_pct, symbol_whitelist, symbol_blacklist, updated_at)
SELECT 'owner', trader_id, enabled, notional_multiplier, direction_filter, reverse_copy, take_profit_pct, stop_loss_pct, symbol_whitelist, symbol_blacklist, updated_at
FROM trader_copy_rules;
DROP TABLE trader_copy_rules;
ALTER TABLE trader_copy_rules_v2 RENAME TO trader_copy_rules;

DROP INDEX IF EXISTS ux_martin_fills_order_id;
CREATE UNIQUE INDEX IF NOT EXISTS ux_martin_fills_user_order_id
    ON martin_fills(user_id, order_id)
    WHERE order_id IS NOT NULL;

INSERT OR IGNORE INTO users (id, display_name, role, status, created_at, updated_at)
SELECT 'owner', 'Owner', 'owner', 'active', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP
WHERE EXISTS (
    SELECT 1 FROM runtime_configs WHERE key IN ('auth.trusted_device', 'auth.credentials')
) OR EXISTS (
    SELECT 1 FROM monitored_traders
);

UPDATE copy_trade_positions SET user_id = 'owner' WHERE user_id = 'default';
UPDATE copy_trade_orders SET user_id = 'owner' WHERE user_id = 'default';
UPDATE copy_trade_pending_orders SET user_id = 'owner' WHERE user_id = 'default';

INSERT OR IGNORE INTO trader_subscriptions (user_id, trader_id, slot_no, alias, alert_enabled, copy_enabled, is_active, created_at, updated_at)
SELECT 'owner', id, COALESCE(slot_no, id), nick_name, 1, 0, is_active, created_at, updated_at
FROM monitored_traders
WHERE is_deleted = 0
  AND EXISTS (SELECT 1 FROM users WHERE id = 'owner');
"#;

const V3_COPY_SIZING_SQL: &str = r#"
ALTER TABLE trader_copy_rules ADD COLUMN sizing_mode VARCHAR(32) NULL;
ALTER TABLE trader_copy_rules ADD COLUMN copy_ratio NUMERIC(12, 6) NULL;
ALTER TABLE trader_copy_rules ADD COLUMN fixed_notional_usd NUMERIC(24, 8) NULL;
ALTER TABLE trader_copy_rules ADD COLUMN max_order_notional_usd NUMERIC(24, 8) NULL;
ALTER TABLE trader_copy_rules ADD COLUMN below_min_action VARCHAR(16) NULL;
ALTER TABLE trader_copy_rules ADD COLUMN leverage_mode VARCHAR(16) NULL;
ALTER TABLE trader_copy_rules ADD COLUMN fixed_leverage INTEGER NULL;
"#;

const V4_SMART_COPY_SQL: &str = r#"
ALTER TABLE trader_copy_rules ADD COLUMN invest_amount_usd NUMERIC(24, 8) NULL;
ALTER TABLE trader_copy_rules ADD COLUMN trader_ref_equity_usd NUMERIC(24, 8) NULL;
ALTER TABLE trader_copy_rules ADD COLUMN smart_scale NUMERIC(10, 4) NULL;
ALTER TABLE trader_copy_rules ADD COLUMN trader_stop_loss_usd NUMERIC(24, 8) NULL;
"#;

/// Registered incremental schema migrations (`version > 1`), executed in ascending version order.
///
/// The v1 baseline schema itself remains managed idempotently by `db::init_schema` so legacy
/// production `app.db` files and Cloudflare R2 snapshots without `schema_migrations` bootstrap
/// with zero errors.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 2,
        name: "0002_multi_user_foundation",
        sql: V2_MULTI_USER_SQL,
    },
    Migration {
        version: 3,
        name: "0003_copy_sizing_and_leverage",
        sql: V3_COPY_SIZING_SQL,
    },
    Migration {
        version: 4,
        name: "0004_smart_copy_fields",
        sql: V4_SMART_COPY_SQL,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Migration {
    pub version: i64,
    pub name: &'static str,
    pub sql: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedMigration {
    pub version: i64,
    pub name: String,
    pub checksum: String,
    pub applied_at: String,
}

/// Deterministic SHA-256 checksum for migration SQL (normalizing CRLF -> LF for cross-OS stability).
pub fn compute_migration_checksum(sql: &str) -> String {
    let mut hasher = Sha256::new();
    let normalized = sql.replace("\r\n", "\n");
    hasher.update(normalized.as_bytes());
    hex::encode(hasher.finalize())
}

async fn ensure_schema_migrations_table(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            checksum TEXT NOT NULL,
            applied_at TEXT NOT NULL
        )
        "#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Ensures `schema_migrations` exists, records the v1 baseline idempotently (`INSERT OR IGNORE`),
/// and applies all registered incremental migrations (`version > 1`) atomically.
pub async fn ensure_baseline_and_migrate(pool: &SqlitePool) -> Result<i64, sqlx::Error> {
    apply_migrations(pool, MIGRATIONS).await
}

/// Bootstraps `schema_migrations` with baseline v1 and applies the given migrations atomically,
/// verifying SHA-256 checksums of already-applied migrations.
pub async fn apply_migrations(
    pool: &SqlitePool,
    migrations: &[Migration],
) -> Result<i64, sqlx::Error> {
    ensure_schema_migrations_table(pool).await?;

    let baseline_checksum = compute_migration_checksum(BASELINE_SQL);
    let baseline_applied_at = Utc::now().to_rfc3339();
    sqlx::query(
        r#"
        INSERT OR IGNORE INTO schema_migrations (version, name, checksum, applied_at)
        VALUES (?1, ?2, ?3, ?4)
        "#,
    )
    .bind(BASELINE_VERSION)
    .bind(BASELINE_NAME)
    .bind(&baseline_checksum)
    .bind(&baseline_applied_at)
    .execute(pool)
    .await?;

    let mut ordered: Vec<&Migration> = Vec::with_capacity(migrations.len());
    let mut seen_versions = HashSet::with_capacity(migrations.len());
    for migration in migrations {
        if migration.version <= BASELINE_VERSION {
            return Err(sqlx::Error::Protocol(format!(
                "invalid migration version {} ({}): incremental migrations must have version > {}",
                migration.version, migration.name, BASELINE_VERSION
            )));
        }
        if !seen_versions.insert(migration.version) {
            return Err(sqlx::Error::Protocol(format!(
                "duplicate migration version {} ({})",
                migration.version, migration.name
            )));
        }
        ordered.push(migration);
    }
    ordered.sort_by_key(|m| m.version);

    let applied_map: BTreeMap<i64, AppliedMigration> = list_applied_migrations(pool)
        .await?
        .into_iter()
        .map(|m| (m.version, m))
        .collect();

    for migration in ordered {
        let expected_checksum = compute_migration_checksum(migration.sql);

        if let Some(existing) = applied_map.get(&migration.version) {
            if existing.checksum != expected_checksum {
                return Err(sqlx::Error::Protocol(format!(
                    "migration checksum mismatch for v{} ({}): expected {}, found {}",
                    migration.version, migration.name, expected_checksum, existing.checksum
                )));
            }
            continue;
        }

        let mut conn = pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;

        let apply_result: Result<(), sqlx::Error> = async {
            let trimmed = migration.sql.trim();
            if !trimmed.is_empty() {
                sqlx::raw_sql(trimmed).execute(&mut *conn).await?;
            }
            let applied_at = Utc::now().to_rfc3339();
            sqlx::query(
                r#"
                INSERT INTO schema_migrations (version, name, checksum, applied_at)
                VALUES (?1, ?2, ?3, ?4)
                "#,
            )
            .bind(migration.version)
            .bind(migration.name)
            .bind(&expected_checksum)
            .bind(&applied_at)
            .execute(&mut *conn)
            .await?;
            Ok(())
        }
        .await;

        match apply_result {
            Ok(()) => {
                if let Err(commit_err) = sqlx::query("COMMIT").execute(&mut *conn).await {
                    let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                    tracing::error!(
                        version = migration.version,
                        name = migration.name,
                        error = %commit_err,
                        "Failed to commit SQLite schema migration; rolled back"
                    );
                    return Err(commit_err);
                }
                tracing::info!(
                    version = migration.version,
                    name = migration.name,
                    "Applied SQLite schema migration"
                );
            }
            Err(err) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                tracing::error!(
                    version = migration.version,
                    name = migration.name,
                    error = %err,
                    "SQLite schema migration failed; rolled back"
                );
                return Err(err);
            }
        }
    }

    get_schema_version(pool).await
}

/// Returns the highest applied schema version, or `0` if none are recorded.
pub async fn get_schema_version(pool: &SqlitePool) -> Result<i64, sqlx::Error> {
    let row = sqlx::query("SELECT COALESCE(MAX(version), 0) AS version FROM schema_migrations")
        .fetch_one(pool)
        .await?;
    row.try_get::<i64, _>("version")
}

/// Returns all applied schema migrations ordered by ascending version.
pub async fn list_applied_migrations(pool: &SqlitePool) -> Result<Vec<AppliedMigration>, sqlx::Error> {
    let rows = sqlx::query(
        r#"
        SELECT version, name, checksum, applied_at
        FROM schema_migrations
        ORDER BY version ASC
        "#,
    )
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(AppliedMigration {
            version: row.try_get("version")?,
            name: row.try_get("name")?,
            checksum: row.try_get("checksum")?,
            applied_at: row.try_get("applied_at")?,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{create_pool, init_schema};
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    use tempfile::TempDir;

    fn temp_db_path(dir: &TempDir, name: &str) -> String {
        dir.path().join(name).to_string_lossy().into_owned()
    }

    async fn open_raw_pool(path: &str) -> SqlitePool {
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true);
        SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(opts)
            .await
            .expect("open raw sqlite pool")
    }

    async fn table_exists(pool: &SqlitePool, table: &str) -> bool {
        let row = sqlx::query(
            "SELECT COUNT(*) AS cnt FROM sqlite_master WHERE type = 'table' AND name = ?1",
        )
        .bind(table)
        .fetch_one(pool)
        .await
        .expect("query sqlite_master");
        row.get::<i64, _>("cnt") > 0
    }

    async fn column_exists(pool: &SqlitePool, table: &str, col: &str) -> bool {
        let pragma = format!("PRAGMA table_info({table})");
        let rows = sqlx::query(&pragma)
            .fetch_all(pool)
            .await
            .expect("pragma table_info");
        rows.iter().any(|r| {
            r.try_get::<String, _>("name")
                .map(|n| n.eq_ignore_ascii_case(col))
                .unwrap_or(false)
        })
    }

    #[tokio::test]
    async fn fresh_db_records_baseline_and_is_idempotent() {
        let dir = TempDir::new().expect("tempdir");
        let db_path = temp_db_path(&dir, "fresh.db");
        let pool = create_pool(&db_path).await.expect("create_pool");

        let version = get_schema_version(&pool).await.expect("version");
        assert_eq!(version, LATEST_SCHEMA_VERSION);

        let first = list_applied_migrations(&pool).await.expect("list first");
        assert_eq!(first.len(), 4);
        assert_eq!(first[0].version, BASELINE_VERSION);
        assert_eq!(first[0].name, BASELINE_NAME);
        assert_eq!(first[0].checksum, compute_migration_checksum(BASELINE_SQL));
        assert_eq!(first[1].version, 2);
        assert_eq!(first[1].name, "0002_multi_user_foundation");
        assert_eq!(first[2].version, 3);
        assert_eq!(first[2].name, "0003_copy_sizing_and_leverage");
        assert_eq!(first[3].version, 4);
        assert_eq!(first[3].name, "0004_smart_copy_fields");

        // Repeated init_schema must be completely idempotent and preserve migration metadata.
        init_schema(&pool).await.expect("second init_schema");
        assert_eq!(
            get_schema_version(&pool).await.expect("version 2"),
            LATEST_SCHEMA_VERSION
        );
        let second = list_applied_migrations(&pool).await.expect("list second");
        assert_eq!(second, first);
    }

    #[tokio::test]
    async fn legacy_db_without_schema_migrations_upgrades_cleanly() {
        let dir = TempDir::new().expect("tempdir");
        let db_path = temp_db_path(&dir, "legacy.db");

        // Create a minimal legacy DB without schema_migrations or newer columns (e.g. slot_no, tp_pct).
        let raw_pool = open_raw_pool(&db_path).await;
        sqlx::raw_sql(
            r#"
            CREATE TABLE monitored_traders (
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
            );
            CREATE TABLE copy_trade_positions (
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
                created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
                updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
                is_deleted BOOLEAN NOT NULL DEFAULT 0
            );
            INSERT INTO monitored_traders (id, unique_code, nick_name)
            VALUES (1, 'LEGACY_CODE_1', 'LegacyTrader');
            INSERT INTO copy_trade_positions (
                id, trader_id, sub_pos_id, inst_id, binance_symbol, side, binance_qty, open_price, leverage, notional_usd, status
            ) VALUES (
                1, 1, 'sub-legacy-1', 'BTC-USDT-SWAP', 'BTCUSDT', 'long', '0.1', '50000', 10, '5000', 'open'
            );
            "#,
        )
        .execute(&raw_pool)
        .await
        .expect("seed legacy db");

        assert!(!table_exists(&raw_pool, "schema_migrations").await);
        assert!(!column_exists(&raw_pool, "monitored_traders", "slot_no").await);
        assert!(!column_exists(&raw_pool, "copy_trade_positions", "tp_pct").await);

        // Upgrade via normal init_schema.
        init_schema(&raw_pool).await.expect("upgrade legacy db");

        assert!(table_exists(&raw_pool, "schema_migrations").await);
        assert!(column_exists(&raw_pool, "monitored_traders", "slot_no").await);
        assert!(column_exists(&raw_pool, "copy_trade_positions", "tp_pct").await);
        assert!(column_exists(&raw_pool, "copy_trade_positions", "sl_pct").await);
        assert!(column_exists(&raw_pool, "trader_copy_rules", "sizing_mode").await);
        assert!(column_exists(&raw_pool, "trader_copy_rules", "copy_ratio").await);
        assert!(column_exists(&raw_pool, "trader_copy_rules", "fixed_notional_usd").await);
        assert!(column_exists(&raw_pool, "trader_copy_rules", "max_order_notional_usd").await);
        assert!(column_exists(&raw_pool, "trader_copy_rules", "below_min_action").await);
        assert!(column_exists(&raw_pool, "trader_copy_rules", "leverage_mode").await);
        assert!(column_exists(&raw_pool, "trader_copy_rules", "fixed_leverage").await);
        assert!(column_exists(&raw_pool, "trader_copy_rules", "invest_amount_usd").await);
        assert!(column_exists(&raw_pool, "trader_copy_rules", "trader_ref_equity_usd").await);
        assert!(column_exists(&raw_pool, "trader_copy_rules", "smart_scale").await);
        assert!(column_exists(&raw_pool, "trader_copy_rules", "trader_stop_loss_usd").await);
        assert_eq!(
            get_schema_version(&raw_pool).await.expect("version"),
            LATEST_SCHEMA_VERSION
        );
        let owner_cnt: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE id = 'owner' AND role = 'owner'")
                .fetch_one(&raw_pool)
                .await
                .expect("owner user seeded");
        assert_eq!(owner_cnt, 1);
        let sub_cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM trader_subscriptions WHERE user_id = 'owner' AND trader_id = 1 AND slot_no = 1",
        )
        .fetch_one(&raw_pool)
        .await
        .expect("owner trader_subscription backfilled");
        assert_eq!(sub_cnt, 1);
        let pos_owner: String =
            sqlx::query_scalar("SELECT user_id FROM copy_trade_positions WHERE id = 1")
                .fetch_one(&raw_pool)
                .await
                .expect("copy_trade_positions user_id migrated");
        assert_eq!(pos_owner, "owner");

        let trader_row = sqlx::query(
            "SELECT unique_code, nick_name, slot_no, consecutive_errors FROM monitored_traders WHERE id = 1",
        )
        .fetch_one(&raw_pool)
        .await
        .expect("legacy trader retained");
        assert_eq!(trader_row.get::<String, _>("unique_code"), "LEGACY_CODE_1");
        assert_eq!(trader_row.get::<String, _>("nick_name"), "LegacyTrader");
        assert_eq!(trader_row.get::<Option<i64>, _>("slot_no"), Some(1));
        assert_eq!(trader_row.get::<i64, _>("consecutive_errors"), 0);

        let pos_row = sqlx::query(
            "SELECT sub_pos_id, binance_symbol, binance_qty, tp_pct FROM copy_trade_positions WHERE id = 1",
        )
        .fetch_one(&raw_pool)
        .await
        .expect("legacy position retained");
        assert_eq!(pos_row.get::<String, _>("sub_pos_id"), "sub-legacy-1");
        assert_eq!(pos_row.get::<String, _>("binance_symbol"), "BTCUSDT");
        assert_eq!(pos_row.get::<Option<String>, _>("tp_pct"), None);
    }

    #[tokio::test]
    async fn tier1_fingerprint_invariant_across_migrations() {
        let dir = TempDir::new().expect("tempdir");
        let db_path = temp_db_path(&dir, "r2_fp.db");
        let pool = create_pool(&db_path).await.expect("create_pool");

        sqlx::raw_sql(
            r#"
            INSERT INTO monitored_traders (id, exchange, unique_code, nick_name, is_active, poll_interval, is_deleted)
            VALUES (1, 'okx', 'FP_TRADER', 'Alpha', 1, 3, 0);
            INSERT INTO trader_positions (id, trader_id, sub_pos_id, inst_id, pos_side, open_avg_px, open_time, sub_pos_status, leverage)
            VALUES (1, 1, 'sub-fp-1', 'ETH-USDT-SWAP', 'long', '3000', 1700000000, 'open', '5');
            INSERT INTO copy_trade_positions (id, user_id, trader_id, sub_pos_id, inst_id, binance_symbol, side, binance_qty, open_price, status)
            VALUES (1, 'owner', 1, 'sub-fp-1', 'ETH-USDT-SWAP', 'ETHUSDT', 'long', '1.0', '3000', 'open');
            "#,
        )
        .execute(&pool)
        .await
        .expect("seed fp data");

        let fp_before = crate::services::r2_backup::compute_tier1_fingerprint(&pool)
            .await
            .expect("fp before");

        let version = ensure_baseline_and_migrate(&pool)
            .await
            .expect("ensure_baseline_and_migrate");
        assert_eq!(version, LATEST_SCHEMA_VERSION);

        let fp_after_idempotent = crate::services::r2_backup::compute_tier1_fingerprint(&pool)
            .await
            .expect("fp after idempotent");
        assert_eq!(fp_before, fp_after_idempotent);

        // Recording an incremental migration touching a non-Tier-1 table also preserves the fingerprint.
        const V100: &[Migration] = &[Migration {
            version: 100,
            name: "0100_aux_meta",
            sql: "CREATE TABLE migration_aux_meta (k TEXT PRIMARY KEY, v TEXT NOT NULL);",
        }];
        assert_eq!(apply_migrations(&pool, V100).await.expect("apply v100"), 100);
        let fp_after_v100 = crate::services::r2_backup::compute_tier1_fingerprint(&pool)
            .await
            .expect("fp after v100");
        assert_eq!(fp_before, fp_after_v100);
    }

    #[tokio::test]
    async fn incremental_v2_and_atomic_rollback_on_failing_v3() {
        let dir = TempDir::new().expect("tempdir");
        let db_path = temp_db_path(&dir, "incremental.db");
        let pool = create_pool(&db_path).await.expect("create_pool");

        assert_eq!(
            get_schema_version(&pool).await.expect("latest"),
            LATEST_SCHEMA_VERSION
        );

        const V100: Migration = Migration {
            version: 100,
            name: "0100_create_probe",
            sql: r#"
                CREATE TABLE v100_probe (
                    id INTEGER PRIMARY KEY,
                    note TEXT NOT NULL
                );
                INSERT INTO v100_probe (id, note) VALUES (1, 'applied');
            "#,
        };

        let ver = apply_migrations(&pool, &[V100]).await.expect("apply v100");
        assert_eq!(ver, 100);
        assert_eq!(get_schema_version(&pool).await.expect("check v100"), 100);
        let note: String = sqlx::query_scalar("SELECT note FROM v100_probe WHERE id = 1")
            .fetch_one(&pool)
            .await
            .expect("read v100_probe");
        assert_eq!(note, "applied");

        // Re-running v100 must be idempotent.
        assert_eq!(
            apply_migrations(&pool, &[V100]).await.expect("reapply v100"),
            100
        );

        // Mutating an already-applied migration's SQL must fail checksum verification.
        const V100_TAMPERED: Migration = Migration {
            version: 100,
            name: "0100_create_probe",
            sql: "CREATE TABLE v100_probe (id INTEGER PRIMARY KEY, note TEXT NOT NULL, extra INT);",
        };
        assert!(apply_migrations(&pool, &[V100_TAMPERED]).await.is_err());

        // A failing v101 migration must roll back completely (including DDL) without advancing schema_migrations.
        const V101_FAIL: Migration = Migration {
            version: 101,
            name: "0101_broken",
            sql: r#"
                CREATE TABLE v101_should_rollback (id INTEGER PRIMARY KEY);
                INSERT INTO nonexistent_table_for_rollback_test (id) VALUES (1);
            "#,
        };

        let res = apply_migrations(&pool, &[V100, V101_FAIL]).await;
        assert!(res.is_err(), "failing v101 must return error");
        assert_eq!(get_schema_version(&pool).await.expect("still v100"), 100);
        assert!(
            !table_exists(&pool, "v101_should_rollback").await,
            "DDL from failed v101 must be rolled back"
        );

        let applied = list_applied_migrations(&pool).await.expect("applied list");
        let versions: Vec<i64> = applied.into_iter().map(|m| m.version).collect();
        assert_eq!(versions, vec![1, 2, 3, 4, 100]);
    }

    #[tokio::test]
    async fn v2_multi_user_schema_allows_multiple_users_and_enforces_single_owner() {
        let dir = TempDir::new().expect("tempdir");
        let db_path = temp_db_path(&dir, "multi_user.db");
        let pool = create_pool(&db_path).await.expect("create_pool");

        // Insert owner + two members; second owner must fail.
        sqlx::query("INSERT INTO users (id, display_name, role) VALUES ('owner', 'Owner', 'owner')")
            .execute(&pool)
            .await
            .expect("insert owner");
        sqlx::query("INSERT INTO users (id, display_name, role) VALUES ('m1', 'Alice', 'member')")
            .execute(&pool)
            .await
            .expect("insert m1");
        sqlx::query("INSERT INTO users (id, display_name, role) VALUES ('m2', 'Bob', 'member')")
            .execute(&pool)
            .await
            .expect("insert m2");
        assert!(
            sqlx::query("INSERT INTO users (id, display_name, role) VALUES ('owner2', 'Dup', 'owner')")
                .execute(&pool)
                .await
                .is_err(),
            "partial unique index must enforce a single owner"
        );

        // Per-user rows in risk_limits, copy_rules, martin_state, martin_slots (same symbol!), and trader_copy_rules.
        sqlx::query("INSERT INTO risk_limits (user_id) VALUES ('m1'), ('m2')")
            .execute(&pool)
            .await
            .expect("multi-user risk_limits");
        sqlx::query("INSERT INTO copy_rules (user_id) VALUES ('m1'), ('m2')")
            .execute(&pool)
            .await
            .expect("multi-user copy_rules");
        sqlx::query("INSERT INTO martin_state (user_id) VALUES ('m1'), ('m2')")
            .execute(&pool)
            .await
            .expect("multi-user martin_state");
        sqlx::query(
            "INSERT INTO martin_slots (slot_id, user_id, symbol, config_json) VALUES ('s1', 'm1', 'BTCUSDT', '{}'), ('s2', 'm2', 'BTCUSDT', '{}')",
        )
        .execute(&pool)
        .await
        .expect("different users may trade same martin symbol");

        sqlx::query(
            "INSERT INTO monitored_traders (id, exchange, unique_code, nick_name) VALUES (1, 'okx', 'T1', 'Trader1')",
        )
        .execute(&pool)
        .await
        .expect("insert trader");
        sqlx::query(
            "INSERT INTO trader_copy_rules (user_id, trader_id) VALUES ('m1', 1), ('m2', 1)",
        )
        .execute(&pool)
        .await
        .expect("different users may configure same trader copy rule");

        // martin_fills order_id uniqueness is scoped per user.
        sqlx::query(
            "INSERT INTO martin_fills (user_id, cycle_id, side, fill_type, price, quantity, order_id) VALUES ('m1', 1, 'BUY', 'BASE', '10', '1', 'ord-1'), ('m2', 1, 'BUY', 'BASE', '10', '1', 'ord-1')",
        )
        .execute(&pool)
        .await
        .expect("same order_id allowed across different users");

        // exchange_account_claims enforces cross-user uniqueness on API key and UID fingerprints.
        sqlx::query(
            "INSERT INTO exchange_account_claims (user_id, venue, api_key_fingerprint, exchange_uid_fingerprint) VALUES ('m1', 'binance', 'fp_key_1', 'fp_uid_1')",
        )
        .execute(&pool)
        .await
        .expect("claim m1");
        assert!(
            sqlx::query(
                "INSERT INTO exchange_account_claims (user_id, venue, api_key_fingerprint, exchange_uid_fingerprint) VALUES ('m2', 'binance', 'fp_key_1', 'fp_uid_2')",
            )
            .execute(&pool)
            .await
            .is_err(),
            "duplicate api_key_fingerprint across users must fail"
        );
        assert!(
            sqlx::query(
                "INSERT INTO exchange_account_claims (user_id, venue, api_key_fingerprint, exchange_uid_fingerprint) VALUES ('m2', 'binance', 'fp_key_2', 'fp_uid_1')",
            )
            .execute(&pool)
            .await
            .is_err(),
            "duplicate exchange_uid_fingerprint across users must fail"
        );
    }
}
