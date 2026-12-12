#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! AirLoom desktop shell.
//!
//! The window, light-only theme and single-column layout are defined here and
//! in `ui/`. Network, clipboard, notification and file logic must be reached
//! exclusively through `airloom-core` (SPEC.md §1); the Tauri command layer is
//! wired in the next stage.

fn main() {
    tauri::Builder::default()
        .run(tauri::generate_context!())
        .expect("failed to run AirLoom desktop");
}
