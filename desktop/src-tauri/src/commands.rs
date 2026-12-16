//! Tauri command surface used by the single-column frontend.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use airloom_core::pairing::PairingScan;
use airloom_core::{
    AirLoomCore, FileEntry, ImageTarget, TransferAction, TransferUpdate, TrustedPeer,
};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_dialog::DialogExt;

use crate::clipboard_win::{self, ClipContent};
use crate::feed::{self, FeedItem};
use crate::history::{self, TransferRecord};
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
pub async fn get_status(app: AppHandle) -> Result<StatusDto, String> {
    tokio::task::spawn_blocking(move || {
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
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn get_settings(app: AppHandle) -> Result<Settings, String> {
    tokio::task::spawn_blocking(move || app.state::<AppState>().settings())
        .await
        .map_err(|err| err.to_string())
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

/// v2 QR pairing: the QR only carries the PC's device name, the 6-digit code
/// and its expiry. The rest of the handshake happens over OS-encrypted
/// Bluetooth, so there is no relay/address information in the QR.
fn pairing_dto(scan: PairingScan, expires_at_ms: u64) -> Result<PairingDto, String> {
    let encoded = scan.encode().map_err(|err| err.to_string())?;
    let qr = qr_png(&encoded)?;
    Ok(PairingDto {
        payload: encoded,
        qr,
        code: scan.code,
        expires_at_ms,
        node_id: String::new(),
        device_name: scan.name,
        relay: None,
    })
}

/// Issue (or refresh) a v2 pairing scan payload from the core, naming the
/// Bluetooth adapter so the phone can show which computer is pairing.
fn pairing_scan(app: &AppHandle) -> Result<PairingDto, String> {
    crate::bluetooth::pairing_window_open(app);
    let core = core(app)?;
    let bt_name = crate::bluetooth::local_adapter_name()
        .unwrap_or_else(|| app.state::<AppState>().settings().device_name);
    let (scan, expires_at_ms) = core
        .pairing_scan_payload(&bt_name)
        .map_err(|err| err.to_string())?;
    pairing_dto(scan, expires_at_ms)
}

#[tauri::command]
pub async fn pairing_payload(app: AppHandle) -> Result<PairingDto, String> {
    tokio::task::spawn_blocking(move || {
        crate::bluetooth::reset_pairing_status();
        pairing_scan(&app)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn refresh_code(app: AppHandle) -> Result<PairingDto, String> {
    tokio::task::spawn_blocking(move || {
        crate::bluetooth::reset_pairing_status();
        pairing_scan(&app)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn reconnect(app: AppHandle) -> Result<bool, String> {
    let core = core(&app)?;
    core.reconnect().await.map_err(|err| err.to_string())
}

/// Top-left status capsule manual reconnect: clears cooldowns on both links,
/// launches Bluetooth classic MAC dialing and iroh reconnection in parallel
/// (never blocking iroh on Bluetooth SDP), and returns true as soon as either
/// link connects within 8 seconds.
#[tauri::command]
pub async fn manual_reconnect_all(app: AppHandle) -> Result<bool, String> {
    let core = core(&app)?;
    let bt_app = app.clone();
    let core_iroh = core.clone();
    let mut bt_task = tokio::task::spawn_blocking(move || crate::bluetooth::connect_now_blocking(&bt_app));
    let mut iroh_task = tokio::spawn(async move {
        core_iroh.reconnect().await.unwrap_or(false)
    });

    let mut bt_done = false;
    let mut iroh_done = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(8);

    loop {
        if crate::bluetooth::is_connected() || core.is_peer_online() {
            return Ok(true);
        }
        if bt_done && iroh_done {
            return Ok(crate::bluetooth::is_connected() || core.is_peer_online());
        }
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => {
                return Ok(crate::bluetooth::is_connected() || core.is_peer_online());
            }
            res = &mut bt_task, if !bt_done => {
                bt_done = true;
                if matches!(res, Ok(true)) {
                    return Ok(true);
                }
            }
            res = &mut iroh_task, if !iroh_done => {
                iroh_done = true;
                if matches!(res, Ok(true)) {
                    return Ok(true);
                }
            }
        }
    }
}

#[tauri::command]
pub async fn forget_peer(app: AppHandle, node_id: String) -> Result<bool, String> {
    tokio::task::spawn_blocking(move || {
        let core = core(&app)?;
        let removed = core.forget_peer(&node_id).map_err(|err| err.to_string())?;
        let _ = app.emit("peer-state", core.peer_snapshot());
        Ok(removed)
    })
    .await
    .map_err(|err| err.to_string())?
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
pub async fn choose_save_dir(app: AppHandle) -> Result<Option<String>, String> {
    tokio::task::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("选择接收文件的保存目录")
            .blocking_pick_folder()
            .and_then(|path| path.into_path().ok())
            .map(|path| path.display().to_string())
    })
    .await
    .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn choose_root_dir(app: AppHandle) -> Result<Option<String>, String> {
    tokio::task::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("选择允许手机访问的目录")
            .blocking_pick_folder()
            .and_then(|path| path.into_path().ok())
            .map(|path| path.display().to_string())
    })
    .await
    .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn upload_dialog(app: AppHandle) -> Result<Option<Vec<String>>, String> {
    tokio::task::spawn_blocking(move || {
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
    })
    .await
    .map_err(|err| err.to_string())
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
pub async fn upload_paths(app: AppHandle, paths: Vec<String>) -> Result<UploadOutcome, String> {
    let core = core(&app)?;
    let staged = tokio::task::spawn_blocking(move || -> Result<Vec<String>, String> {
        let outbox = state::outbox_dir();
        std::fs::create_dir_all(&outbox).map_err(|err| err.to_string())?;
        let mut names = Vec::new();
        for raw in paths {
            let source = PathBuf::from(&raw);
            if !source.is_file() {
                continue;
            }
            let name = unique_outbox_name(&outbox, &source);
            let destination = outbox.join(&name);
            std::fs::copy(&source, &destination)
                .map_err(|err| format!("复制到发送区失败：{err}"))?;
            names.push(name);
        }
        Ok(names)
    })
    .await
    .map_err(|err| err.to_string())??;

    let mut outcome = UploadOutcome::default();
    let outbox = state::outbox_dir();
    let mut iter = staged.into_iter();
    while let Some(name) = iter.next() {
        match core.push_file("outbox", &name).await {
            Ok(_) => {
                outcome.sent += 1;
                let _ = std::fs::remove_file(outbox.join(&name));
            }
            Err(err) => {
                let reason = err.to_string();
                if reason.contains("operation cancelled") {
                    let _ = std::fs::remove_file(outbox.join(&name));
                    for rest in iter {
                        let _ = std::fs::remove_file(outbox.join(&rest));
                    }
                    return Err("已取消发送".into());
                } else if is_zero_traffic_block(&reason) {
                    // The valve stopped the send instead of spending mobile data;
                    // keep the staged file briefly so the relay dialog can retry it.
                    outcome.blocked.push(BlockedUpload { name, reason });
                } else {
                    let _ = std::fs::remove_file(outbox.join(&name));
                    airloom_core::logging::log(
                        airloom_core::LogLevel::Warn,
                        "transfer",
                        format!("upload {name} failed: {reason}"),
                    );
                    toast(
                        &app,
                        "error",
                        format!("{name} 发送失败：{}", friendly_transfer_error(&reason)),
                    );
                }
            }
        }
    }
    Ok(outcome)
}

#[tauri::command]
pub async fn cancel_wfd_wait(app: AppHandle) -> Result<(), String> {
    let core = core(&app)?;
    core.cancel_wfd_wait();
    Ok(())
}

fn is_zero_traffic_block(reason: &str) -> bool {
    reason.contains("WFD_ZERO_TRAFFIC_TIMEOUT") || reason.contains("WFD_UNSUPPORTED")
}

fn friendly_transfer_error(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("wi-fi direct dropped") || lower.contains("wi-fi direct transfer interrupted") {
        "直连通道意外中断".into()
    } else if lower.contains("idle timeout") || lower.contains("timed out") || lower.contains("timeout") {
        "连接等待超时".into()
    } else if lower.contains("no active peer session") {
        "当前未连接手机".into()
    } else if lower.contains("connection lost")
        || lower.contains("connection closed")
        || lower.contains("connection reset")
        || lower.contains("broken pipe")
    {
        "传输连接意外中断".into()
    } else if raw.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)) {
        raw.to_string()
    } else {
        "请确认手机在线后重试".into()
    }
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadOutcome {
    pub sent: usize,
    pub blocked: Vec<BlockedUpload>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockedUpload {
    pub name: String,
    pub reason: String,
}

/// Explicit user-approved retry of an outbox item over metered iroh paths.
#[tauri::command]
pub async fn send_file_over_relay(app: AppHandle, name: String) -> Result<String, String> {
    let core = core(&app)?;
    let res = core
        .push_file_over_relay("outbox", &name)
        .await
        .map_err(|err| err.to_string());
    let _ = std::fs::remove_file(state::outbox_dir().join(&name));
    res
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
pub async fn download_over_relay(
    app: AppHandle,
    root: String,
    rel: String,
) -> Result<String, String> {
    let core = core(&app)?;
    let name = Path::new(&rel)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "download".to_string());
    let destination = format!("{}_{}", feed::now_ms(), name);
    core.fetch_file_over_relay(&root, &rel, &destination)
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
pub async fn save_feed_images(app: AppHandle, id: String) -> Result<Vec<String>, String> {
    tokio::task::spawn_blocking(move || {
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
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn feed_items(app: AppHandle) -> Result<Vec<FeedItem>, String> {
    tokio::task::spawn_blocking(move || {
        feed::ensure_loaded(&app);
        app.state::<AppState>()
            .feed
            .lock()
            .unwrap()
            .iter()
            .filter(|item| item.kind != "file")
            .cloned()
            .collect()
    })
    .await
    .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn toggle_pin_feed(app: AppHandle, id: String) -> Result<Vec<FeedItem>, String> {
    tokio::task::spawn_blocking(move || feed::toggle_pin(&app, &id))
        .await
        .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn remove_feed_item(app: AppHandle, id: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        feed::remove(&app, &id);
    })
    .await
    .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn transfer_history(app: AppHandle) -> Result<Vec<TransferRecord>, String> {
    tokio::task::spawn_blocking(move || history::list(&app))
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn clear_transfer_history(app: AppHandle) -> Result<(), String> {
    tokio::task::spawn_blocking(move || history::clear(&app))
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub fn is_debug_build() -> bool {
    cfg!(debug_assertions)
}

#[tauri::command]
pub async fn clear_feed(app: AppHandle) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        feed::clear(&app);
    })
    .await
    .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn copy_feed(app: AppHandle, id: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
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
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn transfers(app: AppHandle) -> Result<Vec<TransferUpdate>, String> {
    tokio::task::spawn_blocking(move || {
        app.state::<AppState>()
            .core()
            .map(|core| core.transfers())
            .unwrap_or_default()
    })
    .await
    .map_err(|err| err.to_string())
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
pub async fn power_status(app: AppHandle) -> Result<PowerStatus, String> {
    tokio::task::spawn_blocking(move || app.state::<AppState>().power.status())
        .await
        .map_err(|err| err.to_string())
}

/// UI hook: opening the file card or dragging files calls this before the
/// first large transfer. It is deliberately silent and idempotent.
#[tauri::command]
pub async fn prepare_high_speed(app: AppHandle) -> Result<(), String> {
    tokio::task::spawn_blocking(move || crate::nearby::prepare(&app))
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn nearby_status() -> Result<serde_json::Value, String> {
    tokio::task::spawn_blocking(|| {
        serde_json::json!({
            "adapter": crate::nearby::adapter_report(),
        })
    })
    .await
    .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn bluetooth_status(app: AppHandle) -> Result<crate::bluetooth::BluetoothStatus, String> {
    tokio::task::spawn_blocking(move || crate::bluetooth::status(&app))
        .await
        .map_err(|err| err.to_string())
}

/// Card-click connect: dial the bonded phone immediately (no scanning wait).
/// Errors surface through `bluetooth_status.lastError`.
#[tauri::command]
pub async fn bluetooth_connect(app: AppHandle) -> Result<(), String> {
    tokio::task::spawn_blocking(move || crate::bluetooth::connect_now(&app))
        .await
        .map_err(|err| err.to_string())
}

/// Manual Bluetooth connect: bypass the BLE wake-up and dial the Win32 paired
/// phone immediately using its real classic address.
#[tauri::command]
pub async fn bluetooth_manual_connect(app: AppHandle) -> Result<(), String> {
    tokio::task::spawn_blocking(move || crate::bluetooth::manual_connect(&app))
        .await
        .map_err(|err| err.to_string())
}

/// Open the Windows Bluetooth settings so the user can pair the phone in the
/// OS UI (system pairing is a user-driven prerequisite for RFCOMM).
#[tauri::command]
pub async fn open_bluetooth_settings() -> Result<(), String> {
    tokio::task::spawn_blocking(|| {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            std::process::Command::new("cmd")
                .creation_flags(CREATE_NO_WINDOW)
                .args(["/C", "start", "", "ms-settings:bluetooth"])
                .spawn()
                .map(|_| ())
                .map_err(|err| format!("打开系统蓝牙设置失败：{err}"))
        }
        #[cfg(not(windows))]
        {
            Err("当前平台不支持".to_string())
        }
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn set_power(app: AppHandle, transfer: bool, block: bool) -> Result<PowerStatus, String> {
    tokio::task::spawn_blocking(move || {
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
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn set_transfer_timeout(app: AppHandle, secs: u64) -> Result<PowerStatus, String> {
    if !matches!(secs, 300 | 600 | 1800) {
        return Err("仅支持 5 / 10 / 30 分钟".into());
    }
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        {
            let mut settings = state.settings.lock().unwrap();
            settings.transfer_timeout_secs = secs;
            settings.persist()?;
        }
        state.power.timeout(secs);
        Ok(state.power.status())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub fn set_browsing(app: AppHandle, active: bool) {
    let state = app.state::<AppState>();
    state.browse_active.store(active, Ordering::Relaxed);
    state.update_power_busy();
}

#[tauri::command]
pub async fn context_menu_status() -> Result<bool, String> {
    tokio::task::spawn_blocking(crate::context_menu::is_registered)
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn context_menu_set(app: AppHandle, enabled: bool) -> Result<bool, String> {
    tokio::task::spawn_blocking(move || {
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
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn autostart_status(app: AppHandle) -> Result<bool, String> {
    tokio::task::spawn_blocking(move || {
        use tauri_plugin_autostart::ManagerExt;
        app.autolaunch().is_enabled().unwrap_or(false)
    })
    .await
    .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn autostart_set(app: AppHandle, enabled: bool) -> Result<bool, String> {
    tokio::task::spawn_blocking(move || {
        use tauri_plugin_autostart::ManagerExt;
        let manager = app.autolaunch();
        let current = manager.is_enabled().unwrap_or(!enabled);
        if current != enabled {
            if enabled {
                manager.enable().map_err(|err| err.to_string())?;
            } else {
                manager.disable().map_err(|err| err.to_string())?;
            }
        }
        let state = app.state::<AppState>();
        {
            let mut settings = state.settings.lock().unwrap();
            if settings.autostart != enabled {
                settings.autostart = enabled;
                settings.persist()?;
            }
        }
        Ok(enabled)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn save_settings(app: AppHandle, mut settings: Settings) -> Result<Settings, String> {
    let app_clone = app.clone();
    let (settings, restart) = tokio::task::spawn_blocking(move || -> Result<(Settings, bool), String> {
        settings.sanitize();
        let state = app_clone.state::<AppState>();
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
        apply_autostart(&app_clone, settings.autostart);
        // Registry associations only change when their setting actually flips;
        // rewriting them on every save triggers shell icon-cache churn.
        if settings.context_menu != previous.context_menu {
            if settings.context_menu {
                if let Ok(exe) = std::env::current_exe() {
                    if let Err(err) = crate::context_menu::register(&exe) {
                        toast(&app_clone, "error", format!("右键菜单注册失败：{err}"));
                    }
                }
            } else {
                let _ = crate::context_menu::unregister();
            }
        }
        if settings.hotkey != previous.hotkey {
            apply_hotkey(&app_clone, &settings.hotkey);
        }
        if let Some(core) = state.core() {
            core.set_allow_mobile_data(settings.allow_mobile_data_transfers);
            // Apply a renamed device live: the core broadcasts the new name over
            // the near-field link immediately (or on the next connect), so no
            // manual reconnect is needed.
            if let Err(err) = core.set_device_name(&settings.device_name) {
                toast(&app_clone, "warn", format!("设备名称同步失败：{err}"));
            }
        }
        let restart = previous.roots.len() != settings.roots.len()
            || previous
                .roots
                .iter()
                .zip(settings.roots.iter())
                .any(|(a, b)| a.path != b.path)
            || previous.relay != settings.relay
            || previous.save_dir != settings.save_dir;
        Ok((settings, restart))
    })
    .await
    .map_err(|err| err.to_string())??;
    if restart {
        state::restart_core(&app).await?;
    }
    let _ = app.emit("settings-changed", &settings);
    Ok(settings)
}

pub fn apply_autostart(app: &AppHandle, enabled: bool) {
    use tauri_plugin_autostart::ManagerExt;
    let manager = app.autolaunch();
    // Reading the state is free; writing the Run key on every launch makes
    // Explorer rebuild desktop icon overlays. Only write on an actual change.
    let current = manager.is_enabled().unwrap_or(!enabled);
    if current == enabled {
        return;
    }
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
pub async fn send_local_clipboard(app: AppHandle) -> Result<(), String> {
    let (app, core, content) = tokio::task::spawn_blocking(move || -> Result<_, String> {
        let content = clipboard_win::read_local().ok_or("剪贴板为空或含有受保护内容")?;
        let core = app.state::<AppState>().core().ok_or("核心尚未就绪")?;
        Ok((app, core, content))
    })
    .await
    .map_err(|err| err.to_string())??;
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
    tokio::task::spawn_blocking(move || {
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
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn reveal_path(path: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let trimmed = path.trim();
        if trimmed.is_empty() || !Path::new(trimmed).exists() {
            return Err("原文件已不存在或被移动".to_string());
        }
        std::process::Command::new("explorer")
            .arg(format!("/select,{trimmed}"))
            .spawn()
            .map_err(|err| err.to_string())?;
        Ok(())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn open_path(path: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let trimmed = path.trim();
        if trimmed.is_empty() || !Path::new(trimmed).exists() {
            return Err("原文件已不存在或被移动".to_string());
        }
        #[cfg(windows)]
        {
            std::process::Command::new("explorer")
                .arg(trimmed)
                .spawn()
                .map_err(|err| err.to_string())?;
            Ok(())
        }
        #[cfg(not(windows))]
        {
            Err("当前平台不支持".to_string())
        }
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn open_url(url: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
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
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn firewall_status() -> Result<bool, String> {
    tokio::task::spawn_blocking(crate::firewall::is_firewall_allowed)
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn firewall_allow() -> Result<bool, String> {
    tokio::task::spawn_blocking(crate::firewall::request_allow)
        .await
        .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn quit_app(app: AppHandle) -> Result<(), String> {
    let app_bt = app.clone();
    let _ = tokio::task::spawn_blocking(move || {
        crate::bluetooth::shutdown(&app_bt);
    })
    .await;
    if let Some(core) = app.state::<AppState>().core() {
        core.shutdown().await;
    }
    app.exit(0);
    Ok(())
}
