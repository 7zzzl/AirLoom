> **历史归档说明（2026-12-18）**
>
> 本文件是项目早期设计基线，仅作历史追溯，**不再代表当前实现，也不是开发、验收或需求依据**。正文中关于常驻前台服务/通知、ADB/Shizuku、旧配对流程、1 MiB 分块、旧命名或旧构建方式的内容已被现行实现取代，均未在本说明下修改。
>
> 当前事实以 [README.md](README.md) 与磁盘源码为准：对外品牌为「轻络 (AirLoom)」，底层标识有意不变；Android 坚持零 ADB、零 Shizuku、零常驻通知/前台服务通知，不申请无障碍、不跳厂商私有 Activity，通过 `BackgroundBootstrap` 与四级标准 API 拉活（`stopWithTask=false` 的轻量 Service 及 `onTaskRemoved`、`NotificationListenerService` 重绑、普通 WorkManager、`BootReceiver`）；Windows 与 Android 支持 Iroh 默认公共中继（端到端加密）以及局域网、蓝牙、Wi-Fi Direct 链路；文件分块为 **512 KiB**；Android release 使用独立配置的正式签名，beta 为独立测试变体。

---

# AirLoom 规格说明（SPEC）

> 本文件是 AirLoom 的全局约束基线。任何代码、UI、配置与本文件冲突时，以本文件为准。
>
> - 项目：AirLoom —— 纯本地、无云端业务服务器的 Windows + Android 跨网互联工具
> - 第一期：基于 iroh 的「同局域网满速直连」与「远程 P2P 直连」
> - 明确排除：**不包含任何远程桌面（Remote Desktop / 屏幕串流 / 输入注入）代码、协议字段或预留字段**

---

## 0. 范围

| 期次 | 内容 |
| --- | --- |
| 第一期（当前） | 局域网直连、远程 P2P 直连、配对、剪贴板同步、通知同步、文件浏览与分块传输、缩略图 |
| 近场增强（当前） | 手机 BLE 动态暗号广播 + 电脑 WinRT 扫描、经典蓝牙 RFCOMM 控制通道（加密帧复用）、按需 Wi‑Fi Direct 高速通道、三层智能选路；Windows BLE GATT 外设已移除 |
| 后续（本文件仅约束边界） | 更多近场物理层；不得提前写入远程桌面相关内容 |

- 业务数据完全点对点传输，**不经过任何自建云端业务服务器**。
- 中继仅用于 P2P 打洞失败时的 QUIC 中继（iroh-relay），且必须可选、可自定义地址；中继不持久化业务内容。

---

## 1. 仓库结构（单仓 Monorepo）

```
AirLoom/
├─ Cargo.toml            # Rust workspace（当前 members = ["core"]）
├─ SPEC.md               # 本文件
├─ core/                 # airloom-core：Rust 共享核心（传输 / 协议 / 安全 / FFI）
├─ desktop/             # Tauri 2 桌面端（Windows）
│  └─ src-tauri/
└─ android/             # Kotlin + Jetpack Compose 客户端
```

- `desktop/` 与 `android/` 只通过 `airloom-core` 的公开 API / uniffi 绑定访问核心能力，不得复制核心逻辑。
- 核心不得依赖任何 UI 框架；桌面与 Android 之外的宿主也不得被硬编码。

---

## 2. 视觉主题（双端硬性约束）

### 2.1 纯浅色「悬浮卡片流」（强制）

- 双端**严格锁定为干净、高对比度的纯浅色界面**，采用统一的悬浮卡片流视觉语言。
- **彻底禁止深色模式**：不提供跟随系统深色主题的自动变暗行为；设置页**不提供深色模式切换选项**。
- 禁止出现 `prefers-color-scheme: dark`、Android `values-night`、Compose `isSystemInDarkTheme()` 相关变暗分支；系统为深色时界面必须保持完全相同的浅色。
- **严禁使用 Emoji 作为界面图标**；桌面端统一 Lucide 风格 1.75px 线宽 SVG，Android 统一 Material Rounded/Outlined 矢量图标。

### 2.2 基准色板与景深（双端统一）

| 语义 | 色值 |
| --- | --- |
| 画布背景（偏冷浅灰蓝） | `#ECEFF4` |
| 内容卡片 | `#FFFFFF` |
| 主文字 | `#111827` |
| 次要文字 | `#64748B` |
| 强调深炭黑 | `#18181B` |
| 科技蓝（链接 / 选中 / 投放态） | `#2563EB` |
| 极浅描边 | `rgba(15, 23, 42, 0.06)` |
| 在线绿 | `#22C55E` |
| 危险 | `#DC2626` |

- 内容卡片：大圆角 `16px` / `16dp`（Hero 与设置分组可用 `20px` / `20dp`）、`1px` 极细浅色描边、柔和弥散阴影（如 `0 10px 30px -12px rgba(15,23,42,.18)`）。
- 窗口/屏幕四周保留舒适呼吸边距；**彻底取消所有列表横向分割线**，以间距和卡片层次分组。

### 2.3 布局结构（双端统一）

- **竖向单栏极简悬浮界面**；取消左侧栏、底部标签栏与左右分栏。
- **顶部悬浮岛**：不做通栏白条。左侧独立悬浮胶囊承载三态设备状态；右侧独立悬浮胶囊（桌面：设置 + 极细竖线 + 最小化 + 关闭；Android：圆形设置按钮）。桌面端顶栏空白处为 `data-tauri-drag-region`。
- 设置入口位于右上角齿轮/悬浮圆钮，打开独立大圆角白底悬浮分组卡片设置页。
- 自上而下固定为：
  1. 顶部悬浮岛（三态，见 2.4）
  2. 「文件浏览与传输」Hero 卡：极浅蓝白质感/点阵底纹，左侧文件夹徽章，中间主副标题，右侧展开提示；点击**原地展开**完整文件浏览器（返回、面包屑、列表/缩略图切换、上传，悬停/长按操作），不跳页、不弹全屏；桌面拖入文件时整卡高亮浮起为蓝色虚线投放态。
  3. 动态卡片流：紧凑悬浮分段胶囊筛选（全部 / 剪贴板 / 通知）+ 清空。图片卡为大圆角画框预览 + 半透明分辨率标签与“复制原图”；通知卡使用真实应用图标（失败回退首字母徽章）+ 通知标题 + 最多 2 行正文，卡片标注“手机/电脑”来源；点击通知卡打开全文详情（桌面居中弹窗 / Android 底部抽屉，支持选中与显式“复制内容”），不再点击即复制；文字卡智能变形——4~6 位验证码放大为浅蓝数字胶囊（点击直拷）、链接渲染为带域名徽章与打开按钮的书签卡、普通文本最多 3 行自然淡出；空状态为两张错落叠加的极浅灰半透明虚拟卡片轮廓 + 简短说明。桌面悬停微浮 2px 并在右上角浮出操作图标胶囊，点复制变绿勾。
  4. 底部传输进度药丸：**仅在传输时**从底部中央浮出，含文件名、进度与暂停/取消，传完自动收起；空闲时完全不占位。

