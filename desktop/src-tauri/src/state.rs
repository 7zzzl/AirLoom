//! Shared desktop state, core lifecycle and host callbacks.

use std::collections::{HashMap, VecDeque};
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
use crate::history::{self, TransferRecord};
use crate::power::PowerManager;
use crate::settings::{data_root, Settings};

struct ClipGuard {
    hash: [u8; 32],
    at: Instant,
}

/// Window within which an identical peer clipboard delivery is treated as a
/// transport duplicate rather than a deliberate second copy.
const PEER_CLIPBOARD_DEDUPE_WINDOW_MS: u64 = 5_000;

pub struct AppState {
    pub settings: Mutex<Settings>,
    pub core: Mutex<Option<Arc<AirLoomCore>>>,
    pub feed: Mutex<VecDeque<FeedItem>>,
    pub feed_loaded: AtomicBool,
    pub history: Mutex<Vec<TransferRecord>>,
    pub history_loaded: AtomicBool,
    pub icon_cache: Mutex<HashMap<String, String>>,
    pub power: Arc<PowerManager>,
    pub browse_active: Arc<AtomicBool>,
    clip_guard: Mutex<Option<ClipGuard>>,
    /// Serialises remote clipboard de-duplication with the matching feed push.
    peer_clipboard_lock: Mutex<()>,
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
            feed_loaded: AtomicBool::new(false),
            history: Mutex::new(Vec::new()),
            history_loaded: AtomicBool::new(false),
            icon_cache: Mutex::new(HashMap::new()),
            power,
            browse_active: Arc::new(AtomicBool::new(false)),
            clip_guard: Mutex::new(None),
            peer_clipboard_lock: Mutex::new(()),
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

    /// True when the newest peer clipboard card carries the same text and
    /// arrived within the duplicate window. Comparing the newest card (rather
    /// than any recent matching card) keeps a legitimate A -> B -> A copy.
    fn is_duplicate_peer_clipboard(&self, text: &str) -> bool {
        let feed = self.feed.lock().unwrap();
        let Some(latest) = feed
            .iter()
            .filter(|item| item.source == "peer" && item.kind == "clipboard")
            .max_by_key(|item| item.ts)
        else {
            return false;
        };
        latest.text.as_deref() == Some(text)
            && feed::now_ms().saturating_sub(latest.ts) <= PEER_CLIPBOARD_DEDUPE_WINDOW_MS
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

/// Removes leftover staged upload copies in `outbox/` on cold start.
pub fn clean_outbox_dir() {
    let dir = outbox_dir();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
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
            ("documents", "Documents"),
            ("pictures", "Pictures"),
        ] {
            let path = home.join(name);
            if path.is_dir() {
                roots.push((id.to_string(), path));
            }
        }
    }
    #[cfg(windows)]
    {
        for letter in b'A'..=b'Z' {
            let ch = letter as char;
            let drive = PathBuf::from(format!("{ch}:\\"));
            if drive.is_dir() {
                roots.push((format!("drive-{}", ch.to_ascii_lowercase()), drive));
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
    clean_outbox_dir();
    let state = app.state::<AppState>();
    let settings = state.settings();
    let config = build_core_config(&settings)?;
    let core = AirLoomCore::start(config)
        .await
        .map_err(|err| err.to_string())?;
    core.set_callbacks(Arc::new(DesktopCallbacks {
        app: app.clone(),
        iroh_was_online: AtomicBool::new(false),
    }));
    core.set_allow_mobile_data(settings.allow_mobile_data_transfers);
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
    iroh_was_online: AtomicBool,
}

impl CoreCallbacks for DesktopCallbacks {
    fn on_peer_state(&self, peer: Option<PeerSnapshot>) {
        let _ = self.app.emit("peer-state", &peer);
        let iroh_now = peer.as_ref().is_some_and(|p| {
            p.online
                && matches!(
                    p.channel,
                    airloom_core::ChannelKind::Lan
                        | airloom_core::ChannelKind::RemoteP2p
                        | airloom_core::ChannelKind::Relay
                )
        });
        let became_online = !self.iroh_was_online.swap(iroh_now, Ordering::SeqCst) && iroh_now;
        if became_online {
            crate::bluetooth::on_iroh_peer_online(&self.app);
        }
        if peer.is_some() {
            crate::bluetooth::maybe_notice(&self.app);
            // System pairing is triggered only by the pairing-marker watcher
            // (phone advertising the PC's pairing code), never by iroh peer
            // events.
        }
    }

    fn on_clipboard_text(&self, text: String) {
        let state = self.app.state::<AppState>();
        let _dedupe_guard = state.peer_clipboard_lock.lock().unwrap();
        feed::ensure_loaded(&self.app);
        if state.is_duplicate_peer_clipboard(&text) {
            return;
        }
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
        let icon = feed::resolve_cached_icon(
            &self.app,
            &notification.package,
            notification.icon_png.as_deref(),
        );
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
        if update.state == TransferState::Completed {
            let channel = update.channel.clone().unwrap_or_else(|| {
                let peer_ch = state
                    .core()
                    .and_then(|core| core.status().peer.map(|peer| peer.channel_label))
                    .unwrap_or_default();
                if peer_ch.is_empty() {
                    "远程".to_string()
                } else {
                    peer_ch
                }
            });
            history::push(
                &self.app,
                TransferRecord {
                    id: update.transfer_id.clone(),
                    name: update.name.clone(),
                    size: update.total,
                    ts: feed::now_ms(),
                    direction: if update.direction == airloom_core::TransferDirection::Send {
                        "send".to_string()
                    } else {
                        "receive".to_string()
                    },
                    channel,
                    path: update.saved_path.clone(),
                },
            );
        }
    }

    fn on_bluetooth_bytes(&self, data: Vec<u8>) {
        if !crate::bluetooth::send_bytes(data) {
            crate::nearby::note("debug", "BT chunk dropped: no RFCOMM link");
        }
    }

    fn on_bluetooth_state(&self, connected: bool) {
        crate::bluetooth::on_core_state(&self.app, connected);
    }

    fn on_wfd_chunk(&self, data: Vec<u8>) {
        if !crate::nearby::send_wfd_chunk(&data) {
            crate::nearby::note("warn", "WFD chunk dropped: socket not attached");
        }
    }

    fn on_wifi_direct_prepare(&self) {
        crate::nearby::prepare_from_peer(&self.app);
    }

    fn on_wifi_direct_stop(&self, reason: String) {
        crate::nearby::stop_from_core(&reason);
    }

    fn on_wifi_direct_peer_abort(&self, reason: String) {
        crate::nearby::peer_abort(&reason);
    }

    fn on_wifi_direct_offer(&self, offer: WifiDirectOffer) {
        crate::nearby::note(
            "debug",
            format!("peer offered Wi-Fi Direct {}:{}", offer.host_ip, offer.port),
        );
    }

    fn on_wfd_waiting(&self, waiting: bool) {
        let _ = self.app.emit("wfd-waiting", waiting);
    }

    fn on_bt_wake(&self) {
        crate::bluetooth::on_bt_wake(&self.app);
    }
}
