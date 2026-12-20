//! 手机通知镜像到 Windows 系统 Toast（AUMID 注册 + 应用图标 + 手机 App 图标）。

use std::fs::OpenOptions;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Once;

use airloom_core::NotificationMsg;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use sha2::{Digest, Sha256};
use tauri::AppHandle;
use windows::core::HSTRING;
use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};
use winreg::RegKey;

/// 全新的规范 AUMID。旧 `app.airloom.desktop` 与首版 `AirLoom.Desktop.Toast`
/// 的 Toast 图标都可能被 Windows 通知数据库缓存，升级版本号以刷新左上角图标。
pub const APP_ID: &str = "AirLoom.Desktop.Toast.v2";
const APP_DISPLAY_NAME: &str = "轻络";
const TOAST_APP_ICON_FILE: &str = "toast_app_icon_v2.png";
static PROCESS_AUMID_INIT: Once = Once::new();
static AUMID_INIT: Once = Once::new();
static ICON_TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(1);

const APP_ICON_PNG: &[u8] = include_bytes!("../icons/icon.png");
/// 系统 Toast 左上角应用小图标：透明背景 + 轻络紫粉主色图形，128×128。
const TOAST_APP_ICON_SIZE: u32 = 128;
/// 主色图形在透明画布中占据的最大边长，四周保留透明边距。
const TOAST_APP_ICON_GLYPH_SIZE: u32 = 104;
/// 手机 App 图标只用于系统通知小图，限制原始位图体积与尺寸，避免超大 payload。
const MAX_TOAST_ICON_BYTES: usize = 512 * 1024;
const MAX_TOAST_ICON_DIMENSION: u32 = 1024;
/// 手机 App 图标合成参数：96×96 透明画布内居中放置 68×68 圆角图标，
/// 外圈留 14px 透明边距，以压低 Win11 原生 appLogoOverride 的视觉占比。
const TOAST_ICON_CANVAS: u32 = 96;
const TOAST_ICON_ART_SIZE: u32 = 68;
const TOAST_ICON_MARGIN: u32 = (TOAST_ICON_CANVAS - TOAST_ICON_ART_SIZE) / 2;
const TOAST_ICON_CORNER_RADIUS: f64 = 15.0;
/// 缓存文件名前缀升级，避免命中旧版未留白、未裁圆的缓存图标。
const TOAST_ICON_CACHE_PREFIX: &str = "v2_";

fn log_info(message: &str) {
    airloom_core::logging::log(
        airloom_core::LogLevel::Info,
        "notify",
        message.to_string(),
    );
}

fn log_warn(message: &str) {
    airloom_core::logging::log(
        airloom_core::LogLevel::Warn,
        "notify",
        message.to_string(),
    );
}

fn local_data_root() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(std::env::temp_dir);
    base.join("AirLoom")
}

fn app_icon_path() -> PathBuf {
    local_data_root().join("assets").join(TOAST_APP_ICON_FILE)
}

fn toast_icons_dir() -> PathBuf {
    local_data_root().join("cache").join("notif_icons")
}

fn is_valid_png(bytes: &[u8]) -> bool {
    !bytes.is_empty()
        && image::guess_format(bytes).ok() == Some(image::ImageFormat::Png)
}

fn is_valid_png_file(path: &Path) -> bool {
    std::fs::read(path)
        .map(|bytes| is_valid_png(&bytes))
        .unwrap_or(false)
}

/// 判断源图标中的浅色底板像素（近白/浅灰紫及圆角外缘抗锯齿），用于抠出透明背景。
fn is_light_background_pixel(pixel: &image::Rgba<u8>) -> bool {
    let [r, g, b, a] = pixel.0;
    if a < 200 {
        return true;
    }
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    min >= 224 && max - min <= 32
}