### 2.4 顶部悬浮岛三态（严格区分）

| 状态 | 指示点 | 文本 | 通道标签 | 交互 |
| --- | --- | --- | --- | --- |
| 未配对 | 虚线灰色点 | 「未配对」 | 无 | 显示「配对」按钮，触发扫码/被扫 |
| 已配对 · 在线 | 实心绿点 | 深色设备名（主文字色） | 显示（「局域网」「蓝牙」「Wi‑Fi Direct」或「远程 P2P」） | 点击可查看连接详情 |
| 已配对 · 待命 | 空心灰色圆圈 | 浅灰色设备名（次要文字色） | **隐藏** | **点击触发重连**；界面**绝不出现「未连接」字样** |

- 三态之外不得引入第四种状态展示（如「连接中…」以顶部栏第三态之外的文案出现）。
- 通道标签仅在「已配对 · 在线」时可见。
- 在线绿点带柔光晕；待命为空心灰圈；未配对为虚线灰点。悬停/点击反馈不得改变上述语义。

### 2.5 宿主窗口与系统栏（双端统一）

- Windows 桌面窗口：默认 `640×760`，最小 `540×640`，可缩放、居中启动；`decorations: false` 无边框自定义顶栏，强制 `Theme::Light`，背景 `#ECEFF4`。窗口拖动、最小化、隐藏到托盘、关闭均通过显式 Tauri 2 capability 授权。
- Android：Edge-to-Edge，`#ECEFF4` 画布铺满；状态栏与导航栏浅色背景、深色图标；强制 `MODE_NIGHT_NO`。
- 字体：桌面 `"Segoe UI Variable", "Segoe UI", "Microsoft YaHei UI", sans-serif`；数字/时间/速率使用 `tabular-nums`；滚动条极细。Android 使用系统默认无衬线字体并按 Material3 字阶。

---

## 3. Windows 电源设置（严格互斥、仅两项）

设置页电源区域**仅保留以下两项**，顺序固定、互斥：

1. **传输防止休眠**
   - 仅在文件传输期间生效；选项固定为 5 / 10 / 30 分钟空闲延迟（默认 10 分钟）。
2. **阻止系统休眠**
   - 允许息屏（屏幕可关闭），系统不进入睡眠。

底层实现约束：

- 必须使用 `PowerCreateRequest` + `PowerRequestSystemRequired`。
- **严禁**设置 `PowerRequestDisplayRequired`。
- 不得增加额外倒计时状态小字。
- 不得提供托盘「防休眠」开关。
- 两项互斥：任一时刻最多只有一个电源请求处于激活状态。

---

## 4. 核心架构（airloom-core）

### 4.1 分层

```
┌────────────────────────────────────────────┐
│ desktop (Tauri 2)      android (Compose)   │
├────────────────────────────────────────────┤
│ ffi/  uniffi 导出（异步方法 + 回调接口）      │
├────────────────────────────────────────────┤
│ node   会话编排 / 状态 / 事件                │
├──────────────┬──────────────┬──────────────┤
│ transport/   │ protocol/    │ files/ sync/ │
│ 智能选路      │ 1 字节分流   │ 安全与去重    │
│ iroh/BLE/WFD │ 帧编解码     │              │
└──────────────┴──────────────┴──────────────┘
```

### 4.2 传输抽象与三层智能选路（transport/）

- `iroh` 仍是广域/跨网 IP 传输；同局域网另有专用加密 TCP 通道（复用 WFD 的加密分帧，`ChannelKind::LocalLan`），与近场蓝牙（RFCOMM）组成双近场热备。Wi‑Fi Direct 作为按需高速近场链路保留，均由 `node` 编排。Windows 端不再运行 BLE GATT 外设；Android 不再作为 BLE 客户端扫描电脑，双方近场控制面统一为「手机广播（配对期广播配对标记，配对后广播动态暗号）+ 电脑扫描并拨通 RFCOMM」。配对采用两阶段：手机先经 iroh/局域网交换身份并写入应用信任，再由电脑发起系统蓝牙配对（见第 5 节）。
- **双近场热备与单路径选择**：专用局域网与近场蓝牙可同时在线；每条剪贴板/通知/文件消息只选择一条路径，优先级 **专用局域网 > 蓝牙**。近场蓝牙不再挂起而需等待 10 秒才唤醒 iroh：任一近场在线即关闭 `iroh` 会话并抑制自动重连。
- **三态连接机（详见 4.8）**：近场态（专用 LAN、蓝牙或 WFD 在线，iroh 关闭）→ 近场均不在线后进入 iroh 宽限态（5 分钟硬倒计时，同步活动不重置计时）→ 倒计时结束进入深度休眠态（完全断开并释放 iroh，停用后台 iroh 自动重连）。深度休眠只保留系统 Wi‑Fi/蓝牙恢复监听与本地剪贴板监听；Android 前台启动/ON_RESUME 可并行探测 iroh 与近场，先后成功者生效，近场成功立即关闭并行 iroh。
- 近场零流量规则：
  - 蓝牙链路（RFCOMM，加密帧与分片格式同 4.3）已认证且专用 LAN 不可用时，剪贴板文本、无图通知、WFD 握手信令与 **≤ 3 MB** 的图片/截图走蓝牙；
  - **> 3 MB** 的原图与文件通过显式 Wi‑Fi Direct（`Wi-Fi Direct 近场直连` 分享路由）或专用 LAN 传输，严格 0 流量；蓝牙关闭、未授权或未配对时，iroh 与 Wi‑Fi Direct 照常工作，互不阻塞；
  - 打开文件卡、拖入文件或浏览目录时调用 `prepare_high_speed_channel()` 预热 Wi‑Fi Direct；该接口幂等，且**不要求 BLE 已连接**：`prepare/offer/ready/abort` 信令优先经专用 LAN 控制面，其次蓝牙，最后才经 iroh 控制流（`0x07 WifiDirectSignal`，走 `0x01 Control` 流）；显式选择 WFD 路由时强制走 WFD，不被 LAN 在线状态抑制；
  - 建链超时统一为：Android 建组/入组与 Windows 组网/入组共享 **8 秒**端到端预算（`WFD_CONNECT_TIMEOUT` / `WFD_CLIENT_CONNECT`）、TCP 握手 **5 秒**、核心路由等待 **8 秒**、整体上限 **20 秒**；若当前 iroh 已判定同局域网直连（`Lan`），普通预热直接走局域网，不拉起 WFD；
  - 高速通道空闲 **15 秒**自动断开并释放网卡/热点。
