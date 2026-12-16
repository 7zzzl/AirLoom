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

- `iroh` 仍是唯一的广域与局域网 IP 传输；经典蓝牙（RFCOMM）与 Wi‑Fi Direct 为近场增强，均由 `node` 编排。Windows 端不再运行 BLE GATT 外设；Android 不再作为 BLE 客户端扫描电脑，双方近场控制面统一为「手机广播（配对期广播配对标记，配对后广播动态暗号）+ 电脑扫描并拨通 RFCOMM」。配对与信任不再依赖 iroh 握手（见第 5 节）。
- **固定优先级**：`iroh` 同局域网直连（同 Wi‑Fi / 热点） > 近场零流量（RFCOMM + 按需 Wi‑Fi Direct） > `iroh` 远程 P2P（含中继）。
- 近场零流量规则：
  - 不在同局域网且近场蓝牙链路（RFCOMM，加密帧与分片格式同 4.3）已认证时，挂起 `iroh` 远程心跳；剪贴板文本、无图通知、WFD 握手信令与 **≤ 3 MB** 的图片/截图全部走 RFCOMM；
  - **> 3 MB** 的原图与文件通过 RFCOMM 的 `prepare/offer/ready/abort` 握手拉起 Wi‑Fi Direct，数据面走 WFD（严格 0 流量）；
  - 近场蓝牙链路断开持续 **10 秒**且仍不在同局域网，自动唤醒 `iroh` 远程 P2P；蓝牙关闭、未授权或未配对时，iroh 与 Wi‑Fi Direct 照常工作，互不阻塞；
  - 打开文件卡、拖入文件或浏览目录时调用 `prepare_high_speed_channel()` 预热 Wi‑Fi Direct；该接口幂等，且**不要求 BLE 已连接**：只要 iroh 控制通道在线即可通过 `WifiSignal` 信令（`0x07 WifiDirectSignal`，走 `0x01 Control` 流）收发 `prepare/offer/ready/abort`；
  - 建链超时统一为：PC 等待手机加入 **15 秒**、Android 加入组 **15 秒**、TCP 握手 **5 秒**、整体上限 **20 秒**；若当前 iroh 已判定同局域网直连（`Lan`），直接走局域网，不拉起 WFD；
  - 高速通道空闲 **30 秒**自动断开并释放网卡/热点。
- 近场蓝牙控制面（第二期）：
  - 动态暗号（配对后）：基于双方静态 ECDH 共享密钥 + 15 分钟时间窗口，`HMAC-SHA256(b"AIRLOOM-NEARBY-TOKEN/1" || window_start_be)` 截断 **10 字节**；校验端接受当前及前后 **±1** 个窗口，防时钟微小偏差。
  - 配对标记（配对期）：`HMAC-SHA256(key = 6 位配对码, msg = b"AIRLOOM-PAIR-MARKER/1" || window_start_be)` 截断 **10 字节**，30 秒窗口；手机在配对码有效且 PairingDialog 等待期间广播配对标记，电脑端接受前后 ±1 窗口。手机配对成功或取消即恢复广播动态暗号。
  - Android 在广播中只携带 10 字节标记/暗号（Service Data 优先，超长退化 Manufacturer Data 0xFFFF），**严格零明文**（不含设备名、用户信息或 “AirLoom” 字样），每 15 分钟（标记每 30 秒）轮换；RFCOMM 连上即暂停广播，断开后 3 秒恢复。
  - Windows 使用 WinRT `BluetoothLEAdvertisementWatcher` 扫描：命中配对标记或动态暗号（RSSI ≥ -80 dBm）后先记录广播来源地址（用作直接拨号地址），再按防抖冷却（失败冷却 30 秒，重试退避 5/15/45/60 秒）自动拨通 RFCOMM；不因「系统是否已配对」而跳过拨号（Windows 的已配对列表可能漏掉已绑定手机，未绑定会由加密拨号明确报错并提示手动配对）。配对弹窗（配对码待生效期间）另起线程每 3 秒直接拨号，不依赖蓝牙广播；连接期间暂停扫描。
  - RFCOMM：Service UUID 固定为 `8f0a2c9d-4b6e-4f1a-9e2d-7c5b3a1d0e64`。**系统蓝牙配对为前置条件，由用户在 Windows 设置 → 蓝牙和其他设备 → 添加设备 中手动完成**（手机与电脑两端配对框都点「配对/允许」）；应用不调用 `DeviceInformationPairing.PairAsync`，手机端也不再请求「可被发现」。手机扫码/输入配对码后只广播配对标记；电脑记录广播来源地址后直接拨号（`BluetoothDevice::FromBluetoothAddressAsync` + SDP，缓存记录优先、必要时刷新），只有地址路径失败时才回退到枚举系统已配对设备（Windows 的 `GetDeviceSelectorFromPairingState(true)` 可能完全不返回已绑定手机）。Android 挂起加密的 `listenUsingRfcommWithServiceRecord` 被动监听；Windows 用 `BluetoothEncryptionAllowNullAuthentication` 打开串流。随后进行**配对引导交换**（见第 5 节）：4 字节大端长度前缀的 `bt_pair`/`bt_pair_ok` JSON 帧，双方核对同一个 6 位配对码后写入信任列表并设置 iroh 重连目标；成功后进入既有 BtLink 加密帧流（Hello 双向 proof，静态 ECDH 派生 ChaCha20‑Poly1305 密钥）；未配对设备即使拨通也会在引导帧或帧层认证失败。断线按 1/3/10/30 秒退避重连，同一时刻只保留一条有效连接。
