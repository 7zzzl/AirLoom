# AirLoom Android

Kotlin + Jetpack Compose client for AirLoom. **Status: single-column UI scaffold.**
The Compose tree renders the locked light layout but is not yet bound to the Rust
core: no `uniffi` bindings, no transfer, clipboard or notification wiring exists
here yet.

## What is already here

- `settings.gradle.kts`, `build.gradle.kts`, `app/build.gradle.kts` — AGP 8.7.3,
  Kotlin 2.1.0, Compose BOM 2024.12.01, `compileSdk 35`, `minSdk 26`, Java 17
- `AndroidManifest.xml` + `res/values/themes.xml` — hard light theme
  (`Theme.Material.Light.NoActionBar`), no `values-night`, no dark colors
- `ui/theme/Theme.kt` — fixed `lightColorScheme`; never calls
  `isSystemInDarkTheme()`
- `ui/AirLoomApp.kt` — three top-bar states (unpaired dashed dot / online solid
  green dot + channel chip / standby hollow ring, no channel, tap-to-reconnect),
  gear at top-right, collapsible file card, clipboard/notification feed,
  transfer bar that only appears during a transfer, settings dialog

## Not built here

This machine currently has no Android SDK command-line tools, NDK or Gradle
wrapper, and the user chose to defer that install. Consequently `./gradlew
assembleDebug` cannot run yet and nothing here has been compiled.

## Build core for Android (later stage)

```bash
rustup target add aarch64-linux-android
cargo ndk -t arm64-v8a -o android/app/src/main/jniLibs \
  build -p airloom-core --features cli --release
cargo run -p airloom-core --features cli --bin uniffi-bindgen -- \
  generate --library target/aarch64-linux-android/release/libairloom_core.so \
  --language kotlin --out-dir android/app/src/main/java
```

Then add the Kotlin bindings + JNA dependency, load `libairloom_core.so`, and
drive `AirLoomCore` from a ViewModel.

## Next stage

1. Generate and check in the `uniffi` Kotlin bindings for `airloom-core`.
2. Wire `AppState` to `AirLoomCore` (`pairWithText`, `listRemoteDir`,
   `pushFile`, `fetchFile`, clipboard/notification callbacks).
3. Android-side file roots, notification listener service, clipboard service.
4. Verify light-only rendering on a device and keep the SPEC.md regressions green.
