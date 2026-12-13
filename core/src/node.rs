//! Orchestrator: pairing + trust, the dual-stream protocol pump, clipboard and
//! notification sync, the safe file service, and channel/state reporting.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

#[cfg(test)]
use base64::Engine as _;
use rand::RngCore;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;

use crate::chunk::{ChunkReceiver, ChunkSender, TransferControl};
use crate::error::{CoreError, Result};
use crate::files::{align_offset, FileAccess, OutputDir};
use crate::logging;
use crate::pairing::{PairingManager, PairingPayload, TrustStore, TrustedPeer, DEFAULT_CODE_TTL};
use crate::protocol::{
    now_ms, read_frame, read_json_frame, write_frame, write_json_frame, ClipboardImageMeta,
    ClipboardTextMsg, DeleteRequestMsg, DirListRequestMsg, FileAckMsg, FileEndMsg, FileEntry,
    FileResumeMsg, FileStartMsg, HandshakeRequest, HandshakeResponse, HeartbeatMsg, ImageTarget,
    MsgKind, NotificationMsg, PullFileRequestMsg, Reply, RootInfo, RootsRequestMsg, StreamType,
    ThumbnailData, ThumbnailRequestMsg, TransferAction, TransferControlMsg, ALPN, CHUNK_SIZE,
    MAX_CLIPBOARD_IMAGE, MAX_CLIPBOARD_TEXT, MAX_REL_PATH, PROTOCOL_VERSION,
};
use crate::sync::{clipboard_hash_text, ClipboardDeduper, NotificationDeduper};
use crate::transport::iroh::{
    parse_node_id, IrohConfig as IrohEndpointConfig, IrohTransport, RelayConfig as IrohRelayConfig,
};
use crate::transport::{
    BiStream, BleLink, ChannelKind, ConnectionHandle, NearbyRoute, NodeId, RouterAction,
    RouterEvent, SmartRouter, Transport, WfdConnection, WfdRole, WifiDirectOffer,
};
use crate::{log_debug, log_info, log_warn};

/// Heartbeat cadence for liveness and channel refresh.
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);
/// Handshake timeout.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Request/response timeout for directory listings and thumbnails.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Relay behaviour for this node.
#[derive(Debug, Clone, Default)]
pub enum RelaySetting {
    /// No relay (LAN / direct only).
    Disabled,
    /// iroh's public relay set (default; NAT traversal out of the box).
    #[default]
    Default,
    /// User-supplied relay URLs.
    Custom(Vec<String>),
}

/// Construction options for [`AirLoomCore`].
#[derive(Debug, Clone)]
pub struct CoreConfig {
    pub device_name: String,
    pub data_dir: PathBuf,
    pub bind_addr: SocketAddr,
    pub relay: RelaySetting,
    /// `(root_id, path)` whitelist. Empty means Desktop/Downloads/Pictures/Documents.
    pub roots: Vec<(String, PathBuf)>,
    /// Where received files land.
    pub output_dir: PathBuf,
}

impl CoreConfig {
    pub fn new(data_dir: impl Into<PathBuf>, device_name: impl Into<String>) -> Self {
        let data_dir = data_dir.into();
        Self {
            device_name: device_name.into(),
            output_dir: data_dir.join("received"),
            data_dir,
            bind_addr: SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED), 0),
            relay: RelaySetting::Default,
            roots: Vec::new(),
        }
    }

    pub fn with_bind_addr(mut self, addr: SocketAddr) -> Self {
        self.bind_addr = addr;
        self
    }

    pub fn with_relay(mut self, relay: RelaySetting) -> Self {
        self.relay = relay;
        self
    }

    pub fn with_roots(mut self, roots: Vec<(String, PathBuf)>) -> Self {
        self.roots = roots;
        self
    }

    pub fn with_output_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.output_dir = dir.into();
        self
    }
}

/// UI-facing view of the paired peer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PeerSnapshot {
    pub node_id: String,
    pub device_name: String,
    pub online: bool,
    pub channel: ChannelKind,
    pub channel_label: String,
}

/// Direction of a transfer.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransferDirection {
    Send,
    Receive,
}

/// Lifecycle state of a transfer.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransferState {
    Active,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

/// Progress update pushed to hosts.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TransferUpdate {
    pub transfer_id: String,
    pub direction: TransferDirection,
    pub name: String,
    pub total: u64,
    pub transferred: u64,
    pub state: TransferState,
    #[serde(default)]
    pub error: Option<String>,
}

/// Snapshot of the whole node for the top bar / settings screen.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatusSnapshot {
    pub local_id: String,
    pub device_name: String,
    pub channel: ChannelKind,
    pub channel_label: String,
    pub peer: Option<PeerSnapshot>,
    pub trusted_peers: usize,
    pub relay_configured: bool,
    pub output_dir: String,
    /// BLE GATT control link is connected.
    pub ble_connected: bool,
    /// On-demand Wi-Fi Direct data channel is live.
    pub wifi_direct_active: bool,
    /// Wi-Fi Direct is being established or torn down.
    pub nearby_state: String,
}

/// Host callbacks. Called from background tasks; hosts must marshal to their UI
/// thread themselves.
pub trait CoreCallbacks: Send + Sync {
    fn on_peer_state(&self, peer: Option<PeerSnapshot>);
    fn on_clipboard_text(&self, text: String);
    fn on_notification(&self, notification: NotificationMsg);
    fn on_image(
        &self,
        target: ImageTarget,
        format: String,
        bytes: Vec<u8>,
        saved_path: Option<String>,
    );
    fn on_transfer(&self, update: TransferUpdate);
    /// One GATT packet to write to the phone. Hosts ignore this when no BLE
    /// peripheral/central is active.
    fn on_nearby_chunk(&self, _data: Vec<u8>) {}

    fn on_wfd_chunk(&self, _data: Vec<u8>) {}
    /// A peer asked this host to warm the high-speed channel.
    fn on_wifi_direct_prepare(&self) {}
    /// Android receives the host's ephemeral Wi-Fi Direct offer here.
    fn on_wifi_direct_offer(&self, _offer: WifiDirectOffer) {}
}

struct ReconnectTarget {
    node_id: NodeId,
    addrs: Vec<String>,
    relay: Option<String>,
}

struct Session {
    conn: Arc<dyn ConnectionHandle>,
}

struct State {
    session: Option<Session>,
    peer: Option<PeerSnapshot>,
    channel: ChannelKind,
    tx_bytes: u64,
    rx_bytes: u64,
    transfers: HashMap<String, TransferUpdate>,
    controls: HashMap<String, TransferControl>,
    reconnect: Option<ReconnectTarget>,
}

/// The running AirLoom node.
pub struct AirLoomCore {
    transport: Arc<IrohTransport>,
    config: CoreConfig,
    pairing: PairingManager,
    trust: TrustStore,
    clipboard: ClipboardDeduper,
    notifications: NotificationDeduper,
    files: FileAccess,
    output: OutputDir,
    state: Mutex<State>,
    nearby: Mutex<SmartRouter>,
    nearby_offer: Mutex<Option<WifiDirectOffer>>,
    nearby_link: Mutex<Option<BleLink>>,
    wfd_conn: Mutex<Option<Arc<WfdConnection>>>,
    identity_secret: [u8; 32],
    callbacks: Mutex<Option<Arc<dyn CoreCallbacks>>>,
    shutdown: AtomicBool,
    /// Runtime captured at start: platform callbacks (WFD TCP threads) call
    /// back into the core outside any Tokio context.
    runtime: tokio::runtime::Handle,
}

impl AirLoomCore {
    /// Binds the endpoint, loads identity + trust, and starts serving.
    pub async fn start(config: CoreConfig) -> Result<Arc<Self>> {
        logging::init(1000);
        logging::install_panic_hook();

        std::fs::create_dir_all(&config.data_dir)?;
        let secret = load_or_create_identity(&config.data_dir)?;
        let secret_bytes = secret.to_bytes();

        let relay = match &config.relay {
            RelaySetting::Disabled => IrohRelayConfig::Disabled,
            RelaySetting::Default => IrohRelayConfig::Default,
            RelaySetting::Custom(urls) => IrohRelayConfig::Custom(urls.clone()),
        };
        let endpoint_config = IrohEndpointConfig {
            secret_key: Some(secret),
            bind_addr: config.bind_addr,
            relay,
            alpn: vec![ALPN.to_vec()],
        };
        let transport =
            Arc::new(IrohTransport::bind(config.device_name.clone(), endpoint_config).await?);

        let trust = TrustStore::load(config.data_dir.join("trusted_peers.json"))?;
        let files = if config.roots.is_empty() {
            FileAccess::defaults()
        } else {
            FileAccess::with_roots(config.roots.clone())?
        };
        let output = OutputDir::new(&config.output_dir)?;

        let core = Arc::new(Self {
            transport,
            config,
            pairing: PairingManager::new(),
            trust,
            clipboard: ClipboardDeduper::default(),
            notifications: NotificationDeduper::default(),
            files,
            output,
            state: Mutex::new(State {
                session: None,
                peer: None,
                channel: ChannelKind::Standby,
                tx_bytes: 0,
                rx_bytes: 0,
                transfers: HashMap::new(),
                controls: HashMap::new(),
                reconnect: None,
            }),
            nearby: Mutex::new(SmartRouter::new()),
            nearby_offer: Mutex::new(None),
            nearby_link: Mutex::new(None),
            wfd_conn: Mutex::new(None),
            identity_secret: secret_bytes,
            callbacks: Mutex::new(None),
            shutdown: AtomicBool::new(false),
            runtime: tokio::runtime::Handle::current(),
        });

        log_info!(
            "core",
            "AirLoom '{}' bound as {} with {} whitelisted root(s)",
            core.device_name(),
            core.local_id(),
            core.files.roots().len()
        );

        spawn_accept_loop(Arc::downgrade(&core));
        start_heartbeat(Arc::downgrade(&core));
        start_nearby_timer(Arc::downgrade(&core));
        Ok(core)
    }

    // -- identity / status ---------------------------------------------------