- 近场分片与安全（RFCOMM 流同样适用）：
  - 单包有效载荷按协商 MTU（通常 247–512）分片，核心使用 12 字节头 `[magic 0xA7][flags][msg_id u32][index u16][total u16][len u16]`；
  - 分片层支持乱序、重复、过期丢弃与 64 KiB 上限，重组后仍是现有 `Control` 协议消息；
  - 复用现有 Ed25519 身份与信任列表：双方由静态 ECDH 派生 ChaCha20‑Poly1305 会话密钥，Hello 带双向 proof；未配对设备无法建立近场控制链路。
- Wi‑Fi Direct 协商：
  - 主机侧生成一次性 `ssid`、随机 `passphrase`、`host_ip`、`port`、`token`、`expires_ms`；凭据优先经近场蓝牙加密链路下发，**蓝牙未连接时经 iroh 控制流下发**；
  - `host_ip` 仅作提示：Android 以 `WifiP2pInfo.groupOwnerAddress` 为准，**不得**校验它必须等于 `offer.host_ip`；所有高速 Socket 必须显式绑定到该直连 `Network`（`Network.getSocketFactory()` / `bindSocket()`），严禁回落到 5G；
  - Windows 端开启 `Advertisement.IsAutonomousGroupOwnerEnabled = true` 并监听 `StatusChanged` 等待 `Started`；**不**等待 WFD 虚拟网卡 IP，直接监听 `0.0.0.0:47821`（不写死 `192.168.137.1`），也**不**静默提权修改系统防火墙；
  - 手机侧连接后先做 token 探针，成功才上报 `WifiDirectReady`；失败上报原因并回落；
  - **WFD 数据面**：token 校验通过后，双方把同一条 TCP Socket 持续交给 `WfdConnection`；帧格式为 `AWF1` 头 + ChaCha20‑Poly1305，密钥由 BLE 会话密钥派生，`stream_id` 复用现有双向流语义，直接承载 `0x02 Data`（文件分块、目录/缩略图、原图、带图通知），不再经过 iroh；
  - **严格零流量阀门**：文件或图片大于 **3 MB** 时，`data_conn_for(total)` 只接受 WFD 或同局域网直连；处于跨网且 WFD 建立中时最多等待 **15 秒**，**绝不自动偷跑 iroh 移动流量**；超时或 `WFD_UNSUPPORTED` 时返回 `WFD_ZERO_TRAFFIC_TIMEOUT` / `WFD_UNSUPPORTED` 错误，由 UI 给出明确失败原因与「改用中继发送」手动确认（`push_file_over_relay`）；设置中「允许使用移动数据传输文件」默认关闭，开启后大文件才允许回落 iroh；
  - 小文件/剪贴板/目录/缩略图沿用短等待（3 秒）后回落 iroh，不属于大文件阀门管辖；
  - 本阶段**不实现**传输中途 `TransportSwitch` 切流；WFD 传输中途断开即按失败上报，由用户确认后改用中继；
  - WFD 空闲 30 秒、收到关闭指令（`abort` 信令）或 BLE 断开时关闭 Socket、停止热点并释放网卡；手机侧收到 `WifiDirectOffer` 后若正在传输则复用现有通道，避免重复建链。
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
  - 不再运行 BLE GATT 外设与 `BluetoothLEAdvertisementPublisher`；改用 WinRT `BluetoothLEAdvertisementWatcher` 轻量扫描手机广播：若 10 字节载荷匹配当前配对码的配对标记（`pairing_marker_matches`），记录广播来源地址并立即尝试拨号（重置重试退避；不检查系统绑定状态，Windows 的已配对列表可能漏掉手机），失败时把原因写入配对弹窗状态行并提示到 Windows 设置手动配对，**不调用 `DeviceInformationPairing.PairAsync`**；否则匹配本机配对密钥算出的动态暗号（见 4.2）及 RSSI ≥ -80 dBm 后自动拨通 RFCOMM；配对弹窗打开期间另起线程每 3 秒直接拨号（不依赖广播）；连接期间暂停扫描，断开后按 5/15/45/60 秒退避恢复；蓝牙不可用或扫描失败时静默降级到 iroh 并写诊断，不弹错误，也不阻塞配对或 WFD；配对弹窗提供「打开系统蓝牙设置」按钮（`open_bluetooth_settings`）直达 `ms-settings:bluetooth`；
  - 二维码只展示不扫描：配对二维码载荷为 v2（`airloom://pair/v2/...`），`name` 取 Windows 本机蓝牙名（注册表 `BTHPORT\Parameters\LocalName`，否则计算机名，否则 AirLoom 设备名）；等待配对期间每约 0.7 秒检查一次信任列表，配对完成立即关闭配对界面；
  - RFCOMM 拨号优先用手机广播来源地址（`bt().phone_addr`，来自 `BluetoothLEAdvertisementReceivedEventArgs::BluetoothAddress`）经 `BluetoothDevice::FromBluetoothAddressAsync` + SDP 找到 AirLoom Service UUID；地址路径失败才回退为枚举系统已配对经典设备（`GetDeviceSelectorFromPairingState(true)` + 缓存 SDP 优先、单个设备 SDP 失败直接跳过），因为 Windows 的已配对列表在真机上可能完全不返回已绑定手机；`StreamSocket` 须以 `BluetoothEncryptionAllowNullAuthentication` 加密连接；若本地尚无已信任对端，则先通过 4 字节大端长度前缀发送 `bt_pair` 引导帧并读取 `bt_pair_ok` 回复，`bt_pair_accept` 验证配对码后才调用 `bt_attach(MTU, Some(phone_node_id))` 写入客户端 Hello；另有 `--bt-probe` 诊断模式（已配对设备/服务与 8 秒 BLE 扫描，写临时文件）供真机排障；
  - 使用 `WiFiDirectAdvertisementPublisher` 的 LegacySettings 按需开热点，设 `Advertisement.IsAutonomousGroupOwnerEnabled = true`，订阅 `StatusChanged` 等待 `Started` 再进入监听；随机高强度密码，TCP 仍在 **0.0.0.0:47821** 监听（不依赖也不写死 `192.168.137.1`），**不**静默提权改防火墙；token 通过后回 `AIRLOOM-WFD/1` 问候，并把 Socket 读写桥接到 `WfdConnection`；空闲 30 秒或收到关闭指令立即释放；
  - 主机不因 WFD AP 已启动就上报“就绪”，只有 token 校验并完成 `wfd_attach` 后才置为 `WifiDirect` 通道。
