//! Tauri command surface used by the single-column frontend.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use airloom_core::{
    AirLoomCore, FileEntry, ImageTarget, PairingPayload, TransferAction, TransferUpdate,
    TrustedPeer,
};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_dialog::DialogExt;

use crate::clipboard_win::{self, ClipContent};
use crate::feed::{self, FeedItem};
use crate::power::PowerStatus;
use crate::settings::Settings;
use crate::state::{self, AppState, toast};

fn core(app: &AppHandle) -> Result<std::sync::Arc<AirLoomCore>, String> {
    app.state::<AppState>()
        .core()
        .ok_or_else(|| "核心尚未就绪".to_string())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RootDto {
    pub id: String,
    pub label: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryDto {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_ms: u64,
    pub is_image: bool,
}

impl From<FileEntry> for EntryDto {
    fn from(entry: FileEntry) -> Self {
        Self {
            name: entry.name,
            is_dir: entry.is_dir,
            size: entry.size,
            modified_ms: entry.modified_ms,
            is_image: entry.is_image,
        }
    }
}

#[derive(Serialize)]
pub struct StatusDto {
    pub started: bool,
    pub local_id: String,
    pub device_name: String,
    pub peer: Option<airloom_core::PeerSnapshot>,
    pub trusted: Vec<TrustedPeer>,
    pub relay_configured: bool,
    pub output_dir: String,
    pub power: PowerStatus,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingDto {
    pub payload: String,
    pub qr: String,
    pub code: String,
    pub expires_at_ms: u64,
    pub node_id: String,
    pub device_name: String,
    pub relay: Option<String>,
}

#[tauri::command]
pub fn get_status(app: AppHandle) -> Result<StatusDto, String> {
    let state = app.state::<AppState>();
    let power = state.power.status();
    match state.core() {
        Some(core) => {
            let snapshot = core.status();
            Ok(StatusDto {
                started: true,
                local_id: snapshot.local_id,
                device_name: snapshot.device_name,
                peer: snapshot.peer,
                trusted: core.trusted_peers(),
                relay_configured: snapshot.relay_configured,
                output_dir: snapshot.output_dir,
                power,
            })
        }
        None => Ok(StatusDto {
            started: false,
            local_id: String::new(),
            device_name: state.settings().device_name,
            peer: None,
            trusted: Vec::new(),
            relay_configured: false,
            output_dir: state.settings().save_dir,
            power,
        }),
    }
}

#[tauri::command]
pub fn get_settings(app: AppHandle) -> Settings {
    app.state::<AppState>().settings()
}

fn qr_png(payload: &str) -> Result<String, String> {
    let code = qrcode::QrCode::new(payload.as_bytes()).map_err(|err| err.to_string())?;
    let image = code.render::<image::Luma<u8>>().min_dimensions(340, 340).build();
    let mut bytes = Vec::new();
    image
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .map_err(|err| err.to_string())?;
    Ok(feed::image_data_url(&bytes, "image/png"))
}

fn pairing_dto(payload: PairingPayload) -> Result<PairingDto, String> {
    let encoded = payload.encode().map_err(|err| err.to_string())?;
    let qr = qr_png(&encoded)?;
    Ok(PairingDto {
        payload: encoded,
        qr,
        code: payload.pair_code,
        expires_at_ms: payload.generated_ms + 120_000,
        node_id: payload.node_id,
        device_name: payload.device_name,
        relay: payload.relay_url,
    })
}

#[tauri::command]
pub fn pairing_payload(app: AppHandle) -> Result<PairingDto, String> {
    let core = core(&app)?;
    core.pairing_payload()
        .map_err(|err| err.to_string())
        .and_then(pairing_dto)
}

#[tauri::command]
pub fn refresh_code(app: AppHandle) -> Result<PairingDto, String> {
    let core = core(&app)?;
    core.refresh_pairing_code()
        .map_err(|err| err.to_string())
        .and_then(pairing_dto)
}

#[tauri::command]
pub async fn reconnect(app: AppHandle) -> Result<bool, String> {
    let core = core(&app)?;
    core.reconnect().await.map_err(|err| err.to_string())
}

#[tauri::command]
pub fn forget_peer(app: AppHandle, node_id: String) -> Result<bool, String> {
    let core = core(&app)?;
    core.forget_peer(&node_id).map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn list_roots(app: AppHandle) -> Result<Vec<RootDto>, String> {
    let core = core(&app)?;
    core.list_remote_roots()
        .await
        .map(|roots| {
            roots
                .into_iter()
                .map(|root| RootDto {
                    id: root.id,
                    label: root.label,
                })
                .collect()
        })
        .map_err(|err| format!("无法读取手机目录：{err}"))
}

#[tauri::command]
pub async fn list_dir(app: AppHandle, root: String, rel: String) -> Result<Vec<EntryDto>, String> {
    let core = core(&app)?;
    core.list_remote_dir(&root, &rel)
        .await
        .map(|entries| entries.into_iter().map(EntryDto::from).collect())
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn thumbnail(app: AppHandle, root: String, rel: String) -> Result<String, String> {
    let core = core(&app)?;
    let jpeg = core
        .request_thumbnail(&root, &rel)
        .await
        .map_err(|err| err.to_string())?;
    Ok(format!("data:image/jpeg;base64,{}", STANDARD.encode(jpeg)))
}

#[tauri::command]
pub fn choose_save_dir(app: AppHandle) -> Option<String> {
    app.dialog()
        .file()
        .set_title("选择接收文件的保存目录")
        .blocking_pick_folder()
        .and_then(|path| path.into_path().ok())
        .map(|path| path.display().to_string())
}

#[tauri::command]
pub fn choose_root_dir(app: AppHandle) -> Option<String> {
    app.dialog()
        .file()
        .set_title("选择允许手机访问的目录")
        .blocking_pick_folder()
        .and_then(|path| path.into_path().ok())
        .map(|path| path.display().to_string())
}

#[tauri::command]
pub fn upload_dialog(app: AppHandle) -> Option<Vec<String>> {
    app.dialog()
        .file()
        .set_title("选择要发送到手机的文件")
        .blocking_pick_files()
        .map(|paths| {
            paths
                .into_iter()
                .filter_map(|path| path.into_path().ok())
                .map(|path| path.display().to_string())
                .collect()
        })
}

fn unique_outbox_name(outbox: &Path, source: &Path) -> String {
    let base = source
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let candidate = outbox.join(&base);
    if !candidate.exists() {
        return base;
    }
    let stem = source
        .file_stem()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let extension = source
        .extension()
        .map(|ext| ext.to_string_lossy().to_string())
        .unwrap_or_default();
    for index in 1..10_000 {
        let name = if extension.is_empty() {
            format!("{stem} ({index})")
        } else {
            format!("{stem} ({index}).{extension}")
        };
        if !outbox.join(&name).exists() {
            return name;
        }
    }
    format!("{stem}-{}.{}", feed::now_ms(), extension)
}

/// Copies picked/dropped files into the stable outbox root and pushes them.
#[tauri::command]
pub async fn upload_paths(app: AppHandle, paths: Vec<String>) -> Result<usize, String> {
    let core = core(&app)?;
    let outbox = state::outbox_dir();
    std::fs::create_dir_all(&outbox).map_err(|err| err.to_string())?;
    let mut sent = 0usize;
    for raw in paths {
        let source = PathBuf::from(&raw);
        if !source.is_file() {
            continue;
        }
        let name = unique_outbox_name(&outbox, &source);
        let destination = outbox.join(&name);
        std::fs::copy(&source, &destination)
            .map_err(|err| format!("复制到发送区失败：{err}"))?;
        match core.push_file("outbox", &name).await {
            Ok(_) => sent += 1,
            Err(err) => {
                toast(&app, "error", format!("{name} 发送失败：{err}"));
            }
        }
    }
    Ok(sent)
}

#[tauri::command]
pub async fn download(app: AppHandle, root: String, rel: String) -> Result<String, String> {
    let core = core(&app)?;
    let name = Path::new(&rel)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "download".to_string());
    let destination = format!("{}_{}", feed::now_ms(), name);
    core.fetch_file(&root, &rel, &destination)
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn delete_remote(app: AppHandle, root: String, rel: String) -> Result<(), String> {
    let core = core(&app)?;
    core.delete_remote(&root, &rel)
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn copy_remote_image(
    app: AppHandle,
    root: String,
    rel: String,
) -> Result<String, String> {
    let core = core(&app)?;
    let name = Path::new(&rel)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "image".to_string());
    let destination = format!("{}_{}", feed::now_ms(), name);
    let saved = core
        .fetch_file(&root, &rel, &destination)
        .await
        .map_err(|err| err.to_string())?;
    let bytes = std::fs::read(&saved).map_err(|err| err.to_string())?;
    let png = clipboard_win::write_image(&bytes)?;
    let state = app.state::<AppState>();
    let hash = ClipContent::Image {
        png: png.clone(),
        source: "png".into(),
    }
    .hash();
    state.remember_applied(hash);
    let dims = feed::image_dims(&png);
    feed::push(
        &app,
        FeedItem {
            id: feed::new_id(),
            ts: feed::now_ms(),
            kind: "clipboard".into(),
            title: "图片 · 手机".into(),
            text: None,
            preview: feed::preview_data_url(&png),
            path: Some(saved.clone()),
            source: "peer".into(),
            width: dims.map(|value| value.0).unwrap_or(0),
            height: dims.map(|value| value.1).unwrap_or(0),
            raw: Some(png),
            ..Default::default()
        },
    );
    toast(&app, "success", "原图已复制到剪贴板");
    Ok(saved)
}

#[tauri::command]
pub fn save_feed_images(app: AppHandle, id: String) -> Result<Vec<String>, String> {
    let state = app.state::<AppState>();
    let item = state
        .feed
        .lock()
        .unwrap()
        .iter()
        .find(|item| item.id == id)
        .cloned()
        .ok_or_else(|| "记录不存在".to_string())?;
    if item.images.is_empty() {
        return Err("这条通知没有图片".into());
    }
    let dir = std::path::PathBuf::from(state.settings().save_dir).join("notifications");
    std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    let mut saved = Vec::new();
    for (index, image) in item.images.iter().enumerate() {
        let ext = if image.data_url.starts_with("data:image/png") {
            "png"
        } else {
            "jpg"
        };
        let path = dir.join(format!(
            "{}-{}.{}",
            feed::now_ms(),
            index + 1,
            ext
        ));
        std::fs::write(&path, &image.bytes).map_err(|err| err.to_string())?;
        saved.push(path.display().to_string());
    }
    toast(&app, "success", &format!("已保存 {} 张图片", saved.len()));
    Ok(saved)
}

#[tauri::command]
pub fn feed_items(app: AppHandle) -> Vec<FeedItem> {
    app.state::<AppState>()
        .feed
        .lock()
        .unwrap()
        .iter()
        .cloned()
        .collect()
}

#[tauri::command]
pub fn clear_feed(app: AppHandle) {
    app.state::<AppState>().feed.lock().unwrap().clear();
    let _ = app.emit("feed-cleared", ());
}

#[tauri::command]
pub fn copy_feed(app: AppHandle, id: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    let item = state
        .feed
        .lock()
        .unwrap()
        .iter()
        .find(|item| item.id == id)
        .cloned()
        .ok_or_else(|| "记录不存在".to_string())?;
    if let Some(text) = &item.text {
        clipboard_win::write_text(text)?;
        state.remember_applied(ClipContent::Text(text.clone()).hash());
        toast(&app, "success", "已重新复制文本");
        return Ok(());
    }
    if let Some(raw) = &item.raw {
        let png = clipboard_win::write_image(raw)?;
        state.remember_applied(
            ClipContent::Image {
                png,
                source: "png".into(),
            }
            .hash(),
        );
        toast(&app, "success", "已重新复制图片");
        return Ok(());
    }
    if let Some(path) = &item.path {
        let bytes = std::fs::read(path).map_err(|err| err.to_string())?;
        let png = clipboard_win::write_image(&bytes)?;
        state.remember_applied(
            ClipContent::Image {
                png,
                source: "png".into(),
            }
            .hash(),
        );
        toast(&app, "success", "已重新复制图片");
        return Ok(());
    }
    Err("该记录没有可复制的内容".into())
}

#[tauri::command]
pub fn transfers(app: AppHandle) -> Vec<TransferUpdate> {
    app.state::<AppState>()
        .core()
        .map(|core| core.transfers())
        .unwrap_or_default()
}

#[tauri::command]
pub async fn transfer_action(
    app: AppHandle,
    transfer_id: String,
    action: String,
) -> Result<(), String> {
    let core = core(&app)?;
    let action = match action.as_str() {
        "pause" => TransferAction::Pause,
        "resume" => TransferAction::Resume,
        "cancel" => TransferAction::Cancel,
        _ => return Err(format!("未知操作：{action}")),
    };
    core.control_transfer(&transfer_id, action)
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub fn power_status(app: AppHandle) -> PowerStatus {
    app.state::<AppState>().power.status()
}

/// UI hook: opening the file card or dragging files calls this before the
/// first large transfer. It is deliberately silent and idempotent.
#[tauri::command]
pub fn prepare_high_speed(app: AppHandle) {
    crate::nearby::prepare(&app);
}

#[tauri::command]
pub fn nearby_status() -> serde_json::Value {
    serde_json::json!({
        "peripheral": crate::nearby::peripheral_supported(),
        "adapter": crate::nearby::adapter_report(),
    })
}

#[tauri::command]
pub fn set_power(app: AppHandle, transfer: bool, block: bool) -> Result<PowerStatus, String> {
    // Item 2 wins if both are requested; item 1 and item 2 are exclusive.
    let (transfer, block) = if block { (false, true) } else { (transfer, false) };
    let state = app.state::<AppState>();
    let mut settings = state.settings.lock().unwrap();
    settings.transfer_prevent_sleep = transfer;
    settings.block_sleep = block;
    settings.persist()?;
    state
        .power
        .apply(transfer, block, settings.transfer_timeout_secs);
    drop(settings);
    state.update_power_busy();
    let status = state.power.status();
    let _ = app.emit("power-state", &status);
    Ok(status)
}

#[tauri::command]
pub fn set_transfer_timeout(app: AppHandle, secs: u64) -> Result<PowerStatus, String> {
    if !matches!(secs, 300 | 600 | 1800) {
        return Err("仅支持 5 / 10 / 30 分钟".into());
    }
    let state = app.state::<AppState>();
    {
        let mut settings = state.settings.lock().unwrap();
        settings.transfer_timeout_secs = secs;
        settings.persist()?;
    }
    state.power.timeout(secs);
    Ok(state.power.status())
}

#[tauri::command]
pub fn set_browsing(app: AppHandle, active: bool) {
    let state = app.state::<AppState>();
    state.browse_active.store(active, Ordering::Relaxed);
    state.update_power_busy();
}

#[tauri::command]
pub fn context_menu_status() -> bool {
    crate::context_menu::is_registered()
}

#[tauri::command]
pub fn context_menu_set(app: AppHandle, enabled: bool) -> Result<bool, String> {
    let exe = std::env::current_exe().map_err(|err| err.to_string())?;
    if enabled {
        crate::context_menu::register(&exe)?;
    } else {
        crate::context_menu::unregister()?;
    }
    let state = app.state::<AppState>();
    {
        let mut settings = state.settings.lock().unwrap();
        settings.context_menu = enabled;
        settings.persist()?;
    }
    Ok(enabled)
}

#[tauri::command]
pub fn autostart_status(app: AppHandle) -> bool {
    use tauri_plugin_autostart::ManagerExt;
    app.autolaunch().is_enabled().unwrap_or(false)
}

#[tauri::command]
pub fn autostart_set(app: AppHandle, enabled: bool) -> Result<bool, String> {
    use tauri_plugin_autostart::ManagerExt;
    if enabled {
        app.autolaunch().enable().map_err(|err| err.to_string())?;
    } else {
        app.autolaunch().disable().map_err(|err| err.to_string())?;
    }
    let state = app.state::<AppState>();
    {
        let mut settings = state.settings.lock().unwrap();
        settings.autostart = enabled;
        settings.persist()?;
    }
    Ok(enabled)
}

#[tauri::command]
pub async fn save_settings(app: AppHandle, mut settings: Settings) -> Result<Settings, String> {
    settings.sanitize();
    let state = app.state::<AppState>();
    let previous = state.settings();
    settings.persist()?;
    *state.settings.lock().unwrap() = settings.clone();
    state
        .power
        .apply(
            settings.transfer_prevent_sleep,
            settings.block_sleep,
            settings.transfer_timeout_secs,
        );
    apply_autostart(&app, settings.autostart);
    if settings.context_menu {
        if let Ok(exe) = std::env::current_exe() {
            if let Err(err) = crate::context_menu::register(&exe) {
                toast(&app, "error", format!("右键菜单注册失败：{err}"));
            }
        }
    } else {
        let _ = crate::context_menu::unregister();
    }
    apply_hotkey(&app, &settings.hotkey);
    let restart = previous.device_name != settings.device_name
        || previous.roots.len() != settings.roots.len()
        || previous
            .roots
            .iter()
            .zip(settings.roots.iter())
            .any(|(a, b)| a.path != b.path)
        || previous.relay != settings.relay
        || previous.save_dir != settings.save_dir;
    if restart {
        state::restart_core(&app).await?;
    }
    let _ = app.emit("settings-changed", &settings);
    Ok(settings)
}

pub fn apply_autostart(app: &AppHandle, enabled: bool) {
    use tauri_plugin_autostart::ManagerExt;
    let manager = app.autolaunch();
    let _ = if enabled {
        manager.enable()
    } else {
        manager.disable()
    };
}

pub fn apply_hotkey(app: &AppHandle, hotkey: &str) {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    let shortcuts = app.global_shortcut();
    let _ = shortcuts.unregister_all();
    if !hotkey.trim().is_empty() {
        if let Err(err) = shortcuts.register(hotkey) {
            toast(app, "error", format!("快捷键注册失败：{err}"));
        }
    }
}

#[tauri::command]
pub fn send_local_clipboard(app: AppHandle) -> Result<(), String> {
    let content = clipboard_win::read_local().ok_or("剪贴板为空或含有受保护内容")?;
    let state = app.state::<AppState>();
    let core = state.core().ok_or("核心尚未就绪")?;
    tauri::async_runtime::spawn(async move {
        let result = match content {
            ClipContent::Text(text) => core.send_clipboard_text(&text).await.map(|_| ()),
            ClipContent::Image { png, .. } => {
                core.send_clipboard_image(
                    &png,
                    "png",
                    ImageTarget::Clipboard,
                    Some("clipboard.png".to_string()),
                )
                .await
            }
        };
        match result {
            Ok(()) => toast(&app, "success", "已发送到手机剪贴板"),
            Err(err) => toast(&app, "error", format!("发送失败：{err}")),
        }
    });
    Ok(())
}

#[tauri::command]
pub async fn export_logs(app: AppHandle) -> Result<Option<String>, String> {
    let core = core(&app)?;
    let logs = core.export_logs();
    let path = app
        .dialog()
        .file()
        .set_title("导出连接日志")
        .set_file_name("airloom-log.txt")
        .blocking_save_file()
        .and_then(|path| path.into_path().ok());
    let Some(path) = path else {
        return Ok(None);
    };
    std::fs::write(&path, logs).map_err(|err| err.to_string())?;
    Ok(Some(path.display().to_string()))
}

#[tauri::command]
pub fn reveal_path(path: String) {
    let _ = std::process::Command::new("explorer")
        .arg(format!("/select,{path}"))
        .spawn();
}

#[tauri::command]
pub fn open_url(url: String) -> Result<(), String> {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err("仅支持打开 http/https 链接".to_string());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("链接包含无效字符".to_string());
    }
    #[cfg(windows)]
    {
        std::process::Command::new("rundll32")
            .arg("url.dll,FileProtocolHandler")
            .arg(trimmed)
            .spawn()
            .map_err(|err| err.to_string())?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Err("当前平台不支持".to_string())
    }
}

#[tauri::command]
pub fn quit_app(app: AppHandle) {
    if let Some(core) = app.state::<AppState>().core() {
        tauri::async_runtime::spawn(async move {
            core.shutdown().await;
        });
    }
    app.exit(0);
}
