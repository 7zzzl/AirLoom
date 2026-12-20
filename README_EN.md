<div align="center">
  <img src="website/assets/icon.png" alt="AirLoom logo" width="112" height="112" />
  <h1>轻络 AirLoom</h1>
  <p>A local-first cross-device companion for Windows and Android: sync clipboard, forward notifications, transfer original images and files, and browse shared PC directories from your phone, without an account or cloud data storage.</p>
  <p>
    <img alt="Version" src="https://img.shields.io/badge/version-0.1.0-4F46E5?style=flat-square" />
    <img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-16A34A?style=flat-square" />
    <img alt="Windows 10/11" src="https://img.shields.io/badge/Windows-10%2F11%20x64-0078D4?style=flat-square&logo=windows&logoColor=white" />
    <img alt="Android 10+" src="https://img.shields.io/badge/Android-10%2B%20arm64-3DDC84?style=flat-square&logo=android&logoColor=white" />
  </p>
  <p>
    <a href="https://7zzzl.dev">Website</a> ·
    <a href="https://github.com/7zzzl/AirLoom/releases">Releases</a> ·
    <a href="./README_EN.md">English</a> / <a href="./README.md">简体中文</a>
  </p>
</div>

## 1. Overview

AirLoom (轻络) is an open-source cross-device companion for Windows and Android. It is local-first: there is no account registration, no project-operated business backend, and no cloud storage of user content. Two paired devices communicate over the same LAN or through encrypted iroh QUIC connections, using a direct P2P path when possible and an encrypted relay only as a fallback.

The app focuses on everyday phone-to-PC collaboration: clipboard sync, notification forwarding, original-quality image and file transfer, and browsing shared PC directories from the phone. It is not a remote desktop, screen-streaming, input-injection, or accessibility-automation tool.

Internal identifiers such as the `core/` crate names, the `AirLoom` binary and data directory, and the `com.airloom.app` package keep the name `AirLoom` for upgrade and data compatibility. The user-facing brand is 轻络.

## 2. Features

### 2.1 Real-time clipboard sync

- Bidirectional **text and image** clipboard sync between Windows and Android. Windows tags its own clipboard writes and Android keeps a self-write guard, so synchronized content is not sent back in an echo loop.
- Android automatic capture is foreground-scoped (focused window plus a catch-up read when returning to the foreground), matching Android 10+ restrictions on background clipboard reads. In the background, explicit entry points are the Quick Settings tile **同步剪贴板**, the text-selection action **复制到电脑**, and sharing content to AirLoom.
- Text clipboard items captured while no link is available are written to a persistent offline queue capped at **200** entries; the oldest entry is evicted first, and replayed items keep a stable message ID for deduplication and acknowledgement. Images are sent when a link is available and are not stored in the offline text queue. Protocol limits are 8 MiB for clipboard text and 64 MiB for clipboard images.

### 2.2 Phone notification forwarding

- After Notification Access is granted and apps are selected in the forwarding whitelist, `NotificationListenerService` forwards notification title, body, app icon, and inline images to Windows as system notifications and feed entries.
- Ongoing, foreground-service, and progress notifications are filtered out, group summaries are suppressed when children already arrived, and duplicate fingerprints are rate-limited to avoid notification storms.
- Notifications created while no near-field link is available are kept in a persistent local queue of up to **200** entries. The queue is flushed when a near-field link reconnects or the app returns to the foreground; notifications alone do not wake an iroh connection.
- **Fullscreen and game do not disturb** is enabled by default on Windows (`notify_dnd_fullscreen`). When Windows reports a busy, exclusive D3D fullscreen, or presentation state, or a non-AirLoom borderless foreground window covers the monitor, incoming notifications are still recorded in the feed but no system banner is shown.

### 2.3 Original-quality image and file transfer

