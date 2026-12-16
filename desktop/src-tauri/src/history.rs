//! Persistent file transfer history (separate from the home activity feed).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::feed::now_ms;
use crate::settings::data_root;
use crate::state::AppState;

const MAX_RECORDS: usize = 200;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TransferRecord {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub ts: u64,
    /// "receive" | "send"
    pub direction: String,
    #[serde(default)]
    pub channel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

fn history_path() -> PathBuf {
    data_root().join("transfer_history.json")
}

pub fn load() -> Vec<TransferRecord> {
    let path = history_path();
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save(records: &[TransferRecord]) {
    let path = history_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(records) {
        let _ = std::fs::write(path, json);
    }
}

pub fn ensure_loaded(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state
        .history_loaded
        .swap(true, std::sync::atomic::Ordering::SeqCst)
    {
        return;
    }
    let loaded = load();
    let mut guard = state.history.lock().unwrap();
    if guard.is_empty() {
        *guard = loaded;
    } else {
        for item in loaded {
            if !guard.iter().any(|existing| existing.id == item.id) {
                guard.push(item);
            }
        }
        guard.truncate(MAX_RECORDS);
    }
}

pub fn push(app: &AppHandle, mut record: TransferRecord) {
    ensure_loaded(app);
    if record.ts == 0 {
        record.ts = now_ms();
    }
    let state = app.state::<AppState>();
    let mut guard = state.history.lock().unwrap();
    if let Some(existing) = guard.iter_mut().find(|item| item.id == record.id) {
        if record.path.is_some() {
            existing.path = record.path.clone();
        }
        if !record.channel.is_empty() {
            existing.channel = record.channel.clone();
        }
        if record.size > 0 {
            existing.size = record.size;
        }
    } else {
        guard.insert(0, record);
        if guard.len() > MAX_RECORDS {
            guard.truncate(MAX_RECORDS);
        }
    }
    let snapshot = guard.clone();
    drop(guard);
    std::thread::spawn(move || save(&snapshot));
    let _ = app.emit("history-updated", ());
}

pub fn list(app: &AppHandle) -> Vec<TransferRecord> {
    ensure_loaded(app);
    app.state::<AppState>().history.lock().unwrap().clone()
}

pub fn clear(app: &AppHandle) {
    let state = app.state::<AppState>();
    state
        .history_loaded
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let mut guard = state.history.lock().unwrap();
    guard.clear();
    drop(guard);
    std::thread::spawn(|| save(&[]));
    let _ = app.emit("history-updated", ());
}
