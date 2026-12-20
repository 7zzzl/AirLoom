//! Shared desktop state, core lifecycle and host callbacks.

use std::collections::{HashMap, HashSet, VecDeque};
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

/// Window within which an identical local clipboard capture is treated as a
/// duplicate of the same copy operation (covers late/multiple OS notifications
/// that slip past the 350 ms listener debounce).
const LOCAL_CLIPBOARD_DEDUPE_WINDOW_MS: u64 = 1_500;

fn peer_clipboard_duplicate(
    feed: &VecDeque<FeedItem>,
    text: &str,
    now_ms: u64,
    window_ms: u64,
) -> bool {
    let Some(latest) = feed
        .iter()
        .filter(|item| item.source == "peer" && item.kind == "clipboard")
        .max_by_key(|item| item.ts)
    else {
        return false;
    };
    latest.text.as_deref() == Some(text) && now_ms.saturating_sub(latest.ts) <= window_ms
}

/// Short-window content-hash de-duplication. It also catches repeated text in
/// a multi-item batch when another item was inserted between the two copies.
fn clipboard_hash_duplicate(
    seen: &mut HashMap<[u8; 32], u64>,
    hash: [u8; 32],
    now_ms: u64,
    window_ms: u64,
) -> bool {
    seen.retain(|_, ts| now_ms.saturating_sub(*ts) <= window_ms);
    if seen.contains_key(&hash) {
        return true;
    }
    seen.insert(hash, now_ms);
    false
}

fn peer_clipboard_hash_duplicate(
    seen: &mut HashMap<[u8; 32], u64>,
    hash: [u8; 32],
    now_ms: u64,
    window_ms: u64,
) -> bool {
    clipboard_hash_duplicate(seen, hash, now_ms, window_ms)
}

fn local_clipboard_hash_duplicate(
    seen: &mut HashMap<[u8; 32], u64>,
    hash: [u8; 32],
    now_ms: u64,
    window_ms: u64,
) -> bool {
    clipboard_hash_duplicate(seen, hash, now_ms, window_ms)
}

/// 手机回写剪贴板后的自回环守卫：在时间窗口内命中同一内容哈希时抑制本机采集。
fn echo_guard_active(guard: Option<&ClipGuard>, hash: [u8; 32], now: Instant, window: Duration) -> bool {
    guard
        .map(|guard| guard.hash == hash && now.duration_since(guard.at) < window)
        .unwrap_or(false)
}

/// Only an actively running transfer keeps the PC awake. Paused transfers have
/// no traffic and may stay paused indefinitely, so counting them as busy would
/// stop the transfer stay-awake request from ever timing out; browse activity
/// is governed by the frontend's explicit `browsing` flag.
fn transfer_keeps_awake(state: TransferState) -> bool {
    state == TransferState::Active
}

