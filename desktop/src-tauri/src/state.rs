//! Shared desktop state, core lifecycle and host callbacks.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use airloom_core::{
    AirLoomCore, CoreCallbacks, CoreConfig, ImageTarget, NotificationMsg, PeerSnapshot,
    RelaySetting, TransferState, TransferUpdate, WifiDirectOffer,
};
use tauri::{AppHandle, Emitter, Manager};

use crate::clipboard_win::ClipContent;
use crate::feed::{self, FeedItem};
use crate::power::PowerManager;
use crate::settings::{data_root, Settings};

struct ClipGuard {
    hash: [u8; 32],
    at: Instant,
}

pub struct AppState {
    pub settings: Mutex<Settings>,
    pub core: Mutex<Option<Arc<AirLoomCore>>>,
    pub feed: Mutex<VecDeque<FeedItem>>,
    pub power: Arc<PowerManager>,
    pub browse_active: Arc<AtomicBool>,
    clip_guard: Mutex<Option<ClipGuard>>,
}

impl AppState {
    pub fn new() -> Self {
        let settings = Settings::load();
        let power = Arc::new(PowerManager::new(
            settings.transfer_timeout_secs,
            settings.transfer_prevent_sleep,
            settings.block_sleep,
        ));
        Self {
            settings: Mutex::new(settings),
            core: Mutex::new(None),
            feed: Mutex::new(VecDeque::new()),
            power,
            browse_active: Arc::new(AtomicBool::new(false)),
            clip_guard: Mutex::new(None),
        }
    }

    pub fn settings(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }

    pub fn core(&self) -> Option<Arc<AirLoomCore>> {
        self.core.lock().unwrap().clone()
    }

    pub fn remember_applied(&self, hash: [u8; 32]) {
        *self.clip_guard.lock().unwrap() = Some(ClipGuard {
            hash,
            at: Instant::now(),
        });
    }

    pub fn applied_recently(&self, hash: [u8; 32]) -> bool {
        self.clip_guard
            .lock()
            .unwrap()
            .as_ref()
            .map(|guard| guard.hash == hash && guard.at.elapsed() < Duration::from_secs(3))
            .unwrap_or(false)
    }

    pub fn update_power_busy(&self) {
        let active_transfer = self
            .core()
            .map(|core| {
                core.transfers().iter().any(|transfer| {
                    matches!(transfer.state, TransferState::Active | TransferState::Paused)
                })
            })
            .unwrap_or(false);
        let browsing = self.browse_active.load(Ordering::Relaxed);
        self.power.set_busy(active_transfer || browsing);
    }
}

pub fn toast(app: &AppHandle, level: &str, message: impl Into<String>) {
    let _ = app.emit(
        "toast",
        serde_json::json!({ "level": level, "message": message.into() }),
    );
}

pub fn outbox_dir() -> PathBuf {
    data_root().join("core").join("outbox")
}

fn default_roots() -> Vec<(String, PathBuf)> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    let mut roots = Vec::new();
    if let Some(home) = home {
        for (id, name) in [
            ("desktop", "Desktop"),
            ("downloads", "Downloads"),
            ("pictures", "Pictures"),
            ("documents", "Documents"),
        ] {
            let path = home.join(name);
            if path.is_dir() {
                roots.push((id.to_string(), path));
            }
        }
    }
    roots
}

pub fn build_core_config(settings: &Settings) -> Result<CoreConfig, String> {
    let data = data_root().join("core");
    let outbox = data.join("outbox");
    std::fs::create_dir_all(&outbox).map_err(|err| format!("outbox: {err}"))?;
    let save_dir = PathBuf::from(&settings.save_dir);
    std::fs::create_dir_all(&save_dir).map_err(|err| format!("save dir: {err}"))?;

    let mut roots: Vec<(String, PathBuf)> = if settings.roots.is_empty() {
        default_roots()
    } else {
        settings
            .roots
            .iter()
            .enumerate()
            .filter_map(|(index, root)| {
                let path = PathBuf::from(&root.path);
                path.is_dir().then(|| (format!("r{}", index + 1), path))
            })
            .collect()
    };
    roots.push(("outbox".to_string(), outbox));

    let relay = match settings.relay.trim() {
        "" => RelaySetting::Default,
        "off" | "disabled" => RelaySetting::Disabled,
        urls => RelaySetting::Custom(
            urls.split(',')
                .map(str::trim)
                .filter(|url| !url.is_empty())
                .map(str::to_string)
                .collect(),
        ),
    };

    let mut config = CoreConfig::new(data.join("state"), settings.device_name.clone());
    config.roots = roots;
    config.output_dir = save_dir;
    config.relay = relay;
    config.bind_addr = "0.0.0.0:0"
        .parse()
        .map_err(|err| format!("bind addr: {err}"))?;
    Ok(config)
}

