//! UniFFI surface for the Android (Kotlin) host.
//!
//! The Kotlin layer gets an `AirLoomClient` object, a foreign-implemented
//! `AirLoomCallbacks` interface, async methods (generated as `suspend fun`), and
//! a single rich error enum. Everything is a thin conversion on top of
//! [`crate::node::AirLoomCore`]; the core stays UI-agnostic.

use std::any::Any;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;

use crate::error::CoreError;
use crate::node::{
    AirLoomCore, CoreCallbacks, CoreConfig, PeerSnapshot, RelaySetting, StatusSnapshot,
    TransferDirection, TransferState, TransferUpdate,
};
use crate::pairing::{PairingPayload, TrustedPeer, DEFAULT_CODE_TTL};
use crate::protocol::{
    now_ms, ClipboardBatchItem, FileEntry, ImageTarget, NotificationImage, NotificationMsg,
    TransferAction, WfdSignalKind,
};
use crate::transport::{ChannelKind, WifiDirectOffer};

/// Errors crossing the FFI boundary (rich errors in Kotlin: `FfiException`).
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum FfiError {
    #[error("{msg}")]
    Core { msg: String },
}

impl From<CoreError> for FfiError {
    fn from(err: CoreError) -> Self {
        FfiError::Core {
            msg: err.to_string(),
        }
    }
}

impl From<std::io::Error> for FfiError {
    fn from(err: std::io::Error) -> Self {
        FfiError::Core {
            msg: format!("i/o: {err}"),
        }
    }
}

/// A whitelisted directory exposed to the peer.
#[derive(Clone, Debug, uniffi::Record)]
pub struct FfiRoot {
    pub id: String,
    pub path: String,
}

/// A directory exposed by the *remote* peer.
#[derive(Clone, Debug, uniffi::Record)]
pub struct FfiRemoteRoot {
    pub id: String,
    pub label: String,
}

/// Construction parameters for [`AirLoomClient`].
#[derive(Clone, Debug, uniffi::Record)]
pub struct FfiConfig {
    /// Where identity keys, trust list and the diagnostic ring buffer live.
    pub data_dir: String,
    /// Friendly name shown on the peer's top bar.
    pub device_name: String,
    /// Directories the peer may browse (id + absolute path).
    pub roots: Vec<FfiRoot>,
    /// Optional custom iroh relay URLs. `None` uses the public default relay.
    pub relay_urls: Option<Vec<String>>,
    /// Where received files are written; defaults to `<data_dir>/received`.
    pub output_dir: Option<String>,
}

impl FfiConfig {
    fn into_core(self) -> Result<CoreConfig, FfiError> {
        let mut config = CoreConfig::new(self.data_dir, self.device_name);
        let roots: Vec<(String, std::path::PathBuf)> = self
            .roots
            .into_iter()
            .map(|root| (root.id, std::path::PathBuf::from(root.path)))
            .collect();
        if !roots.is_empty() {
            config = config.with_roots(roots);
        }
        if let Some(urls) = self.relay_urls {
            config = config.with_relay(RelaySetting::Custom(urls));
        }
        if let Some(dir) = self.output_dir {
            config = config.with_output_dir(dir);
        }
        Ok(config)
    }
}

/// One entry of a remote directory listing.
#[derive(Clone, Debug, uniffi::Record)]
pub struct FfiEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_ms: u64,
    pub is_image: bool,
}

/// 远程文本片段预览结果。
#[derive(Clone, Debug, uniffi::Record)]
pub struct FfiTextPreview {
    pub text: String,
    pub truncated: bool,
    pub total_size: u64,
}

