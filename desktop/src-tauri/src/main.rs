#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod clipboard_win;
mod commands;
mod context_menu;
mod feed;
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

use state::AppState;

fn main() {
    let args: Vec<String> = std::env::args().collect();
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
            commands::forget_peer,
            commands::list_roots,
            commands::list_dir,
            commands::thumbnail,
            commands::choose_save_dir,
            commands::choose_root_dir,
            commands::upload_dialog,
            commands::upload_paths,
            commands::download,
            commands::delete_remote,
            commands::copy_remote_image,
            commands::feed_items,
            commands::clear_feed,
            commands::copy_feed,
            commands::save_feed_images,
            commands::transfers,
            commands::transfer_action,
            commands::power_status,
            commands::prepare_high_speed,
            commands::nearby_status,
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
            commands::quit_app,
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            let state = app.state::<AppState>();
            let settings = state.settings();

            window::init(&handle);
            commands::apply_autostart(&handle, settings.autostart);
            commands::apply_hotkey(&handle, &settings.hotkey);

            // Core must be listening before the UI can pair or browse.
            if let Err(err) = tauri::async_runtime::block_on(state::start_core(&handle)) {
                eprintln!("AirLoom core failed to start: {err}");
            }
            tray::create(&handle)?;
            let _ = clipboard_win::start(handle.clone());
            nearby::start(handle.clone());

            if !args.iter().any(|arg| arg == "--minimized") {
                window::show_main(&handle);
            } else {
                if let Some(window) = handle.get_webview_window("main") {
                    let _ = window.hide();
                }
            }

            if let Some(window) = handle.get_webview_window("main") {
                let window_for_event = window.clone();
                window.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                        // Keep running in the tray.
                        api.prevent_close();
                        let _ = window_for_event.hide();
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
        .run(tauri::generate_context!());

    if let Err(err) = app {
        eprintln!("AirLoom failed to start: {err}");
        std::process::exit(1);
    }
}
