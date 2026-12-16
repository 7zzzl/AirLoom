//! Clipboard / notification activity feed (reverse chronological, capped).

use std::io::Cursor;
use std::path::PathBuf;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::settings::data_root;
use crate::state::AppState;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FeedImage {
    pub data_url: String,
    pub width: u32,
    pub height: u32,
    /// Raw compressed bytes, kept for saving; never sent to the webview.
    #[serde(skip)]
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FeedItem {
    pub id: String,
    pub ts: u64,
    /// "clipboard" | "notification" | "file"
    pub kind: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Small PNG/JPEG data URL for display.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    /// Saved file path, when the item came from a file transfer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// "peer" (received from phone) or "local".
    pub source: String,
    /// App label for notification cards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
    /// Android package name (or a desktop app id) for grouping.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    /// Small app icon as a PNG data URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// End-to-end latency from the sender's post time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    /// Inline notification pictures (data URLs for display, bytes for saving).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<FeedImage>,
    /// Original pixel size for image cards (0 when unknown).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub width: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub height: u32,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub pinned_at: u64,
    #[serde(skip)]
    pub raw: Option<Vec<u8>>,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

/// Reads only the header to learn an image's original pixel size.
pub fn image_dims(bytes: &[u8]) -> Option<(u32, u32)> {
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    reader.into_dimensions().ok()
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub fn new_id() -> String {
    let seq = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{}-{seq}", now_ms())
}

/// Downsizes an image to a compact preview data URL.
pub fn preview_data_url(bytes: &[u8]) -> Option<String> {
    let decoded = image::load_from_memory(bytes).ok()?;
    let preview = decoded.thumbnail(560, 560).to_rgba8();
    let mut jpeg = Vec::new();
    let mut cursor = Cursor::new(&mut jpeg);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut cursor, 80)
        .encode(
            preview.as_raw(),
            preview.width(),
            preview.height(),
            image::ExtendedColorType::Rgba8,
        )
        .ok()?;
    Some(format!("data:image/jpeg;base64,{}", STANDARD.encode(jpeg)))
}

pub fn image_data_url(bytes: &[u8], mime: &str) -> String {
    format!("data:{mime};base64,{}", STANDARD.encode(bytes))
}

/// Turns the base64 icon carried by a notification into a displayable data URL.
pub fn icon_data_url(encoded: &str) -> Option<String> {
    let trimmed = encoded.trim();
    let b64 = trimmed
        .strip_prefix("data:image/png;base64,")
        .or_else(|| trimmed.strip_prefix("data:image/webp;base64,"))
        .unwrap_or(trimmed);
    let bytes = STANDARD.decode(b64).ok()?;
    (!bytes.is_empty()).then(|| image_data_url(&bytes, "image/png"))
}

fn icons_dir() -> PathBuf {
    data_root().join("app_icons")
}

fn feed_path() -> PathBuf {
    data_root().join("feed.json")
}

fn safe_package_key(package: &str) -> String {
    package
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Resolves and persists an app icon per Android package name without re-decoding
/// or re-writing disk files when the same package sends subsequent notifications.
pub fn resolve_cached_icon(
    app: &AppHandle,
    package: &str,
    encoded_opt: Option<&str>,
) -> Option<String> {
    let pkg = package.trim();
    if pkg.is_empty() {
        return encoded_opt.and_then(icon_data_url);
    }
    let state = app.state::<AppState>();
    if let Some(cached) = state.icon_cache.lock().unwrap().get(pkg).cloned() {
        return Some(cached);
    }

    let safe_name = safe_package_key(pkg);
    let file_path = icons_dir().join(format!("{safe_name}.png"));
    if let Ok(disk_bytes) = std::fs::read(&file_path) {
        if !disk_bytes.is_empty() {
            let url = image_data_url(&disk_bytes, "image/png");
            state
                .icon_cache
                .lock()
                .unwrap()
                .insert(pkg.to_string(), url.clone());
            return Some(url);
        }
    }

    let raw_encoded = encoded_opt?.trim();
    let b64 = raw_encoded
        .strip_prefix("data:image/png;base64,")
        .or_else(|| raw_encoded.strip_prefix("data:image/webp;base64,"))
        .unwrap_or(raw_encoded);
    let bytes = STANDARD.decode(b64).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let dir = icons_dir();
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = std::fs::write(&file_path, &bytes);
    }
    let url = image_data_url(&bytes, "image/png");
    state
        .icon_cache
        .lock()
        .unwrap()
        .insert(pkg.to_string(), url.clone());
    Some(url)
}

fn sort_items(items: &mut Vec<FeedItem>) {
    items.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| if b.pinned { b.pinned_at.cmp(&a.pinned_at) } else { std::cmp::Ordering::Equal })
            .then_with(|| b.ts.cmp(&a.ts))
    });
}