- 近场蓝牙控制面（第二期）：
  - 动态暗号（配对后）：基于双方静态 ECDH 共享密钥 + 15 分钟时间窗口，`HMAC-SHA256(b"AIRLOOM-NEARBY-TOKEN/1" || window_start_be)` 截断 **10 字节**；校验端接受当前及前后 **±1** 个窗口，防时钟微小偏差。
  - 配对标记（配对期）：`HMAC-SHA256(key = 6 位配对码, msg = b"AIRLOOM-PAIR-MARKER/1" || window_start_be)` 截断 **10 字节**，30 秒窗口；手机在配对码有效且 PairingDialog 等待期间广播配对标记，电脑端接受前后 ±1 窗口。二维码阶段 1 消费配对码后，电脑仅在本次配对会话中保留会话码以继续识别配对标记，配对结束即清除；手机配对成功或取消即恢复广播动态暗号。
  - Android 在广播中只携带 10 字节标记/暗号（Service Data 优先，超长退化 Manufacturer Data 0xFFFF），**严格零明文**（不含设备名、用户信息或 “AirLoom” 字样），每 15 分钟（标记每 30 秒）轮换；RFCOMM 连上即暂停广播，断开后 3 秒恢复。
  - Windows 使用 WinRT `BluetoothLEAdvertisementWatcher` 扫描：未配对或配对弹窗打开期间暂停后台自动重连，电脑不得在手机扫码前发起蓝牙连接；配对弹窗只被动监听配对标记并记录广播来源 BLE 地址，命中后不拨号，等待阶段 1 的网络身份交换完成。配对结束后命中动态暗号（RSSI ≥ -80 dBm）才按防抖冷却（失败冷却 30 秒，重试退避 5/15/45/60 秒）自动拨通 RFCOMM；连接期间暂停扫描。
  - RFCOMM：Service UUID 固定为 `8f0a2c9d-4b6e-4f1a-9e2d-7c5b3a1d0e64`。二维码配对路径在阶段 1 已写入应用层信任，阶段 2 由电脑调用 WinRT `DeviceInformationPairing.PairAsync` 发起系统蓝牙配对（优先使用手机经典蓝牙地址，即 QR 中的 `bt_mac`；无法取得时使用配对广播捕获的 BLE 地址）；每次尝试等待 **5 秒**，总等待上限 **30 秒**，无响应自动重试并继续等待，超时不视为应用配对失败。手机在阶段 2 临时允许「可被发现」并广播可连接的配对标记，等待系统配对弹窗确认。手工输入 6 位配对码（没有二维码网络地址）时，电脑扫描到手机配对标记后同样先调用 `PairAsync`，再走兼容的 RFCOMM 配对引导交换（`bt_pair`/`bt_pair_ok`）写入信任。电脑记录广播来源地址后经 `BluetoothDevice::FromBluetoothAddressAsync` + SDP 找到 AirLoom Service UUID（缓存记录优先、必要时刷新），地址路径失败才回退到枚举系统已配对设备（Windows 的 `GetDeviceSelectorFromPairingState(true)` 可能完全不返回已绑定手机）。Android 挂起加密的 `listenUsingRfcommWithServiceRecord` 被动监听；Windows 用 `BluetoothEncryptionAllowNullAuthentication` 打开串流。随后在本地尚无该对端信任时进行**配对引导交换**（见第 5 节）：4 字节大端长度前缀的 `bt_pair`/`bt_pair_ok` JSON 帧，双方核对同一个 6 位配对码后写入信任列表并设置 iroh 重连目标；成功后进入既有 BtLink 加密帧流（Hello 双向 proof，静态 ECDH 派生 ChaCha20‑Poly1305 密钥）；未配对设备即使拨通也会在引导帧或帧层认证失败。断线按 1/3/10/30 秒退避重连，同一时刻只保留一条有效连接。
- 近场分片与安全（RFCOMM 流同样适用）：
  - 单包有效载荷按协商 MTU（通常 247–512）分片，核心使用 12 字节头 `[magic 0xA7][flags][msg_id u32][index u16][total u16][len u16]`；
  - 分片层支持乱序、重复、过期丢弃与 64 KiB 上限，重组后仍是现有 `Control` 协议消息；
  - 复用现有 Ed25519 身份与信任列表：双方由静态 ECDH 派生 ChaCha20‑Poly1305 会话密钥，Hello 带双向 proof；未配对设备无法建立近场控制链路。