    pub fn set_callbacks(&self, callbacks: Arc<dyn CoreCallbacks>) {
        *self.callbacks.lock().unwrap_or_else(|e| e.into_inner()) = Some(callbacks);
    }

    pub fn local_id(&self) -> NodeId {
        self.transport.local_id()
    }

    pub fn device_name(&self) -> String {
        self.transport.device_name()
    }

    pub fn channel(&self) -> ChannelKind {
        let state = self.lock_state();
        if state.session.is_some() {
            return state.channel;
        }
        drop(state);
        let nearby = self.lock_nearby();
        if nearby.wifi_direct_active() {
            ChannelKind::WifiDirect
        } else if nearby.ble_connected() {
            ChannelKind::Bluetooth
        } else {
            ChannelKind::Standby
        }
    }

    pub fn relay_url(&self) -> Option<String> {
        self.transport.relay_url()
    }

    pub fn export_logs(&self) -> String {
        logging::export_logs()
    }

    pub fn peers(&self) -> Vec<PeerSnapshot> {
        let snapshot = self.peer_snapshot();
        snapshot.into_iter().collect()
    }

    pub fn peer_snapshot(&self) -> Option<PeerSnapshot> {
        let state = self.lock_state();
        let peer = state.peer.as_ref()?;
        let online = state
            .session
            .as_ref()
            .map(|s| s.conn.is_online())
            .unwrap_or(false);
        let channel = if online {
            state.channel
        } else {
            ChannelKind::Standby
        };
        Some(PeerSnapshot {
            node_id: peer.node_id.clone(),
            device_name: peer.device_name.clone(),
            online,
            channel,
            channel_label: channel.label().to_string(),
        })
    }

    pub fn status(&self) -> StatusSnapshot {
        let (ble_connected, wifi_direct_active, nearby_state) = {
            let nearby = self.lock_nearby();
            (
                nearby.ble_connected(),
                nearby.wifi_direct_active(),
                if nearby.wifi_direct_starting() {
                    "connecting".to_string()
                } else if nearby.wifi_direct_active() {
                    "active".to_string()
                } else if nearby.ble_connected() {
                    "ble".to_string()
                } else {
                    "idle".to_string()
                },
            )
        };
        let state = self.lock_state();
        let peer = self.peer_snapshot_locked(&state);
        StatusSnapshot {
            local_id: self.local_id().to_string(),
            device_name: self.device_name(),
            channel: peer
                .as_ref()
                .map(|p| p.channel)
                .unwrap_or(ChannelKind::Standby),
            channel_label: peer
                .as_ref()
                .map(|p| p.channel_label.clone())
                .unwrap_or_else(|| ChannelKind::Standby.label().to_string()),
            peer,
            trusted_peers: self.trust.len(),
            relay_configured: matches!(
                self.config.relay,
                RelaySetting::Custom(_) | RelaySetting::Default
            ),
            output_dir: self.output.root().display().to_string(),
            ble_connected,
            wifi_direct_active,
            nearby_state,
        }
    }

    pub fn trusted_peers(&self) -> Vec<TrustedPeer> {
        self.trust.peers()
    }

    // -- near-field routing --------------------------------------------------

    /// Pre-warm Wi-Fi Direct. Called when the file card opens or a file is
    /// dragged into the window; returns true when a setup was requested.
    pub fn prepare_high_speed_channel(&self) -> bool {
        let prepared = self.prepare_high_speed_local();
        // The phone asks the host to start its access point over the encrypted
        // BLE control link; the host's offer comes back on the same link.
        if self.nearby_ready() {
            self.nearby_send_json(serde_json::json!({ "t": "prepare" }));
        }
        prepared
    }

    fn prepare_high_speed_local(&self) -> bool {
        let (prepared, actions) = {
            let mut nearby = self.lock_nearby();
            let prepared = nearby.prepare_high_speed(Instant::now());
            (prepared, nearby.drain_actions())
        };
        self.apply_nearby_actions(actions);
        prepared
    }

    pub fn set_ble_connected(&self, connected: bool) {
        let actions = {
            let mut nearby = self.lock_nearby();
            nearby.on_event(
                if connected {
                    RouterEvent::BleConnected
                } else {
                    RouterEvent::BleDisconnected
                },
                Instant::now(),
            );
            nearby.drain_actions()
        };
        self.apply_nearby_actions(actions);
    }

    pub fn set_wifi_direct_ready(&self) {
        let actions = {
            let mut nearby = self.lock_nearby();
            nearby.on_event(RouterEvent::WifiDirectReady, Instant::now());
            nearby.drain_actions()
        };
        self.apply_nearby_actions(actions);
    }

    pub fn set_wifi_direct_failed(&self, reason: impl Into<String>) {
        let actions = {
            let mut nearby = self.lock_nearby();
            nearby.on_event(RouterEvent::WifiDirectFailed(reason.into()), Instant::now());
            nearby.drain_actions()
        };
        self.apply_nearby_actions(actions);
    }

    pub fn record_nearby_activity(&self) {
        let mut nearby = self.lock_nearby();
        nearby.on_event(RouterEvent::Activity, Instant::now());
        let _ = nearby.drain_actions();
    }

    /// True while remote iroh heartbeats should be suppressed (BLE/WFD active).
    pub fn nearby_iroh_suspended(&self) -> bool {
        self.lock_nearby().iroh_suspended()
    }

    /// Generate and retain the ephemeral credentials the Windows host publishes.
    pub fn create_wifi_direct_offer(
        &self,
        host_ip: impl Into<String>,
        port: u16,
    ) -> Result<WifiDirectOffer> {
        let offer = WifiDirectOffer::generate(host_ip, port)?;
        *self.nearby_offer.lock().unwrap_or_else(|e| e.into_inner()) = Some(offer.clone());
        Ok(offer)
    }

    pub fn wifi_direct_offer(&self) -> Option<WifiDirectOffer> {
        self.nearby_offer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn clear_wifi_direct_offer(&self) {
        *self.nearby_offer.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    // -- BLE control link ----------------------------------------------------

    /// Attaches a freshly connected GATT client. Android passes the trusted
    /// host id so it can send the authenticated hello immediately; Windows
    /// (host role) passes `None` and answers the phone's hello.
    pub fn nearby_attach(&self, mtu: u16, peer_hint: Option<String>) -> Result<Vec<Vec<u8>>> {
        let local: NodeId = self.local_id();
        let mut link = BleLink::new(local, self.identity_secret, mtu as usize);
        let mut out = Vec::new();
        if let Some(ref hint) = peer_hint {
            let peer: NodeId = hint
                .parse()
                .map_err(|e| CoreError::protocol(format!("bad BLE peer id: {e}")))?;
            if !self.trust.is_trusted(&peer) {
                return Err(CoreError::Unauthorized(format!(
                    "BLE peer {} is not paired",
                    hint
                )));
            }
            out.extend(link.hello(peer)?);
        }
        if let Ok(peer) = peer_hint.as_deref().unwrap_or_default().parse::<NodeId>() {
            self.ensure_nearby_peer(peer);
        }
        *self.nearby_link.lock().unwrap_or_else(|e| e.into_inner()) = Some(link);
        self.set_ble_connected(true);
        let packets = out.clone();
        for packet in &packets {
            self.emit_nearby_chunk(packet.clone());
        }
        Ok(out)
    }

    /// Feeds one GATT packet and applies any completed control message.
    pub fn nearby_receive(&self, packet: &[u8]) -> Result<Vec<Vec<u8>>> {
        let (out, rx) = {
            let mut slot = self.nearby_link.lock().unwrap_or_else(|e| e.into_inner());
            let link = slot
                .as_mut()
                .ok_or_else(|| CoreError::protocol("BLE link is not attached"))?;
            let (rx, out) = link.receive(packet)?;
            (out, rx)
        };
        if rx.became_ready {
            let peer = self
                .nearby_link
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .and_then(|link| link.peer());
            if let Some(peer) = peer {
                self.ensure_nearby_peer(peer);
            }
            self.set_ble_connected(true);
            log_info!("nearby", "BLE control link authenticated");
            // A file card may have warmed the access point before the phone
            // connected. Deliver that pending offer as soon as BLE is ready.
            if let Some(offer) = self.wifi_direct_offer() {
                self.nearby_send_offer(&offer);
            }
        }
        for packet in &out {
            self.emit_nearby_chunk(packet.clone());
        }
        if let Some(payload) = rx.payload {
            self.handle_nearby_payload(&payload)?;
        }
        Ok(out)
    }

    /// Returns true once the phone proved possession of the paired identity.
    pub fn nearby_ready(&self) -> bool {
        self.nearby_link
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|link| link.is_ready())
            .unwrap_or(false)
    }

    /// True while a GATT link object exists, even before the peer's hello.
    pub fn nearby_attached(&self) -> bool {
        self.nearby_link
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// True while the on-demand Wi-Fi Direct data channel is live.
    pub fn wifi_direct_active(&self) -> bool {
        self.lock_nearby().wifi_direct_active()
    }

    /// True while the channel is being negotiated (before the socket attaches).
    pub fn wifi_direct_starting(&self) -> bool {
        self.lock_nearby().wifi_direct_starting()
    }

    /// Stable, non-identifying advertisement badge derived from the node id.
    /// A paired phone can recompute it from the trusted host id without any
    /// extra secret, while plaintext device names never leave the host.
    pub fn nearby_badge(&self) -> [u8; 8] {
        use sha2::{Digest, Sha256};
        let id = self.local_id().to_string();
        let mut hasher = Sha256::new();
        hasher.update(b"airloom-ble-badge-v1");
        hasher.update(id.as_bytes());
        let digest = hasher.finalize();
        let mut out = [0u8; 8];
        out.copy_from_slice(&digest[..8]);
        out
    }

    pub fn nearby_detach(&self) {
        self.wfd_detach();
        if let Some(mut link) = self
            .nearby_link
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            link.reset();
        }
        self.set_ble_connected(false);
    }

    /// Attaches the Wi-Fi Direct tunnel after the platform exchanged the
    /// one-time token. `host` selects the directional frame keys.
    pub fn wfd_attach(self: &Arc<Self>, token: &str, host: bool) -> Result<()> {
        let (key, peer) = {
            let link = self.nearby_link.lock().unwrap_or_else(|e| e.into_inner());
            let link = link.as_ref().ok_or(CoreError::NoSession)?;
            let key = link
                .session_key()
                .ok_or_else(|| CoreError::protocol("BLE session key not established"))?;
            let peer = link
                .peer()
                .ok_or_else(|| CoreError::protocol("BLE peer not authenticated"))?;
            (key, peer)
        };
        let weak = Arc::downgrade(self);
        let sink: Arc<dyn Fn(Vec<u8>) + Send + Sync> = Arc::new(move |bytes| {
            if let Some(core) = weak.upgrade() {
                core.emit_wfd_chunk(bytes);
            }
        });
        let role = if host { WfdRole::Host } else { WfdRole::Client };
        let conn = WfdConnection::new(role, &key, token, peer, sink);
        let old = self
            .wfd_conn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace(conn.clone());
        if let Some(old) = old {
            old.close("replaced by a new Wi-Fi Direct tunnel");
        }
        // Every connection handle needs its own accept loop: incoming file and
        // directory requests arrive as streams on this tunnel, not on iroh.
        self.start_receiver(conn);
        self.set_wifi_direct_ready();
        log_info!(
            "nearby",
            "Wi-Fi Direct data tunnel attached ({})",
            if host { "host" } else { "client" }
        );
        Ok(())
    }

    /// Feeds TCP bytes read by the platform from the WFD socket.
    pub fn wfd_receive(&self, data: Vec<u8>) -> Result<()> {
        let conn = self
            .wfd_conn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or(CoreError::NoSession)?;
        if let Err(err) = conn.feed(&data) {
            log_warn!("nearby", "Wi-Fi Direct frame rejected: {err}");
            self.wfd_detach();
            self.set_wifi_direct_failed("Wi-Fi Direct authentication failed");
            return Err(err);
        }
        Ok(())
    }

    /// Closes the data tunnel. The platform calls this on idle release or when
    /// the TCP socket ends.
    pub fn wfd_detach(&self) {
        if let Some(conn) = self
            .wfd_conn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            conn.close("wifi-direct closed");
        }
    }