fn save_snapshot(items: Vec<FeedItem>) {
    let path = feed_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // Strip large icon payloads from feed.json when package icon cache holds them on disk.
    let compact: Vec<FeedItem> = items
        .into_iter()
        .take(200)
        .map(|mut item| {
            if item.package.as_deref().is_some_and(|p| !p.trim().is_empty()) {
                item.icon = None;
            }
            item
        })
        .collect();
    if let Ok(json) = serde_json::to_string(&compact) {
        let _ = std::fs::write(path, json);
    }
}

pub fn ensure_loaded(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state
        .feed_loaded
        .swap(true, std::sync::atomic::Ordering::SeqCst)
    {
        return;
    }
    let mut loaded: Vec<FeedItem> = std::fs::read_to_string(feed_path())
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    loaded.retain(|item| item.kind != "file");
    for item in &mut loaded {
        if item.icon.is_none() {
            if let Some(pkg) = item.package.as_deref() {
                item.icon = resolve_cached_icon(app, pkg, None);
            }
        }
    }
    sort_items(&mut loaded);
    let mut guard = state.feed.lock().unwrap();
    // Merge any items that arrived asynchronously while startup read ran.
    for existing in guard.iter() {
        if !loaded.iter().any(|item| item.id == existing.id) {
            loaded.push(existing.clone());
        }
    }
    sort_items(&mut loaded);
    loaded.truncate(200);
    *guard = loaded.into_iter().collect();
}

/// Decodes one inline notification picture into a feed image.
pub fn feed_image(encoded: &str, mime: &str, width: u32, height: u32) -> Option<FeedImage> {
    let bytes = STANDARD.decode(encoded).ok()?;
    if bytes.is_empty() {
        return None;
    }
    Some(FeedImage {
        data_url: image_data_url(&bytes, mime),
        width,
        height,
        bytes,
    })
}

pub fn push(app: &AppHandle, item: FeedItem) {
    ensure_loaded(app);
    let state = app.state::<AppState>();
    let snapshot: Vec<FeedItem> = {
        let mut feed = state.feed.lock().unwrap();
        feed.push_front(item.clone());
        let mut sorted: Vec<FeedItem> = feed.drain(..).collect();
        sort_items(&mut sorted);
        while sorted.len() > 200 {
            if let Some(idx) = sorted.iter().rposition(|entry| !entry.pinned) {
                sorted.remove(idx);
            } else {
                sorted.pop();
            }
        }
        *feed = sorted.iter().cloned().collect();
        sorted
    };
    std::thread::spawn(move || save_snapshot(snapshot));
    let _ = app.emit("feed-updated", item);
}

pub fn toggle_pin(app: &AppHandle, id: &str) -> Result<Vec<FeedItem>, String> {
    ensure_loaded(app);
    let state = app.state::<AppState>();
    let snapshot: Vec<FeedItem> = {
        let mut feed = state.feed.lock().unwrap();
        let mut found = false;
        let now = now_ms();
        for item in feed.iter_mut() {
            if item.id == id {
                item.pinned = !item.pinned;
                item.pinned_at = if item.pinned { now } else { 0 };
                found = true;
                break;
            }
        }
        if !found {
            return Err("记录不存在".to_string());
        }
        let mut sorted: Vec<FeedItem> = feed.drain(..).collect();
        sort_items(&mut sorted);
        *feed = sorted.iter().cloned().collect();
        sorted
    };
    let for_disk = snapshot.clone();
    std::thread::spawn(move || save_snapshot(for_disk));
    Ok(snapshot)
}

pub fn remove(app: &AppHandle, id: &str) {
    ensure_loaded(app);
    let state = app.state::<AppState>();
    let snapshot: Vec<FeedItem> = {
        let mut feed = state.feed.lock().unwrap();
        feed.retain(|item| item.id != id);
        feed.iter().cloned().collect()
    };
    std::thread::spawn(move || save_snapshot(snapshot));
}

pub fn clear(app: &AppHandle) {
    let state = app.state::<AppState>();
    state.feed_loaded.store(true, std::sync::atomic::Ordering::SeqCst);
    state.feed.lock().unwrap().clear();
    std::thread::spawn(move || {
        let _ = std::fs::remove_file(feed_path());
    });
    let _ = app.emit("feed-cleared", ());
}