- Wi‑Fi Direct 协商：
  - Android 侧作为建组方生成一次性 `ssid`、随机 `passphrase`、`host_ip`、`port`（**47822**，与专用 LAN 47821 分离）、`token`、`expires_ms`；凭证通过当前可用控制通道按 **专用 LAN > 蓝牙 > iroh** 优先级下发，前两条未连接时允许临时经 iroh 发送。Windows 作为兼容回退仍可用 `WiFiDirectAdvertisementPublisher` LegacySettings 建组（仅旧版 Android），新流程由 Windows 作为客户端加入 Android 群组；
  - `host_ip`/`port` 是加入目标；Android 作为群主时以 `WifiP2pInfo.groupOwnerAddress` 写入 `host_ip`，Windows 旧版群主时直接使用 `offer.host_ip`，不强制要求两者相等；Android 客户端必须将 Socket 绑定到 P2P `Network`（`Network.getSocketFactory()` / `bindSocket()`）；Android 群主在 `0.0.0.0:47822` 监听；严禁回落到 5G；
  - Windows 端默认以客户端身份加入 Android 群组：读取 `WifiDirectOffer` 后保存当前 WLAN profile，临时创建并连接 WPA2-PSK/AES profile 到 `offer.ssid`，拨号 `offer.host_ip:offer.port`；建链结束、失败或空闲 15 秒后恢复原 Wi-Fi 并删除临时 profile。旧的 `WiFiDirectAdvertisementPublisher` 主机路径保留为兼容回退（仅旧版 Android），监听 `0.0.0.0:47822`（不写死 `192.168.137.1`），不静默提权修改系统防火墙；
  - 双方连接后先做 token 探针，成功才上报 `WifiDirectReady`；失败上报具体原因并回落；
  - **WFD 数据面**：token 校验通过后，双方把同一条 TCP Socket 持续交给 `WfdConnection`；帧格式为 `AWF1` 头 + ChaCha20‑Poly1305，密钥由 BLE 会话密钥派生，`stream_id` 复用现有双向流语义，直接承载 `0x02 Data`（文件分块、目录/缩略图、原图、带图通知），不再经过 iroh；
  - **严格零流量阀门**：文件或图片大于 **3 MB** 时，`data_conn_for(total)` 只接受 WFD 或同局域网直连；处于跨网且 WFD 建立中时最多等待 **8 秒**，**绝不自动偷跑 iroh 移动流量**；超时或 `WFD_UNSUPPORTED` 时返回 `WFD_ZERO_TRAFFIC_TIMEOUT` / `WFD_UNSUPPORTED` 错误，由 UI 给出明确失败原因与「改用中继发送」手动确认（`push_file_over_relay`）；设置中「允许使用移动数据传输文件」默认关闭，开启后大文件才允许回落 iroh；
  - 小文件/剪贴板/目录/缩略图沿用短等待（3 秒）后回落 iroh，不属于大文件阀门管辖；
  - 本阶段**不实现**传输中途 `TransportSwitch` 切流；WFD 传输中途断开即按失败上报，由用户确认后改用中继；
  - WFD 空闲 **15 秒**、收到关闭指令（`abort` 信令）或蓝牙断开时关闭 Socket、停止热点/拆除群组并释放网卡；手机侧收到 `WifiDirectOffer` 后若正在传输则复用现有通道，避免重复建链。
- 能力要求：基于 NodeID 识别对端；扫码配对载荷含可选地址与中继；持久化信任列表并拒绝未授权连接；支持自定义 iroh-relay；上报 `局域网/蓝牙/Wi‑Fi Direct/远程 P2P` 与在线/待命状态。

### 4.3 双流二进制协议（protocol/）

- 基于 QUIC 多路复用；**每条逻辑消息独立双向流**。
- 每个流的第 1 字节为 `StreamType`：
  - `0x01 Control`：心跳、UTF‑8 文本剪贴板、通知、暂停/取消控制；
  - `0x02 Data`：无损原图（区分「写入剪贴板」与「保存文件」）、目录列表、200px 缩略图、1 MB 分块文件流。
- 帧格式：`[StreamType u8][MsgKind u8][u32 LE 长度][payload]`；文件块帧 payload = `[SHA-256 32B][块数据]`。
- 协议版本常量与 ALPN（`airloom/1`）固定，未知 MsgKind 必须安全拒绝而不是崩溃。
- 近场控制面在帧之前增加分片头（见 4.2），`msg_id` 单调递增，单条逻辑消息上限 64 KiB；同一 `msg_id` 的重复分片直接丢弃。
- 近场控制消息：`WifiDirectOffer` 携带一次性直连凭据；`prepare` 请求对端预热高速通道；两者只能出现在已认证链路中。iroh 控制消息 `0x07 WifiDirectSignal`（`WfdSignal { kind: prepare|offer|ready|abort, request_id, offer?, reason? }`）与近场蓝牙 JSON 信令（`{"t":"wfd_signal","kind":..,"request_id":..,"reason":..}`）承担同一职责；双方仍校验消息来源已配对/在线。
- 近场蓝牙 JSON 载荷统一携带 `msg_id`（16 字节随机数的 32 位十六进制）：`text` / `notify` / `img` / `offer` / `wfd_signal` / `prepare` / `ping`；`img` 载荷为 `{"t":"img","msg_id","name","format","data_b64"}`，仅用于 **≤ 3 MB** 的图片与截图；iroh 侧对应消息（文本剪贴板、通知、WFD offer）同样携带 `msg_id`，接收端去重见 4.4。

### 4.4 同步防错（sync/）

- 剪贴板：SHA‑256 防回环去重，**3 秒 TTL**；写入远端内容前先登记哈希，避免「收到 → 写剪贴板 → 又被本地监听发出」的回环。
- 通知：**2 秒滑动窗口**去重，键为 `包名 + 标题 + 正文 + 图片指纹`（无图时保持原键）。
- 跨通道消息去重：RFCOMM 与 iroh 可能同时在线，同一条剪贴板/通知/WFD offer 可能双通道到达；两端按 `msg_id` 做接收端去重（TTL 10 分钟，容量上限 512/1024 条），已有内容哈希去重作为无 `msg_id` 时的兜底，确保绝不重复弹窗或重复写入剪贴板。
- 通知噪声控制：手机端先过滤前台服务常驻、正在进行、分组摘要、进度类通知，并在设置页「通知诊断」记录被过滤的应用与原因；默认转发全部应用，可在白名单模式中限定应用。双端动态流都保留通知标题、正文、来源与真实图标；电脑端仅在在线时接收，手机端始终本地留存。

### 4.5 安全文件服务（files/）

- 所有目录与读写请求先做路径规范化校验：
  - 拒绝绝对路径、`..` 父目录组件、Windows 盘符/UNC 前缀；
  - 仅限访问配置的白名单目录（root alias → 本地路径）；
  - 规范化后必须仍在白名单根内（符号链接逃逸同样拦截）。
- 浏览图片目录时按需生成 **200px 缩略图**（等比，最长边 200）。
- 大文件必须 **1 MB 分块流式读写**，逐块校验 SHA‑256，支持断点续传（`.part` 文件按块对齐续传），**严禁整文件读入内存**。

### 4.6 日志与绑定（ffi/）