- Files are transferred as original bytes in **512 KiB** chunks (`CHUNK_SIZE = 512 * 1024`). Every chunk carries a SHA-256 hash and is verified on receipt.
- Interrupted transfers can resume from a chunk-aligned offset using the partial `.airloom-part` file; progress and transfer history are retained.
- Windows supports drag-and-drop or file-picker upload, downloads to the configured save directory, and image copy/save actions. Android supports system-share sending to the PC, selecting files, saving received files, and copying or saving received images.
- **Mobile-data protection** is on by default. Android does not silently send payloads above the zero-traffic threshold (5 MiB by default, configurable through the Android Bluetooth-direct cap from 0 to 10 MB) over a metered iroh path; it asks the user whether to continue with mobile data or explicitly use the relay. LAN and Wi-Fi Direct stay preferred, and the desktop has a matching `Allow file transfers over mobile data` switch, also off by default.

### 2.4 Browse shared PC directories from the phone

- Windows exposes only the shared roots selected by the user (plus the app outbox); the phone cannot browse the entire disk unless a directory is added to that list.
- The Android app lists directories in real time, shows 200 px thumbnails, opens remote image and text previews in-app, and downloads the original file on demand. After download, local image, text, and PDF previews are available. Windows can likewise browse directories shared by the Android app when storage access is granted on the phone.
- Remote previews are bounded: text previews read at most 256 KiB and image previews are scaled to a maximum edge of 1600 px; the full file is fetched only when requested.

### 2.5 Lightweight background keepalive

- The current Android source starts `TaskRemovalWatchService` as a foreground service with `connectedDevice|dataSync` types and `START_STICKY`. Its ongoing notification uses a minimum-importance channel, is silent, has no vibration, and is hidden on the lock screen (it reads **轻络正在后台运行**). Swiping the app from recent tasks triggers `onTaskRemoved` without stopping the service.
- The notification channel can be turned off from system settings; the app provides a **后台运行通知** entry that opens the channel settings. Actual background survival still depends on Android and OEM battery policies.
- Standard mechanisms work alongside the service: a WorkManager periodic patrol (about every 20 minutes), one-shot wake jobs, notification-listener rebinding, network/hotspot/screen watchers, and a boot/update receiver that restores the light bootstrap after the user unlocks the device without starting the foreground service.

## 3. Architecture & Connectivity

Both clients embed the shared Rust core `airloom-core`: the Windows host depends on it directly, and Android loads it through UniFFI and JNI. Pairing uses a QR payload or a 6-digit one-time code with a default lifetime of **120 seconds**; five failed online attempts invalidate the pending code, and failures are backed off and rate-limited.

```mermaid
flowchart LR
    PC["Windows desktop<br/>Tauri 2 + airloom-core"]
    PHONE["Android phone<br/>Compose + UniFFI + airloom-core"]
    RELAY["iroh Relay (public or custom)<br/>ciphertext forwarding only"]

    PC <-->|"1. LAN / hotspot · TCP"| PHONE
    PC <-->|"2. Remote P2P · iroh QUIC"| PHONE
    PC -.->|"3. Relay fallback · encrypted"| RELAY
    RELAY -.-> PHONE
    PC -.->|"4. Near-field · BLE / RFCOMM / Wi-Fi Direct"| PHONE
```

| Channel | Underlying transport | Role and when it is used | Notes |
| --- | --- | --- | --- |
| LAN / personal hotspot (`LAN`) | Authenticated TCP tunnel with encrypted multiplexed framing; local address discovery and pairing hints | Preferred direct path on the same network; low latency and not rate-limited by a relay | Cellular and VPN interfaces are excluded from LAN candidates. Windows Firewall must allow `AirLoom.exe`. |
| Remote P2P direct | iroh 1.7.0 over QUIC/UDP with NAT traversal | Preferred across networks whenever hole punching succeeds | End-to-end encrypted by iroh QUIC. Tried before relay fallback. |
| Encrypted relay fallback (`Relay`) | Default iroh public relay set or user-supplied relay URLs | Automatic fallback when NAT traversal is restricted | End-to-end encrypted; the relay only forwards ciphertext. The free public relays are overseas, so latency and throughput are limited by that path. Custom/private relays are supported in the app; the desktop accepts `off` to disable relaying. |
| Near-field auxiliary | BLE discovery/control signaling, RFCOMM tunnel, and on-demand Wi-Fi Direct encrypted TCP tunnel | Close-range or no-LAN scenarios and zero-traffic transfers | Android initiates the BLE/RFCOMM and Wi-Fi Direct flows; Windows joins as a Wi-Fi Direct client. Active near-field links take display priority over remote links. Small transfers prefer Bluetooth under the default 5 MiB cap (configurable from 0 to 10 MB on Android). |

