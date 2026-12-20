<div align="center">
  <img src="website/assets/icon.png" alt="轻络 AirLoom Logo" width="112" height="112" />
  <h1>轻络 AirLoom</h1>
  <p>面向 Windows 与 Android 的本地优先跨端协同工具：支持剪贴板同步、手机通知转发、无损传图与文件传输，并可在手机直览电脑共享目录，无需账号、不留存云端数据。</p>
  <p>
    <img alt="版本" src="https://img.shields.io/badge/version-0.1.0-4F46E5?style=flat-square" />
    <img alt="MIT 许可证" src="https://img.shields.io/badge/license-MIT-16A34A?style=flat-square" />
    <img alt="Windows 10/11" src="https://img.shields.io/badge/Windows-10%2F11%20x64-0078D4?style=flat-square&logo=windows&logoColor=white" />
    <img alt="Android 10+" src="https://img.shields.io/badge/Android-10%2B%20arm64-3DDC84?style=flat-square&logo=android&logoColor=white" />
  </p>
  <p>
    <a href="https://7zzzl.dev">官网</a> ·
    <a href="https://github.com/7zzzl/AirLoom/releases">Releases 下载</a> ·
    <a href="./README_EN.md">English</a> / <a href="./README.md">简体中文</a>
  </p>
</div>

## 1. 项目简介（Overview）

轻络（AirLoom）是一款面向 Windows 与 Android 的开源跨端协同工具。项目采用本地优先设计：无需注册账号，不运营业务后端，也不留存云端用户数据。两台已配对设备通过同一局域网或 iroh 加密 QUIC 连接通信，跨网络时优先尝试 P2P 打洞直连，直连受限时再回退到加密中继。

应用聚焦日常手机与电脑协同：剪贴板同步、手机通知转发、原图与原文件传输，以及在手机上浏览电脑共享目录。它不是远程桌面、屏幕串流、输入注入或无障碍自动化工具。

为保持升级与旧数据兼容，部分内部标识沿用 `AirLoom`，包括 `core/` 中的 crate 名称、Windows 二进制与数据目录，以及 Android 包名 `com.airloom.app`；面向用户的界面与品牌统一使用「轻络」。

## 2. 核心功能详解（Features）

### 2.1 剪贴板实时同步

- Windows 与 Android 之间支持**文本与图片**的双向剪贴板同步。Windows 会标记自身写入剪贴板的内容，Android 也维护自写抑制标记，避免同步内容被再次回传形成回环。
- Android 的自动读取限定在前台：窗口获得焦点时监听系统复制回调，回到前台时补读一次，符合 Android 10+ 对后台读取剪贴板的限制。后台主动发送提供快捷设置磁贴「同步剪贴板」、系统文本菜单「复制到电脑」以及通过系统分享发送内容到轻络。
- 无可用链路时，文本剪贴板会持久化到离线队列，最多保留 **200 条**，超出后淘汰最旧条目；重放条目携带稳定的消息 ID，用于去重与确认。图片在有可用链路时发送，不进入离线文本队列。协议上限为剪贴板文本 8 MiB、剪贴板图片 64 MiB。

### 2.2 手机通知转发

- 用户授予通知使用权并在白名单中勾选应用后，`NotificationListenerService` 会把通知标题、正文、应用图标与内嵌图片转发为 Windows 系统通知，并写入通知馈送列表。
- 常驻、前台服务与进度类通知会被过滤；子通知已到达时会抑制分组摘要；重复指纹会做短时去重，避免通知刷屏。
- 无近场链路时产生的新通知进入本地持久化队列，上限 **200 条**。队列会在近场链路重新连接或应用回到前台时补发；通知本身不会唤醒 iroh 连接。
- Windows 默认开启**全屏与游戏免打扰**（`notify_dnd_fullscreen`）。当系统报告忙碌、独占 D3D 全屏或演示模式，或前台存在覆盖整个显示器的非轻络无边框窗口时，通知仍会静默写入馈送列表，但不弹出系统横幅。

### 2.3 无损传图与文件传输