- 内置**环形诊断日志**（默认 1000 条，线程安全），提供导出文本接口。
- 通过 `uniffi` 导出异步方法与回调接口，供 Android 调用；FFI 层只做编排与 JSON 编解码，不复制业务逻辑。

### 4.7 近场宿主职责

- Windows：
  - 不再运行 BLE GATT 外设与 `BluetoothLEAdvertisementPublisher`；改用 WinRT `BluetoothLEAdvertisementWatcher` 轻量扫描手机广播：未配对或配对弹窗打开期间停止后台自动重连，绝不主动拨号。配对弹窗打开时只监听手机配对标记（`pairing_marker_matches`，接受前后 ±1 个 30 秒窗口），命中后记录广播来源 BLE 地址但不拨号，等待阶段 1 网络身份交换完成；随后按阶段 2 调用 `DeviceInformationPairing.PairAsync`（每个候选等待 **5 秒**、总等待上限 **30 秒**，`Paired`/`AlreadyPaired` 视为成功，超时自动重试）。不再要求用户打开 Windows 蓝牙设置。配对完成后才匹配动态暗号（见 4.2，RSSI ≥ -80 dBm）并自动拨通 RFCOMM；连接期间暂停扫描，断开后按 5/15/45/60 秒退避恢复；蓝牙不可用或扫描失败时静默降级到 iroh 并写诊断，不弹错误，也不阻塞配对或 WFD；
  - 二维码只展示不扫描：配对二维码载荷为 v1 `airloom://pair/v1/...`（`node_id`、`device_name`、`pair_code`、`relay_url`、`direct_addresses`、`bt_mac`、`generated_ms`），包含电脑局域网直连地址、iroh 节点信息、蓝牙地址与配对码；`pairing_payload`/`refresh_code` 生成 v1 载荷并开启配对会话。配对弹窗只保留二维码、可点击复制的 6 位配对码与阶段提示，不显示 Windows 设置指引、系统蓝牙设置按钮或 Win32/BLE/RFCOMM 调试行；状态按 `waiting_scan` → `exchanging` → `bluetooth` → `done` 显示「等待扫码」「正在交换信息」「请在弹窗确认蓝牙配对」，关闭弹窗即取消会话；
  - RFCOMM 拨号优先用手机广播来源地址（`bt().phone_addr`，来自 `BluetoothLEAdvertisementReceivedEventArgs::BluetoothAddress`）与二维码中的 `bt_mac`，经 `BluetoothDevice::FromBluetoothAddressAsync` + SDP 找到 AirLoom Service UUID；地址路径失败才回退为枚举系统已配对经典设备（`GetDeviceSelectorFromPairingState(true)` + 缓存 SDP 优先、单个设备 SDP 失败直接跳过），因为 Windows 的已配对列表在真机上可能完全不返回已绑定手机；`StreamSocket` 须以 `BluetoothEncryptionAllowNullAuthentication` 加密连接；若本地尚无已信任对端，则先通过 4 字节大端长度前缀发送 `bt_pair` 引导帧并读取 `bt_pair_ok` 回复（等待 **30 秒**），`bt_pair_accept` 验证配对码后才调用 `bt_attach(MTU, Some(phone_node_id))` 写入客户端 Hello；另有 `--bt-probe` 诊断模式（已配对设备/服务与 8 秒 BLE 扫描，写临时文件）供真机排障；
  - 默认以客户端身份加入手机群组（见 4.2）：保存当前 WLAN profile，临时加入 `offer.ssid`，连接 `offer.host_ip:offer.port` 并在 8 秒预算内完成 token 握手；断开/失败/空闲 15 秒后恢复原 Wi-Fi 并删除临时 profile；旧的 `WiFiDirectAdvertisementPublisher` 主机路径保留为旧版 Android 的兼容回退，监听 `0.0.0.0:47822`（不写死 `192.168.137.1`），不静默提权改防火墙；
  - 主机（旧版回退）不因 WFD AP 已启动就上报“就绪”，只有 token 校验并完成 `wfd_attach` 后才置为 `WifiDirect` 通道。
- Android：
  - 权限按版本补齐：近场蓝牙 `BLUETOOTH_ADVERTISE`（Android 12+ 广播必需）、`BLUETOOTH_SCAN`/`BLUETOOTH_CONNECT`（`neverForLocation`），Android 11 及以下回退 `BLUETOOTH`/`BLUETOOTH_ADMIN`；WFD 在 Android 13+ 需 `NEARBY_WIFI_DEVICES`（`neverForLocation`），Android 12 及以下需 `ACCESS_FINE_LOCATION`（Android 10/11 同时要求定位服务开启）；运行时由 `MainActivity` 启动时逐项请求，缺失即以 `WFD_UNSUPPORTED` 上报；蓝牙权限缺失只影响近场蓝牙，不影响 iroh 与 WFD；
  - 首次打开 App 时以浅色引导卡说明近场蓝牙用途（靠近自动 0 流量同步、免流量传文件、广播不含明文），用户确认后再请求蓝牙权限；拒绝则不自动重试；设置页不再提供蓝牙行，配对入口即权限入口（配对时缺权限给出明确提示）；
  - 前台服务类型：`dataSync|connectedDevice`；首次启动组合类型因权限尚未授予被拒时，临时回退 `dataSync`，权限授予后恢复组合类型；
  - 前台服务内低功耗广播动态暗号（配对期改广播配对标记）并挂起加密 `BluetoothServerSocket`；RFCOMM 连上即暂停广播，断开后 3 秒恢复，退避 1/3/10/30 秒；接受连接后先读第一帧：若为 `bt_pair` 引导帧则调用 `bt_pair_answer` 校验配对码并回复 `bt_pair_ok`，再以 host 身份 `bt_attach(MTU, None)` 等待客户端 Hello；否则直接作为 BtLink 帧喂给 `bt_feed`；
  - Wi‑Fi Direct 默认由 Android 建组：`on_wifi_direct_prepare` 后用 `WifiP2pManager.createGroup` + `WifiP2pConfig.Builder` 自定义 `networkName`/`passphrase`，API 29+ 首选 `GROUP_OWNER_BAND_5GHZ`，在共享 8 秒预算内失败后回退 `GROUP_OWNER_BAND_AUTO`（API 28 用遗留 `createGroup` 默认频段）；成功后读取 `groupOwnerAddress`、群组频率与密码，更新 `WifiDirectOffer` 并在 `0.0.0.0:47822` 监听；旧 Windows 主机路径下仍保留作为客户端加入的能力（`WifiNetworkSpecifier`，5 秒 TCP 握手）；连接必须绑定到该直连 `Network` 或群组接口，防止移动数据偷跑；
  - token 校验通过后 Socket 常驻：读线程把加密封装帧交给 `wfd_receive`，`on_wfd_chunk` 写回 Socket；15 秒无收发才关闭 Socket 并 `removeGroup`；传输中断立即 `wfd_detach`，大文件由零流量阀门暂停并等待用户确认改用中继。