LAN, RFCOMM, and Wi-Fi Direct tunnels share one encrypted multiplexed framing: a fresh X25519 key pair per connection, HMAC-authenticated Hello, HKDF-SHA256 key derivation, and ChaCha20-Poly1305 data frames. The status capsule uses a fixed display priority: Wi-Fi Direct, LAN, Bluetooth, then remote iroh P2P or relay.

## 4. Privacy & Permissions

- **No Accessibility service.** AirLoom does not request or use `AccessibilityService`.
- **No ADB or Shizuku.** No external debugging authorization, root, or Shizuku bridge is used.
- **No ads and no background telemetry.** There is no advertising SDK, analytics SDK, or telemetry upload path.
- **No account and no cloud business data.** Settings, pairing data, feeds, history, caches, and logs stay on the devices. Windows stores preferences and data under `%APPDATA%\AirLoom`, notification assets and caches under `%LOCALAPPDATA%\AirLoom`, and downloads under `%USERPROFILE%\Downloads\AirLoom` by default. Android uses app-private storage, `Download/AirLoom` for downloads, and `Pictures/AirLoom` when an image is explicitly saved to the gallery.
- **Encryption in transit.** iroh traffic is protected by QUIC/TLS; LAN, RFCOMM, and Wi-Fi Direct tunnels use per-connection ephemeral X25519 + ChaCha20-Poly1305. A relay never receives plaintext content.

The table below lists every `<uses-permission>` declared in `android/app/src/main/AndroidManifest.xml`.

