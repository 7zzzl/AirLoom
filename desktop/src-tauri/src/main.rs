#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bluetooth;
mod cleanup;
mod clipboard_win;
mod commands;
mod context_menu;
mod feed;
mod firewall;
mod fullscreen;
mod history;
mod ipc;
mod nearby;
mod notify;
mod paths;
mod power;
mod settings;
mod state;
mod tray;
mod window;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tauri::Manager;
use tauri_plugin_global_shortcut::ShortcutState;
use windows::Win32::NetworkManagement::IpHelper::{
    NotifyAddrChange, NotifyUnicastIpAddressChange, MIB_UNICASTIPADDRESS_ROW, MIB_NOTIFICATION_TYPE,
};
use windows::Win32::Networking::WinSock::AF_INET6;

use state::AppState;

static NETWORK_WATCH_APP: OnceLock<tauri::AppHandle> = OnceLock::new();
static LAST_IPV6_CHANGE_MS: AtomicU64 = AtomicU64::new(0);

/// IPv6 单播地址变化回调：手机热点仅启用 IPv6（或双栈地址延迟下发）时，
/// 旧版 `NotifyAddrChange` 可能不会通知，这里补齐 IPv6 监听。
unsafe extern "system" fn ipv6_address_changed(
    _context: *const core::ffi::c_void,
    _row: *const MIB_UNICASTIPADDRESS_ROW,
    _kind: MIB_NOTIFICATION_TYPE,
) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let last = LAST_IPV6_CHANGE_MS.load(Ordering::Relaxed);
    if now.saturating_sub(last) < 200 {
        return;
    }
    LAST_IPV6_CHANGE_MS.store(now, Ordering::Relaxed);
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(350));
        let Some(app) = NETWORK_WATCH_APP.get() else {
            return;
        };
        let Some(core) = app.state::<AppState>().core() else {
            return;
        };
        if core.is_shutdown() {
            return;
        }
        let reset_wfd = !core.wifi_direct_starting() && !core.wifi_direct_active();
        drop(core);
        state::refresh_after_network_event(app, reset_wfd);
    });
}

/// Watches OS IPv4/IPv6 address and interface transitions (Wi-Fi <-> hotspot / wake)
/// and debounces 300 ms before refreshing iroh interfaces, LAN addresses & backoff.
fn spawn_network_watcher(app: tauri::AppHandle) {
    let _ = NETWORK_WATCH_APP.set(app.clone());
    unsafe {
        let mut handle = windows::Win32::Foundation::HANDLE::default();
        let _ = NotifyUnicastIpAddressChange(
            AF_INET6,
            Some(ipv6_address_changed),
            None,
            false,
            &mut handle,
        );
    }
    std::thread::Builder::new()
        .name("airloom-net-watch".into())
        .spawn(move || loop {
            let status = unsafe { NotifyAddrChange(std::ptr::null_mut(), std::ptr::null()) };
            if status != 0 {
                std::thread::sleep(Duration::from_secs(3));
                continue;
            }
            std::thread::sleep(Duration::from_millis(300));
            let Some(core) = app.state::<AppState>().core() else {
                std::thread::sleep(Duration::from_secs(1));
                continue;
            };
            if core.is_shutdown() {
                break;
            }
            // The P2P adapter/DHCP address notifications can be delivered
            // after the WFD tunnel is already attached. Only the stale LAN
            // tunnel may be reset while WFD is starting or live; otherwise a
            // delayed address event tears down a healthy WFD tunnel behind
            // the platform socket's back and the watchdog sees a mismatch.
            // A dead WFD socket is handled by its reader/watchdog, and
            // suspend/unlock still performs the full reset below.
            let reset_wfd = !core.wifi_direct_starting() && !core.wifi_direct_active();
            drop(core);
            state::refresh_after_network_event(&app, reset_wfd);
        })
        .ok();
}