- 文件按原始字节传输，采用 **512 KiB** 分块（`CHUNK_SIZE = 512 * 1024`），每个分块携带 SHA-256 校验值并在接收端验证。
- 传输中断后可基于 `.airloom-part` 临时文件，从分块对齐的偏移位置断点续传；传输进度与传输历史会保留。
- Windows 支持拖放或文件选择上传、下载到设置的保存目录，以及图片复制与保存操作。Android 支持通过系统分享发送到电脑、选择文件发送、保存收到的文件，以及复制或保存收到的图片。
- **移动数据防误传保护**默认开启。在 Android 上，超过零流量阈值（默认 5 MiB，可通过「蓝牙直传上限」在 0 到 10 MB 之间调整）的载荷不会自动改走计费 iroh 链路，而是明确询问是否使用移动数据继续，或由用户选择改用中继；局域网与 Wi-Fi Direct 始终优先。桌面端提供对应的「允许使用移动数据传输文件」开关，同样默认关闭。

### 2.4 手机直览电脑磁盘

- Windows 只向已配对手机开放用户主动添加的共享根目录（以及应用出站目录）；未加入列表的磁盘位置不会被浏览。
- Android 端可实时浏览目录、查看 200 px 缩略图、在应用内预览远程图片与文本文件，并按需下载原文件。下载完成后，本地图片、文本与 PDF 可在应用内预览。手机授予存储访问权限后，Windows 同样可以浏览 Android 端开放的共享目录。
- 远程预览有明确上限：文本预览最多读取 256 KiB，图片预览最长边缩放到 1600 px；只有用户请求下载时才拉取完整文件。

### 2.5 轻量后台保活

- 当前 Android 源码以前台服务方式运行 `TaskRemovalWatchService`，声明 `connectedDevice|dataSync` 前台类型并使用 `START_STICKY`。常驻通知使用最低重要度渠道，静默、无振动、锁屏隐藏，内容为「轻络正在后台运行」。从最近任务划掉应用只会触发 `onTaskRemoved`，不会停止服务。
- 该通知渠道可以在系统设置中关闭，应用内提供「后台运行通知」入口跳转到渠道设置。实际后台存活仍受 Android 系统与厂商省电策略约束。
- 前台服务之外还配合多种系统标准机制：WorkManager 周期巡检（约 20 分钟一次）、一次性唤醒任务、通知监听重绑、网络/热点/亮屏监听，以及开机或应用更新后在用户解锁时恢复轻量后台初始化的 `BootReceiver`（不会在开机时启动前台服务）。

## 3. 多链路连接架构（Architecture & Connectivity）

Windows 与 Android 两端共用 Rust 核心 `airloom-core`：Windows 宿主直接依赖该库，Android 通过 UniFFI 与 JNI 加载同一核心。配对支持二维码载荷或 6 位一次性配对码，配对码默认有效期 **120 秒**；连续 5 次在线失败会使当前待配对码失效，失败尝试同时带退避与限流。

```mermaid
flowchart LR
    PC["Windows 桌面端<br/>Tauri 2 + airloom-core"]
    PHONE["Android 手机端<br/>Compose + UniFFI + airloom-core"]
    RELAY["iroh Relay（公共或自定义）<br/>仅转发密文"]

    PC <-->|"1. 局域网 / 个人热点 · TCP"| PHONE
    PC <-->|"2. 远程 P2P · iroh QUIC"| PHONE
    PC -.->|"3. 中继兜底 · 端到端加密"| RELAY
    RELAY -.-> PHONE
    PC -.->|"4. 近场辅助 · BLE / RFCOMM / Wi-Fi Direct"| PHONE
```

| 通道 | 底层传输 | 定位与适用场景 | 说明 |
| --- | --- | --- | --- |
| 局域网 / 个人热点（`LAN`） | 带认证的 TCP 隧道与加密多路复用帧；通过本地地址发现与配对信息交换地址 | 同网络下优先直连，延迟低，不受中继限速 | 局域网候选会排除蜂窝网卡与 VPN 虚拟网卡；Windows 防火墙需放行 `AirLoom.exe`。 |
| 远程 P2P 直连 | iroh 1.7.0，基于 QUIC/UDP 与 NAT 打洞 | 跨网络时只要打洞成功就优先使用 | 由 iroh QUIC 提供端到端加密，优先于中继尝试。 |
| 加密中继兜底（`Relay`） | 默认 iroh 公共中继集合，或用户填写的自定义中继地址 | 打洞受限时自动回退 | 底层端到端加密，中继只做密文转发。免费公共中继位于海外，延迟与速率受海外链路限制。App 内已支持配置自定义/私有中继；桌面端支持填写 `off` 关闭中继。 |
| 近场辅助通道（`BLE / Wi-Fi Direct`） | BLE 发现与控制信令、RFCOMM 隧道，以及按需建立的 Wi-Fi Direct 加密 TCP 隧道 | 近距离或无局域网环境下的辅助传输，以及零流量发送 | Android 是 BLE/RFCOMM 与 Wi-Fi Direct 的主动发起方，Windows 作为 Wi-Fi Direct 客户端加入；近场链路在线时在状态显示上优先于远程链路。默认 5 MiB 以下的小传输优先走蓝牙（Android 可在 0 到 10 MB 之间调整上限）。 |