pub struct AppState {
    pub settings: Mutex<Settings>,
    pub core: Mutex<Option<Arc<AirLoomCore>>>,
    pub feed: Mutex<VecDeque<FeedItem>>,
    pub feed_loaded: AtomicBool,
    pub history: Mutex<Vec<TransferRecord>>,
    pub history_loaded: AtomicBool,
    pub icon_cache: Mutex<HashMap<String, String>>,
    /// 文件选择框与系统拖拽显式授权的本地路径白名单。
    pub authorized_paths: Mutex<HashSet<PathBuf>>,
    pub power: Arc<PowerManager>,
    pub browse_active: Arc<AtomicBool>,
    clip_guard: Mutex<Option<ClipGuard>>,
    /// Serialises remote clipboard de-duplication with the matching feed push.
    peer_clipboard_lock: Mutex<()>,
    /// Text hashes accepted from the peer within the short duplicate window.
    recent_peer_clipboard: Mutex<HashMap<[u8; 32], u64>>,
    /// 本机采集剪贴板内容哈希的短窗口去重记录。
    recent_local_clipboard: Mutex<HashMap<[u8; 32], u64>>,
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
            authorized_paths: Mutex::new(HashSet::new()),
            power,
            browse_active: Arc::new(AtomicBool::new(false)),
            clip_guard: Mutex::new(None),
            peer_clipboard_lock: Mutex::new(()),
            recent_peer_clipboard: Mutex::new(HashMap::new()),
            recent_local_clipboard: Mutex::new(HashMap::new()),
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
        let guard = self.clip_guard.lock().unwrap();
        echo_guard_active(guard.as_ref(), hash, Instant::now(), Duration::from_secs(3))
    }

    /// True when this exact local clipboard content hash was already captured
    /// inside the short duplicate window.
    fn is_duplicate_local_clipboard(&self, hash: [u8; 32]) -> bool {
        let now_ms = feed::now_ms();
        let mut seen = self.recent_local_clipboard.lock().unwrap();
        local_clipboard_hash_duplicate(
            &mut seen,
            hash,
            now_ms,
            LOCAL_CLIPBOARD_DEDUPE_WINDOW_MS,
        )
    }

    /// True when the newest peer card carries the same text within the window,
    /// or when that same text was accepted within the window even if another
    /// item was inserted between the two deliveries. A later copy after the
    /// window is still accepted.
    fn is_duplicate_peer_clipboard(&self, text: &str) -> bool {
        let now_ms = feed::now_ms();
        {
            let feed = self.feed.lock().unwrap();
            if peer_clipboard_duplicate(&feed, text, now_ms, PEER_CLIPBOARD_DEDUPE_WINDOW_MS) {
                return true;
            }
        }
        let hash = ClipContent::Text(text.to_string()).hash();
        let mut seen = self.recent_peer_clipboard.lock().unwrap();
        peer_clipboard_hash_duplicate(
            &mut seen,
            hash,
            now_ms,
            PEER_CLIPBOARD_DEDUPE_WINDOW_MS,
        )
    }

    pub fn update_power_busy(&self) {
        let active_transfer = self
            .core()
            .map(|core| {
                core.transfers()
                    .iter()
                    .any(|transfer| transfer_keeps_awake(transfer.state))
            })
            .unwrap_or(false);
        let browsing = self.browse_active.load(Ordering::Relaxed);
        self.power.set_busy(active_transfer || browsing);
    }
}

/// Clears stale near-field state after an OS network, power-resume, session
/// unlock or Wi-Fi Direct event, then asks the core to refresh interfaces and
/// policy and to redial iroh.
///
/// `reset_wfd` also tears down an active Wi-Fi Direct tunnel. WFD setup
/// callbacks pass `false`: the adapter address change caused by that setup must
/// not cancel the setup itself; only the stale LAN tunnel is cleared.
pub fn refresh_after_network_event(app: &AppHandle, reset_wfd: bool) {
    let Some(core) = app.state::<AppState>().core() else {
        return;
    };
    if core.is_shutdown() {
        return;
    }
    // 只清理陈旧的 LAN 链路：热点重复地址广播/次要接口变化不能拆掉
    // 已经健康可用的同对端连接，避免状态在「局域网」与「蓝牙」间跳变。
    core.reset_stale_lan_connection();
    if reset_wfd {
        core.wfd_force_reset();
    }
    core.trigger_iroh_reconnect();
    tauri::async_runtime::spawn(async move {
        core.notify_network_change().await;
    });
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

/// Process-wide serialization for every settings mutation and for the whole
/// settings→core-restart transaction. It is a tokio mutex because the save
/// command awaits `AirLoomCore::shutdown` / `start` while holding it; no std
/// mutex is ever held across an await.
static SETTINGS_FLOW: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Acquire the settings/core lifecycle lock. Hold the returned guard for the
/// whole logical operation (for `save_settings`: persist, compare, shutdown,
/// start, publish), never just around one file write. The lock is acquired
/// before entering `spawn_blocking`, so blocking work is serialized too.
pub async fn lock_settings_flow() -> tokio::sync::MutexGuard<'static, ()> {
    SETTINGS_FLOW.lock().await
}

