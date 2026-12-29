# Headless Bearer API and offline Capacitor 7 Android APK

The Rust backend serves only JSON/SSE APIs (`debian:bookworm-slim`, no embedded frontend assets) and authenticates exclusively with `Authorization: Bearer` tokens, while the React 18 frontend ships as a standalone offline Capacitor 7 Android APK. Removing `ServeDir`, browser Cookie logins, and PWA service workers eliminated dual-auth complexity, WebView caching drift, and Alpine/musl container quirks.

## Considered Options

- **Single container serving static SPA + Cookie auth + PWA**: dropped because WebView background refresh and Cookie/CORS behavior made mobile delivery unreliable and complicated rolling deploys.

## Consequences

- Native clients store the backend URL dynamically (switching hosts requires no APK rebuild), use `HashRouter` with `base: "./"`, and store tokens in Android Keystore AES-256-GCM.
- Production CORS allows `https://localhost` and `capacitor://localhost` by default when `ALLOWED_ORIGINS` is unset.
