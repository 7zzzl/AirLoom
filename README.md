# AirLoom

纯本地、无云端业务服务器的 Windows ⇄ Android 跨网互联工具。第一期基于
[iroh](https://iroh.computer) 实现同一局域网满速直连与跨网 P2P 直连，不包含任何远程桌面功能。

```
core/       Rust 共享核心（airloom-core）：iroh 传输、双流协议、配对鉴权、文件服务、同步去重、UniFFI
desktop/    Tauri 2 Windows 桌面端（Rust 后端 + 静态单栏前端）
android/    Kotlin + Jetpack Compose Android 端（UniFFI 绑定 + 前台服务）
```

全局产品约束（浅色主题锁定、单栏布局、三态顶栏、电源互斥、路径安全等）固化在
[`SPEC.md`](SPEC.md)。

## Windows 桌面端

前置：Rust（MSVC toolchain）、WebView2（Windows 10/11 自带）、Tauri 2 依赖。

```bash
# 开发运行
cd desktop/src-tauri
cargo run

# 构建 debug 安装包（msi/nsis）
cd desktop/src-tauri
cargo tauri build --debug
```

桌面端使用系统托盘常驻、全局快捷键与开机自启，设置页可一键注册/卸载资源管理器右键菜单
（写入 HKCU，无需管理员权限）。

## Android 端

支持 Android 9（API 28）及以上，推荐 Android 14+（前台服务与后台剪贴板限制最完整）。
只打包 `arm64-v8a`。

前置：

- JDK 17+（Android Studio 自带 JBR 即可）
- Android SDK：`platforms;android-35`、`build-tools;35.0.0`
- Android NDK `27.0.12077973`
- Rust 目标 `aarch64-linux-android` 与 `cargo-ndk`

一次性准备：

```bash
rustup target add aarch64-linux-android
cargo install cargo-ndk
```

构建（自动编译 arm64-v8a `.so`、生成 Kotlin UniFFI 绑定、打包 APK）：

```powershell
powershell -ExecutionPolicy Bypass -File scripts/build-android.ps1
```

或手动：

```bash
export JAVA_HOME="C:/Program Files/Android/Android Studio/jbr"
export ANDROID_HOME="$LOCALAPPDATA/Android/Sdk"
export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/27.0.12077973"

cd core
cargo build --features cli
cargo run --features cli --bin uniffi-bindgen -- generate \
  --library ../target/debug/airloom_core.dll \
  --language kotlin --out-dir ../android/app/src/main/java
cargo ndk -t arm64-v8a -o ../android/app/src/main/jniLibs build --release

cd ../android
./gradlew assembleDebug
```

APK 输出：`android/app/build/outputs/apk/debug/app-debug.apk`。

> Android 端启动时会在 `AirLoomApp.onCreate` 调用 `NativeContext.initialize()`，
> 把 JVM 与 Application Context 交给 Rust 的 `ndk-context`。iroh 的 DNS resolver
> 需要通过 JNI 读取系统 nameserver；缺少这一步会出现
> `android context was not initialized` 并对配对造成影响。详见
> [`android/README.md`](android/README.md)。

### 手机端首次配置

1. **配对**：电脑端点击顶栏“配对”，手机端点击“未配对”区域扫码；配对成功后公钥写入信任列表，
   未授权节点一律拒绝。
2. **后台剪贴板**（三选一，设置页内）：
   - **Shizuku**（默认）：安装并启动 Shizuku，在本应用设置页授权；App 通过 Shizuku 授予
     `READ_CLIPBOARD` app-op，实现 Android 10+ 后台静默监听。重启后可能需重新授权。
   - **ADB 一次性授权**：设置页复制命令
     `adb shell appops set com.airloom.app READ_CLIPBOARD allow`，在电脑执行一次即可。
   - **仅手动分享**：不后台轮询，只用分享面板/应用内按钮手动发送。
3. **通知转发**：系统设置 → 通知使用权 → 允许 AirLoom；在应用设置页开启“接收手机通知”，
   可按应用勾选白名单（默认短信、微信、外卖等）。通知自带图片会随文字一起同步：电脑端在
   详情里可保存原图，手机端可“保存图片”到相册；图片不会写入剪贴板。
4. **文件互访**：授予“所有文件访问权限”（`MANAGE_EXTERNAL_STORAGE`），电脑可浏览手机
   Download/Pictures/Documents 等白名单目录。
5. **分享面板**：“复制到电脑”“发送到电脑”两个 Direct Share 入口固定在分享面板第一排；
   也可从任意应用分享文件，透明中转页会自动移交前台服务后退出。
6. **近场免配对连接**：授予“附近的设备”权限（Android 12+ 蓝牙、Android 13+ Wi‑Fi），
   电脑端会自动以 BLE GATT 外设广播；手机连上后顶栏显示“蓝牙”。打开文件卡时电脑按需开
   临时 Wi‑Fi Direct 热点，手机绑定直连网卡后显示“Wi‑Fi Direct”。这两项都不需要系统蓝牙
   配对，也不会申请定位权限；硬件不支持时自动留在 iroh，不会报错。
7. **保活**：允许通知、忽略电池优化，前台服务以 `dataSync|connectedDevice` 类型常驻并断线重连。

## 测试

```bash
cargo test
```

覆盖配对鉴权、剪贴板防回环、路径穿越拦截、缩略图生成、1 MB 分块断点续传、本地双节点
回环集成测试，以及三层选路、BLE 10 秒断线/分片重组与 Wi‑Fi Direct 3 秒回落/30 秒回收。

## 安全模型

- 配对载荷包含 NodeID、设备名与一次性配对码（默认 120 秒有效）；配对后仅信任列表内公钥。
- 文件访问全部经过路径规范化与白名单校验，拒绝 `../` 穿越。
- 文件传输按 1 MB 分块、逐块 SHA-256 校验并支持断点续传，不整文件读入内存。
- 默认使用 iroh 默认中继完成打洞；可在设置页填写自定义 `iroh-relay` 地址，也可完全禁用中继
  （仅同一局域网直连）。
- 无业务服务器；日志仅保存在本地，可在设置页导出。

## 当前限制

- Android 仅打包 `arm64-v8a`。
- 桌面端为静态前端（无 Node 构建步骤），Tauri CLI 仅用于打包安装程序。