- 双端都**不得**在主界面或设置页增加蓝牙开关、直连开关或设备扫描列表；状态只通过顶部悬浮岛通道标签体现。设置页仅保留「允许使用移动数据传输文件」（默认关闭）与设备名称等既有项，不再显示「蓝牙近场」行/配对按钮/诊断行；配对入口只在设备卡片与配对弹窗。

### 4.8 多通道热备、休眠与离线队列

- **专用局域网通道**：核心监听 TCP 47821（启动冲突时回退临时端口），用 `ALAN` Hello 交换 NodeID，复用 `WfdConnection` 的加密分帧；密钥由双方静态 ECDH 以 `airloom-lan-v1` 域派生，`ChannelKind::LocalLan`，状态标签仍为「局域网」。本机 IPv4 地址由 `netdev` 枚举所有已启用网卡（无默认路由时也能工作），配对载荷/信任记录/握手与 `bt_pair` 帧均携带 `lan_addrs`。双方同时监听并按信任列表拨号，重复连接按 NodeID 字典序收敛。
- **消息路径**：剪贴板文本、通知走 `LocalLan > RFCOMM > iroh`；图片与文件优先 `LocalLan`，小图可走 RFCOMM，大文件继续遵守 WFD 零流量阀门；显式选择 `Wi-Fi Direct 近场直连` 时只走 WFD，显式选择 `Iroh 远程发送` 时临时固定 iroh 路径（`iroh_share_override`），完成后恢复策略。每条消息携带唯一 `msg_id`，接收端按 4.4 幂等去重；批量回放使用 `ClipboardBatch`/`ClipboardAck`，重试不改变 `msg_id`。
- **连接三态**（Android 生命周期由 `set_app_foreground` 驱动；桌面端常驻、不计时）：
  - 近场态：专用 LAN、RFCOMM 或 WFD 任一路在线；关闭 iroh 会话并释放 endpoint，禁止后台自动重连。
  - iroh 宽限态：专用 LAN、蓝牙与 WFD 均不在线后才启用 iroh；进入时只启动一次 **300 秒硬倒计时**，任何同步/传输活动都不得续期或重置。Android 后台期间计时；前台可立即清除并并行探测。
  - 深度休眠态：倒计时到期后彻底断开并释放 iroh，停止 iroh 自动重连与后台拨号；只保留系统 Wi‑Fi/蓝牙恢复监听与本地剪贴板监听。前台恢复或显式分享路由可唤醒，近场一旦成功立即关闭 iroh。
- **离线剪贴板队列**：深度休眠/离线期间，手机捕获的文本写入 `filesDir/offline_clipboard_queue.json`（原子写入），按时间排序、**上限 200 条**、超出淘汰最旧，每条带稳定 `msg_id`；不唤醒 iroh。重新连上 LAN、蓝牙或 iroh 后按顺序分批回放并等待确认，确认项从队列删除。后台自动捕获的图片只允许专用 LAN，绝不回退 iroh。电脑端批量回放把全部条目写入历史流，但 Windows 剪贴板只写入**最新 1 条**（且遵守自动写剪贴板设置）。
- **系统分享路由**：Android 文件管理器/相册分享进入 AirLoom 时，若专用 LAN 在线则直接走 LAN、不弹选择卡；否则显示浅色简洁选择卡（无 Emoji）：顶部「共 N 个文件 · X MB」，两个按钮「Wi‑Fi Direct 近场直连」（副标题：零流量、高速）与「Iroh 远程发送」（副标题：远程可用、会消耗网络流量）。传输结束后恢复分享前的休眠/前台策略。

---

## 5. 配对与信任模型

配对采用两阶段：**阶段 1** 手机扫码后经局域网/iroh 与电脑交换身份并写入应用层信任；**阶段 2** 电脑发起系统蓝牙配对并建立近场链路。二维码路径不再要求用户打开 Windows 蓝牙设置；手动输入 6 位配对码（没有二维码网络信息）保留 BLE 配对标记 + 系统配对 + RFCOMM 引导的兼容路径。

1. 电脑端（未配对时）只展示、不扫描：二维码载荷 `airloom://pair/v1/<base64url-nopad(JSON)>`，JSON 为 `{"version":1,"node_id":"<电脑 NodeID>","device_name":"<电脑名>","pair_code":"123456","relay_url":..,"direct_addresses":[..],"lan_addrs":["<电脑局域网 IP>:47821"],"bt_mac":"AA:BB:CC:DD:EE:FF","generated_ms":<unix ms>}`；包含 iroh 直连地址、专用 LAN 监听地址、iroh 节点信息、电脑蓝牙地址与配对码，配对码有效期 120 秒，到期页面自动刷新换新码。
2. 一次性配对码为 6 位数字，**120 秒 TTL、单次有效**、常量时间比较；二维码路径在阶段 1 网络握手消费配对码，电脑仅在本会话内保留会话码用于继续识别手机的蓝牙配对标记，配对结束清除。
3. 手机端入口（扫码或手动输入 6 位配对码）：
   - **扫码路径**：解析并校验 v1 二维码，先设置本机蓝牙身份（蓝牙 MAC 尽力获取，另提供稳定 BLE 标识），再调用 `set_pairing_code(code)` 并以 `pair_with_text` 发起局域网/iroh 握手；手机端握手请求携带 `pair_code`、`bt_mac`、`ble_id`。电脑校验并消费配对码、写入/替换应用层信任、记录手机身份供阶段 2 使用；手机写入电脑信任与电脑蓝牙地址。**应用层配对成功即视为配对成功**，即使后续蓝牙未绑定也可经 iroh/局域网使用。阶段 1 成功后手机才申请「可被发现」并广播可连接的配对标记，展示「正在交换信息」/「请在弹窗确认蓝牙配对」等阶段提示。
   - **手动输入路径**：校验 6 位数字，申请「可被发现」，设置配对码并广播配对标记，等待电脑发起系统配对与蓝牙连接；此路径没有电脑网络地址，作为兼容路径。
