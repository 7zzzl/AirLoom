//! Clipboard / notification activity feed (reverse chronological, capped).

use std::collections::HashSet;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use image::{RgbImage, RgbaImage};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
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
    /// 图片内容哈希（规范化 PNG 的 SHA-256 十六进制），用于幂等合并/防重。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    /// 缩略图缓存文件名/路径（通过加密自定义协议读取）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb_path: Option<String>,
    /// 原分辨率原图缓存路径（大图预览、复制、另存为使用）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_path: Option<String>,
    #[serde(skip)]
    pub raw: Option<Vec<u8>>,
}

/// 单条通知允许携带的图片数量与体积上限。
pub const MAX_NOTIFICATION_IMAGES: usize = 4;
pub const MAX_NOTIFICATION_IMAGE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_NOTIFICATION_TOTAL_IMAGE_BYTES: usize = 8 * 1024 * 1024;

/// 本地图片预览缓存（`local_*`）保留的最大文件数量。
pub const MAX_LOCAL_PREVIEW_CACHE: usize = 64;

/// 通知图片 MIME 白名单：只接受安全位图格式。
pub fn allowed_notification_mime(mime: &str) -> Option<&'static str> {
    match mime.trim().to_ascii_lowercase().as_str() {
        "image/png" => Some("image/png"),
        "image/jpeg" | "image/jpg" => Some("image/jpeg"),
        "image/webp" => Some("image/webp"),
        _ => None,
    }
}

fn canonical_bitmap_mime(bytes: &[u8]) -> Option<&'static str> {
    match image::guess_format(bytes).ok()? {
        image::ImageFormat::Png => Some("image/png"),
        image::ImageFormat::Jpeg => Some("image/jpeg"),
        image::ImageFormat::WebP => Some("image/webp"),
        _ => None,
    }
}

impl FeedImage {
    /// 重启后 `bytes` 不随 `feed.json` 持久化，此时从缓存的 `data_url` 解码恢复。
    pub fn recover_bytes(&self) -> Result<Vec<u8>, String> {
        if !self.bytes.is_empty() {
            return Ok(self.bytes.clone());
        }
        if let Some(bytes) = decode_feed_image_data_url(&self.data_url) {
            if !bytes.is_empty() {
                return Ok(bytes);
            }
        }
        Err("图片数据无效，无法保存".into())
    }
}

/// 严格解析安全图片 data URL 并返回原始字节；非法前缀/非位图数据一律拒绝。
pub fn decode_feed_image_data_url(data_url: &str) -> Option<Vec<u8>> {
    let trimmed = data_url.trim();
    let (header, payload) = trimmed.split_once(',')?;
    let lower_header = header.to_ascii_lowercase();
    let meta = lower_header.strip_prefix("data:")?;
    let mut parts = meta.split(';');
    let mime = parts.next()?;
    if allowed_notification_mime(mime).is_none() {
        return None;
    }
    if !parts.any(|part| part.trim() == "base64") {
        return None;
    }
    if payload.trim().len() > MAX_NOTIFICATION_IMAGE_BYTES * 2 {
        return None;
    }
    let bytes = STANDARD.decode(payload.trim()).ok()?;
    if bytes.is_empty() || bytes.len() > MAX_NOTIFICATION_IMAGE_BYTES {
        return None;
    }
    canonical_bitmap_mime(&bytes)?;
    Some(bytes)
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

/// Hard cap for the in-memory and persisted feed.
const MAX_FEED_ITEMS: usize = 200;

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

/// 把 RGBA 合成到白色背景上再输出 RGB，避免 JPEG 编码拒绝 Rgba8 或透明区域发黑。
pub fn flatten_rgba_on_white(rgba: &RgbaImage) -> RgbImage {
    let (width, height) = rgba.dimensions();
    let mut out = RgbImage::new(width, height);
    for (src, dst) in rgba.pixels().zip(out.pixels_mut()) {
        let alpha = u32::from(src[3]);
        let inv = 255 - alpha;
        dst[0] = ((u32::from(src[0]) * alpha + 255 * inv) / 255) as u8;
        dst[1] = ((u32::from(src[1]) * alpha + 255 * inv) / 255) as u8;
        dst[2] = ((u32::from(src[2]) * alpha + 255 * inv) / 255) as u8;
    }
    out
}

pub fn encode_thumbnail_jpeg(rgba: &RgbaImage) -> Option<Vec<u8>> {
    let rgb = flatten_rgba_on_white(rgba);
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 82)
        .encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .ok()?;
    Some(jpeg)
}

/// Downsizes an image to a compact preview data URL (fallback when cache files fail).
pub fn preview_data_url(bytes: &[u8]) -> Option<String> {
    let decoded = image::load_from_memory(bytes).ok()?;
    let preview = if decoded.width() > 560 || decoded.height() > 560 {
        decoded.resize(560, 560, image::imageops::FilterType::Triangle)
    } else {
        decoded
    };
    let rgba = preview.to_rgba8();
    let jpeg = encode_thumbnail_jpeg(&rgba)?;
    Some(format!("data:image/jpeg;base64,{}", STANDARD.encode(jpeg)))
}

pub fn image_data_url(bytes: &[u8], mime: &str) -> String {
    format!("data:{mime};base64,{}", STANDARD.encode(bytes))
}

/// 图片缓存目录：原图与缩略图只通过自定义安全协议 `airloomimg` 提供给前端。
pub fn image_cache_dir() -> PathBuf {
    data_root().join("image_cache")
}

/// 图片内容哈希：先规范化成 PNG 再计算 SHA-256 十六进制，保证同一像素内容得到相同哈希。
pub fn image_content_hash(bytes: &[u8]) -> String {
    let canonical =
        crate::clipboard_win::canonical_png(bytes).unwrap_or_else(|_| bytes.to_vec());
    hex::encode(Sha256::digest(&canonical))
}

fn safe_file_stem(id: &str) -> String {
    let sanitized: String = id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        new_id()
    } else {
        sanitized
    }
}

/// 把原图与清晰的卡片缩略图写入缓存目录；原图保持原分辨率原始字节，不做压缩。
pub(crate) fn cache_image_assets_in(
    dir: &Path,
    id: &str,
    bytes: &[u8],
) -> (Option<PathBuf>, Option<PathBuf>) {
    let Ok(decoded) = image::load_from_memory(bytes) else {
        return (None, None);
    };
    if std::fs::create_dir_all(dir).is_err() {
        return (None, None);
    }
    let stem = safe_file_stem(id);
    let ext = image::guess_format(bytes)
        .ok()
        .and_then(|format| format.extensions_str().first().copied())
        .unwrap_or("png");
    let image_path = dir.join(format!("{stem}.{ext}"));
    if std::fs::write(&image_path, bytes).is_err() {
        return (None, None);
    }
    let thumb_source = if decoded.width() > 560 || decoded.height() > 560 {
        decoded.resize(560, 560, image::imageops::FilterType::Triangle)
    } else {
        decoded
    };
    let rgba = thumb_source.to_rgba8();
    let Some(jpeg) = encode_thumbnail_jpeg(&rgba) else {
        return (None, Some(image_path));
    };
    let thumb_path = dir.join(format!("{stem}_thumb.jpg"));
    if std::fs::write(&thumb_path, &jpeg).is_ok() {
        (Some(thumb_path), Some(image_path))
    } else {
        (None, Some(image_path))
    }
}

pub(crate) fn build_image_item_in(
    cache_dir: &Path,
    id: String,
    ts: u64,
    bytes: &[u8],
    title: &str,
    source: &str,
    saved_path: Option<String>,
) -> FeedItem {
    let dims = image_dims(bytes);
    let (thumb, image) = cache_image_assets_in(cache_dir, &id, bytes);
    let preview = if thumb.is_none() {
        preview_data_url(bytes)
    } else {
        None
    };
    FeedItem {
        id,
        ts,
        kind: "clipboard".into(),
        title: title.into(),
        text: None,
        preview,
        path: saved_path,
        source: source.into(),
        width: dims.map(|value| value.0).unwrap_or(0),
        height: dims.map(|value| value.1).unwrap_or(0),
        content_hash: Some(image_content_hash(bytes)),
        thumb_path: thumb.map(|path| path.display().to_string()),
        image_path: image.map(|path| path.display().to_string()),
        raw: Some(bytes.to_vec()),
        ..Default::default()
    }
}

/// 统一的本机/远端图片入列入口：落地原图与缩略图缓存，并按内容哈希幂等合并。
pub fn push_clipboard_image(
    app: &AppHandle,
    bytes: &[u8],
    title: &str,
    source: &str,
    saved_path: Option<String>,
) {
    let item = build_image_item_in(
        &image_cache_dir(),
        new_id(),
        now_ms(),
        bytes,
        title,
        source,
        saved_path,
    );
    push(app, item);
}