/// 远程图片轻量预览结果。
#[derive(Clone, Debug, uniffi::Record)]
pub struct FfiImagePreview {
    pub mime: String,
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

impl From<FileEntry> for FfiEntry {
    fn from(entry: FileEntry) -> Self {
        FfiEntry {
            name: entry.name,
            is_dir: entry.is_dir,
            size: entry.size,
            modified_ms: entry.modified_ms,
            is_image: entry.is_image,
        }
    }
}

/// UI-facing peer state: paired/online/standby plus the channel label.
#[derive(Clone, Debug, uniffi::Record)]
pub struct FfiPeer {
    pub node_id: String,
    pub device_name: String,
    pub online: bool,
    pub channel: String,
    pub channel_label: String,
    pub short_id: String,
}

/// One persisted offline-queue entry replayed over the active channel.
#[derive(Clone, Debug, uniffi::Record)]
pub struct FfiClipboardItem {
    pub msg_id: String,
    pub text: String,
}

impl From<FfiClipboardItem> for ClipboardBatchItem {
    fn from(item: FfiClipboardItem) -> Self {
        ClipboardBatchItem {
            msg_id: item.msg_id,
            text: item.text,
        }
    }
}

fn channel_str(channel: ChannelKind) -> String {
    match channel {
        ChannelKind::Lan => "lan",
        ChannelKind::LocalLan => "lan",
        ChannelKind::Bluetooth => "bluetooth",
        ChannelKind::WifiDirect => "wifi_direct",
        ChannelKind::RemoteP2p => "remote_p2p",
        ChannelKind::Relay => "relay",
        ChannelKind::Standby => "standby",
    }
    .to_string()
}

fn short_node_id(node_id: &str) -> String {
    node_id.chars().take(8).collect()
}

impl From<PeerSnapshot> for FfiPeer {
    fn from(peer: PeerSnapshot) -> Self {
        FfiPeer {
            short_id: short_node_id(&peer.node_id),
            channel: channel_str(peer.channel),
            node_id: peer.node_id,
            device_name: peer.device_name,
            online: peer.online,
            channel_label: peer.channel_label,
        }
    }
}

/// Ephemeral Wi-Fi Direct credentials published by the Windows host and
/// delivered to Android over the BLE control link.
#[derive(Clone, Debug, uniffi::Record)]
pub struct FfiWifiDirectOffer {
    pub ssid: String,
    pub passphrase: String,
    pub host_ip: String,
    pub port: u16,
    pub token: String,
    pub expires_ms: u64,
    pub frequency_mhz: u32,
    pub bssid: Option<String>,
}

impl From<WifiDirectOffer> for FfiWifiDirectOffer {
    fn from(offer: WifiDirectOffer) -> Self {
        FfiWifiDirectOffer {
            ssid: offer.ssid,
            passphrase: offer.passphrase,
            host_ip: offer.host_ip,
            port: offer.port,
            token: offer.token,
            expires_ms: offer.expires_ms,
            frequency_mhz: offer.frequency_mhz,
            bssid: offer.bssid,
        }
    }
}

impl From<FfiWifiDirectOffer> for WifiDirectOffer {
    fn from(offer: FfiWifiDirectOffer) -> Self {
        WifiDirectOffer {
            ssid: offer.ssid,
            passphrase: offer.passphrase,
            host_ip: offer.host_ip,
            port: offer.port,
            token: offer.token,
            expires_ms: offer.expires_ms,
            frequency_mhz: offer.frequency_mhz,
            bssid: offer.bssid,
        }
    }
}

/// Whole-node status for the settings screen and top bar.
#[derive(Clone, Debug, uniffi::Record)]
pub struct FfiStatus {
    pub local_id: String,
    pub device_name: String,
    pub channel: String,
    pub channel_label: String,
    pub peer: Option<FfiPeer>,
    pub trusted_peers: u32,
    pub relay_configured: bool,
    pub output_dir: String,
    pub ble_connected: bool,
    pub wifi_direct_active: bool,
    pub local_lan_online: bool,
    pub nearby_state: String,
}

impl From<StatusSnapshot> for FfiStatus {
    fn from(status: StatusSnapshot) -> Self {
        FfiStatus {
            channel: channel_str(status.channel),
            channel_label: status.channel_label,
            peer: status.peer.map(FfiPeer::from),
            trusted_peers: status.trusted_peers as u32,
            local_id: status.local_id,
            device_name: status.device_name,
            relay_configured: status.relay_configured,
            output_dir: status.output_dir,
            ble_connected: status.ble_connected,
            wifi_direct_active: status.wifi_direct_active,
            local_lan_online: status.local_lan_online,
            nearby_state: status.nearby_state,
        }
    }
}

/// A trusted peer row in settings.
#[derive(Clone, Debug, uniffi::Record)]
pub struct FfiTrustedPeer {
    pub node_id: String,
    pub device_name: String,
    pub paired_ms: u64,
    pub short_id: String,
}

impl From<TrustedPeer> for FfiTrustedPeer {
    fn from(peer: TrustedPeer) -> Self {
        FfiTrustedPeer {
            short_id: short_node_id(&peer.node_id),
            node_id: peer.node_id,
            device_name: peer.device_name,
            paired_ms: peer.paired_ms,
        }
    }
}

/// Pairing QR text plus the human-readable one-time code.
#[derive(Clone, Debug, uniffi::Record)]
pub struct FfiPairing {
    pub text: String,
    pub code: String,
    pub node_id: String,
    pub device_name: String,
    pub expires_at_ms: u64,
}

fn pairing_into_ffi(payload: PairingPayload) -> Result<FfiPairing, FfiError> {
    let text = payload.encode()?;
    Ok(FfiPairing {
        text,
        code: payload.pair_code,
        node_id: payload.node_id,
        device_name: payload.device_name,
        expires_at_ms: now_ms() + DEFAULT_CODE_TTL.as_millis() as u64,
    })
}

/// v2 QR scan payload: the QR text plus its code/name/expiry for display.
#[derive(Clone, Debug, uniffi::Record)]
pub struct FfiPairingScan {
    pub payload: String,
    pub code: String,
    pub name: String,
    pub expires_at_ms: u64,
}

/// Result of a successful pairing handshake.
#[derive(Clone, Debug, uniffi::Record)]
pub struct FfiPairResult {
    pub node_id: String,
    pub device_name: String,
    pub channel: String,
    pub channel_label: String,
    /// Classic-bluetooth MAC carried in the peer's QR payload, when present.
    pub bt_mac: Option<String>,
}

/// PC-side result of verifying the phone's Bluetooth pairing Proof: the
/// authenticated phone node id and the host-proof Confirm frame that must be
/// sent back before attaching BtLink.
#[derive(Clone, Debug, uniffi::Record)]
pub struct FfiBtPairAccept {
    pub peer_id: String,
    pub confirm_frame: Vec<u8>,
}

/// Transfer progress pushed to the host.
#[derive(Clone, Debug, uniffi::Record)]
pub struct FfiTransfer {
    pub transfer_id: String,
    pub direction: String,
    pub name: String,
    pub total: u64,
    pub transferred: u64,
    pub state: String,
    pub error: Option<String>,
    pub channel: Option<String>,
    pub saved_path: Option<String>,
    /// Sender stage while active: `hash`, `start`, `ack`, or `chunk`.
    pub phase: Option<String>,
}

impl From<TransferUpdate> for FfiTransfer {
    fn from(update: TransferUpdate) -> Self {
        FfiTransfer {
            transfer_id: update.transfer_id,
            direction: match update.direction {
                TransferDirection::Send => "send",
                TransferDirection::Receive => "receive",
            }
            .to_string(),
            state: match update.state {
                TransferState::Active => "active",
                TransferState::Paused => "paused",
                TransferState::Completed => "completed",
                TransferState::Failed => "failed",
                TransferState::Cancelled => "cancelled",
            }
            .to_string(),
            name: update.name,
            total: update.total,
            transferred: update.transferred,
            error: update.error,
            channel: update.channel,
            saved_path: update.saved_path,
            phase: update.phase,
        }
    }
}

/// Where a clipboard image should end up on the receiver.
#[derive(Clone, Copy, Debug, uniffi::Enum)]
pub enum FfiImageTarget {
    Clipboard,
    SaveFile,
}

impl From<FfiImageTarget> for ImageTarget {
    fn from(target: FfiImageTarget) -> Self {
        match target {
            FfiImageTarget::Clipboard => ImageTarget::Clipboard,
            FfiImageTarget::SaveFile => ImageTarget::SaveFile,
        }
    }
}

/// Local transfer controls.
#[derive(Clone, Copy, Debug, uniffi::Enum)]
pub enum FfiTransferAction {
    Pause,
    Resume,
    Cancel,
}

impl From<FfiTransferAction> for TransferAction {
    fn from(action: FfiTransferAction) -> Self {
        match action {
            FfiTransferAction::Pause => TransferAction::Pause,
            FfiTransferAction::Resume => TransferAction::Resume,
            FfiTransferAction::Cancel => TransferAction::Cancel,
        }
    }
}

/// One inline picture attached to a notification.
#[derive(Clone, Debug, uniffi::Record)]
pub struct FfiNotificationImage {
    /// `image/jpeg` or `image/png`.
    pub mime: String,
    pub width: u32,
    pub height: u32,
    /// Compressed image bytes.
    pub data: Vec<u8>,
}

/// Host callbacks. Implemented in Kotlin; invoked from core background tasks,
/// so implementations must marshal to the UI thread themselves.
#[uniffi::export(foreign)]
pub trait AirLoomCallbacks: Send + Sync {
    fn on_peer_state(&self, peer: Option<FfiPeer>);
    fn on_clipboard_text(&self, text: String);
    /// A replayed batch chunk from the peer. `final_chunk` marks the end of one
    /// ordered replay so the host can keep only the newest item in its clipboard.
    fn on_clipboard_batch(&self, texts: Vec<String>, final_chunk: bool);
    /// Message ids confirmed by the peer; the phone removes them from its queue.
    fn on_clipboard_ack(&self, msg_ids: Vec<String>);
    fn on_notification(
        &self,
        package: String,
        app_name: String,
        title: String,
        body: String,
        icon_png: Option<Vec<u8>>,
        images: Vec<FfiNotificationImage>,
        posted_ms: u64,
    );
    fn on_image(
        &self,
        target: FfiImageTarget,
        format: String,
        bytes: Vec<u8>,
        saved_path: Option<String>,
    );
    fn on_transfer(&self, update: FfiTransfer);
    /// Opaque GATT packet the phone must write to the host's write UUID.
    fn on_nearby_chunk(&self, data: Vec<u8>);
    /// Framed bytes the host must write to the authenticated RFCOMM stream.
    /// May be called several times per `bt_feed`; write them in order.
    fn on_bluetooth_bytes(&self, data: Vec<u8>);
    /// The RFCOMM link became authenticated (`true`) or was detached.
    /// uniffi forbids defaults on exported foreign-trait methods, so every
    /// host must implement both Bluetooth callbacks (empty bodies are fine).
    fn on_bluetooth_state(&self, connected: bool);
    /// Opaque bytes the platform must write to the authenticated WFD socket.
    fn on_wfd_chunk(&self, data: Vec<u8>);
    /// The peer asked this host to start its on-demand access point.
    fn on_wifi_direct_prepare(&self);
    /// Stop the local Wi-Fi Direct group/socket and restore the normal network.
    fn on_wifi_direct_stop(&self, reason: String);
    /// The peer aborted Wi-Fi Direct; tear down any local attempt.
    fn on_wifi_direct_peer_abort(&self, reason: String);
    /// Wi-Fi Direct credentials arrived over BLE.
    fn on_wifi_direct_offer(&self, offer: FfiWifiDirectOffer);
    /// True while a large transfer is waiting for Wi-Fi Direct setup.
    fn on_wfd_waiting(&self, waiting: bool);
    /// The sender's streaming file hash made real progress. The host renews
    /// its nearby-link idle lease synchronously; hash completion/cancellation
    /// stops the heartbeat without any further call.
    fn on_wfd_hash_activity(&self);
}

struct CallbackBridge {
    host: Arc<dyn AirLoomCallbacks>,
}

/// Log budget for host-callback panics: errors are valuable, but a broken
/// callback invoked for every packet must not turn into a disk-log flood.
const CALLBACK_PANIC_LOG_INTERVAL: Duration = Duration::from_secs(5);
const CALLBACK_PANIC_LOG_MAX_CHARS: usize = 512;

#[derive(Default)]
struct CallbackPanicLogState {
    last_log: Option<Instant>,
    suppressed: u64,
}

static CALLBACK_PANIC_LOG: Mutex<CallbackPanicLogState> = Mutex::new(CallbackPanicLogState {
    last_log: None,
    suppressed: 0,
});

fn panic_payload_message(payload: &(dyn Any + Send)) -> String {
    let raw = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("non-string panic payload");
    let mut message: String = raw.chars().take(CALLBACK_PANIC_LOG_MAX_CHARS).collect();
    if raw.chars().count() > CALLBACK_PANIC_LOG_MAX_CHARS {
        message.push_str("…");
    }
    message
}

fn log_callback_panic(name: &str, payload: &(dyn Any + Send)) {
    let now = Instant::now();
    let mut state = CALLBACK_PANIC_LOG
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if state
        .last_log
        .is_some_and(|last| now.duration_since(last) < CALLBACK_PANIC_LOG_INTERVAL)
    {
        state.suppressed = state.suppressed.saturating_add(1);
        return;
    }
    let suppressed = std::mem::take(&mut state.suppressed);
    state.last_log = Some(now);
    drop(state);
    let detail = panic_payload_message(payload);
    if suppressed > 0 {
        crate::log_error!(
            "callback",
            "host callback {name} panicked ({suppressed} previous callback panic log(s) suppressed): {detail}"
        );
    } else {
        crate::log_error!("callback", "host callback {name} panicked: {detail}");
    }
}

/// Runs a host-implemented callback behind a Rust unwind boundary.
///
/// UniFFI's `extern "C"` callback shims abort the process if a panic unwinds
/// through them. Swallowing the unwind here keeps a faulty Kotlin callback
/// from killing the core's transport/state tasks; the failure is logged with
/// rate limiting and the surrounding task continues normally.
fn invoke_callback<F: FnOnce()>(name: &'static str, callback: F) {
    if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(callback)) {
        log_callback_panic(name, payload.as_ref());
    }
}