/// 从内置浅色圆角底图标中提取紫粉主色飘带，居中输出到透明背景画布。
fn render_toast_app_icon() -> Option<image::RgbaImage> {
    let source = image::load_from_memory_with_format(APP_ICON_PNG, image::ImageFormat::Png)
        .ok()?
        .to_rgba8();
    let (width, height) = source.dimensions();
    let mut pixels = source;
    let mut visited = vec![false; (width * height) as usize];
    let mut stack: Vec<(u32, u32)> = Vec::new();
    for x in 0..width {
        stack.push((x, 0));
        stack.push((x, height - 1));
    }
    for y in 0..height {
        stack.push((0, y));
        stack.push((width - 1, y));
    }
    while let Some((x, y)) = stack.pop() {
        let index = (y * width + x) as usize;
        if visited[index] {
            continue;
        }
        if !is_light_background_pixel(pixels.get_pixel(x, y)) {
            continue;
        }
        visited[index] = true;
        pixels.get_pixel_mut(x, y).0[3] = 0;
        if x > 0 {
            stack.push((x - 1, y));
        }
        if x + 1 < width {
            stack.push((x + 1, y));
        }
        if y > 0 {
            stack.push((x, y - 1));
        }
        if y + 1 < height {
            stack.push((x, y + 1));
        }
    }
    let mut min_x = width;
    let mut min_y = height;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut found = false;
    for (x, y, pixel) in pixels.enumerate_pixels() {
        if pixel.0[3] > 8 {
            found = true;
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    if !found || max_x < min_x || max_y < min_y {
        return None;
    }
    let crop_width = max_x - min_x + 1;
    let crop_height = max_y - min_y + 1;
    let cropped =
        image::imageops::crop_imm(&pixels, min_x, min_y, crop_width, crop_height).to_image();
    let scale = TOAST_APP_ICON_GLYPH_SIZE as f64 / crop_width.max(crop_height) as f64;
    let target_width = ((crop_width as f64 * scale).round() as u32).max(1);
    let target_height = ((crop_height as f64 * scale).round() as u32).max(1);
    let resized = image::imageops::resize(
        &cropped,
        target_width,
        target_height,
        image::imageops::FilterType::Lanczos3,
    );
    let mut canvas = image::RgbaImage::from_pixel(
        TOAST_APP_ICON_SIZE,
        TOAST_APP_ICON_SIZE,
        image::Rgba([0, 0, 0, 0]),
    );
    let offset_x = (TOAST_APP_ICON_SIZE - target_width) / 2;
    let offset_y = (TOAST_APP_ICON_SIZE - target_height) / 2;
    image::imageops::overlay(&mut canvas, &resized, offset_x as i64, offset_y as i64);
    Some(canvas)
}

/// 生成 128×128 透明底主色图标 PNG；不会出现深色/黑色背景块。
fn toast_app_icon_png_bytes() -> Option<Vec<u8>> {
    let canvas = render_toast_app_icon()?;
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(canvas)
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    is_valid_png(&png).then_some(png)
}

/// `IconUri` 必须是纯 Windows 绝对路径（如 `C:\Users\...\app_icon.png`），不能带 `file:///`。
fn icon_uri_for_path(path: &Path) -> Option<String> {
    if !path.is_absolute() {
        return None;
    }
    let uri = path.to_string_lossy().replace('/', "\\");
    (!uri.is_empty() && !uri.to_ascii_lowercase().starts_with("file:")).then_some(uri)
}

/// 写入临时文件，显式 flush + sync_all 并关闭句柄，供后续原子替换。
fn write_temp_synced(dir: &Path, file_name: &str, bytes: &[u8]) -> Option<PathBuf> {
    let seq = ICON_TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temp = dir.join(format!(
        ".{file_name}.{}.{seq}.tmp",
        std::process::id()
    ));
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.flush()?;
            file.sync_all()?;
            Ok(())
        });
    match written {
        Ok(()) => Some(temp),
        Err(_) => {
            let _ = std::fs::remove_file(&temp);
            None
        }
    }
}

fn replace_file_with_synced_bytes(path: &Path, bytes: &[u8]) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return false;
    }
    let Some(file_name) = path.file_name().map(|name| name.to_string_lossy().to_string()) else {
        return false;
    };
    let Some(temp) = write_temp_synced(parent, &file_name, bytes) else {
        return false;
    };
    if std::fs::rename(&temp, path).is_err() {
        // Windows 的 rename 不能覆盖已存在文件：先删旧文件再替换。
        let _ = std::fs::remove_file(path);
        if std::fs::rename(&temp, path).is_err() {
            let _ = std::fs::remove_file(&temp);
            return std::fs::read(path)
                .map(|existing| existing == bytes)
                .unwrap_or(false);
        }
    }
    true
}

fn write_icon_if_needed(path: &Path, bytes: &[u8]) -> bool {
    if std::fs::read(path)
        .map(|existing| existing == bytes)
        .unwrap_or(false)
    {
        return true;
    }
    replace_file_with_synced_bytes(path, bytes)
}

/// 在进程启动早期设置显式 AUMID，与注册表及 ToastNotifier 使用的 AUMID 保持一致。
pub fn init_process_aumid() {
    PROCESS_AUMID_INIT.call_once(|| {
        let app_id = HSTRING::from(APP_ID);
        match unsafe { SetCurrentProcessExplicitAppUserModelID(&app_id) } {
            Ok(()) => log_info(&format!("process AUMID set: {APP_ID}")),
            Err(err) => log_warn(&format!(
                "SetCurrentProcessExplicitAppUserModelID failed for {APP_ID}: {err}"
            )),
        }
    });
}