- Android：
  - 权限按版本补齐：近场蓝牙 `BLUETOOTH_ADVERTISE`（Android 12+ 广播必需）、`BLUETOOTH_SCAN`/`BLUETOOTH_CONNECT`（`neverForLocation`），Android 11 及以下回退 `BLUETOOTH`/`BLUETOOTH_ADMIN`；WFD 在 Android 13+ 需 `NEARBY_WIFI_DEVICES`（`neverForLocation`），Android 12 及以下需 `ACCESS_FINE_LOCATION`（Android 10/11 同时要求定位服务开启）；运行时逐项检查，缺失即以 `WFD_UNSUPPORTED` 上报；蓝牙权限缺失只影响近场蓝牙，不影响 iroh 与 WFD；
  - 首次打开 App 时以浅色引导卡说明近场蓝牙用途（靠近自动 0 流量同步、免流量传文件、广播不含明文），用户确认后再请求蓝牙权限；拒绝则不自动重试；设置页不再提供蓝牙行，配对入口即权限入口（配对时缺权限给出明确提示）；
  - 前台服务类型：`dataSync|connectedDevice`；首次启动组合类型因权限尚未授予被拒时，临时回退 `dataSync`，权限授予后恢复组合类型；
  - 前台服务内低功耗广播动态暗号（配对期改广播配对标记）并挂起加密 `BluetoothServerSocket`；RFCOMM 连上即暂停广播，断开后 3 秒恢复，退避 1/3/10/30 秒；接受连接后先读第一帧：若为 `bt_pair` 引导帧则调用 `bt_pair_answer` 校验配对码并回复 `bt_pair_ok`，再以 host 身份 `bt_attach(MTU, None)` 等待客户端 Hello；否则直接作为 BtLink 帧喂给 `bt_feed`；
  - Wi‑Fi Direct 使用 `WifiP2pConfig.Builder().setNetworkName().setPassphrase()` 加入组，等待 `groupFormed == true`（15 秒超时）后直接 TCP 连接系统回调的 `WifiP2pInfo.groupOwnerAddress`（5 秒握手，整体 20 秒上限）；**不**强行校验地址等于 `offer.host_ip`；连接后必须把 Socket 绑定到该 P2P `Network`，防止移动数据偷跑；
  - token 校验通过后 Socket 常驻：读线程把加密封装帧交给 `wfd_receive`，`on_wfd_chunk` 写回 Socket；30 秒无收发才关闭 Socket 并 `removeGroup`；传输中断立即 `wfd_detach`，大文件由零流量阀门暂停并等待用户确认改用中继。
