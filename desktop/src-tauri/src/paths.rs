//! 服务端路径白名单、outbox 安全删除与文件打开限制。
//!
//! 前端命令只能访问显式授权的文件（文件选择框/拖拽）、`save_dir`、
//! `image_cache`、`outbox`，以及本机传输历史与 Feed 中实际记录过的路径。

use std::path::{Path, PathBuf};

use tauri::{AppHandle, Manager};

use crate::feed;
use crate::history;
use crate::state::{self, AppState};

/// `open_path` 拒绝直接执行的高风险可执行/脚本后缀。
const BLOCKED_OPEN_EXTENSIONS: &[&str] = &[
    "exe", "bat", "cmd", "ps1", "psm1", "vbs", "vbe", "wsf", "wsh", "msi", "msp", "com",
    "scr", "lnk", "url", "reg", "hta", "cpl", "pif", "js", "jse", "jar", "appref-ms",
];

/// 去除 Windows `canonicalize` 返回的 `\\?\` 前缀，同时保留 UNC 路径语义。
pub fn strip_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            if let Some(unc) = rest.strip_prefix(r"UNC\") {
                return PathBuf::from(format!(r"\\{unc}"));
            }
            return PathBuf::from(rest.to_string());
        }
    }
    path
}

/// 把路径规范化为可比较的绝对路径：存在的路径走 `canonicalize`（解析符号链接
/// 与 `..`），不存在的路径通过最近的已存在祖先规范化后再拼接剩余部分。
pub fn normalize_path(path: &Path) -> Option<PathBuf> {
    if path.as_os_str().is_empty() {
        return None;
    }
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return Some(strip_verbatim(canonical));
    }
    if !path.is_absolute() {
        return None;
    }
    let mut ancestor = path.to_path_buf();
    let mut remainder: Vec<std::ffi::OsString> = Vec::new();
    loop {
        let Some(name) = ancestor.file_name().map(|name| name.to_os_string()) else {
            return None;
        };
        remainder.push(name);
        if !ancestor.pop() {
            return None;
        }
        if let Ok(base) = std::fs::canonicalize(&ancestor) {
            let mut result = strip_verbatim(base);
            for part in remainder.iter().rev() {
                result.push(part);
            }
            return Some(result);
        }
    }
}

