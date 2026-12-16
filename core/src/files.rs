//! Safe file service: whitelisted roots, traversal-proof path resolution,
//! 200 px thumbnails, and 1 MiB chunked transfers with resume support.
//!
//! Nothing here ever buffers a whole file in memory: thumbnails are bounded by
//! the decoder, outgoing files are streamed one chunk at a time, and final
//! integrity hashing re-reads the accepted file in 1 MiB slices.

use std::cmp::Ordering;
use std::io::Cursor;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use image::DynamicImage;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use crate::error::{CoreError, Result};
use crate::protocol::{FileEntry, CHUNK_SIZE};

/// Fixed thumbnail bounding box in pixels.
pub const THUMB_SIZE: u32 = 200;
/// JPEG quality used for thumbnails.
pub const THUMB_QUALITY: u8 = 80;

const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "bmp", "gif", "tif", "tiff", "avif",
];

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

    /// Renders a 200 px (bounded) JPEG thumbnail of an image inside the root.
    pub fn thumbnail_jpeg(&self, id: &str, rel: &str, max: u32) -> Result<Vec<u8>> {
        let path = self.resolve(id, rel)?;
        if !path.is_file() {
            return Err(CoreError::FileNotFound(path));
        }
        if !is_image_name(&path.to_string_lossy()) {
            return Err(CoreError::Unsupported(format!("not an image: {rel}")));
        }
        let img = image::ImageReader::open(&path)?
            .with_guessed_format()?
            .decode()
            .map_err(|e| CoreError::Transfer(format!("decode {}: {e}", path.display())))?;
        encode_thumbnail(&img, max.max(1))
    }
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
    let mut file = tokio::fs::File::open(path.as_ref()).await?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK_SIZE];
    loop {
        let read = file.read(&mut buf).await?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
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
    pub fn resume_offset(final_path: &Path) -> u64 {
        std::fs::metadata(Self::part_path(final_path))
            .map(|m| m.len())
            .unwrap_or(0)
    }

    /// Removes leftovers for a cancelled transfer.
    pub fn discard(final_path: &Path) {
        let _ = std::fs::remove_file(Self::part_path(final_path));
    }

    /// Removes any orphan `.airloom-part` temporary files inside `output_dir`
    /// left behind by crashed/killed transfers. Never deletes completed files.
    pub fn clean_stale_parts(&self) -> usize {
        let mut removed = 0usize;
        let mut stack = vec![self.root.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with(".airloom-part"))
                    && std::fs::remove_file(&path).is_ok()
                {
                    removed += 1;
                }
            }
        }
        removed
    }
}

/// Appends verified chunks to a `.airloom-part` file and promotes it on success.
pub struct ChunkWriter {
    final_path: PathBuf,
    part_path: PathBuf,
    file: tokio::fs::File,
    written: u64,
}

impl ChunkWriter {
    /// Opens (or creates) the partial file at `resume_offset` (chunk-aligned).
    pub async fn open(final_path: impl Into<PathBuf>, resume_offset: u64) -> Result<Self> {
        let final_path = final_path.into();
        let part_path = OutputDir::part_path(&final_path);
        if let Some(parent) = final_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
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
            file,
            written: resume_offset,
        };
        writer.seek_to_end(resume_offset).await?;
        Ok(writer)
    }

    async fn seek_to_end(&mut self, offset: u64) -> Result<()> {
        use tokio::io::AsyncSeekExt as _;
        self.file.seek(std::io::SeekFrom::Start(offset)).await?;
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
        self.file.write_all(data).await?;
        self.written += data.len() as u64;
        Ok(())
    }

    pub async fn flush(&mut self) -> Result<()> {
        self.file.flush().await?;
        self.file.sync_all().await?;
        Ok(())
    }

    /// Flushes, verifies the whole-file digest when supplied, then renames the
    /// partial file into place.
    pub async fn finish(mut self, expected_sha256: Option<[u8; 32]>) -> Result<PathBuf> {
        self.flush().await?;
        if let Some(expected) = expected_sha256 {
            let actual = hash_file(&self.part_path).await?;
            if actual != expected {
                let _ = tokio::fs::remove_file(&self.part_path).await;
                return Err(CoreError::Transfer(format!(
                    "whole-file hash mismatch: expected {}, got {}",
                    hex::encode(expected),
                    hex::encode(actual)
                )));
            }
        }
        let final_path = self.final_path.clone();
        if tokio::fs::try_exists(&final_path).await.unwrap_or(false) {
            let _ = tokio::fs::remove_file(&final_path).await;
        }
        tokio::fs::rename(&self.part_path, &final_path).await?;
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
}