| Permission | Scope / API | Purpose in AirLoom | Required |
| --- | --- | --- | --- |
| `INTERNET` | All supported versions | LAN, iroh P2P, and relay sockets | Yes |
| `ACCESS_NETWORK_STATE` | All supported versions | Detect connectivity, transport type, and metered status | Yes |
| `CHANGE_NETWORK_STATE` | All supported versions, normal permission | Bind/select networks for Wi-Fi Direct near-field links | No; Wi-Fi Direct only |
| `ACCESS_WIFI_STATE` | All supported versions, normal permission | Read Wi-Fi and Wi-Fi Direct state | No; near-field only |
| `CHANGE_WIFI_MULTICAST_STATE` | All supported versions, normal permission | Wi-Fi multicast state for local discovery; the current Kotlin code does not acquire a multicast lock directly | No |
| `FOREGROUND_SERVICE` | All supported versions, normal permission | Run the current keepalive foreground service | Yes, for the current keepalive service |
| `FOREGROUND_SERVICE_CONNECTED_DEVICE` | Android 14+, normal permission | `connectedDevice` foreground service type used by `TaskRemovalWatchService` | Yes, for that foreground type |
| `FOREGROUND_SERVICE_DATA_SYNC` | Android 14+, normal permission | `dataSync` foreground service type used by the keepalive service and as a fallback | Yes, for that foreground type |
| `POST_NOTIFICATIONS` | Android 13+, runtime permission | Show the keepalive foreground-service notification and transfer notifications | Optional; recommended for a visible keepalive notification |
| `CHANGE_WIFI_STATE` | All supported versions, normal permission | Create or join Wi-Fi Direct groups | No; Wi-Fi Direct only |
| `BLUETOOTH` | Android 9-11 (`maxSdkVersion=30`), normal permission | Classic Bluetooth / RFCOMM near-field links on older Android versions | No; near-field only |
| `BLUETOOTH_ADMIN` | Android 9-11 (`maxSdkVersion=30`), normal permission | Discover and manage Bluetooth on older Android versions | No; near-field only |
| `BLUETOOTH_SCAN` | Android 12+, runtime permission, `neverForLocation` | Scan BLE advertisements for nearby device discovery; not used to derive location | No; near-field only |
| `BLUETOOTH_CONNECT` | Android 12+, runtime permission | Connect to bonded devices and open RFCOMM sockets | No; near-field only |
| `BLUETOOTH_ADVERTISE` | Android 12+, runtime permission | Advertise the BLE presence and dynamic discovery token | No; near-field only |
| `NEARBY_WIFI_DEVICES` | Android 13+, runtime permission | Discover and connect Wi-Fi Direct peers | No; Wi-Fi Direct only |
| `ACCESS_FINE_LOCATION` | Runtime permission | Required by the Android Wi-Fi Direct framework on Android 9-12 and some OEM Android 13+ builds | No; Wi-Fi Direct only. Not used for location tracking. |
| `ACCESS_COARSE_LOCATION` | Runtime permission | Requested together with fine location for Wi-Fi Direct compatibility | No; Wi-Fi Direct only |
| `WAKE_LOCK` | All supported versions, normal permission | CPU wake lock for background work and dependent components; the current Kotlin code does not acquire one directly | No |
| `REQUEST_IGNORE_BATTERY_OPTIMIZATIONS` | All supported versions, normal permission | Battery optimization exemption flow; the current UI checks whitelist state and opens system app details instead of sending a direct request | No |
| `REQUEST_INSTALL_PACKAGES` | All supported versions, app-op permission | Open a downloaded APK in the system installer after the user allows unknown app sources; no silent installation | No |
| `RECEIVE_BOOT_COMPLETED` | All supported versions, normal permission | `BootReceiver` restores the light background bootstrap after boot or app update; it does not start the foreground service | No |
| `CAMERA` | Runtime permission | Scan the pairing QR code; the 6-digit code remains available as a fallback | No |
| `READ_MEDIA_IMAGES` | Android 13+, runtime permission | Select, preview, and share local images | No |
| `READ_EXTERNAL_STORAGE` | Android 9-12 (`maxSdkVersion=32`) | Legacy storage read for images and files on older Android versions | No |
| `WRITE_EXTERNAL_STORAGE` | Android 9 (`maxSdkVersion=28`) | Legacy storage write on Android 9 | No |
| `MANAGE_EXTERNAL_STORAGE` | Android 11+, special app access | Allow the PC to browse and transfer files in directories shared by the phone | No; required only for shared phone-directory browsing |

Additional user-granted special accesses are separate from the manifest list: **Notification Access** for the notification listener, **All files access** for shared-directory browsing, **Install unknown apps** only when opening a downloaded APK, and optional **battery optimization exemption**. Each can be granted or revoked independently.

> The current source uses a low-priority foreground keepalive service, so it does have an ongoing notification. If the notification channel is disabled, the service remains started, but Android and OEM task-management behavior still determine whether the process survives.

## 5. Installation & Quick Start

### System requirements

| Platform | Requirement |
| --- | --- |
| Windows | Windows 10/11 64-bit, WebView2 Runtime, and permission for `AirLoom.exe` through Windows Firewall on LAN/hotspot networks |
| Android | Android 10+ on `arm64-v8a` devices. Note: `android/app/build.gradle.kts` currently declares `minSdk = 28` (Android 9), while the official download page and website list Android 10+ as the supported baseline; Android 10+ is what this document and the badges use. |

### Packages