/// Pure diff used by the save transaction: which side effects depend on the
/// change, and does the core have to restart for the new snapshot?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SettingsChangePlan {
    pub restart: bool,
    pub context_menu_changed: bool,
    pub hotkey_changed: bool,
}

impl SettingsChangePlan {
    pub(crate) fn between(previous: &Settings, next: &Settings) -> Self {
        let restart = previous.roots.len() != next.roots.len()
            || previous
                .roots
                .iter()
                .zip(next.roots.iter())
                .any(|(a, b)| a.path != b.path)
            || previous.relay != next.relay
            || previous.save_dir != next.save_dir;
        Self {
            restart,
            context_menu_changed: previous.context_menu != next.context_menu,
            hotkey_changed: previous.hotkey != next.hotkey,
        }
    }
}

/// Phases of one `save_settings` transaction. The persisted marker is set only
/// after the file write succeeded; core-restarted only after the replacement
/// core actually started; published only after the in-memory settings and
/// side effects were committed. A failed restart must roll back to the old
/// snapshot and can never reach Published.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsSaveStage {
    Prepared,
    Persisted,
    CoreRestarted,
    Published,
    RolledBack,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SettingsSaveTxn {
    restart: bool,
    stage: SettingsSaveStage,
}

impl SettingsSaveTxn {
    pub(crate) fn new(restart: bool) -> Self {
        Self {
            restart,
            stage: SettingsSaveStage::Prepared,
        }
    }

    fn require(&self, expected: SettingsSaveStage) -> Result<(), String> {
        if self.stage == expected {
            Ok(())
        } else {
            Err(format!(
                "settings transaction: {:?} -> not allowed from {:?}",
                expected, self.stage
            ))
        }
    }

    pub(crate) fn persisted(&mut self) -> Result<(), String> {
        self.require(SettingsSaveStage::Prepared)?;
        self.stage = SettingsSaveStage::Persisted;
        Ok(())
    }

    pub(crate) fn core_restarted(&mut self) -> Result<(), String> {
        if !self.restart {
            return Err("settings transaction: core restart not planned".to_string());
        }
        self.require(SettingsSaveStage::Persisted)?;
        self.stage = SettingsSaveStage::CoreRestarted;
        Ok(())
    }

    pub(crate) fn rolled_back(&mut self) -> Result<(), String> {
        if !self.restart {
            return Err("settings transaction: rollback not planned".to_string());
        }
        self.require(SettingsSaveStage::Persisted)?;
        self.stage = SettingsSaveStage::RolledBack;
        Ok(())
    }

    pub(crate) fn published(&mut self) -> Result<(), String> {
        if self.restart {
            self.require(SettingsSaveStage::CoreRestarted)?;
        } else {
            self.require(SettingsSaveStage::Persisted)?;
        }
        self.stage = SettingsSaveStage::Published;
        Ok(())
    }

    pub(crate) fn failed(&mut self) -> Result<(), String> {
        if matches!(
            self.stage,
            SettingsSaveStage::Published | SettingsSaveStage::RolledBack | SettingsSaveStage::Failed
        ) {
            return Err(format!(
                "settings transaction: cannot fail from {:?}",
                self.stage
            ));
        }
        self.stage = SettingsSaveStage::Failed;
        Ok(())
    }
}