- 双端都**不得**在主界面或设置页增加蓝牙开关、直连开关或设备扫描列表；状态只通过顶部悬浮岛通道标签体现。设置页仅保留「允许使用移动数据传输文件」（默认关闭）与设备名称等既有项，不再显示「蓝牙近场」行/配对按钮/诊断行；配对入口只在设备卡片与配对弹窗。

---

## 5. 配对与信任模型

配对走「二维码/配对码 → 系统蓝牙配对 → RFCOMM 引导帧」全链路，**不依赖 iroh 握手**，可在离线（无网络）下完成。

1. 电脑端（未配对时）只展示、不扫描：二维码载荷 `airloom://pair/v2/<base64url-nopad(JSON)>`，JSON 为 `{"v":2,"name":"<电脑名>","code":"123456","exp":<unix ms>}`；`exp` 为生成时间 + 120 秒，到期页面自动刷新并换新码。载荷不再含 `node_id`/地址/中继/蓝牙 MAC。
2. 一次性配对码为 6 位数字，**120 秒 TTL、单次有效**、常量时间比较。
3. 手机端入口（扫码或手动输入 6 位配对码）：解析/校验 v2 二维码（过期给出「二维码已过期」）或校验 6 位数字后，调用 `set_pairing_code(code)` 记住期望配对码，开始广播**配对标记**（见 4.2）；配对弹窗显示手动配对指引并提供「打开手机蓝牙设置」按钮，不申请「可被发现」。
4. 用户在 Windows 设置 → 蓝牙和其他设备 → 添加设备 中手动配对手机（两端系统配对框都点「配对/允许」）。电脑 BLE 扫描读到 10 字节载荷后先比对配对标记（`pairing_marker_matches`，±1 个 30 秒窗口）；命中即记录广播来源地址并尝试拨号（`attempt`），不因系统绑定状态跳过；同时配对弹窗打开期间每 3 秒主动拨号一次，**不调用 `PairAsync`**。系统配对是前置条件，失败则拨号报错并把原因显示在配对弹窗，不静默降级、不发伪造「在线」。
5. 系统配对完成后电脑拨通加密 RFCOMM（Android 被动加密监听），先做**配对引导交换**（4 字节大端长度前缀 + JSON）：
   - 电脑 → 手机：`{"t":"bt_pair","v":1,"code":"<电脑当前配对码>","node_id":"<电脑 NodeID>","device_name":"<电脑名>","relay_url":..,"direct_addresses":[..]}`；
   - 手机 `bt_pair_answer` 校验 `code` 与本地配对码常量时间相等（不符即失败并断开），通过后把电脑写入信任列表、设置 iroh 重连目标，回复 `{"t":"bt_pair_ok","v":1,"code":"<同一配对码>","node_id":"<手机 NodeID>","device_name":"<手机名>","relay_url":..,"direct_addresses":[..]}`；
   - 电脑 `bt_pair_accept` 用当前待配对码常量时间校验并一次性消费，写入手机信任与重连目标，得到手机 NodeID 作为 `bt_attach(MTU, Some(phone_node_id))` 的对端提示；
   - 之后进入既有 BtLink 加密会话（静态 ECDH + Hello 双向 proof），配对码不再参与链路认证；配对失败时不写入信任、不显示在线，手机端清除配对码并停止标记广播，可重新扫码/输入重试。
