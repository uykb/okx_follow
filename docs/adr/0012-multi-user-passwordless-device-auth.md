# Multi-user passwordless multi-device hardware-key authentication

Multi-user authentication preserves passwordless ECDSA P-256 **Trusted Device** signing (superseding single-device ADR 0010, now removed) and generalizes it to multiple **Trusted Devices** per user across both the **Instance Owner** and **Members**. Onboarding, adding secondary devices, and member recovery use short-lived, single-use **Enrollment Codes** issued inside the application rather than passwords or server startup logs, while the console **Pairing Window** and **Pairing Code** (`PAIRING_MODE=1`) are narrowed exclusively to **Instance Owner** bootstrap and last-resort recovery.

## Considered Options

- **Username + password with automatic device-key registration (hybrid)**: dropped to remain completely passwordless and eliminate password storage, rotation, and brute-force credential stuffing surfaces.
- **Username + password with long-lived Refresh Tokens**: dropped because it sacrifices hardware-bound Challenge-Response verification and would require redesigning silent background token renewal for Android foreground alert services and widgets.
- **Single Trusted Device per user**: dropped because users operate across both the Android APK and Web client simultaneously.

## Consequences

- **Self-service multi-device management**: each user can bind multiple **Trusted Devices** (bounded by a per-user device cap), generate short-lived **Enrollment Codes** from an existing device to link a new device, and individually sign out or revoke devices without affecting trading engines or other users.
- **Scoped recovery without collateral disruption**: a **Member** who loses all devices obtains a one-time recovery **Enrollment Code** from the **Instance Owner**; `PAIRING_MODE=1` recovers only the **Instance Owner** without revoking **Member** sessions or pausing **Member** trading.
- **Native background continuity and single-active-user client**: Android `AlertForegroundService`, `AlertWatchdogWorker`, and home-screen widgets keep hardware-signed silent 24-hour Bearer renewal without biometric prompts. Each APK or browser binds one active user at a time (switching users requires signing out/unbinding, which clears local query caches and alert cursors, then enrolling with a new **Enrollment Code**), while all authenticated users share one official APK and access authenticated in-app APK self-updates.