/// Listens for system resume and workstation unlock and performs the same
/// stale-state cleanup as a network change: reset LAN/WFD, redial iroh and
/// refresh interfaces. Uses Win32 APIs only.
fn spawn_power_session_watcher(app: tauri::AppHandle) {
    use std::sync::OnceLock;
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Power::{
        PowerRegisterSuspendResumeNotification, DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS,
    };
    use windows::Win32::System::RemoteDesktop::{
        WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassW,
        TranslateMessage, DEVICE_NOTIFY_CALLBACK, HWND_MESSAGE, MSG, WINDOW_EX_STYLE,
        WINDOW_STYLE, WM_WTSSESSION_CHANGE, WNDCLASSW, WTS_SESSION_UNLOCK,
    };

    static APP: OnceLock<tauri::AppHandle> = OnceLock::new();
    let _ = APP.set(app);

    fn refresh() {
        if let Some(app) = APP.get() {
            state::refresh_after_network_event(app, true);
        }
    }

    unsafe extern "system" fn power_callback(
        _context: *const core::ffi::c_void,
        kind: u32,
        _setting: *const core::ffi::c_void,
    ) -> u32 {
        const PBT_APMRESUMECRITICAL: u32 = 0x06;
        const PBT_APMRESUMESUSPEND: u32 = 0x07;
        const PBT_APMRESUMEAUTOMATIC: u32 = 0x12;
        if matches!(
            kind,
            PBT_APMRESUMECRITICAL | PBT_APMRESUMESUSPEND | PBT_APMRESUMEAUTOMATIC
        ) {
            // Offload the blocking reset/redial so the system callback returns
            // immediately.
            std::thread::spawn(refresh);
        }
        0
    }

    unsafe extern "system" fn session_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_WTSSESSION_CHANGE && wparam.0 == WTS_SESSION_UNLOCK as usize {
            std::thread::spawn(refresh);
            return LRESULT(0);
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    // DEVICE_NOTIFY_CALLBACK registration; the OS keeps the parameters pointer
    // for the callback lifetime, so it is intentionally leaked.
    let params = Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
        Callback: Some(power_callback),
        Context: std::ptr::null_mut(),
    }));
    unsafe {
        let mut registration: *mut core::ffi::c_void = std::ptr::null_mut();
        let _ = PowerRegisterSuspendResumeNotification(
            DEVICE_NOTIFY_CALLBACK,
            windows::Win32::Foundation::HANDLE(
                params as *mut DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS as *mut core::ffi::c_void,
            ),
            &mut registration,
        );
    }

    std::thread::Builder::new()
        .name("airloom-session-watch".into())
        .spawn(|| unsafe {
            let Ok(hinstance) = GetModuleHandleW(None) else {
                return;
            };
            let class = windows::core::w!("AirLoomSessionListener");
            let wc = WNDCLASSW {
                hInstance: HINSTANCE(hinstance.0),
                lpszClassName: class,
                lpfnWndProc: Some(session_wndproc),
                ..Default::default()
            };
            RegisterClassW(&wc);
            let Ok(hwnd) = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                class,
                windows::core::w!("AirLoom session"),
                WINDOW_STYLE::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(HINSTANCE(hinstance.0)),
                None,
            ) else {
                return;
            };
            let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        })
        .ok();
}

