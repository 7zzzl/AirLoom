//! Safe file service: whitelisted roots, traversal-proof path resolution,
//! 200 px thumbnails, and 1 MiB chunked transfers with resume support.
//!
//! Nothing here ever buffers a whole file in memory: thumbnails are bounded by
//! the decoder, outgoing files are streamed one chunk at a time, and final
//! integrity hashing re-reads the accepted file in 1 MiB slices.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use image::{DynamicImage, ImageDecoder};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::Semaphore;

use crate::error::{CoreError, Result};
use crate::protocol::{FileEntry, CHUNK_SIZE};

/// Fixed thumbnail bounding box in pixels.
pub const THUMB_SIZE: u32 = 200;
/// JPEG quality used for thumbnails.
pub const THUMB_QUALITY: u8 = 80;
/// Largest on-disk image accepted for a thumbnail request (32 MiB).
pub const MAX_THUMBNAIL_SOURCE_BYTES: u64 = 32 * 1024 * 1024;
/// Largest width or height accepted for a thumbnail source.
pub const MAX_THUMBNAIL_DIMENSION: u32 = 16_384;
/// Largest decoded pixel count accepted for a thumbnail source (25 MP).
pub const MAX_THUMBNAIL_PIXELS: u64 = 25_000_000;
/// Upper bound for one thumbnail decoder allocation budget (128 MiB).
pub const MAX_THUMBNAIL_DECODE_ALLOC: u64 = 128 * 1024 * 1024;
/// 文本片段预览默认且最大的读取字节数（256 KiB）。
pub const DEFAULT_TEXT_PREVIEW_BYTES: u32 = 256 * 1024;
/// 文本片段预览上限。
pub const MAX_TEXT_PREVIEW_BYTES: u32 = 256 * 1024;
/// 图片轻量预览默认长边像素。
pub const DEFAULT_IMAGE_PREVIEW_EDGE: u32 = 1600;
/// 图片轻量预览允许的最小长边。
pub const MIN_IMAGE_PREVIEW_EDGE: u32 = 64;
/// 图片轻量预览允许的最大长边。
pub const MAX_IMAGE_PREVIEW_EDGE: u32 = 4096;
/// 图片预览重编码 JPEG 品质。
pub const PREVIEW_IMAGE_QUALITY: u8 = 86;
/// Number of thumbnail decodes allowed to run at the same time.
pub const MAX_CONCURRENT_THUMBNAILS: usize = 2;
/// How long a thumbnail request may wait for a decode slot.
pub const THUMBNAIL_QUEUE_TIMEOUT: Duration = Duration::from_secs(4);
/// How long a thumbnail request may wait for the blocking decoder.
pub const THUMBNAIL_DECODE_TIMEOUT: Duration = Duration::from_secs(15);
/// Orphan parts at least this old may be removed at startup. A grace period
/// keeps cleanup from racing a recently interrupted or still-open transfer.
pub const STALE_PART_MIN_AGE: Duration = Duration::from_secs(300);
/// Maximum directory depth inspected by stale-part cleanup.
const MAX_CLEAN_DEPTH: usize = 64;

const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp", "gif"];

fn thumbnail_slots() -> &'static Arc<Semaphore> {
    static SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SLOTS.get_or_init(|| Arc::new(Semaphore::new(MAX_CONCURRENT_THUMBNAILS)))
}

pub fn is_image_name(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            let lower = e.to_ascii_lowercase();
            IMAGE_EXTENSIONS.contains(&lower.as_str())
        })
        .unwrap_or(false)
}

/// 文本片段预览结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextPreview {
    pub text: String,
    pub truncated: bool,
    pub total_size: u64,
}

/// 图片轻量预览结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImagePreview {
    pub mime: String,
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

/// A whitelisted browse root exposed to the peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootEntry {
    /// Stable id used on the wire (`desktop`, `downloads`, ...).
    pub id: String,
    /// Display label.
    pub label: String,
    /// Canonical absolute path.
    pub path: PathBuf,
}

/// Read-only view of the whitelisted directories.
#[derive(Debug, Clone)]
pub struct FileAccess {
    roots: Vec<RootEntry>,
}

