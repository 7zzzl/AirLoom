# 轻络 (AirLoom) Windows 桌面端

这是轻络的 Tauri 2 Windows 宿主，已经是完整接入共享核心 `airloom-core` 的现行实现，不是脚手架或占位界面。Rust 后端负责传输、配对、剪贴板、通知馈送、系统集成与持久化；前端 `src/` 是无需 Node 构建的静态浅色单栏界面。

## 目录结构

```text
desktop/
├─ README.md
├─ src/                         静态前端（Tauri frontendDist）
│  ├─ index.html
│  ├─ app.js
│  ├─ app.css / refine.css / premium.css
└─ src-tauri/                   Tauri 2 Rust 宿主
   ├─ Cargo.toml                通过 path 依赖 ../../core
   ├─ tauri.conf.json           窗口、打包、图标与 NSIS 配置
   ├─ capabilities/default.json 给主窗口的能力权限
   ├─ nsis/hooks.nsh            安装/卸载钩子与防火墙规则
   ├─ nsis/installer.nsi        NSIS 安装器模板
   ├─ icons/                    鸢尾紫粉 S 形折带图标与托盘图标
   └─ src/
      ├─ main.rs                应用启动、插件注册、IPC 命令与事件
      ├─ state.rs               核心/偏好/缓存/power 状态与核心重启
      ├─ commands.rs            Tauri 命令入口
      ├─ settings.rs            设置模型与 %APPDATA%\AirLoom 持久化
      ├─ feed.rs / history.rs   剪贴板/通知馈送与传输历史的串行持久化
      ├─ clipboard_win.rs       Windows 剪贴板监听、文本/图片编解码
      ├─ power.rs               传输防休眠的电源请求所有权
      ├─ firewall.rs            Windows 防火墙规则检查与按需提权
      ├─ tray.rs / window.rs    托盘、窗口显示/隐藏与退出
      ├─ notify.rs              Windows 系统通知
      ├─ context_menu.rs        当前用户资源管理器右键入口
      ├─ ipc.rs                 单实例与启动参数转发
      ├─ bluetooth.rs           WinRT/RFCOMM/BLE 配对与近场控制
      ├─ nearby.rs              Wi-Fi Direct 连接、数据读写与看门狗
      └─ cleanup.rs            本地数据清理
```

## 当前功能

- **配对与链路**：电脑端生成带二维码/6 位码的配对载荷，手机扫码或输入配对码；配对后可使用 Iroh、局域网、蓝牙近场与 Wi-Fi Direct。Wi-Fi Direct 由手机按需创建组，Windows 作为客户端接入；电脑端看门狗只清理异常的本地 Wi-Fi Direct 配置。
- **文件与图片**：选择受限根目录、浏览目录、缩略图预览、拖放/选择上传、下载到设置中的保存目录，显示传输进度与传输历史。文件核心采用 512 KiB 分块与逐块校验。
- **剪贴板与通知**：默认启用自动剪贴板同步（可关）、接收手机转发的通知；支持文本与图片。剪贴板/通知馈送按类型分栏展示，支持单条移除、撤回和清空。剪贴板写入使用 Windows 剪贴板所有权标记，避免把本机回写再次广播。
- **桌面集成**：浅色无边框窗口（640×760，最小 540×640）、托盘驻留、关闭默认隐藏、全局快捷键（默认 `Alt+Shift+A`）、开机启动、资源管理器右键入口、单实例唤醒、系统通知。开机启动与右键入口默认关闭，可在设置中开启；真正退出应用请使用托盘/设置中的退出入口。
- **传输防休眠**：可选“传输期间防休眠”或“定时阻止休眠”，两者互斥；只请求系统不休眠，不强制点亮屏幕。
- **防火墙与安装**：运行时检测入站规则是否放行，缺失时提示并按需提权创建；NSIS 安装器同时为 `AirLoom.exe` 添加私有/公用网络的入站规则，并把 Tauri 生成的 `AirLoom.lnk` 快捷方式重命名为「轻络」。卸载钩子会停止进程、移除创建的防火墙规则、快捷方式、自启项、右键项和本地应用数据。
- **数据目录**：偏好与本地数据默认位于 `%APPDATA%\AirLoom`，默认文件保存目录为 `%USERPROFILE%\Downloads\AirLoom`。`productName`、`identifier`（`app.airloom.desktop`）、二进制名、数据目录及防火墙规则名等底层标识有意沿用 `AirLoom`，以保证安装升级和旧数据兼容；界面品牌为「轻络」。

## 权限边界

`capabilities/default.json` 只授予主窗口基本能力：`core:default`、窗口拖动/最小化/隐藏/关闭、`dialog:default`、`notification:default`、`autostart:default`、`global-shortcut:default`。没有给 WebView 任意文件系统或 Shell 执行权限；文件访问、剪贴板、网络、注册表和提权操作只通过 Rust 侧显式命令及路径校验完成。

Windows 宿主启用了 WinRT 蓝牙/Wi-Fi Direct、`winreg`、Tauri 官方 dialog/notification/autostart/global-shortcut 插件及托盘功能。`Win32_System_RemoteDesktop` 仅用于 `WTSRegisterSessionNotification` 监听锁屏/解锁等会话变化并刷新连接；产品不包含远程桌面功能。

## 构建与运行

前置环境：

- Windows 10/11 与 WebView2 Runtime；
- Rust 稳定版 MSVC 工具链（`x86_64-pc-windows-msvc`）；
- Visual Studio Build Tools，安装“使用 C++ 的桌面开发”工作负载及 Windows SDK；
- Tauri 2 CLI（`cargo-tauri`，即 `cargo tauri`）；NSIS/MSI 打包按 Tauri 默认工具链准备，具体以 `cargo tauri build` 输出为准。

当前 `desktop/src/` 为纯 HTML/CSS/JS，不需要 Node.js/pnpm，也没有前端打包步骤。仓库根 `Cargo.toml` 是仅含核心的 workspace，并排除了桌面宿主，所以请从 `desktop/src-tauri` 进入，或在根目录显式传 `--manifest-path`：

```powershell
cd desktop/src-tauri
cargo run
cargo tauri dev
cargo tauri build
```

也可在仓库根目录执行：

```powershell
cargo tauri build --manifest-path desktop/src-tauri/Cargo.toml
```

构建会经 `airloom-core` 路径依赖自动编译共享核心，无需另外先构建 Rust 库。只改前端文件也不需要额外编译步骤；`cargo tauri dev` 会直接加载 `../src`。

### 产物

- 开发可执行文件位于 `desktop/src-tauri/target/debug/`（例如 `airloom-desktop.exe`）。
- 正式 bundle 位于 `desktop/src-tauri/target/release/bundle/`：
  - NSIS 安装器：`nsis/AirLoom_0.1.0_x64-setup.exe`（文件名随版本号变化）；
  - MSI 安装包：`msi/AirLoom_0.1.0_x64_en-US.msi`（文件名随版本号变化）。
- `tauri.conf.json` 使用 `productName: "AirLoom"`、`mainBinaryName: "AirLoom"` 与 `frontendDist: "../src"`；NSIS 安装钩子负责把快捷方式显示名修正为「轻络」。安装器按机器安装并调用 `nsis/hooks.nsh`。

## 测试

```powershell
cd desktop/src-tauri
cargo test
```

宿主测试覆盖设置/馈送/历史持久化、剪贴板解码边界、清理逻辑、状态机及蓝牙/WFD 辅助逻辑。核心共享测试在仓库根执行 `cargo test`。
