# Dual-track SQLite schema_migrations

Database schema evolution uses a dual-track `schema_migrations` runner (`backend/src/db/migrations.rs`) that idempotently registers baseline `v1` and runs future additive migrations transactionally while preserving legacy column bootstrap checks, instead of switching directly to `sqlx::migrate!`. Existing production `app.db` files and historical Cloudflare R2 snapshots lack migration tracking tables, so direct `sqlx::migrate!` would fail on restore or drift against already-migrated databases.

## Considered Options

- **`sqlx::migrate!` directory runner**: dropped because pre-existing production databases and R2 snapshots have no `_sqlx_migrations` table and checksums could break rollback compatibility.

## Consequences

- `schema_migrations` metadata is excluded from the R2 Tier-1 state fingerprint so bootstrapping migration records does not trigger spurious uploads or rolling-deploy HTTP 412 conflicts.
- Every future schema change must be appended as a versioned migration entry in `MIGRATIONS` and verified against legacy databases without `schema_migrations`.
