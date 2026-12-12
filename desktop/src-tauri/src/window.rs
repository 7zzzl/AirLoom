//! Main window helpers.

use tauri::{AppHandle, Manager};

pub fn init(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        // Hard lock: the window frame and client area stay light even when the
        // Windows app theme is dark.
        let _ = window.set_theme(Some(tauri::Theme::Light));
    }
}

pub fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_theme(Some(tauri::Theme::Light));
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}