    pub fn wfd_is_active(&self) -> bool {
        self.wfd_conn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|conn| conn.is_online())
    }

    fn emit_wfd_chunk(&self, data: Vec<u8>) {
        if let Some(cb) = self.callbacks() {
            cb.on_wfd_chunk(data);
        }
    }

    /// Sends clipboard text over BLE. Returns false when the link is not ready
    /// (the caller should fall back to iroh).
    pub fn nearby_send_text(&self, text: &str) -> bool {
        self.nearby_send_json(serde_json::json!({ "t": "text", "text": text }))
    }

    pub fn nearby_send_notification(&self, notification: &NotificationMsg) -> bool {
        let value = serde_json::json!({
            "t": "notify",
            "package": notification.package.clone(),
            "app_name": notification.app_name.clone(),
            "title": notification.title.clone(),
            "body": notification.body.clone(),
            "posted_ms": notification.posted_ms,
        });
        self.nearby_send_json(value)
    }

    pub fn nearby_send_offer(&self, offer: &WifiDirectOffer) -> bool {
        self.nearby_send_json(serde_json::json!({
            "t": "offer",
            "ssid": offer.ssid,
            "passphrase": offer.passphrase,
            "host_ip": offer.host_ip,
            "port": offer.port,
            "token": offer.token,
            "expires_ms": offer.expires_ms,
        }))
    }

    fn nearby_send_json(&self, value: serde_json::Value) -> bool {
        let bytes = match serde_json::to_vec(&value) {
            Ok(bytes) => bytes,
            Err(err) => {
                log_warn!("nearby", "serializing BLE payload failed: {err}");
                return false;
            }
        };
        let out = {
            let mut slot = self.nearby_link.lock().unwrap_or_else(|e| e.into_inner());
            let Some(link) = slot.as_mut() else {
                return false;
            };
            match link.send(&bytes) {
                Ok(out) => out,
                Err(err) => {
                    log_warn!("nearby", "BLE send failed: {err}");
                    return false;
                }
            }
        };
        self.record_tx(bytes.len() as u64);
        for packet in out {
            self.emit_nearby_chunk(packet);
        }
        true
    }

    fn emit_nearby_chunk(&self, data: Vec<u8>) {
        if let Some(cb) = self.callbacks() {
            cb.on_nearby_chunk(data);
        }
    }

    fn handle_nearby_payload(&self, payload: &[u8]) -> Result<()> {
        let value: serde_json::Value = serde_json::from_slice(payload)?;
        let kind = value.get("t").and_then(|v| v.as_str()).unwrap_or_default();
        self.record_rx(payload.len() as u64);
        self.record_nearby_activity();
        match kind {
            "text" => {
                let text = value
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                if text.is_empty() {
                    return Ok(());
                }
                let _ = self.clipboard.filter_once(clipboard_hash_text(&text));
                if let Some(cb) = self.callbacks() {
                    cb.on_clipboard_text(text);
                }
            }
            "notify" => {
                let notification: NotificationMsg = serde_json::from_value(value)?;
                if !self.notifications.admit(&notification.dedup_key()) {
                    return Ok(());
                }
                if let Some(cb) = self.callbacks() {
                    cb.on_notification(notification);
                }
            }
            "offer" => {
                let offer: WifiDirectOffer = serde_json::from_value(value)?;
                if !offer.is_expired(now_ms()) {
                    if let Some(cb) = self.callbacks() {
                        cb.on_wifi_direct_offer(offer);
                    }
                }
            }
            "prepare" => {
                self.prepare_high_speed_local();
            }
            "ping" => {}
            other => log_debug!("nearby", "ignoring unknown BLE message type {other}"),
        }
        Ok(())
    }

    fn lock_nearby(&self) -> std::sync::MutexGuard<'_, SmartRouter> {
        self.nearby.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn on_iroh_channel(&self, channel: ChannelKind) {
        let actions = {
            let mut nearby = self.lock_nearby();
            nearby.on_event(RouterEvent::IrohChannel(channel), Instant::now());
            nearby.drain_actions()
        };
        self.apply_nearby_actions(actions);
    }

    fn tick_nearby(&self) {
        let actions = {
            let mut nearby = self.lock_nearby();
            nearby.tick(Instant::now());
            nearby.drain_actions()
        };
        self.apply_nearby_actions(actions);
    }

    fn apply_nearby_actions(&self, actions: Vec<RouterAction>) {
        for action in actions {
            match action {
                RouterAction::RouteChanged(route) => self.apply_nearby_route(route),
                RouterAction::SuspendIrohRemote => {
                    log_info!(
                        "nearby",
                        "BLE/Wi-Fi Direct active; remote iroh heartbeat paused"
                    )
                }
                RouterAction::ResumeIrohRemote => {
                    log_info!("nearby", "near-field idle; remote iroh heartbeat resumed")
                }
                RouterAction::StartWifiDirect => {
                    log_info!("nearby", "requesting on-demand Wi-Fi Direct setup");
                    if let Some(cb) = self.callbacks() {
                        cb.on_wifi_direct_prepare();
                    }
                }
                RouterAction::StopWifiDirect => {
                    log_info!("nearby", "stopping Wi-Fi Direct and releasing its radio")
                }
                RouterAction::FallbackToIroh(reason) => {
                    log_warn!("nearby", "falling back to iroh: {}", reason)
                }
                RouterAction::Diagnostic(message) => log_info!("nearby", "{}", message),
            }
        }
    }

    /// A BLE-authenticated phone is a paired, online peer even when no iroh
    /// session exists (for example after a cold start away from Wi-Fi).
    fn ensure_nearby_peer(&self, node_id: NodeId) {
        let name = self
            .trust
            .peers()
            .into_iter()
            .find(|p| p.node_id == node_id.to_string())
            .map(|p| p.device_name)
            .unwrap_or_else(|| "手机".to_string());
        let mut state = self.lock_state();
        let same = state
            .peer
            .as_ref()
            .map(|p| p.node_id == node_id.to_string())
            .unwrap_or(false);
        if same {
            return;
        }
        state.peer = Some(PeerSnapshot {
            node_id: node_id.to_string(),
            device_name: name,
            online: true,
            channel: ChannelKind::Bluetooth,
            channel_label: ChannelKind::Bluetooth.label().to_string(),
        });
    }

    fn apply_nearby_route(&self, route: NearbyRoute) {
        let channel = route.channel();
        let changed = {
            let mut state = self.lock_state();
            let changed = state.channel != channel;
            state.channel = channel;
            if let Some(peer) = state.peer.as_mut() {
                peer.channel = channel;
                peer.channel_label = channel.label().to_string();
                peer.online = true;
            }
            changed
        };
        if changed {
            self.notify_peer_state();
        }
    }

    pub fn transfers(&self) -> Vec<TransferUpdate> {
        self.lock_state().transfers.values().cloned().collect()
    }

    pub fn forget_peer(&self, node_id: &str) -> Result<bool> {
        let parsed = parse_node_id(node_id)?;
        self.trust.remove(&parsed)
    }

    // -- pairing -------------------------------------------------------------

    /// Issues a fresh one-time code and builds the QR payload.
    pub fn pairing_payload(&self) -> Result<PairingPayload> {
        let code = self.pairing.issue(DEFAULT_CODE_TTL);
        Ok(
            PairingPayload::new(self.local_id(), self.device_name(), code, self.relay_url())
                .with_direct_addresses(self.transport.direct_addresses()),
        )
    }

    /// Dials a scanned payload and completes pairing.
    pub async fn pair_device(self: &Arc<Self>, payload: &PairingPayload) -> Result<()> {
        payload.validate()?;
        let node = parse_node_id(&payload.node_id)?;
        if node == self.local_id() {
            return Err(CoreError::Pairing("cannot pair with the local node".into()));
        }
        if payload.device_name.trim().is_empty() {
            return Err(CoreError::Pairing("payload missing device name".into()));
        }
        log_info!(
            "pairing",
            "pairing with {} ({} direct address(es), relay={})",
            node,
            payload.direct_addresses.len(),
            payload.relay_url.as_deref().unwrap_or("none")
        );
        let result = self
            .dial_and_handshake(
                node,
                payload.direct_addresses.clone(),
                payload.relay_url.clone(),
                Some(payload.pair_code.clone()),
            )
            .await;
        if result.is_err() {
            log_warn!(
                "pairing",
                "pairing with {} failed: {:?}",
                node,
                result.as_ref().err()
            );
        }
        result
    }

    /// Re-dials the last peer (top-bar "待命" click).
    pub async fn reconnect(self: &Arc<Self>) -> Result<bool> {
        if self
            .lock_state()
            .session
            .as_ref()
            .map(|s| s.conn.is_online())
            .unwrap_or(false)
        {
            return Ok(true);
        }
        let target = {
            let state = self.lock_state();
            state
                .reconnect
                .as_ref()
                .map(|t| (t.node_id, t.addrs.clone(), t.relay.clone()))
        };
        let Some((node_id, addrs, relay)) = target else {
            log_debug!("pairing", "reconnect skipped: no cached peer address");
            return Ok(false);
        };
        self.dial_and_handshake(node_id, addrs, relay, None).await?;
        Ok(true)
    }

    /// Re-issues a pairing code for the current payload.
    pub fn refresh_pairing_code(&self) -> Result<PairingPayload> {
        self.pairing_payload()
    }

    // -- clipboard / notifications ------------------------------------------

    /// Sends clipboard text; deduplicated against recent local/remote digests.
    pub async fn send_clipboard_text(&self, text: &str) -> Result<bool> {
        let bytes = text.as_bytes().len();
        if bytes > MAX_CLIPBOARD_TEXT {
            return Err(CoreError::Transfer("clipboard text too large".into()));
        }
        let hash = clipboard_hash_text(text);
        if !self.clipboard.filter_once(hash) {
            log_debug!("clipboard", "skipping echo of recent clipboard digest");
            return Ok(false);
        }
        if self.nearby_send_text(text) {
            log_debug!("clipboard", "text delivered over BLE control link");
            return Ok(true);
        }
        let conn = self.active_conn()?;
        let payload = serde_json::to_vec(&ClipboardTextMsg {
            text: text.to_string(),
        })?;
        send_message(&conn, MsgKind::ClipboardText, &payload).await?;
        self.record_tx(payload.len() as u64);
        Ok(true)
    }

    /// Forwards an Android notification (deduped by package+title+body).
    pub async fn send_notification(&self, notification: &NotificationMsg) -> Result<bool> {
        if !self.notifications.admit(&notification.dedup_key()) {
            return Ok(false);
        }
        if notification.images.is_empty() && self.nearby_send_notification(notification) {
            log_debug!(
                "notifications",
                "notification delivered over BLE control link"
            );
            return Ok(true);
        }
        let conn = self.data_conn().await?;
        let payload = serde_json::to_vec(notification)?;
        if let Err(err) = send_message(&conn, MsgKind::Notification, &payload).await {
            if self.live_wfd_conn().is_some() {
                self.set_wifi_direct_failed("Wi-Fi Direct notification interrupted");
                if let Ok(fallback) = self.active_conn() {
                    log_debug!("notifications", "retrying notification over iroh");
                    send_message(&fallback, MsgKind::Notification, &payload).await?;
                    self.record_tx(payload.len() as u64);
                    return Ok(true);
                }
            }
            return Err(err);
        }
        self.record_tx(payload.len() as u64);
        Ok(true)
    }

    /// Sends a lossless original image; `target` tells the peer to set the
    /// clipboard or save a file.
    pub async fn send_clipboard_image(
        &self,
        bytes: &[u8],
        format: &str,
        target: ImageTarget,
        suggested_name: Option<String>,
    ) -> Result<()> {
        if bytes.is_empty() {
            return Err(CoreError::Transfer("empty image".into()));
        }
        if bytes.len() > MAX_CLIPBOARD_IMAGE {
            return Err(CoreError::Transfer("clipboard image too large".into()));
        }
        let conn = self.data_conn().await?;
        let using_wfd = self.live_wfd_conn().is_some();
        let mut result = self
            .send_clipboard_image_inner(&conn, bytes, format, target, suggested_name.clone())
            .await;
        if result.is_err() && using_wfd {
            self.set_wifi_direct_failed("Wi-Fi Direct image transfer interrupted");
            if let Ok(fallback) = self.active_conn() {
                log_debug!("clipboard", "retrying image over iroh");
                result = self
                    .send_clipboard_image_inner(&fallback, bytes, format, target, suggested_name)
                    .await;
            }
        }
        result
    }

    async fn send_clipboard_image_inner(
        &self,
        conn: &Arc<dyn ConnectionHandle>,
        bytes: &[u8],
        format: &str,
        target: ImageTarget,
        suggested_name: Option<String>,
    ) -> Result<()> {
        let mut stream = conn.open_bi().await?;
        write_stream_type(&mut stream.send, StreamType::Data).await?;
        let meta = ClipboardImageMeta {
            target,
            format: format.to_string(),
            byte_len: bytes.len() as u64,
            sha256: hex::encode(Sha256::digest(bytes)),
            suggested_name,
        };
        write_json_frame(&mut stream.send, MsgKind::ClipboardImageMeta, &meta).await?;
        write_frame(&mut stream.send, MsgKind::Blob, bytes).await?;
        stream.send.shutdown().await?;
        self.record_tx(bytes.len() as u64);
        Ok(())
    }

    // -- remote file browsing ------------------------------------------------

    /// Lists a directory on the paired peer.
    pub async fn list_remote_dir(&self, root: &str, rel: &str) -> Result<Vec<FileEntry>> {
        let req = DirListRequestMsg {
            root: root.to_string(),
            rel: rel.to_string(),
        };
        let payload = serde_json::to_vec(&req)?;
        let reply: Reply<Vec<FileEntry>> = self
            .data_roundtrip(MsgKind::DirListRequest, &payload)
            .await?;
        reply.into_result().map_err(CoreError::PathRejected)
    }

    /// Requests a 200 px JPEG thumbnail from the paired peer.
    pub async fn request_thumbnail(&self, root: &str, rel: &str) -> Result<Vec<u8>> {
        let req = ThumbnailRequestMsg {
            root: root.to_string(),
            rel: rel.to_string(),
        };
        let payload = serde_json::to_vec(&req)?;
        let reply: Reply<ThumbnailData> = self
            .data_roundtrip(MsgKind::ThumbnailRequest, &payload)
            .await?;
        let data = reply.into_result().map_err(CoreError::Transfer)?;
        data.to_bytes()
    }

    /// Lists the browse roots this host exposes to the peer.
    pub fn roots(&self) -> Vec<RootInfo> {
        self.files
            .roots()
            .iter()
            .map(|root| RootInfo {
                id: root.id.clone(),
                label: root.label.clone(),
            })
            .collect()
    }

    /// Lists the browse roots of the paired peer.
    pub async fn list_remote_roots(&self) -> Result<Vec<RootInfo>> {
        let payload = serde_json::to_vec(&RootsRequestMsg::default())?;
        let reply: Reply<Vec<RootInfo>> =
            self.data_roundtrip(MsgKind::RootsRequest, &payload).await?;
        reply.into_result().map_err(CoreError::PathRejected)
    }

    /// Deletes one file inside a whitelisted root on the paired peer.
    ///
    /// Directories are refused: the UI only offers per-file deletion.
    pub async fn delete_remote(&self, root: &str, rel: &str) -> Result<()> {
        let req = DeleteRequestMsg {
            root: root.to_string(),
            rel: rel.to_string(),
        };
        let payload = serde_json::to_vec(&req)?;
        let reply: Reply<()> = self
            .data_roundtrip(MsgKind::DeleteRequest, &payload)
            .await?;
        reply.into_result().map_err(CoreError::Transfer)?;
        Ok(())
    }

    // -- file transfer -------------------------------------------------------

    /// Pushes a local (whitelisted) file to the peer.
    pub async fn push_file(self: &Arc<Self>, root: &str, rel: &str) -> Result<String> {
        let src = self.files.resolve(root, rel)?;
        let meta = std::fs::metadata(&src)?;
        if !meta.is_file() {
            return Err(CoreError::Unsupported(
                "only regular files can be sent".into(),
            ));
        }
        let total = meta.len();
        let transfer_id = new_transfer_id();
        let name = file_label(rel);
        let conn = self.data_conn().await?;
        self.emit_progress(
            &transfer_id,
            TransferDirection::Send,
            &name,
            total,
            0,
            TransferState::Active,
            None,
        );
        let using_wfd = self.live_wfd_conn().is_some();
        let mut result = self
            .push_file_inner(&conn, &src, root, rel, total, &transfer_id)
            .await;
        if result.is_err() && using_wfd {
            // The tunnel vanished mid-flight. The receiver resumes by transfer
            // id, so reissuing the same transfer over iroh continues from the
            // acknowledged offset instead of restarting the file.
            self.set_wifi_direct_failed("Wi-Fi Direct transfer interrupted");
            if let Ok(fallback) = self.active_conn() {
                log_debug!("transfer", "retrying {} over iroh", transfer_id);
                result = self
                    .push_file_inner(&fallback, &src, root, rel, total, &transfer_id)
                    .await;
            }
        }
        self.finish_transfer(
            &transfer_id,
            &name,
            TransferDirection::Send,
            total,
            result.is_ok(),
            result.as_ref().err().map(|e| e.to_string()),
        );
        result.map(|_| transfer_id)
    }

    async fn push_file_inner(
        &self,
        conn: &Arc<dyn ConnectionHandle>,
        src: &Path,
        root: &str,
        rel: &str,
        total: u64,
        transfer_id: &str,
    ) -> Result<()> {
        let whole_hash = crate::files::hash_file(src).await?;
        let mut stream = conn.open_bi().await?;
        write_stream_type(&mut stream.send, StreamType::Data).await?;
        let start = FileStartMsg {
            transfer_id: transfer_id.to_string(),
            root: root.to_string(),
            rel: rel.to_string(),
            total_size: total,
            chunk_size: CHUNK_SIZE as u32,
        };
        write_json_frame(&mut stream.send, MsgKind::FileStart, &start).await?;

        let (kind, payload) = timeout(REQUEST_TIMEOUT, read_frame(&mut stream.recv)).await??;
        if kind != MsgKind::FileAck {
            return Err(CoreError::protocol("expected resume reply"));
        }
        let reply: Reply<FileResumeMsg> = serde_json::from_slice(&payload)?;
        let resume = reply.into_result().map_err(CoreError::Transfer)?;
        let start_offset = align_offset(resume.start_offset.min(total), CHUNK_SIZE as u64);

        let control = self.register_control(transfer_id);
        let mut sender = ChunkSender::open(src).await?;
        let progress = |n: u64| {
            self.emit_progress(
                transfer_id,
                TransferDirection::Send,
                &file_label(rel),
                total,
                n,
                TransferState::Active,
                None,
            );
        };
        sender
            .send(&mut stream.send, start_offset, total, &control, progress)
            .await?;

        let end = FileEndMsg {
            sha256: hex::encode(whole_hash),
        };
        write_json_frame(&mut stream.send, MsgKind::FileEnd, &end).await?;
        stream.send.shutdown().await?;
        let (kind, payload) = timeout(REQUEST_TIMEOUT, read_frame(&mut stream.recv)).await??;
        if kind != MsgKind::FileAck {
            return Err(CoreError::protocol("expected file ack"));
        }
        let ack: Reply<FileAckMsg> = serde_json::from_slice(&payload)?;
        let ack = ack.into_result().map_err(CoreError::Transfer)?;
        if !ack.ok {
            return Err(CoreError::Transfer(
                ack.error.unwrap_or_else(|| "peer rejected file".into()),
            ));
        }
        self.record_tx(total);
        Ok(())
    }

    /// Pulls a file from the peer into `dest_rel` under the output directory.
    pub async fn fetch_file(
        self: &Arc<Self>,
        root: &str,
        rel: &str,
        dest_rel: &str,
    ) -> Result<String> {
        let conn = self.data_conn().await?;
        let using_wfd = self.live_wfd_conn().is_some();
        let result = self.fetch_file_inner(&conn, root, rel, dest_rel).await;
        if result.is_err() && using_wfd {
            // Resume from the bytes already on disk; the peer honours the
            // receiver's chunk-aligned offset, so no full restart is needed.
            self.set_wifi_direct_failed("Wi-Fi Direct download interrupted");
            if let Ok(fallback) = self.active_conn() {
                log_debug!("transfer", "retrying download over iroh");
                return self.fetch_file_inner(&fallback, root, rel, dest_rel).await;
            }
        }
        result
    }

    async fn fetch_file_inner(
        &self,
        conn: &Arc<dyn ConnectionHandle>,
        root: &str,
        rel: &str,
        dest_rel: &str,
    ) -> Result<String> {
        let mut stream = conn.open_bi().await?;
        write_stream_type(&mut stream.send, StreamType::Data).await?;
        let req = PullFileRequestMsg {
            root: root.to_string(),
            rel: rel.to_string(),
            dest_rel: dest_rel.to_string(),
        };
        write_json_frame(&mut stream.send, MsgKind::PullFileRequest, &req).await?;

        let (kind, payload) = timeout(REQUEST_TIMEOUT, read_frame(&mut stream.recv)).await??;
        if kind != MsgKind::FileAck {
            return Err(CoreError::protocol("expected pull reply"));
        }
        let reply: Reply<FileStartMsg> = serde_json::from_slice(&payload)?;
        let start = reply.into_result().map_err(CoreError::Transfer)?;

        let dest_path = self.output.prepare(dest_rel)?;
        let total = start.total_size;
        let name = file_label(dest_rel);
        let transfer_id = start.transfer_id.clone();
        self.emit_progress(
            &transfer_id,
            TransferDirection::Receive,
            &name,
            total,
            0,
            TransferState::Active,
            None,
        );

        let resume = align_offset(OutputDir::resume_offset(&dest_path), CHUNK_SIZE as u64);
        let resume_msg = FileResumeMsg {
            start_offset: resume,
        };
        write_json_frame(&mut stream.send, MsgKind::FileResume, &resume_msg).await?;

        let control = self.register_control(&transfer_id);
        let mut receiver = ChunkReceiver::open(dest_path, total, resume).await?;
        let result = async {
            let progress = |n: u64| {
                self.emit_progress(
                    &transfer_id,
                    TransferDirection::Receive,
                    &name,
                    total,
                    n,
                    TransferState::Active,
                    None,
                );
            };
            receiver
                .receive(&mut stream.recv, &control, progress)
                .await?;

            let (kind, payload) = timeout(REQUEST_TIMEOUT, read_frame(&mut stream.recv)).await??;
            if kind != MsgKind::FileEnd {
                return Err(CoreError::protocol("expected file end"));
            }
            let end: FileEndMsg = serde_json::from_slice(&payload)?;
            let expected = parse_hex32(&end.sha256)?;
            let final_path = receiver.finish(Some(expected)).await?;
            log_info!(
                "files",
                "received {} bytes into {}",
                total,
                final_path.display()
            );

            let ack = Reply::Ok(FileAckMsg {
                ok: true,
                bytes_written: total,
                sha256: Some(end.sha256),
                error: None,
            });
            write_json_frame(&mut stream.send, MsgKind::FileAck, &ack).await?;
            stream.send.shutdown().await?;
            Ok(total)
        }
        .await;

        self.finish_transfer(
            &transfer_id,
            &name,
            TransferDirection::Receive,
            total,
            result.is_ok(),
            result.as_ref().err().map(|e| e.to_string()),
        );
        result.map(|_| transfer_id)
    }

    /// Pause / resume / cancel a transfer locally and tell the peer.
    pub async fn control_transfer(&self, transfer_id: &str, action: TransferAction) -> Result<()> {
        self.apply_transfer_action(transfer_id, action.clone());
        if let Some(conn) = self.data_conn().await.ok() {
            let msg = TransferControlMsg {
                transfer_id: transfer_id.to_string(),
                action,
                note: None,
            };
            let payload = serde_json::to_vec(&msg)?;
            let _ = send_message(&conn, MsgKind::TransferControl, &payload).await;
        }
        Ok(())
    }

    // -- internals -----------------------------------------------------------

    fn lock_state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn callbacks(&self) -> Option<Arc<dyn CoreCallbacks>> {
        self.callbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn active_conn(&self) -> Result<Arc<dyn ConnectionHandle>> {
        let state = self.lock_state();
        match &state.session {
            Some(session) if session.conn.is_online() => Ok(session.conn.clone()),
            _ => Err(CoreError::NoSession),
        }
    }

    /// Connection for bulk `0x02 Data`: the authenticated WFD tunnel when it is
    /// live, otherwise iroh. This is the single routing point for file,
    /// thumbnail, directory and image traffic.
    async fn data_conn(&self) -> Result<Arc<dyn ConnectionHandle>> {
        if let Some(conn) = self.live_wfd_conn() {
            log_debug!("nearby", "bulk data routed over Wi-Fi Direct");
            return Ok(conn);
        }
        if self.nearby_ready() {
            // Give the access point / join exactly the same 3s budget as the
            // platform handshake; after that the caller falls back to iroh.
            self.prepare_high_speed_channel();
            for _ in 0..30 {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                if let Some(conn) = self.live_wfd_conn() {
                    log_debug!("nearby", "bulk data routed over Wi-Fi Direct");
                    return Ok(conn);
                }
                if !self.nearby_wifi_direct_pending() {
                    break;
                }
            }
            log_debug!(
                "nearby",
                "Wi-Fi Direct not ready within 3s; bulk data uses iroh"
            );
        }
        self.active_conn()
    }

    /// One data-stream request that transparently retries on iroh when the WFD
    /// tunnel disappears after the route was selected.
    async fn data_roundtrip<T: DeserializeOwned>(
        &self,
        kind: MsgKind,
        payload: &[u8],
    ) -> Result<T> {
        let conn = self.data_conn().await?;
        let using_wfd = self.live_wfd_conn().is_some();
        match self.roundtrip(&conn, kind, payload).await {
            Ok(reply) => Ok(reply),
            Err(_err) if using_wfd => {
                self.set_wifi_direct_failed("Wi-Fi Direct request interrupted");
                log_debug!("nearby", "retrying {:?} over iroh", kind);
                let fallback = self.active_conn()?;
                self.roundtrip(&fallback, kind, payload).await
            }
            Err(err) => Err(err),
        }
    }

    fn live_wfd_conn(&self) -> Option<Arc<dyn ConnectionHandle>> {
        self.wfd_conn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|conn| conn.is_online())
            .map(|conn| conn.clone() as Arc<dyn ConnectionHandle>)
    }

    fn nearby_wifi_direct_pending(&self) -> bool {
        let nearby = self.lock_nearby();
        nearby.wifi_direct_active() || nearby.wifi_direct_starting()
    }

    fn record_tx(&self, bytes: u64) {
        let mut state = self.lock_state();
        state.tx_bytes = state.tx_bytes.saturating_add(bytes);
    }

    fn record_rx(&self, bytes: u64) {
        let mut state = self.lock_state();
        state.rx_bytes = state.rx_bytes.saturating_add(bytes);
    }

    fn peer_snapshot_locked(&self, state: &State) -> Option<PeerSnapshot> {
        let peer = state.peer.as_ref()?;
        let iroh_online = state
            .session
            .as_ref()
            .map(|s| s.conn.is_online())
            .unwrap_or(false);
        let (ble_online, wifi_direct) = {
            let nearby = self.lock_nearby();
            (nearby.ble_connected(), nearby.wifi_direct_active())
        };
        let online = iroh_online || ble_online || wifi_direct;
        let channel = if wifi_direct {
            ChannelKind::WifiDirect
        } else if ble_online && state.channel != ChannelKind::Lan {
            ChannelKind::Bluetooth
        } else if online {
            state.channel
        } else {
            ChannelKind::Standby
        };
        Some(PeerSnapshot {
            node_id: peer.node_id.clone(),
            device_name: peer.device_name.clone(),
            online,
            channel,
            channel_label: channel.label().to_string(),
        })
    }

    fn notify_peer_state(&self) {
        let snapshot = self.peer_snapshot();
        if let Some(cb) = self.callbacks() {
            cb.on_peer_state(snapshot);
        }
    }

    fn install_session(
        self: &Arc<Self>,
        conn: Arc<dyn ConnectionHandle>,
        peer: PeerSnapshot,
        target: ReconnectTarget,
    ) {
        let old = {
            let mut state = self.lock_state();
            let old = state.session.replace(Session { conn: conn.clone() });
            state.peer = Some(peer);
            state.channel = conn.channel();
            state.reconnect = Some(target);
            old
        };
        if let Some(old) = old {
            old.conn.close("replaced by a new session");
        }
        self.start_receiver(conn);
        self.notify_peer_state();
    }

    fn start_receiver(self: &Arc<Self>, conn: Arc<dyn ConnectionHandle>) {
        let weak = Arc::downgrade(self);
        let runtime = self.runtime.clone();
        self.runtime.spawn(async move {
            loop {
                match conn.accept_bi().await {
                    Ok(stream) => {
                        let Some(core) = weak.upgrade() else { break };
                        let task_runtime = runtime.clone();
                        task_runtime.spawn(async move {
                            if let Err(err) = core.handle_stream(stream).await {
                                log_warn!("protocol", "incoming stream failed: {err}");
                            }
                        });
                    }
                    Err(_) => break,
                }
            }
            if let Some(core) = weak.upgrade() {
                core.mark_disconnected(&conn);
            }
        });
    }

    fn mark_disconnected(&self, conn: &Arc<dyn ConnectionHandle>) {
        let mut state = self.lock_state();
        let is_current = state
            .session
            .as_ref()
            .map(|s| Arc::ptr_eq(&s.conn, conn))
            .unwrap_or(false);
        if is_current {
            state.session = None;
            state.channel = ChannelKind::Standby;
        }
        drop(state);
        self.notify_peer_state();
        if is_current {
            self.on_iroh_channel(ChannelKind::Standby);
        }
    }

    async fn dial_and_handshake(
        self: &Arc<Self>,
        node_id: NodeId,
        addrs: Vec<String>,
        relay: Option<String>,
        code: Option<String>,
    ) -> Result<()> {
        let effective_relay = relay.or_else(|| self.relay_url());
        let conn = self
            .transport
            .connect(node_id, &addrs, effective_relay.as_deref())
            .await?;
        match self
            .handshake_as_dialer(&conn, code, addrs, effective_relay)
            .await
        {
            Ok(()) => Ok(()),
            Err(err) => {
                conn.close("handshake failed");
                Err(err)
            }
        }
    }

    async fn handshake_as_dialer(
        self: &Arc<Self>,
        conn: &Arc<dyn ConnectionHandle>,
        code: Option<String>,
        fallback_addrs: Vec<String>,
        relay: Option<String>,
    ) -> Result<()> {
        let mut stream = timeout(HANDSHAKE_TIMEOUT, conn.open_bi()).await??;
        write_stream_type(&mut stream.send, StreamType::Control).await?;
        let request = HandshakeRequest {
            version: PROTOCOL_VERSION,
            device_name: self.device_name(),
            pair_code: code,
            direct_addresses: self.transport.direct_addresses(),
            relay_url: self.relay_url(),
        };
        write_json_frame(&mut stream.send, MsgKind::Handshake, &request).await?;
        stream.send.shutdown().await?;

        let (kind, response): (MsgKind, HandshakeResponse) =
            timeout(HANDSHAKE_TIMEOUT, read_json_frame(&mut stream.recv)).await??;
        if kind != MsgKind::Handshake {
            return Err(CoreError::protocol("expected handshake response"));
        }
        if !response.accepted {
            return Err(CoreError::Unauthorized(
                response
                    .reason
                    .unwrap_or_else(|| "peer rejected the handshake".into()),
            ));
        }
        let remote = conn.remote_id();
        self.trust.add(&remote, response.device_name.clone())?;
        let peer = PeerSnapshot {
            node_id: remote.to_string(),
            device_name: response.device_name,
            online: true,
            channel: conn.channel(),
            channel_label: conn.channel().label().to_string(),
        };
        let addrs = if response.direct_addresses.is_empty() {
            fallback_addrs
        } else {
            response.direct_addresses
        };
        let target = ReconnectTarget {
            node_id: remote,
            addrs,
            relay: response.relay_url.or(relay),
        };
        self.install_session(conn.clone(), peer, target);
        log_info!("pairing", "connected to {} ({})", remote, conn.channel());
        Ok(())
    }

    async fn respond_handshake(self: &Arc<Self>, conn: Arc<dyn ConnectionHandle>) -> Result<()> {
        let mut stream = timeout(HANDSHAKE_TIMEOUT, conn.accept_bi()).await??;
        let stream_type = read_stream_type(&mut stream.recv).await?;
        if stream_type != StreamType::Control {
            return Err(CoreError::protocol("handshake must use the control stream"));
        }
        let (kind, request): (MsgKind, HandshakeRequest) =
            timeout(HANDSHAKE_TIMEOUT, read_json_frame(&mut stream.recv)).await??;
        if kind != MsgKind::Handshake {
            return Err(CoreError::protocol("expected handshake request"));
        }
        if request.version != PROTOCOL_VERSION {
            return Err(CoreError::protocol("protocol version mismatch"));
        }
        let remote = conn.remote_id();
        let trusted = self.trust.is_trusted(&remote);
        let mut accepted = trusted;
        let mut reason: Option<String> = None;
        if !trusted {
            match request.pair_code.as_deref() {
                Some(code) if self.pairing.validate_and_consume(code) => {
                    accepted = true;
                }
                Some(_) => reason = Some("invalid or expired pairing code".into()),
                None => reason = Some("device is not paired".into()),
            }
        }
        let response = HandshakeResponse {
            version: PROTOCOL_VERSION,
            accepted,
            device_name: self.device_name(),
            reason: reason.clone(),
            channel: Some(conn.channel().label().to_string()),
            direct_addresses: self.transport.direct_addresses(),
            relay_url: self.relay_url(),
        };
        write_json_frame(&mut stream.send, MsgKind::Handshake, &response).await?;
        stream.send.shutdown().await?;

        if !accepted {
            return Err(CoreError::Unauthorized(
                reason.unwrap_or_else(|| "rejected".into()),
            ));
        }
        self.trust.add(&remote, request.device_name.clone())?;
        let name = request.device_name;
        let peer = PeerSnapshot {
            node_id: remote.to_string(),
            device_name: name,
            online: true,
            channel: conn.channel(),
            channel_label: conn.channel().label().to_string(),
        };
        let target = ReconnectTarget {
            node_id: remote,
            addrs: request.direct_addresses,
            relay: request.relay_url,
        };
        self.install_session(conn, peer, target);
        log_info!("pairing", "accepted connection from {remote}");
        Ok(())
    }

    async fn handle_stream(&self, mut stream: BiStream) -> Result<()> {
        let stream_type = read_stream_type(&mut stream.recv).await?;
        match stream_type {
            StreamType::Control => self.handle_control(stream).await,
            StreamType::Data => self.handle_data(stream).await,
        }
    }

    async fn handle_control(&self, mut stream: BiStream) -> Result<()> {
        let (kind, payload) = read_frame(&mut stream.recv).await?;
        self.record_rx(payload.len() as u64);
        match kind {
            MsgKind::Heartbeat => {
                let _: HeartbeatMsg = serde_json::from_slice(&payload)?;
                let reply = HeartbeatMsg { sent_ms: now_ms() };
                write_json_frame(&mut stream.send, MsgKind::Heartbeat, &reply).await?;
                stream.send.shutdown().await?;
                self.refresh_channel();
            }
            MsgKind::ClipboardText => {
                let msg: ClipboardTextMsg = serde_json::from_slice(&payload)?;
                let hash = clipboard_hash_text(&msg.text);
                // Register before handing text to the host so its clipboard
                // watcher does not echo it straight back.
                self.clipboard.remember(hash);
                if let Some(cb) = self.callbacks() {
                    cb.on_clipboard_text(msg.text);
                }
            }
            MsgKind::Notification => {
                let msg: NotificationMsg = serde_json::from_slice(&payload)?;
                if self.notifications.admit(&msg.dedup_key()) {
                    if let Some(cb) = self.callbacks() {
                        cb.on_notification(msg);
                    }
                }
            }
            MsgKind::TransferControl => {
                let msg: TransferControlMsg = serde_json::from_slice(&payload)?;
                self.apply_transfer_action(&msg.transfer_id, msg.action);
            }
            other => {
                return Err(CoreError::protocol(format!(
                    "unexpected control message {other:?}"
                )))
            }
        }
        Ok(())
    }

    async fn handle_data(&self, mut stream: BiStream) -> Result<()> {
        let (kind, payload) = read_frame(&mut stream.recv).await?;
        self.record_rx(payload.len() as u64);
        match kind {
            MsgKind::DirListRequest => {
                let req: DirListRequestMsg = serde_json::from_slice(&payload)?;
                let reply: Reply<Vec<FileEntry>> = match self.files.list(&req.root, &req.rel) {
                    Ok(entries) => Reply::Ok(entries),
                    Err(err) => Reply::Err(err.to_string()),
                };
                write_json_frame(&mut stream.send, MsgKind::DirListReply, &reply).await?;
                stream.send.shutdown().await?;
            }
            MsgKind::ThumbnailRequest => {
                let req: ThumbnailRequestMsg = serde_json::from_slice(&payload)?;
                let reply: Reply<ThumbnailData> =
                    match self
                        .files
                        .thumbnail_jpeg(&req.root, &req.rel, crate::files::THUMB_SIZE)
                    {
                        Ok(bytes) => Reply::Ok(ThumbnailData::new_jpeg(&bytes)),
                        Err(err) => Reply::Err(err.to_string()),
                    };
                write_json_frame(&mut stream.send, MsgKind::ThumbnailReply, &reply).await?;
                stream.send.shutdown().await?;
            }
            MsgKind::ClipboardImageMeta => {
                let meta: ClipboardImageMeta = serde_json::from_slice(&payload)?;
                let (blob_kind, blob) = read_frame(&mut stream.recv).await?;
                if blob_kind != MsgKind::Blob {
                    return Err(CoreError::protocol("expected image blob"));
                }
                if blob.len() as u64 != meta.byte_len
                    || hex::encode(Sha256::digest(&blob)) != meta.sha256
                {
                    return Err(CoreError::Transfer("image integrity check failed".into()));
                }
                self.deliver_image(meta, blob).await?;
            }
            MsgKind::FileStart => {
                let start: FileStartMsg = serde_json::from_slice(&payload)?;
                self.receive_push_file(stream, start).await?;
            }
            MsgKind::PullFileRequest => {
                let req: PullFileRequestMsg = serde_json::from_slice(&payload)?;
                self.serve_pull_file(stream, req).await?;
            }
            MsgKind::RootsRequest => {
                let reply: Reply<Vec<RootInfo>> = Reply::Ok(self.roots());
                write_json_frame(&mut stream.send, MsgKind::RootsReply, &reply).await?;
                stream.send.shutdown().await?;
            }
            MsgKind::DeleteRequest => {
                let req: DeleteRequestMsg = serde_json::from_slice(&payload)?;
                let result = async {
                    let path = self.files.resolve(&req.root, &req.rel)?;
                    let meta = std::fs::metadata(&path)?;
                    if meta.is_dir() {
                        return Err(CoreError::Unsupported(
                            "directories cannot be deleted remotely".into(),
                        ));
                    }
                    tokio::fs::remove_file(&path).await?;
                    log_info!("files", "deleted {} at peer request", path.display());
                    Ok::<(), CoreError>(())
                }
                .await;
                let reply: Reply<()> = match result {
                    Ok(()) => Reply::Ok(()),
                    Err(err) => Reply::Err(err.to_string()),
                };
                write_json_frame(&mut stream.send, MsgKind::DeleteReply, &reply).await?;
                stream.send.shutdown().await?;
            }
            other => {
                return Err(CoreError::protocol(format!(
                    "unexpected data message {other:?}"
                )))
            }
        }
        Ok(())
    }

    async fn deliver_image(&self, meta: ClipboardImageMeta, blob: Vec<u8>) -> Result<()> {
        let saved_path = if meta.target == ImageTarget::SaveFile {
            let name = sanitize_file_name(meta.suggested_name.as_deref().unwrap_or("clipboard"));
            let dest = self.output.prepare(&format!(
                "{}-{}.{}",
                name,
                now_ms(),
                sanitize_extension(&meta.format)
            ))?;
            tokio::fs::write(&dest, &blob).await?;
            Some(dest.display().to_string())
        } else {
            None
        };
        if let Some(cb) = self.callbacks() {
            cb.on_image(meta.target, meta.format, blob, saved_path);
        }
        Ok(())
    }

    async fn receive_push_file(&self, mut stream: BiStream, start: FileStartMsg) -> Result<()> {
        let transfer_id = start.transfer_id.clone();
        let name = file_label(&start.rel);
        let total = start.total_size;
        self.emit_progress(
            &transfer_id,
            TransferDirection::Receive,
            &name,
            total,
            0,
            TransferState::Active,
            None,
        );

        let dest = match self.output.prepare(&start.rel) {
            Ok(path) => path,
            Err(err) => {
                let reply: Reply<FileResumeMsg> = Reply::Err(err.to_string());
                write_json_frame(&mut stream.send, MsgKind::FileAck, &reply).await?;
                self.finish_transfer(
                    &transfer_id,
                    &name,
                    TransferDirection::Receive,
                    total,
                    false,
                    Some(err.to_string()),
                );
                return Ok(());
            }
        };
        if dest.is_dir() {
            let reply: Reply<FileResumeMsg> = Reply::Err("destination is a directory".into());
            write_json_frame(&mut stream.send, MsgKind::FileAck, &reply).await?;
            return Ok(());
        }

        let resume = align_offset(OutputDir::resume_offset(&dest), CHUNK_SIZE as u64);
        let reply: Reply<FileResumeMsg> = Reply::Ok(FileResumeMsg {
            start_offset: resume,
        });
        write_json_frame(&mut stream.send, MsgKind::FileAck, &reply).await?;

        let control = self.register_control(&transfer_id);
        let mut receiver = ChunkReceiver::open(dest, total, resume).await?;
        let progress = |n: u64| {
            self.emit_progress(
                &transfer_id,
                TransferDirection::Receive,
                &name,
                total,
                n,
                TransferState::Active,
                None,
            );
        };
        let outcome = async {
            receiver
                .receive(&mut stream.recv, &control, progress)
                .await?;
            let (kind, payload) = read_frame(&mut stream.recv).await?;
            if kind != MsgKind::FileEnd {
                return Err(CoreError::protocol("expected file end"));
            }
            let end: FileEndMsg = serde_json::from_slice(&payload)?;
            let expected = parse_hex32(&end.sha256)?;
            let final_path = receiver.finish(Some(expected)).await?;
            let ack = Reply::Ok(FileAckMsg {
                ok: true,
                bytes_written: total,
                sha256: Some(end.sha256),
                error: None,
            });
            write_json_frame(&mut stream.send, MsgKind::FileAck, &ack).await?;
            stream.send.shutdown().await?;
            Ok::<_, CoreError>(final_path)
        }
        .await;

        match &outcome {
            Ok(path) => log_info!("files", "saved incoming file to {}", path.display()),
            Err(err) => {
                let ack: Reply<FileAckMsg> = Reply::Err(err.to_string());
                let _ = write_json_frame(&mut stream.send, MsgKind::FileAck, &ack).await;
                let _ = stream.send.shutdown().await;
            }
        }
        self.finish_transfer(
            &transfer_id,
            &name,
            TransferDirection::Receive,
            total,
            outcome.is_ok(),
            outcome.as_ref().err().map(|e| e.to_string()),
        );
        Ok(())
    }

    async fn serve_pull_file(&self, mut stream: BiStream, req: PullFileRequestMsg) -> Result<()> {
        let result = self.serve_pull_file_inner(&mut stream, &req).await;
        if let Err(err) = &result {
            log_warn!("files", "pull request {} failed: {err}", req.rel);
            let ack: Reply<FileAckMsg> = Reply::Err(err.to_string());
            let _ = write_json_frame(&mut stream.send, MsgKind::FileAck, &ack).await;
            let _ = stream.send.shutdown().await;
        }
        Ok(())
    }

    async fn serve_pull_file_inner(
        &self,
        stream: &mut BiStream,
        req: &PullFileRequestMsg,
    ) -> Result<()> {
        if req.dest_rel.len() > MAX_REL_PATH {
            return Err(CoreError::PathRejected("destination path too long".into()));
        }
        let src = self.files.resolve(&req.root, &req.rel)?;
        let meta = std::fs::metadata(&src)?;
        if !meta.is_file() {
            return Err(CoreError::Unsupported(
                "only regular files can be served".into(),
            ));
        }
        let total = meta.len();
        let transfer_id = new_transfer_id();
        let name = file_label(&req.rel);
        let start = FileStartMsg {
            transfer_id: transfer_id.clone(),
            root: req.root.clone(),
            rel: req.rel.clone(),
            total_size: total,
            chunk_size: CHUNK_SIZE as u32,
        };
        let reply: Reply<FileStartMsg> = Reply::Ok(start);
        write_json_frame(&mut stream.send, MsgKind::FileAck, &reply).await?;
        self.emit_progress(
            &transfer_id,
            TransferDirection::Send,
            &name,
            total,
            0,
            TransferState::Active,
            None,
        );

        let (kind, payload) = read_frame(&mut stream.recv).await?;
        if kind != MsgKind::FileResume {
            return Err(CoreError::protocol("expected file resume"));
        }
        let resume: FileResumeMsg = serde_json::from_slice(&payload)?;
        let start_offset = align_offset(resume.start_offset.min(total), CHUNK_SIZE as u64);

        let whole_hash = crate::files::hash_file(&src).await?;
        let control = self.register_control(&transfer_id);
        let mut sender = ChunkSender::open(&src).await?;
        let progress = |n: u64| {
            self.emit_progress(
                &transfer_id,
                TransferDirection::Send,
                &name,
                total,
                n,
                TransferState::Active,
                None,
            );
        };
        let outcome = async {
            sender
                .send(&mut stream.send, start_offset, total, &control, progress)
                .await?;
            let end = FileEndMsg {
                sha256: hex::encode(whole_hash),
            };
            write_json_frame(&mut stream.send, MsgKind::FileEnd, &end).await?;
            stream.send.shutdown().await?;
            let (kind, payload) = timeout(REQUEST_TIMEOUT, read_frame(&mut stream.recv)).await??;
            if kind != MsgKind::FileAck {
                return Err(CoreError::protocol("expected transfer ack"));
            }
            let ack: Reply<FileAckMsg> = serde_json::from_slice(&payload)?;
            let ack = ack.into_result().map_err(CoreError::Transfer)?;
            if !ack.ok {
                return Err(CoreError::Transfer(
                    ack.error.unwrap_or_else(|| "receiver rejected file".into()),
                ));
            }
            Ok::<_, CoreError>(())
        }
        .await;
        self.finish_transfer(
            &transfer_id,
            &name,
            TransferDirection::Send,
            total,
            outcome.is_ok(),
            outcome.as_ref().err().map(|e| e.to_string()),
        );
        outcome
    }

    async fn roundtrip<T: DeserializeOwned>(
        &self,
        conn: &Arc<dyn ConnectionHandle>,
        kind: MsgKind,
        payload: &[u8],
    ) -> Result<T> {
        let mut stream = conn.open_bi().await?;
        write_stream_type(&mut stream.send, kind.stream_type()).await?;
        write_frame(&mut stream.send, kind, payload).await?;
        stream.send.shutdown().await?;
        let (_, reply) = timeout(REQUEST_TIMEOUT, read_frame(&mut stream.recv)).await??;
        self.record_rx(reply.len() as u64);
        Ok(serde_json::from_slice(&reply)?)
    }

    fn register_control(&self, transfer_id: &str) -> TransferControl {
        let control = TransferControl::new();
        self.lock_state()
            .controls
            .insert(transfer_id.to_string(), control.clone());
        control
    }

    fn apply_transfer_action(&self, transfer_id: &str, action: TransferAction) {
        let control = self.lock_state().controls.get(transfer_id).cloned();
        let Some(control) = control else {
            log_debug!("transfer", "control for unknown transfer {transfer_id}");
            return;
        };
        match action {
            TransferAction::Pause => control.pause(),
            TransferAction::Resume => control.resume(),
            TransferAction::Cancel => control.cancel(),
        }
        let state = match action {
            TransferAction::Pause => TransferState::Paused,
            TransferAction::Resume => TransferState::Active,
            TransferAction::Cancel => TransferState::Cancelled,
        };
        let update = {
            let mut guard = self.lock_state();
            if let Some(update) = guard.transfers.get_mut(transfer_id) {
                update.state = state;
                Some(update.clone())
            } else {
                None
            }
        };
        if let Some(update) = update {
            if let Some(cb) = self.callbacks() {
                cb.on_transfer(update);
            }
        }
    }

    fn emit_progress(
        &self,
        transfer_id: &str,
        direction: TransferDirection,
        name: &str,
        total: u64,
        transferred: u64,
        state: TransferState,
        error: Option<String>,
    ) {
        let update = TransferUpdate {
            transfer_id: transfer_id.to_string(),
            direction,
            name: name.to_string(),
            total,
            transferred: transferred.min(total),
            state,
            error,
        };
        {
            let mut guard = self.lock_state();
            guard
                .transfers
                .insert(transfer_id.to_string(), update.clone());
        }
        if let Some(cb) = self.callbacks() {
            cb.on_transfer(update);
        }
    }

    fn finish_transfer(
        &self,
        transfer_id: &str,
        name: &str,
        direction: TransferDirection,
        total: u64,
        success: bool,
        error: Option<String>,
    ) {
        self.lock_state().controls.remove(transfer_id);
        let state = if success {
            TransferState::Completed
        } else if error.as_deref() == Some("operation cancelled") {
            TransferState::Cancelled
        } else {
            TransferState::Failed
        };
        self.emit_progress(
            transfer_id,
            direction,
            name,
            total,
            if success { total } else { 0 },
            state,
            error,
        );
    }

    fn refresh_channel(&self) {
        let conn = self.active_conn().ok();
        let Some(conn) = conn else { return };
        self.on_iroh_channel(conn.channel());
    }

    /// Stops the endpoint and closes the session.
    pub async fn shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(session) = self.lock_state().session.take() {
            session.conn.close("shutdown");
        }
        self.transport.close().await;
        log_info!("core", "AirLoom core shut down");
    }

    pub fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::SeqCst)
    }
}

