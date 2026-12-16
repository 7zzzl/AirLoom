#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bluetooth;
mod clipboard_win;
mod commands;
mod context_menu;
mod feed;
mod firewall;
mod history;
mod ipc;
mod nearby;
mod notify;
mod power;
mod settings;
mod state;
mod tray;
mod window;

use std::time::Duration;

use tauri::Manager;
use tauri_plugin_global_shortcut::ShortcutState;
use windows::Win32::NetworkManagement::IpHelper::NotifyAddrChange;

use state::AppState;

/// Watches OS IPv4 address/interface transitions (Wi-Fi <-> hotspot / wake)
/// and debounces 300 ms before refreshing iroh interfaces & backoff.
fn spawn_network_watcher(app: tauri::AppHandle) {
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
            if core.wifi_direct_starting() || core.wifi_direct_active() {
                continue;
            }
            core.trigger_iroh_reconnect();
            let core_async = core.clone();
            tauri::async_runtime::spawn(async move {
                core_async.notify_network_change().await;
            });
        })
        .ok();
}

fn main() {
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
        );

    let app = builder
        .manage(AppState::new())
        .invoke_handler(tauri::generate_handler![
            commands::get_status,
            commands::get_settings,
            commands::save_settings,
            commands::pairing_payload,
            commands::refresh_code,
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
            commands::copy_remote_image,
            commands::feed_items,
            commands::toggle_pin_feed,
            commands::remove_feed_item,
            commands::is_debug_build,
            commands::clear_feed,
            commands::copy_feed,
            commands::save_feed_images,
            commands::transfers,
            commands::transfer_action,
            commands::transfer_history,
            commands::clear_transfer_history,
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
            commands::quit_app,
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            let state = app.state::<AppState>();
            let settings = state.settings();

            window::init(&handle);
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

            if let Some(window) = handle.get_webview_window("main") {
                let window_for_event = window.clone();
                let focus_app = handle.clone();
                window.on_window_event(move |event| {
                    match event {
                        tauri::WindowEvent::CloseRequested { api, .. } => {
                            // Keep running in the tray.
                            api.prevent_close();
                            let _ = window_for_event.hide();
                        }
                        tauri::WindowEvent::Focused(true) => {
                            if let Some(core) = focus_app.state::<AppState>().core() {
                                if !core.is_peer_online() {
                                    core.trigger_iroh_reconnect();
                                }
                            }
                            crate::bluetooth::on_window_focused(&focus_app);
                        }
                        _ => {}
                    }
                });
            }

            ipc::start(handle.clone());
            ipc::handle_args(&handle, args.clone());

            let power_app = handle.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    let state = power_app.state::<AppState>();
                    state.update_power_busy();
                    let expired = state.power.tick();
                    if expired {
                        let mut settings = state.settings.lock().unwrap();
                        settings.transfer_prevent_sleep = false;
                        settings.block_sleep = false;
                        let _ = settings.persist();
                    }
                    let _ = tauri::Emitter::emit(&power_app, "power-tick", state.power.status());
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