impl FileAccess {
    /// Roots for the current user: Desktop, Downloads, Pictures, Documents
    /// (only those that exist).
    pub fn defaults() -> Self {
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from);
        let mut roots = Vec::new();
        if let Some(home) = home {
            for name in ["Desktop", "Downloads", "Pictures", "Documents"] {
                let path = home.join(name);
                if path.is_dir() {
                    roots.push(RootEntry {
                        id: name.to_ascii_lowercase(),
                        label: name.to_string(),
                        path,
                    });
                }
            }
        }
        Self { roots }
    }

    /// Builds a whitelist from explicit `(id, path)` pairs. Paths must exist.
    pub fn with_roots(entries: impl IntoIterator<Item = (String, PathBuf)>) -> Result<Self> {
        let mut roots = Vec::new();
        for (id, path) in entries {
            if !path.is_dir() {
                return Err(CoreError::PathRejected(format!(
                    "root does not exist: {}",
                    path.display()
                )));
            }
            let canonical = path.canonicalize()?;
            let id = sanitize_root_id(&id);
            let label = canonical
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| clean_drive_label(&canonical));
            roots.push(RootEntry {
                id,
                label,
                path: canonical,
            });
        }
        Ok(Self { roots })
    }

    pub fn roots(&self) -> &[RootEntry] {
        &self.roots
    }

    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    pub fn root(&self, id: &str) -> Result<&RootEntry> {
        self.roots
            .iter()
            .find(|r| r.id == id)
            .ok_or_else(|| CoreError::PathRejected(format!("unknown root: {id}")))
    }

    /// Resolves `rel` inside root `id`, rejecting traversal and symlink escapes.
    /// The target must exist.
    pub fn resolve(&self, id: &str, rel: &str) -> Result<PathBuf> {
        let root = self.root(id)?;
        let normalized = normalize_relative(rel)?;
        let candidate = safe_join(&root.path, &normalized)?;
        let canonical = candidate
            .canonicalize()
            .map_err(|_| CoreError::FileNotFound(candidate.clone()))?;
        if !canonical.starts_with(&root.path) {
            return Err(CoreError::PathRejected(format!("path escapes root: {rel}")));
        }
        Ok(canonical)
    }

    /// Lists one directory level.
    pub fn list(&self, id: &str, rel: &str) -> Result<Vec<FileEntry>> {
        let dir = self.resolve(id, rel)?;
        if !dir.is_dir() {
            return Err(CoreError::PathRejected(format!("not a directory: {rel}")));
        }
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = match entry {
                Ok(e) => e,
                Err(_) => continue,
            };
            let file_type = match entry.file_type() {
                Ok(t) => t,
                Err(_) => continue,
            };
            // Skip symlinks so a link inside a root cannot expose its target.
            if file_type.is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = file_type.is_dir();
            let meta = match entry.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            entries.push(FileEntry {
                is_image: !is_dir && is_image_name(&name),
                name,
                is_dir,
                size: if is_dir { 0 } else { meta.len() },
                modified_ms: modified_ms(&meta),
            });
        }
        entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            _ => a
                .name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase()),
        });
        Ok(entries)
    }

    /// Renames one file or directory inside a whitelisted root.
    ///
    /// The new name must be a single legal path component; path separators,
    /// traversal names, Windows reserved characters/device names and
    /// empty/unchanged names are rejected with a concrete reason.
    pub fn rename_entry(&self, id: &str, rel: &str, new_name: &str) -> Result<FileEntry> {
        let root = self.root(id)?;
        let normalized = normalize_relative(rel)?;
        if normalized.as_os_str().is_empty() {
            return Err(CoreError::PathRejected("不能重命名共享根目录".into()));
        }
        validate_entry_name(new_name)?;
        let source = self.resolve(id, rel)?;
        if source == root.path || !source.starts_with(&root.path) {
            return Err(CoreError::PathRejected(format!("path escapes root: {rel}")));
        }
        let old_name = source
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| CoreError::PathRejected("无法读取当前名称".into()))?;
        if old_name == new_name {
            return Err(CoreError::PathRejected("名称未修改".into()));
        }
        let parent = source
            .parent()
            .ok_or_else(|| CoreError::PathRejected("无法定位所在目录".into()))?;
        let target = parent.join(new_name);
        if !target.starts_with(&root.path) {
            return Err(CoreError::PathRejected(format!("path escapes root: {rel}")));
        }
        if std::fs::symlink_metadata(&target).is_ok() {
            // A case-only rename on a case-insensitive filesystem resolves to
            // the same file; any other existing target is a conflict.
            let same_file = target
                .canonicalize()
                .ok()
                .zip(source.canonicalize().ok())
                .is_some_and(|(target, source)| target == source);
            if !same_file {
                return Err(CoreError::PathRejected("同名文件或文件夹已存在".into()));
            }
        }
        std::fs::rename(&source, &target).map_err(map_entry_io_error)?;
        let meta = std::fs::symlink_metadata(&target).map_err(map_entry_io_error)?;
        let is_dir = meta.is_dir();
        Ok(FileEntry {
            name: new_name.to_string(),
            is_dir,
            size: if is_dir { 0 } else { meta.len() },
            modified_ms: modified_ms(&meta),
            is_image: !is_dir && is_image_name(new_name),
        })
    }

    /// Deletes one file or directory inside a whitelisted root.
    ///
    /// On Windows the entry is moved to the Recycle Bin with Shell
    /// `IFileOperation` + `FOF_ALLOWUNDO`; a failure is reported instead of
    /// falling back to an irreversible delete.
    pub fn delete_entry(&self, id: &str, rel: &str) -> Result<()> {
        let root = self.root(id)?;
        let normalized = normalize_relative(rel)?;
        if normalized.as_os_str().is_empty() {
            return Err(CoreError::PathRejected("不能删除共享根目录".into()));
        }
        let source = self.resolve(id, rel)?;
        if source == root.path || !source.starts_with(&root.path) {
            return Err(CoreError::PathRejected(format!("path escapes root: {rel}")));
        }
        delete_entry_path(&source)
    }

    /// Renders a bounded JPEG thumbnail of an image inside the root.
    ///
    /// File size and dimensions are checked before allocating pixels, and the
    /// decoder itself also receives strict dimension/allocation limits.
    pub fn thumbnail_jpeg(&self, id: &str, rel: &str, max: u32) -> Result<Vec<u8>> {
        let path = self.resolve(id, rel)?;
        let meta = std::fs::metadata(&path)?;
        if !meta.is_file() {
            return Err(CoreError::FileNotFound(path));
        }
        if !is_image_name(&path.to_string_lossy()) {
            return Err(CoreError::Unsupported(format!("not an image: {rel}")));
        }
        if meta.len() > MAX_THUMBNAIL_SOURCE_BYTES {
            return Err(CoreError::Unsupported(format!(
                "image source too large: {} bytes",
                meta.len()
            )));
        }
        let mut reader = image::ImageReader::open(&path)?.with_guessed_format()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_THUMBNAIL_DIMENSION);
        limits.max_image_height = Some(MAX_THUMBNAIL_DIMENSION);
        limits.max_alloc = Some(MAX_THUMBNAIL_DECODE_ALLOC);
        reader.limits(limits);
        let decoder = reader
            .into_decoder()
            .map_err(|e| CoreError::Transfer(format!("decode {}: {e}", path.display())))?;
        let (width, height) = decoder.dimensions();
        let pixels = u64::from(width).checked_mul(u64::from(height));
        if width == 0
            || height == 0
            || width > MAX_THUMBNAIL_DIMENSION
            || height > MAX_THUMBNAIL_DIMENSION
            || pixels.is_none_or(|n| n > MAX_THUMBNAIL_PIXELS)
        {
            return Err(CoreError::Unsupported(format!(
                "image dimensions out of bounds: {width}x{height}"
            )));
        }
        let img = DynamicImage::from_decoder(decoder)
            .map_err(|e| CoreError::Transfer(format!("decode {}: {e}", path.display())))?;
        encode_thumbnail(&img, max.max(1))
    }

    /// Runs [`Self::thumbnail_jpeg`] on a bounded blocking pool slot.
    ///
    /// Waiting and decoding both have timeouts. At most
    /// [`MAX_CONCURRENT_THUMBNAILS`] decodes run at once; a timed-out blocking
    /// task keeps its permit until the decoder actually returns.
    pub async fn thumbnail_jpeg_async(&self, id: &str, rel: &str, max: u32) -> Result<Vec<u8>> {
        let permit = tokio::time::timeout(
            THUMBNAIL_QUEUE_TIMEOUT,
            thumbnail_slots().clone().acquire_owned(),
        )
        .await
        .map_err(|_| CoreError::Timeout("thumbnail decode queue".into()))?
        .map_err(|_| CoreError::Timeout("thumbnail decode queue closed".into()))?;
        let files = self.clone();
        let id = id.to_string();
        let rel = rel.to_string();
        let task = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            files.thumbnail_jpeg(&id, &rel, max)
        });
        match tokio::time::timeout(THUMBNAIL_DECODE_TIMEOUT, task).await {
            Ok(joined) => {
                joined.map_err(|e| CoreError::Transfer(format!("thumbnail worker failed: {e}")))?
            }
            Err(_) => Err(CoreError::Timeout("thumbnail decode".into())),
        }
    }

    /// 读取文本文件前段内容，便于远程快速预览。
    pub fn read_text_preview(&self, id: &str, rel: &str, max_bytes: u32) -> Result<TextPreview> {
        let path = self.resolve(id, rel)?;
        let meta = std::fs::metadata(&path)?;
        if !meta.is_file() {
            return Err(CoreError::PathRejected("只能预览普通文件".into()));
        }
        let limit = if max_bytes == 0 {
            DEFAULT_TEXT_PREVIEW_BYTES
        } else {
            max_bytes.min(MAX_TEXT_PREVIEW_BYTES)
        };
        let mut file = std::fs::File::open(&path)?;
        let mut buf = Vec::with_capacity(limit as usize + 1);
        file.by_ref()
            .take(u64::from(limit) + 1)
            .read_to_end(&mut buf)?;
        let truncated = buf.len() > limit as usize;
        if truncated {
            buf.truncate(limit as usize);
        }
        let text = decode_text_preview_bytes(&buf, truncated);
        Ok(TextPreview {
            text,
            truncated,
            total_size: meta.len(),
        })
    }

    /// 生成图片轻量预览：小图原样返回，大图缩放到长边 `max_edge` 并编码为 JPEG。
    pub fn read_image_preview(&self, id: &str, rel: &str, max_edge: u32) -> Result<ImagePreview> {
        let edge = if max_edge == 0 {
            DEFAULT_IMAGE_PREVIEW_EDGE
        } else {
            max_edge.clamp(MIN_IMAGE_PREVIEW_EDGE, MAX_IMAGE_PREVIEW_EDGE)
        };
        let path = self.resolve(id, rel)?;
        let meta = std::fs::metadata(&path)?;
        if !meta.is_file() {
            return Err(CoreError::FileNotFound(path));
        }
        if !is_image_name(&path.to_string_lossy()) {
            return Err(CoreError::Unsupported(format!("not an image: {rel}")));
        }
        if meta.len() > MAX_THUMBNAIL_SOURCE_BYTES {
            return Err(CoreError::Unsupported(format!(
                "image source too large: {} bytes",
                meta.len()
            )));
        }
        let mut reader = image::ImageReader::open(&path)?.with_guessed_format()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_THUMBNAIL_DIMENSION);
        limits.max_image_height = Some(MAX_THUMBNAIL_DIMENSION);
        limits.max_alloc = Some(MAX_THUMBNAIL_DECODE_ALLOC);
        reader.limits(limits);
        let decoder = reader
            .into_decoder()
            .map_err(|e| CoreError::Transfer(format!("decode {}: {e}", path.display())))?;
        let (width, height) = decoder.dimensions();
        let pixels = u64::from(width).checked_mul(u64::from(height));
        if width == 0
            || height == 0
            || width > MAX_THUMBNAIL_DIMENSION
            || height > MAX_THUMBNAIL_DIMENSION
            || pixels.is_none_or(|n| n > MAX_THUMBNAIL_PIXELS)
        {
            return Err(CoreError::Unsupported(format!(
                "image dimensions out of bounds: {width}x{height}"
            )));
        }
        let mime = image_mime_for_path(&path);
        if width <= edge && height <= edge {
            let bytes = std::fs::read(&path)?;
            return Ok(ImagePreview {
                mime: mime.to_string(),
                width,
                height,
                bytes,
            });
        }
        let img = DynamicImage::from_decoder(decoder)
            .map_err(|e| CoreError::Transfer(format!("decode {}: {e}", path.display())))?;
        let resized = img.resize(edge, edge, image::imageops::FilterType::Triangle);
        let (out_w, out_h) = (resized.width(), resized.height());
        let rgb = resized.to_rgb8();
        let mut out = Vec::new();
        let mut encoder =
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, PREVIEW_IMAGE_QUALITY);
        encoder.encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )?;
        Ok(ImagePreview {
            mime: "image/jpeg".to_string(),
            width: out_w,
            height: out_h,
            bytes: out,
        })
    }

    /// 与缩略图共享有界阻塞槽位执行图片预览。
    pub async fn image_preview_async(
        &self,
        id: &str,
        rel: &str,
        max_edge: u32,
    ) -> Result<ImagePreview> {
        let permit = tokio::time::timeout(
            THUMBNAIL_QUEUE_TIMEOUT,
            thumbnail_slots().clone().acquire_owned(),
        )
        .await
        .map_err(|_| CoreError::Timeout("image preview decode queue".into()))?
        .map_err(|_| CoreError::Timeout("image preview decode queue closed".into()))?;
        let files = self.clone();
        let id = id.to_string();
        let rel = rel.to_string();
        let task = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            files.read_image_preview(&id, &rel, max_edge)
        });
        match tokio::time::timeout(THUMBNAIL_DECODE_TIMEOUT, task).await {
            Ok(joined) => joined
                .map_err(|e| CoreError::Transfer(format!("image preview worker failed: {e}")))?,
            Err(_) => Err(CoreError::Timeout("image preview decode".into())),
        }
    }
}