pub async fn start_core(app: &AppHandle) -> Result<Arc<AirLoomCore>, String> {
    let state = app.state::<AppState>();
    let settings = state.settings();
    let config = build_core_config(&settings)?;
    let core = AirLoomCore::start(config)
        .await
        .map_err(|err| err.to_string())?;
    core.set_callbacks(Arc::new(DesktopCallbacks { app: app.clone() }));
    *state.core.lock().unwrap() = Some(core.clone());
    let _ = app.emit("core-ready", ());
    Ok(core)
}

pub async fn restart_core(app: &AppHandle) -> Result<(), String> {
    let old = {
        let state = app.state::<AppState>();
        let old = state.core.lock().unwrap().take();
        old
    };
    if let Some(old) = old {
        old.shutdown().await;
    }
    start_core(app).await.map(|_| ())
}

/// Runs on the async side for every local clipboard change.
pub fn on_local_clipboard_changed(app: AppHandle) {
    let state = app.state::<AppState>();
    let settings = state.settings();
    if !settings.auto_clipboard {
        return;
    }
    let Some(core) = state.core() else {
        return;
    };
    let online = core
        .status()
        .peer
        .map(|peer| peer.online)
        .unwrap_or(false);
    if !online {
        return;
    }
    let Some(content) = crate::clipboard_win::read_local() else {
        return;
    };
    if state.applied_recently(content.hash()) {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let result = match &content {
            ClipContent::Text(text) => core.send_clipboard_text(text).await,
            ClipContent::Image { png, .. } => {
                core.send_clipboard_image(
                    png,
                    "png",
                    ImageTarget::Clipboard,
                    Some("clipboard.png".to_string()),
                )
                .await
                .map(|_| true)
            }
        };
        match result {
            Ok(_) => {
                let item = match content {
                    ClipContent::Text(text) => FeedItem {
                        id: feed::new_id(),
                        ts: feed::now_ms(),
                        kind: "clipboard".into(),
                        title: "剪贴板 · 本机".into(),
                        text: Some(text),
                        preview: None,
                        path: None,
                        source: "local".into(),
                        width: 0,
                        height: 0,
                        raw: None,
                        ..Default::default()
                    },
                    ClipContent::Image { png, .. } => {
                        let dims = feed::image_dims(&png);
                        FeedItem {
                            id: feed::new_id(),
                            ts: feed::now_ms(),
                            kind: "clipboard".into(),
                            title: "图片 · 本机".into(),
                            text: None,
                            preview: feed::preview_data_url(&png),
                            path: None,
                            source: "local".into(),
                            width: dims.map(|value| value.0).unwrap_or(0),
                            height: dims.map(|value| value.1).unwrap_or(0),
                            raw: Some(png),
                            ..Default::default()
                        }
                    }
                };
                feed::push(&app, item);
            }
            Err(err) => toast(&app, "error", format!("剪贴板发送失败：{err}")),
        }
    });
}

struct DesktopCallbacks {
    app: AppHandle,
}

impl CoreCallbacks for DesktopCallbacks {
    fn on_peer_state(&self, peer: Option<PeerSnapshot>) {
        let _ = self.app.emit("peer-state", peer);
    }

    fn on_clipboard_text(&self, text: String) {
        let state = self.app.state::<AppState>();
        if state.settings().auto_clipboard
            && crate::clipboard_win::write_text(&text).is_ok()
        {
            state.remember_applied(ClipContent::Text(text.clone()).hash());
        }
        feed::push(
            &self.app,
            FeedItem {
                id: feed::new_id(),
                ts: feed::now_ms(),
                kind: "clipboard".into(),
                title: "剪贴板 · 手机".into(),
                text: Some(text),
                preview: None,
                path: None,
                source: "peer".into(),
                width: 0,
                height: 0,
                raw: None,
                ..Default::default()
            },
        );
    }

