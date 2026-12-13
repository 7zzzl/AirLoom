//! UniFFI surface for the Android (Kotlin) host.
//!
//! The Kotlin layer gets an `AirLoomClient` object, a foreign-implemented
//! `AirLoomCallbacks` interface, async methods (generated as `suspend fun`), and
//! a single rich error enum. Everything is a thin conversion on top of
//! [`crate::node::AirLoomCore`]; the core stays UI-agnostic.

use std::sync::Arc;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;

use crate::error::CoreError;
use crate::node::{
    AirLoomCore, CoreCallbacks, CoreConfig, PeerSnapshot, RelaySetting, StatusSnapshot,
    TransferDirection, TransferState, TransferUpdate,
};
use crate::pairing::{PairingPayload, TrustedPeer, DEFAULT_CODE_TTL};
use crate::protocol::{
    now_ms, FileEntry, ImageTarget, NotificationImage, NotificationMsg, TransferAction,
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

fn channel_str(channel: ChannelKind) -> String {
    match channel {
        ChannelKind::Lan => "lan",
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

/// Result of a successful pairing handshake.
#[derive(Clone, Debug, uniffi::Record)]
pub struct FfiPairResult {
    pub node_id: String,
    pub device_name: String,
    pub channel: String,
    pub channel_label: String,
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
    /// Opaque bytes the platform must write to the authenticated WFD socket.
    fn on_wfd_chunk(&self, data: Vec<u8>);
    /// The peer asked this host to start its on-demand access point.
    fn on_wifi_direct_prepare(&self);
    /// Wi-Fi Direct credentials arrived over BLE.
    fn on_wifi_direct_offer(&self, offer: FfiWifiDirectOffer);
}

struct CallbackBridge {
    host: Arc<dyn AirLoomCallbacks>,
}

impl CoreCallbacks for CallbackBridge {
    fn on_peer_state(&self, peer: Option<PeerSnapshot>) {
        self.host.on_peer_state(peer.map(FfiPeer::from));
    }

    fn on_clipboard_text(&self, text: String) {
        self.host.on_clipboard_text(text);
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
        self.host.on_notification(
            notification.package,
            notification.app_name.unwrap_or_default(),
            notification.title,
            notification.body,
            icon,
            images,
            notification.posted_ms,
        );
    }

    fn on_image(
        &self,
        target: ImageTarget,
        format: String,
        bytes: Vec<u8>,
        saved_path: Option<String>,
    ) {
        let target = match target {
            ImageTarget::Clipboard => FfiImageTarget::Clipboard,
            ImageTarget::SaveFile => FfiImageTarget::SaveFile,
        };
        self.host.on_image(target, format, bytes, saved_path);
    }

    fn on_transfer(&self, update: TransferUpdate) {
        self.host.on_transfer(update.into());
    }

    fn on_nearby_chunk(&self, data: Vec<u8>) {
        self.host.on_nearby_chunk(data);
    }

    fn on_wfd_chunk(&self, data: Vec<u8>) {
        self.host.on_wfd_chunk(data);
    }

    fn on_wifi_direct_prepare(&self) {
        self.host.on_wifi_direct_prepare();
    }

    fn on_wifi_direct_offer(&self, offer: WifiDirectOffer) {
        self.host.on_wifi_direct_offer(offer.into());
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

    pub fn nearby_send_offer(&self, offer: FfiWifiDirectOffer) -> bool {
        self.core.nearby_send_offer(&offer.into())
    }

    /// Attach the authenticated WFD TCP tunnel. `host` is true on Windows.
    pub fn wfd_attach(&self, token: String, host: bool) -> Result<(), FfiError> {
        self.core.wfd_attach(&token, host)?;
        Ok(())
    }

    /// Feed bytes read from the WFD TCP socket.
    pub fn wfd_receive(&self, data: Vec<u8>) -> Result<(), FfiError> {
        self.core.wfd_receive(data)?;
        Ok(())
    }

    pub fn wfd_detach(&self) {
        self.core.wfd_detach();
    }

    pub fn wfd_active(&self) -> bool {
        self.core.wfd_is_active()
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
            node_id: payload.node_id,
            device_name: payload.device_name,
            channel: channel_str(status.channel),
            channel_label: status.channel_label,
        })
    }

    pub async fn reconnect(&self) -> Result<bool, FfiError> {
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

    /// Pushes one whitelisted local file to the peer; returns a transfer id.
    pub async fn push_file(&self, root: String, rel: String) -> Result<String, FfiError> {
        Ok(self.core.push_file(&root, &rel).await?)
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
        Ok(self.core.fetch_file(&root, &rel, &dest_rel).await?)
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
