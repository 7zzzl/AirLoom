# AirLoom Android

Kotlin + Jetpack Compose client for AirLoom. Built on the shared `airloom-core`
Rust library through UniFFI; the Compose UI, notification-free background bootstrap,
clipboard bridge, notification listener and Direct Share targets are all wired.

## Build

Prerequisites: JDK 17+, Android SDK `platforms;android-35`,
`build-tools;35.0.0`, NDK `27.0.12077973`, Rust target `aarch64-linux-android`
and `cargo-ndk`.

```powershell
powershell -ExecutionPolicy Bypass -File ..\scripts\build-android.ps1
```

Or from `android/` with `JAVA_HOME` set:

```powershell
.\gradlew.bat assembleDebug
```

Gradle runs three Rust tasks automatically:

- `buildRustHostLib` — builds the Windows `airloom_core.dll` used by the binding generator.
- `generateUniffiBindings` — regenerates `src/main/java/uniffi/airloom_core/airloom_core.kt`.
- `buildRustJni` — cross-compiles `libairloom_core.so` for `arm64-v8a` into `src/main/jniLibs`.

APK: `app/build/outputs/apk/debug/app-debug.apk`.

## Android JNI context (do not remove)

iroh's default DNS resolver reads the system nameservers through JNI via the
`ndk-context` crate. A plain `cdylib` loaded by JNA does not publish that
context, so iroh panics with `android context was not initialized` and pairing
cannot resolve relay/DNS names.

`AirLoomApp.onCreate` calls `NativeContext.initialize(this)` before
`CoreHolder.attach`. `NativeContext` loads `libairloom_core.so` and calls the JNI
export `Java_com_airloom_app_NativeContext_initializeNative` (implemented in
`core/src/android.rs`), which installs the JVM and application context through
`iroh::dns::install_android_jni_context`.

## Permissions and system integration

- Notification-free background runtime: `BackgroundBootstrap` + standard `WorkManager` jobs (`BackgroundWakeWorker`, `BackgroundPatrolWorker`, `ClipboardDeliveryWorker`, `ShareDeliveryWorker`). There is no foreground service and no persistent notification; quick proxies stage content in a private outbox and hand delivery to an ordinary WorkManager job that wakes the same core.
- Clipboard sync needs no extra system authorization or computer command: PC→phone is automatic; phone→PC
  uses the text selection action “复制到电脑”, the Quick Settings tile “同步剪贴板”, or
  the foreground return read. Explicit sends with no near-field link open a 60-second Iroh
  window that carries only that clipboard item; notifications are queued locally (200 max)
  and flushed only after a near-field reconnect or when the app returns to foreground.
- `NotificationListenerService` with app whitelist, 2 s core dedup and per-app
  rate limiting.
- Direct Share shortcuts “复制到电脑 / 发送到电脑” via `ShareProxyActivity`.
- `MANAGE_EXTERNAL_STORAGE` for file browsing; MediaStore refresh after saving images.

## Notes

- Light theme is locked (`MODE_NIGHT_NO`, `lightColorScheme`, light system bars).
- Only `arm64-v8a` is packaged.
- `minSdk 26`, `targetSdk 35`.
