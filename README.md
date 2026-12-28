# OKX Sentinel

A headless trading backend built with **Rust (Axum + Tokio + SQLx/SQLite WAL + Cloudflare R2)** and a standalone **React 18 + Capacitor 7 Android APK** for multi-venue signal tracking, real-time native alerts, automated copy-trading, and multi-slot Martingale grid strategies (`v0.7.0`).

## Core Capabilities

- **Multi-Source Signal Tracking**: Native tracking for **OKX** copy traders (with SSR nickname auto-detection), **Binance Futures Lead** (`auto` mode supporting both public positions and hidden-position `order-history` + `position-history` Shadow Ledger inference with drift fail-closed protection, canonical `v2|` order fingerprints, `lastTradeTime` gating, and rate-limit backoff), **Hyperliquid** whale wallets, and **TradingView / custom Webhooks**. Features adaptive polling (`burst` / `normal` / `eco`), recyclable trader slot numbers (`slot_no`), and initial baseline alert suppression so pre-existing positions never spam false `OPEN` notifications.
- **Seamless Signal-to-CopyTrade Engine**: One-tap target picker strip inside CopyTrade, bidirectional `Follow / Following` controls on trader cards, per-trader rule overrides (`multiplier`, `direction`, `reverse copy`, local `TP/SL`, symbol whitelist/blacklist), and source attribution tags on every position and order. Limit-order fills run over the **Binance User Data Stream** in real time; a unified symbol normalizer (`services/symbols.rs`) handles `1000x` / `k-` prefixes, Webhook suffixes (`-PERP`, `:USDT`, `USDC`, `USD`), and stock-token aliases.
- **Multi-Venue Execution Router & 3D Risk Guards**: Configurable `ExecutionRouter` supporting **Binance USDⓈ-M Futures** (One-Way & Hedge Mode), **OKX Swap**, and **Hyperliquid**, with non-Binance close routing and pre-check bypass. Hard risk guards enforce **Martingale/copy-trade conflict protection**, **per-symbol & total exposure caps**, and **daily loss circuit breakers**, backed by 4-layer exchange-aware orphan reconciliation and an `outbox_jobs` dead-letter queue with retry/dismiss controls.
- **Multi-Slot Martingale Grid & Backtest Sandbox**: Manage multiple isolated symbol slots (`martin_` prefix strictly separated from copy-trading) with full create/edit/delete support, live K-line charting with overlaid grid/TP/alert lines, a Rust historical K-line backtest engine, and biometric-protected emergency close.
- **Modular 3-Tier Plugin Architecture**: Backed by `PluginRegistry` (`runtime_configs["plugins.registry"]`) with explicit `core` and `ui_scope` metadata separating **Core** always-on capabilities (`source.okx`, `source.binance_lead`, `source.hyperliquid`, `scheduler.adaptive_polling`, `risk.local_tpsl_monitor`, `venue.binance_futures`), **Domain** modules mounted directly in their business sheets (`risk.*`, `backup.r2_pitr`), and **Optional Extensions** (`source.webhook`, `sentinel.*`, `venue.{router,okx_swap,hyperliquid}`) rendered via a shared `<PluginSchemaForm />`.
- **Analytics, Sentinels & Resilience**: 6D trader quantitative scoring, daily PnL, slippage/latency attribution (`P50`/`P95`), unified **Alerts Hub** (`Messages / Price Alerts / Funding Radar`), Level-0 single-env **`SENTINEL_BOOT`** startup with hot-reloadable SQLite `runtime_configs`, **R2 gzip-compressed versioned PITR snapshots** with one-click rollback and `If-Match` ETag conflict guard, plus foreground **SSE `state_delta`** incremental sync.
- **Android 15 Native Experience**: `specialUse` foreground keep-alive service (`IMPORTANCE_MIN` silent channel), `WorkManager` 15-minute watchdog, Home Screen Widget and quick-pause notification action, native clipboard paste bridge, Keystore AES-GCM token storage, Biometric app/action lock, `FLAG_SECURE` privacy screen, and SHA-256 verified GitHub Release in-app APK updater.

## Project Structure

```text
OKXgd/
├── .env.example                       # Environment template (never commit real .env)
├── Dockerfile                         # Two-stage Rust + debian:bookworm-slim build
├── .github/workflows/
│   ├── backend-ci.yml                 # cargo clippy + cargo test
│   └── android-apk.yml                # Gradle cache + unit tests + signed Release APK
├── backend/src/
│   ├── main.rs / lib.rs / config.rs / config_store.rs / scheduler.rs / models/
│   ├── db/mod.rs                      # SQLite WAL per-connection PRAGMAs, 21 tables, indexes
│   ├── plugins/                       # mod.rs (PluginRegistry + tiers) / risk_guards.rs
│   ├── api/                           # auth / traders / positions / copytrade / martin / webhooks / analytics / sentinels / notifications / plugins / system
│   ├── collectors/                    # okx / okx_ws / binance / binance_lead / binance_ws / binance_user_stream / hyperliquid / limiter
│   └── services/                      # sync / detector / symbols / copytrade / execution_router / martin / martin_manager / martin_backtest / analytics / sentinels / pending / r2_backup / risk / rules / outbox / locks / metrics / notifier
└── frontend/
    ├── capacitor.config.ts            # Capacitor 7 config (com.uykb.okxsentinel)
    ├── android/                       # Android 15 native project (FGS / Watchdog / Widget / Biometric / Updater)
    └── src/
        ├── App.tsx / pages/           # Dashboard, Signals (Positions/Traders/Logs/Analytics), CopyTrade, Martin, Alerts, Settings
        ├── plugins/                   # registry.ts / PluginSchemaForm.tsx / PluginsSection.tsx
        ├── components/                # copytrade/ / settings/ / motion/ / Martin & PriceAlert sheets
        └── lib/                       # api / useStateDeltaSync / queryCache / native / date / theme
```