// ---------------------------------------------------------------------------
// Free helpers
// ---------------------------------------------------------------------------

fn load_or_create_identity(data_dir: &Path) -> Result<iroh::SecretKey> {
    let path = data_dir.join("node_secret.key");
    if let Ok(raw) = std::fs::read_to_string(&path) {
        let trimmed = raw.trim();
        if let Ok(bytes) = hex::decode(trimmed) {
            if bytes.len() == 32 {
                let mut key = [0u8; 32];
                key.copy_from_slice(&bytes);
                return Ok(iroh::SecretKey::from_bytes(&key));
            }
        }
        log_warn!("identity", "ignoring malformed {}", path.display());
    }
    let secret = iroh::SecretKey::generate();
    std::fs::write(&path, hex::encode(secret.to_bytes()))?;
    log_info!(
        "identity",
        "created new node identity at {}",
        path.display()
    );
    Ok(secret)
}

fn spawn_accept_loop(core: Weak<AirLoomCore>) {
    tokio::spawn(async move {
        loop {
            let Some(strong) = core.upgrade() else { break };
            if strong.is_shutdown() {
                break;
            }
            match strong.transport.accept().await {
                Ok(Some(conn)) => {
                    let core = strong.clone();
                    tokio::spawn(async move {
                        if let Err(err) = core.respond_handshake(conn.clone()).await {
                            log_warn!("pairing", "rejected inbound connection: {err}");
                            conn.close("handshake rejected");
                        }
                    });
                }
                Ok(None) => break,
                Err(err) => {
                    log_warn!("transport", "accept error: {err}");
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            }
        }
    });
}

fn start_heartbeat(core: Weak<AirLoomCore>) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(HEARTBEAT_INTERVAL).await;
            let Some(strong) = core.upgrade() else { break };
            if strong.is_shutdown() {
                break;
            }
            if let Ok(conn) = strong.active_conn() {
                if !strong.nearby_iroh_suspended() || conn.channel() == ChannelKind::Lan {
                    let hb = HeartbeatMsg { sent_ms: now_ms() };
                    if let Ok(payload) = serde_json::to_vec(&hb) {
                        let _ = send_message(&conn, MsgKind::Heartbeat, &payload).await;
                    }
                }
                strong.refresh_channel();
            }
        }
    });
}