6. 设备名同步：BtLink 就绪时双方自动经近场加密通道发送 `{"t":"name","device_name":"<名称>"}`；收到后更新信任列表中的设备名与设备卡片显示（`notify_peer_state`）。手机端默认设备名跟随系统蓝牙名（系统设备名/型号回退），用户未在 AirLoom 设置中覆盖时随系统变化；在设置页改名会立即调用 `set_device_name` 更新运行中的核心并经蓝牙同步给电脑。电脑端配对二维码中的 `name` 取 Windows 本机蓝牙名（`BTHPORT\Parameters\LocalName`，否则计算机名，否则 AirLoom 设备名）。
7. 信任列表持久化为 `trusted_peers.json`（含 NodeID/公钥、设备名、最近地址、配对时间），原子写入；设置 `state.reconnect` 后既有 `reconnect()` 负责在局域网/中继上自动建链（配对不依赖网络，有网即连）。
8. 配对完成后手机端停止配对标记并恢复动态暗号广播；配对弹窗在信任列表出现后自动关闭。
9. 近场拨号方向固定为「电脑找手机」：Windows 只枚举系统已配对经典设备的 RFCOMM Service UUID 识别目标，不读取手机 MAC；Android 只被动监听、不主动拨号；不再使用 iroh 配对握手，也不保留任何不加密 RFCOMM 回退（系统配对失败则配对整体失败）。

---

## 6. 验收与测试