/// 把本机文件复制到安全协议的缓存目录用于本地图片预览，返回缓存文件名。
pub fn cache_local_image_for_preview(source: &Path, bytes: &[u8]) -> Result<String, String> {
    let dir = image_cache_dir();
    std::fs::create_dir_all(&dir).map_err(|err| format!("创建图片缓存目录失败：{err}"))?;
    let ext = image::guess_format(bytes)
        .ok()
        .and_then(|format| format.extensions_str().first().copied())
        .map(str::to_string)
        .or_else(|| {
            source
                .extension()
                .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        })
        .filter(|ext| matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp"))
        .unwrap_or_else(|| "png".to_string());
    let hash = hex::encode(Sha256::digest(bytes));
    let name = format!("local_{}.{}", &hash[..24], ext);
    let target = dir.join(&name);
    if !target.is_file() {
        std::fs::write(&target, bytes).map_err(|err| format!("写入图片预览缓存失败：{err}"))?;
    } else if let Ok(file) = std::fs::OpenOptions::new().write(true).open(&target) {
        let _ = file.set_modified(std::time::SystemTime::now());
    }
    prune_local_preview_cache(&dir, MAX_LOCAL_PREVIEW_CACHE);
    Ok(name)
}

fn prune_local_preview_cache(dir: &Path, limit: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut local_files: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        if !name.starts_with("local_") || !is_safe_cache_name(name) {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        local_files.push((modified, path));
    }
    local_files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, path) in local_files.into_iter().skip(limit) {
        let _ = std::fs::remove_file(path);
    }
}

/// 扫描 `image_cache`：删除未被 Feed 引用的孤儿缓存，并保留最近的本地预览上限。
fn cleanup_image_cache_dir(dir: &Path, items: &[FeedItem]) {
    let referenced: HashSet<String> = items
        .iter()
        .flat_map(|item| [item.thumb_path.as_deref(), item.image_path.as_deref()])
        .flatten()
        .filter_map(|path| {
            Path::new(path)
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_string)
        })
        .collect();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        if !is_safe_cache_name(name) || name.starts_with("local_") {
            continue;
        }
        if !referenced.contains(name) {
            let _ = std::fs::remove_file(&path);
        }
    }
    prune_local_preview_cache(dir, MAX_LOCAL_PREVIEW_CACHE);
}

/// 通过本地 Tauri 命令读取缓存图片并返回 data URL，作为 asset/自定义协议均失败时的最终兜底。
pub fn cached_image_data_url(name: &str) -> Result<String, String> {
    cached_image_data_url_in(&image_cache_dir(), name)
}

fn cached_image_data_url_in(dir: &Path, name: &str) -> Result<String, String> {
    if !is_safe_cache_name(name) {
        return Err("非法的缓存图片名".into());
    }
    let path = dir.join(name);
    let bytes = std::fs::read(&path).map_err(|_| "图片缓存文件不存在".to_string())?;
    if bytes.is_empty() {
        return Err("图片缓存文件为空".into());
    }
    Ok(image_data_url(&bytes, image_mime_for_name(name)))
}

fn remove_cached_file(path: &str) {
    let dir = image_cache_dir();
    let path = Path::new(path);
    if path.parent() == Some(dir.as_path()) {
        let _ = std::fs::remove_file(path);
    }
}

fn clear_image_cache_dir() {
    let dir = image_cache_dir();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            if entry.path().is_file() {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

/// 自定义安全资源协议 `airloomimg` 的请求处理：只允许读取缓存目录下的图片文件名。
pub fn serve_cached_image(
    request: &tauri::http::Request<Vec<u8>>,
) -> tauri::http::Response<Vec<u8>> {
    let encoded = request.uri().path().trim_start_matches('/');
    let name = percent_decode(encoded);
    if !is_safe_cache_name(&name) {
        return empty_response(tauri::http::StatusCode::NOT_FOUND);
    }
    let path = image_cache_dir().join(&name);
    match std::fs::read(&path) {
        Ok(bytes) => tauri::http::Response::builder()
            .status(tauri::http::StatusCode::OK)
            .header("Content-Type", image_mime_for_name(&name))
            .header("Cache-Control", "no-store")
            .body(bytes)
            .unwrap_or_else(|_| empty_response(tauri::http::StatusCode::INTERNAL_SERVER_ERROR)),
        Err(_) => empty_response(tauri::http::StatusCode::NOT_FOUND),
    }
}

fn empty_response(status: tauri::http::StatusCode) -> tauri::http::Response<Vec<u8>> {
    tauri::http::Response::builder()
        .status(status)
        .body(Vec::new())
        .expect("static response")
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hi = (bytes[index + 1] as char).to_digit(16);
            let lo = (bytes[index + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8(out).unwrap_or_default()
}

fn is_safe_cache_name(name: &str) -> bool {
    if name.is_empty()
        || name.len() > 128
        || name.starts_with('.')
        || name.contains("..")
        || !name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        return false;
    }
    matches!(
        Path::new(name)
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp")
    )
}

fn image_mime_for_name(name: &str) -> &'static str {
    match Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("bmp") => "image/bmp",
        _ => "application/octet-stream",
    }
}

/// 严格解码通知图标：兼容裸 base64 与常见的 `data:image/...;base64,` 前缀，
/// 只接受真实 PNG/JPEG/WebP 位图，并返回规范化 MIME。
fn decode_icon_payload(encoded: &str) -> Option<(Vec<u8>, &'static str)> {
    let trimmed = encoded.trim();
    if trimmed.is_empty() {
        return None;
    }
    let b64 = if let Some(rest) = trimmed.strip_prefix("data:") {
        let (header, payload) = rest.split_once(',')?;
        let lower = header.to_ascii_lowercase();
        let mut parts = lower.split(';');
        let mime = parts.next()?;
        allowed_notification_mime(mime)?;
        if !parts.any(|part| part.trim() == "base64") {
            return None;
        }
        payload.trim()
    } else {
        trimmed
    };
    if b64.len() > MAX_NOTIFICATION_IMAGE_BYTES * 2 {
        return None;
    }
    let bytes = STANDARD.decode(b64).ok()?;
    if bytes.is_empty() || bytes.len() > MAX_NOTIFICATION_IMAGE_BYTES {
        return None;
    }
    let mime = canonical_bitmap_mime(&bytes)?;
    Some((bytes, mime))
}

/// Turns the base64 icon carried by a notification into a displayable data URL.
pub fn icon_data_url(encoded: &str) -> Option<String> {
    let (bytes, mime) = decode_icon_payload(encoded)?;
    Some(image_data_url(&bytes, mime))
}

fn icons_dir() -> PathBuf {
    data_root().join("app_icons")
}

fn feed_path() -> PathBuf {
    data_root().join("feed.json")
}

/// A small, bounded persistence mailbox shared by the activity feed and the
/// transfer history. Producers only publish the newest snapshot; one worker
/// thread writes it to a sibling temp file and atomically replaces the target.
/// A snapshot overtaken while it is being encoded is discarded before commit.
pub(crate) struct SnapshotWriter<T: Serialize + Send + 'static> {
    shared: Arc<SnapshotWriterShared<T>>,
}

struct SnapshotWriterShared<T> {
    path: PathBuf,
    label: &'static str,
    pretty: bool,
    state: Mutex<SnapshotWriterState<T>>,
    wake: Condvar,
}

struct SnapshotWriterState<T> {
    latest_generation: u64,
    pending: Option<PendingSnapshot<T>>,
    busy: bool,
    closed: bool,
    /// A clear was submitted after the last successful persistence. It stays
    /// pending even when a newer snapshot replaces the queued Clear job, so a
    /// failed write can never expose the pre-clear file again.
    clear_barrier: bool,
}

struct PendingSnapshot<T> {
    generation: u64,
    action: SnapshotAction<T>,
}

enum SnapshotAction<T> {
    Write(T),
    Clear,
}

fn lock_snapshot_mutex<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn log_snapshot_error(label: &str, path: &Path, error: &str) {
    eprintln!(
        "[airloom][{label}] persistence failed for {}: {error}",
        path.display()
    );
}