fn start_nearby_timer(core: Weak<AirLoomCore>) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let Some(strong) = core.upgrade() else { break };
            if strong.is_shutdown() {
                break;
            }
            strong.tick_nearby();
        }
    });
}

async fn send_message(
    conn: &Arc<dyn ConnectionHandle>,
    kind: MsgKind,
    payload: &[u8],
) -> Result<()> {
    let mut stream = conn.open_bi().await?;
    write_stream_type(&mut stream.send, kind.stream_type()).await?;
    write_frame(&mut stream.send, kind, payload).await?;
    stream.send.shutdown().await?;
    Ok(())
}

async fn write_stream_type<W>(writer: &mut W, stream_type: StreamType) -> Result<()>
where
    W: AsyncWrite + Unpin + ?Sized,
{
    writer.write_all(&[stream_type.as_u8()]).await?;
    writer.flush().await?;
    Ok(())
}

async fn read_stream_type<R>(reader: &mut R) -> Result<StreamType>
where
    R: AsyncRead + Unpin + ?Sized,
{
    let raw = reader.read_u8().await?;
    StreamType::from_u8(raw)
        .ok_or_else(|| CoreError::protocol(format!("unknown stream type 0x{raw:02x}")))
}

fn new_transfer_id() -> String {
    let mut bytes = [0u8; 8];
    rand::rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn parse_hex32(raw: &str) -> Result<[u8; 32]> {
    let bytes =
        hex::decode(raw.trim()).map_err(|e| CoreError::Transfer(format!("bad sha256 hex: {e}")))?;
    if bytes.len() != 32 {
        return Err(CoreError::Transfer("sha256 must be 32 bytes".into()));
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Ok(out)
}

fn file_label(rel: &str) -> String {
    Path::new(rel)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| rel.to_string())
}

fn sanitize_file_name(raw: &str) -> String {
    let name = Path::new(raw)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "clipboard".to_string());
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.').to_string();
    if trimmed.is_empty() {
        "clipboard".to_string()
    } else {
        trimmed
    }
}