impl CoreCallbacks for CallbackBridge {
    fn on_peer_state(&self, peer: Option<PeerSnapshot>) {
        invoke_callback("on_peer_state", || {
            self.host.on_peer_state(peer.map(FfiPeer::from));
        });
    }

    fn on_clipboard_text(&self, text: String) {
        invoke_callback("on_clipboard_text", || {
            self.host.on_clipboard_text(text);
        });
    }

    fn on_clipboard_batch(&self, texts: Vec<String>) {
        invoke_callback("on_clipboard_batch", || {
            self.host.on_clipboard_batch(texts, true);
        });
    }

    fn on_clipboard_batch_chunk(&self, texts: Vec<String>, final_chunk: bool) {
        invoke_callback("on_clipboard_batch", || {
            self.host.on_clipboard_batch(texts, final_chunk);
        });
    }

    fn on_clipboard_ack(&self, msg_ids: Vec<String>) {
        invoke_callback("on_clipboard_ack", || {
            self.host.on_clipboard_ack(msg_ids);
        });
    }

    fn on_notification(&self, notification: NotificationMsg) {
        let icon = notification
            .icon_png
            .as_deref()
            .and_then(|value| STANDARD.decode(value).ok());
        let images = notification
            .images
            .iter()
            .filter_map(|image| {
                STANDARD
                    .decode(&image.data_base64)
                    .ok()
                    .map(|data| FfiNotificationImage {
                        mime: image.mime.clone(),
                        width: image.width,
                        height: image.height,
                        data,
                    })
            })
            .collect();
        invoke_callback("on_notification", || {
            self.host.on_notification(
                notification.package,
                notification.app_name.unwrap_or_default(),
                notification.title,
                notification.body,
                icon,
                images,
                notification.posted_ms,
            );
        });
    }

    fn on_image(
        &self,
        target: ImageTarget,
        format: String,
        bytes: Vec<u8>,
        saved_path: Option<String>,
    ) {
        invoke_callback("on_image", || {
            let target = match target {
                ImageTarget::Clipboard => FfiImageTarget::Clipboard,
                ImageTarget::SaveFile => FfiImageTarget::SaveFile,
            };
            self.host.on_image(target, format, bytes, saved_path);
        });
    }

    fn on_transfer(&self, update: TransferUpdate) {
        invoke_callback("on_transfer", || {
            self.host.on_transfer(update.into());
        });
    }