fn main() {
    // 启动最早期设置显式进程 AUMID，确保与注册表 IconUri 及 ToastNotifier 的 AUMID 一致。
    notify::init_process_aumid();
    notify::register_aumid();
    let args: Vec<String> = std::env::args().collect();
    // Diagnostic mode: dump what this PC sees over Bluetooth, then exit.
    if args.iter().any(|arg| arg == "--bt-probe") {
        let report = bluetooth::probe();
        let path = std::env::temp_dir().join("airloom-bt-probe.txt");
        let _ = std::fs::write(&path, &report);
        eprintln!("airloom bt-probe written to {}", path.display());
        return;
    }
    if ipc::forward_if_running(&args) {
        return;
    }

    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::Builder::new().build())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| {
                    if event.state() == ShortcutState::Pressed {
                        window::show_main(app);
                    }
                })
                .build(),
        )
        .register_uri_scheme_protocol("airloomimg", |_ctx, request| {
            crate::feed::serve_cached_image(&request)
        });

    let app = builder
        .manage(AppState::new())
        .invoke_handler(tauri::generate_handler![
            commands::get_status,
            commands::get_settings,
            commands::save_settings,
            commands::pairing_payload,
            commands::refresh_code,
            commands::pairing_cancel,
            commands::reconnect,
            commands::manual_reconnect_all,
            commands::forget_peer,
            commands::list_roots,
            commands::list_dir,
            commands::thumbnail,
            commands::choose_save_dir,
            commands::choose_root_dir,
            commands::upload_dialog,
            commands::upload_paths,
            commands::cancel_wfd_wait,
            commands::send_file_over_relay,
            commands::download,
            commands::download_over_relay,
            commands::delete_remote,
            commands::rename_entry,
            commands::delete_entry,
            commands::copy_remote_image,
            commands::read_remote_text_preview,
            commands::read_remote_image_preview,
            commands::local_file_preview,
            commands::copy_text_to_clipboard,
            commands::feed_items,
            commands::read_cached_image_data_url,
            commands::remove_feed_item,
            commands::is_debug_build,
            commands::clear_feed,
            commands::copy_feed,
            commands::save_feed_images,
            commands::save_feed_image_as,
            commands::transfers,
            commands::transfer_action,
            commands::transfer_history,
            commands::clear_transfer_history,
            commands::remove_transfer_history,
            commands::open_path,
            commands::power_status,
            commands::prepare_high_speed,
            commands::nearby_status,
            commands::bluetooth_status,
            commands::bluetooth_connect,
            commands::bluetooth_manual_connect,
            commands::open_bluetooth_settings,
            commands::set_power,
            commands::set_transfer_timeout,
            commands::set_browsing,
            commands::context_menu_status,
            commands::context_menu_set,
            commands::autostart_status,
            commands::autostart_set,
            commands::send_local_clipboard,
            commands::export_logs,
            commands::reveal_path,
            commands::open_url,
            commands::firewall_status,
            commands::firewall_allow,
            cleanup::clear_local_data,
            commands::quit_app,
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            let state = app.state::<AppState>();
            let settings = state.settings();

            window::init(&handle);
            notify::register_aumid();
            commands::apply_autostart(&handle, settings.autostart);
            commands::apply_hotkey(&handle, &settings.hotkey);

            if !args.iter().any(|arg| arg == "--minimized") {
                window::show_main(&handle);
            } else {
                if let Some(window) = handle.get_webview_window("main") {
                    let _ = window.hide();
                }
            }

            // Defer disk history/feed loads and Rust/iroh/Bluetooth init off the first frame
            // so the light skeleton window paints immediately without cold-start stutter.
            let boot_app = handle.clone();
            tauri::async_runtime::spawn(async move {
                let hist_app = boot_app.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    history::ensure_loaded(&hist_app);
                    feed::ensure_loaded(&hist_app);
                })
                .await;
                let _ = tauri::Emitter::emit(&boot_app, "history-updated", ());
                let _ = tauri::Emitter::emit(&boot_app, "feed-updated", ());

                if let Err(err) = state::start_core(&boot_app).await {
                    eprintln!("AirLoom core failed to start: {err}");
                }
                let _ = clipboard_win::start(boot_app.clone());
                bluetooth::start(boot_app.clone());
                // Silent startup check: prompt only when no enabled inbound allow
                // rule covers this exe on both Private and Public profiles.
                let firewall_app = boot_app.clone();
                tauri::async_runtime::spawn(async move {
                    let allowed = tokio::task::spawn_blocking(crate::firewall::is_firewall_allowed)
                        .await
                        .unwrap_or(true);
                    if !allowed {
                        let _ = tauri::Emitter::emit(&firewall_app, "firewall-missing", ());
                    }
                });
                spawn_network_watcher(boot_app);
            });
            tray::create(&handle)?;
            spawn_power_session_watcher(handle.clone());

            if let Some(window) = handle.get_webview_window("main") {
                let window_for_event = window.clone();
                let focus_app = handle.clone();
                window.on_window_event(move |event| {
                    match event {
                        tauri::WindowEvent::CloseRequested { api, .. } => {
                            // Keep running in the tray.
                            api.prevent_close();
                            let _ = window_for_event.hide();
                            // Let the frontend drop the browse hold while hidden.
                            let _ = tauri::Emitter::emit(&window_for_event, "window-visibility", false);
                        }
                        tauri::WindowEvent::Focused(true) => {
                            if let Some(core) = focus_app.state::<AppState>().core() {
                                if !core.is_peer_online() {
                                    core.trigger_iroh_reconnect();
                                }
                            }
                            crate::bluetooth::on_window_focused(&focus_app);
                        }
                        tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop {
                            paths,
                            ..
                        }) => {
                            // 拖入文件由系统事件显式授权，供 upload_paths 白名单放行。
                            crate::paths::authorize_paths(
                                &focus_app,
                                paths.iter().cloned(),
                            );
                        }
                        _ => {}
                    }
                });
            }

            ipc::start(handle.clone());
            ipc::handle_args(&handle, args.clone());

            let power_app = handle.clone();
            tauri::async_runtime::spawn(async move {
                let mut last_error: Option<String> = None;
                loop {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    let state = power_app.state::<AppState>();
                    state.update_power_busy();
                    let expired = state.power.tick();
                    if expired {
                        {
                            let mut settings = state.settings.lock().unwrap();
                            settings.transfer_prevent_sleep = false;
                            settings.block_sleep = false;
                            let _ = settings.persist();
                        }
                        // Automatic expiry must sync the settings UI, not only
                        // the power status.
                        let settings = state.settings();
                        let _ = tauri::Emitter::emit(&power_app, "settings-changed", &settings);
                    }
                    let status = state.power.status();
                    // Surface kernel power-request failures and their recovery
                    // (and expiry) as explicit events for the UI.
                    if expired || status.error != last_error {
                        last_error = status.error.clone();
                        let _ = tauri::Emitter::emit(&power_app, "power-state", &status);
                    }
                    let _ = tauri::Emitter::emit(&power_app, "power-tick", status);
                }
            });

            Ok(())
        })
        .build(tauri::generate_context!());

    let app = match app {
        Ok(app) => app,
        Err(err) => {
            eprintln!("AirLoom failed to start: {err}");
            std::process::exit(1);
        }
    };
    app.run(|app_handle, event| {
        if matches!(event, tauri::RunEvent::Exit) {
            crate::bluetooth::shutdown(app_handle);
        }
    });
}
