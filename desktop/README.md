# AirLoom Desktop (Windows)

Tauri 2 host for AirLoom. **Status: single-column UI scaffold.** It renders the
locked light layout, but is not yet wired to `airloom-core`: no pairing, transfer,
clipboard, power-request or tray code exists here yet. Those land in the Windows
integration stage (SPEC.md §3.6 and §7).

## Prerequisites

- Windows 10/11, WebView2 runtime (present on this machine: 158.0.4370.61)
- Rust stable MSVC toolchain (`rustup default stable-x86_64-pc-windows-msvc`)
- Visual Studio Build Tools with C++ workload (present: VS 18 + Win10 SDK 10.0.26100)
- Node.js + pnpm only if you later add a JS frontend build; the current `ui/`
  is plain HTML/CSS/JS and needs no build step

## Run

```powershell
# from the repository root
cargo run -p airloom-desktop

# or with the Tauri CLI
cargo tauri dev --manifest-path desktop/src-tauri/Cargo.toml
```

Production bundle:

```powershell
cargo tauri build --manifest-path desktop/src-tauri/Cargo.toml
```

## Layout

- `src-tauri/` — Rust shell; `build.rs`, `tauri.conf.json` (window
  `460×780`, `theme: "Light"`, `frontendDist: ../ui`), capabilities
- `ui/` — static single-column frontend implementing the three top-bar states,
  the collapsible file card, the clipboard/notification feed and the settings
  dialog with the two mutually exclusive power radio options
- `README.md` — this file

## Hard constraints already encoded

- Light theme only: `theme: "Light"`, `color-scheme: light only`; no dark
  stylesheet and no dark-mode toggle anywhere.
- Vertical single column: no sidebar, no bottom tab bar, no split panes.
- Standby never shows a channel chip and never prints “未连接”.

## Next stage

1. Add the `airloom-core` path dependency, expose it to the frontend through
   Tauri commands/events (`AppState` holding `AirLoomCore` + callbacks).
2. Implement the power-request owner using
   `PowerCreateRequest` + `PowerRequestSystemRequired` only; `PowerRequestDisplayRequired`
   is forbidden. Two mutually exclusive options in fixed order (SPEC.md §4).
3. Move the UI state machine to real peer snapshots and transfer events.