fn sanitize_extension(format: &str) -> String {
    let cleaned: String = format
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect::<String>()
        .to_ascii_lowercase();
    if cleaned.is_empty() {
        "bin".to_string()
    } else {
        cleaned
    }
}

#[cfg(test)]
fn base64_len(bytes: &[u8]) -> usize {
    base64::engine::general_purpose::STANDARD
        .encode(bytes)
        .len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn core_config(dir: &Path, name: &str) -> CoreConfig {
        CoreConfig::new(dir, name)
            .with_bind_addr("127.0.0.1:0".parse().unwrap())
            .with_relay(RelaySetting::Disabled)
    }

    #[test]
    fn id_helpers() {
        let id = new_transfer_id();
        assert_eq!(id.len(), 16);
        let hash = [7u8; 32];
        assert_eq!(parse_hex32(&hex::encode(hash)).unwrap(), hash);
        assert!(parse_hex32("zz").is_err());
        assert!(parse_hex32("00").is_err());
        assert_eq!(file_label("a/b/c.png"), "c.png");
        assert_eq!(sanitize_file_name("../../evil?.png"), "evil-.png");
        assert_eq!(sanitize_extension("PNG"), "png");
        assert_eq!(sanitize_extension("weird/..."), "weird");
        assert!(base64_len(b"x") > 0);
    }

    #[test]
    fn parse_hex32_roundtrip() {
        let hexed = hex::encode([0xabu8; 32]);
        assert_eq!(parse_hex32(&hexed).unwrap(), [0xabu8; 32]);
    }

    #[test]
    fn device_name_limits_are_documented() {
        assert!(crate::protocol::MAX_DEVICE_NAME >= 32);
        assert!(CHUNK_SIZE >= 1024 * 1024);
        assert_eq!(
            base64::engine::general_purpose::STANDARD.encode(b"hi"),
            "aGk="
        );
    }

    #[tokio::test]
    async fn start_and_status() {
        let dir = tempfile::tempdir().unwrap();
        let core = AirLoomCore::start(core_config(dir.path(), "Test Node"))
            .await
            .unwrap();
        assert_eq!(core.device_name(), "Test Node");
        let status = core.status();
        assert_eq!(status.local_id, core.local_id().to_string());
        assert!(status.peer.is_none());
        assert_eq!(status.channel, ChannelKind::Standby);
        // Output dir is created.
        assert!(Path::new(&status.output_dir).is_dir());
        // Pairing payload is valid.
        let payload = core.pairing_payload().unwrap();
        assert_eq!(payload.device_name, "Test Node");
        assert!(payload.validate().is_ok());
        assert!(payload
            .encode()
            .unwrap()
            .starts_with(crate::pairing::PAYLOAD_PREFIX));
        core.shutdown().await;
    }
}