fn image_mime_for_path(path: &Path) -> &'static str {
    match Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("bmp") => "image/bmp",
        Some("gif") => "image/gif",
        _ => "image/jpeg",
    }
}

/// UTF-8 优先、失败回退 GBK 解码；截断在 UTF-8/GBK 字符中间时裁掉残缺尾字节。
fn decode_text_preview_bytes(bytes: &[u8], truncated: bool) -> String {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(err) => {
            if truncated && err.error_len().is_none() {
                let valid = err.valid_up_to();
                if let Ok(text) = std::str::from_utf8(&bytes[..valid]) {
                    return text.to_string();
                }
            }
            let (decoded, _, _) = encoding_rs::GBK.decode(bytes);
            if !truncated {
                return decoded.into_owned();
            }
            let (_, _, had_errors) = encoding_rs::GBK.decode(bytes);
            if !had_errors {
                return decoded.into_owned();
            }
            for trim in 1..=2.min(bytes.len()) {
                let (candidate, _, errs) = encoding_rs::GBK.decode(&bytes[..bytes.len() - trim]);
                if !errs {
                    return candidate.into_owned();
                }
            }
            decoded.into_owned()
        }
    }
}

/// Validates a single file/folder name submitted by a remote peer.
pub fn validate_entry_name(name: &str) -> Result<()> {
    if name.is_empty() || name.trim().is_empty() || name == "." || name == ".." {
        return Err(CoreError::PathRejected("名称不能为空或无效".into()));
    }
    if name.chars().count() > 255 {
        return Err(CoreError::PathRejected("名称过长".into()));
    }
    if name != name.trim() {
        return Err(CoreError::PathRejected("名称首尾不能包含空格".into()));
    }
    if name.ends_with('.') {
        return Err(CoreError::PathRejected("名称不能以句点结尾".into()));
    }
    if name
        .chars()
        .any(|c| matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control())
    {
        return Err(CoreError::PathRejected(
            "名称不能包含 \\ / : * ? \" < > | 或控制字符".into(),
        ));
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0');
    if reserved {
        return Err(CoreError::PathRejected("名称是 Windows 保留名称".into()));
    }
    Ok(())
}

fn map_entry_io_error(err: std::io::Error) -> CoreError {
    match err.kind() {
        std::io::ErrorKind::NotFound => CoreError::PathRejected("文件或文件夹不存在".into()),
        std::io::ErrorKind::PermissionDenied => {
            CoreError::PathRejected("权限不足或文件正在被占用".into())
        }
        std::io::ErrorKind::AlreadyExists => {
            CoreError::PathRejected("同名文件或文件夹已存在".into())
        }
        _ => CoreError::Io(err),
    }
}

#[cfg(windows)]
fn delete_entry_path(path: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;

    use windows::core::{GUID, PCWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, IBindCtx, CLSCTX_ALL,
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::Shell::{
        IFileOperation, IFileOperationProgressSink, IShellItem, SHCreateItemFromParsingName,
        FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
    };

    const CLSID_FILE_OPERATION: GUID = GUID::from_u128(0x3ad05575_8857_4850_9277_11b85bdb8e09);
    const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;

    // `resolve` canonicalizes on Windows to a verbatim `\\?\C:\...` path,
    // which Shell item parsing rejects with E_INVALIDARG.
    let raw = path.to_string_lossy();
    let shell_path = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.into_owned()
    };
    let wide: Vec<u16> = std::ffi::OsStr::new(&shell_path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    let should_uninitialize = init.is_ok();
    if init.is_err() && init.0 != RPC_E_CHANGED_MODE {
        return Err(CoreError::PathRejected(format!(
            "无法初始化系统回收站接口: {}",
            windows::core::Error::from(init)
        )));
    }
    let outcome: std::result::Result<bool, windows::core::Error> = (|| unsafe {
        let operation: IFileOperation =
            CoCreateInstance(&CLSID_FILE_OPERATION, None::<&windows::core::IUnknown>, CLSCTX_ALL)?;
        operation.SetOperationFlags(
            FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI,
        )?;
        let item: IShellItem = SHCreateItemFromParsingName(
            PCWSTR::from_raw(wide.as_ptr()),
            None::<&IBindCtx>,
        )?;
        operation.DeleteItem(&item, None::<&IFileOperationProgressSink>)?;
        operation.PerformOperations()?;
        Ok(operation.GetAnyOperationsAborted()?.as_bool())
    })();
    if should_uninitialize {
        unsafe { CoUninitialize() };
    }
    match outcome {
        Ok(false) => Ok(()),
        Ok(true) => Err(CoreError::PathRejected("已取消移入回收站".into())),
        Err(err) => Err(CoreError::PathRejected(format!(
            "无法移入系统回收站（文件可能正被占用或权限不足）: {err}"
        ))),
    }
}

#[cfg(not(windows))]
fn delete_entry_path(path: &Path) -> Result<()> {
    let meta = std::fs::symlink_metadata(path).map_err(map_entry_io_error)?;
    let result = if meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    result.map_err(map_entry_io_error)
}

fn clean_drive_label(path: &Path) -> String {
    let raw = path.display().to_string();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let trimmed = stripped.trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        stripped.to_string()
    } else {
        trimmed.to_string()
    }
}

fn sanitize_root_id(id: &str) -> String {
    let cleaned: String = id
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('-').to_string();
    if cleaned.is_empty() {
        "root".to_string()
    } else {
        cleaned
    }
}

/// Rejects absolute paths, drive prefixes, `..`, and Windows-specific escapes.
pub fn normalize_relative(rel: &str) -> Result<PathBuf> {
    if rel.len() > crate::protocol::MAX_REL_PATH {
        return Err(CoreError::PathRejected("path too long".into()));
    }
    if rel.contains('\0') {
        return Err(CoreError::PathRejected("NUL byte in path".into()));
    }
    // Windows alternate data streams and device names.
    if rel.contains(':') {
        return Err(CoreError::PathRejected("colon in path".into()));
    }
    let path = Path::new(rel);
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(CoreError::PathRejected(format!(
                    "parent traversal rejected: {rel}"
                )))
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(CoreError::PathRejected(format!(
                    "absolute path rejected: {rel}"
                )))
            }
        }
    }
    Ok(out)
}

