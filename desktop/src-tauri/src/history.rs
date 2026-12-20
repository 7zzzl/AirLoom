//! Persistent file transfer history (separate from the home activity feed).

use std::path::PathBuf;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::feed::{now_ms, SnapshotWriter};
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

fn history_writer() -> &'static SnapshotWriter<Vec<TransferRecord>> {
    static WRITER: OnceLock<SnapshotWriter<Vec<TransferRecord>>> = OnceLock::new();
    WRITER.get_or_init(|| SnapshotWriter::new(history_path(), "history", true))
}

fn save(records: &[TransferRecord]) {
    history_writer().submit(records.to_vec());
}

/// Serializes the initial disk load against `clear`, so an in-progress load
/// cannot merge pre-clear records back into memory after it finishes.
static LOAD_GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn ensure_loaded(app: &AppHandle) {
    let state = app.state::<AppState>();
    let _gate = LOAD_GATE.lock().unwrap();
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
    // Submit while still holding the history lock so snapshot generations
    // follow state mutation order, including clears racing with this push.
    save(&guard);
    drop(guard);
    let _ = app.emit("history-updated", ());
}

pub fn list(app: &AppHandle) -> Vec<TransferRecord> {
    ensure_loaded(app);
    app.state::<AppState>().history.lock().unwrap().clone()
}

/// Deletes one transfer history record only; saved local files are untouched.
pub fn remove(app: &AppHandle, id: &str) {
    ensure_loaded(app);
    let state = app.state::<AppState>();
    let mut guard = state.history.lock().unwrap();
    let before = guard.len();
    guard.retain(|item| item.id != id);
    if guard.len() == before {
        return;
    }
    save(&guard);
    drop(guard);
    let _ = app.emit("history-updated", ());
}

pub fn clear(app: &AppHandle) {
    let state = app.state::<AppState>();
    let _gate = LOAD_GATE.lock().unwrap();
    state
        .history_loaded
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let mut guard = state.history.lock().unwrap();
    guard.clear();
    // Enqueue the clear before a racing push can publish a newer snapshot.
    history_writer().clear();
    drop(guard);
    drop(_gate);
    let _ = app.emit("history-updated", ());
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::{Serialize, Serializer};
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Condvar, Mutex};

    struct TempHistoryDir {
        path: PathBuf,
    }

    impl TempHistoryDir {
        fn new(tag: &str) -> Self {
            static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);
            let path = std::env::temp_dir().join(format!(
                "airloom-history-test-{tag}-{}-{}",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn file(&self) -> PathBuf {
            self.path.join("transfer_history.json")
        }
    }

    impl Drop for TempHistoryDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[derive(Default)]
    struct GateState {
        started: bool,
        released: bool,
    }

    #[derive(Default)]
    struct RecordGate {
        state: Mutex<GateState>,
        wake: Condvar,
    }

    impl RecordGate {
        fn wait_started(&self) {
            let mut state = self.state.lock().unwrap();
            while !state.started {
                state = self.wake.wait(state).unwrap();
            }
        }

        fn release(&self) {
            let mut state = self.state.lock().unwrap();
            state.released = true;
            self.wake.notify_all();
        }
    }

    /// Serializes as a plain `Vec<TransferRecord>`, optionally blocking before
    /// it writes, like a slow history snapshot already in flight.
    struct HistorySnapshot {
        records: Vec<TransferRecord>,
        gate: Option<Arc<RecordGate>>,
    }

    impl HistorySnapshot {
        fn plain(records: Vec<TransferRecord>) -> Self {
            Self {
                records,
                gate: None,
            }
        }

        fn gated(records: Vec<TransferRecord>, gate: Arc<RecordGate>) -> Self {
            Self {
                records,
                gate: Some(gate),
            }
        }
    }

    impl Serialize for HistorySnapshot {
        fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            if let Some(gate) = &self.gate {
                let mut state = gate.state.lock().unwrap();
                state.started = true;
                gate.wake.notify_all();
                while !state.released {
                    state = gate.wake.wait(state).unwrap();
                }
            }
            self.records.serialize(serializer)
        }
    }

    fn record(id: &str, ts: u64) -> TransferRecord {
        TransferRecord {
            id: id.to_string(),
            name: format!("{id}.bin"),
            size: ts,
            ts,
            direction: "send".to_string(),
            channel: "lan".to_string(),
            path: Some(format!("C:/AirLoom/{id}.bin")),
        }
    }

    fn saved_ids(path: &Path) -> Vec<String> {
        let saved: Vec<TransferRecord> =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        saved.into_iter().map(|item| item.id).collect()
    }

    fn file_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn history_writer_newer_snapshot_wins_when_older_write_is_overtaken() {
        let dir = TempHistoryDir::new("overtaken");
        let path = dir.file();
        let gate = Arc::new(RecordGate::default());
        {
            let writer = SnapshotWriter::<HistorySnapshot>::new(path.clone(), "history-test", true);
            writer.submit(HistorySnapshot::gated(vec![record("old", 1)], gate.clone()));
            gate.wait_started();

            // Both newer snapshots arrive while the old generation is still
            // being serialized. Only the last submitted one may reach disk.
            writer.submit(HistorySnapshot::plain(vec![record("middle", 2)]));
            writer.submit(HistorySnapshot::plain(vec![record("newest", 3)]));
            gate.release();
            writer.flush();

            assert_eq!(saved_ids(&path), vec!["newest"]);
            assert_eq!(file_names(&dir.path), vec!["transfer_history.json"]);
        }
    }

    #[test]
    fn history_clear_is_not_revived_by_an_inflight_old_snapshot() {
        let dir = TempHistoryDir::new("clear");
        let path = dir.file();
        let gate = Arc::new(RecordGate::default());
        {
            let writer = SnapshotWriter::<HistorySnapshot>::new(path.clone(), "history-test", true);
            writer.submit(HistorySnapshot::plain(vec![record("seed", 1)]));
            writer.flush();
            assert_eq!(saved_ids(&path), vec!["seed"]);

            writer.submit(HistorySnapshot::gated(
                vec![record("pre-clear", 2)],
                gate.clone(),
            ));
            gate.wait_started();
            writer.clear();
            gate.release();
            writer.flush();
            assert!(
                !path.exists(),
                "an older in-flight snapshot must not resurrect cleared history"
            );
            assert!(file_names(&dir.path).is_empty());

            // A push after the clear is still persisted and remains the final state.
            writer.submit(HistorySnapshot::plain(vec![record("after-clear", 3)]));
            writer.flush();
            assert_eq!(saved_ids(&path), vec!["after-clear"]);
            assert_eq!(file_names(&dir.path), vec!["transfer_history.json"]);
        }
    }
}