/// 在 HKCU 注册 AppUserModelId 并写入透明底主色图标绝对路径；
/// 未注册 IconUri 时 Windows 侧边栏与绿色版通知只显示空白默认图标。
pub fn register_aumid() {
    init_process_aumid();
    AUMID_INIT.call_once(|| {
        let icon_path = app_icon_path();
        let icon_bytes = toast_app_icon_png_bytes();
        let icon_ok = match icon_bytes.as_deref() {
            Some(bytes) => {
                write_icon_if_needed(&icon_path, bytes) && is_valid_png_file(&icon_path)
            }
            None => false,
        };
        if !icon_ok {
            log_warn("release generated toast app icon failed");
        }
        let icon_uri = icon_uri_for_path(&icon_path);
        let path = format!(r"Software\Classes\AppUserModelId\{APP_ID}");
        match RegKey::predef(HKEY_CURRENT_USER).create_subkey_with_flags(&path, KEY_SET_VALUE) {
            Ok((key, _)) => {
                if let Err(err) = key.set_value("DisplayName", &APP_DISPLAY_NAME) {
                    log_warn(&format!("set AUMID DisplayName failed: {err}"));
                }
                if let Some(uri) = icon_uri.as_deref() {
                    if let Err(err) = key.set_value("IconUri", &uri) {
                        log_warn(&format!("set AUMID IconUri failed: {err}"));
                    }
                }
                // 旧版本写入的 "0" 会被系统解析为黑色底板，删除以保持透明浅色背景。
                if let Err(err) = key.delete_value("IconBackgroundColor") {
                    if err.kind() != std::io::ErrorKind::NotFound {
                        log_warn(&format!("remove AUMID IconBackgroundColor failed: {err}"));
                    }
                }
            }
            Err(err) => log_warn(&format!("create AUMID registry key failed: {err}")),
        }
        log_info(&format!(
            "AUMID registered: app_id={APP_ID} display_name={APP_DISPLAY_NAME} icon_uri={} icon_exists={} icon_bytes={}",
            icon_uri.as_deref().unwrap_or("<none>"),
            icon_path.is_file(),
            std::fs::metadata(&icon_path).map(|meta| meta.len()).unwrap_or(0),
        ));
    });
}

/// 兼容裸 Base64（核心 FFI / 手机端实际发送格式）与 `data:image/(png|jpeg|webp);base64,`
/// 两种手机 App 图标载荷，严格校验后统一转码为 PNG 字节。
fn decode_toast_icon_payload(encoded: &str) -> Option<Vec<u8>> {
    let trimmed = encoded.trim();
    if trimmed.is_empty() {
        return None;
    }
    let is_data_url = trimmed
        .as_bytes()
        .get(..5)
        .map(|prefix| prefix.eq_ignore_ascii_case(b"data:"))
        .unwrap_or(false);
    let (payload, expected) = if is_data_url {
        let rest = trimmed.get(5..)?;
        let (header, payload) = rest.split_once(',')?;
        let header_lower = header.trim().to_ascii_lowercase();
        let mime = header_lower.strip_suffix(";base64")?;
        let expected = match mime {
            "image/png" => image::ImageFormat::Png,
            "image/jpeg" => image::ImageFormat::Jpeg,
            "image/webp" => image::ImageFormat::WebP,
            _ => return None,
        };
        (payload.trim(), Some(expected))
    } else {
        (trimmed, None)
    };
    let compact: String = payload
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace())
        .collect();
    if compact.is_empty() {
        return None;
    }
    let max_encoded = MAX_TOAST_ICON_BYTES.div_ceil(3) * 4 + 16;
    if compact.len() > max_encoded {
        return None;
    }
    let bytes = STANDARD.decode(compact.as_bytes()).ok()?;
    if bytes.is_empty() || bytes.len() > MAX_TOAST_ICON_BYTES {
        return None;
    }
    let detected = match image::guess_format(&bytes).ok()? {
        format @ (image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::WebP) => {
            format
        }
        _ => return None,
    };
    if let Some(expected) = expected {
        if detected != expected {
            return None;
        }
    }
    let reader = image::ImageReader::new(Cursor::new(bytes.as_slice()))
        .with_guessed_format()
        .ok()?;
    let (width, height) = reader.into_dimensions().ok()?;
    if width == 0
        || height == 0
        || width > MAX_TOAST_ICON_DIMENSION
        || height > MAX_TOAST_ICON_DIMENSION
    {
        return None;
    }
    let decoded = image::load_from_memory_with_format(&bytes, detected).ok()?;
    let composed = compose_toast_app_icon(&decoded)?;
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(composed)
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    if png.is_empty() {
        return None;
    }
    Some(png)
}