/// Joins already-normalized components under `root`, canonicalizing every
/// existing prefix so symlinks cannot redirect outside.
pub fn safe_join(root: &Path, rel: &Path) -> Result<PathBuf> {
    let mut current = root.to_path_buf();
    for component in rel.components() {
        let Component::Normal(part) = component else {
            return Err(CoreError::PathRejected(
                "relative component expected".into(),
            ));
        };
        current.push(part);
        if current.symlink_metadata().is_ok() {
            let canonical = current.canonicalize()?;
            if !canonical.starts_with(root) {
                return Err(CoreError::PathRejected(format!(
                    "symlink escapes root: {}",
                    current.display()
                )));
            }
            current = canonical;
        }
    }
    Ok(current)
}

pub fn modified_ms(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn thumbnail_dimensions(width: u32, height: u32, max: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (0, 0);
    }
    if width <= max && height <= max {
        return (width, height);
    }
    let scale = (max as f64 / width as f64).min(max as f64 / height as f64);
    (
        ((width as f64 * scale).round() as u32).max(1),
        ((height as f64 * scale).round() as u32).max(1),
    )
}

/// Encodes `img` as a bounded JPEG.
pub fn encode_thumbnail(img: &DynamicImage, max: u32) -> Result<Vec<u8>> {
    let thumb = img.thumbnail(max, max);
    let rgb = thumb.to_rgb8();
    let mut out = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, THUMB_QUALITY);
    encoder.encode(
        rgb.as_raw(),
        rgb.width(),
        rgb.height(),
        image::ExtendedColorType::Rgb8,
    )?;
    Ok(out)
}

/// Streaming SHA-256 of a file, 1 MiB at a time.
pub async fn hash_file(path: impl AsRef<Path>) -> Result<[u8; 32]> {
    hash_file_with_progress(path, |_| {}).await
}

/// Streaming SHA-256 that reports the number of bytes actually hashed after
/// every successful read. Used by the sender's nearby-link heartbeat; a stalled
/// read never advances the counter and must never renew the idle lease.
pub async fn hash_file_with_progress(
    path: impl AsRef<Path>,
    mut on_progress: impl FnMut(u64),
) -> Result<[u8; 32]> {
    let mut file = tokio::fs::File::open(path.as_ref()).await?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut hashed = 0u64;
    loop {
        let read = file.read(&mut buf).await?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
        hashed = hashed.saturating_add(read as u64);
        on_progress(hashed);
    }
    Ok(hasher.finalize().into())
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Aligns a resume offset down to a chunk boundary.
pub fn align_offset(offset: u64, chunk_size: u64) -> u64 {
    if chunk_size == 0 {
        return 0;
    }
    offset - offset % chunk_size
}

/// Writable directory for incoming files/directories.
#[derive(Debug, Clone)]
pub struct OutputDir {
    root: PathBuf,
}

impl OutputDir {
    /// Creates the directory if needed and canonicalizes it.
    pub fn new(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        std::fs::create_dir_all(path)?;
        let root = path.canonicalize()?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolves a peer-supplied relative path for writing, creating parents.
    pub fn prepare(&self, rel: &str) -> Result<PathBuf> {
        let normalized = normalize_relative(rel)?;
        if normalized.as_os_str().is_empty() {
            return Err(CoreError::PathRejected("empty output path".into()));
        }
        let target = safe_join(&self.root, &normalized)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
            let canonical_parent = parent.canonicalize()?;
            if !canonical_parent.starts_with(&self.root) {
                return Err(CoreError::PathRejected(format!(
                    "output escapes root: {rel}"
                )));
            }
        }
        Ok(target)
    }

    /// Sibling `.airloom-part` file used while a transfer is incomplete.
    pub fn part_path(final_path: &Path) -> PathBuf {
        let name = final_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "incoming".to_string());
        final_path.with_file_name(format!(".{name}.airloom-part"))
    }

    /// Current size of an incomplete transfer, or 0 when absent.
    ///
    /// 并发写入同一目标会在 [`ChunkWriter::open`] 的独占登记处被拒绝，
    /// 因此这里的 part 大小始终只对应同一个合法续传来源。
    pub fn resume_offset(final_path: &Path) -> u64 {
        std::fs::metadata(Self::part_path(final_path))
            .map(|m| m.len())
            .unwrap_or(0)
    }

    /// Removes leftovers for a cancelled transfer.
    /// 若该目标仍有活动写入实例则不做任何删除，绝不误删其他传输的 part。
    pub fn discard(final_path: &Path) {
        let key = normalized_target_key(final_path);
        let active = active_targets();
        let guard = active.lock().unwrap_or_else(|e| e.into_inner());
        if guard.contains(&key) {
            return;
        }
        let _ = std::fs::remove_file(Self::part_path(final_path));
    }

    /// Removes old orphan `.airloom-part` files inside the output root.
    ///
    /// Cleanup never follows symlinks, junctions, or other reparse points,
    /// re-checks that every visited directory still resolves inside the root,
    /// visits each canonical directory once, and caps traversal depth.
    /// Completed files and `.airloom-part` files newer than
    /// [`STALE_PART_MIN_AGE`] are left untouched.
    pub fn clean_stale_parts(&self) -> usize {
        self.clean_stale_parts_older_than(STALE_PART_MIN_AGE)
    }

    fn clean_stale_parts_older_than(&self, min_age: Duration) -> usize {
        let mut removed = 0usize;
        let mut visited = HashSet::new();
        let mut stack = vec![(self.root.clone(), 0usize)];
        let now = SystemTime::now();
        while let Some((dir, depth)) = stack.pop() {
            let Ok(canonical) = dir.canonicalize() else {
                continue;
            };
            if !canonical.starts_with(&self.root) || !visited.insert(canonical.clone()) {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&canonical) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if file_type.is_symlink() {
                    continue;
                }
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                // On Windows a directory junction may surface as a directory;
                // its reparse-point attribute is checked without following it.
                if meta_is_reparse_point(&meta) {
                    continue;
                }
                if file_type.is_dir() {
                    if depth < MAX_CLEAN_DEPTH {
                        stack.push((entry.path(), depth + 1));
                    }
                    continue;
                }
                if !file_type.is_file() {
                    continue;
                }
                let is_part = entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.ends_with(".airloom-part"));
                if !is_part {
                    continue;
                }
                let old_enough = meta
                    .modified()
                    .ok()
                    .and_then(|modified| now.duration_since(modified).ok())
                    .is_some_and(|age| age >= min_age);
                if old_enough && std::fs::remove_file(entry.path()).is_ok() {
                    removed += 1;
                }
            }
        }
        removed
    }
}