/// Validate that a candidate snapshot can produce a core configuration before
/// the persisted file or the running core is touched.
pub(crate) fn validate_core_settings(settings: &Settings) -> Result<(), String> {
    build_core_config(settings).map(|_| ())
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

/// Start a core from the *explicitly supplied* snapshot. The caller must hold
/// the settings flow lock. `state.core` is published only after start,
/// callbacks and transport flags all succeeded, so a failed start can never
/// leave a half-initialised `Some(core)` in the shared state.
async fn start_core_with_settings(
    app: &AppHandle,
    settings: &Settings,
) -> Result<Arc<AirLoomCore>, String> {
    clean_outbox_dir();
    let state = app.state::<AppState>();
    let config = build_core_config(settings)?;
    let core = AirLoomCore::start(config)
        .await
        .map_err(|err| err.to_string())?;
    core.set_callbacks(Arc::new(DesktopCallbacks {
        app: app.clone(),
        iroh_was_online: AtomicBool::new(false),
        batch_latest: Mutex::new(None),
    }));
    core.set_allow_mobile_data(settings.allow_mobile_data_transfers);
    *state.core.lock().unwrap_or_else(|e| e.into_inner()) = Some(core.clone());
    let _ = app.emit("core-ready", ());
    Ok(core)
}

/// Startup entry point used by `main`: serialized with settings saves and
/// restarts so a booting core cannot race a replacement.
pub async fn start_core(app: &AppHandle) -> Result<Arc<AirLoomCore>, String> {
    let _flow = lock_settings_flow().await;
    let state = app.state::<AppState>();
    let settings = state.settings();
    start_core_with_settings(app, &settings).await
}

/// Shut the current core down (if any) and start one from `settings`. The
/// caller must pass the flow-lock guard, which proves the whole
/// shutdown→start→publish sequence is serialized with every other caller.
/// If starting fails, `state.core` stays `None` (a dead core is never left
/// published as live); the caller is responsible for restoring the previous
/// snapshot/core.
pub(crate) async fn restart_core_with_settings(
    _flow: &tokio::sync::MutexGuard<'_, ()>,
    app: &AppHandle,
    settings: &Settings,
) -> Result<(), String> {
    let old = {
        let state = app.state::<AppState>();
        let mut core = state.core.lock().unwrap_or_else(|e| e.into_inner());
        core.take()
    };
    if let Some(old) = old {
        old.shutdown().await;
    }
    start_core_with_settings(app, settings).await.map(|_| ())
}

/// Restart using the latest committed settings. Serialized with `start_core`
/// and `save_settings` through the same process-level tokio mutex.
#[allow(dead_code)]
pub async fn restart_core(app: &AppHandle) -> Result<(), String> {
    let flow = lock_settings_flow().await;
    let settings = app.state::<AppState>().settings();
    restart_core_with_settings(&flow, app, &settings).await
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
    let hash = content.hash();
    if state.applied_recently(hash) {
        return;
    }
    if state.is_duplicate_local_clipboard(hash) {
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
            Ok(_) => match content {
                ClipContent::Text(text) => feed::push(
                    &app,
                    FeedItem {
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
                ),
                ClipContent::Image { png, .. } => {
                    feed::push_clipboard_image(&app, &png, "图片 · 本机", "local", None);
                }
            },
            Err(err) => toast(&app, "error", format!("剪贴板发送失败：{err}")),
        }
    });
}

struct DesktopCallbacks {
    app: AppHandle,
    /// Any near-field or iroh session coming online wakes the Bluetooth
    /// hot-standby dial, so LAN and Bluetooth stay online together.
    iroh_was_online: AtomicBool,
    /// Latest valid text of the in-flight offline-queue replay. It is written
    /// to the Windows clipboard only on the final chunk; every item still goes
    /// into history.
    batch_latest: Mutex<Option<String>>,
}

