# Disable R8 minification for Capacitor 7 release APKs

Release Android builds keep `minifyEnabled false` and `shrinkResources false` with `proguard-android.txt` instead of R8 full mode (`proguard-android-optimize.txt`). In `v0.4.0`, R8 stripped Capacitor 7 plugin annotations (`ionic-team/capacitor#8589`), making `PluginHandle.getPluginAnnotation()` return `null` and crashing the app on launch while the background alert service kept running.

## Considered Options

- **Re-enable R8 immediately with custom keep rules**: deferred until verified end-to-end on a physical Android 15 device (tracked in `.scratch/baseline-backlog/issues/04-verify-r8-shrink-rules-on-physical-device.md`).

## Consequences

- Release APKs remain slightly larger than minified builds, in exchange for reliable launches and intact Capacitor bridge, WorkManager, Biometric, and SplashScreen behavior.