impl<T: Serialize + Send + 'static> SnapshotWriter<T> {
    pub(crate) fn new(path: PathBuf, label: &'static str, pretty: bool) -> Self {
        let shared = Arc::new(SnapshotWriterShared {
            path,
            label,
            pretty,
            state: Mutex::new(SnapshotWriterState {
                latest_generation: 0,
                pending: None,
                busy: false,
                closed: false,
                clear_barrier: false,
            }),
            wake: Condvar::new(),
        });
        let weak = Arc::downgrade(&shared);
        if let Err(err) = std::thread::Builder::new()
            .name(format!("airloom-{label}-writer"))
            .spawn(move || snapshot_writer_loop(weak))
        {
            log_snapshot_error(
                label,
                &shared.path,
                &format!("writer thread start failed: {err}"),
            );
        }
        Self { shared }
    }

    /// Queues a complete snapshot. At most one pending snapshot is retained;
    /// replacing it never blocks the calling UI or async runtime thread.
    pub(crate) fn submit(&self, snapshot: T) {
        self.enqueue(SnapshotAction::Write(snapshot));
    }

    /// Queues removal of the persisted file. Any older in-flight snapshot is
    /// prevented from being committed after a newer clear/push is submitted.
    pub(crate) fn clear(&self) {
        self.enqueue(SnapshotAction::Clear);
    }

    fn enqueue(&self, action: SnapshotAction<T>) {
        let mut state = lock_snapshot_mutex(&self.shared.state);
        state.latest_generation = state.latest_generation.wrapping_add(1);
        let generation = state.latest_generation;
        if matches!(&action, SnapshotAction::Clear) {
            state.clear_barrier = true;
        }
        state.pending = Some(PendingSnapshot { generation, action });
        self.shared.wake.notify_one();
    }

    #[cfg(test)]
    pub(crate) fn flush(&self) {
        let mut state = lock_snapshot_mutex(&self.shared.state);
        while state.pending.is_some() || state.busy {
            state = self
                .shared
                .wake
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }
}

impl<T: Serialize + Send + 'static> Drop for SnapshotWriter<T> {
    fn drop(&mut self) {
        let mut state = lock_snapshot_mutex(&self.shared.state);
        state.closed = true;
        self.shared.wake.notify_all();
    }
}

fn snapshot_writer_loop<T: Serialize + Send + 'static>(weak: Weak<SnapshotWriterShared<T>>) {
    loop {
        let Some(shared) = weak.upgrade() else {
            break;
        };
        let job = {
            let mut state = lock_snapshot_mutex(&shared.state);
            loop {
                if let Some(job) = state.pending.take() {
                    state.busy = true;
                    break Some(job);
                }
                if state.closed {
                    break None;
                }
                state = shared
                    .wake
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        };
        let Some(job) = job else {
            break;
        };
        process_snapshot_job(&shared, job);
        let mut state = lock_snapshot_mutex(&shared.state);
        state.busy = false;
        shared.wake.notify_all();
    }
}

/// If a clear has not yet reached disk and the newest write cannot be
/// persisted, remove the pre-clear file instead of leaving old data behind.
/// Runs only on the writer thread while holding the state lock, so it cannot
/// race a newer commit.
fn finish_failed_write<T>(shared: &SnapshotWriterShared<T>, generation: u64) {
    let mut state = lock_snapshot_mutex(&shared.state);
    if state.latest_generation != generation || !state.clear_barrier {
        return;
    }
    match std::fs::remove_file(&shared.path) {
        Ok(()) => state.clear_barrier = false,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            state.clear_barrier = false;
        }
        Err(err) => {
            log_snapshot_error(
                shared.label,
                &shared.path,
                &format!("clear fallback failed: {err}"),
            );
        }
    }
}

fn process_snapshot_job<T: Serialize + Send + 'static>(
    shared: &SnapshotWriterShared<T>,
    job: PendingSnapshot<T>,
) {
    let PendingSnapshot { generation, action } = job;
    match action {
        SnapshotAction::Write(value) => {
            let encoded = if shared.pretty {
                serde_json::to_string_pretty(&value).map(String::into_bytes)
            } else {
                serde_json::to_vec(&value)
            };
            let bytes = match encoded {
                Ok(bytes) => bytes,
                Err(err) => {
                    log_snapshot_error(
                        shared.label,
                        &shared.path,
                        &format!("serialize failed: {err}"),
                    );
                    finish_failed_write(shared, generation);
                    return;
                }
            };
            let temp = match write_snapshot_temp(&shared.path, generation, &bytes) {
                Ok(temp) => temp,
                Err(err) => {
                    log_snapshot_error(shared.label, &shared.path, &err);
                    finish_failed_write(shared, generation);
                    return;
                }
            };
            // Keep the generation check and the rename in one critical section:
            // once a clear/newer push is submitted, this old snapshot can no
            // longer replace the target. The mutex is held only for the rename.
            let commit = {
                let mut state = lock_snapshot_mutex(&shared.state);
                if state.latest_generation == generation {
                    let result = std::fs::rename(&temp, &shared.path);
                    if result.is_ok() {
                        // This snapshot already reflects the cleared state.
                        state.clear_barrier = false;
                    }
                    Some(result)
                } else {
                    None
                }
            };
            match commit {
                Some(Ok(())) => {}
                Some(Err(err)) => {
                    let _ = std::fs::remove_file(&temp);
                    log_snapshot_error(
                        shared.label,
                        &shared.path,
                        &format!("atomic replace failed: {err}"),
                    );
                    finish_failed_write(shared, generation);
                }
                None => {
                    // A newer snapshot or clear is pending, so this generation
                    // was never visible at the target path.
                    let _ = std::fs::remove_file(&temp);
                }
            }
        }
        SnapshotAction::Clear => {
            let mut state = lock_snapshot_mutex(&shared.state);
            if state.latest_generation == generation {
                match std::fs::remove_file(&shared.path) {
                    Ok(()) => state.clear_barrier = false,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        state.clear_barrier = false;
                    }
                    Err(err) => {
                        log_snapshot_error(
                            shared.label,
                            &shared.path,
                            &format!("clear failed: {err}"),
                        );
                    }
                }
            }
        }
    }
}

fn write_snapshot_temp(path: &Path, generation: u64, bytes: &[u8]) -> Result<PathBuf, String> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)
        .map_err(|err| format!("create directory {} failed: {err}", parent.display()))?;
    static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(1);
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("snapshot.json");
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(
        ".{name}.{}.{sequence}.{generation}.tmp",
        std::process::id()
    ));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(|err| format!("create temp file {} failed: {err}", temp.display()))?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(err) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(format!("write temp file {} failed: {err}", temp.display()));
    }
    Ok(temp)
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
        if let Some(mime) = canonical_bitmap_mime(&disk_bytes) {
            let url = image_data_url(&disk_bytes, mime);
            state
                .icon_cache
                .lock()
                .unwrap()
                .insert(pkg.to_string(), url.clone());
            return Some(url);
        }
        // 旧版本可能写入过非位图字节；删除后回退到本次通知携带的图标。
        let _ = std::fs::remove_file(&file_path);
    }

    let raw_encoded = encoded_opt?.trim();
    let (bytes, mime) = decode_icon_payload(raw_encoded)?;
    let dir = icons_dir();
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = std::fs::write(&file_path, &bytes);
    }
    let url = image_data_url(&bytes, mime);
    state
        .icon_cache
        .lock()
        .unwrap()
        .insert(pkg.to_string(), url.clone());
    Some(url)
}

/// Every feed entry is ordered strictly by its own timestamp, newest first.
/// Nothing (pin state included) may move an older entry above a newer one.
fn sort_items(items: &mut [FeedItem]) {
    items.sort_by(|a, b| b.ts.cmp(&a.ts));
}

/// A text clipboard card (as opposed to image clipboards, notifications and
/// files). Only these cards participate in exact-text merging.
fn is_text_clipboard(item: &FeedItem) -> bool {
    item.kind == "clipboard" && item.text.is_some() && item.preview.is_none()
}

/// 图片剪贴板卡片（包含旧版仅有 preview 或标题为「图片 · ...」的记录）。
fn is_image_clipboard(item: &FeedItem) -> bool {
    if item.kind != "clipboard" || item.text.is_some() {
        return false;
    }
    item.preview.is_some()
        || item.thumb_path.is_some()
        || item.image_path.is_some()
        || item.content_hash.is_some()
        || item.width > 0
        || item.height > 0
        || item.title.starts_with("图片")
        || item.title == "原图已保存"
}