    fn on_nearby_chunk(&self, data: Vec<u8>) {
        invoke_callback("on_nearby_chunk", || {
            self.host.on_nearby_chunk(data);
        });
    }

    fn on_bluetooth_bytes(&self, data: Vec<u8>) {
        invoke_callback("on_bluetooth_bytes", || {
            self.host.on_bluetooth_bytes(data);
        });
    }

    fn on_bluetooth_state(&self, connected: bool) {
        invoke_callback("on_bluetooth_state", || {
            self.host.on_bluetooth_state(connected);
        });
    }

    fn on_wfd_chunk(&self, data: Vec<u8>) {
        invoke_callback("on_wfd_chunk", || {
            self.host.on_wfd_chunk(data);
        });
    }

    fn on_wifi_direct_prepare(&self) {
        invoke_callback("on_wifi_direct_prepare", || {
            self.host.on_wifi_direct_prepare();
        });
    }

    fn on_wifi_direct_stop(&self, reason: String) {
        invoke_callback("on_wifi_direct_stop", || {
            self.host.on_wifi_direct_stop(reason);
        });
    }

    fn on_wifi_direct_peer_abort(&self, reason: String) {
        invoke_callback("on_wifi_direct_peer_abort", || {
            self.host.on_wifi_direct_peer_abort(reason);
        });
    }

    fn on_wifi_direct_offer(&self, offer: WifiDirectOffer) {
        invoke_callback("on_wifi_direct_offer", || {
            self.host.on_wifi_direct_offer(offer.into());
        });
    }

    fn on_wfd_waiting(&self, waiting: bool) {
        invoke_callback("on_wfd_waiting", || {
            self.host.on_wfd_waiting(waiting);
        });
    }

    fn on_wfd_hash_activity(&self) {
        invoke_callback("on_wfd_hash_activity", || {
            self.host.on_wfd_hash_activity();
        });
    }
}

/// FFI object owned by the Kotlin side for the whole app lifetime.
#[derive(uniffi::Object)]
pub struct AirLoomClient {
    core: Arc<AirLoomCore>,
    /// Owned runtime: dropped last, keeps all core background tasks alive.
    #[allow(dead_code)]
    runtime: tokio::runtime::Runtime,
}

