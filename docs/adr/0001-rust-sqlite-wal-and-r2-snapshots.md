# Single-process Rust + SQLite WAL + Cloudflare R2 snapshots

We run a single Rust (Axum + Tokio + SQLx) backend backed by local SQLite WAL with Cloudflare R2 snapshots instead of the original Python/FastAPI + managed PostgreSQL MVP design. After retention pruning the entire database is only a few hundred KB to a few MB, while Koyeb's free PostgreSQL tier caps compute at 5 hours/month and sleeps after 5 minutes of inactivity—exhausting quota within a day under continuous polling and sync.

## Considered Options

- **Python + PostgreSQL (initial MVP spec)**: dropped due to free-tier compute exhaustion on Koyeb and higher runtime memory overhead.
- **SQLite only on ephemeral container storage**: dropped because container restarts and redeploys would wipe positions, credentials, and risk state.

## Consequences

- Restores on startup verify the SQLite magic header and SHA-256 metadata, and `PUT` uploads carry `If-Match: ETag` to block accidental overwrites (HTTP 412 conflict protection).
- Tier-1 state fingerprints exclude transient polling noise (`last_polled_at`, `consecutive_errors`), and graceful shutdown runs `PRAGMA wal_checkpoint(TRUNCATE)` before the final upload.