局域网、RFCOMM 与 Wi-Fi Direct 共用同一套加密多路复用帧：每条连接生成新的临时 X25519 密钥对，通过 HMAC 认证 Hello，使用 HKDF-SHA256 派生双向密钥，并以 ChaCha20-Poly1305 加密数据帧。状态胶囊采用固定显示优先级：近场直连（Wi-Fi Direct）> 局域网 > 蓝牙 > 远程 P2P 或中继。

## 4. 隐私、安全与权限透明表（Privacy & Permissions）

- **不申请无障碍服务。** 不声明、不使用 `AccessibilityService`。
- **不需要 ADB 或 Shizuku。** 不使用调试授权、root、Shizuku 桥接或厂商私有保活接口。
- **无广告、无后台遥测。** 不集成广告 SDK、统计/分析 SDK，也不存在遥测上报通道。
- **无需账号、不留存云端业务数据。** 设置、配对数据、馈送、历史、缓存与日志均保存在本地设备。Windows 的偏好与业务数据位于 `%APPDATA%\AirLoom`，通知图标与缓存位于 `%LOCALAPPDATA%\AirLoom`，默认下载目录为 `%USERPROFILE%\Downloads\AirLoom`。Android 使用应用私有存储，下载文件默认保存到 `Download/AirLoom`，仅在用户明确保存图片到相册时写入 `Pictures/AirLoom`。
- **传输加密。** iroh 流量由 QUIC/TLS 保护；局域网、RFCOMM 与 Wi-Fi Direct 隧道使用逐连接临时 X25519 + ChaCha20-Poly1305。中继不会获得明文内容。

下表列出 `android/app/src/main/AndroidManifest.xml` 中声明的每一项 `<uses-permission>`。

