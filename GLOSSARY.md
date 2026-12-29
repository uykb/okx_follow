# CoinSent

A multi-venue copy-trading, signal tracking, real-time alert, and Martingale grid trading system that monitors external traders and executes live futures orders.

## Language

### Signal Tracking

**Monitored Trader**:
An external lead trader or whale wallet tracked for position changes across supported exchanges.
_Avoid_: Account, leader, signal provider

**Trader Slot**:
A per-user recyclable display number assigned to a **Monitored Trader** in a user's watchlist for compact reference; released slots are reused within that user's list.
_Avoid_: Trader ID, index

**Trader Subscription**:
A user's personal watch record linked to a shared **Monitored Trader**, holding that user's private **Trader Slot**, alias, alert toggle, **Copy Target** opt-in, and **Trader Copy Rule**.
_Avoid_: Followed trader, user trader, watch entry

**Featured Trader**:
A **Monitored Trader** published by the **Instance Owner** to the instance-wide catalog so any **Member** can discover and create a **Trader Subscription** for it.
_Avoid_: Global trader, public lead, shared pool

**Position Snapshot**:
The latest observed state of a **Monitored Trader**'s open position on a symbol and side.
_Avoid_: Live position, holding record

**Position Event**:
A discrete change (`OPEN`, `ADD`, `REDUCE`, `CLOSE`, or flip) derived by diffing two **Position Snapshots** and deduplicated for alerting and execution.
_Avoid_: Signal log, trade notification

**Initial Baseline Sync**:
The first observation of a **Monitored Trader**'s positions, persisted to establish state while suppressing historical `OPEN` alerts.
_Avoid_: Cold import, seed poll

**Shadow Ledger**:
An inferred position book reconstructed from a trader's order and position histories when the exchange hides live positions.
_Avoid_: Virtual account, fake positions

**Ledger Drift**:
An inconsistency detected when a **Shadow Ledger** encounters a reduce or close without a matching tracked open position, halting automated signal emission until reconciled.
_Avoid_: Sync mismatch, cache error

**Canonical Symbol**:
The unified instrument identifier produced after stripping venue suffixes, multiplier prefixes, and aliases so signals match across exchanges.
_Avoid_: Raw symbol, ticker string

### Copy-Trading & Risk

**Copy Target**:
A **Monitored Trader** opted in for automated execution mirroring.
_Avoid_: Followed trader, enabled source

**Trader Copy Rule**:
A per-**Copy Target** override defining multiplier, direction filter, reverse copying, local take-profit/stop-loss, and symbol whitelist or blacklist.
_Avoid_: Strategy config, global rule

**Favorable Entry**:
A copy-trade entry where the live reference price is at or better than the **Position Event** trigger price for the trade direction, eligible for full market execution.
_Avoid_: Good slippage, safe entry

**Unfavorable Entry**:
A copy-trade entry where the live reference price has moved past the **Position Event** trigger price, split into a partial market fill and a **Pending Limit Order**.
_Avoid_: Bad slippage, skipped trade

**Pending Limit Order**:
The resting half of an **Unfavorable Entry** waiting for a better fill price until filled, expired, or cancelled ahead of a reduce or close.
_Avoid_: Open order, queued signal

**Orphan Position**:
An open exchange position lacking an active matching position among its **Copy Targets**, scheduled for fallback reconciliation and close.
_Avoid_: Stray position, leaked trade

**Circuit Breaker**:
An automatic pause on new copy-trade entries triggered by consecutive execution failures or daily loss limits; reduce and close orders remain exempt.
_Avoid_: Kill switch, emergency stop

**Global Pause**:
An instance-wide freeze toggled by the **Instance Owner** that halts new copy-trade and Martingale entries for all users while keeping `REDUCE`, `CLOSE`, and local take-profit/stop-loss protection active.
_Avoid_: Kill switch, maintenance shutdown

**Outbox Job**:
A durable retry task queued for uncertain order submissions, failed closes, or cancellations, transitioning to dead-letter after exhausting retries.
_Avoid_: Background task, retry queue item

**Execution Venue**:
A target exchange adapter through which copy-trade orders are routed and executed.
_Avoid_: Broker, sink

### Martingale Grid

**Martingale Slot**:
An isolated single-symbol grid strategy instance running independently from copy-trading and from other **Martingale Slots**.
_Avoid_: Bot, grid account

**Safety Order**:
A stepped limit order placed below (or against) the initial entry inside a **Martingale Slot** to average down cost during adverse moves.
_Avoid_: DCA order, hedge order

**Cycle**:
One complete lifecycle of a **Martingale Slot** from initial entry through any **Safety Orders** to full take-profit or manual close.
_Avoid_: Round, session

### Alerts, Modules & Operations

**App Alert**:
A persisted in-app and native notification covering trade events, risk warnings, or system diagnostics, supporting read and critical acknowledgment states.
_Avoid_: Push message, TG message

**Quiet Hours**:
A GMT+8 daily time window during which non-critical **App Alerts** are muted while critical alerts can optionally break through.
_Avoid_: Do not disturb mode, night mute

**Price Alert**:
A user-defined upper or lower price crossing rule on a symbol that emits an **App Alert** when triggered.
_Avoid_: Watchpoint, price trigger

**Funding Radar**:
A sentinel tracking extreme perpetual funding rates across monitored symbols.
_Avoid_: Funding scanner, rate monitor

**Plugin Tier**:
The classification separating always-on core capabilities, domain-embedded modules, and optional user-toggleable extensions.
_Avoid_: Feature flag, add-on

**Plugin Scope**:
The ownership boundary separating platform-level plugins configured solely by the **Instance Owner** from user-level plugins configured independently by each user.
_Avoid_: Plugin role, tenant plugin

**Boot Bundle**:
The single encoded bootstrap configuration carrying cloud backup coordinates needed to start a fresh instance and restore persisted state.
_Avoid_: Env pack, secret string

**PITR Snapshot**:
A compressed, versioned database backup stored in cloud object storage supporting rollback to an earlier state.
_Avoid_: Cold backup, DB dump

### Users, Roles & Access

**Instance Owner**:
The single top-level administrator of a CoinSent instance who holds all **Member** capabilities plus user lifecycle management, system diagnostics, cloud backups, and platform-level configuration.
_Avoid_: Primary account, superadmin, root

**Member**:
A standard user of a CoinSent instance with full personal signal monitoring, copy-trading, Martingale, and alerting capabilities, isolated from other users' data and from platform administration.
_Avoid_: Account, tenant, sub-account

**Trusted Device**:
A client device bound to an **Instance Owner** or **Member** via an asymmetric device keypair, authorized to mint and renew short-lived access sessions for that user.
_Avoid_: Bound phone, whitelist device, client ID

**Pairing Window**:
A time-limited, single-use server enrollment state opened automatically on an empty database or explicitly on restart to bind or recover an **Instance Owner** **Trusted Device**.
_Avoid_: Setup mode, recovery mode

**Pairing Code**:
A one-time verification code printed in server startup logs during a **Pairing Window** to prove console ownership before binding an **Instance Owner** **Trusted Device**.
_Avoid_: Setup PIN, setup_code, invite token

**Enrollment Code**:
A time-limited, single-use code generated inside the application by the **Instance Owner** (to onboard or recover a **Member**) or by an authenticated user (to link an additional **Trusted Device**) without requiring server console access.
_Avoid_: Invite token, pairing PIN, recovery key