- `cargo test` 必须全部通过。
- 单元测试覆盖：配对 v2 二维码载荷编解码与过期校验、配对标记窗口/±1 容差/错误码拒绝、`bt_pair` 引导帧往返与错误配对码拒绝、信任列表持久化与改名、剪贴板 3 秒防回环、通知 2 秒去重、路径穿越拦截、200px 缩略图、1 MB 分块与断点续传、环形日志。
- 近场测试覆盖：
  - 三层选路优先级（LAN 永远压过近场）；RFCOMM 已连接时剪贴板文本/无图通知/WFD 信令走蓝牙，> 3 MB 文件仍只认 WFD/LAN；
  - 近场蓝牙连接后挂起 iroh 远程、断线 10 秒后恢复；蓝牙不可用/未授权/未配对时 iroh 与 WFD 不受影响；
  - 动态暗号：同一 15 分钟窗口双方一致、跨窗口仅接受 ±1 容错、未配对返回空串、错误/畸形暗号拒绝（`nearby_token_matches` 单元测试）；
  - 配对标记：同一 30 秒窗口由同一配对码确定性生成，接受前后 ±1 窗口，错误配对码/越窗/错误长度拒绝；配对引导端到端测试（`bt_pair_bootstrap_end_to_end`）覆盖 v2 码生成、`bt_pair`/`bt_pair_ok` 交换、双边信任与重连目标写入、错误配对码拒绝；蓝牙链路就绪后设备名同步测试（`bt_link_name_sync_after_bootstrap`）；
  - RFCOMM 帧流：长度前缀拆分/乱序到达/超大帧拒绝、加密帧往返；
  - `msg_id` 去重：同一条消息经 iroh 与蓝牙双通道到达只投递一次（`MessageDeduper` 单元测试 + 双通道集成测试）；
  - WFD 预热不要求 BLE（`wifi_direct_prewarm_does_not_require_ble`）；15 秒建链超时写入 `WIFI_DIRECT_TIMEOUT` 原因、30 秒空闲释放；
  - 严格零流量阀门：> 3 MB 且在跨网时只认 WFD/LAN，15 秒超时返回 `WFD_ZERO_TRAFFIC_TIMEOUT`，`allow_mobile_data_transfers` 关闭时不回落；开启后或 `push_file_over_relay` 才走 iroh；
  - 近场分片乱序/重复/过期/超限/篡改拒绝，以及 ChaCha20‑Poly1305 往返；
  - 一次性 Wi‑Fi Direct 凭据的 IP/端口/过期校验（`host_ip` 仅提示，Android 以 `groupOwnerAddress` 为准）。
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
- [ ] 近场蓝牙断线 10 秒才唤醒远程 iroh；WFD 握手 15 秒/5 秒/20 秒超时，大文件失败不自动偷跑流量
- [ ] 已移除 Windows BLE GATT 外设；手机广播不含设备名/用户信息/“AirLoom”明文，仅 10 字节动态暗号或配对标记，配对后暗号 15 分钟轮换、标记 30 秒轮换，RFCOMM 连接期间暂停广播/扫描
- [ ] 动态暗号基于双方共享密钥与 15 分钟窗口，校验接受 ±1 窗口；未配对设备无法匹配；配对标记基于 6 位配对码与 30 秒窗口，±1 容差，配对码消费后立即失效
- [ ] RFCOMM 使用固定 AirLoom Service UUID，系统蓝牙配对为前置条件且由用户在 Windows 设置中手动完成（应用不调用 `DeviceInformationPairing.PairAsync`、不申请「可被发现」）；Android 加密监听，不主动 `createBond`，不存在不加密回退
- [ ] 配对不依赖 iroh/网络：电脑只展示 v2 二维码（`{v,name,code,exp}`）从不扫码，手机扫码或输入 6 位配对码；手机默认设备名为系统蓝牙名，设置页改名立即同步到电脑设备卡片；配对完成弹窗自动关闭
- [ ] 双通道 `msg_id` 去重生效，同一消息不会重复弹窗或重复写入剪贴板
- [ ] 蓝牙关闭/未授权/未完成系统配对时 iroh 仍照常工作；不会静默降级到不加密 RFCOMM 通道（RFCOMM 仅对暗号匹配且系统已配对的手机开放，链路认证另由 AirLoom 令牌承担）
