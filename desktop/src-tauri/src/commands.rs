//! Tauri command surface used by the single-column frontend.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use airloom_core::pairing::{PairingPayload, DEFAULT_CODE_TTL};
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

/// v1 QR pairing: the QR carries the PC's node info, LAN addresses, relay,
/// classic Bluetooth MAC, and the 6-digit pairing token. The phone first
/// exchanges its own Bluetooth identity with the PC over this network path;
/// the PC then triggers the Windows Bluetooth pairing prompt.
fn pairing_dto(payload: PairingPayload) -> Result<PairingDto, String> {
    let expires_at_ms = payload
        .generated_ms
        .saturating_add(DEFAULT_CODE_TTL.as_millis() as u64);
    let encoded = payload.encode().map_err(|err| err.to_string())?;
    let qr = qr_png(&encoded)?;
    Ok(PairingDto {
        payload: encoded,
        qr,
        code: payload.pair_code,
        expires_at_ms,
        node_id: payload.node_id,
        device_name: payload.device_name,
        relay: payload.relay_url,
    })
}

/// Issue (or refresh) a v1 pairing QR from the core. The classic Bluetooth
/// address in the payload lets the phone bond through the Windows pairing
/// prompt without any manual Bluetooth settings steps.
fn pairing_scan(app: &AppHandle) -> Result<PairingDto, String> {
    let core = core(app)?;
    let payload = core
        .pairing_payload_with_bt(crate::bluetooth::local_adapter_address())
        .map_err(|err| err.to_string())?;
    pairing_dto(payload)
}

