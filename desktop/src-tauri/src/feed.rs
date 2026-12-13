//! Clipboard / notification activity feed (reverse chronological, capped).

use std::io::Cursor;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::state::AppState;

#[derive(Debug, Clone, Default, Serialize)]
pub struct FeedImage {
    pub data_url: String,
    pub width: u32,
    pub height: u32,
    /// Raw compressed bytes, kept for saving; never sent to the webview.
    #[serde(skip)]
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Default, Serialize)]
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
    let bytes = STANDARD.decode(encoded).ok()?;
    (!bytes.is_empty()).then(|| image_data_url(&bytes, "image/png"))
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
    let state = app.state::<AppState>();
    let mut feed = state.feed.lock().unwrap();
    feed.push_front(item.clone());
    while feed.len() > 200 {
        feed.pop_back();
    }
    drop(feed);
    let _ = app.emit("feed-updated", item);
}