impl CoreCallbacks for DesktopCallbacks {
    fn on_peer_state(&self, peer: Option<PeerSnapshot>) {
        let _ = self.app.emit("peer-state", &peer);
        let iroh_now = peer.as_ref().is_some_and(|p| p.online);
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
        if state.settings().auto_clipboard {
            // Arm the self-echo guard before the clipboard changes so the
            // monitor thread can never observe our own write ahead of it.
            state.remember_applied(ClipContent::Text(text.clone()).hash());
            let _ = crate::clipboard_win::write_text(&text);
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

    fn on_clipboard_batch_chunk(&self, texts: Vec<String>, final_chunk: bool) {
        let state = self.app.state::<AppState>();
        let _dedupe_guard = state.peer_clipboard_lock.lock().unwrap();
        feed::ensure_loaded(&self.app);
        let mut latest = None;
        for text in texts {
            if text.is_empty() {
                continue;
            }
            if state.is_duplicate_peer_clipboard(&text) {
                continue;
            }
            latest = Some(text.clone());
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
        if let Some(text) = latest {
            *self.batch_latest.lock().unwrap() = Some(text);
        }
        if final_chunk {
            let latest = self.batch_latest.lock().unwrap().take();
            if let Some(text) = latest {
                if state.settings().auto_clipboard {
                    state.remember_applied(ClipContent::Text(text.clone()).hash());
                    let _ = crate::clipboard_win::write_text(&text);
                }
            }
        }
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
        let images = feed::collect_notification_images(
            notification
                .images
                .iter()
                .map(|image| {
                    (
                        image.data_base64.as_str(),
                        image.mime.as_str(),
                        image.width,
                        image.height,
                    )
                }),
        );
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
        let settings = state.settings();
        if settings.receive_notifications
            && !(settings.notify_dnd_fullscreen
                && crate::fullscreen::is_fullscreen_or_game_active())
        {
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
        let title = match target {
            ImageTarget::Clipboard => {
                if state.settings().auto_clipboard {
                    // Hash the exact canonical PNG `write_image` publishes before
                    // the clipboard changes, then write. The own exclusion marker
                    // plus this guard suppress any local re-capture echo.
                    if let Ok(png) = crate::clipboard_win::canonical_png(&bytes) {
                        state.remember_applied(
                            ClipContent::Image {
                                png,
                                source: format,
                            }
                            .hash(),
                        );
                        let _ = crate::clipboard_win::write_image(&bytes);
                    }
                }
                "图片 · 手机"
            }
            ImageTarget::SaveFile => "原图已保存",
        };
        feed::push_clipboard_image(&self.app, &bytes, title, "peer", saved_path);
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
            if let Some(core) = self.app.state::<AppState>().core() {
                core.bt_note_io_failure();
            }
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
        // WFD setup changes the adapter address; clear any stale LAN state and
        // ask the core to re-evaluate, but keep the WFD attempt alive (a full
        // near-field reset here would cancel the setup that just started).
        refresh_after_network_event(&self.app, false);
        crate::nearby::prepare_from_peer(&self.app);
    }

    fn on_wifi_direct_stop(&self, reason: String) {
        crate::nearby::stop_from_core(&reason);
        refresh_after_network_event(&self.app, true);
    }

    fn on_wifi_direct_peer_abort(&self, reason: String) {
        crate::nearby::peer_abort(&reason);
        refresh_after_network_event(&self.app, true);
    }

    fn on_wifi_direct_offer(&self, offer: WifiDirectOffer) {
        // The phone is the group owner: join its group as a client. The actual
        // WLAN switch/dial/handshake runs on a worker thread inside nearby.
        crate::nearby::join_from_core(&self.app, &offer);
    }

    fn on_wfd_waiting(&self, waiting: bool) {
        let _ = self.app.emit("wfd-waiting", waiting);
    }

    fn on_wfd_hash_activity(&self) {
        // Desktop relies on its WFD peer/watchdog polling; only Android needs
        // to renew its in-process 15s idle timer during a long local hash.
    }

    fn on_bt_wake(&self) {
        crate::bluetooth::on_bt_wake(&self.app);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        echo_guard_active, local_clipboard_hash_duplicate, peer_clipboard_duplicate,
        peer_clipboard_hash_duplicate, transfer_keeps_awake, ClipGuard, SettingsChangePlan,
        SettingsSaveStage, SettingsSaveTxn,
    };
    use crate::feed::FeedItem;
    use crate::settings::{RootSetting, Settings};
    use airloom_core::TransferState;
    use std::collections::VecDeque;

    #[test]
    fn paused_and_finished_transfers_do_not_keep_power_busy() {
        assert!(transfer_keeps_awake(TransferState::Active));
        assert!(!transfer_keeps_awake(TransferState::Paused));
        assert!(!transfer_keeps_awake(TransferState::Completed));
        assert!(!transfer_keeps_awake(TransferState::Failed));
        assert!(!transfer_keeps_awake(TransferState::Cancelled));
    }

    fn peer_card(ts: u64, text: &str) -> FeedItem {
        FeedItem {
            ts,
            kind: "clipboard".into(),
            text: Some(text.into()),
            source: "peer".into(),
            ..Default::default()
        }
    }

    #[test]
    fn duplicate_peer_clipboard_checks_newest_card_and_window() {
        let mut feed = VecDeque::new();
        feed.push_back(peer_card(1_000, "same"));
        assert!(peer_clipboard_duplicate(&feed, "same", 2_000, 3_000));
        assert!(!peer_clipboard_duplicate(&feed, "same", 5_000, 3_000));
        assert!(!peer_clipboard_duplicate(&feed, "other", 2_000, 3_000));

        feed.push_back(peer_card(1_500, "other"));
        assert!(!peer_clipboard_duplicate(&feed, "same", 2_000, 3_000));
        assert!(peer_clipboard_duplicate(&feed, "other", 2_000, 3_000));
    }

    #[test]
    fn duplicate_peer_clipboard_ignores_local_and_non_clipboard_cards() {
        let mut feed = VecDeque::new();
        feed.push_back(FeedItem {
            ts: 1_000,
            kind: "clipboard".into(),
            text: Some("same".into()),
            source: "local".into(),
            ..Default::default()
        });
        feed.push_back(FeedItem {
            ts: 1_100,
            kind: "notification".into(),
            text: Some("same".into()),
            source: "peer".into(),
            ..Default::default()
        });
        assert!(!peer_clipboard_duplicate(&feed, "same", 1_200, 3_000));
    }

    #[test]
    fn short_window_text_hash_blocks_repeated_text_even_when_interleaved() {
        let mut seen = std::collections::HashMap::new();
        let first = [1u8; 32];
        let second = [2u8; 32];
        assert!(!peer_clipboard_hash_duplicate(&mut seen, first, 1_000, 5_000));
        assert!(peer_clipboard_hash_duplicate(&mut seen, first, 3_000, 5_000));
        assert!(!peer_clipboard_hash_duplicate(&mut seen, second, 3_500, 5_000));
        assert!(peer_clipboard_hash_duplicate(&mut seen, first, 4_000, 5_000));
        assert!(!peer_clipboard_hash_duplicate(&mut seen, first, 7_000, 5_000));
    }

    #[test]
    fn local_clipboard_hash_dedupe_suppresses_duplicate_capture_but_allows_later_copy() {
        let mut seen = std::collections::HashMap::new();
        let image = [7u8; 32];
        let other = [8u8; 32];
        assert!(!local_clipboard_hash_duplicate(
            &mut seen,
            image,
            1_000,
            1_500
        ));
        assert!(local_clipboard_hash_duplicate(
            &mut seen,
            image,
            1_400,
            1_500
        ));
        assert!(!local_clipboard_hash_duplicate(
            &mut seen,
            other,
            1_600,
            1_500
        ));
        // 窗口过期后主动再次复制同一张图片可以重新生成记录。
        assert!(!local_clipboard_hash_duplicate(
            &mut seen,
            image,
            3_000,
            1_500
        ));
    }

    #[test]
    fn echo_guard_suppresses_only_matching_hash_within_window() {
        let start = std::time::Instant::now();
        let hash = [3u8; 32];
        let other = [4u8; 32];
        let guard = ClipGuard {
            hash,
            at: start,
        };
        assert!(echo_guard_active(
            Some(&guard),
            hash,
            start + std::time::Duration::from_millis(500),
            std::time::Duration::from_secs(3)
        ));
        assert!(!echo_guard_active(
            Some(&guard),
            other,
            start + std::time::Duration::from_millis(500),
            std::time::Duration::from_secs(3)
        ));
        assert!(!echo_guard_active(
            Some(&guard),
            hash,
            start + std::time::Duration::from_secs(4),
            std::time::Duration::from_secs(3)
        ));
        assert!(!echo_guard_active(
            None,
            hash,
            start + std::time::Duration::from_millis(100),
            std::time::Duration::from_secs(3)
        ));
    }

    #[test]
    fn settings_plan_restarts_only_for_roots_paths_relay_and_save_dir() {
        let previous = Settings::default();
        let mut next = previous.clone();
        assert_eq!(
            SettingsChangePlan::between(&previous, &next),
            SettingsChangePlan {
                restart: false,
                context_menu_changed: false,
                hotkey_changed: false,
            }
        );

        // Fields the running core consumes live (or not at all) need no
        // shutdown/start transaction.
        next.auto_clipboard = !next.auto_clipboard;
        next.transfer_timeout_secs = 1800;
        next.device_name = "Another name".into();
        next.allow_mobile_data_transfers = !next.allow_mobile_data_transfers;
        assert!(!SettingsChangePlan::between(&previous, &next).restart);

        // Root additions, root path changes, relay and save_dir each restart.
        let with_roots = Settings {
            roots: vec![RootSetting {
                label: "Docs".into(),
                path: "C:\\Docs".into(),
            }],
            ..previous.clone()
        };
        assert!(SettingsChangePlan::between(&previous, &with_roots).restart);
        let renamed_root = Settings {
            roots: vec![RootSetting {
                label: "Renamed".into(),
                path: "C:\\Docs".into(),
            }],
            ..previous.clone()
        };
        assert!(!SettingsChangePlan::between(&with_roots, &renamed_root).restart);
        let moved_root = Settings {
            roots: vec![RootSetting {
                label: "Docs".into(),
                path: "D:\\Docs".into(),
            }],
            ..with_roots.clone()
        };
        assert!(SettingsChangePlan::between(&with_roots, &moved_root).restart);
        let two_roots = Settings {
            roots: vec![
                RootSetting {
                    label: "Docs".into(),
                    path: "C:\\Docs".into(),
                },
                RootSetting {
                    label: "Other".into(),
                    path: "C:\\Other".into(),
                },
            ],
            ..previous.clone()
        };
        assert!(SettingsChangePlan::between(&with_roots, &two_roots).restart);
        assert!(SettingsChangePlan::between(&previous, &Settings {
            relay: "https://relay.example".into(),
            ..previous.clone()
        })
        .restart);
        assert!(SettingsChangePlan::between(&previous, &Settings {
            save_dir: "D:\\AirLoom".into(),
            ..previous.clone()
        })
        .restart);
    }

    #[test]
    fn settings_plan_tracks_only_context_menu_and_hotkey_side_effects() {
        let previous = Settings::default();
        let mut next = previous.clone();
        next.context_menu = !previous.context_menu;
        let plan = SettingsChangePlan::between(&previous, &next);
        assert!(plan.context_menu_changed);
        assert!(!plan.hotkey_changed);
        assert!(!plan.restart);

        let mut next = previous.clone();
        next.hotkey = "Ctrl+Alt+B".into();
        let plan = SettingsChangePlan::between(&previous, &next);
        assert!(plan.hotkey_changed);
        assert!(!plan.context_menu_changed);
        assert!(!plan.restart);
    }

    #[test]
    fn settings_transaction_can_only_publish_after_required_stages() {
        let mut txn = SettingsSaveTxn::new(true);
        assert_eq!(txn.stage, SettingsSaveStage::Prepared);
        // A restart transaction cannot skip persistence, restart or rollback
        // bookkeeping, and cannot publish before the replacement core started.
        assert!(txn.core_restarted().is_err());
        assert!(txn.rolled_back().is_err());
        assert!(txn.published().is_err());
        txn.persisted().unwrap();
        assert_eq!(txn.stage, SettingsSaveStage::Persisted);
        assert!(txn.persisted().is_err());
        assert!(txn.published().is_err());
        txn.core_restarted().unwrap();
        assert_eq!(txn.stage, SettingsSaveStage::CoreRestarted);
        assert!(txn.core_restarted().is_err());
        assert!(txn.rolled_back().is_err());
        txn.published().unwrap();
        assert_eq!(txn.stage, SettingsSaveStage::Published);
        // Published is terminal: neither failure nor rollback may undo it.
        assert!(txn.failed().is_err());
        assert!(txn.rolled_back().is_err());

        // Failed replacement core: persisted -> rolled back, never published.
        let mut rolled_back = SettingsSaveTxn::new(true);
        rolled_back.persisted().unwrap();
        rolled_back.rolled_back().unwrap();
        assert_eq!(rolled_back.stage, SettingsSaveStage::RolledBack);
        assert!(rolled_back.published().is_err());
        assert!(rolled_back.core_restarted().is_err());
        assert!(rolled_back.failed().is_err());

        // Rollback failure: persisted -> failed, never published either.
        let mut failed = SettingsSaveTxn::new(true);
        failed.persisted().unwrap();
        failed.failed().unwrap();
        assert_eq!(failed.stage, SettingsSaveStage::Failed);
        assert!(failed.published().is_err());
        assert!(failed.rolled_back().is_err());
        assert!(failed.core_restarted().is_err());

        // Failure before persistence is representable and terminal.
        let mut early_failure = SettingsSaveTxn::new(true);
        early_failure.failed().unwrap();
        assert!(early_failure.persisted().is_err());
    }

    #[test]
    fn settings_transaction_without_restart_publishes_after_persist_only() {
        let mut txn = SettingsSaveTxn::new(false);
        assert!(txn.core_restarted().is_err());
        assert!(txn.rolled_back().is_err());
        assert!(txn.published().is_err());
        txn.persisted().unwrap();
        txn.published().unwrap();
        assert_eq!(txn.stage, SettingsSaveStage::Published);
        assert!(txn.failed().is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn settings_flow_lock_serializes_whole_transactions_across_awaits() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};
        use std::time::Duration;

        let active = Arc::new(AtomicBool::new(false));
        let active_count = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let events = Arc::new(Mutex::new(Vec::<String>::new()));
        let mut tasks = Vec::new();
        for id in 0..6 {
            let active = Arc::clone(&active);
            let active_count = Arc::clone(&active_count);
            let max_active = Arc::clone(&max_active);
            let events = Arc::clone(&events);
            tasks.push(tokio::spawn(async move {
                // Stands in for one whole save transaction: persist, then
                // await the old core's shutdown and the new core's start.
                let guard = super::lock_settings_flow().await;
                assert!(
                    !active.swap(true, Ordering::SeqCst),
                    "two settings transactions overlapped"
                );
                let count = active_count.fetch_add(1, Ordering::SeqCst) + 1;
                max_active.fetch_max(count, Ordering::SeqCst);
                events.lock().unwrap().push(format!("enter {id}"));
                tokio::time::sleep(Duration::from_millis(15)).await;
                tokio::task::yield_now().await;
                events.lock().unwrap().push(format!("exit {id}"));
                active.store(false, Ordering::SeqCst);
                active_count.fetch_sub(1, Ordering::SeqCst);
                drop(guard);
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
        assert_eq!(max_active.load(Ordering::SeqCst), 1);
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 12);
        let mut seen = std::collections::BTreeSet::new();
        for pair in events.chunks(2) {
            let enter: Vec<&str> = pair[0].split_whitespace().collect();
            let exit: Vec<&str> = pair[1].split_whitespace().collect();
            assert_eq!(enter[0], "enter");
            assert_eq!(exit[0], "exit");
            assert_eq!(enter[1], exit[1], "one transaction must not interleave");
            seen.insert(enter[1].to_string());
        }
        assert_eq!(seen.len(), 6);
    }
}