/// Applies one feed write in place and returns the card the UI should see.
///
/// 文本剪贴板按精确文本合并；图片剪贴板按内容哈希（SHA-256）幂等合并，确保
/// 同一次复制或回写只保留一张卡片并刷新到最前。其他写入追加新卡片。
fn apply_item_gc(items: &mut Vec<FeedItem>, item: FeedItem) -> (FeedItem, Vec<String>) {
    if is_text_clipboard(&item) {
        let text = item.text.as_deref().unwrap_or_default();
        if let Some(existing) = items
            .iter_mut()
            .find(|entry| is_text_clipboard(entry) && entry.text.as_deref() == Some(text))
        {
            existing.ts = item.ts;
            let merged = existing.clone();
            sort_items(items);
            return (merged, Vec::new());
        }
    }
    if is_image_clipboard(&item) {
        if let Some(hash) = item.content_hash.as_deref() {
            if let Some(existing) = items.iter_mut().find(|entry| {
                is_image_clipboard(entry) && entry.content_hash.as_deref() == Some(hash)
            }) {
                let new_thumb = item.thumb_path.clone();
                let new_image = item.image_path.clone();
                let new_preview = item.preview.clone();
                let new_raw = item.raw.clone();
                existing.ts = item.ts;
                if existing.thumb_path.is_none() {
                    existing.thumb_path = new_thumb.clone();
                }
                if existing.image_path.is_none() {
                    existing.image_path = new_image.clone();
                }
                if existing.preview.is_none() {
                    existing.preview = new_preview;
                }
                if existing.raw.is_none() {
                    existing.raw = new_raw;
                }
                if existing.width == 0 {
                    existing.width = item.width;
                }
                if existing.height == 0 {
                    existing.height = item.height;
                }
                let kept_thumb = existing.thumb_path.clone();
                let kept_image = existing.image_path.clone();
                let merged = existing.clone();
                let mut discarded = Vec::new();
                for path in [new_thumb.as_deref(), new_image.as_deref()]
                    .into_iter()
                    .flatten()
                {
                    if Some(path) != kept_thumb.as_deref() && Some(path) != kept_image.as_deref() {
                        discarded.push(path.to_string());
                    }
                }
                sort_items(items);
                return (merged, discarded);
            }
        }
    }
    let emitted = item.clone();
    items.push(item);
    sort_items(items);
    (emitted, Vec::new())
}

fn cache_paths_of(item: &FeedItem) -> Vec<String> {
    [item.thumb_path.as_deref(), item.image_path.as_deref()]
        .into_iter()
        .flatten()
        .filter(|path| !path.trim().is_empty())
        .map(str::to_string)
        .collect()
}

/// The single write primitive used by `push`: merge/append, order by ts, then
/// enforce the 200-card cap so the oldest entries are dropped. Returns cache
/// files that are no longer referenced by the surviving feed.
fn apply_and_trim_gc(items: &mut Vec<FeedItem>, item: FeedItem) -> (FeedItem, Vec<String>) {
    let (emitted, mut discarded) = apply_item_gc(items, item);
    if items.len() > MAX_FEED_ITEMS {
        let evicted = items.split_off(MAX_FEED_ITEMS);
        for entry in &evicted {
            discarded.extend(cache_paths_of(entry));
        }
    }
    let referenced: HashSet<String> = items.iter().flat_map(cache_paths_of).collect();
    discarded.retain(|path| !referenced.contains(path));
    discarded.sort();
    discarded.dedup();
    (emitted, discarded)
}

#[cfg(test)]
fn apply_and_trim(items: &mut Vec<FeedItem>, item: FeedItem) -> FeedItem {
    apply_and_trim_gc(items, item).0
}

/// Collapses legacy duplicate clipboard text cards (e.g. an existing
/// feed.json written before merging existed). Expects a newest-first list and
/// keeps the first (newest) card for each exact text.
fn dedupe_clipboard_texts(items: &mut Vec<FeedItem>) {
    let mut seen: HashSet<String> = HashSet::new();
    items.retain(|entry| {
        if is_text_clipboard(entry) {
            seen.insert(entry.text.clone().unwrap_or_default())
        } else {
            true
        }
    });
}

/// Collapses persisted duplicate image clipboard cards that share a content hash
/// (e.g. `feed.json` produced before image de-duplication existed).
fn dedupe_clipboard_images(items: &mut Vec<FeedItem>) {
    let mut seen: HashSet<String> = HashSet::new();
    items.retain(|entry| {
        if is_image_clipboard(entry) {
            if let Some(hash) = entry.content_hash.as_deref() {
                return seen.insert(hash.to_string());
            }
        }
        true
    });
}

fn feed_writer() -> &'static SnapshotWriter<Vec<FeedItem>> {
    static WRITER: OnceLock<SnapshotWriter<Vec<FeedItem>>> = OnceLock::new();
    WRITER.get_or_init(|| SnapshotWriter::new(feed_path(), "feed", false))
}

fn save_snapshot(items: Vec<FeedItem>) {
    // Strip large icon payloads from feed.json when package icon cache holds them on disk.
    let compact: Vec<FeedItem> = items
        .into_iter()
        .take(MAX_FEED_ITEMS)
        .map(|mut item| {
            if let Some(pkg) = item
                .package
                .as_deref()
                .map(str::trim)
                .filter(|pkg| !pkg.is_empty())
            {
                // 只有磁盘图标缓存确实存在时才剥离内联图标，避免缓存写入失败后重启丢图标。
                let cached = icons_dir().join(format!("{}.png", safe_package_key(pkg)));
                if cached.is_file() {
                    item.icon = None;
                }
            }
            item
        })
        .collect();
    feed_writer().submit(compact);
}

/// Serializes the initial disk load against `clear`, so a load that started
/// before the clear cannot merge old entries back into memory afterwards.
static LOAD_GATE: Mutex<()> = Mutex::new(());

pub fn ensure_loaded(app: &AppHandle) {
    let state = app.state::<AppState>();
    let _gate = LOAD_GATE.lock().unwrap();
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
    // Collapse clipboard text/image duplicates persisted before merging existed.
    dedupe_clipboard_texts(&mut loaded);
    dedupe_clipboard_images(&mut loaded);
    let mut guard = state.feed.lock().unwrap();
    // Merge any items that arrived asynchronously while startup read ran.
    for existing in guard.iter() {
        if !loaded.iter().any(|item| item.id == existing.id) {
            loaded.push(existing.clone());
        }
    }
    sort_items(&mut loaded);
    dedupe_clipboard_texts(&mut loaded);
    dedupe_clipboard_images(&mut loaded);
    loaded.truncate(MAX_FEED_ITEMS);
    let cleanup_items = loaded.clone();
    *guard = loaded.into_iter().collect();
    drop(guard);
    cleanup_image_cache_dir(&image_cache_dir(), &cleanup_items);
}

/// Decodes one inline notification picture into a feed image after strict MIME,
/// size and bitmap-format validation.
pub fn feed_image(encoded: &str, mime: &str, width: u32, height: u32) -> Option<FeedImage> {
    allowed_notification_mime(mime)?;
    let encoded = encoded.trim();
    if encoded.is_empty() || encoded.len() > MAX_NOTIFICATION_IMAGE_BYTES * 2 {
        return None;
    }
    let bytes = STANDARD.decode(encoded).ok()?;
    if bytes.is_empty() || bytes.len() > MAX_NOTIFICATION_IMAGE_BYTES {
        return None;
    }
    let canonical_mime = canonical_bitmap_mime(&bytes)?;
    Some(FeedImage {
        data_url: image_data_url(&bytes, canonical_mime),
        width,
        height,
        bytes,
    })
}

/// 收集单条通知的图片：过滤非法 MIME/数据，并限制图片张数与总字节数。
pub fn collect_notification_images<'a, I>(images: I) -> Vec<FeedImage>
where
    I: IntoIterator<Item = (&'a str, &'a str, u32, u32)>,
{
    let mut out = Vec::new();
    let mut total = 0usize;
    for (data_base64, mime, width, height) in images {
        if out.len() >= MAX_NOTIFICATION_IMAGES {
            break;
        }
        let Some(image) = feed_image(data_base64, mime, width, height) else {
            continue;
        };
        if total.saturating_add(image.bytes.len()) > MAX_NOTIFICATION_TOTAL_IMAGE_BYTES {
            continue;
        }
        total += image.bytes.len();
        out.push(image);
    }
    out
}

pub fn push(app: &AppHandle, item: FeedItem) {
    ensure_loaded(app);
    let state = app.state::<AppState>();
    let (emitted, discarded) = {
        let mut feed = state.feed.lock().unwrap();
        let mut items: Vec<FeedItem> = feed.drain(..).collect();
        let (emitted, discarded) = apply_and_trim_gc(&mut items, item);
        *feed = items.iter().cloned().collect();
        // Submit while holding the feed lock: otherwise an older snapshot
        // could be submitted after a newer push or clear and win the writer's
        // generation race. submit() only enqueues and does no disk I/O.
        save_snapshot(items);
        (emitted, discarded)
    };
    for path in discarded {
        remove_cached_file(&path);
    }
    let _ = app.emit("feed-updated", emitted);
}

