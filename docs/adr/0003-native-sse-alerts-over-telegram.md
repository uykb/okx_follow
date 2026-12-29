# Native SSE alerts over Telegram Bot

We replaced Telegram Bot notifications completely with a persisted `app_notifications` table, an SSE stream supporting `Last-Event-ID` replay, and an Android `specialUse` foreground service backed by a 15-minute `WorkManager` watchdog. This removes third-party messaging dependencies, rate limits, and network blockers while enabling alarm-priority vibration, read/ack state, deep links, and quick-pause actions inside the app.

## Considered Options

- **Telegram Bot API (initial MVP)**: dropped due to external dependency, MarkdownV2 escaping fragility, HTTP 429 throttling, and lack of in-app ack/routing.

## Consequences

- The SSE endpoint subscribes to the broadcast channel before replaying missed rows from SQLite and falls back to SQLite on `RecvError::Lagged` to prevent dropped alerts.
- Android 15 uses `specialUse` (avoiding `dataSync`'s 6-hour hard timeout) and an `IMPORTANCE_MIN` keep-alive channel.