/// 按规范化目标路径登记进行中的接收传输，保证同一目标同时只有一个写入者。
fn active_targets() -> &'static Mutex<HashSet<PathBuf>> {
    static ACTIVE_TARGETS: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    ACTIVE_TARGETS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn normalized_target_key(final_path: &Path) -> PathBuf {
    let parent = final_path.parent();
    let base = match parent {
        Some(parent) if !parent.as_os_str().is_empty() => parent
            .canonicalize()
            .unwrap_or_else(|_| parent.to_path_buf()),
        Some(parent) => parent.to_path_buf(),
        None => PathBuf::new(),
    };
    let full = match final_path.file_name() {
        Some(name) => base.join(name),
        None => base,
    };
    #[cfg(windows)]
    {
        PathBuf::from(full.to_string_lossy().to_lowercase())
    }
    #[cfg(not(windows))]
    {
        full
    }
}

struct ActiveTargetGuard {
    key: PathBuf,
}

impl Drop for ActiveTargetGuard {
    fn drop(&mut self) {
        active_targets()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

fn acquire_active_target(key: PathBuf) -> Result<ActiveTargetGuard> {
    let mut active = active_targets()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !active.insert(key.clone()) {
        return Err(CoreError::Transfer(format!(
            "destination already has an active transfer: {}",
            key.display()
        )));
    }
    Ok(ActiveTargetGuard { key })
}

/// True when metadata describes a link or a Windows reparse point (including
/// directory junctions), without opening or traversing the target.
fn meta_is_reparse_point(meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

/// Appends verified chunks to a `.airloom-part` file and promotes it on success.
///
/// 每次实例在打开前独占登记规范化目标路径：同一目标已有活动写入者时直接拒绝，
/// 避免并发传输共享同一个 `.airloom-part` 造成互相写坏或误删对方临时文件。
pub struct ChunkWriter {
    final_path: PathBuf,
    part_path: PathBuf,
    file: Option<tokio::fs::File>,
    written: u64,
    _target_guard: ActiveTargetGuard,
}

impl ChunkWriter {
    /// Opens (or creates) the partial file at `resume_offset` (chunk-aligned).
    pub async fn open(final_path: impl Into<PathBuf>, resume_offset: u64) -> Result<Self> {
        let final_path = final_path.into();
        if let Some(parent) = final_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let target_guard = acquire_active_target(normalized_target_key(&final_path))?;
        let part_path = OutputDir::part_path(&final_path);
        let file = tokio::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&part_path)
            .await?;
        file.set_len(resume_offset).await?;
        let mut writer = Self {
            final_path,
            part_path,
            file: Some(file),
            written: resume_offset,
            _target_guard: target_guard,
        };
        writer.seek_to_end(resume_offset).await?;
        Ok(writer)
    }

    fn file_mut(&mut self) -> Result<&mut tokio::fs::File> {
        self.file
            .as_mut()
            .ok_or_else(|| CoreError::Transfer("partial file is already closed".into()))
    }

    async fn seek_to_end(&mut self, offset: u64) -> Result<()> {
        use tokio::io::AsyncSeekExt as _;
        self.file_mut()?
            .seek(std::io::SeekFrom::Start(offset))
            .await?;
        Ok(())
    }

    pub fn written(&self) -> u64 {
        self.written
    }

    pub fn part_path(&self) -> &Path {
        &self.part_path
    }

    /// Appends one chunk, enforcing contiguous offsets.
    pub async fn write_chunk(&mut self, offset: u64, data: &[u8]) -> Result<()> {
        if offset != self.written {
            return Err(CoreError::Transfer(format!(
                "chunk offset mismatch: expected {}, got {offset}",
                self.written
            )));
        }
        self.file_mut()?.write_all(data).await?;
        self.written += data.len() as u64;
        Ok(())
    }

    pub async fn flush(&mut self) -> Result<()> {
        let file = self.file_mut()?;
        file.flush().await?;
        file.sync_all().await?;
        Ok(())
    }

    /// Closes the handle and removes this instance's own partial file.
    /// 调用方仍持有目标路径独占登记，因此删除期间不会有其他传输打开同一 part。
    pub async fn discard_partial(&mut self) {
        self.file.take();
        let _ = tokio::fs::remove_file(&self.part_path).await;
    }

    /// Flushes, verifies the whole-file digest when supplied, then atomically
    /// renames the partial file over the destination.
    ///
    /// The existing completed file is never deleted in advance. On Windows
    /// `rename` uses `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`; on Unix it uses
    /// `rename(2)`. If replacement fails the old file and the verified part
    /// are both left in place for a safe retry.
    ///
    /// This variant re-reads the completed part for callers that did not hash
    /// while streaming.
    pub async fn finish(mut self, expected_sha256: Option<[u8; 32]>) -> Result<PathBuf> {
        self.flush().await?;
        if let Some(expected) = expected_sha256 {
            let actual = hash_file(&self.part_path).await?;
            if actual != expected {
                self.discard_partial().await;
                return Err(CoreError::Transfer(format!(
                    "whole-file hash mismatch: expected {}, got {}",
                    hex::encode(expected),
                    hex::encode(actual)
                )));
            }
        }
        self.promote().await
    }

    /// Flushes, compares the digest accumulated during streaming, then
    /// atomically renames the verified part over the destination without
    /// reading the file a second time.
    pub async fn finish_with_digest(
        &mut self,
        expected_sha256: Option<[u8; 32]>,
        streamed_sha256: [u8; 32],
    ) -> Result<PathBuf> {
        self.flush().await?;
        if let Some(expected) = expected_sha256 {
            if streamed_sha256 != expected {
                self.discard_partial().await;
                return Err(CoreError::Transfer(format!(
                    "whole-file hash mismatch: expected {}, got {}",
                    hex::encode(expected),
                    hex::encode(streamed_sha256)
                )));
            }
        }
        self.promote().await
    }

    async fn promote(&mut self) -> Result<PathBuf> {
        let final_path = self.final_path.clone();
        // A direct rename replaces the destination atomically; do not delete
        // the previous completed file first, or a failed rename would lose both.
        tokio::fs::rename(&self.part_path, &final_path).await?;
        self.file.take();
        Ok(final_path)
    }
}

/// Opens a source file for chunked streaming.
pub async fn open_for_read(path: impl AsRef<Path>) -> Result<tokio::fs::File> {
    Ok(tokio::fs::File::open(path.as_ref()).await?)
}

/// Reads one chunk at `offset`; short reads at EOF are expected.
pub async fn read_chunk_at(
    file: &mut tokio::fs::File,
    offset: u64,
    chunk_size: usize,
) -> Result<Vec<u8>> {
    file.seek(std::io::SeekFrom::Start(offset)).await?;
    let mut buf = vec![0u8; chunk_size];
    let mut filled = 0;
    while filled < chunk_size {
        let n = file.read(&mut buf[filled..]).await?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    buf.truncate(filled);
    Ok(buf)
}

/// Encodes arbitrary bytes as a PNG (used for clipboard image tests/tools).
pub fn encode_png(img: &DynamicImage) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)?;
    Ok(out)
}

/// Decodes an image from memory and re-encodes it as lossless PNG.
pub fn normalize_image_to_png(bytes: &[u8]) -> Result<Vec<u8>> {
    let img = image::load_from_memory(bytes)
        .map_err(|e| CoreError::Transfer(format!("image decode: {e}")))?;
    encode_png(&img)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbImage;

    fn make_root() -> (tempfile::TempDir, FileAccess) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Pictures")).unwrap();
        std::fs::create_dir_all(dir.path().join("Documents")).unwrap();
        std::fs::write(dir.path().join("Documents/notes.txt"), b"hello").unwrap();
        let access = FileAccess::with_roots([
            ("pictures".to_string(), dir.path().join("Pictures")),
            ("documents".to_string(), dir.path().join("Documents")),
        ])
        .unwrap();
        (dir, access)
    }