pub fn remove(app: &AppHandle, id: &str) {
    ensure_loaded(app);
    let state = app.state::<AppState>();
    let mut feed = state.feed.lock().unwrap();
    let mut cached = Vec::new();
    for item in feed.iter().filter(|item| item.id == id) {
        cached.extend(cache_paths_of(item));
    }
    feed.retain(|item| item.id != id);
    let remaining: HashSet<String> = feed.iter().flat_map(cache_paths_of).collect();
    cached.retain(|path| !remaining.contains(path));
    save_snapshot(feed.iter().cloned().collect());
    drop(feed);
    for path in cached {
        remove_cached_file(&path);
    }
}

pub fn clear(app: &AppHandle) {
    let state = app.state::<AppState>();
    let _gate = LOAD_GATE.lock().unwrap();
    state
        .feed_loaded
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let mut feed = state.feed.lock().unwrap();
    feed.clear();
    // Submit the clear before releasing the feed lock, so an older pending
    // push can never be submitted behind it and resurrect removed entries.
    feed_writer().clear();
    drop(feed);
    clear_image_cache_dir();
    drop(_gate);
    let _ = app.emit("feed-cleared", ());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clipboard(id: &str, ts: u64, text: &str, source: &str) -> FeedItem {
        FeedItem {
            id: id.to_string(),
            ts,
            kind: "clipboard".to_string(),
            title: "剪贴板".to_string(),
            text: Some(text.to_string()),
            source: source.to_string(),
            ..Default::default()
        }
    }

    fn notification(id: &str, ts: u64, text: &str) -> FeedItem {
        FeedItem {
            id: id.to_string(),
            ts,
            kind: "notification".to_string(),
            title: "消息".to_string(),
            text: Some(text.to_string()),
            source: "peer".to_string(),
            app_name: Some("微信".to_string()),
            package: Some("com.tencent.mm".to_string()),
            ..Default::default()
        }
    }

    fn image_clipboard(id: &str, ts: u64, preview: &str) -> FeedItem {
        FeedItem {
            id: id.to_string(),
            ts,
            kind: "clipboard".to_string(),
            title: "图片 · 本机".to_string(),
            preview: Some(preview.to_string()),
            source: "local".to_string(),
            ..Default::default()
        }
    }

    fn file(id: &str, ts: u64, text: &str) -> FeedItem {
        FeedItem {
            id: id.to_string(),
            ts,
            kind: "file".to_string(),
            title: "文件".to_string(),
            text: Some(text.to_string()),
            source: "peer".to_string(),
            path: Some("C:/tmp/a.txt".to_string()),
            ..Default::default()
        }
    }

    fn ts_list(items: &[FeedItem]) -> Vec<u64> {
        items.iter().map(|item| item.ts).collect()
    }

    #[test]
    fn sort_orders_strictly_by_timestamp_desc() {
        let mut items = vec![
            clipboard("a", 10, "a", "local"),
            notification("n", 500, "n"),
            clipboard("b", 20, "b", "peer"),
            image_clipboard("img", 499, "data:image/png;base64,AA=="),
        ];
        sort_items(&mut items);
        assert_eq!(ts_list(&items), vec![500, 499, 20, 10]);
        assert_eq!(items[0].kind, "notification");
    }

    #[test]
    fn legacy_pinned_fields_are_ignored_and_ts_wins() {
        // feed.json written by an older build may still carry pinned fields.
        let legacy = r#"[
            {"id":"old","ts":100,"kind":"clipboard","title":"old","text":"old","source":"local","pinned":true,"pinned_at":999},
            {"id":"new","ts":300,"kind":"clipboard","title":"new","text":"new","source":"local","pinned":false},
            {"id":"mid","ts":200,"kind":"notification","title":"mid","text":"mid","source":"peer","pinned":true,"pinned_at":1000}
        ]"#;
        let mut items: Vec<FeedItem> = serde_json::from_str(legacy).unwrap();
        sort_items(&mut items);
        assert_eq!(
            items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            vec!["new", "mid", "old"]
        );
        let serialized = serde_json::to_string(&items[0]).unwrap();
        assert!(!serialized.contains("pinned"));
    }

    #[test]
    fn same_clipboard_text_from_peer_refreshes_local_card() {
        let mut items = vec![
            clipboard("local-1", 100, "hello", "local"),
            clipboard("local-2", 200, "other", "local"),
        ];
        let emitted = apply_and_trim(&mut items, clipboard("peer-1", 300, "hello", "peer"));
        assert_eq!(
            items.len(),
            2,
            "duplicate clipboard text must not add a card"
        );
        assert_eq!(ts_list(&items), vec![300, 200]);
        assert_eq!(
            items[0].id, "local-1",
            "the existing card is kept, not replaced"
        );
        assert_eq!(
            items[0].ts, 300,
            "ts is refreshed to the incoming sync time"
        );
        assert_eq!(items[0].source, "local");
        assert_eq!(items[0].title, "剪贴板");
        assert_eq!(items[0].text.as_deref(), Some("hello"));
        assert_eq!(emitted.id, "local-1");
        assert_eq!(emitted.ts, 300);
    }

    #[test]
    fn same_clipboard_text_from_local_refreshes_peer_card() {
        let mut items = vec![
            clipboard("other", 150, "different", "local"),
            clipboard("peer-1", 100, "same", "peer"),
            notification("n-1", 120, "same"),
        ];
        let emitted = apply_and_trim(&mut items, clipboard("local-1", 400, "same", "local"));
        assert_eq!(items.len(), 3, "only the clipboard card merges");
        assert_eq!(ts_list(&items), vec![400, 150, 120]);
        assert_eq!(items[0].id, "peer-1");
        assert_eq!(items[0].source, "peer");
        assert_eq!(emitted.id, "peer-1");
        // The notification with identical text is untouched.
        assert_eq!(items[2].id, "n-1");
        assert_eq!(items[2].ts, 120);
        assert_eq!(items[2].text.as_deref(), Some("same"));
    }

    #[test]
    fn repeated_peer_text_keeps_single_card_and_latest_ts() {
        let mut items = Vec::new();
        apply_and_trim(&mut items, clipboard("p1", 100, "重复", "peer"));
        apply_and_trim(&mut items, clipboard("p2", 200, "other", "peer"));
        apply_and_trim(&mut items, clipboard("p3", 300, "重复", "peer"));
        assert_eq!(items.len(), 2);
        assert_eq!(ts_list(&items), vec![300, 200]);
        assert_eq!(items[0].id, "p1");
        assert_eq!(
            items
                .iter()
                .filter(|i| i.text.as_deref() == Some("重复"))
                .count(),
            1
        );
    }

    #[test]
    fn clipboard_text_merge_is_exact_not_trimmed_or_case_insensitive() {
        let mut items = Vec::new();
        for (i, text) in [
            "hello", "hello ", "Hello", "hello\n", " hello", "hellö", "hello",
        ]
        .iter()
        .enumerate()
        {
            apply_and_trim(
                &mut items,
                clipboard(&format!("c{i}"), 100 + i as u64, text, "local"),
            );
        }
        // Only the final exact "hello" merged into the first card.
        assert_eq!(items.len(), 6);
        assert_eq!(
            items
                .iter()
                .filter(|i| i.text.as_deref() == Some("hello"))
                .count(),
            1
        );
        let hello = items
            .iter()
            .find(|i| i.text.as_deref() == Some("hello"))
            .unwrap();
        assert_eq!(hello.id, "c0");
        assert_eq!(
            hello.ts, 106,
            "merged card moved to the front by refreshed ts"
        );
        assert_eq!(items[0].id, "c0");
    }

    #[test]
    fn notifications_and_files_never_merge_with_anything() {
        let mut items = vec![
            clipboard("c1", 50, "same", "local"),
            notification("n1", 100, "same"),
            file("f1", 80, "same"),
        ];
        apply_and_trim(&mut items, notification("n2", 300, "same"));
        apply_and_trim(&mut items, file("f2", 310, "same"));
        assert_eq!(items.len(), 5);
        assert_eq!(ts_list(&items), vec![310, 300, 100, 80, 50]);
        assert_eq!(items.iter().filter(|i| i.kind == "notification").count(), 2);
        assert_eq!(items.iter().filter(|i| i.kind == "file").count(), 2);
        // Clipboard version still merges only into its own kind.
        let emitted = apply_and_trim(&mut items, clipboard("c2", 400, "same", "local"));
        assert_eq!(items.len(), 5);
        assert_eq!(emitted.id, "c1");
        assert_eq!(ts_list(&items), vec![400, 310, 300, 100, 80]);
        assert_eq!(items[0].id, "c1");
    }

    #[test]
    fn empty_text_clipboards_still_merge_but_images_do_not() {
        let mut items = vec![
            image_clipboard("img1", 100, "data:image/png;base64,AAAA"),
            clipboard("empty1", 50, "", "local"),
        ];
        let emitted = apply_and_trim(
            &mut items,
            image_clipboard("img2", 200, "data:image/png;base64,AAAA"),
        );
        assert_eq!(items.len(), 3, "image clipboards are not merged by text");
        assert_eq!(emitted.id, "img2");
        // A text clipboard never merges into an image card even when text is empty.
        let emitted = apply_and_trim(&mut items, clipboard("empty2", 300, "", "peer"));
        assert_eq!(items.len(), 3);
        assert_eq!(emitted.id, "empty1");
        assert_eq!(items[0].id, "empty1");
        assert_eq!(items[0].ts, 300);
        assert_eq!(
            items
                .iter()
                .filter(|i| i.kind == "clipboard" && i.preview.is_some())
                .count(),
            2
        );
    }

    #[test]
    fn merged_refresh_moves_old_card_ahead_of_newer_entries() {
        let mut items = vec![
            clipboard("newest", 500, "fresh", "local"),
            notification("notice", 400, "ping"),
            clipboard("repeat", 100, "old text", "peer"),
        ];
        let emitted = apply_and_trim(&mut items, clipboard("again", 600, "old text", "local"));
        assert_eq!(items.len(), 3);
        assert_eq!(ts_list(&items), vec![600, 500, 400]);
        assert_eq!(items[0].id, "repeat");
        assert_eq!(emitted.ts, 600);
        assert_eq!(items[1].id, "newest");
        assert_eq!(items[2].id, "notice");
    }

    #[test]
    fn write_cap_keeps_two_hundred_newest_entries() {
        let mut items = Vec::new();
        for i in 0..205u64 {
            // Out-of-order writes exercise the sort combined with trimming.
            let ts = if i % 2 == 0 { i + 1000 } else { i };
            apply_and_trim(
                &mut items,
                clipboard(&format!("c{i}"), ts, &format!("text-{i}"), "local"),
            );
            assert!(items.len() <= MAX_FEED_ITEMS);
        }
        assert_eq!(items.len(), MAX_FEED_ITEMS);
        let mut expected: Vec<FeedItem> = (0..205u64)
            .map(|i| {
                let ts = if i % 2 == 0 { i + 1000 } else { i };
                clipboard(&format!("c{i}"), ts, &format!("text-{i}"), "local")
            })
            .collect();
        sort_items(&mut expected);
        expected.truncate(MAX_FEED_ITEMS);
        assert_eq!(ts_list(&items), ts_list(&expected));
        assert_eq!(items.first().unwrap().id, expected.first().unwrap().id);
        assert_eq!(items.last().unwrap().id, expected.last().unwrap().id);
        assert!(items.windows(2).all(|pair| pair[0].ts >= pair[1].ts));
    }

    #[test]
    fn merge_at_cap_does_not_evict_another_card() {
        let mut items: Vec<FeedItem> = (0..MAX_FEED_ITEMS as u64)
            .map(|i| clipboard(&format!("c{i}"), i + 1, &format!("text-{i}"), "local"))
            .collect();
        sort_items(&mut items);
        let emitted = apply_and_trim(&mut items, clipboard("again", 10_000, "text-0", "peer"));
        assert_eq!(items.len(), MAX_FEED_ITEMS);
        assert_eq!(emitted.id, "c0");
        assert_eq!(items[0].id, "c0");
        assert_eq!(items[0].ts, 10_000);
        // The oldest remaining card is now c1, not c0.
        assert_eq!(items.last().unwrap().id, "c1");
    }

    #[test]
    fn legacy_duplicate_clipboard_texts_collapse_to_newest() {
        let mut items = vec![
            notification("n1", 500, "dup"),
            clipboard("new-dup", 300, "dup", "peer"),
            clipboard("other", 200, "other", "local"),
            clipboard("old-dup", 100, "dup", "local"),
            image_clipboard("img", 50, "dup"),
            file("f1", 40, "dup"),
        ];
        sort_items(&mut items);
        dedupe_clipboard_texts(&mut items);
        assert_eq!(
            items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            vec!["n1", "new-dup", "other", "img", "f1"]
        );
        assert_eq!(items[1].ts, 300);
        assert_eq!(items[1].source, "peer");
    }

    #[test]
    fn load_pipeline_sorts_dedupes_and_caps() {
        // Mirrors ensure_loaded's order of operations on a persisted feed.
        let mut loaded: Vec<FeedItem> = (0..230u64)
            .map(|i| {
                if i < 3 {
                    // Three legacy duplicates spread across the feed.
                    clipboard(
                        &format!("dup-{i}"),
                        50_000 + i,
                        "legacy-dup",
                        if i == 2 { "peer" } else { "local" },
                    )
                } else {
                    clipboard(&format!("c{i}"), i * 10, &format!("text-{i}"), "local")
                }
            })
            .collect();
        loaded.push(notification("notice", 9_000, "legacy-dup"));
        sort_items(&mut loaded);
        dedupe_clipboard_texts(&mut loaded);
        loaded.truncate(MAX_FEED_ITEMS);
        assert_eq!(loaded.len(), MAX_FEED_ITEMS);
        assert_eq!(loaded[0].id, "dup-2", "newest legacy duplicate is kept");
        assert_eq!(loaded[0].source, "peer");
        assert_eq!(
            loaded
                .iter()
                .filter(|i| i.text.as_deref() == Some("legacy-dup") && i.kind == "clipboard")
                .count(),
            1
        );
        assert_eq!(
            loaded.iter().filter(|i| i.kind == "notification").count(),
            1
        );
        assert!(loaded.windows(2).all(|pair| pair[0].ts >= pair[1].ts));
        // 2 surviving top entries + the 198 newest regular cards fill the cap.
        assert_eq!(
            loaded.last().unwrap().id,
            "c32",
            "oldest entries beyond the cap are dropped"
        );
        assert_eq!(loaded.last().unwrap().ts, 320);
    }

    struct TempSnapshotDir {
        path: PathBuf,
    }

    impl TempSnapshotDir {
        fn new(tag: &str) -> Self {
            static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);
            let path = std::env::temp_dir().join(format!(
                "airloom-feed-test-{tag}-{}-{}",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn file(&self) -> PathBuf {
            self.path.join("state.json")
        }
    }

    impl Drop for TempSnapshotDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    struct TestGateState {
        started: bool,
        released: bool,
    }

    struct TestGate {
        state: Mutex<TestGateState>,
        wake: Condvar,
    }

    impl TestGate {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                state: Mutex::new(TestGateState {
                    started: false,
                    released: false,
                }),
                wake: Condvar::new(),
            })
        }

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

    struct GatedValue {
        value: u64,
        gate: Arc<TestGate>,
        block: bool,
    }

    impl serde::Serialize for GatedValue {
        fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
        where
            S: serde::Serializer,
        {
            if self.block {
                let mut state = self.gate.state.lock().unwrap();
                state.started = true;
                self.gate.wake.notify_all();
                while !state.released {
                    state = self.gate.wake.wait(state).unwrap();
                }
            }
            serializer.serialize_u64(self.value)
        }
    }

    struct FallibleValue {
        value: u64,
        fail: bool,
    }

    impl serde::Serialize for FallibleValue {
        fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
        where
            S: serde::Serializer,
        {
            if self.fail {
                Err(<S::Error as serde::ser::Error>::custom(
                    "intentional snapshot test failure",
                ))
            } else {
                serializer.serialize_u64(self.value)
            }
        }
    }

    fn read_saved<T: serde::de::DeserializeOwned>(path: &Path) -> T {
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn snapshot_writer_only_persists_latest_and_leaves_no_temp_files() {
        let dir = TempSnapshotDir::new("latest");
        let path = dir.file();
        {
            let writer = SnapshotWriter::<Vec<u64>>::new(path.clone(), "feed-test", false);
            for i in 0..500u64 {
                writer.submit(vec![i]);
            }
            writer.flush();
            assert_eq!(read_saved::<Vec<u64>>(&path), vec![499]);
            let names: Vec<String> = std::fs::read_dir(&dir.path)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            assert_eq!(
                names,
                vec!["state.json".to_string()],
                "temp file must be renamed or removed"
            );
        }
    }

    #[test]
    fn snapshot_writer_atomically_replaces_an_existing_target_on_windows() {
        let dir = TempSnapshotDir::new("replace-existing");
        let path = dir.file();
        {
            let writer = SnapshotWriter::<Vec<u64>>::new(path.clone(), "feed-test", false);
            writer.submit(vec![10]);
            writer.flush();
            assert_eq!(read_saved::<Vec<u64>>(&path), vec![10]);
            assert!(path.is_file(), "first save creates the target");

            // A second save must replace the now-existing target. This is the
            // Windows regression guard: success means the rename primitive
            // really uses replace-existing semantics, not create-new.
            writer.submit(vec![20]);
            writer.flush();
            assert_eq!(read_saved::<Vec<u64>>(&path), vec![20]);
            assert_eq!(std::fs::read_dir(&dir.path).unwrap().count(), 1);

            writer.clear();
            writer.flush();
            assert!(!path.exists());
            writer.submit(vec![30]);
            writer.flush();
            assert_eq!(read_saved::<Vec<u64>>(&path), vec![30]);
            assert_eq!(std::fs::read_dir(&dir.path).unwrap().count(), 1);
        }
    }

    #[test]
    fn clear_discards_an_inflight_old_snapshot_and_a_later_push_survives() {
        let dir = TempSnapshotDir::new("inflight-clear");
        let path = dir.file();
        let gate = TestGate::new();
        {
            let writer = SnapshotWriter::<GatedValue>::new(path.clone(), "feed-test", false);
            writer.submit(GatedValue {
                value: 1,
                gate: gate.clone(),
                block: true,
            });
            gate.wait_started();
            // The first generation is already being serialized when the user clears.
            writer.clear();
            gate.release();
            writer.flush();
            assert!(
                !path.exists(),
                "old in-flight snapshot must not commit after clear"
            );

            // A push arriving after clear must persist as the new latest state,
            // not be swallowed by the earlier clear.
            writer.submit(GatedValue {
                value: 2,
                gate: gate.clone(),
                block: false,
            });
            writer.flush();
            assert_eq!(read_saved::<u64>(&path), 2);
            assert_eq!(std::fs::read_dir(&dir.path).unwrap().count(), 1);
        }
    }

    #[test]
    fn clear_then_immediate_push_coalesces_to_the_new_state() {
        let dir = TempSnapshotDir::new("inflight-replace");
        let path = dir.file();
        let gate = TestGate::new();
        {
            let writer = SnapshotWriter::<GatedValue>::new(path.clone(), "feed-test", false);
            writer.submit(GatedValue {
                value: 1,
                gate: gate.clone(),
                block: true,
            });
            gate.wait_started();
            writer.clear();
            writer.submit(GatedValue {
                value: 3,
                gate: gate.clone(),
                block: false,
            });
            gate.release();
            writer.flush();
            assert_eq!(read_saved::<u64>(&path), 3);
            assert_eq!(std::fs::read_dir(&dir.path).unwrap().count(), 1);
        }
    }

    #[test]
    fn clear_is_not_undone_by_a_later_failed_write() {
        let dir = TempSnapshotDir::new("clear-failed-write");
        let path = dir.file();
        {
            let writer = SnapshotWriter::<FallibleValue>::new(path.clone(), "feed-test", false);
            writer.submit(FallibleValue {
                value: 1,
                fail: false,
            });
            writer.flush();
            assert_eq!(read_saved::<u64>(&path), 1);

            // The clear is coalesced with the newer write, but remains a
            // barrier: if that write cannot be encoded, the pre-clear file
            // must be removed rather than reappearing after restart.
            writer.clear();
            writer.submit(FallibleValue {
                value: 2,
                fail: true,
            });
            writer.flush();
            assert!(
                !path.exists(),
                "a failed write after clear must not leave pre-clear data behind"
            );

            // A later successful snapshot still persists normally.
            writer.submit(FallibleValue {
                value: 3,
                fail: false,
            });
            writer.flush();
            assert_eq!(read_saved::<u64>(&path), 3);
            assert_eq!(std::fs::read_dir(&dir.path).unwrap().count(), 1);
        }
    }

    #[test]
    fn clear_then_push_is_eventually_persisted_after_prior_write() {
        let dir = TempSnapshotDir::new("sequential-clear");
        let path = dir.file();
        {
            let writer = SnapshotWriter::<Vec<u64>>::new(path.clone(), "feed-test", false);
            writer.submit(vec![1, 2, 3]);
            writer.flush();
            assert_eq!(read_saved::<Vec<u64>>(&path), vec![1, 2, 3]);

            writer.clear();
            writer.flush();
            assert!(!path.exists());

            writer.submit(vec![4]);
            writer.flush();
            assert_eq!(read_saved::<Vec<u64>>(&path), vec![4]);
        }
    }

    #[test]
    fn preview_data_url_encodes_rgba_png_as_jpeg() {
        // 回归测试：image 0.25 的 JpegEncoder 不接受 Rgba8，必须先合成到白底 RGB8。
        let rgba = vec![
            255, 0, 0, 128, 0, 255, 0, 0, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let png = crate::clipboard_win::encode_png(&rgba, 2, 2).unwrap();
        let url = preview_data_url(&png).expect("RGBA PNG must produce a preview");
        assert!(url.starts_with("data:image/jpeg;base64,"));
        let encoded = url.trim_start_matches("data:image/jpeg;base64,");
        let bytes = STANDARD.decode(encoded).unwrap();
        assert!(image::load_from_memory(&bytes).is_ok());
    }

    #[test]
    fn image_clipboard_cards_merge_by_content_hash() {
        let mut items = vec![
            image_clipboard("img-1", 100, "data:image/jpeg;base64,AA=="),
            notification("n-1", 120, "notice"),
        ];
        items[0].content_hash = Some("abc".into());
        items[0].source = "peer".into();
        let mut again = image_clipboard("img-2", 500, "data:image/jpeg;base64,BB==");
        again.content_hash = Some("abc".into());
        again.source = "local".into();
        again.thumb_path = Some("C:/cache/img-2_thumb.jpg".into());
        let emitted = apply_and_trim(&mut items, again);
        assert_eq!(items.len(), 2, "same image hash must not add a second card");
        assert_eq!(emitted.id, "img-1", "existing card is kept");
        assert_eq!(emitted.ts, 500);
        assert_eq!(emitted.source, "peer");
        assert_eq!(
            emitted.thumb_path.as_deref(),
            Some("C:/cache/img-2_thumb.jpg")
        );
        assert_eq!(ts_list(&items), vec![500, 120]);
        // A different hash still creates its own card.
        let mut other = image_clipboard("img-3", 600, "data:image/jpeg;base64,CC==");
        other.content_hash = Some("def".into());
        apply_and_trim(&mut items, other);
        assert_eq!(items.len(), 3);
    }

    #[test]
    fn persisted_duplicate_image_cards_collapse_to_newest() {
        let mut newest = image_clipboard("new", 300, "");
        newest.content_hash = Some("same".into());
        let mut middle = image_clipboard("mid", 200, "");
        middle.content_hash = Some("middle".into());
        let mut oldest = image_clipboard("old", 100, "");
        oldest.content_hash = Some("same".into());
        let mut items = vec![newest, middle, oldest];
        sort_items(&mut items);
        dedupe_clipboard_images(&mut items);
        assert_eq!(
            items.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(),
            vec!["new", "mid"]
        );
    }

    #[test]
    fn cached_image_assets_keep_original_bytes_and_write_thumbnail() {
        let dir = TempSnapshotDir::new("image-cache");
        let rgba = image::RgbaImage::from_fn(900, 600, |x, y| {
            image::Rgba([(x % 251) as u8, (y % 241) as u8, 128, if (x + y) % 2 == 0 { 255 } else { 128 }])
        });
        let original_png =
            crate::clipboard_win::encode_png(rgba.as_raw(), rgba.width(), rgba.height()).unwrap();
        let (thumb, image) = cache_image_assets_in(&dir.path, "img-cache-1", &original_png);
        let thumb = thumb.expect("thumbnail written");
        let image = image.expect("original cache written");
        assert_eq!(
            std::fs::read(&image).unwrap(),
            original_png,
            "original resolution bytes must be preserved losslessly"
        );
        assert_eq!(image.extension().and_then(|e| e.to_str()), Some("png"));
        let thumb_bytes = std::fs::read(&thumb).unwrap();
        let thumb_dims = image_dims(&thumb_bytes).unwrap();
        assert!(thumb_dims.0 <= 560 && thumb_dims.1 <= 560);
        assert_eq!(thumb_dims, (560, 373));
        assert_eq!(thumb.extension().and_then(|e| e.to_str()), Some("jpg"));

        let item = build_image_item_in(
            &dir.path,
            "img-cache-1".into(),
            42,
            &original_png,
            "图片 · 本机",
            "local",
            None,
        );
        assert_eq!(item.width, 900);
        assert_eq!(item.height, 600);
        assert!(item.content_hash.is_some());
        assert!(item.preview.is_none(), "thumbnails are served by protocol");
        assert_eq!(
            image_content_hash(&original_png),
            item.content_hash.clone().unwrap()
        );
    }

    #[test]
    fn cache_protocol_decodes_names_and_rejects_traversal() {
        assert_eq!(percent_decode("abc%5Fthumb.jpg"), "abc_thumb.jpg");
        assert!(is_safe_cache_name("1797680006569-7_thumb.jpg"));
        assert!(is_safe_cache_name("local_0123456789abcdef01234567.png"));
        assert!(!is_safe_cache_name("../secret.png"));
        assert!(!is_safe_cache_name("..%2Fsecret.png"));
        assert!(!is_safe_cache_name("folder/image.png"));
        assert!(!is_safe_cache_name("C:\\Windows\\win.ini"));
        assert!(!is_safe_cache_name(".hidden.png"));
        assert!(!is_safe_cache_name("not-image.txt"));
        assert!(!is_safe_cache_name(""));
    }

    #[test]
    fn cached_image_data_url_reads_only_safe_cache_images() {
        let dir = TempSnapshotDir::new("image-data-url");
        let bytes = crate::clipboard_win::encode_png(&[255, 0, 0, 255], 1, 1).unwrap();
        std::fs::write(dir.path.join("safe_thumb.jpg"), &bytes).unwrap();
        let url = cached_image_data_url_in(&dir.path, "safe_thumb.jpg").expect("data url");
        assert!(url.starts_with("data:image/jpeg;base64,"));
        assert!(cached_image_data_url_in(&dir.path, "../safe_thumb.jpg").is_err());
        assert!(cached_image_data_url_in(&dir.path, "missing.png").is_err());
    }

    #[test]
    fn notification_image_mime_whitelist_rejects_unsafe_payloads() {
        let png = crate::clipboard_win::encode_png(&[255, 0, 0, 255], 1, 1).unwrap();
        let encoded_png = STANDARD.encode(&png);
        assert!(allowed_notification_mime("image/png").is_some());
        assert!(allowed_notification_mime("IMAGE/JPEG").is_some());
        assert!(allowed_notification_mime("image/webp").is_some());
        assert!(allowed_notification_mime("image/svg+xml").is_none());
        assert!(allowed_notification_mime("image/gif").is_none());
        assert!(allowed_notification_mime("text/html").is_none());

        let accepted = feed_image(&encoded_png, "image/png", 1, 1).expect("valid png");
        assert_eq!(accepted.bytes, png);
        assert!(accepted.data_url.starts_with("data:image/png;base64,"));
        assert!(feed_image(&encoded_png, "image/svg+xml", 1, 1).is_none());
        assert!(feed_image(&encoded_png, "image/gif", 1, 1).is_none());

        let svg = STANDARD.encode(b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>");
        assert!(feed_image(&svg, "image/svg+xml", 16, 16).is_none());
        assert!(feed_image(&svg, "image/png", 16, 16).is_none());
        assert!(feed_image("not-base64!!!", "image/png", 1, 1).is_none());
    }

    #[test]
    fn notification_image_collection_caps_count_and_skips_invalid() {
        let png = crate::clipboard_win::encode_png(&[255, 0, 0, 255], 1, 1).unwrap();
        let encoded = STANDARD.encode(&png);
        let images = collect_notification_images(vec![
            (encoded.as_str(), "image/png", 1, 1),
            (encoded.as_str(), "image/svg+xml", 1, 1),
            (encoded.as_str(), "image/png", 1, 1),
            (encoded.as_str(), "image/png", 1, 1),
            (encoded.as_str(), "image/png", 1, 1),
            (encoded.as_str(), "image/png", 1, 1),
        ]);
        assert_eq!(images.len(), MAX_NOTIFICATION_IMAGES);
        assert!(images.iter().all(|image| image.bytes == png));
    }

    #[test]
    fn notification_image_bytes_recover_from_persisted_data_url() {
        let png = crate::clipboard_win::encode_png(&[10, 20, 30, 255], 1, 1).unwrap();
        let persisted = FeedImage {
            data_url: image_data_url(&png, "image/png"),
            width: 1,
            height: 1,
            bytes: Vec::new(),
        };
        assert_eq!(persisted.recover_bytes().unwrap(), png);
        let in_memory = FeedImage {
            bytes: vec![1, 2, 3],
            ..persisted.clone()
        };
        assert_eq!(in_memory.recover_bytes().unwrap(), vec![1, 2, 3]);
        assert!(FeedImage::default().recover_bytes().is_err());
        assert!(FeedImage {
            data_url: "data:image/svg+xml;base64,PHN2Zz4=".into(),
            ..Default::default()
        }
        .recover_bytes()
        .is_err());
        assert!(FeedImage {
            data_url: "data:image/png;base64,AAAA".into(),
            ..Default::default()
        }
        .recover_bytes()
        .is_err());
    }

    #[test]
    fn feed_gc_collects_replaced_and_evicted_cache_files() {
        let mut items: Vec<FeedItem> = (0..MAX_FEED_ITEMS as u64)
            .map(|i| {
                let mut item = image_clipboard(&format!("img-{i}"), i + 1, "");
                item.content_hash = Some(format!("hash-{i}"));
                item.thumb_path = Some(format!("C:/cache/{i}_thumb.jpg"));
                item.image_path = Some(format!("C:/cache/{i}.png"));
                item
            })
            .collect();
        sort_items(&mut items);

        // Merge into existing image: both new cache paths are discarded.
        let mut duplicate = image_clipboard("img-dup", 50_000, "");
        duplicate.content_hash = Some("hash-0".into());
        duplicate.thumb_path = Some("C:/cache/dup_thumb.jpg".into());
        duplicate.image_path = Some("C:/cache/dup.png".into());
        let (_, discarded) = apply_and_trim_gc(&mut items, duplicate);
        assert_eq!(items.len(), MAX_FEED_ITEMS);
        assert!(discarded.contains(&"C:/cache/dup_thumb.jpg".to_string()));
        assert!(discarded.contains(&"C:/cache/dup.png".to_string()));

        // Merge into a card missing paths adopts the new files instead of deleting them.
        let mut adopted_existing = image_clipboard("img-adopt", 60_000, "");
        adopted_existing.content_hash = Some("hash-adopt".into());
        let mut adopted = vec![adopted_existing];
        let mut incoming = image_clipboard("img-adopt-2", 61_000, "");
        incoming.content_hash = Some("hash-adopt".into());
        incoming.thumb_path = Some("C:/cache/adopted_thumb.jpg".into());
        incoming.image_path = Some("C:/cache/adopted.png".into());
        let (_, adopted_discarded) = apply_and_trim_gc(&mut adopted, incoming);
        assert!(adopted_discarded.is_empty());
        assert_eq!(
            adopted[0].thumb_path.as_deref(),
            Some("C:/cache/adopted_thumb.jpg")
        );

        // A new card beyond the cap evicts the oldest card and collects its files.
        let oldest = items.last().unwrap().clone();
        let mut fresh = image_clipboard("img-fresh", 70_000, "");
        fresh.content_hash = Some("hash-fresh".into());
        fresh.thumb_path = Some("C:/cache/fresh_thumb.jpg".into());
        fresh.image_path = Some("C:/cache/fresh.png".into());
        let (_, evicted) = apply_and_trim_gc(&mut items, fresh);
        assert_eq!(items.len(), MAX_FEED_ITEMS);
        assert!(!items.iter().any(|item| item.id == oldest.id));
        assert!(evicted.contains(&oldest.thumb_path.unwrap()));
        assert!(evicted.contains(&oldest.image_path.unwrap()));
    }

    #[test]
    fn image_cache_cleanup_removes_orphans_and_limits_local_previews() {
        use std::time::{Duration, UNIX_EPOCH};
        let dir = TempSnapshotDir::new("cache-cleanup");
        let bytes = crate::clipboard_win::encode_png(&[255, 0, 0, 255], 1, 1).unwrap();
        for name in ["keep.png", "orphan.jpg", "local_old.png", "local_new.png"] {
            std::fs::write(dir.path.join(name), &bytes).unwrap();
        }
        let set_mtime = |name: &str, secs: u64| {
            let file = std::fs::OpenOptions::new()
                .write(true)
                .open(dir.path.join(name))
                .unwrap();
            file.set_modified(UNIX_EPOCH + Duration::from_secs(secs))
                .unwrap();
        };
        set_mtime("local_old.png", 1_000);
        set_mtime("local_new.png", 2_000);
        let mut keep = image_clipboard("keep", 1, "");
        keep.image_path = Some(dir.path.join("keep.png").display().to_string());
        cleanup_image_cache_dir(&dir.path, &[keep]);
        assert!(dir.path.join("keep.png").exists());
        assert!(!dir.path.join("orphan.jpg").exists());
        assert!(dir.path.join("local_old.png").exists());
        assert!(dir.path.join("local_new.png").exists());

        prune_local_preview_cache(&dir.path, 1);
        assert!(!dir.path.join("local_old.png").exists());
        assert!(dir.path.join("local_new.png").exists());
    }
}
