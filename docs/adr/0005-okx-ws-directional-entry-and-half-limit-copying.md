# OKX WebSocket directional entry and half-limit copying

Copy-trade entry decisions compare the live OKX WebSocket ticker price against the event trigger price in the trade's direction rather than comparing Binance mark price against the trader's `open_avg_px`. Favorable entries fill 100% at market; unfavorable entries fill 50% at market and rest the remaining 50% as a **Pending Limit Order** to pull the follower's average price closer to the trader's.

## Considered Options

- **Binance price vs trader `open_avg_px` slippage gate**: dropped because it misclassified cross-venue spread and normal add-ons as excessive slippage, causing missed entries, lagging averages, and losing exits on winning trader cycles.

## Consequences

- Pending limit orders are tracked in `copy_trade_pending_orders`, updated in real time via the Binance User Data Stream, and cancelled before any reduce or close to prevent residual exposure.