/// Serializes pairing-dialog commands. Opening/refreshing must wait for the
/// previous worker to be stopped and joined before issuing a new code and
/// starting the next worker; otherwise a late worker could clear the new code
/// or overwrite the new stage. Refreshing intentionally does not call the
/// core's explicit cancel/clear path: failed-attempt throttling must survive a
/// fresh QR (only closing the modal or a successful pairing resets the round).
static PAIRING_FLOW: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn issue_pairing_round(app: AppHandle) -> Result<PairingDto, String> {
    let _flow = PAIRING_FLOW.lock().await;
    tokio::task::spawn_blocking(move || {
        crate::bluetooth::reset_pairing_status();
        crate::bluetooth::suspend_pairing_session(&app);
        let dto = pairing_scan(&app)?;
        // Do not hand out a QR/code for a round whose pairing worker could
        // not start (or was cancelled before it started).
        if !crate::bluetooth::begin_pairing_session(&app) {
            return Err("无法启动蓝牙配对会话，请刷新二维码重试".to_string());
        }
        Ok(dto)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn pairing_payload(app: AppHandle) -> Result<PairingDto, String> {
    issue_pairing_round(app).await
}

#[tauri::command]
pub async fn refresh_code(app: AppHandle) -> Result<PairingDto, String> {
    issue_pairing_round(app).await
}

/// Returns true only when a live pairing round was actually cancelled.
#[tauri::command]
pub async fn pairing_cancel(app: AppHandle) -> Result<bool, String> {
    let _flow = PAIRING_FLOW.lock().await;
    tokio::task::spawn_blocking(move || crate::bluetooth::cancel_pairing_session(&app))
        .await
        .map_err(|err| err.to_string())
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
        if removed {
            // Core removes trust and closes its session; also stop desktop BLE /
            // RFCOMM workers so an outdated retry cannot resurrect the peer state.
            crate::bluetooth::on_peer_forgotten(&app);
        }
        let _ = app.emit("peer-state", core.peer_snapshot());
        let _ = app.emit("bluetooth-state", crate::bluetooth::status(&app));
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
        let paths = app
            .dialog()
            .file()
            .set_title("选择要发送到手机的文件")
            .blocking_pick_files()
            .map(|paths| {
                paths
                    .into_iter()
                    .filter_map(|path| path.into_path().ok())
                    .map(|path| path.display().to_string())
                    .collect::<Vec<String>>()
            });
        if let Some(list) = &paths {
            crate::paths::authorize_paths(&app, list.iter().map(PathBuf::from));
        }
        paths
    })
    .await
    .map_err(|err| err.to_string())
}

fn unique_batch_name(used: &mut std::collections::HashSet<String>, base: &str) -> String {
    if used.insert(base.to_ascii_lowercase()) {
        return base.to_string();
    }
    let source = Path::new(base);
    let stem = source
        .file_stem()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let extension = source
        .extension()
        .map(|ext| ext.to_string_lossy().to_string())
        .unwrap_or_default();
    for index in 1..10_000 {
        let candidate = if extension.is_empty() {
            format!("{stem} ({index})")
        } else {
            format!("{stem} ({index}).{extension}")
        };
        if used.insert(candidate.to_ascii_lowercase()) {
            return candidate;
        }
    }
    format!("{stem}-{}", feed::now_ms())
}

/// Streams picked/dropped files directly from their source paths; no staging
/// copy is made before the core starts sending chunks.
#[tauri::command]
pub async fn upload_paths(
    app: AppHandle,
    paths: Vec<String>,
    mode: Option<String>,
) -> Result<UploadOutcome, String> {
    let core = core(&app)?;
    let route = match mode.as_deref().map(str::trim).unwrap_or("") {
        "wifi_direct" | "wfd" | "force_wfd" => "force_wfd",
        "iroh" | "relay" | "remote" | "force_remote" => "force_remote",
        "lan" | "lan_only" => "lan",
        _ => "auto",
    };
    let mut outcome = UploadOutcome::default();
    let mut used_names = std::collections::HashSet::new();
    let policy = crate::paths::policy_for(&app);
    for raw in paths {
        let source = PathBuf::from(&raw);
        if !source.is_file() {
            continue;
        }
        if !policy.allows(&source) {
            return Err(format!("不允许发送未授权的文件：{}", source.display()));
        }
        let base = source
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "file".to_string());
        let name = unique_batch_name(&mut used_names, &base);
        let source_path = source.display().to_string();
        match core.push_file_from_path(&source, &name, route).await {
            Ok(_) => {
                outcome.sent += 1;
            }
            Err(err) => {
                let reason = err.to_string();
                if reason.contains("operation cancelled") {
                    return Err("已取消发送".into());
                } else if is_zero_traffic_block(&reason) {
                    // The valve stopped the send instead of spending mobile data;
                    // keep the source path so the relay dialog can retry it.
                    outcome.blocked.push(BlockedUpload {
                        name,
                        reason,
                        source_path,
                    });
                } else {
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
    pub source_path: String,
}

/// Explicit user-approved retry of a blocked upload over metered iroh paths.
#[tauri::command]
pub async fn send_file_over_relay(
    app: AppHandle,
    name: String,
    source_path: Option<String>,
) -> Result<String, String> {
    let name = crate::paths::validate_plain_file_name(&name)?.to_string();
    let core = core(&app)?;
    if let Some(path) = source_path.filter(|path| !path.trim().is_empty()) {
        let source = PathBuf::from(&path);
        if source.is_file() {
            if !crate::paths::policy_for(&app).allows(&source) {
                return Err("不允许发送未授权的本地文件".into());
            }
            return core
                .push_file_from_path(&source, &name, "iroh")
                .await
                .map_err(|err| err.to_string());
        }
    }
    let res = core
        .push_file_over_relay("outbox", &name)
        .await
        .map_err(|err| err.to_string());
    let _ = crate::paths::remove_outbox_file(&state::outbox_dir(), &name);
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
pub async fn rename_entry(
    app: AppHandle,
    root: String,
    rel: String,
    new_name: String,
) -> Result<EntryDto, String> {
    let core = core(&app)?;
    core.rename_entry(&root, &rel, &new_name)
        .await
        .map(EntryDto::from)
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn delete_entry(app: AppHandle, root: String, rel: String) -> Result<(), String> {
    let core = core(&app)?;
    core.delete_entry(&root, &rel)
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
    let expected = clipboard_win::canonical_png(&bytes)?;
    let state = app.state::<AppState>();
    let hash = ClipContent::Image {
        png: expected,
        source: "png".into(),
    }
    .hash();
    state.remember_applied(hash);
    let png = clipboard_win::write_image(&bytes)?;
    feed::push_clipboard_image(&app, &png, "图片 · 手机", "peer", Some(saved.clone()));
    toast(&app, "success", "原图已复制到剪贴板");
    Ok(saved)
}

fn save_feed_images_to_dir(item: &FeedItem, dir: &Path) -> Result<Vec<PathBuf>, String> {
    if item.images.is_empty() {
        return Err("这条通知没有图片".into());
    }
    let mut payloads: Vec<(Vec<u8>, &'static str)> = Vec::with_capacity(item.images.len());
    for image in &item.images {
        let bytes = image.recover_bytes()?;
        if bytes.is_empty() {
            return Err("图片数据无效，无法保存".into());
        }
        let ext = image::guess_format(&bytes)
            .ok()
            .and_then(|format| format.extensions_str().first().copied())
            .unwrap_or("png");
        payloads.push((bytes, ext));
    }
    std::fs::create_dir_all(dir).map_err(|err| err.to_string())?;
    let stamp = feed::now_ms();
    let mut saved = Vec::with_capacity(payloads.len());
    for (index, (bytes, ext)) in payloads.into_iter().enumerate() {
        let path = dir.join(format!("{stamp}-{}.{ext}", index + 1));
        if let Err(err) = std::fs::write(&path, &bytes) {
            let _ = std::fs::remove_file(&path);
            return Err(err.to_string());
        }
        saved.push(path);
    }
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
        let dir = PathBuf::from(state.settings().save_dir).join("notifications");
        let saved = save_feed_images_to_dir(&item, &dir)?;
        toast(&app, "success", &format!("已保存 {} 张图片", saved.len()));
        Ok(saved
            .into_iter()
            .map(|path| path.display().to_string())
            .collect())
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
pub async fn remove_transfer_history(app: AppHandle, id: String) -> Result<(), String> {
    let trimmed = id.trim().to_string();
    if trimmed.is_empty() {
        return Err("记录不存在".into());
    }
    tokio::task::spawn_blocking(move || history::remove(&app, &trimmed))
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

/// 读取缓存图片并返回 data URL，作为协议加载失败时的最终兜底。
#[tauri::command]
pub async fn read_cached_image_data_url(name: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || feed::cached_image_data_url(&name))
        .await
        .map_err(|err| err.to_string())?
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
            // Arm the self-echo guard before the clipboard changes so the
            // monitor thread can never observe our own write first.
            state.remember_applied(ClipContent::Text(text.clone()).hash());
            clipboard_win::write_text(text)?;
            toast(&app, "success", "已重新复制文本");
            return Ok(());
        }
        if let Some(raw) = &item.raw {
            if !raw.is_empty() {
                let png = clipboard_win::canonical_png(raw)?;
                state.remember_applied(
                    ClipContent::Image {
                        png,
                        source: "png".into(),
                    }
                    .hash(),
                );
                clipboard_win::write_image(raw)?;
                toast(&app, "success", "已重新复制图片");
                return Ok(());
            }
        }
        if let Some(path) = item.image_path.as_deref().or(item.path.as_deref()) {
            let bytes = std::fs::read(path).map_err(|err| err.to_string())?;
            let png = clipboard_win::canonical_png(&bytes)?;
            state.remember_applied(
                ClipContent::Image {
                    png,
                    source: "png".into(),
                }
                .hash(),
            );
            clipboard_win::write_image(&bytes)?;
            toast(&app, "success", "已重新复制图片");
            return Ok(());
        }
        Err("该记录没有可复制的内容".into())
    })
    .await
    .map_err(|err| err.to_string())?
}

/// 另存为：把动态中的原分辨率图片写入用户选择的位置。
#[tauri::command]
pub async fn save_feed_image_as(app: AppHandle, id: String) -> Result<Option<String>, String> {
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
        let bytes = feed_image_bytes(&item)?;
        let ext = image::guess_format(&bytes)
            .ok()
            .and_then(|format| format.extensions_str().first().copied())
            .unwrap_or("png");
        let default_name = format!("轻络图片-{}.{}", feed::now_ms(), ext);
        let chosen = app
            .dialog()
            .file()
            .set_title("另存图片")
            .set_file_name(&default_name)
            .blocking_save_file()
            .and_then(|path| path.into_path().ok());
        let Some(path) = chosen else {
            return Ok(None);
        };
        std::fs::write(&path, &bytes).map_err(|err| format!("保存图片失败：{err}"))?;
        crate::paths::authorize_path(&app, &path);
        Ok(Some(path.display().to_string()))
    })
    .await
    .map_err(|err| err.to_string())?
}

fn feed_image_bytes(item: &FeedItem) -> Result<Vec<u8>, String> {
    if let Some(raw) = &item.raw {
        if !raw.is_empty() {
            return Ok(raw.clone());
        }
    }
    for path in [item.image_path.as_deref(), item.path.as_deref()]
        .into_iter()
        .flatten()
    {
        if let Ok(bytes) = std::fs::read(path) {
            if !bytes.is_empty() {
                return Ok(bytes);
            }
        }
    }
    for image in &item.images {
        if let Ok(bytes) = image.recover_bytes() {
            if !bytes.is_empty() {
                return Ok(bytes);
            }
        }
    }
    if let Some(bytes) = item
        .preview
        .as_deref()
        .and_then(feed::decode_feed_image_data_url)
    {
        if !bytes.is_empty() {
            return Ok(bytes);
        }
    }
    Err("该记录没有可保存的图片".into())
}

/// 预览文本复制到系统剪贴板：写入轻络独占标记，不触发本机自动回传。
#[tauri::command]
pub async fn copy_text_to_clipboard(text: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || clipboard_win::write_text(&text))
        .await
        .map_err(|err| err.to_string())?
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteTextPreviewDto {
    pub text: String,
    pub truncated: bool,
    pub total_size: u64,
}

/// 只读文本预览 RPC（最多 256 KiB，与 Android 端完全同构）。
#[tauri::command]
pub async fn read_remote_text_preview(
    app: AppHandle,
    root: String,
    rel: String,
) -> Result<RemoteTextPreviewDto, String> {
    let core = core(&app)?;
    let preview = core
        .read_text_preview(&root, &rel, 256 * 1024)
        .await
        .map_err(|err| err.to_string())?;
    Ok(RemoteTextPreviewDto {
        text: preview.text,
        truncated: preview.truncated,
        total_size: preview.total_size,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteImagePreviewDto {
    pub mime: String,
    pub width: u32,
    pub height: u32,
    pub data_url: String,
}

/// 只读图片轻量预览 RPC（长边 1600px）。
#[tauri::command]
pub async fn read_remote_image_preview(
    app: AppHandle,
    root: String,
    rel: String,
) -> Result<RemoteImagePreviewDto, String> {
    let core = core(&app)?;
    let preview = core
        .read_image_preview(&root, &rel, 1600)
        .await
        .map_err(|err| err.to_string())?;
    Ok(RemoteImagePreviewDto {
        mime: preview.mime.clone(),
        width: preview.width,
        height: preview.height,
        data_url: format!("data:{};base64,{}", preview.mime, preview.data_base64),
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalFilePreviewDto {
    pub exists: bool,
    pub name: String,
    pub path: String,
    pub size: u64,
    pub modified_ms: u64,
    /// "text" | "image" | "other"
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_file: Option<String>,
    /// 缓存图片的完整路径，供 assetProtocol 使用；image_file 作为自定义协议/兜底使用。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

fn local_preview_ext(path: &Path) -> String {
    path.extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn is_previewable_text_ext(ext: &str) -> bool {
    matches!(
        ext,
        "txt" | "md" | "markdown" | "json" | "xml" | "log" | "csv" | "ini" | "conf" | "cfg"
            | "yaml" | "yml" | "toml" | "properties" | "kt" | "kts" | "java" | "rs" | "py"
            | "js" | "jsx" | "ts" | "tsx" | "html" | "htm" | "css" | "scss" | "less" | "sh"
            | "bash" | "bat" | "cmd" | "ps1" | "sql" | "c" | "cc" | "cpp" | "h" | "hpp" | "cs"
            | "go" | "php" | "rb" | "lua" | "gradle" | "env" | "patch" | "diff"
    )
}

fn is_previewable_image_ext(ext: &str) -> bool {
    matches!(ext, "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp")
}

fn decode_local_text_preview(bytes: &[u8], truncated: bool) -> String {
    let data = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Ok(text) = std::str::from_utf8(data) {
        return text.to_string();
    }
    if truncated {
        for trim in 1..=3.min(data.len()) {
            if let Ok(text) = std::str::from_utf8(&data[..data.len() - trim]) {
                return text.to_string();
            }
        }
    }
    let (decoded, _, _) = encoding_rs::GBK.decode(data);
    decoded.into_owned()
}

fn local_modified_ms(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// 本地传输记录文件预览：只读元数据、文本前段或为图片准备安全协议缓存。
#[tauri::command]
pub async fn local_file_preview(app: AppHandle, path: String) -> Result<LocalFilePreviewDto, String> {
    tokio::task::spawn_blocking(move || {
        let trimmed = path.trim().to_string();
        let source = PathBuf::from(&trimmed);
        let name = source
            .file_name()
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_else(|| trimmed.clone());
        if trimmed.is_empty() {
            return Ok(LocalFilePreviewDto {
                exists: false,
                name,
                path: trimmed,
                size: 0,
                modified_ms: 0,
                kind: "other".into(),
                text: None,
                truncated: false,
                total_size: None,
                image_file: None,
                image_path: None,
                width: None,
                height: None,
            });
        }
        if !crate::paths::policy_for(&app).allows(&source) {
            return Err("不允许预览该路径".into());
        }
        if !source.is_file() {
            return Ok(LocalFilePreviewDto {
                exists: false,
                name,
                path: trimmed,
                size: 0,
                modified_ms: 0,
                kind: "other".into(),
                text: None,
                truncated: false,
                total_size: None,
                image_file: None,
                image_path: None,
                width: None,
                height: None,
            });
        }
        let meta = std::fs::metadata(&source).map_err(|err| err.to_string())?;
        let size = meta.len();
        let modified_ms = local_modified_ms(&meta);
        let ext = local_preview_ext(&source);
        if is_previewable_text_ext(&ext) {
            const LIMIT: usize = 256 * 1024;
            let mut bytes = Vec::new();
            use std::io::Read as _;
            std::fs::File::open(&source)
                .map_err(|err| err.to_string())?
                .take(LIMIT as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|err| err.to_string())?;
            let truncated = bytes.len() > LIMIT;
            if truncated {
                bytes.truncate(LIMIT);
            }
            return Ok(LocalFilePreviewDto {
                exists: true,
                name,
                path: trimmed,
                size,
                modified_ms,
                kind: "text".into(),
                text: Some(decode_local_text_preview(&bytes, truncated)),
                truncated,
                total_size: Some(size),
                image_file: None,
                image_path: None,
                width: None,
                height: None,
            });
        }
        if is_previewable_image_ext(&ext) {
            if size > 128 * 1024 * 1024 {
                return Err("图片过大，无法预览".into());
            }
            let bytes = std::fs::read(&source).map_err(|err| err.to_string())?;
            let dims = feed::image_dims(&bytes).ok_or_else(|| "无法解析图片预览".to_string())?;
            let cache_name = feed::cache_local_image_for_preview(&source, &bytes)?;
            let cache_path = feed::image_cache_dir()
                .join(&cache_name)
                .display()
                .to_string();
            return Ok(LocalFilePreviewDto {
                exists: true,
                name,
                path: trimmed,
                size,
                modified_ms,
                kind: "image".into(),
                text: None,
                truncated: false,
                total_size: Some(size),
                image_file: Some(cache_name),
                image_path: Some(cache_path),
                width: Some(dims.0),
                height: Some(dims.1),
            });
        }
        Ok(LocalFilePreviewDto {
            exists: true,
            name,
            path: trimmed,
            size,
            modified_ms,
            kind: "other".into(),
            text: None,
            truncated: false,
            total_size: Some(size),
            image_file: None,
            image_path: None,
            width: None,
            height: None,
        })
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
    let _flow = state::lock_settings_flow().await;
    tokio::task::spawn_blocking(move || {
        // Item 2 wins if both are requested; item 1 and item 2 are exclusive.
        let (transfer, block) = if block { (false, true) } else { (transfer, false) };
        let state = app.state::<AppState>();
        let mut settings = state.settings.lock().unwrap();
        let mut candidate = settings.clone();
        candidate.transfer_prevent_sleep = transfer;
        candidate.block_sleep = block;
        // Persist first: a disk error must not leave live power settings ahead
        // of the committed snapshot.
        candidate.persist()?;
        state
            .power
            .apply(transfer, block, candidate.transfer_timeout_secs);
        let settings_snapshot = candidate.clone();
        *settings = candidate;
        drop(settings);
        state.update_power_busy();
        let status = state.power.status();
        let _ = app.emit("power-state", &status);
        let _ = app.emit("settings-changed", &settings_snapshot);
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
    let _flow = state::lock_settings_flow().await;
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        {
            let mut settings = state.settings.lock().unwrap();
            let mut candidate = settings.clone();
            candidate.transfer_timeout_secs = secs;
            candidate.persist()?;
            *settings = candidate;
        }
        state.power.timeout(secs);
        let status = state.power.status();
        let settings = state.settings();
        let _ = app.emit("power-state", &status);
        let _ = app.emit("settings-changed", &settings);
        Ok(status)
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
    let _flow = state::lock_settings_flow().await;
    tokio::task::spawn_blocking(move || {
        let exe = std::env::current_exe().map_err(|err| err.to_string())?;
        let state = app.state::<AppState>();
        let mut settings = state.settings.lock().unwrap();
        let mut candidate = settings.clone();
        candidate.context_menu = enabled;
        if enabled {
            crate::context_menu::register(&exe)?;
        } else {
            crate::context_menu::unregister()?;
        }
        if let Err(err) = candidate.persist() {
            // The registry side effect already happened; put it back to match
            // the still-committed settings if the preference could not persist.
            let rollback = if settings.context_menu {
                crate::context_menu::register(&exe)
            } else {
                crate::context_menu::unregister()
            };
            return Err(match rollback {
                Ok(()) => format!("保存设置失败：{err}"),
                Err(rollback_err) => format!("保存设置失败：{err}；恢复右键菜单失败：{rollback_err}"),
            });
        }
        *settings = candidate;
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
    let _flow = state::lock_settings_flow().await;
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
        let mut settings = state.settings.lock().unwrap();
        let mut candidate = settings.clone();
        candidate.autostart = enabled;
        if let Err(err) = candidate.persist() {
            // Restore the OS entry only if this call changed it, so a failed
            // preference write does not silently change startup behavior.
            let rollback = if current != enabled {
                if current {
                    manager.enable().map_err(|err| err.to_string())
                } else {
                    manager.disable().map_err(|err| err.to_string())
                }
            } else {
                Ok(())
            };
            return Err(match rollback {
                Ok(()) => format!("保存设置失败：{err}"),
                Err(rollback_err) => format!("保存设置失败：{err}；恢复开机自启失败：{rollback_err}"),
            });
        }
        *settings = candidate;
        Ok(enabled)
    })
    .await
    .map_err(|err| err.to_string())?
}

/// One settings save is a transaction serialized with every other settings
/// command, startup and core restart through `state::lock_settings_flow()`:
/// sanitize → compare with the committed snapshot → validate → persist →
/// (if needed) shutdown old core → start replacement core from the candidate
/// snapshot → commit in-memory settings and side effects → return the
/// committed snapshot. The return value is authoritative for this request;
/// no shared `settings-changed` / `power-state` event is broadcast here,
/// because a slow older save could otherwise overwrite a newer frontend
/// snapshot after its response was superseded.
///
/// Failure handling:
/// * validation/persist failure: the old core and in-memory settings are
///   untouched and nothing is published;
/// * replacement core failure: the previous settings file is restored and a
///   core is started again from the previous snapshot; the new settings are
///   never committed, and the error reports any rollback problem explicitly.
#[tauri::command]
pub async fn save_settings(app: AppHandle, mut settings: Settings) -> Result<Settings, String> {
    let flow = state::lock_settings_flow().await;
    settings.sanitize();
    let candidate = settings;

    let prepare_app = app.clone();
    let candidate_for_prepare = candidate.clone();
    let (previous, plan) = tokio::task::spawn_blocking(
        move || -> Result<(Settings, state::SettingsChangePlan), String> {
            let state = prepare_app.state::<AppState>();
            let previous = state.settings();
            let plan = state::SettingsChangePlan::between(&previous, &candidate_for_prepare);
            if plan.restart {
                // Validate the candidate can build a core config before the
                // old core is shut down or the file is rewritten.
                state::validate_core_settings(&candidate_for_prepare)?;
            }
            candidate_for_prepare.persist()?;
            Ok((previous, plan))
        },
    )
    .await
    .map_err(|err| err.to_string())??;

    let mut txn = state::SettingsSaveTxn::new(plan.restart);
    let _ = txn.persisted();

    if plan.restart {
        if let Err(start_err) = state::restart_core_with_settings(&flow, &app, &candidate).await {
            // The candidate core did not start. Put the previous file back and
            // bring back a core from the previous snapshot while still holding
            // the flow lock (no other save/restart can interleave with recovery).
            let previous_for_disk = previous.clone();
            let disk_restore = tokio::task::spawn_blocking(move || previous_for_disk.persist())
                .await
                .map_err(|err| err.to_string())
                .and_then(|result| result);
            let core_restore = state::restart_core_with_settings(&flow, &app, &previous).await;
            return match (disk_restore, core_restore) {
                (Ok(()), Ok(())) => {
                    let _ = txn.rolled_back();
                    Err(format!("{start_err}（新核心启动失败，已恢复原设置与核心）"))
                }
                (disk_result, core_result) => {
                    let _ = txn.failed();
                    let disk_msg = match disk_result {
                        Ok(()) => "设置文件已恢复".to_string(),
                        Err(err) => format!("恢复设置文件失败：{err}"),
                    };
                    let core_msg = match core_result {
                        Ok(()) => "旧核心已恢复".to_string(),
                        Err(err) => format!("恢复旧核心失败：{err}"),
                    };
                    Err(format!(
                        "{start_err}（新核心启动失败；{disk_msg}；{core_msg}）"
                    ))
                }
            };
        }
        let _ = txn.core_restarted();
    }

    // Commit: only now do the new settings become visible as the live snapshot
    // and drive the remaining best-effort side effects.
    let state_handle = app.state::<AppState>();
    *state_handle
        .settings
        .lock()
        .unwrap_or_else(|err| err.into_inner()) = candidate.clone();
    state_handle.power.apply(
        candidate.transfer_prevent_sleep,
        candidate.block_sleep,
        candidate.transfer_timeout_secs,
    );
    apply_autostart(&app, candidate.autostart);
    // Registry associations only change when their setting actually flips;
    // rewriting them on every save triggers shell icon-cache churn.
    if plan.context_menu_changed {
        if candidate.context_menu {
            if let Ok(exe) = std::env::current_exe() {
                if let Err(err) = crate::context_menu::register(&exe) {
                    toast(&app, "error", format!("右键菜单注册失败：{err}"));
                }
            }
        } else {
            let _ = crate::context_menu::unregister();
        }
    }
    if plan.hotkey_changed {
        apply_hotkey(&app, &candidate.hotkey);
    }
    if let Some(core) = state_handle.core() {
        core.set_allow_mobile_data(candidate.allow_mobile_data_transfers);
        // Apply a renamed device live: the core broadcasts the new name over
        // the near-field link immediately (or on the next connect), so no
        // manual reconnect is needed.
        if let Err(err) = core.set_device_name(&candidate.device_name) {
            toast(&app, "warn", format!("设备名称同步失败：{err}"));
        }
    }
    let _ = txn.published();
    drop(flow);
    Ok(candidate)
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
        let content = clipboard_win::read_local_for_manual_send()
            .ok_or("剪贴板为空或含有受保护内容")?;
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
        crate::paths::authorize_path(&app, &path);
        Ok(Some(path.display().to_string()))
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn reveal_path(app: AppHandle, path: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Err("原文件已不存在或被移动".to_string());
        }
        let policy = crate::paths::policy_for(&app);
        let target = policy.validate_reveal_path(Path::new(trimmed))?;
        std::process::Command::new("explorer")
            .arg(format!("/select,{}", target.display()))
            .spawn()
            .map_err(|err| err.to_string())?;
        Ok(())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn open_path(app: AppHandle, path: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Err("原文件已不存在或被移动".to_string());
        }
        let policy = crate::paths::policy_for(&app);
        let target = policy.validate_open_path(Path::new(trimmed))?;
        #[cfg(windows)]
        {
            std::process::Command::new("explorer")
                .arg(target.display().to_string())
                .spawn()
                .map_err(|err| err.to_string())?;
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = target;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::FeedImage;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let path = std::env::temp_dir().join(format!(
                "airloom-commands-test-{tag}-{}-{}",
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

    fn notification_item(images: Vec<FeedImage>) -> FeedItem {
        FeedItem {
            id: "n1".into(),
            ts: 1,
            kind: "notification".into(),
            title: "通知".into(),
            text: Some("正文".into()),
            source: "peer".into(),
            images,
            ..Default::default()
        }
    }

    #[test]
    fn save_feed_images_recovers_persisted_data_url_after_restart() {
        let png = crate::clipboard_win::encode_png(&[12, 34, 56, 255], 1, 1).unwrap();
        let persisted = FeedImage {
            data_url: feed::image_data_url(&png, "image/png"),
            width: 1,
            height: 1,
            bytes: Vec::new(),
        };
        let dir = TempDir::new("save-feed-images");
        let saved = save_feed_images_to_dir(&notification_item(vec![persisted]), &dir.path)
            .expect("must recover bytes from data_url");
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].extension().and_then(|ext| ext.to_str()), Some("png"));
        let written = std::fs::read(&saved[0]).unwrap();
        assert_eq!(written, png, "must never write an empty placeholder file");
    }

    #[test]
    fn save_feed_images_rejects_invalid_data_without_zero_byte_files() {
        let dir = TempDir::new("save-feed-invalid");
        let invalid = FeedImage {
            data_url: "data:image/svg+xml;base64,PHN2Zz4=".into(),
            width: 1,
            height: 1,
            bytes: Vec::new(),
        };
        let result = save_feed_images_to_dir(&notification_item(vec![invalid]), &dir.path);
        assert!(result.is_err());
        assert!(std::fs::read_dir(&dir.path).unwrap().next().is_none());
    }

    #[test]
    fn feed_image_bytes_falls_back_to_inline_image_or_preview_data_url() {
        let png = crate::clipboard_win::encode_png(&[1, 2, 3, 255], 1, 1).unwrap();
        let persisted = FeedImage {
            data_url: feed::image_data_url(&png, "image/png"),
            width: 1,
            height: 1,
            bytes: Vec::new(),
        };
        assert_eq!(
            feed_image_bytes(&notification_item(vec![persisted])).unwrap(),
            png
        );
        let mut preview_item = FeedItem {
            kind: "clipboard".into(),
            preview: Some(feed::image_data_url(&png, "image/png")),
            ..Default::default()
        };
        assert_eq!(feed_image_bytes(&preview_item).unwrap(), png);
        preview_item.preview = Some("data:text/html;base64,PHNjcmlwdD4=".into());
        assert!(feed_image_bytes(&preview_item).is_err());
    }
}