4. 阶段 2（电脑侧）：阶段 1 收到手机蓝牙信息后，电脑按候选地址调用 WinRT `DeviceInformationPairing.PairAsync`：优先使用手机经典蓝牙地址（`bt_mac`），否则使用从配对标记广播捕获的 BLE 地址；每个候选最多等待 **5 秒**，总等待上限 **30 秒**，无响应自动重试；`Paired`/`AlreadyPaired` 视为系统配对成功。手机保持临时可被发现并广播可连接标记，等待系统配对弹窗确认。系统蓝牙超时或失败不撤销阶段 1 已建立的应用层信任，也不向用户显示 Windows 设置指引。手动输入路径下电脑先对手机配对标记做同样的 `PairAsync`，再进入兼容 RFCOMM 引导。
5. 近场链路：二维码路径在阶段 2 完成后，电脑按已保存手机地址/系统配对设备拨通加密 RFCOMM，因应用层已信任，跳过 `bt_pair` 引导直接建立 BtLink；若蓝牙未完成系统配对，则仅缺少近场通道，iroh/局域网配对仍可用。手动路径在 `PairAsync` 后拨通加密 RFCOMM，先做兼容的**配对引导交换**（4 字节大端长度前缀 + JSON）：
   - 电脑 → 手机：`{"t":"bt_pair","v":1,"code":"<电脑当前配对码>","node_id":"<电脑 NodeID>","device_name":"<电脑名>","relay_url":..,"direct_addresses":[..],"lan_addrs":[..]}`；
   - 手机 `bt_pair_answer` 校验 `code` 与本地配对码常量时间相等（不符即失败并断开），通过后把电脑写入信任列表、设置 iroh 重连目标，回复 `{"t":"bt_pair_ok","v":1,"code":"<同一配对码>","node_id":"<手机 NodeID>","device_name":"<手机名>","relay_url":..,"direct_addresses":[..],"lan_addrs":[..]}`；
   - 电脑 `bt_pair_accept` 用待配对码常量时间校验并一次性消费，写入手机信任与重连目标，得到手机 NodeID 作为 `bt_attach(MTU, Some(phone_node_id))` 的对端提示；等待配对引导回复的超时为 **30 秒**。
   - 之后进入既有 BtLink 加密会话（静态 ECDH + Hello 双向 proof），配对码不再参与链路认证。
6. 设备名同步：BtLink 就绪时双方自动经近场加密通道发送 `{"t":"name","device_name":"<名称>"}`；收到后更新信任列表中的设备名与设备卡片显示（`notify_peer_state`）。手机端默认设备名跟随系统蓝牙名（系统设备名/型号回退），用户未在 AirLoom 设置中覆盖时随系统变化；在设置页改名会立即调用 `set_device_name` 更新运行中的核心并经蓝牙同步给电脑。电脑端配对二维码中的名称取本机设备名（无法取得蓝牙名时回退为计算机名/AirLoom 设备名）。
7. 信任列表持久化为 `trusted_peers.json`（含 NodeID/公钥、设备名、最近 iroh 地址、最近 LAN 地址、配对时间、手机蓝牙地址），原子写入；设置 `state.reconnect` 后由连接策略决定建链路径，近场优先、iroh 仅在允许时拨号。重新配对时：电脑与手机在阶段 1 校验新配对码后自动清除旧的信任缓存并替换为本次对端（含新的蓝牙地址），避免旧密钥/旧蓝牙目标冲突；普通重连（无新配对码）保持不变。
8. 配对完成后手机端停止配对标记并恢复动态暗号广播；电脑配对弹窗在 `pairingDone`（阶段 1 应用信任或阶段 2 超时结束）后关闭，不再仅因信任列表出现而提前关闭；手机端在应用层配对成功后即使蓝牙未绑定也关闭弹窗并提示完成。配对失败/取消时清除配对码与配对标记，可重新扫码/输入重试。
9. 近场方向：电脑在阶段 2 主动调用 `PairAsync` 发起系统配对；Android 只被动监听 RFCOMM、在阶段 2 临时广播可连接配对标记，不主动 `createBond`。普通重连仍由电脑按地址/系统配对设备主动拨通，同一时刻只保留一条有效连接；不保留任何不加密 RFCOMM 回退。

---

## 6. 验收与测试