fn path_key(path: &Path) -> String {
    let text = path.to_string_lossy().replace('/', "\\");
    #[cfg(windows)]
    {
        text.trim_end_matches('\\').to_lowercase()
    }
    #[cfg(not(windows))]
    {
        text
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

fn path_within(path: &Path, base: &Path) -> bool {
    let Some(path) = normalize_path(path) else {
        return false;
    };
    let Some(base) = normalize_path(base) else {
        return false;
    };
    let path_text = path_key(&path);
    let base_text = path_key(&base);
    if base_text.is_empty() {
        return false;
    }
    path_text == base_text || path_text.starts_with(&format!("{base_text}\\"))
}

/// 校验文件名必须是单级普通文件名：拒绝空串、路径分隔符、`..`、冒号与绝对路径。
pub fn validate_plain_file_name(name: &str) -> Result<&str, String> {
    if name.is_empty() || name.len() > 255 {
        return Err("文件名无效".into());
    }
    if name != name.trim() {
        return Err("文件名无效".into());
    }
    if name.contains('/')
        || name.contains('\\')
        || name.contains(':')
        || name.contains('\0')
        || name.contains("..")
        || name == "."
    {
        return Err("文件名无效".into());
    }
    if name.chars().any(|ch| ch.is_control()) {
        return Err("文件名无效".into());
    }
    let mut components = Path::new(name).components();
    match (components.next(), components.next()) {
        (Some(std::path::Component::Normal(part)), None)
            if part == std::ffi::OsStr::new(name) =>
        {
            Ok(name)
        }
        _ => Err("文件名无效".into()),
    }
}

/// 校验 `outbox` 直接子文件并返回其规范化路径；任何目录穿越、符号链接逃逸或
/// 非普通文件都会被拒绝。
pub fn validated_outbox_target(outbox: &Path, name: &str) -> Result<PathBuf, String> {
    validate_plain_file_name(name)?;
    let canonical_dir = std::fs::canonicalize(outbox)
        .map(strip_verbatim)
        .map_err(|_| "临时发送目录不可用".to_string())?;
    let candidate = canonical_dir.join(name);
    let canonical = std::fs::canonicalize(&candidate)
        .map(strip_verbatim)
        .map_err(|_| "临时文件不存在".to_string())?;
    if canonical.parent() != Some(canonical_dir.as_path()) || !canonical.is_file() {
        return Err("拒绝访问 outbox 之外的路径".into());
    }
    Ok(canonical)
}

/// 仅删除 `outbox` 的直接子普通文件。
pub fn remove_outbox_file(outbox: &Path, name: &str) -> Result<(), String> {
    let target = validated_outbox_target(outbox, name)?;
    std::fs::remove_file(&target).map_err(|err| err.to_string())
}

pub fn is_blocked_open_extension(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default();
    BLOCKED_OPEN_EXTENSIONS.contains(&ext.as_str())
}

/// 一次命令调用时构建的允许路径策略快照。
#[derive(Debug, Clone, Default)]
pub struct PathPolicy {
    pub explicit_paths: Vec<PathBuf>,
    pub allowed_dirs: Vec<PathBuf>,
    pub record_paths: Vec<String>,
    pub feed_paths: Vec<String>,
    pub save_dir: Option<PathBuf>,
}

impl PathPolicy {
    pub fn allows(&self, path: &Path) -> bool {
        let Some(normalized) = normalize_path(path) else {
            return false;
        };
        if self
            .explicit_paths
            .iter()
            .any(|allowed| same_path(allowed, &normalized))
        {
            return true;
        }
        if self
            .allowed_dirs
            .iter()
            .any(|dir| path_within(&normalized, dir))
        {
            return true;
        }
        if self
            .record_paths
            .iter()
            .any(|record| record_matches(&normalized, record))
        {
            return true;
        }
        if self
            .feed_paths
            .iter()
            .any(|record| record_matches(&normalized, record))
        {
            return true;
        }
        false
    }

    /// `reveal_path`：允许白名单内且当前存在的路径，返回规范化路径。
    pub fn validate_reveal_path(&self, path: &Path) -> Result<PathBuf, String> {
        if !self.allows(path) {
            return Err("不允许访问该路径".into());
        }
        let normalized = normalize_path(path).ok_or_else(|| "原文件已不存在或被移动".to_string())?;
        if !normalized.exists() {
            return Err("原文件已不存在或被移动".into());
        }
        Ok(normalized)
    }

    /// `open_path`：仅允许打开 `save_dir` 内的普通文件，并拒绝可执行后缀。
    pub fn validate_open_path(&self, path: &Path) -> Result<PathBuf, String> {
        let normalized = normalize_path(path).ok_or_else(|| "原文件已不存在或被移动".to_string())?;
        if !normalized.is_file() {
            return Err("原文件已不存在或被移动".into());
        }
        let save_dir = self
            .save_dir
            .as_ref()
            .ok_or_else(|| "未配置保存目录".to_string())?;
        if !path_within(&normalized, save_dir) || !self.allows(&normalized) {
            return Err("仅允许打开保存目录中的文件".into());
        }
        if is_blocked_open_extension(&normalized) {
            return Err("出于安全考虑，不支持直接打开该类型的文件，请在资源管理器中定位".into());
        }
        Ok(normalized)
    }
}

fn record_matches(normalized: &Path, record: &str) -> bool {
    let trimmed = record.trim();
    if trimmed.is_empty() {
        return false;
    }
    let Some(record_path) = normalize_path(Path::new(trimmed)) else {
        return false;
    };
    same_path(&record_path, normalized)
}

/// 登记文件选择框或拖拽显式授权的路径。
pub fn authorize_path(app: &AppHandle, path: &Path) {
    let Some(normalized) = normalize_path(path) else {
        return;
    };
    let state = app.state::<AppState>();
    state
        .authorized_paths
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(normalized);
}

pub fn authorize_paths<I>(app: &AppHandle, paths: I)
where
    I: IntoIterator<Item = PathBuf>,
{
    for path in paths {
        authorize_path(app, &path);
    }
}

/// 根据当前设置、显式授权、传输历史与 Feed 记录构建路径策略。
pub fn policy_for(app: &AppHandle) -> PathPolicy {
    let state = app.state::<AppState>();
    let settings = state.settings();
    let mut policy = PathPolicy::default();
    if !settings.save_dir.trim().is_empty() {
        let save_dir = PathBuf::from(&settings.save_dir);
        policy.save_dir = Some(save_dir.clone());
        policy.allowed_dirs.push(save_dir);
    }
    policy.allowed_dirs.push(feed::image_cache_dir());
    policy.allowed_dirs.push(state::outbox_dir());
    if let Ok(explicit) = state.authorized_paths.lock() {
        policy.explicit_paths = explicit.iter().cloned().collect();
    }
    history::ensure_loaded(app);
    if let Ok(history) = state.history.lock() {
        for record in history.iter() {
            if let Some(path) = record.path.as_deref() {
                if !path.trim().is_empty() {
                    policy.record_paths.push(path.to_string());
                }
            }
        }
    }
    feed::ensure_loaded(app);
    if let Ok(items) = state.feed.lock() {
        for item in items.iter() {
            for path in [
                item.path.as_deref(),
                item.image_path.as_deref(),
                item.thumb_path.as_deref(),
            ]
            .into_iter()
            .flatten()
            {
                if !path.trim().is_empty() {
                    policy.feed_paths.push(path.to_string());
                }
            }
        }
    }
    policy
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let path = std::env::temp_dir().join(format!(
                "airloom-paths-test-{tag}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn write_file(path: &Path, content: &[u8]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, content).unwrap();
    }

    #[test]
    fn plain_file_names_reject_separators_and_traversal() {
        assert!(validate_plain_file_name("photo.jpg").is_ok());
        assert!(validate_plain_file_name("中文 文件.png").is_ok());
        for bad in [
            "",
            ".",
            "..",
            "../secret.txt",
            "a/b.txt",
            "a\\b.txt",
            "C:\\Windows\\win.ini",
            "/etc/passwd",
            "a..b.txt",
            "file:stream",
            " leading.txt",
        ] {
            assert!(
                validate_plain_file_name(bad).is_err(),
                "expected reject: {bad:?}"
            );
        }
    }

    #[test]
    fn outbox_removal_only_touches_direct_files() {
        let root = TempDir::new("outbox");
        let outbox = root.path.join("outbox");
        let victim = root.path.join("victim.txt");
        write_file(&outbox.join("ok.txt"), b"staged");
        write_file(&outbox.join("sub").join("nested.txt"), b"nested");
        write_file(&victim, b"keep");
        assert!(remove_outbox_file(&outbox, "ok.txt").is_ok());
        assert!(!outbox.join("ok.txt").exists());
        assert!(remove_outbox_file(&outbox, "..\\victim.txt").is_err());
        assert!(victim.exists());
        assert!(remove_outbox_file(&outbox, "sub\\nested.txt").is_err());
        assert!(outbox.join("sub").join("nested.txt").exists());
        assert!(remove_outbox_file(&outbox, victim.to_string_lossy().as_ref()).is_err());
        assert!(victim.exists());
        // 多级文件名即使拼出 outbox 内部的嵌套路径也必须被拒绝。
        assert!(remove_outbox_file(&outbox, "sub/nested.txt").is_err());
    }

    #[test]
    fn policy_allows_explicit_save_dir_history_and_rejects_outside() {
        let root = TempDir::new("policy");
        let save_dir = root.path.join("save");
        let image_cache = root.path.join("image_cache");
        let outbox = root.path.join("outbox");
        let old_save = root.path.join("old_save");
        let explicit_dir = root.path.join("explicit");
        let outside = root.path.join("outside");

        let received = save_dir.join("received.txt");
        write_file(&received, b"hello");
        write_file(&save_dir.join("run.exe"), b"MZ");
        write_file(&image_cache.join("cached.png"), b"png");
        write_file(&outbox.join("staged.bin"), b"bin");
        let old_received = old_save.join("old.txt");
        write_file(&old_received, b"old");
        let explicit_file = explicit_dir.join("picked.txt");
        write_file(&explicit_file, b"picked");
        let secret = outside.join("secret.txt");
        write_file(&secret, b"secret");

        let policy = PathPolicy {
            explicit_paths: vec![normalize_path(&explicit_file).unwrap()],
            allowed_dirs: vec![save_dir.clone(), image_cache.clone(), outbox.clone()],
            record_paths: vec![old_received.to_string_lossy().to_string()],
            feed_paths: vec![],
            save_dir: Some(save_dir.clone()),
        };

        assert!(policy.allows(&received));
        assert!(policy.allows(&image_cache.join("cached.png")));
        assert!(policy.allows(&outbox.join("staged.bin")));
        assert!(policy.allows(&explicit_file));
        assert!(policy.allows(&old_received), "history records stay readable");
        assert!(!policy.allows(&secret));
        assert!(!policy.allows(&save_dir.join("..").join("outside").join("secret.txt")));
        assert!(!policy.allows(Path::new("relative.txt")));

        assert!(policy.validate_reveal_path(&received).is_ok());
        assert!(policy.validate_reveal_path(&secret).is_err());
        assert!(policy.validate_reveal_path(&save_dir.join("missing.txt")).is_err());

        assert!(policy.validate_open_path(&received).is_ok());
        assert!(policy.validate_open_path(&save_dir.join("run.exe")).is_err());
        assert!(policy.validate_open_path(&old_received).is_err());
        assert!(policy.validate_open_path(&secret).is_err());
        assert!(is_blocked_open_extension(Path::new("payload.PS1")));
        assert!(is_blocked_open_extension(Path::new("shortcut.lnk")));
        assert!(is_blocked_open_extension(Path::new("setup.msi")));
        assert!(!is_blocked_open_extension(Path::new("photo.png")));
    }
}