/// 以 4×4 超采样计算圆角矩形在单像素内的抗锯齿覆盖率。
fn rounded_rect_coverage(px: f64, py: f64, size: f64, radius: f64) -> f64 {
    const SUBSAMPLES: u32 = 4;
    let half = size / 2.0;
    let inner = (half - radius).max(0.0);
    let mut hits = 0u32;
    for sy in 0..SUBSAMPLES {
        for sx in 0..SUBSAMPLES {
            let x = px + (sx as f64 + 0.5) / SUBSAMPLES as f64;
            let y = py + (sy as f64 + 0.5) / SUBSAMPLES as f64;
            let qx = (x - half).abs() - inner;
            let qy = (y - half).abs() - inner;
            let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
            let signed = outside + qx.max(qy).min(0.0) - radius;
            if signed <= 0.0 {
                hits += 1;
            }
        }
    }
    hits as f64 / (SUBSAMPLES * SUBSAMPLES) as f64
}

/// 将手机 App 图标等比缩放至 68×68，套用半径 15px 的抗锯齿圆角矩形遮罩，
/// 居中合成到 96×96 全透明画布（外圈留 14px 透明边距）。
fn compose_toast_app_icon(decoded: &image::DynamicImage) -> Option<image::RgbaImage> {
    let art_size = TOAST_ICON_ART_SIZE;
    let fitted = decoded
        .resize(art_size, art_size, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    let mut art = image::RgbaImage::from_pixel(art_size, art_size, image::Rgba([0, 0, 0, 0]));
    let offset_x = (art_size - fitted.width()) / 2;
    let offset_y = (art_size - fitted.height()) / 2;
    image::imageops::overlay(&mut art, &fitted, offset_x as i64, offset_y as i64);
    let mut canvas = image::RgbaImage::from_pixel(
        TOAST_ICON_CANVAS,
        TOAST_ICON_CANVAS,
        image::Rgba([0, 0, 0, 0]),
    );
    for y in 0..art_size {
        for x in 0..art_size {
            let coverage = rounded_rect_coverage(
                x as f64,
                y as f64,
                art_size as f64,
                TOAST_ICON_CORNER_RADIUS,
            );
            if coverage <= 0.0 {
                continue;
            }
            let pixel = *art.get_pixel(x, y);
            let alpha = (pixel[3] as f64 * coverage).round().clamp(0.0, 255.0) as u8;
            canvas.put_pixel(
                x + TOAST_ICON_MARGIN,
                y + TOAST_ICON_MARGIN,
                image::Rgba([pixel[0], pixel[1], pixel[2], alpha]),
            );
        }
    }
    Some(canvas)
}

fn icon_cache_file_name(png: &[u8]) -> String {
    let digest = Sha256::digest(png);
    format!("{TOAST_ICON_CACHE_PREFIX}{}.png", hex::encode(&digest[..8]))
}

fn resolve_toast_icon_in(cache_dir: &Path, encoded: Option<&str>) -> Option<PathBuf> {
    let png = decode_toast_icon_payload(encoded?)?;
    let path = cache_dir.join(icon_cache_file_name(&png));
    if path
        .metadata()
        .map(|meta| meta.is_file() && meta.len() > 0)
        .unwrap_or(false)
    {
        return Some(path);
    }
    if std::fs::create_dir_all(cache_dir).is_err() {
        return None;
    }
    let file_name = path.file_name()?.to_string_lossy().to_string();
    let temp = write_temp_synced(cache_dir, &file_name, &png)?;
    if std::fs::rename(&temp, &path).is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    path.metadata()
        .map(|meta| meta.is_file() && meta.len() > 0)
        .unwrap_or(false)
        .then_some(path)
}

fn resolve_toast_icon_file(encoded: Option<&str>) -> Option<PathBuf> {
    resolve_toast_icon_in(&toast_icons_dir(), encoded)
}

fn xml_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

fn encode_file_uri_path(path: &str) -> String {
    let mut encoded = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b':' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char);
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

fn file_uri_for_path(path: &Path) -> String {
    let normalized = path.to_string_lossy().replace('\\', "/");
    let encoded = encode_file_uri_path(&normalized);
    if encoded.starts_with("//") {
        format!("file:{encoded}")
    } else if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}

/// 第 1 行主标题放通知标题/发件人（为空时回退 App 名称），第 2 行正文（最多 3 行），
/// 底部 attribution 以系统浅灰小字标注 App 来源；标题已回退为 App 名称时不重复标注。
fn build_toast_xml(app_name: &str, raw_title: &str, body: &str, icon_path: Option<&Path>) -> String {
    let app_name = app_name.trim();
    let title = raw_title.trim();
    let title_fell_back = title.is_empty();
    let effective_title = if title_fell_back { app_name } else { title };
    let body = body.trim();
    let mut xml = String::from(
        r#"<toast duration="short"><visual><binding template="ToastGeneric">"#,
    );
    if let Some(path) = icon_path {
        let uri = file_uri_for_path(path);
        xml.push_str(&format!(
            r#"<image placement="appLogoOverride" src="{}"/>"#,
            xml_escape(&uri)
        ));
    }
    xml.push_str(&format!(
        r#"<text id="1">{}</text>"#,
        xml_escape(effective_title)
    ));
    if !body.is_empty() {
        xml.push_str(&format!(
            r#"<text id="2" hint-maxLines="3">{}</text>"#,
            xml_escape(body)
        ));
    }
    if !title_fell_back && !app_name.is_empty() && app_name != effective_title {
        xml.push_str(&format!(
            r#"<text placement="attribution">{}</text>"#,
            xml_escape(app_name)
        ));
    }
    xml.push_str("</binding></visual></toast>");
    xml
}

fn show_toast_xml(xml: &str) -> Result<(), String> {
    let document = XmlDocument::new().map_err(|err| err.to_string())?;
    document
        .LoadXml(&HSTRING::from(xml))
        .map_err(|err| err.to_string())?;
    let toast =
        ToastNotification::CreateToastNotification(&document).map_err(|err| err.to_string())?;
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))
        .map_err(|err| err.to_string())?;
    notifier.Show(&toast).map_err(|err| err.to_string())
}