- `cargo test` 必须全部通过。
- 单元测试覆盖：配对 v1 二维码载荷编解码、v2 扫描载荷编解码与过期校验、配对标记窗口/±1 容差/错误码拒绝、`bt_pair` 引导帧往返与错误配对码拒绝、信任列表持久化与改名、剪贴板 3 秒防回环、通知 2 秒去重、路径穿越拦截、200px 缩略图、1 MB 分块与断点续传、环形日志。
- 近场测试覆盖：
  - 双近场热备与单路径优先级：专用局域网 > 蓝牙；LAN/蓝牙任一在线时 iroh 关闭且不自动重连，二者都断开才进入 5 分钟硬倒计时（同步活动不续期），到期释放 iroh 进入深度休眠；
  - 前台并行探测：iroh 与 LAN/蓝牙同时发起，近场先成功立即关闭 iroh；蓝牙不可用/未授权/未配对时 iroh 与 WFD 不受影响；
  - 离线剪贴板队列：时间顺序、上限 200、淘汰最旧、稳定 `msg_id`、原子持久化；重连任意通道后按序回放并仅移除已确认项；后台捕获图片只走专用 LAN；
  - 电脑批量回放：全部条目进入历史流，Windows 剪贴板仅写入最新 1 条；
  - 系统分享路由：LAN 在线直接发送；否则显示浅色选择卡（文件数/总大小 + Wi-Fi Direct 近场直连 / Iroh 远程发送），传输后恢复原休眠策略；
  - 动态暗号：同一 15 分钟窗口双方一致、跨窗口仅接受 ±1 容错、未配对返回空串、错误/畸形暗号拒绝（`nearby_token_matches` 单元测试）；
  - 配对标记：同一 30 秒窗口由同一配对码确定性生成，接受前后 ±1 窗口，错误配对码/越窗/错误长度拒绝；配对引导端到端测试（`bt_pair_bootstrap_end_to_end`）覆盖配对码生成、`bt_pair`/`bt_pair_ok` 交换、双边信任与重连目标写入、错误配对码拒绝；蓝牙链路就绪后设备名同步测试（`bt_link_name_sync_after_bootstrap`）；
  - RFCOMM 帧流：长度前缀拆分/乱序到达/超大帧拒绝、加密帧往返；
  - `msg_id` 去重：同一条消息经 iroh/专用 LAN/蓝牙多通道或批量重试到达只投递一次（`MessageDeduper` 单元测试 + 双通道集成测试）；批量 `ClipboardBatch`/`ClipboardAck` 保留原 `msg_id`；
  - WFD 预热不要求 BLE（`wifi_direct_prewarm_does_not_require_ble`）；8 秒建链预算写入 `WIFI_DIRECT_TIMEOUT` 原因、15 秒空闲释放；Android 建组 5GHz 优先、失败回退默认频段；Windows 客户端加入并恢复原 Wi-Fi；
  - 严格零流量阀门：> 3 MB 且在跨网时只认 WFD/LAN，8 秒超时返回 `WFD_ZERO_TRAFFIC_TIMEOUT`，`allow_mobile_data_transfers` 关闭时不回落；开启后或 `push_file_over_relay` 才走 iroh；
  - 近场分片乱序/重复/过期/超限/篡改拒绝，以及 ChaCha20‑Poly1305 往返；
  - 一次性 Wi‑Fi Direct 凭据的 IP/端口/过期校验；Android 群主以 `groupOwnerAddress` 写入 `host_ip`，Windows 客户端使用 `offer.host_ip`/`offer.port`；WFD 数据端口 47822 与专用 LAN 47821 分离。
- 集成测试覆盖：本地双 iroh 节点回环（配对鉴权成功/失败、剪贴板与通知投递、目录列表、缩略图、大文件分块续传）。

---

## 7. 明确禁止项（回归检查清单）

- [ ] 无深色模式、无系统深色跟随、无深色切换开关
- [ ] 无 Emoji 界面图标；图标统一为细线矢量风格
- [ ] 画布 #ECEFF4、内容卡片白底大圆角 + 极细描边 + 弥散阴影，无横向分割线
- [ ] 顶部为左右分离的悬浮岛，而非通栏白条
- [ ] 无左侧栏、底部标签栏、左右分栏；设置仅右上角齿轮
- [ ] 待命态不显示通道标签、不出现「未连接」字样
- [ ] 进度条仅传输时浮出
- [ ] 桌面窗口 640×760 无边框、可拖动/最小化/隐藏/关闭
- [ ] 电源设置仅两项、互斥、顺序固定；只用 `PowerRequestSystemRequired`，不碰 `DisplayRequired`
- [ ] 未引入远程桌面相关代码或字段
- [ ] 文件访问全部经过白名单与路径规范化
- [ ] 任何未授权连接在握手阶段被拒绝
- [ ] 近场无蓝牙/直连开关与扫描列表，通道只体现在顶部悬浮岛标签；设置中仅保留「允许使用移动数据传输文件」安全开关（默认关闭）与设备名称等既有项，不显示「蓝牙近场」行/配对按钮/诊断行；配对只从设备卡片与配对弹窗进入
- [ ] Android 按版本申请定位/附近设备权限（≤12 定位，13+ `NEARBY_WIFI_DEVICES`），近场蓝牙另需 `BLUETOOTH_ADVERTISE`+`SCAN`+`CONNECT` 且先引导后申请；前台服务为 `dataSync|connectedDevice`
- [ ] Wi‑Fi Direct 大流量 Socket 绑定直连 Network，不偷跑移动数据
- [ ] 近场任一路（专用 LAN / 蓝牙 / WFD）在线时 iroh 关闭且后台不自动重连；近场均不在线才进入 5 分钟硬倒计时，同步活动不续期，到期彻底释放 iroh；WFD 建链 8 秒/握手 5 秒/整体 20 秒超时、空闲 15 秒释放，大文件失败不自动偷跑流量
- [ ] 离线剪贴板队列最多 200 条、淘汰最旧、时间顺序、稳定 `msg_id`、原子持久化；回放仅移除已确认项；后台图片只走专用 LAN、绝不回落 iroh
- [ ] 系统分享：专用 LAN 在线直接发送；否则浅色无 Emoji 选择卡（共 N 个文件 · X MB + Wi‑Fi Direct / Iroh 两个按钮），完成后恢复原休眠策略
- [ ] 已移除 Windows BLE GATT 外设；手机广播不含设备名/用户信息/“AirLoom”明文，仅 10 字节动态暗号或配对标记，配对后暗号 15 分钟轮换、标记 30 秒轮换，RFCOMM 连接期间暂停广播/扫描
- [ ] 动态暗号基于双方共享密钥与 15 分钟窗口，校验接受 ±1 窗口；未配对设备无法匹配；配对标记基于 6 位配对码与 30 秒窗口，±1 容差，配对码在阶段 1 应用握手消费后立即失效，但本会话保留会话码仅用于阶段 2 识别配对标记，配对结束清除
- [ ] RFCOMM 使用固定 AirLoom Service UUID；阶段 2 电脑调用 `DeviceInformationPairing.PairAsync`（每次 5 秒、总上限 30 秒）发起系统配对，手机端阶段 2 临时可被发现并广播可连接配对标记；Android 加密监听，不主动 `createBond`，不存在不加密回退
- [ ] 配对采用两阶段：二维码为 v1（含网络地址、iroh 信息、电脑蓝牙地址与配对码），手机扫码后先经局域网/iroh 写入应用信任，再由电脑发起 `PairAsync`；手动 6 位码保留 BLE 配对标记兼容路径；手机默认设备名为系统蓝牙名，设置页改名立即同步到电脑设备卡片；配对弹窗按配对会话结束关闭
- [ ] 双通道 `msg_id` 去重生效，同一消息不会重复弹窗或重复写入剪贴板
- [ ] 蓝牙关闭/未授权/未完成系统配对时 iroh 仍照常工作；不会静默降级到不加密 RFCOMM 通道（RFCOMM 仅对已信任/配对会话匹配的手机开放，链路认证另由 AirLoom 令牌承担）
