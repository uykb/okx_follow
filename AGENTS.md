## Brand & Compatibility Identifiers

Visible branding uses **CoinSent**. Preserve these internal identifiers for data, install, and exchange compatibility: `applicationId = com.uykb.okxsentinel`, R2 object key `okx-sentinel/app.db`, copy-trade order prefix `okx_`, Martingale order prefix `martin_`, local storage/HMAC keys, and venue names (`OKX`, `Binance`).

## Verification & Release

- **Backend gate**: `cargo clippy --manifest-path backend/Cargo.toml --all-targets -- -D warnings` (zero warnings) and `cargo test --manifest-path backend/Cargo.toml`.
- **Frontend gate**: `npm --prefix frontend run build` and `npm --prefix frontend test` (keep `vitest` pinned to `^3` for Vite 5 compatibility).
- **Release bump**: update all 7 version sites together—`README.md`, `backend/Cargo.toml`, `backend/Cargo.lock` (`okx-sentinel-backend` entry only; leave third-party crates untouched), `frontend/package.json`, `frontend/package-lock.json`, `frontend/android/app/build.gradle`, and `frontend/src/lib/native.ts`.

## Backend Engineering Standards

- **Live-only headless API**: keep only real-money execution and `Authorization: Bearer` authentication (no paper-trading paths, Telegram/SMTP notifiers, or browser Cookie logins). Return the unified API envelope and interpret timestamps and **Quiet Hours** in `GMT+8`.
- **Exact precision & idempotency**: parse prices, sizes, and amounts directly into `Decimal` (bypass `f64` conversion to avoid IEEE-754 tail noise). Compare position sizes with relative `1e-6` / absolute `1e-8` tolerance. Enforce event dedup via database unique constraints and `dedup_id` so restarts never replay notifications.
- **Prefix, risk & symbol isolation**: tag copy-trade orders with `okx_` and Martingale orders with `martin_`; scope cancellations and orphan reconciliation strictly by prefix and exchange. Exempt `REDUCE` and `CLOSE` signals from manual pause, **Global Pause**, direction filters, and symbol blacklists. Normalize cross-venue symbols exclusively through `backend/src/services/symbols.rs`.
- **SQLite WAL & R2 persistence**: preserve per-connection PRAGMAs, per-user/per-trader table retention pruning limits, and dual-track `schema_migrations` (`LATEST_SCHEMA_VERSION = 2`). Exclude transient polling fields (`last_polled_at`, `consecutive_errors`) from the R2 Tier-1 state fingerprint. Run `PRAGMA wal_checkpoint(PASSIVE)` at runtime and `TRUNCATE` only on graceful shutdown. Fail closed when R2 restore fails on an empty database, when `MASTER_ENCRYPTION_KEY` fails `crypto.key_check`, or when an empty database awaits initial **Trusted Device** pairing.
- **Multi-user tenancy, auth & encryption (ADRs 0011–0013)**: enforce strictly two roles (`owner` unique via partial index + `member`), shared signal ingestion deduplicated by `(exchange, unique_code)` with per-user **Trader Subscriptions**, non-custodial Owner privacy cards (no balances/symbols/PnL/orders/secrets), cross-user `exchange_account_claims` `409 Conflict` guards, and two-layer **Plugin Scope** (`platform` vs `user`). Enforce passwordless multi-device ECDSA P-256 auth (`user_devices`, 24h Bearer token with Challenge-Response silent renewal, single-use **Enrollment Codes**, Owner-only `PAIRING_MODE=1` 10m **Pairing Window**); never expose **Pairing Code** or plaintext secrets in HTTP responses. Encrypt all per-user exchange credentials and webhook secrets at rest with AES-256-GCM keyed by external `MASTER_ENCRYPTION_KEY` (excluded from `SENTINEL_BOOT`). Keep APK update discovery resilient via GitHub web-redirect fallback and 15s failure cache TTL.
- **HTTP & streaming hygiene**: attach timeouts, retries, and rate limiters to every outbound request. Strip `Authorization` on cross-host APK download redirects. Exclude `text/event-stream` and `application/vnd.android.package-archive` from gzip compression.

## Frontend & Android Standards

- **Zero-heavy-dependency Liquid Glass UI**: reuse `frontend/src/components/motion/`, `BottomSheet`, `ConfirmSheet`, `GlassSelect`, and `useSpringIndicator`. Use `GlassSelect` instead of native `<select>`. Keep sheets flat (replace nested `BottomSheet` confirmations with inline confirmation strips or `SlideToConfirm`). Avoid decorative or explanatory subtitles/filler copy in Settings; show only real configuration values, runtime status, or actionable constraints.
- **SSE-First & lazy queries**: gate foreground polling with `useSseAwareInterval` + `state_delta` incremental sync and `useAppActive()` background pausing. Gate `SettingsPage` sheet queries with `enabled: open`.
- **Android 15 / Capacitor 7**: keep `minifyEnabled false` in release `build.gradle` until `ionic-team/capacitor#8589` keep rules are verified on a physical device. Call `SplashScreen.installSplashScreen(this)` before `super.onCreate()` in `MainActivity.onCreate()`. Keep background alerts on the `specialUse` foreground service with `WorkManager` watchdog fallback; store Bearer tokens via Keystore AES-256-GCM (`SecureTokenStore`) and device identity via a non-exportable Keystore ECDSA P-256 keypair (`DeviceKeyStore`, without `setUserAuthenticationRequired` so background services and widgets silently renew expired tokens).

## Agent skills

### Issue tracker

Issues and specs are tracked as local markdown files under `.scratch/<feature-slug>/`. See `docs/agents/issue-tracker.md`.

### Triage labels

Uses the five default canonical triage labels (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`). See `docs/agents/triage-labels.md`.

### Domain docs

Single-context layout (`GLOSSARY.md` and `docs/adr/` at the repo root, created lazily as decisions arise). See `docs/agents/domain.md`.