pub fn show(_app: &AppHandle, notification: &NotificationMsg) {
    register_aumid();
    let app_name = notification
        .app_name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| {
            let package = notification.package.trim();
            if package.is_empty() {
                "手机通知"
            } else {
                package
            }
        });
    let title = notification.title.trim();
    let body = notification.body.trim();
    let raw_icon = notification
        .icon_png
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let icon_file = resolve_toast_icon_file(raw_icon);
    if raw_icon.is_some() && icon_file.is_none() {
        log_warn(&format!(
            "toast icon payload rejected: package={} payload_len={}",
            notification.package,
            notification.icon_png.as_deref().map(str::len).unwrap_or(0),
        ));
    }
    let xml = build_toast_xml(app_name, title, body, icon_file.as_deref());
    let app_icon_uri = icon_uri_for_path(&app_icon_path()).unwrap_or_default();
    log_info(&format!(
        "toast diagnostics: aumid={APP_ID} icon_uri={app_icon_uri} icon_uri_exists={} icon_data_url_present={} icon_data_url_len={} cached_icon_path={} cached_icon_exists={} xml={xml}",
        app_icon_path().is_file(),
        raw_icon.is_some(),
        notification.icon_png.as_deref().map(str::len).unwrap_or(0),
        icon_file
            .as_deref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "<none>".into()),
        icon_file.as_deref().map(Path::is_file).unwrap_or(false),
    ));
    match show_toast_xml(&xml) {
        Ok(()) => log_info(&format!("toast Show ok: aumid={APP_ID}")),
        Err(err) => log_warn(&format!("toast Show failed: aumid={APP_ID} err={err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_dir(label: &str) -> PathBuf {
        let seq = ICON_TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "airloom-notify-test-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_image(width: u32, height: u32) -> image::RgbaImage {
        image::RgbaImage::from_pixel(width, height, image::Rgba([120, 80, 240, 255]))
    }

    fn sample_image_bytes(format: image::ImageFormat) -> Vec<u8> {
        let img = sample_image(4, 4);
        let mut bytes = Vec::new();
        if format == image::ImageFormat::Jpeg {
            image::DynamicImage::ImageRgba8(img)
                .to_rgb8()
                .write_to(&mut Cursor::new(&mut bytes), format)
                .unwrap();
        } else {
            img.write_to(&mut Cursor::new(&mut bytes), format).unwrap();
        }
        bytes
    }

    fn png_data_url() -> String {
        format!(
            "data:image/png;base64,{}",
            STANDARD.encode(sample_image_bytes(image::ImageFormat::Png))
        )
    }

    #[test]
    fn aumid_is_fresh_and_conforms_to_windows_rules() {
        assert_eq!(APP_ID, "AirLoom.Desktop.Toast.v2");
        assert_ne!(APP_ID, "AirLoom.Desktop.Toast");
        assert_ne!(APP_ID, "app.airloom.desktop");
        assert!(APP_ID.len() <= 129);
        assert!(APP_ID.contains('.'));
        assert!(!APP_ID.starts_with('.') && !APP_ID.ends_with('.'));
        assert!(!APP_ID.contains(".."));
        assert!(!APP_ID.chars().any(char::is_whitespace));
        assert!(APP_ID.chars().all(|ch| {
            ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_')
        }));
    }

    #[test]
    fn accepts_bare_base64_and_data_url_icons_and_rejects_other_payloads() {
        let raw_png = sample_image_bytes(image::ImageFormat::Png);
        let png = decode_toast_icon_payload(&png_data_url()).expect("data url png accepted");
        assert_eq!(image::guess_format(&png).unwrap(), image::ImageFormat::Png);
        let bare = decode_toast_icon_payload(&STANDARD.encode(&raw_png)).expect("bare base64 accepted");
        assert_eq!(image::guess_format(&bare).unwrap(), image::ImageFormat::Png);

        // 核心 FFI 实际发送的是裸 Base64；也容忍换行空白。
        let wrapped = format!("{}\r\n{}", &STANDARD.encode(&raw_png)[..16], &STANDARD.encode(&raw_png)[16..]);
        assert!(decode_toast_icon_payload(&wrapped).is_some());

        let jpeg = sample_image_bytes(image::ImageFormat::Jpeg);
        let jpeg_url = format!("data:image/jpeg;base64,{}", STANDARD.encode(&jpeg));
        let converted = decode_toast_icon_payload(&jpeg_url).expect("jpeg accepted");
        assert_eq!(
            image::guess_format(&converted).unwrap(),
            image::ImageFormat::Png
        );
        assert!(decode_toast_icon_payload(&STANDARD.encode(&jpeg)).is_some());

        let raw_webp = sample_image_bytes(image::ImageFormat::WebP);
        assert!(decode_toast_icon_payload(&STANDARD.encode(&raw_webp)).is_some());

        let b64 = STANDARD.encode(&raw_png);
        assert!(decode_toast_icon_payload("").is_none());
        assert!(decode_toast_icon_payload("not-base64!!").is_none());
        assert!(decode_toast_icon_payload(&STANDARD.encode(b"plain text")).is_none());
        assert!(decode_toast_icon_payload(&format!("data:image/svg+xml;base64,{b64}")).is_none());
        assert!(decode_toast_icon_payload(&format!("data:image/gif;base64,{b64}")).is_none());
        assert!(decode_toast_icon_payload(&format!("data:image/png,{b64}")).is_none());
        assert!(
            decode_toast_icon_payload(&format!("data:image/png;base64,{}", STANDARD.encode(&jpeg)))
                .is_none(),
            "mime must match magic bytes"
        );

        // 超过 512 KiB 的图标 payload 直接拒绝，且不会分配完整解码缓冲。
        let huge = format!(
            "data:image/png;base64,{}",
            "A".repeat(MAX_TOAST_ICON_BYTES.div_ceil(3) * 4 + 64)
        );
        assert!(decode_toast_icon_payload(&huge).is_none());
    }

    #[test]
    fn cache_file_names_are_versioned_content_hash_pngs() {
        let png = sample_image_bytes(image::ImageFormat::Png);
        let name = icon_cache_file_name(&png);
        assert!(name.ends_with(".png"));
        assert!(name.starts_with(TOAST_ICON_CACHE_PREFIX));
        let hash = name
            .strip_prefix(TOAST_ICON_CACHE_PREFIX)
            .and_then(|rest| rest.strip_suffix(".png"))
            .unwrap();
        assert_eq!(hash.len(), 16);
        assert!(hash.chars().all(|c| c.is_ascii_hexdigit()));
        let digest = Sha256::digest(&png);
        assert_eq!(hash, hex::encode(&digest[..8]));

        let mut other_img = image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]));
        other_img.put_pixel(0, 0, image::Rgba([9, 9, 9, 255]));
        let mut other_bytes = Vec::new();
        other_img
            .write_to(&mut Cursor::new(&mut other_bytes), image::ImageFormat::Png)
            .unwrap();
        assert_ne!(icon_cache_file_name(&png), icon_cache_file_name(&other_bytes));
    }

    #[test]
    fn caches_bare_base64_icon_to_disk_readable_png() {
        let dir = unique_temp_dir("cache");
        let raw_png = sample_image_bytes(image::ImageFormat::Png);
        let bare = STANDARD.encode(&raw_png);
        let first = resolve_toast_icon_in(&dir, Some(&bare)).expect("cached");
        assert!(first.is_file());
        assert_eq!(first.parent(), Some(dir.as_path()));
        let composed = decode_toast_icon_payload(&bare).expect("composed png");
        let expected_name = icon_cache_file_name(&composed);
        assert_eq!(
            first.file_name().and_then(|name| name.to_str()),
            Some(expected_name.as_str())
        );
        let bytes = std::fs::read(&first).unwrap();
        assert_eq!(bytes, composed);
        assert_eq!(image::guess_format(&bytes).unwrap(), image::ImageFormat::Png);
        assert!(is_valid_png(&bytes));

        let marker = std::fs::metadata(&first).unwrap().modified().unwrap();
        let second = resolve_toast_icon_in(&dir, Some(&png_data_url())).expect("reused");
        assert_eq!(first, second);
        assert_eq!(std::fs::metadata(&second).unwrap().modified().unwrap(), marker);
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp files must be renamed/removed");

        assert!(resolve_toast_icon_in(&dir, None).is_none());
        assert!(resolve_toast_icon_in(&dir, Some("bad")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn composed_toast_icon_is_96_square_with_transparent_corners_and_valid_center() {
        let png = decode_toast_icon_payload(&png_data_url()).expect("composed icon");
        let img = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(img.dimensions(), (TOAST_ICON_CANVAS, TOAST_ICON_CANVAS));
        assert_eq!(TOAST_ICON_CANVAS, 96);
        assert_eq!(TOAST_ICON_ART_SIZE, 68);
        assert_eq!(TOAST_ICON_MARGIN, 14);

        // 96×96 画布四角必须完全透明。
        for (x, y) in [(0, 0), (95, 0), (0, 95), (95, 95)] {
            assert_eq!(
                img.get_pixel(x, y)[3],
                0,
                "canvas corner ({x},{y}) must be fully transparent"
            );
        }
        // 68×68 图标外圈 14px 透明边距。
        for (x, y) in [(13, 48), (82, 48), (48, 13), (48, 82)] {
            assert_eq!(img.get_pixel(x, y)[3], 0, "margin pixel ({x},{y})");
        }
        // 圆角矩形四角被平滑裁掉。
        for (x, y) in [(14, 14), (14 + 67, 14), (14, 14 + 67), (14 + 67, 14 + 67)] {
            assert_eq!(
                img.get_pixel(x, y)[3],
                0,
                "rounded art corner ({x},{y}) must be cut"
            );
        }
        // 中心区域保留有效且不透明的图标像素。
        let center = img.get_pixel(48, 48);
        assert_eq!(center[3], 255);
        assert!(center[0].abs_diff(120) <= 2);
        assert!(center[1].abs_diff(80) <= 2);
        assert!(center[2].abs_diff(240) <= 2);
        let opaque = img.pixels().filter(|pixel| pixel[3] > 200).count();
        assert!(opaque > 3000, "expected a filled 68x68 art region, got {opaque}");
        assert!(
            img.pixels().any(|pixel| pixel[3] > 0 && pixel[3] < 255),
            "rounded corners must use anti-aliased alpha"
        );

        // JPEG 同样会经过圆角与透明留白合成。
        let jpeg = sample_image_bytes(image::ImageFormat::Jpeg);
        let jpeg_url = format!("data:image/jpeg;base64,{}", STANDARD.encode(&jpeg));
        let from_jpeg = decode_toast_icon_payload(&jpeg_url).expect("jpeg composed");
        let jpeg_img = image::load_from_memory(&from_jpeg).unwrap().to_rgba8();
        assert_eq!(jpeg_img.dimensions(), (96, 96));
        assert_eq!(jpeg_img.get_pixel(0, 0)[3], 0);
        assert!(jpeg_img.get_pixel(48, 48)[3] > 200);
    }

    #[test]
    fn toast_xml_uses_title_body_attribution_hierarchy_without_circle_crop() {
        let icon = Path::new(r"C:\Users\轻络 User\AppData\Local\AirLoom\cache\notif_icons\v2_weibo.png");
        let xml = build_toast_xml(
            "微博 & <手机>",
            "标题 \"A\"",
            "正文 > 内容",
            Some(icon),
        );
        assert!(xml.starts_with(r#"<toast duration="short"><visual><binding template="ToastGeneric">"#));
        assert!(!xml.contains("hint-crop"));
        assert!(!xml.contains("circle"));
        assert!(xml.contains(
            r#"<image placement="appLogoOverride" src="file:///C:/Users/%E8%BD%BB%E7%BB%9C%20User/AppData/Local/AirLoom/cache/notif_icons/v2_weibo.png"/>"#
        ));
        let src = xml
            .split(r#"src=""#)
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .expect("src attribute");
        assert!(src.starts_with("file:///"));
        assert!(!src.contains('\\'), "toast URI must use forward slashes");
        assert!(src.ends_with(".png"));

        let title_pos = xml
            .find(r#"<text id="1">标题 &quot;A&quot;</text>"#)
            .expect("bold title line");
        let body_pos = xml
            .find(r#"<text id="2" hint-maxLines="3">正文 &gt; 内容</text>"#)
            .expect("body line with max lines");
        let attribution_pos = xml
            .find(r#"<text placement="attribution">微博 &amp; &lt;手机&gt;</text>"#)
            .expect("attribution line");
        assert!(title_pos < body_pos && body_pos < attribution_pos);
        assert!(!xml.contains("新通知"));
        assert!(xml.ends_with("</binding></visual></toast>"));

        // 标题为空时回退为 App 名称，且不再重复显示来源标注。
        let fallback = build_toast_xml("短信", "   ", "验证码 1234", None);
        assert!(!fallback.contains("appLogoOverride"));
        assert!(fallback.contains(r#"<text id="1">短信</text>"#));
        assert!(fallback.contains(r#"<text id="2" hint-maxLines="3">验证码 1234</text>"#));
        assert!(!fallback.contains(r#"placement="attribution""#));
        assert!(fallback.ends_with("</binding></visual></toast>"));

        // 正文为空时不输出空的第二行。
        let no_body = build_toast_xml("短信", "中国移动", "", None);
        assert!(no_body.contains(r#"<text id="1">中国移动</text>"#));
        assert!(!no_body.contains(r#"<text id="2""#));
        assert!(no_body.contains(r#"<text placement="attribution">短信</text>"#));
    }

    #[test]
    fn toast_app_icon_is_transparent_light_art_and_released_to_v2_uri() {
        assert_eq!(image::guess_format(APP_ICON_PNG).unwrap(), image::ImageFormat::Png);
        let png = toast_app_icon_png_bytes().expect("generated toast app icon");
        assert!(is_valid_png(&png));
        let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(
            decoded.dimensions(),
            (TOAST_APP_ICON_SIZE, TOAST_APP_ICON_SIZE)
        );
        assert_eq!(TOAST_APP_ICON_SIZE, 128);

        // 四角与整圈边缘必须透明，确保不会出现黑底/深色方块。
        for (x, y) in [(0, 0), (127, 0), (0, 127), (127, 127)] {
            assert_eq!(decoded.get_pixel(x, y)[3], 0);
        }
        for i in 0..TOAST_APP_ICON_SIZE {
            assert_eq!(decoded.get_pixel(i, 0)[3], 0);
            assert_eq!(decoded.get_pixel(i, TOAST_APP_ICON_SIZE - 1)[3], 0);
            assert_eq!(decoded.get_pixel(0, i)[3], 0);
            assert_eq!(decoded.get_pixel(TOAST_APP_ICON_SIZE - 1, i)[3], 0);
        }
        let opaque = decoded.pixels().filter(|pixel| pixel[3] > 200).count();
        assert!(opaque > 1000, "brand glyph should be visible, got {opaque}");
        let colorful = decoded
            .pixels()
            .filter(|pixel| {
                pixel[3] > 200 && {
                    let [r, g, b, _] = pixel.0;
                    r.max(g).max(b) - r.min(g).min(b) > 40
                }
            })
            .count();
        assert!(colorful > 500, "brand purple/pink glyph expected, got {colorful}");
        let dark_opaque = decoded
            .pixels()
            .filter(|pixel| pixel[3] > 200 && pixel[0] < 30 && pixel[1] < 30 && pixel[2] < 30)
            .count();
        assert_eq!(dark_opaque, 0, "no black decorative block allowed");

        let dir = unique_temp_dir("toast-app-icon");
        let target = dir.join("assets").join(TOAST_APP_ICON_FILE);
        assert!(write_icon_if_needed(&target, &png));
        assert!(is_valid_png_file(&target));
        assert_eq!(std::fs::read(&target).unwrap(), png);
        assert!(write_icon_if_needed(&target, &png));

        // 覆盖旧图标时也能原子替换并保持有效。
        let stale = sample_image_bytes(image::ImageFormat::Png);
        std::fs::write(&target, &stale).unwrap();
        assert!(write_icon_if_needed(&target, &png));
        assert_eq!(std::fs::read(&target).unwrap(), png);

        assert_eq!(
            app_icon_path().file_name().and_then(|name| name.to_str()),
            Some("toast_app_icon_v2.png")
        );
        let uri = icon_uri_for_path(&target).expect("absolute icon uri");
        assert!(Path::new(&uri).is_absolute());
        assert!(!uri.to_ascii_lowercase().starts_with("file:"));
        assert!(!uri.contains('/'));
        assert!(uri.ends_with(r"assets\toast_app_icon_v2.png"));
        assert!(icon_uri_for_path(Path::new("relative\\toast_app_icon_v2.png")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_uri_rejects_unescaped_xml_and_non_ascii_spaces() {
        let uri = file_uri_for_path(Path::new(r"C:\a b\轻络#1.png"));
        assert_eq!(uri, "file:///C:/a%20b/%E8%BD%BB%E7%BB%9C%231.png");
        assert!(!uri.contains('\\'));
        assert!(!uri.contains(' '));
    }
}