#[uniffi::export]
impl AirLoomClient {
    /// Starts the core on a dedicated multi-threaded tokio runtime.
    #[uniffi::constructor]
    pub fn new(config: FfiConfig) -> Result<Arc<Self>, FfiError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .thread_name("airloom-core")
            .build()?;
        let core_config = config.into_core()?;
        let core = runtime.block_on(AirLoomCore::start(core_config))?;
        Ok(Arc::new(Self { core, runtime }))
    }

    /// Installs (or replaces) the Kotlin callback implementation.
    pub fn set_callbacks(&self, callbacks: Arc<dyn AirLoomCallbacks>) {
        self.core
            .set_callbacks(Arc::new(CallbackBridge { host: callbacks }));
    }

    pub fn local_id(&self) -> String {
        self.core.local_id().to_string()
    }

    pub fn device_name(&self) -> String {
        self.core.device_name()
    }

    pub fn status(&self) -> FfiStatus {
        self.core.status().into()
    }

    pub fn trusted_peers(&self) -> Vec<FfiTrustedPeer> {
        self.core
            .trusted_peers()
            .into_iter()
            .map(FfiTrustedPeer::from)
            .collect()
    }

    /// Classic Bluetooth MAC of the trusted phone, when one was remembered.
    pub fn trusted_bt_mac(&self) -> Option<String> {
        self.core.trusted_bt_mac()
    }

    /// Remembers the classic Bluetooth MAC for the trusted phone.
    pub fn set_trusted_bt_mac(&self, node_id: String, mac: String) -> Result<bool, FfiError> {
        Ok(self.core.set_trusted_bt_mac(&node_id, &mac)?)
    }

    pub fn transfers(&self) -> Vec<FfiTransfer> {
        self.core
            .transfers()
            .into_iter()
            .map(FfiTransfer::from)
            .collect()
    }

    pub fn forget_peer(&self, node_id: String) -> Result<bool, FfiError> {
        Ok(self.core.forget_peer(&node_id)?)
    }

    /// Current pairing QR payload (fresh one-time code on first call).
    pub fn pairing(&self) -> Result<FfiPairing, FfiError> {
        pairing_into_ffi(self.core.pairing_payload()?)
    }

    /// Rotates the one-time code and returns a fresh QR payload.
    pub fn refresh_pairing(&self) -> Result<FfiPairing, FfiError> {
        pairing_into_ffi(self.core.refresh_pairing_code()?)
    }

    /// Free-form diagnostics (ring buffer export) for the settings screen.
    pub fn export_logs(&self) -> String {
        self.core.export_logs()
    }

    /// Pre-warm the on-demand Wi-Fi Direct data channel.
    pub fn prepare_high_speed_channel(&self) -> bool {
        self.core.prepare_high_speed_channel()
    }

    /// User explicitly chose zero-traffic direct transfer. Keep Wi-Fi Direct
    /// pinned even if an automatic LAN path becomes available.
    pub fn prepare_high_speed_channel_forced(&self) -> bool {
        self.core.prepare_high_speed_channel_forced()
    }

    /// Android hosts the Wi-Fi Direct group so it can request the 5 GHz band;
    /// Windows remains the client and joins the phone's group. Set before any
    /// prepare/publish call.
    pub fn set_wifi_direct_host_mode(&self, host: bool) {
        self.core.set_wifi_direct_host_mode(host);
    }

    pub fn set_ble_connected(&self, connected: bool) {
        self.core.set_ble_connected(connected);
    }

    pub fn set_wifi_direct_ready(&self) {
        self.core.set_wifi_direct_ready();
    }

    pub fn set_wifi_direct_failed(&self, reason: String) {
        self.core.set_wifi_direct_failed(reason);
    }

    pub fn record_nearby_activity(&self) {
        self.core.record_nearby_activity();
    }

    /// Host side: create the ephemeral offer the BLE link delivers to Android.
    pub fn create_wifi_direct_offer(
        &self,
        host_ip: String,
        port: u16,
    ) -> Result<FfiWifiDirectOffer, FfiError> {
        Ok(self.core.create_wifi_direct_offer(host_ip, port)?.into())
    }

    pub fn wifi_direct_offer(&self) -> Option<FfiWifiDirectOffer> {
        self.core.wifi_direct_offer().map(FfiWifiDirectOffer::from)
    }

    /// Updates the stored credentials after the platform created its group and
    /// resolved the real endpoint (Android group owner address, Windows port).
    pub fn update_wifi_direct_offer(&self, offer: FfiWifiDirectOffer) {
        self.core.update_wifi_direct_offer(&offer.into());
    }

    pub fn clear_wifi_direct_offer(&self) {
        self.core.clear_wifi_direct_offer();
    }

    /// Attach the GATT link. Outgoing packets arrive via `on_nearby_chunk`.
    pub fn nearby_attach(&self, mtu: u16, peer_hint: Option<String>) -> Result<(), FfiError> {
        self.core.nearby_attach(mtu, peer_hint)?;
        Ok(())
    }

    pub fn nearby_receive(&self, packet: Vec<u8>) -> Result<(), FfiError> {
        self.core.nearby_receive(&packet)?;
        Ok(())
    }

    pub fn nearby_detach(&self) {
        self.core.nearby_detach();
    }

    pub fn nearby_ready(&self) -> bool {
        self.core.nearby_ready()
    }

    pub fn nearby_badge(&self) -> Vec<u8> {
        self.core.nearby_badge().to_vec()
    }

    // -- phase 2: rotating nearby token + classic-Bluetooth control link ------

    /// Lowercase hex of the current 15-minute privacy code (20 chars).
    /// Empty when no peer is paired.
    pub fn nearby_token(&self) -> String {
        self.core.nearby_token()
    }

    /// Token for the window containing `unix_secs` (tests/debugging only).
    pub fn nearby_token_at(&self, unix_secs: u64) -> String {
        self.core.nearby_token_at(unix_secs)
    }

    /// True for a 20-hex-char token from the current or either adjacent window.
    pub fn nearby_token_matches(&self, hex_token: String) -> bool {
        self.core.nearby_token_matches(&hex_token)
    }

    /// RFCOMM service UUID both platforms advertise/scan.
    pub fn bluetooth_service_uuid(&self) -> String {
        crate::transport::AIRLOOM_RFCOMM_UUID.to_string()
    }

    /// Attaches the RFCOMM stream. Android passes the trusted host id and
    /// writes the returned bytes to the socket; Windows passes `None` (host)
    /// and answers through `bt_feed`.
    pub fn bt_attach(&self, mtu: u16, peer_hint: Option<String>) -> Result<Vec<u8>, FfiError> {
        Ok(self.core.bt_attach(mtu, peer_hint)?)
    }

    /// Feeds raw socket bytes; completed payloads are dispatched and outgoing
    /// bytes leave through `on_bluetooth_bytes`.
    pub fn bt_feed(&self, bytes: Vec<u8>) -> Result<(), FfiError> {
        self.core.bt_feed(bytes)?;
        Ok(())
    }

    pub fn bt_detach(&self) {
        self.core.bt_detach();
    }

    pub fn bt_ready(&self) -> bool {
        self.core.bt_ready()
    }

    pub fn bt_attached(&self) -> bool {
        self.core.bt_attached()
    }

    /// Sends a lightweight keepalive ping over the active Bluetooth RFCOMM link.
    pub fn bt_ping(&self) -> bool {
        self.core.bt_ping()
    }

    /// 宿主 Bluetooth socket 写入失败时通知核心，核心将立即剔除半开链路并降级。
    pub fn bt_note_io_failure(&self) {
        self.core.bt_note_io_failure();
    }

    /// Nudges the paired desktop over an active `iroh` link to dial Bluetooth.
    pub fn send_bt_wake(&self) -> bool {
        self.core.send_bt_wake()
    }

    pub fn nearby_send_offer(&self, offer: FfiWifiDirectOffer) -> bool {
        self.core.nearby_send_offer(&offer.into())
    }

    /// Attach the authenticated WFD TCP tunnel. `host` is true on the device
    /// that created the group (Android in the current role split). Returns the
    /// monotonically increasing generation that tags this exact connection.
    /// Rejected late attaches return an `FfiError` (UniFFI: FfiException) and
    /// leave no slot, writer or receive task behind.
    pub fn wfd_attach(&self, token: String, host: bool) -> Result<u64, FfiError> {
        Ok(self.core.wfd_attach(&token, host)?)
    }

    /// Feed bytes read from the WFD TCP socket. `Ok(false)` means the frame
    /// belonged to an old generation and was ignored without side effects;
    /// `Ok(true)` means it was fed to the matching live generation.
    /// Fatal parse/authentication errors return `Err(FfiError)` after cleaning
    /// only that generation and moving the router to its failure state.
    pub fn wfd_receive(&self, generation: u64, data: Vec<u8>) -> Result<bool, FfiError> {
        Ok(self.core.wfd_receive(generation, data)?)
    }

    /// 返回该 generation 的 WFD 接收队列是否达到水位（字节）。
    /// 平台读线程在每次读取 socket 前查询；为 true 时短暂休眠以暂停读，
    /// 让 TCP 窗口把背压传回发送端。generation 失效或连接已关闭时返回 false。
    pub fn wfd_rx_backpressured(&self, generation: u64, watermark_bytes: u64) -> bool {
        self.core
            .wfd_rx_backpressured(generation, watermark_bytes)
    }

    /// Called on socket EOF/close. Only the matching current generation is
    /// torn down; a late old-socket detach returns false and does nothing.
    pub fn wfd_detach(&self, generation: u64) -> bool {
        self.core.wfd_detach(generation)
    }

    /// Explicit local Wi-Fi Direct reset (radio turned off, session reset, or
    /// full cleanup): force-clears the installed slot, any pending Offer and
    /// router WFD state regardless of generation. Returns true when a slot was
    /// cleared. Does not synchronously invoke `on_wifi_direct_stop`.
    pub fn wfd_reset(&self) -> bool {
        self.core.wfd_reset()
    }

    pub fn wfd_active(&self) -> bool {
        self.core.wfd_is_active()
    }

    // -- phase 1: BLE-optional Wi-Fi Direct + zero-traffic valve ---------------

    /// Enables the "allow metered data for file transfers" preference. Default
    /// false: a >3MB send is refused instead of silently using cellular data.
    pub fn set_allow_mobile_data_transfers(&self, allow: bool) {
        self.core.set_allow_mobile_data(allow);
    }

    pub fn allow_mobile_data_transfers(&self) -> bool {
        self.core.allow_mobile_data()
    }

    /// Size threshold (bytes) below which non-LAN transfers prefer Bluetooth.
    pub fn set_bluetooth_limit_bytes(&self, bytes: u64) {
        self.core.set_bt_limit_bytes(bytes);
    }

    pub fn bluetooth_limit_bytes(&self) -> u64 {
        self.core.bt_limit_bytes()
    }

    /// Size above which the zero-traffic valve applies.
    pub fn zero_traffic_min_bytes(&self) -> u64 {
        self.core.bt_limit_bytes()
    }

    /// Publishes Wi-Fi Direct credentials: GATT when connected, iroh otherwise.
    pub fn publish_wifi_direct_offer(&self, offer: FfiWifiDirectOffer) -> bool {
        self.core.publish_wifi_direct_offer(&offer.into())
    }

    /// Sends one WFD control signal ("prepare", "ready" or "abort") to the peer
    /// over the best available control channel.
    pub fn send_wfd_signal(&self, kind: String, reason: Option<String>) {
        let kind = match kind.trim().to_ascii_lowercase().as_str() {
            "prepare" => WfdSignalKind::Prepare,
            "offer" => WfdSignalKind::Offer,
            "ready" => WfdSignalKind::Ready,
            _ => WfdSignalKind::Abort,
        };
        self.core.send_wfd_signal(kind, reason);
    }

    /// Last Wi-Fi Direct failure reason, for diagnostics surfaces.
    pub fn wifi_direct_error(&self) -> Option<String> {
        self.core.wifi_direct_error()
    }

    /// Clears a previously cached Wi-Fi Direct failure reason (e.g. Wi-Fi re-enabled).
    pub fn clear_wifi_direct_error(&self) {
        self.core.clear_wifi_direct_error();
    }

    // -- pairing v2: QR scan + BLE marker + RFCOMM bootstrap -------------------

    /// Issues (or reuses) the pending pairing code and returns the v2 QR scan
    /// payload (`airloom://pair/v2/...`).
    pub fn pairing_scan(&self, bt_name: String) -> Result<FfiPairingScan, FfiError> {
        let (scan, expires_at_ms) = self.core.pairing_scan_payload(&bt_name)?;
        let payload = scan.encode()?;
        Ok(FfiPairingScan {
            payload,
            code: scan.code,
            name: scan.name,
            expires_at_ms,
        })
    }

    /// PC side: true when `token` is a well-formed random discovery marker and
    /// a pairing round is live. This is a doorbell, never a code proof.
    pub fn pairing_marker_matches(&self, token: Vec<u8>) -> bool {
        self.core.pairing_marker_matches(&token)
    }

    /// Phone side: current random BLE discovery marker for the live round.
    pub fn pairing_marker_now(&self) -> Option<Vec<u8>> {
        self.core.pairing_marker_now()
    }

    /// Phone side: stores the scanned/typed 6-digit pairing code.
    pub fn set_pairing_code(&self, code: String) -> Result<(), FfiError> {
        self.core.set_pairing_code(&code)?;
        Ok(())
    }

    /// Phone side: reports the local Bluetooth identity that is sent to the PC
    /// during stage-1 network pairing. Empty values are ignored.
    pub fn set_local_bt_identity(&self, bt_mac: Option<String>, ble_id: Option<String>) {
        self.core.set_local_bt_identity(bt_mac, ble_id);
    }

    pub fn clear_pairing_code(&self) {
        self.core.clear_pairing_code();
    }

    pub fn pairing_code_active(&self) -> bool {
        self.core.pairing_code_active()
    }

    /// PC side: build the challenge-only `bt_pair` Request written to the
    /// bonded RFCOMM socket. The six-digit code is never included.
    pub fn bt_pair_request(&self) -> Result<Vec<u8>, FfiError> {
        Ok(self.core.bt_pair_request()?)
    }

    /// Phone side: answer a `bt_pair` Request with a code-keyed Proof
    /// (`Ok(None)` for other frames). This neither trusts the PC nor consumes
    /// the locally stored code. `peer` is the caller's Bluetooth address.
    pub fn bt_pair_answer(
        &self,
        peer: String,
        payload: Vec<u8>,
    ) -> Result<Option<Vec<u8>>, FfiError> {
        Ok(self.core.bt_pair_answer(&peer, &payload)?)
    }

    /// PC side: verify the phone's Proof against the outstanding challenge.
    /// Returns the authenticated phone node id and the Confirm frame that must
    /// be written back before the encrypted BtLink attach.
    pub fn bt_pair_accept(
        &self,
        peer: String,
        payload: Vec<u8>,
    ) -> Result<FfiBtPairAccept, FfiError> {
        let (peer_id, confirm_frame) = self.core.bt_pair_accept(&peer, &payload)?;
        Ok(FfiBtPairAccept {
            peer_id,
            confirm_frame,
        })
    }

    /// Phone side: verify the PC's host-proof Confirm through the same failure
    /// limiter. Only `Ok(true)` means the PC was authenticated and trusted.
    pub fn bt_pair_confirm(&self, peer: String, payload: Vec<u8>) -> Result<bool, FfiError> {
        Ok(self.core.bt_pair_confirm(&peer, &payload)?)
    }

    /// Renames this device (clamped, non-empty) and syncs it over Bluetooth.
    pub fn set_device_name(&self, name: String) -> Result<(), FfiError> {
        self.core.set_device_name(&name)?;
        Ok(())
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl AirLoomClient {
    /// Pairs by scanning the other device's QR payload text.
    pub async fn pair_with_text(&self, text: String) -> Result<FfiPairResult, FfiError> {
        let payload = PairingPayload::decode(&text)?;
        self.core.pair_device(&payload).await?;
        let status = self.core.status();
        Ok(FfiPairResult {
            node_id: payload.node_id.clone(),
            device_name: payload.device_name.clone(),
            channel: channel_str(status.channel),
            channel_label: status.channel_label,
            bt_mac: payload.bt_mac.clone(),
        })
    }

    pub async fn reconnect(&self) -> Result<bool, FfiError> {
        self.core.trigger_iroh_reconnect();
        Ok(self.core.reconnect().await?)
    }

    /// Sends clipboard text; returns false when suppressed as an echo.
    pub async fn send_clipboard_text(&self, text: String) -> Result<bool, FfiError> {
        Ok(self.core.send_clipboard_text(&text).await?)
    }

    pub async fn send_notification(
        &self,
        package_name: String,
        app_name: String,
        title: String,
        body: String,
        icon_png: Option<Vec<u8>>,
        images: Vec<FfiNotificationImage>,
        posted_ms: u64,
    ) -> Result<bool, FfiError> {
        let notification = NotificationMsg {
            msg_id: String::new(),
            package: package_name,
            title,
            body,
            posted_ms,
            app_name: (!app_name.is_empty()).then_some(app_name),
            icon_png: icon_png.map(|bytes| STANDARD.encode(bytes)),
            images: images
                .into_iter()
                .map(|image| NotificationImage {
                    mime: image.mime,
                    width: image.width,
                    height: image.height,
                    data_base64: STANDARD.encode(image.data),
                })
                .collect(),
        };
        Ok(self.core.send_notification(&notification).await?)
    }

    /// Sends an original-resolution clipboard image (or a file to save).
    pub async fn send_clipboard_image(
        &self,
        bytes: Vec<u8>,
        format: String,
        target: FfiImageTarget,
        suggested_name: Option<String>,
    ) -> Result<(), FfiError> {
        self.core
            .send_clipboard_image(&bytes, &format, target.into(), suggested_name)
            .await?;
        Ok(())
    }

    /// Background clipboard image capture: LAN only, never iroh/Bluetooth/WFD.
    pub async fn send_clipboard_image_lan_only(
        &self,
        bytes: Vec<u8>,
        format: String,
        target: FfiImageTarget,
        suggested_name: Option<String>,
    ) -> Result<(), FfiError> {
        self.core
            .send_clipboard_image_lan_only(&bytes, &format, target.into(), suggested_name)
            .await?;
        Ok(())
    }

    /// Explicit Wi-Fi Direct share route for a clipboard image.
    pub async fn send_clipboard_image_wifi_direct(
        &self,
        bytes: Vec<u8>,
        format: String,
        target: FfiImageTarget,
        suggested_name: Option<String>,
    ) -> Result<(), FfiError> {
        self.core
            .send_clipboard_image_wifi_direct(&bytes, &format, target.into(), suggested_name)
            .await?;
        Ok(())
    }

    /// Explicit Iroh share route for a clipboard image.
    pub async fn send_clipboard_image_iroh(
        &self,
        bytes: Vec<u8>,
        format: String,
        target: FfiImageTarget,
        suggested_name: Option<String>,
    ) -> Result<(), FfiError> {
        self.core
            .send_clipboard_image_iroh(&bytes, &format, target.into(), suggested_name)
            .await?;
        Ok(())
    }

    /// Replays the offline queue in order. Returns confirmed msg_ids.
    pub async fn send_clipboard_batch(
        &self,
        items: Vec<FfiClipboardItem>,
    ) -> Result<Vec<String>, FfiError> {
        let items = items.into_iter().map(Into::into).collect();
        Ok(self.core.send_clipboard_batch(items).await?)
    }

    pub async fn list_remote_dir(
        &self,
        root: String,
        rel: String,
    ) -> Result<Vec<FfiEntry>, FfiError> {
        Ok(self
            .core
            .list_remote_dir(&root, &rel)
            .await?
            .into_iter()
            .map(FfiEntry::from)
            .collect())
    }

    /// Renames one entry inside a peer's whitelisted root.
    pub async fn rename_entry(
        &self,
        root: String,
        rel: String,
        new_name: String,
    ) -> Result<FfiEntry, FfiError> {
        Ok(self
            .core
            .rename_entry(&root, &rel, &new_name)
            .await?
            .into())
    }

    /// Moves one entry inside a peer's whitelisted root to its recycle bin.
    pub async fn delete_entry(&self, root: String, rel: String) -> Result<(), FfiError> {
        self.core.delete_entry(&root, &rel).await?;
        Ok(())
    }

    /// Roots the paired computer currently exposes to this phone.
    pub async fn remote_roots(&self) -> Result<Vec<FfiRemoteRoot>, FfiError> {
        Ok(self
            .core
            .list_remote_roots()
            .await?
            .into_iter()
            .map(|root| FfiRemoteRoot {
                id: root.id,
                label: root.label,
            })
            .collect())
    }

    pub async fn request_thumbnail(&self, root: String, rel: String) -> Result<Vec<u8>, FfiError> {
        Ok(self.core.request_thumbnail(&root, &rel).await?)
    }

    /// 读取远程文本文件前段内容（最多 256 KiB，UTF-8/GBK 兼容）。
    pub async fn read_text_preview(
        &self,
        root: String,
        rel: String,
        max_bytes: u32,
    ) -> Result<FfiTextPreview, FfiError> {
        let preview = self
            .core
            .read_text_preview(&root, &rel, max_bytes)
            .await?;
        Ok(FfiTextPreview {
            text: preview.text,
            truncated: preview.truncated,
            total_size: preview.total_size,
        })
    }

    /// 读取远程图片轻量预览（默认长边约 1600px）。
    pub async fn read_image_preview(
        &self,
        root: String,
        rel: String,
        max_edge: u32,
    ) -> Result<FfiImagePreview, FfiError> {
        let preview = self
            .core
            .read_image_preview(&root, &rel, max_edge)
            .await?;
        let bytes = preview.to_bytes()?;
        Ok(FfiImagePreview {
            mime: preview.mime,
            width: preview.width,
            height: preview.height,
            bytes,
        })
    }

    /// Pushes one whitelisted local file to the peer; returns a transfer id.
    /// Runs explicitly on the core tokio pool so callbacks like `on_wfd_chunk`
    /// never execute on the Android UI thread.
    pub async fn push_file(&self, root: String, rel: String) -> Result<String, FfiError> {
        let core = Arc::clone(&self.core);
        self.runtime
            .spawn(async move { core.push_file(&root, &rel).await })
            .await
            .map_err(|err| FfiError::Core {
                msg: format!("task join: {err}"),
            })?
            .map_err(Into::into)
    }

    /// Explicit local-LAN share route. Never falls back to Bluetooth,
    /// Wi-Fi Direct or iroh.
    pub async fn push_file_lan_only(&self, root: String, rel: String) -> Result<String, FfiError> {
        let core = Arc::clone(&self.core);
        self.runtime
            .spawn(async move { core.push_file_lan_only(&root, &rel).await })
            .await
            .map_err(|err| FfiError::Core {
                msg: format!("task join: {err}"),
            })?
            .map_err(Into::into)
    }

    /// Explicit "Wi-Fi Direct 近场直连" share route. Waits for the direct
    /// tunnel and never falls back to iroh or Bluetooth.
    pub async fn push_file_wifi_direct(
        &self,
        root: String,
        rel: String,
    ) -> Result<String, FfiError> {
        let core = Arc::clone(&self.core);
        self.runtime
            .spawn(async move { core.push_file_wifi_direct(&root, &rel).await })
            .await
            .map_err(|err| FfiError::Core {
                msg: format!("task join: {err}"),
            })?
            .map_err(Into::into)
    }

    /// Explicit "send over relay instead" path after the zero-traffic valve
    /// refused a large file. Always uses iroh, metered or not.
    pub async fn push_file_over_relay(
        &self,
        root: String,
        rel: String,
    ) -> Result<String, FfiError> {
        let core = Arc::clone(&self.core);
        self.runtime
            .spawn(async move { core.push_file_over_relay(&root, &rel).await })
            .await
            .map_err(|err| FfiError::Core {
                msg: format!("task join: {err}"),
            })?
            .map_err(Into::into)
    }

    /// Streams an already-open file descriptor directly to the peer without a
    /// staging copy. `route` is `auto`, `lan`, `wifi_direct` (alias `force_wfd`)
    /// or `iroh` (alias `force_remote`); explicit routes bypass the zero-traffic
    /// pre-check so the UI choice is authoritative. The core takes ownership of
    /// `fd` and closes it when the transfer ends.
    pub async fn push_file_fd(
        &self,
        fd: i32,
        rel: String,
        total_size: u64,
        route: String,
    ) -> Result<String, FfiError> {
        let core = Arc::clone(&self.core);
        self.runtime
            .spawn(async move {
                core.push_file_fd_route(fd, &rel, total_size, &route)
                    .await
            })
            .await
            .map_err(|err| FfiError::Core {
                msg: format!("task join: {err}"),
            })?
            .map_err(Into::into)
    }

    /// Deletes a remote file inside one of the peer's whitelisted roots.
    pub async fn delete_remote(&self, root: String, rel: String) -> Result<(), FfiError> {
        self.core.delete_remote(&root, &rel).await?;
        Ok(())
    }


    /// Downloads one remote file into the output directory; returns a transfer id.
    pub async fn fetch_file(
        &self,
        root: String,
        rel: String,
        dest_rel: String,
    ) -> Result<String, FfiError> {
        let core = Arc::clone(&self.core);
        self.runtime
            .spawn(async move { core.fetch_file(&root, &rel, &dest_rel).await })
            .await
            .map_err(|err| FfiError::Core {
                msg: format!("task join: {err}"),
            })?
            .map_err(Into::into)
    }

    /// Explicit "download over relay instead" path after the zero-traffic valve
    /// refused a large download.
    pub async fn fetch_file_over_relay(
        &self,
        root: String,
        rel: String,
        dest_rel: String,
    ) -> Result<String, FfiError> {
        let core = Arc::clone(&self.core);
        self.runtime
            .spawn(async move { core.fetch_file_over_relay(&root, &rel, &dest_rel).await })
            .await
            .map_err(|err| FfiError::Core {
                msg: format!("task join: {err}"),
            })?
            .map_err(Into::into)
    }

    /// Android app lifecycle: background enables the hard 5-minute iroh
    /// deadline; foreground clears deep sleep and starts iroh + near-field in
    /// parallel. Desktop never calls this.
    pub fn set_app_foreground(&self, foreground: bool) {
        self.core.set_app_foreground(foreground);
    }

    /// Android explicit foreground action (screen on, service launch, or UI
    /// entry): clear deep sleep and give the normal five-minute Iroh window.
    pub fn wake_iroh_for_foreground(&self) {
        self.core.wake_iroh_for_foreground();
    }

    /// Android selection menu / Quick Settings tile: open a temporary Iroh
    /// window for at most 60 seconds when both LAN and Bluetooth are down.
    pub fn begin_temp_iroh(&self) {
        self.core.begin_temp_iroh();
    }

    /// Refreshes local LAN addresses and probes direct LAN when network changes.
    pub async fn notify_network_change(&self) {
        self.core.notify_network_change().await;
    }

    /// 热点开关或移动热点状态变化：刷新 LAN 地址、通过蓝牙/信令通告对端并
    /// 立即尝试 LAN 建连（不重置 Wi-Fi Direct）。
    pub fn refresh_lan_reachability(&self) {
        self.core.refresh_lan_reachability();
    }

    /// Drops stale LAN and Wi-Fi Direct links after a network loss/switch.
    /// Platform network callbacks call this before deciding whether the peer is
    /// still reachable over a near-field channel.
    pub fn reset_near_field_links(&self) {
        self.core.reset_near_field_links();
    }

    /// Immediately drops the active iroh session when all OS networks disappear.
    pub async fn disconnect_iroh(&self) {
        self.core.disconnect_iroh().await;
    }

    /// Cancels an in-flight Wi-Fi Direct zero-traffic setup wait.
    pub fn cancel_wfd_wait(&self) {
        self.core.cancel_wfd_wait();
    }

    /// Resets iroh backoff and wakes the auto-reconnect loop immediately.
    pub fn trigger_reconnect(&self) {
        self.core.trigger_iroh_reconnect();
    }

    pub async fn control_transfer(
        &self,
        transfer_id: String,
        action: FfiTransferAction,
    ) -> Result<(), FfiError> {
        self.core
            .control_transfer(&transfer_id, action.into())
            .await?;
        Ok(())
    }

    /// Stops background tasks and closes the endpoint.
    pub async fn shutdown(&self) {
        self.core.shutdown().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct PanicProbe {
        calls_after_panic: AtomicUsize,
    }

    impl AirLoomCallbacks for PanicProbe {
        fn on_peer_state(&self, _peer: Option<FfiPeer>) {}
        fn on_clipboard_text(&self, _text: String) {}
        fn on_clipboard_batch(&self, _texts: Vec<String>, _final_chunk: bool) {}
        fn on_clipboard_ack(&self, _msg_ids: Vec<String>) {}
        fn on_notification(
            &self,
            _package: String,
            _app_name: String,
            _title: String,
            _body: String,
            _icon_png: Option<Vec<u8>>,
            _images: Vec<FfiNotificationImage>,
            _posted_ms: u64,
        ) {
        }
        fn on_image(
            &self,
            _target: FfiImageTarget,
            _format: String,
            _bytes: Vec<u8>,
            _saved_path: Option<String>,
        ) {
        }
        fn on_transfer(&self, _update: FfiTransfer) {}
        fn on_nearby_chunk(&self, _data: Vec<u8>) {}
        fn on_bluetooth_bytes(&self, _data: Vec<u8>) {}
        fn on_bluetooth_state(&self, _connected: bool) {
            self.calls_after_panic.fetch_add(1, Ordering::SeqCst);
        }
        fn on_wfd_chunk(&self, _data: Vec<u8>) {}
        fn on_wifi_direct_prepare(&self) {
            panic!("simulated host callback failure");
        }
        fn on_wifi_direct_stop(&self, _reason: String) {}
        fn on_wifi_direct_peer_abort(&self, _reason: String) {}
        fn on_wifi_direct_offer(&self, _offer: FfiWifiDirectOffer) {}
        fn on_wfd_waiting(&self, _waiting: bool) {}
        fn on_wfd_hash_activity(&self) {}
    }

    #[test]
    fn host_callback_panics_are_contained_and_later_callbacks_still_run() {
        let probe = Arc::new(PanicProbe {
            calls_after_panic: AtomicUsize::new(0),
        });
        let bridge = CallbackBridge {
            host: probe.clone(),
        };

        // Both invocations unwind inside the bridge; in particular the second
        // one exercises the rate-limited panic-log branch.
        bridge.on_wifi_direct_prepare();
        bridge.on_wifi_direct_prepare();
        bridge.on_bluetooth_state(true);

        assert_eq!(probe.calls_after_panic.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn panic_payload_logging_is_bounded() {
        let long = "x".repeat(CALLBACK_PANIC_LOG_MAX_CHARS + 50);
        let rendered = panic_payload_message(&long);
        assert_eq!(rendered.chars().count(), CALLBACK_PANIC_LOG_MAX_CHARS + 1);
        assert!(rendered.ends_with('…'));
        let borrowed: &(dyn Any + Send) = &"short panic";
        assert_eq!(panic_payload_message(borrowed), "short panic");
    }
}