| Package | File | Description |
| --- | --- | --- |
| Windows installer | `AirLoom_0.1.0_x64-setup.exe` | Recommended. NSIS installer with shortcuts and a firewall inbound rule for `AirLoom.exe` on Private and Public profiles. |
| Windows standalone | `AirLoom.exe` | Single-file portable executable. No installer; if LAN or hotspot connections are blocked, allow it in Windows Firewall manually. |
| Android APK | `app-release.apk` | Release APK for `arm64-v8a` devices on Android 10+. |

File names include the current version (`0.1.0`) and may change in later releases. Download from the [official website](https://7zzzl.dev/#download) or [GitHub Releases](https://github.com/7zzzl/AirLoom/releases).

### Windows SmartScreen notice

The project does not configure a commercial code-signing certificate. On first launch, Windows may therefore show **Windows protected your PC** or **Microsoft Defender SmartScreen prevented an unrecognized app from starting**.

If the file came from the official website or this repository's Releases, click **More info**, then **Run anyway**. Verify the file against the SHA-256 checksum listed in the release notes, or build it from source. Do not disable SmartScreen globally for this warning.

### Windows Firewall and LAN access

- The NSIS installer creates an inbound allow rule named `AirLoom` for `$INSTDIR\AirLoom.exe` covering both Private and Public network profiles. The standalone executable does not create this rule during installation.
- At startup the desktop app checks for a matching inbound rule and prompts when one is missing; the one-click allow action needs administrator approval once. The temporary Wi-Fi Direct hotspot appears as a Public network, so both profiles matter.
- If the phone cannot discover the PC or transfers time out on the same Wi-Fi, allow `AirLoom.exe` in Windows Defender Firewall, confirm both devices are on the same subnet, and disable AP isolation or client isolation on the router. A VPN may also block LAN discovery or direct paths.

### Three-step quick start

1. **Install and open both ends.** Run the Windows installer or standalone executable, then install and open the Android APK. Allow the firewall rule when Windows prompts.
2. **Pair.** On the same LAN, let the devices discover each other; otherwise open the pairing screen on the PC and scan its QR code or enter the displayed 6-digit code on the phone. Accept Bluetooth prompts only if near-field links are wanted.
3. **Enable background collaboration.** Grant Notification Access and choose the apps to forward if needed. For phone-directory browsing, grant All files access. For more reliable background operation, allow unrestricted battery use or autostart in system settings. On Windows, add the directories the phone may browse.

## 6. Custom Relay

Use a custom or private relay when cross-network transfers are frequent, latency matters, or the free overseas public relay is slow. A custom relay changes only the relay endpoint; end-to-end encryption is unchanged and the relay still sees ciphertext only.

- **Windows:** open **Settings -> 设备与高级 -> 自定义中继地址（选填）**. Leave the field empty to use the official public relay set, enter `off` or `disabled` to disable relaying, or enter one or more comma-separated iroh Relay URLs. Saving restarts the core with the new relay configuration.
- **Android:** open **Settings -> 设备与高级 -> 高级设置 -> 网络与设备信息 -> 自定义中继地址**. Enter one `https://...` iroh Relay URL per line; only `http://` and `https://` lines are accepted. Leave it empty to use the default public relay. A toast confirms the address is saved, and the change takes effect after restarting the app.
- Configure the same relay on both devices when possible. The relay must speak the iroh relay protocol compatible with iroh 1.7.0.

```text
https://relay.your-domain.example
```

## 7. Tech Stack & Project Structure

| Layer | Technologies |
| --- | --- |
| Shared core (`core/`) | Rust 2021, `airloom-core`, iroh 1.7.0 (`tls-ring`), tokio, UniFFI 0.33, X25519, ChaCha20-Poly1305, HKDF/HMAC, SHA-256, `image`, `netdev` |
| Windows desktop (`desktop/`) | Tauri 2, Rust host, static HTML/CSS/JS frontend with no Node build step, WinRT Bluetooth/Wi-Fi Direct APIs, Win32 notifications/firewall/power APIs, Tauri autostart/dialog/global-shortcut/notification plugins |
| Android (`android/`) | Kotlin 2.2.10, Jetpack Compose Material 3 (BOM 2024.12.01), Android Gradle Plugin 9.5.3, Gradle 9.9.3, compile/target SDK 35, `minSdk 28`, NDK 27.0.12077973, `arm64-v8a`, JNA + UniFFI, CameraX + ML Kit barcode scanning, WorkManager |
| Website (`website/`) | Static HTML/CSS/JS with centralized release/download configuration in `website/config.js` |

```text
AirLoom/
├─ core/                       Rust shared core: protocol, pairing, sync, files, UniFFI, transports
│  ├─ src/transport/           iroh QUIC, LAN TCP, BLE, RFCOMM, Wi-Fi Direct, router
│  └─ tests/                   Loopback integration tests
├─ desktop/                    Tauri 2 Windows client
│  ├─ src/                     Static HTML/CSS/JS frontend
│  └─ src-tauri/               Rust host, NSIS hooks, icons, capabilities
├─ android/                    Kotlin + Jetpack Compose Android client
│  └─ app/src/main/            Manifest, Kotlin sources, resources, generated UniFFI bindings
├─ website/                    Official product and download page
├─ scripts/                    Optional legacy Android build helper scripts
├─ Cargo.toml                  Core workspace; excludes desktop/src-tauri
├─ README.md / README_EN.md    Simplified Chinese and English documentation
└─ LICENSE                     MIT License
```

## 8. Build from Source

### Windows desktop

Prerequisites:

- Windows 10/11 and WebView2 Runtime;
- Rust stable with the MSVC toolchain (`x86_64-pc-windows-msvc`);
- Visual Studio Build Tools with the **Desktop development with C++** workload and a Windows SDK;
- Tauri 2 CLI (`cargo install tauri-cli --version "^2" --locked`).

The desktop frontend is static HTML/CSS/JS with no Node.js or pnpm build step. The root Cargo workspace contains only `core` and excludes `desktop/src-tauri`, so run desktop commands from `desktop/src-tauri` or pass `--manifest-path`.

```powershell
cd desktop/src-tauri
cargo run
cargo tauri dev
cargo tauri build
```

From the repository root you can also run:

```powershell
cargo tauri build --manifest-path desktop/src-tauri/Cargo.toml
```

Release bundles are written under `desktop/src-tauri/target/release/bundle/nsis/` and `desktop/src-tauri/target/release/bundle/msi/`. Do not use `cargo run -p airloom-desktop` from the repository root.

### Android

Prerequisites:

- JDK 17 or newer (Android Studio's bundled JBR works);
- Android SDK Platform 35, Build-Tools 35.0.0, and NDK `27.0.12077973`;
- Rust stable with the `aarch64-linux-android` target and `cargo-ndk`;
- `cargo` and `cargo-ndk` available on `PATH`.

Set up the Rust target and Android environment if needed:

```powershell
rustup target add aarch64-linux-android
cargo install cargo-ndk
$env:JAVA_HOME = "C:\Program Files\Android\Android Studio\jbr"
$env:ANDROID_HOME = "$env:LOCALAPPDATA\Android\Sdk"
$env:ANDROID_SDK_ROOT = $env:ANDROID_HOME
```

Build with the Gradle wrapper from `android/`:

```powershell
cd android
.\gradlew.bat assembleDebug
.\gradlew.bat assembleBeta
.\gradlew.bat assembleRelease
```

Gradle's `preBuild` task automatically runs three Rust steps, so no manual `cargo` call is required:

- `buildRustHostLib`: runs `cargo build --features cli` in `core/` to produce the host library for binding generation.
- `generateUniffiBindings`: runs `uniffi-bindgen` to regenerate `android/app/src/main/java/uniffi/airloom_core/airloom_core.kt`.
- `buildRustJni`: runs `cargo ndk -t arm64-v8a -o android/app/src/main/jniLibs build --release` to produce `libairloom_core.so`.

APK outputs are under `android/app/build/outputs/apk/`:

| Variant | APK | Application ID | Signing |
| --- | --- | --- | --- |
| `debug` | `debug/app-debug.apk` | `com.airloom.app` | Local debug key |
| `beta` | `beta/app-beta.apk` | `com.airloom.app.beta` | Debug key; installs alongside release |
| `release` | `release/app-release.apk` | `com.airloom.app` | Release keystore only |

Release signing reads `storeFile`, `storePassword`, `keyAlias`, and `keyPassword` from the gitignored `android/keystore.properties`, or the environment variables `QINGLUO_RELEASE_STORE_FILE`, `QINGLUO_RELEASE_STORE_PASSWORD`, `QINGLUO_RELEASE_KEY_ALIAS`, and `QINGLUO_RELEASE_KEY_PASSWORD`. Without release signing material, the release variant does not fall back to the debug key. Never commit the keystore or properties file.

### Tests

```powershell
cargo test
cd desktop/src-tauri
cargo test
```

The root command covers the shared Rust core; the desktop command covers the Windows host. `scripts/build-android.ps1` and `scripts/build-android.sh` are legacy helpers; the Gradle tasks above are the source of truth.

## 9. FAQ & License

### Frequently asked questions

**Does AirLoom need Accessibility, ADB, or Shizuku?**

No. It does not declare or use an Accessibility service, does not require ADB, and does not use Shizuku or root. Notification access, camera, nearby-device/Wi-Fi permissions, storage access, and notification permission are requested only for their corresponding features.

**Why does Android ask for location permission?**

Android's Wi-Fi Direct framework requires precise location permission on Android 9-12 and still checks it on some OEM Android 13+ builds. AirLoom uses it only to create a Wi-Fi Direct group; it does not provide location features or location tracking. If you deny it, LAN and iroh paths remain available.

**How does background keepalive work?**

The current Android build uses a low-importance foreground service (`TaskRemovalWatchService`) with a silent, lock-screen-hidden notification, together with WorkManager jobs, notification-listener rebinding, network watchers, and a boot/update receiver. The notification channel can be disabled in system settings. If the process is still killed, allow autostart and unrestricted battery use in the OEM's app settings.

**Why is cross-network transfer slow?**

The free public iroh relays are overseas, so latency and throughput depend on that link. The relay only forwards ciphertext and does not reduce end-to-end encryption. Use the same LAN or hotspot when possible, or configure a private/custom relay.

**Windows cannot see the phone or LAN transfers time out. What should I check?**

Allow `AirLoom.exe` through Windows Defender Firewall for Private and Public networks, confirm both devices are on the same LAN, disable AP/client isolation on the router, and temporarily exclude AirLoom from VPN split tunneling or turn off the VPN. The installer adds the rule automatically; the standalone build requires a manual allow.

**Will a large transfer silently consume mobile data?**

No. Android keeps metered file transfers off by default for payloads above the 5 MiB default threshold and asks for confirmation, offering an explicit relay retry or a zero-traffic Wi-Fi Direct path. The desktop setting **允许使用移动数据传输文件** is also off by default.

**Where is local data stored?**

On Windows: `%APPDATA%\AirLoom`, `%LOCALAPPDATA%\AirLoom`, and the configured download directory (default `%USERPROFILE%\Downloads\AirLoom`). On Android: app-private storage, `Download/AirLoom`, and `Pictures/AirLoom` when saving an image to the gallery. Uninstalling the Windows installer can optionally remove local app data.

**Why is there a SmartScreen warning?**

The open-source release is not signed with a commercial code-signing certificate. Verify the download against the release checksum, then choose **More info -> Run anyway** only if you trust the source.

**Which Android version is supported?**

The official website and download page list Android 10+ on `arm64-v8a`. The current Gradle configuration declares `minSdk = 28` (Android 9), but Android 10+ is the documented support baseline.

### License

AirLoom is released under the [MIT License](LICENSE).

Copyright (c) 2026 7zzzl