| 权限 | 适用范围 / API | 在轻络中的具体用途 | 是否必需 |
| --- | --- | --- | --- |
| `INTERNET` | 全部支持版本 | 局域网、iroh P2P 与中继通信套接字 | 是 |
| `ACCESS_NETWORK_STATE` | 全部支持版本 | 检测网络连通性、传输类型与是否计费网络 | 是 |
| `CHANGE_NETWORK_STATE` | 全部支持版本，普通权限 | Wi-Fi Direct 近场建链时的网络绑定与选择 | 否，仅 Wi-Fi Direct 使用 |
| `ACCESS_WIFI_STATE` | 全部支持版本，普通权限 | 读取 Wi-Fi 与 Wi-Fi Direct 状态 | 否，仅近场使用 |
| `CHANGE_WIFI_MULTICAST_STATE` | 全部支持版本，普通权限 | 局域网发现所需的 Wi-Fi 多播状态；当前 Kotlin 代码未直接申请多播锁 | 否 |
| `FOREGROUND_SERVICE` | 全部支持版本，普通权限 | 运行当前保活前台服务 | 是，当前保活服务需要 |
| `FOREGROUND_SERVICE_CONNECTED_DEVICE` | Android 14+，普通权限 | `TaskRemovalWatchService` 使用的 `connectedDevice` 前台服务类型 | 是，该前台类型需要 |
| `FOREGROUND_SERVICE_DATA_SYNC` | Android 14+，普通权限 | 保活服务使用及回退的 `dataSync` 前台服务类型 | 是，该前台类型需要 |
| `POST_NOTIFICATIONS` | Android 13+，运行时权限 | 显示保活前台服务通知与传输通知 | 可选；推荐授予以显示保活通知 |
| `CHANGE_WIFI_STATE` | 全部支持版本，普通权限 | 创建或加入 Wi-Fi Direct 群组 | 否，仅 Wi-Fi Direct 使用 |
| `BLUETOOTH` | Android 9-11（`maxSdkVersion=30`），普通权限 | 旧版 Android 上的经典蓝牙 / RFCOMM 近场链路 | 否，仅近场使用 |
| `BLUETOOTH_ADMIN` | Android 9-11（`maxSdkVersion=30`），普通权限 | 旧版 Android 上的蓝牙发现与管理 | 否，仅近场使用 |
| `BLUETOOTH_SCAN` | Android 12+，运行时权限，`neverForLocation` | 扫描 BLE 广播以发现附近设备，不用于推断位置 | 否，仅近场使用 |
| `BLUETOOTH_CONNECT` | Android 12+，运行时权限 | 连接已配对设备并建立 RFCOMM 套接字 | 否，仅近场使用 |
| `BLUETOOTH_ADVERTISE` | Android 12+，运行时权限 | 广播 BLE 存在标记与动态发现令牌 | 否，仅近场使用 |
| `NEARBY_WIFI_DEVICES` | Android 13+，运行时权限 | 发现并连接 Wi-Fi Direct 对端 | 否，仅 Wi-Fi Direct 使用 |
| `ACCESS_FINE_LOCATION` | 运行时权限 | Android 9-12 及部分厂商 Android 13+ 系统要求 Wi-Fi Direct 建组时授予 | 否，仅 Wi-Fi Direct 使用；不用于定位功能或位置追踪 |
| `ACCESS_COARSE_LOCATION` | 运行时权限 | 与精确位置一并请求，兼容 Wi-Fi Direct 系统校验 | 否，仅 Wi-Fi Direct 使用 |
| `WAKE_LOCK` | 全部支持版本，普通权限 | 供后台任务与依赖组件按需保持 CPU 唤醒；当前 Kotlin 代码未直接持有唤醒锁 | 否 |
| `REQUEST_IGNORE_BATTERY_OPTIMIZATIONS` | 全部支持版本，普通权限 | 电池优化豁免流程；当前界面读取白名单状态并跳转系统应用信息页，未直接发送豁免请求 | 否 |
| `REQUEST_INSTALL_PACKAGES` | 全部支持版本，应用操作权限 | 用户允许未知来源后，将下载的 APK 交给系统安装器打开；不做静默安装 | 否 |
| `RECEIVE_BOOT_COMPLETED` | 全部支持版本，普通权限 | 开机或应用更新后由 `BootReceiver` 恢复轻量后台初始化，不启动前台服务 | 否 |
| `CAMERA` | 运行时权限 | 扫描配对二维码；也可改用 6 位配对码 | 否 |
| `READ_MEDIA_IMAGES` | Android 13+，运行时权限 | 选择、预览并分享本地图片 | 否 |
| `READ_EXTERNAL_STORAGE` | Android 9-12（`maxSdkVersion=32`） | 旧版 Android 上读取图片与文件 | 否 |
| `WRITE_EXTERNAL_STORAGE` | Android 9（`maxSdkVersion=28`） | Android 9 上的旧版外部存储写入 | 否 |
| `MANAGE_EXTERNAL_STORAGE` | Android 11+，特殊应用访问权限 | 允许电脑浏览并传输手机开放的共享目录 | 否；仅手机共享目录浏览需要 |

除清单权限外，还有若干由用户单独授予的特殊访问：通知使用权（通知监听服务）、所有文件访问（共享目录浏览）、安装未知应用（仅打开下载的 APK 时使用）以及可选的电池优化豁免。它们均可独立开启或关闭。

> 当前源码采用低优先级前台保活服务，因此确实存在一条常驻通知。关闭该通知渠道后服务仍保持已启动状态，但进程能否存活仍取决于 Android 与厂商的任务管理策略。

## 5. 下载与安装指南（Installation & Quick Start）

### 系统要求

| 平台 | 要求 |
| --- | --- |
| Windows | Windows 10/11 64 位、WebView2 Runtime；局域网或个人热点传输时需允许 `AirLoom.exe` 通过 Windows 防火墙 |
| Android | Android 10+ 的 `arm64-v8a` 设备。说明：`android/app/build.gradle.kts` 当前声明 `minSdk = 28`（Android 9），而官网与下载页把 Android 10+ 列为支持基线；本文档与徽章统一采用 Android 10+。 |

### 安装包类型