    fn write_test_image(path: &Path, w: u32, h: u32) {
        let img = DynamicImage::ImageRgb8(RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([(x % 255) as u8, (y % 255) as u8, 128])
        }));
        let mut bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn rejects_traversal_and_absolute_paths() {
        for bad in [
            "../secret.txt",
            "a/../../b",
            "..\\..\\windows",
            "C:\\Windows\\system.ini",
            "/etc/passwd",
            "file.txt:stream",
        ] {
            assert!(
                normalize_relative(bad).is_err(),
                "expected rejection for {bad:?}"
            );
        }
        assert_eq!(normalize_relative("a/b.txt").unwrap(), Path::new("a/b.txt"));
        assert_eq!(normalize_relative("./a//b").unwrap(), Path::new("a/b"));
        assert_eq!(normalize_relative("").unwrap(), Path::new(""));
    }

    #[test]
    fn resolve_blocks_escape_and_unknown_root() {
        let (tmp, access) = make_root();
        std::fs::write(tmp.path().join("outside.txt"), b"x").unwrap();
        assert!(access.resolve("documents", "../outside.txt").is_err());
        assert!(access.resolve("nope", "x").is_err());

        let resolved = access.resolve("documents", "notes.txt").unwrap();
        assert!(resolved.ends_with("notes.txt"));
        assert!(resolved.starts_with(access.root("documents").unwrap().path.clone()));
    }

    #[test]
    fn list_sorts_dirs_first_and_marks_images() {
        let (tmp, access) = make_root();
        write_test_image(&tmp.path().join("Pictures/a.png"), 10, 10);
        std::fs::write(tmp.path().join("Pictures/z.txt"), b"z").unwrap();
        std::fs::create_dir_all(tmp.path().join("Pictures/sub")).unwrap();

        let entries = access.list("pictures", "").unwrap();
        let names: Vec<_> = entries.iter().map(|e| e.name.clone()).collect();
        assert_eq!(names, vec!["sub", "a.png", "z.txt"]);
        assert!(entries[1].is_image);
        assert!(!entries[2].is_image);
        assert!(entries[0].is_dir);
    }

    #[test]
    fn thumbnail_is_bounded_and_valid_jpeg() {
        let (tmp, access) = make_root();
        write_test_image(&tmp.path().join("Pictures/large.png"), 800, 400);

        assert_eq!(thumbnail_dimensions(800, 400, 200), (200, 100));
        assert_eq!(thumbnail_dimensions(50, 20, 200), (50, 20));

        let bytes = access
            .thumbnail_jpeg("pictures", "large.png", THUMB_SIZE)
            .unwrap();
        assert_eq!(&bytes[..2], &[0xFF, 0xD8]);
        let img = image::load_from_memory(&bytes).unwrap();
        assert_eq!(img.width(), 200);
        assert_eq!(img.height(), 100);
    }

    #[test]
    fn thumbnail_rejects_non_image() {
        let (tmp, access) = make_root();
        std::fs::write(tmp.path().join("Pictures/readme.txt"), b"nope").unwrap();
        assert!(access
            .thumbnail_jpeg("pictures", "readme.txt", 200)
            .is_err());
        assert!(access
            .thumbnail_jpeg("pictures", "missing.png", 200)
            .is_err());
    }

    #[tokio::test]
    async fn chunk_writer_resumes_after_interruption() {
        let dir = tempfile::tempdir().unwrap();
        let out = OutputDir::new(dir.path()).unwrap();
        let target = out.prepare("incoming/big.bin").unwrap();

        let payload: Vec<u8> = (0..(CHUNK_SIZE * 2 + 1234))
            .map(|i| (i % 251) as u8)
            .collect();
        let whole_hash: [u8; 32] = Sha256::digest(&payload).into();

        // First "session": write two chunks, then drop the writer (crash).
        {
            let mut writer = ChunkWriter::open(&target, 0).await.unwrap();
            writer.write_chunk(0, &payload[..CHUNK_SIZE]).await.unwrap();
            writer
                .write_chunk(CHUNK_SIZE as u64, &payload[CHUNK_SIZE..CHUNK_SIZE * 2])
                .await
                .unwrap();
            writer.flush().await.unwrap();
        }

        let resume = OutputDir::resume_offset(&target);
        assert_eq!(resume, (CHUNK_SIZE * 2) as u64);
        assert_eq!(align_offset(resume, CHUNK_SIZE as u64), resume);

        // Second session: resume, finish, verify whole-file hash.
        let mut writer = ChunkWriter::open(&target, resume).await.unwrap();
        let rest = &payload[CHUNK_SIZE * 2..];
        writer.write_chunk(resume, rest).await.unwrap();
        let final_path = writer.finish(Some(whole_hash)).await.unwrap();

        let written = std::fs::read(&final_path).unwrap();
        assert_eq!(written, payload);
        assert!(!final_path.with_file_name(".big.bin.airloom-part").exists());
    }

    #[tokio::test]
    async fn chunk_writer_detects_offset_mismatch_and_bad_hash() {
        let dir = tempfile::tempdir().unwrap();
        let out = OutputDir::new(dir.path()).unwrap();
        let target = out.prepare("x.bin").unwrap();
        let mut writer = ChunkWriter::open(&target, 0).await.unwrap();
        assert!(writer.write_chunk(5, b"data").await.is_err());

        writer.write_chunk(0, b"data").await.unwrap();
        let wrong = [0u8; 32];
        let err = writer.finish(Some(wrong)).await.unwrap_err();
        assert!(err.to_string().contains("hash mismatch"));
        assert!(!target.exists());
    }

    #[tokio::test]
    async fn concurrent_writers_to_same_target_cannot_corrupt_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let out = OutputDir::new(dir.path()).unwrap();
        let target = out.prepare("same.bin").unwrap();

        let mut first = ChunkWriter::open(&target, 0).await.unwrap();
        first.write_chunk(0, b"first-half").await.unwrap();
        let part = OutputDir::part_path(&target);
        assert!(part.exists());

        // 同一规范化目标的第二个写入者必须被拒绝，且不触碰第一个实例的 part。
        let second = ChunkWriter::open(&target, 0).await;
        let err = second.err().expect("second writer must be rejected");
        assert!(
            matches!(&err, CoreError::Transfer(msg) if msg.contains("active transfer")),
            "unexpected error: {err:?}"
        );
        OutputDir::discard(&target);
        assert!(
            part.exists(),
            "discarding an inactive-looking path must not delete an active writer's part"
        );

        first.write_chunk(10, b"-done").await.unwrap();
        let final_path = first.finish(None).await.unwrap();
        assert_eq!(std::fs::read(&final_path).unwrap(), b"first-half-done");
        assert!(!part.exists());

        // 前一实例完成后登记释放，新传输可以正常覆盖落盘。
        let mut third = ChunkWriter::open(&target, 0).await.unwrap();
        third.write_chunk(0, b"second").await.unwrap();
        third.finish(None).await.unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"second");
    }

    #[tokio::test]
    async fn discard_partial_only_removes_its_own_part_file() {
        let dir = tempfile::tempdir().unwrap();
        let out = OutputDir::new(dir.path()).unwrap();
        let target_a = out.prepare("a.bin").unwrap();
        let target_b = out.prepare("b.bin").unwrap();
        let mut a = ChunkWriter::open(&target_a, 0).await.unwrap();
        let mut b = ChunkWriter::open(&target_b, 0).await.unwrap();
        a.write_chunk(0, b"aaa").await.unwrap();
        b.write_chunk(0, b"bbb").await.unwrap();
        let part_a = a.part_path().to_path_buf();
        let part_b = b.part_path().to_path_buf();
        a.discard_partial().await;
        assert!(!part_a.exists());
        assert_eq!(std::fs::metadata(&part_b).unwrap().len(), 3);
        assert!(!target_b.exists());
    }

    #[tokio::test]
    async fn hash_file_is_streaming_and_correct() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.bin");
        let data = vec![42u8; CHUNK_SIZE + 10];
        std::fs::write(&path, &data).unwrap();
        let got = hash_file(&path).await.unwrap();
        let expect: [u8; 32] = Sha256::digest(&data).into();
        assert_eq!(got, expect);
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn output_dir_rejects_escape() {
        let dir = tempfile::tempdir().unwrap();
        let out = OutputDir::new(dir.path()).unwrap();
        assert!(out.prepare("../evil.bin").is_err());
        assert!(out.prepare("C:\\evil.bin").is_err());
        assert!(out.prepare("ok/file.bin").unwrap().starts_with(out.root()));
    }

    #[test]
    fn png_normalization_roundtrip() {
        let img = DynamicImage::ImageRgb8(RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3])));
        let png = encode_png(&img).unwrap();
        let again = normalize_image_to_png(&png).unwrap();
        assert_eq!(png, again);
        assert!(normalize_image_to_png(b"not an image").is_err());
    }

    #[test]
    fn thumbnail_rejects_oversized_sources_before_decoding() {
        let (tmp, access) = make_root();
        let huge = tmp.path().join("Pictures/huge.png");
        std::fs::File::create(&huge)
            .unwrap()
            .set_len(MAX_THUMBNAIL_SOURCE_BYTES + 1)
            .unwrap();
        let err = access
            .thumbnail_jpeg("pictures", "huge.png", THUMB_SIZE)
            .unwrap_err();
        assert!(err.to_string().contains("too large"), "{err}");

        // A valid image just over the per-side limit is rejected by the
        // bounded reader without producing a thumbnail.
        write_test_image(&tmp.path().join("Pictures/wide.png"), 16_385, 1);
        let err = access
            .thumbnail_jpeg("pictures", "wide.png", THUMB_SIZE)
            .unwrap_err();
        assert!(err.to_string().contains("decode"), "{err}");
    }

    #[tokio::test]
    async fn thumbnail_async_uses_the_bounded_blocking_path() {
        let (tmp, access) = make_root();
        write_test_image(&tmp.path().join("Pictures/async.png"), 320, 200);
        let bytes = access
            .thumbnail_jpeg_async("pictures", "async.png", THUMB_SIZE)
            .await
            .unwrap();
        let img = image::load_from_memory(&bytes).unwrap();
        assert_eq!((img.width(), img.height()), (200, 125));
        assert!(access
            .thumbnail_jpeg_async("pictures", "missing.png", THUMB_SIZE)
            .await
            .is_err());
    }

    #[test]
    fn supported_thumbnail_extensions_match_enabled_decoders() {
        for name in ["a.png", "a.JPG", "a.jpeg", "a.webp", "a.bmp", "a.gif"] {
            assert!(is_image_name(name), "{name}");
        }
        for name in ["a.tif", "a.tiff", "a.avif", "a.txt"] {
            assert!(!is_image_name(name), "{name}");
        }
    }

    fn make_old_part(path: &Path) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, b"orphan").unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(3600))
            .unwrap();
    }

    #[test]
    fn stale_cleanup_removes_only_old_parts() {
        let tmp = tempfile::tempdir().unwrap();
        let out = OutputDir::new(tmp.path().join("out")).unwrap();
        let keep = out.root().join("keep.txt");
        let old = out.root().join(".old.bin.airloom-part");
        let fresh = out.root().join(".fresh.bin.airloom-part");
        let nested = out.root().join("nested/.old.bin.airloom-part");
        std::fs::write(&keep, b"completed").unwrap();
        make_old_part(&old);
        std::fs::write(&fresh, b"active").unwrap();
        make_old_part(&nested);

        assert_eq!(out.clean_stale_parts(), 2);
        assert!(!old.exists());
        assert!(!nested.exists());
        assert_eq!(std::fs::read(&fresh).unwrap(), b"active");
        assert_eq!(std::fs::read(&keep).unwrap(), b"completed");
    }

    #[test]
    fn stale_cleanup_respects_depth_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let out = OutputDir::new(tmp.path()).unwrap();
        let shallow = out.root().join("shallow/.x.airloom-part");
        make_old_part(&shallow);
        let mut deep_dir = out.root().to_path_buf();
        for _ in 0..MAX_CLEAN_DEPTH + 2 {
            deep_dir.push("d");
        }
        let deep = deep_dir.join(".x.airloom-part");
        make_old_part(&deep);

        assert_eq!(out.clean_stale_parts_older_than(Duration::ZERO), 1);
        assert!(!shallow.exists());
        assert!(deep.exists(), "cleanup must stop at the depth cap");
    }

    #[test]
    fn stale_cleanup_does_not_follow_file_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let out = OutputDir::new(tmp.path().join("out")).unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let target = outside.join(".victim.airloom-part");
        make_old_part(&target);
        let link = out.root().join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd")
                .arg("/C")
                .arg("mklink")
                .arg("/J")
                .arg(&link)
                .arg(&outside)
                .status()
                .unwrap();
            assert!(status.success(), "could not create test junction");
        }
        #[cfg(not(any(unix, windows)))]
        return;

        assert_eq!(out.clean_stale_parts_older_than(Duration::ZERO), 0);
        assert!(target.exists(), "cleanup followed a link outside the root");
        #[cfg(windows)]
        let _ = std::fs::remove_dir(&link);
    }

    #[tokio::test]
    async fn chunk_writer_finish_atomically_replaces_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let out = OutputDir::new(dir.path()).unwrap();
        let target = out.prepare("replace.bin").unwrap();
        std::fs::write(&target, b"previous complete file").unwrap();

        let mut writer = ChunkWriter::open(&target, 0).await.unwrap();
        writer.write_chunk(0, b"new file").await.unwrap();
        let final_path = writer.finish(None).await.unwrap();

        assert_eq!(final_path, target);
        assert_eq!(std::fs::read(&target).unwrap(), b"new file");
        assert!(!OutputDir::part_path(&target).exists());
    }

    #[tokio::test]
    async fn chunk_writer_bad_hash_keeps_previous_completed_file() {
        let dir = tempfile::tempdir().unwrap();
        let out = OutputDir::new(dir.path()).unwrap();
        let target = out.prepare("replace.bin").unwrap();
        std::fs::write(&target, b"previous complete file").unwrap();

        let mut writer = ChunkWriter::open(&target, 0).await.unwrap();
        writer.write_chunk(0, b"new file").await.unwrap();
        assert!(writer.finish(Some([0u8; 32])).await.is_err());

        assert_eq!(std::fs::read(&target).unwrap(), b"previous complete file");
        assert!(!OutputDir::part_path(&target).exists());
    }

    #[test]
    fn rename_entry_rejects_invalid_and_windows_reserved_names() {
        let (tmp, access) = make_root();
        let long_name = "a".repeat(256);
        let bad_names = [
            "",
            "   ",
            ".",
            "..",
            "a/b",
            "a\\b",
            "bad:name",
            "bad*name",
            "bad?name",
            "bad\"name",
            "bad<name",
            "bad>name",
            "bad|name",
            "trailing.",
            "trailing ",
            " leading",
            "CON",
            "con.txt",
            "PRN",
            "AUX.log",
            "NUL",
            "COM1",
            "lpt9.txt",
            "line\nbreak",
            long_name.as_str(),
        ];
        for name in bad_names {
            let err = access
                .rename_entry("documents", "notes.txt", name)
                .expect_err(&format!("name {name:?} must be rejected"));
            assert!(
                matches!(err, CoreError::PathRejected(_)),
                "unexpected error for {name:?}: {err}"
            );
        }
        assert!(tmp.path().join("Documents/notes.txt").exists());
    }

    #[test]
    fn rename_entry_rejects_unchanged_and_conflicts_then_renames_in_place() {
        let (tmp, access) = make_root();
        let documents = tmp.path().join("Documents");
        std::fs::write(documents.join("other.txt"), b"other").unwrap();
        std::fs::create_dir_all(documents.join("folder")).unwrap();

        let unchanged = access
            .rename_entry("documents", "notes.txt", "notes.txt")
            .unwrap_err()
            .to_string();
        assert!(unchanged.contains("未修改"), "{unchanged}");

        let conflict = access
            .rename_entry("documents", "notes.txt", "other.txt")
            .unwrap_err()
            .to_string();
        assert!(conflict.contains("同名"), "{conflict}");

        let renamed = access
            .rename_entry("documents", "notes.txt", "renamed.txt")
            .unwrap();
        assert_eq!(renamed.name, "renamed.txt");
        assert!(!renamed.is_dir);
        assert!(!documents.join("notes.txt").exists());
        assert_eq!(std::fs::read(documents.join("renamed.txt")).unwrap(), b"hello");

        let folder = access
            .rename_entry("documents", "folder", "folder2")
            .unwrap();
        assert_eq!(folder.name, "folder2");
        assert!(folder.is_dir);
        assert!(documents.join("folder2").is_dir());

        let root_err = access
            .rename_entry("documents", "", "new-root")
            .unwrap_err()
            .to_string();
        assert!(root_err.contains("根目录"), "{root_err}");
        let traversal = access
            .rename_entry("documents", "../outside.txt", "x.txt")
            .unwrap_err()
            .to_string();
        assert!(traversal.to_lowercase().contains("path"), "{traversal}");
    }

    #[test]
    fn delete_entry_rejects_root_and_traversal_and_removes_entries() {
        let (tmp, access) = make_root();
        let documents = tmp.path().join("Documents");
        let root_err = access.delete_entry("documents", "").unwrap_err().to_string();
        assert!(root_err.contains("根目录"), "{root_err}");
        assert!(access.delete_entry("documents", "../outside").is_err());
        assert!(access.delete_entry("nope", "notes.txt").is_err());

        let nested = documents.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("child.txt"), b"child").unwrap();

        access.delete_entry("documents", "notes.txt").unwrap();
        assert!(!documents.join("notes.txt").exists());
        access.delete_entry("documents", "nested").unwrap();
        assert!(!nested.exists());
    }

    #[test]
    fn text_preview_reads_utf8_gbk_and_truncates_safely() {
        let (tmp, access) = make_root();
        let docs = tmp.path().join("Documents");
        std::fs::write(docs.join("utf8.txt"), "hello 世界".as_bytes()).unwrap();
        let full = access.read_text_preview("documents", "utf8.txt", 0).unwrap();
        assert_eq!(full.text, "hello 世界");
        assert!(!full.truncated);
        assert_eq!(full.total_size, "hello 世界".len() as u64);

        // 截断落在 UTF-8 多字节字符中间时不产生替换符。
        std::fs::write(docs.join("boundary.txt"), "你好".as_bytes()).unwrap();
        let partial = access
            .read_text_preview("documents", "boundary.txt", 4)
            .unwrap();
        assert_eq!(partial.text, "你");
        assert!(partial.truncated);
        assert_eq!(partial.total_size, 6);

        // GBK 编码（“你好!”）自动兼容解码。
        std::fs::write(docs.join("gbk.txt"), [0xC4u8, 0xE3, 0xBA, 0xC3, b'!']).unwrap();
        let gbk = access.read_text_preview("documents", "gbk.txt", 0).unwrap();
        assert_eq!(gbk.text, "你好!");
        assert!(!gbk.truncated);

        // 截断在 GBK 双字节字符中间时不出现乱码尾字节。
        std::fs::write(docs.join("gbk-cut.txt"), [0xC4u8, 0xE3, 0xBA, 0xC3]).unwrap();
        let gbk_cut = access
            .read_text_preview("documents", "gbk-cut.txt", 3)
            .unwrap();
        assert_eq!(gbk_cut.text, "你");
        assert!(gbk_cut.truncated);

        // 超大上限被钳制到 256 KiB。
        let big = vec![b'a'; (MAX_TEXT_PREVIEW_BYTES + 10) as usize];
        std::fs::write(docs.join("big.log"), &big).unwrap();
        let capped = access
            .read_text_preview("documents", "big.log", u32::MAX)
            .unwrap();
        assert_eq!(capped.text.len(), MAX_TEXT_PREVIEW_BYTES as usize);
        assert!(capped.truncated);
        assert_eq!(capped.total_size, big.len() as u64);

        assert!(access
            .read_text_preview("documents", "../outside.txt", 0)
            .is_err());
        assert!(access.read_text_preview("documents", "", 0).is_err());
    }

    #[test]
    fn image_preview_keeps_small_images_and_downscales_large_ones() {
        let (tmp, access) = make_root();
        let small_path = tmp.path().join("Pictures/small.png");
        write_test_image(&small_path, 120, 60);
        let raw = std::fs::read(&small_path).unwrap();
        let small = access
            .read_image_preview("pictures", "small.png", DEFAULT_IMAGE_PREVIEW_EDGE)
            .unwrap();
        assert_eq!(small.mime, "image/png");
        assert_eq!((small.width, small.height), (120, 60));
        assert_eq!(small.bytes, raw);

        write_test_image(&tmp.path().join("Pictures/large.png"), 900, 450);
        let large = access
            .read_image_preview("pictures", "large.png", 320)
            .unwrap();
        assert_eq!(large.mime, "image/jpeg");
        assert_eq!((large.width, large.height), (320, 160));
        assert_eq!(&large.bytes[..2], &[0xFF, 0xD8]);
        let decoded = image::load_from_memory(&large.bytes).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (320, 160));

        write_test_image(&tmp.path().join("Pictures/default.png"), 2000, 1000);
        let default_size = access
            .read_image_preview("pictures", "default.png", 0)
            .unwrap();
        assert_eq!(
            (default_size.width, default_size.height),
            (DEFAULT_IMAGE_PREVIEW_EDGE, DEFAULT_IMAGE_PREVIEW_EDGE / 2)
        );

        std::fs::write(tmp.path().join("Pictures/readme.txt"), b"nope").unwrap();
        assert!(access
            .read_image_preview("pictures", "readme.txt", 0)
            .is_err());
        assert!(access
            .read_image_preview("pictures", "../outside.png", 0)
            .is_err());
        assert!(access
            .read_image_preview("pictures", "missing.png", 0)
            .is_err());
    }

    #[tokio::test]
    async fn image_preview_async_uses_bounded_blocking_path() {
        let (tmp, access) = make_root();
        write_test_image(&tmp.path().join("Pictures/async.png"), 640, 320);
        let preview = access
            .image_preview_async("pictures", "async.png", 160)
            .await
            .unwrap();
        assert_eq!((preview.width, preview.height), (160, 80));
        assert_eq!(preview.mime, "image/jpeg");
        assert!(access
            .image_preview_async("pictures", "missing.png", 160)
            .await
            .is_err());
    }
}