    fn on_notification(&self, notification: NotificationMsg) {
        let state = self.app.state::<AppState>();
        let app_name = notification
            .app_name
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| notification.package.clone());
        let icon = notification
            .icon_png
            .as_deref()
            .and_then(feed::icon_data_url);
        let latency_ms = (notification.posted_ms > 0)
            .then(|| feed::now_ms().saturating_sub(notification.posted_ms));
        let images = notification
            .images
            .iter()
            .filter_map(|image| {
                feed::feed_image(
                    &image.data_base64,
                    &image.mime,
                    image.width,
                    image.height,
                )
            })
            .collect();
        feed::push(
            &self.app,
            FeedItem {
                id: feed::new_id(),
                ts: feed::now_ms(),
                kind: "notification".into(),
                title: if notification.title.is_empty() {
                    "通知".into()
                } else {
                    notification.title.clone()
                },
                text: Some(notification.body.clone()),
                preview: None,
                path: None,
                source: "peer".into(),
                app_name: Some(app_name),
                package: Some(notification.package.clone()),
                icon,
                latency_ms,
                images,
                ..Default::default()
            },
        );
        if state.settings().receive_notifications {
            crate::notify::show(&self.app, &notification);
        }
    }

    fn on_image(
        &self,
        target: ImageTarget,
        format: String,
        bytes: Vec<u8>,
        saved_path: Option<String>,
    ) {
        let state = self.app.state::<AppState>();
        let dims = feed::image_dims(&bytes);
        let mut item = FeedItem {
            id: feed::new_id(),
            ts: feed::now_ms(),
            kind: "clipboard".into(),
            title: "图片 · 手机".into(),
            text: None,
            preview: feed::preview_data_url(&bytes),
            path: saved_path.clone(),
            source: "peer".into(),
            width: dims.map(|value| value.0).unwrap_or(0),
            height: dims.map(|value| value.1).unwrap_or(0),
            raw: Some(bytes.clone()),
            ..Default::default()
        };
        match target {
            ImageTarget::Clipboard => {
                if state.settings().auto_clipboard {
                    if let Ok(png) = crate::clipboard_win::write_image(&bytes) {
                        state.remember_applied(
                            ClipContent::Image {
                                png,
                                source: format,
                            }
                            .hash(),
                        );
                    }
                }
            }
            ImageTarget::SaveFile => {
                item.title = "原图已保存".into();
            }
        }
        feed::push(&self.app, item);
    }

    fn on_transfer(&self, update: TransferUpdate) {
        let state = self.app.state::<AppState>();
        state.update_power_busy();
        let _ = self.app.emit("transfer", &update);
        if matches!(
            update.state,
            TransferState::Completed | TransferState::Failed | TransferState::Cancelled
        ) {
            let direction = if update.direction == airloom_core::TransferDirection::Send {
                "发送"
            } else {
                "接收"
            };
            feed::push(
                &self.app,
                FeedItem {
                    id: feed::new_id(),
                    ts: feed::now_ms(),
                    kind: "file".into(),
                    title: format!("{direction} · {}", update.name),
                    text: Some(match &update.error {
                        Some(err) => format!("失败：{err}"),
                        None => {
                            if update.state == TransferState::Cancelled {
                                "已取消".to_string()
                            } else {
                                format!("已完成 · {} 字节", update.transferred)
                            }
                        }
                    }),
                    preview: None,
                    path: None,
                    source: "peer".into(),
                    width: 0,
                    height: 0,
                    raw: None,
                    ..Default::default()
                },
            );
        }
    }

    fn on_nearby_chunk(&self, data: Vec<u8>) {
        if !crate::nearby::send_chunk(&data) {
            crate::nearby::note("debug", "BLE chunk dropped: no GATT client");
        }
    }

    fn on_wfd_chunk(&self, data: Vec<u8>) {
        if !crate::nearby::send_wfd_chunk(&data) {
            crate::nearby::note("warn", "WFD chunk dropped: socket not attached");
        }
    }

    fn on_wifi_direct_prepare(&self) {
        crate::nearby::prepare_from_peer(&self.app);
    }

    fn on_wifi_direct_offer(&self, offer: WifiDirectOffer) {
        crate::nearby::note(
            "debug",
            format!("peer offered Wi-Fi Direct {}:{}", offer.host_ip, offer.port),
        );
    }
}
