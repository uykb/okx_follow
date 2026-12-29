# Binance hidden-position Shadow Ledger with fail-closed drift

When a Binance Futures Lead trader hides live positions (`positionShow=false`), we reconstruct their book in `binance_shadow_ledger` from `order-history` and `position-history` using canonical `v2|` order fingerprints, exact `Decimal` math, and `detail.lastTradeTime` single-request gating. If the ledger encounters a reduce or close without a tracked open position, it marks drift and fails closed instead of guessing positions and firing destructive signals.

## Considered Options

- **Support public positions only**: dropped because key lead traders disable `positionShow`.
- **Best-effort auto-heal on missing opens**: dropped because silent guesses risk opening inverted or orphaned live positions.

## Consequences

- Initial baseline syncs and in-memory legacy `v1` ledger rebuilds update persisted snapshots while suppressing false `OPEN` alerts.
- Size comparisons use relative `1e-6` / absolute `1e-8` tolerances, and rate-limit responses trigger exponential backoff with cold-start fallback to SQLite.