## Core API Endpoints

| Path | Auth | Description |
| :--- | :--- | :--- |
| `GET /` · `GET /health` | Public | Service status, version, `public_ip`, and `r2_backup` state |
| `POST /api/auth/login` · `bootstrap` · `logout` · `GET /me` | Public / Bearer | Admin Bearer auth and first-run bootstrap |
| `GET /api/v1/auth/sessions` · `DELETE /:id` · `POST /auth/logout-all` | Bearer | Multi-device session management |
| `GET /api/v1/app/snapshot` | Bearer | Aggregated dashboard snapshot |
| `GET / DELETE /api/v1/alerts` · `DELETE /:id` · `POST /read` · `/:id/ack` · `/test` · `GET /stream` | Bearer | Alerts center, cleanup, read/ack, and SSE stream (`include_deltas=true`) |
| `GET / POST /api/v1/price-alerts` · `DELETE /:id` · `GET /api/v1/funding-rates` | Bearer | Price alerts CRUD and extreme funding rate radar |
| `GET / PUT /api/v1/settings` · `GET / PUT /api/v1/system/config` · `POST /test-exchange` | Bearer | Runtime settings, API credentials hot-reload, and connectivity test |
| `GET /api/v1/system/diagnostics` · `POST /backup` · `GET /backups` · `POST /backups/rollback` | Bearer | System diagnostics, manual R2 sync, and gzip PITR rollback |
| `GET /api/v1/system/app-update` · `/download` | Bearer | GitHub Release APK discovery and streaming proxy |
| `GET /api/v1/plugins` · `PUT /api/v1/plugins/:id` | Bearer | Modular plugin registry with Core protection |
| `GET /api/v1/execution/venues` · `POST /api/v1/execution/route-preview` | Bearer | Execution venue status and route preview |
| `GET / POST /api/v1/traders` · `PATCH / DELETE /:id` · `POST /:id/sync` | Bearer | Monitored trader management with `is_copy_target` and `copy_rule` |
| `GET /api/v1/traders/:id/positions` · `GET /api/v1/notifications` | Bearer | Live/shadow positions and signal event logs |
| `POST /api/v1/webhooks/signal` | Secret / HMAC | External signal ingestion (TradingView / custom webhooks) |
| `GET /api/v1/analytics/overview` · `GET /api/v1/analytics/traders` | Bearer | Attribution overview, latency percentiles, and 6D trader scores |
| `GET /api/v1/copytrade/{status,positions,orders,pending-orders,risk,jobs/dead}` | Bearer | CopyTrade telemetry, positions with source attribution, pending orders, and DLQ |
| `PUT /api/v1/copytrade/targets/:trader_id` | Bearer | One-tap toggle of a monitored trader as a copy-trade target |
| `GET / PUT /api/v1/copytrade/rules` · `GET /trader-rules` · `PUT / DELETE /trader-rules/:trader_id` | Bearer | Global and per-trader copy-trading rules |
| `POST /api/v1/copytrade/risk/{pause,resume,reset-circuit}` · `POST /emergency-close` · `/jobs/:id/{retry,dismiss}` | Bearer | Pause/resume, circuit reset, emergency close, and outbox job control |
| `GET /api/v1/martin/{state,klines,kline-stream}` · `POST /{pause,resume,emergency-close}` | Bearer | Martingale live state, K-lines, SSE stream, and controls |
| `GET / POST /api/v1/martin/slots` · `PUT / DELETE /slots/:slot_id` · `POST /backtest` | Bearer | Multi-slot Martingale management and historical K-line backtest sandbox |

## Local Development & Testing

```bash
# Backend checks and full test suite
cargo clippy --manifest-path backend/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path backend/Cargo.toml

# Frontend production build and Capacitor Android sync
npm --prefix frontend run build
cd frontend && npx cap sync android

# Android unit tests
cd frontend/android && ./gradlew testDebugUnitTest
```

## Deployment (Koyeb + Cloudflare R2 + Android APK)

1. **Backend (Koyeb `fra`)**: Connect the GitHub `main` branch using the `Dockerfile` builder. Configure only **`SENTINEL_BOOT`** (`okxs1:<base64url>` generated via `okx-sentinel-backend boot pack`).
2. **First Boot / Restore**: If `app.db` exists in R2, the server restores it automatically along with all credentials and runtime configs. On an empty bucket, logs print a one-time `setup_code` for completing setup inside the APK login screen.
3. **Android APK Releases**: Pushing a `v*` tag triggers `.github/workflows/android-apk.yml`, which validates `ANDROID_KEYSTORE_*` secrets, builds the signed Release APK with `.sha256`, and publishes to GitHub Releases for in-app updates.
4. **Binance API Requirements**: Disable withdrawal permission and whitelist your egress IP. Both One-Way Mode (`BOTH`) and Hedge Mode (`LONG`/`SHORT`) are supported via the `venue.binance_futures` settings inside the Binance credentials card.