| 安装包 | 文件名 | 说明 |
| --- | --- | --- |
| Windows 安装版 | `AirLoom_0.1.0_x64-setup.exe` | 推荐。NSIS 安装向导，创建快捷方式，并为 `AirLoom.exe` 添加专用与公用网络的防火墙入站规则。 |
| Windows 单文件免安装版 | `AirLoom.exe` | 单文件绿色版，无需安装；若局域网或热点连接被拦截，需要手动在 Windows 防火墙中放行。 |
| Android APK | `app-release.apk` | 适用于 Android 10+ `arm64-v8a` 设备的正式版 APK。 |

文件名包含当前版本号（`0.1.0`），后续版本可能变化。请从[官网下载区](https://7zzzl.dev/#download)或 [GitHub Releases](https://github.com/7zzzl/AirLoom/releases) 获取安装包。

### Windows SmartScreen 提示说明

项目未配置商业代码签名证书，因此首次运行时 Windows 可能弹出「Windows 已保护你的电脑」或「Microsoft Defender SmartScreen 阻止了无法识别的应用启动」。

如果安装包来自官网或本仓库 Releases，请点击「更多信息」，再点击「仍要运行」。建议同时核对 Release 说明中的 SHA-256 校验值，或直接从源码构建。不要为此关闭系统的 SmartScreen 防护。

### Windows 防火墙与局域网放行

- NSIS 安装器会为 `$INSTDIR\AirLoom.exe` 创建名为 `AirLoom` 的入站允许规则，同时覆盖专用网络与公用网络。单文件免安装版不会在安装阶段自动创建该规则。
- 桌面端启动时会检查是否存在匹配的入站规则，缺失时提示用户放行；一键放行需要一次管理员授权。Wi-Fi Direct 临时热点会被 Windows 识别为公用网络，因此两个配置文件都需要覆盖。
- 若同一 Wi-Fi 下手机无法发现电脑或传输超时，请在 Windows Defender 防火墙中放行 `AirLoom.exe`，确认两台设备处于同一子网，并在路由器上关闭 AP 隔离或客户端隔离。VPN 也可能拦截局域网发现或直连路径。

### 三步快速配对流程

1. **安装并打开双端。** 运行 Windows 安装版或免安装版，并在 Android 上安装并打开 APK；Windows 弹出防火墙提示时允许放行。
2. **完成配对。** 同一局域网下等待设备自动发现；跨网络时在电脑端打开配对页，用手机扫描二维码或输入显示的 6 位配对码。仅在需要近场链路时按提示允许蓝牙权限。
3. **开启后台协同。** 如需通知转发，授予通知使用权并勾选要转发的应用；如需浏览手机共享目录，授予所有文件访问权限；如需更稳定的后台连接，可在系统设置中允许自启动与不受限制的电池使用。Windows 端添加允许手机浏览的目录。

## 6. 自定义中继服务器说明（Custom Relay）

当高频跨网传输、对延迟敏感，或免费海外公共中继速度不理想时，可以切换为自定义或私有 iroh 中继。自定义中继只改变中继节点地址，端到端加密保持不变，中继仍然只能看到密文。

- **Windows：** 打开「设置 → 设备与高级 → 自定义中继地址（选填）」。留空使用官方公共中继；填写 `off` 或 `disabled` 可关闭中继；多个地址以逗号分隔。保存后核心会按新配置重启。
- **Android：** 打开「设置 → 设备与高级 → 高级设置 → 网络与设备信息 → 自定义中继地址」。每行填写一个 `https://...` 格式的 iroh Relay 地址，只有 `http://` 与 `https://` 开头的行会被采纳；留空使用默认公共中继。保存后会提示「中继地址已保存，重启后生效」，重启应用后生效。
- 条件允许时建议双端配置同一中继。中继服务需兼容 iroh 1.7.0 的 relay 协议。

```text
https://relay.your-domain.example
```

## 7. 技术栈与目录结构（Tech Stack & Project Structure）

| 层级 | 技术栈 |
| --- | --- |
| 共享核心（`core/`） | Rust 2021、`airloom-core`、iroh 1.7.0（`tls-ring`）、tokio、UniFFI 0.33、X25519、ChaCha20-Poly1305、HKDF/HMAC、SHA-256、`image`、`netdev` |
| Windows 桌面端（`desktop/`） | Tauri 2、Rust 宿主、无 Node 构建步骤的静态 HTML/CSS/JS 前端、WinRT 蓝牙/Wi-Fi Direct API、Win32 通知/防火墙/电源 API、Tauri autostart/dialog/global-shortcut/notification 插件 |
| Android 端（`android/`） | Kotlin 2.2.10、Jetpack Compose Material 3（BOM 2024.12.01）、Android Gradle Plugin 9.5.3、Gradle 9.9.3、compile/target SDK 35、`minSdk 28`、NDK 27.0.12077973、`arm64-v8a`、JNA + UniFFI、CameraX + ML Kit 条码扫描、WorkManager |
| 官网（`website/`） | 静态 HTML/CSS/JS，版本与下载配置集中在 `website/config.js` |

```text
AirLoom/
├─ core/                       Rust 共享核心：协议、配对、同步、文件服务、UniFFI、传输层
│  ├─ src/transport/           iroh QUIC、局域网 TCP、BLE、RFCOMM、Wi-Fi Direct、路由器
│  └─ tests/                   回环集成测试
├─ desktop/                    Tauri 2 Windows 客户端
│  ├─ src/                     静态 HTML/CSS/JS 前端
│  └─ src-tauri/               Rust 宿主、NSIS 钩子、图标与能力权限
├─ android/                    Kotlin + Jetpack Compose Android 客户端
│  └─ app/src/main/            Manifest、Kotlin 源码、资源与生成的 UniFFI 绑定
├─ website/                    官网与下载页
├─ scripts/                    可选的旧版 Android 构建辅助脚本
├─ Cargo.toml                  核心 workspace；排除 desktop/src-tauri
├─ README.md / README_EN.md    简体中文与英文文档
└─ LICENSE                     MIT 许可证
```

## 8. 从源码构建（Build from Source）

### Windows 桌面端

前置环境：

- Windows 10/11 与 WebView2 Runtime；
- Rust 稳定版 MSVC 工具链（`x86_64-pc-windows-msvc`）；
- 安装「使用 C++ 的桌面开发」工作负载与 Windows SDK 的 Visual Studio Build Tools；
- Tauri 2 CLI（`cargo install tauri-cli --version "^2" --locked`）。

桌面端前端为纯静态 HTML/CSS/JS，不需要 Node.js 或 pnpm 构建。仓库根 `Cargo.toml` 的 workspace 只包含 `core`，并排除了 `desktop/src-tauri`，因此请进入 `desktop/src-tauri` 执行，或显式传入 `--manifest-path`。

```powershell
cd desktop/src-tauri
cargo run
cargo tauri dev
cargo tauri build
```

也可以在仓库根目录执行：

```powershell
cargo tauri build --manifest-path desktop/src-tauri/Cargo.toml
```

正式安装包输出到 `desktop/src-tauri/target/release/bundle/nsis/` 与 `desktop/src-tauri/target/release/bundle/msi/`。不要从仓库根目录执行 `cargo run -p airloom-desktop`。

### Android 端

前置环境：

- JDK 17 或更高版本（Android Studio 自带的 JBR 可用）；
- Android SDK Platform 35、Build-Tools 35.0.0、NDK `27.0.12077973`；
- Rust 稳定版、`aarch64-linux-android` 目标与 `cargo-ndk`；
- 确保 `cargo` 与 `cargo-ndk` 位于 `PATH`。

如环境变量尚未配置，可先执行：

```powershell
rustup target add aarch64-linux-android
cargo install cargo-ndk
$env:JAVA_HOME = "C:\Program Files\Android\Android Studio\jbr"
$env:ANDROID_HOME = "$env:LOCALAPPDATA\Android\Sdk"
$env:ANDROID_SDK_ROOT = $env:ANDROID_HOME
```

进入 `android/` 后使用 Gradle Wrapper 构建：

```powershell
cd android
.\gradlew.bat assembleDebug
.\gradlew.bat assembleBeta
.\gradlew.bat assembleRelease
```

Gradle 的 `preBuild` 任务会自动完成三步 Rust 构建，不需要手动执行 `cargo`：

- `buildRustHostLib`：在 `core/` 中执行 `cargo build --features cli`，生成用于绑定生成的主机动态库。
- `generateUniffiBindings`：执行 `uniffi-bindgen`，重新生成 `android/app/src/main/java/uniffi/airloom_core/airloom_core.kt`。
- `buildRustJni`：执行 `cargo ndk -t arm64-v8a -o android/app/src/main/jniLibs build --release`，生成 `libairloom_core.so`。

APK 产物位于 `android/app/build/outputs/apk/`：

| 变体 | APK 路径 | applicationId | 签名 |
| --- | --- | --- | --- |
| `debug` | `debug/app-debug.apk` | `com.airloom.app` | 本机 debug 签名 |
| `beta` | `beta/app-beta.apk` | `com.airloom.app.beta` | debug 签名，可与正式版共存 |
| `release` | `release/app-release.apk` | `com.airloom.app` | 仅使用正式 keystore |

正式签名从被 Git 忽略的 `android/keystore.properties` 读取 `storeFile`、`storePassword`、`keyAlias`、`keyPassword`，也可通过环境变量 `QINGLUO_RELEASE_STORE_FILE`、`QINGLUO_RELEASE_STORE_PASSWORD`、`QINGLUO_RELEASE_KEY_ALIAS`、`QINGLUO_RELEASE_KEY_PASSWORD` 提供。缺少正式签名材料时不会回退到 debug 签名。不要提交 keystore 或属性文件。

### 测试

```powershell
cargo test
cd desktop/src-tauri
cargo test
```

根目录命令覆盖共享 Rust 核心，桌面目录命令覆盖 Windows 宿主。`scripts/build-android.ps1` 与 `scripts/build-android.sh` 为旧版辅助脚本，当前构建以 Gradle 任务为准。

## 9. 常见问题（FAQ）与开源协议（License）

### 常见问题

**轻络需要无障碍服务、ADB 或 Shizuku 吗？**

不需要。应用未声明、未使用无障碍服务，不依赖 ADB，也不使用 Shizuku 或 root。通知使用权、相机、附近设备/Wi-Fi 权限、存储访问与通知权限均只用于对应功能。

**Android 为什么会申请位置权限？**

Android 的 Wi-Fi Direct 框架在 Android 9-12 上要求精确位置权限，部分厂商 Android 13+ 系统仍会校验。轻络只把它用于创建 Wi-Fi Direct 群组，不提供定位功能，也不做位置追踪。拒绝后仍可使用局域网与 iroh 链路。

**后台保活是如何实现的？**

当前 Android 版本使用低重要度前台服务 `TaskRemovalWatchService`（静默、锁屏隐藏的常驻通知），并配合 WorkManager 周期任务、通知监听重绑、网络监听以及开机/更新广播接收器。通知渠道可以在系统设置中关闭。如果进程仍被清理，请在厂商应用设置中允许自启动与不受限制的电池使用。

**跨网传输为什么速度较慢？**

免费公共 iroh 中继位于海外，延迟与吞吐受海外链路影响。中继只转发密文，并不会降低端到端加密强度。条件允许时请使用同一局域网或热点，或配置私有/自定义中继。

**Windows 看不到手机，或局域网传输超时怎么办？**

请在 Windows Defender 防火墙中为专用与公用网络放行 `AirLoom.exe`，确认两台设备在同一局域网，关闭路由器的 AP/客户端隔离，并检查 VPN 是否拦截局域网发现或直连；可将轻络加入 VPN 分应用白名单或暂时关闭 VPN。安装版会自动添加防火墙规则，免安装版需要手动放行。

**大文件传输会悄悄消耗移动数据吗？**

不会。Android 默认不为超过默认零流量阈值（5 MiB）的载荷自动启用计费网络传输，而是请求用户确认，并提供明确改用中继或使用零流量 Wi-Fi Direct 的选项。桌面端的「允许使用移动数据传输文件」同样默认关闭。

**本地数据存放在哪里？**

Windows：`%APPDATA%\AirLoom`、`%LOCALAPPDATA%\AirLoom` 以及设置的下载目录（默认 `%USERPROFILE%\Downloads\AirLoom`）。Android：应用私有存储、`Download/AirLoom`，以及明确保存图片到相册时的 `Pictures/AirLoom`。卸载 Windows 安装版时可选择一并清理本地应用数据。

**为什么会出现 SmartScreen 提示？**

开源版本未购买商业代码签名证书。请先核对 Release 校验值，确认来源可信后再点击「更多信息 → 仍要运行」。

**支持哪些 Android 版本？**

官网与下载页列出的支持基线为 Android 10+ `arm64-v8a`。当前 Gradle 配置声明的 `minSdk = 28`（Android 9），但对外文档与发布支持基线统一为 Android 10+。

### 开源协议

轻络基于 [MIT License](LICENSE) 开源。

Copyright (c) 2026 7zzzl
