//! Orchestrator: pairing + trust, the dual-stream protocol pump, clipboard and
//! notification sync, the safe file service, and channel/state reporting.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use rand::RngCore;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;

use crate::chunk::{ChunkReceiver, ChunkSender, TransferControl};
use crate::error::{CoreError, Result};
use crate::files::{align_offset, FileAccess, OutputDir};
use crate::logging;
use crate::pairing::{
    self, BtPairFrame, PairingManager, PairingPayload, PairingScan, TrustStore, TrustedPeer,
    BT_PAIR_VERSION, DEFAULT_CODE_TTL, PAIRING_MARKER_WINDOW_MS,
};
use crate::protocol::{
    now_ms, read_frame, read_json_frame, write_frame, write_json_frame, ClipboardImageMeta,
    ClipboardTextMsg, DeleteRequestMsg, DirListRequestMsg, FileAckMsg, FileEndMsg, FileEntry,
    FileResumeMsg, FileStartMsg, HandshakeRequest, HandshakeResponse, HeartbeatMsg, ImageTarget,
    MsgKind, NotificationMsg, PullFileRequestMsg, Reply, RootInfo, RootsRequestMsg, StreamType,
    ThumbnailData, ThumbnailRequestMsg, TransferAction, TransferControlMsg, WfdSignal,
    WfdSignalKind, ALPN, CHUNK_SIZE, MAX_CLIPBOARD_IMAGE, MAX_CLIPBOARD_TEXT, MAX_DEVICE_NAME,
    MAX_REL_PATH, PROTOCOL_VERSION,
};
use crate::sync::{
    clipboard_hash_text, new_msg_id, ClipboardDeduper, MessageDeduper, NotificationDeduper,
};
use crate::transport::iroh::{
    parse_node_id, IrohConfig as IrohEndpointConfig, IrohTransport, RelayConfig as IrohRelayConfig,
};
use crate::transport::{
    BiStream, BleLink, BtLink, ChannelKind, ConnectionHandle, NearbyRoute, NodeId, RouterAction,
    RouterEvent, SmartRouter, Transport, WfdConnection, WfdRole, WifiDirectOffer,
};
use crate::{log_debug, log_info, log_warn};

/// Heartbeat cadence for liveness and channel refresh.
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(4);
/// Maximum silence before a missed heartbeat drops the active iroh session.
pub const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(8);
/// Fast iroh reconnect backoff sequence (capped at 8 s).
pub const RECONNECT_BACKOFF_SECS: [u64; 4] = [1, 2, 4, 8];
/// Handshake timeout.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Request/response timeout for directory listings and thumbnails.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Payloads above this size are held to the strict zero-traffic policy by
/// default: a send either rides LAN / Wi-Fi Direct or Bluetooth (when within
/// the configured Bluetooth direct cap), never silently spending cellular data.
pub const ZERO_TRAFFIC_MIN_BYTES: u64 = 5 * 1024 * 1024;
/// Default threshold (5 MiB) under which non-LAN transfers prefer Bluetooth.
pub const DEFAULT_BT_LIMIT_BYTES: u64 = ZERO_TRAFFIC_MIN_BYTES;
/// How long a large send waits for Wi-Fi Direct / WifiNetworkSpecifier
/// before it refuses (60s Android < 70s Core < 80s PC watchdog).
pub const ZERO_TRAFFIC_WAIT: Duration = Duration::from_secs(70);
/// Small payloads keep the legacy short pre-warm, then use the online path.
pub const SMALL_PAYLOAD_WAIT: Duration = Duration::from_secs(3);
/// Error prefix: Wi-Fi Direct was not ready inside the 15s budget.
pub const ZERO_TRAFFIC_TIMEOUT: &str = "WFD_ZERO_TRAFFIC_TIMEOUT";
/// Error prefix: this platform / adapter cannot do Wi-Fi Direct at all.
pub const ZERO_TRAFFIC_UNSUPPORTED: &str = "WFD_UNSUPPORTED";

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
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub saved_path: Option<String>,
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

    /// Bytes of the classic-Bluetooth RFCOMM stream to write to the socket.
    ///
    /// The core frames every write itself (4-byte big-endian length prefix);
    /// hosts only move the bytes.
    fn on_bluetooth_bytes(&self, _data: Vec<u8>) {}

    /// The RFCOMM control link became authenticated (`true`) or was detached.
    fn on_bluetooth_state(&self, _connected: bool) {}

    fn on_wfd_chunk(&self, _data: Vec<u8>) {}
    /// A peer asked this host to warm the high-speed channel.
    fn on_wifi_direct_prepare(&self) {}
    /// Platform should stop its Wi-Fi Direct host advertisement immediately.
    fn on_wifi_direct_stop(&self, _reason: String) {}
    /// Peer reported a Wi-Fi Direct abort reason; hosts can log it.
    fn on_wifi_direct_peer_abort(&self, _reason: String) {}
    /// Android receives the host's ephemeral Wi-Fi Direct offer here.
    fn on_wifi_direct_offer(&self, _offer: WifiDirectOffer) {}
    /// True while a large send/download is waiting for Wi-Fi Direct setup.
    fn on_wfd_waiting(&self, _waiting: bool) {}
    /// Peer sent a `BtWake` nudge over iroh requesting immediate RFCOMM dial.
    fn on_bt_wake(&self) {}
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct ReconnectTarget {
    node_id: Option<NodeId>,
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
    transfer_meta: HashMap<String, (Option<String>, Option<String>)>,
    reconnect: Option<ReconnectTarget>,
}

/// Trims and clamps a peer-supplied display name; empty names use `fallback`.
fn channel_display_name(kind: ChannelKind) -> &'static str {
    match kind {
        ChannelKind::WifiDirect => "Wi-Fi 直连",
        ChannelKind::Lan => "局域网",
        ChannelKind::Bluetooth => "蓝牙",
        ChannelKind::RemoteP2p => "远程 P2P",
        ChannelKind::Relay => "中继",
        ChannelKind::Standby => "远程",
    }
}

fn sanitize_peer_name(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim();
    let clamped: String = trimmed.chars().take(MAX_DEVICE_NAME).collect();
    let clamped = clamped.trim();
    if clamped.is_empty() {
        fallback.to_string()
    } else {
        clamped.to_string()
    }
}

/// The running AirLoom node.
pub struct AirLoomCore {
    transport: Arc<IrohTransport>,
    config: CoreConfig,
    /// Mutable display name (initialised from `config.device_name`); synced
    /// over the Bluetooth link and reported in status/pairing payloads.
    device_name: Mutex<String>,
    pairing: PairingManager,
    /// Phone-side pairing code: the BLE pairing marker and the expected code
    /// for the incoming `bt_pair` bootstrap frame are derived from it.
    pairing_marker_code: Mutex<Option<String>>,
    trust: TrustStore,
    clipboard: ClipboardDeduper,
    notifications: NotificationDeduper,
    /// Cross-transport `msg_id` dedup for text, notifications, images and
    /// Wi-Fi Direct offers.
    msg_deduper: MessageDeduper,
    files: FileAccess,
    output: OutputDir,
    state: Mutex<State>,
    nearby: Mutex<SmartRouter>,
    nearby_offer: Mutex<Option<WifiDirectOffer>>,
    nearby_link: Mutex<Option<BleLink>>,
    /// Classic-Bluetooth RFCOMM link (framed, encrypted). Preferred over the
    /// legacy GATT link for every nearby payload.
    bt_link: Mutex<Option<BtLink>>,
    /// Multiplexed data tunnel carried over `bt_link` for small files.
    bt_tunnel: Mutex<Option<Arc<WfdConnection>>>,
    wfd_conn: Mutex<Option<Arc<WfdConnection>>>,
    identity_secret: [u8; 32],
    callbacks: Mutex<Option<Arc<dyn CoreCallbacks>>>,
    /// Strict zero-traffic valve: when false (the default) large sends never
    /// fall back to a metered iroh path on their own.
    allow_mobile_data: AtomicBool,
    /// Configurable upper bound (bytes) for preferring Bluetooth file transfer.
    bt_limit_bytes: std::sync::atomic::AtomicU64,
    wfd_signal_seq: std::sync::atomic::AtomicU64,
    /// Self-reference used to spawn control-plane signals from `&self`.
    self_ref: Mutex<Weak<AirLoomCore>>,
    last_emitted_peer: Mutex<Option<Option<PeerSnapshot>>>,
    last_iroh_rx_ms: std::sync::atomic::AtomicU64,
    wfd_wait_cancelled: AtomicBool,
    wfd_wait_notify: Arc<tokio::sync::Notify>,
    iroh_reconnect_notify: Arc<tokio::sync::Notify>,
    iroh_backoff_reset: AtomicBool,
    iroh_dial_lock: tokio::sync::Mutex<()>,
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
        let cleaned = output.clean_stale_parts();
        if cleaned > 0 {
            log_info!("files", "removed {cleaned} stale .airloom-part file(s) on startup");
        }

        let device_name = config.device_name.clone();
        let core = Arc::new(Self {
            transport,
            config,
            device_name: Mutex::new(device_name),
            pairing: PairingManager::new(),
            pairing_marker_code: Mutex::new(None),
            trust,
            clipboard: ClipboardDeduper::default(),
            notifications: NotificationDeduper::default(),
            msg_deduper: MessageDeduper::default(),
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
                transfer_meta: HashMap::new(),
                reconnect: None,
            }),
            nearby: Mutex::new(SmartRouter::new()),
            nearby_offer: Mutex::new(None),
            nearby_link: Mutex::new(None),
            bt_link: Mutex::new(None),
            bt_tunnel: Mutex::new(None),
            wfd_conn: Mutex::new(None),
            identity_secret: secret_bytes,
            callbacks: Mutex::new(None),
            allow_mobile_data: AtomicBool::new(false),
            bt_limit_bytes: std::sync::atomic::AtomicU64::new(DEFAULT_BT_LIMIT_BYTES),
            wfd_signal_seq: std::sync::atomic::AtomicU64::new(0),
            self_ref: Mutex::new(Weak::new()),
            last_emitted_peer: Mutex::new(None),
            last_iroh_rx_ms: std::sync::atomic::AtomicU64::new(now_ms()),
            wfd_wait_cancelled: AtomicBool::new(false),
            wfd_wait_notify: Arc::new(tokio::sync::Notify::new()),
            iroh_reconnect_notify: Arc::new(tokio::sync::Notify::new()),
            // Trigger immediate first dial on cold start without waiting 1 s backoff.
            iroh_backoff_reset: AtomicBool::new(true),
            iroh_dial_lock: tokio::sync::Mutex::new(()),
            shutdown: AtomicBool::new(false),
            runtime: tokio::runtime::Handle::current(),
        });
        *core.self_ref.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(&core);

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
        start_iroh_auto_reconnect(Arc::downgrade(&core));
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
        self.device_name
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Renames this node (trimmed, clamped to `MAX_DEVICE_NAME`, non-empty).
    /// Updates what status/pairing payloads report and notifies a connected
    /// Bluetooth peer.
    pub fn set_device_name(&self, name: &str) -> Result<()> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(CoreError::InvalidPayload(
                "device name must not be empty".into(),
            ));
        }
        let clamped: String = trimmed.chars().take(MAX_DEVICE_NAME).collect();
        *self.device_name.lock().unwrap_or_else(|e| e.into_inner()) = clamped;
        self.send_name_over_bt();
        Ok(())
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
        self.peer_snapshot_locked(&state)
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

    /// Saved classic Bluetooth MAC of the first trusted peer that has one.
    /// Used by the desktop to dial a known phone without asking Windows again.
    pub fn trusted_bt_mac(&self) -> Option<String> {
        self.trust
            .peers()
            .into_iter()
            .find_map(|peer| peer.bt_mac.filter(|mac| !mac.trim().is_empty()))
    }

    /// Remembers the classic Bluetooth MAC for a trusted peer (PC side, after
    /// a successful RFCOMM session). Returns false for an unknown node id.
    pub fn set_trusted_bt_mac(&self, node_id: &str, mac: &str) -> Result<bool> {
        let peer = parse_node_id(node_id.trim())?;
        Ok(self.trust.set_bt_mac(&peer, mac))
    }

    // -- near-field routing --------------------------------------------------

    /// Pre-warm Wi-Fi Direct. Called when the file card opens or a file is
    /// dragged into the window; returns true when a setup was requested.
    ///
    /// Phase 1: BLE is optional. The request goes over the encrypted iroh
    /// control channel whenever the GATT link is absent.
    pub fn prepare_high_speed_channel(&self) -> bool {
        let prepared = self.prepare_high_speed_local();
        if prepared {
            self.record_nearby_activity();
        }
        // Only ask the peer once local preflight / router transition succeeded
        // (and the link is still waiting in `Starting`).
        if prepared && self.wifi_direct_starting() {
            self.request_wifi_direct_prepare();
        }
        prepared
    }

    fn prepare_high_speed_local(&self) -> bool {
        let now = Instant::now();
        let bt_ready = self.bt_ready();
        let live_iroh = self.active_conn().ok().map(|conn| conn.channel());
        let (prepared, actions) = {
            let mut nearby = self.lock_nearby();
            if bt_ready && !nearby.ble_connected() {
                nearby.on_event(RouterEvent::BleConnected, now);
            }
            if let Some(channel) = live_iroh {
                if nearby.iroh_channel() == ChannelKind::Standby {
                    nearby.on_event(RouterEvent::IrohChannel(channel), now);
                }
            }
            let prepared = nearby.prepare_high_speed(now);
            (prepared, nearby.drain_actions())
        };
        self.apply_nearby_actions(actions);
        prepared
    }

    /// Asks the peer to publish an advertisement. Uses the GATT control link
    /// when it is up, and the iroh control stream otherwise.
    fn request_wifi_direct_prepare(&self) {
        let (on_lan, active) = {
            let nearby = self.lock_nearby();
            (
                nearby.iroh_channel() == ChannelKind::Lan,
                nearby.wifi_direct_active(),
            )
        };
        if on_lan || active {
            return;
        }
        if self.bt_ready() {
            let mut signal = WfdSignal::new(WfdSignalKind::Prepare).with_msg_id(new_msg_id());
            signal.request_id = self.next_wfd_request_id();
            if self.send_wfd_json(&signal) {
                return;
            }
        }
        if self.nearby_ready() {
            self.nearby_send_json(serde_json::json!({ "t": "prepare" }));
            return;
        }
        let mut signal = WfdSignal::new(WfdSignalKind::Prepare).with_msg_id(new_msg_id());
        signal.request_id = self.next_wfd_request_id();
        self.spawn_control_signal(signal);
    }

    /// True when the strict zero-traffic valve lets a large send use iroh.
    pub fn allow_mobile_data(&self) -> bool {
        self.allow_mobile_data.load(Ordering::Relaxed)
    }

    /// Sets the "allow metered data for file transfers" preference.
    pub fn set_allow_mobile_data(&self, allow: bool) {
        self.allow_mobile_data.store(allow, Ordering::Relaxed);
        log_info!("nearby", "mobile data for file transfers allowed: {allow}");
    }

    pub fn bt_limit_bytes(&self) -> u64 {
        self.bt_limit_bytes.load(Ordering::Relaxed)
    }

    pub fn set_bt_limit_bytes(&self, bytes: u64) {
        self.bt_limit_bytes.store(bytes, Ordering::Relaxed);
        log_info!("nearby", "bluetooth direct transfer limit: {bytes}B");
    }

    fn next_wfd_request_id(&self) -> String {
        let seq = self.wfd_signal_seq.fetch_add(1, Ordering::Relaxed) + 1;
        format!("wfd-{seq}-{}", now_ms())
    }

    /// Publishes fresh Wi-Fi Direct credentials to the peer: GATT first, iroh
    /// control stream otherwise. Returns false when neither channel is usable.
    pub fn publish_wifi_direct_offer(&self, offer: &WifiDirectOffer) -> bool {
        if self.bt_ready() && self.nearby_send_offer(offer) {
            return true;
        }
        if self.nearby_ready() && self.nearby_send_offer(offer) {
            return true;
        }
        let signal = WfdSignal::new(WfdSignalKind::Offer)
            .with_offer(offer)
            .with_msg_id(new_msg_id());
        self.spawn_control_signal(signal)
    }

    /// Sends one Wi-Fi Direct control signal to the peer (Bluetooth first,
    /// iroh fallback). `reason` is carried for `Abort`.
    pub fn send_wfd_signal(&self, kind: WfdSignalKind, reason: Option<String>) {
        let mut signal = WfdSignal::new(kind).with_msg_id(new_msg_id());
        if let Some(reason) = reason {
            signal = signal.with_reason(reason);
        }
        if self.bt_ready() && self.send_wfd_json(&signal) {
            return;
        }
        self.spawn_control_signal(signal);
    }

    /// Sends a WFD signal over the Bluetooth control link as a typed payload.
    fn send_wfd_json(&self, signal: &WfdSignal) -> bool {
        let Ok(mut value) = serde_json::to_value(signal) else {
            return false;
        };
        if let Some(object) = value.as_object_mut() {
            object.insert("t".into(), serde_json::json!("wfd_signal"));
        }
        self.nearby_send_json(value)
    }

    /// Last Wi-Fi Direct failure reason (used for the `WFD_*` error codes).
    pub fn wifi_direct_error(&self) -> Option<String> {
        self.lock_nearby()
            .last_wifi_direct_error()
            .map(str::to_string)
    }

    /// Clears any lingering Wi-Fi Direct failure reason (e.g. Wi-Fi re-enabled).
    pub fn clear_wifi_direct_error(&self) {
        self.lock_nearby().clear_wifi_direct_error();
    }

    fn spawn_control_signal(&self, signal: WfdSignal) -> bool {
        let weak = {
            let slot = self.self_ref.lock().unwrap_or_else(|e| e.into_inner());
            Weak::clone(&slot)
        };
        let Some(strong) = weak.upgrade() else {
            return false;
        };
        if strong.active_conn().is_err() {
            log_debug!(
                "nearby",
                "WFD signal {:?} dropped: no control channel",
                signal.kind
            );
            return false;
        }
        self.runtime.spawn(async move {
            if let Err(err) = strong.send_control_signal(signal.clone()).await {
                log_debug!(
                    "nearby",
                    "WFD signal {:?} not delivered: {err}",
                    signal.kind
                );
            }
        });
        true
    }

    async fn send_control_signal(&self, signal: WfdSignal) -> Result<()> {
        let conn = self.active_conn()?;
        let payload = serde_json::to_vec(&signal)?;
        send_message(&conn, MsgKind::WifiDirectSignal, &payload).await
    }

    /// Applies an inbound Wi-Fi Direct control signal.
    fn handle_wfd_signal(&self, signal: WfdSignal) {
        log_debug!(
            "nearby",
            "WFD signal in: {:?} {}",
            signal.kind,
            signal.reason.as_deref().unwrap_or("")
        );
        match signal.kind {
            WfdSignalKind::Prepare => {
                // The peer wants a host advertisement; `prepare_high_speed_local`
                // already notifies `on_wifi_direct_prepare` on the Off -> Starting
                // transition, so only invoke it explicitly when already Starting.
                let was_idle = !self.wifi_direct_starting() && !self.wifi_direct_active();
                if self.prepare_high_speed_local() {
                    if !was_idle {
                        if let Some(cb) = self.callbacks() {
                            cb.on_wifi_direct_prepare();
                        }
                    }
                } else if self.lock_nearby().iroh_channel() == ChannelKind::Lan {
                    self.send_wfd_signal(
                        WfdSignalKind::Abort,
                        Some("电脑端已处于高速局域网直连，无需开启 Wi-Fi Direct".into()),
                    );
                }
            }
            WfdSignalKind::Offer => {
                let Some(offer) = signal.offer.as_ref() else {
                    log_warn!("nearby", "WFD offer signal without credentials");
                    return;
                };
                match offer.to_offer() {
                    Ok(offer) => {
                        if !self.admit_wfd_offer(&offer, &signal.msg_id) {
                            log_debug!("nearby", "duplicate WFD offer ignored (msg_id/token)");
                            return;
                        }
                        self.prepare_high_speed_local();
                        if let Some(cb) = self.callbacks() {
                            cb.on_wifi_direct_offer(offer);
                        }
                    }
                    Err(err) => log_warn!("nearby", "WFD offer rejected: {err}"),
                }
            }
            WfdSignalKind::Ready => {
                log_info!("nearby", "peer attached the Wi-Fi Direct tunnel");
            }
            WfdSignalKind::Abort => {
                let reason = signal
                    .reason
                    .unwrap_or_else(|| "peer aborted Wi-Fi Direct".into());
                if let Some(cb) = self.callbacks() {
                    cb.on_wifi_direct_peer_abort(reason.clone());
                }
                // Apply locally without echoing Abort back to the peer.
                self.fail_wifi_direct_local(reason);
            }
        }
    }

    /// Folds a WFD offer into the shared message deduper.
    ///
    /// `msg_id` is the stronger key; the offer token is kept as the backup so
    /// old peers (and retried offers) never produce a second callback. The
    /// token is deliberately not remembered after expiry, so a fresh offer
    /// with the same credentials is not needed.
    fn admit_wfd_offer(&self, offer: &WifiDirectOffer, msg_id: &str) -> bool {
        if !msg_id.is_empty() && !self.msg_deduper.admit(&format!("wfd:{msg_id}")) {
            return false;
        }
        self.msg_deduper.admit(&format!("offer:{}", offer.token))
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
        // Tell the peer the tunnel is up so its 15s budget can end early.
        self.send_wfd_signal(WfdSignalKind::Ready, None);
    }

    /// Updates the local router failure state without notifying the peer,
    /// preventing `Abort` ping-pong loops across endpoints.
    pub fn fail_wifi_direct_local(&self, reason: impl Into<String>) {
        let reason = reason.into();
        let actions = {
            let mut nearby = self.lock_nearby();
            nearby.on_event(
                RouterEvent::WifiDirectFailed(reason),
                Instant::now(),
            );
            nearby.drain_actions()
        };
        self.apply_nearby_actions(actions);
    }

    pub fn set_wifi_direct_failed(&self, reason: impl Into<String>) {
        let reason = reason.into();
        self.fail_wifi_direct_local(&reason);
        // Stop the peer advertising / waiting as well.
        self.send_wfd_signal(WfdSignalKind::Abort, Some(reason));
    }

    /// Host side: the Wi-Fi Direct advertisement reached `Started`, so the peer
    /// can associate now and the 15s "waiting for the phone" window starts here.
    pub fn wifi_direct_host_ready(&self) {
        let mut nearby = self.lock_nearby();
        nearby.wifi_direct_waiting_for_peer(Instant::now());
    }

    pub fn record_nearby_activity(&self) {
        let mut nearby = self.lock_nearby();
        nearby.on_event(RouterEvent::Activity, Instant::now());
        let _ = nearby.drain_actions();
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

    /// Updates the cached host offer after fallback port / virtual adapter IP resolution.
    pub fn update_wifi_direct_offer(&self, offer: &WifiDirectOffer) {
        *self.nearby_offer.lock().unwrap_or_else(|e| e.into_inner()) = Some(offer.clone());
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

    /// The single trusted peer used for the rotating nearby token.
    ///
    /// A phase-2 install normally pairs with exactly one peer. When more than
    /// one is trusted the most recently paired one wins (ties break on node
    /// id), so re-pairing a new phone takes over immediately.
    fn nearby_peer(&self) -> Option<NodeId> {
        let mut peers = self.trust.peers();
        peers.sort_by(|a, b| {
            b.paired_ms
                .cmp(&a.paired_ms)
                .then_with(|| a.node_id.cmp(&b.node_id))
        });
        peers
            .first()
            .and_then(|peer| parse_node_id(&peer.node_id).ok())
    }

    /// X25519 shared secret with the trusted peer, the same derivation the
    /// control link uses for its session key.
    fn nearby_shared_secret(&self) -> Option<[u8; 32]> {
        let peer = self.nearby_peer()?;
        crate::transport::ble_link::derive_key(&self.identity_secret, &self.local_id(), &peer).ok()
    }

    /// Lowercase hex of the current privacy code, empty when unpaired.
    pub fn nearby_token(&self) -> String {
        self.nearby_token_at(now_unix())
    }

    /// Lowercase hex of the privacy code for `unix_secs`' window. Exposed for
    /// tests and diagnostics; empty when no peer is paired.
    pub fn nearby_token_at(&self, unix_secs: u64) -> String {
        let Some(shared) = self.nearby_shared_secret() else {
            return String::new();
        };
        hex::encode(crate::nearby_token::token_for(
            shared,
            crate::nearby_token::window_start(unix_secs),
        ))
    }

    /// Accepts a 10-byte hex token from the current or either adjacent window
    /// (clock skew). False for garbage, wrong lengths or an unpaired node.
    pub fn nearby_token_matches(&self, hex_token: &str) -> bool {
        if hex_token.len() != crate::nearby_token::NEARBY_TOKEN_BYTES * 2 {
            return false;
        }
        let Ok(token) = hex::decode(hex_token) else {
            return false;
        };
        let Some(shared) = self.nearby_shared_secret() else {
            return false;
        };
        crate::nearby_token::matches(shared, now_unix(), &token)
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

    // -- classic-Bluetooth control link --------------------------------------

    /// Attaches a fresh RFCOMM stream.
    ///
    /// Android passes the trusted host id: the client role sends the encrypted
    /// hello immediately and returns the framed bytes to write to the socket.
    /// The Windows host passes `None`, waits for the phone's hello and answers
    /// through `bt_feed`.
    pub fn bt_attach(&self, mtu: u16, peer_hint: Option<String>) -> Result<Vec<u8>> {
        // Replace any stale stream; the state callback only fires when a link
        // actually existed, so an attach never emits a spurious disconnect.
        if self.bt_attached() {
            self.bt_detach();
        }
        let local: NodeId = self.local_id();
        let mut link = BtLink::new(local, self.identity_secret, mtu as usize);
        let mut initial = Vec::new();
        let client_session = match peer_hint {
            Some(ref hint) => {
                let peer: NodeId = hint
                    .parse()
                    .map_err(|e| CoreError::protocol(format!("bad Bluetooth peer id: {e}")))?;
                if !self.trust.is_trusted(&peer) {
                    return Err(CoreError::Unauthorized(format!(
                        "Bluetooth peer {} is not paired",
                        hint
                    )));
                }
                initial = link.attach_client(peer)?;
                link.session_key().map(|key| (key, peer))
            }
            None => None,
        };
        *self.bt_link.lock().unwrap_or_else(|e| e.into_inner()) = Some(link);
        if let Some((session_key, peer)) = client_session {
            self.start_bt_tunnel(WfdRole::Client, session_key, peer);
            self.ensure_nearby_peer(peer);
            self.set_ble_connected(true);
            self.emit_bluetooth_state(true);
            self.notify_peer_state();
            log_info!("nearby", "Bluetooth control link authenticated (client)");
        }
        Ok(initial)
    }

    /// Feeds raw RFCOMM bytes (any chunk size) and dispatches every completed
    /// encrypted payload. Outgoing wire bytes leave through
    /// `on_bluetooth_bytes`.
    pub fn bt_feed(&self, bytes: Vec<u8>) -> Result<()> {
        let (out, payloads, became_ready, peer, session_key) = {
            let mut slot = self.bt_link.lock().unwrap_or_else(|e| e.into_inner());
            let link = slot
                .as_mut()
                .ok_or_else(|| CoreError::protocol("Bluetooth link is not attached"))?;
            let was_ready = link.is_ready();
            let (out, payloads) = link.feed(&bytes)?;
            let became_ready = !was_ready && link.is_ready();
            (out, payloads, became_ready, link.peer(), link.session_key())
        };
        self.record_tx(out.len() as u64);
        self.emit_bluetooth_bytes(out);
        if became_ready {
            if let (Some(key), Some(peer)) = (session_key, peer) {
                self.start_bt_tunnel(WfdRole::Host, key, peer);
            }
            if let Some(peer) = peer {
                self.ensure_nearby_peer(peer);
            }
            self.set_ble_connected(true);
            self.emit_bluetooth_state(true);
            self.notify_peer_state();
            log_info!("nearby", "Bluetooth control link authenticated");
            // Push our display name so the peer can rename us in its trust store.
            self.send_name_over_bt();
            // A file card may have warmed the access point before the phone
            // connected. Deliver that pending offer as soon as the link is up.
            if let Some(offer) = self.wifi_direct_offer() {
                self.nearby_send_offer(&offer);
            }
        }
        for payload in payloads {
            if payload.starts_with(b"AWF1") {
                if let Some(tunnel) = self.live_bt_tunnel() {
                    if let Err(err) = tunnel.feed(&payload) {
                        log_warn!("nearby", "Bluetooth tunnel frame rejected: {err}");
                    }
                }
                continue;
            }
            if let Err(err) = self.handle_nearby_payload(&payload) {
                log_warn!("nearby", "Bluetooth payload rejected: {err}");
            }
        }
        Ok(())
    }

    fn start_bt_tunnel(&self, role: WfdRole, session_key: [u8; 32], peer: NodeId) {
        let Some(strong) = self.weak_self().upgrade() else {
            return;
        };
        let weak = Arc::downgrade(&strong);
        let sink: Arc<dyn Fn(Vec<u8>) + Send + Sync> = Arc::new(move |bytes| {
            if let Some(core) = weak.upgrade() {
                let _ = core.bt_send_bytes(&bytes);
            }
        });
        let conn = WfdConnection::new_with_channel(
            role,
            &session_key,
            "airloom-bt-tunnel",
            peer,
            sink,
            ChannelKind::Bluetooth,
        );
        let old = strong
            .bt_tunnel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace(conn.clone());
        if let Some(old) = old {
            old.close("replaced by a new Bluetooth tunnel");
        }
        strong.start_receiver(conn, false);
    }

    /// Drops the RFCOMM link, switches SmartRouter immediately (without
    /// disturbing any active iroh session or ReconnectTarget), and triggers an
    /// iroh reconnect probe if iroh is currently offline.
    pub fn bt_detach(&self) {
        if let Some(tunnel) = self
            .bt_tunnel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            tunnel.close("bluetooth detached");
        }
        if let Some(mut link) = self
            .bt_link
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            link.reset();
        }
        // Keep SmartRouter aligned with the live iroh session (if any) before
        // dropping BLE so the switch to iroh happens with zero delay.
        if let Ok(conn) = self.active_conn() {
            self.on_iroh_channel(conn.channel());
        }
        self.set_ble_connected(false);
        self.emit_bluetooth_state(false);
        self.notify_peer_state();
        if !self.is_shutdown() && self.active_conn().is_err() {
            self.trigger_iroh_reconnect();
        }
    }

    /// Diagnostic summary of the current route and iroh link state after `bt_detach`.
    pub fn iroh_route_diag(&self) -> String {
        let route = self.lock_nearby().route().channel().label().to_string();
        let iroh = match self.active_conn() {
            Ok(conn) => format!("online({})", conn.channel().label()),
            Err(_) => {
                if self.trust.peers().is_empty() {
                    "offline(no_peer)".to_string()
                } else {
                    "offline(reconnect_triggered)".to_string()
                }
            }
        };
        format!("route={route} iroh={iroh}")
    }

    /// Sends a lightweight keepalive ping over the active Bluetooth RFCOMM link.
    pub fn bt_ping(&self) -> bool {
        self.bt_ready() && self.nearby_send_json(serde_json::json!({ "t": "ping" }))
    }

    /// Sends a lightweight `BtWake` control message over the active `iroh`
    /// session so the desktop dials classic-Bluetooth RFCOMM right away.
    pub fn send_bt_wake(&self) -> bool {
        let Ok(conn) = self.active_conn() else {
            return false;
        };
        self.runtime.spawn(async move {
            if let Err(err) = send_message(&conn, MsgKind::BtWake, b"{}").await {
                log_debug!("nearby", "BtWake send failed: {err}");
            }
        });
        true
    }

    /// True once the peer proved possession of the paired identity.
    pub fn bt_ready(&self) -> bool {
        self.bt_link
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|link| link.is_ready())
            .unwrap_or(false)
    }

    /// True while a link object exists, even before the peer's hello.
    pub fn bt_attached(&self) -> bool {
        self.bt_link
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// Attaches the Wi-Fi Direct tunnel after the platform exchanged the
    /// one-time token. `host` selects the directional frame keys.
    ///
    /// Phase 1: the GATT link is optional. When it is absent the tunnel key is
    /// derived from the one-time token, which only ever travelled over an
    /// authenticated channel (iroh QUIC or the BLE-encrypted control link).
    pub fn wfd_attach(self: &Arc<Self>, token: &str, host: bool) -> Result<()> {
        let bt_session = {
            let link = self.bt_link.lock().unwrap_or_else(|e| e.into_inner());
            link.as_ref()
                .and_then(|link| match (link.session_key(), link.peer()) {
                    (Some(key), Some(peer)) => Some((key, peer)),
                    _ => None,
                })
        };
        let ble_session = bt_session.or_else(|| {
            let link = self.nearby_link.lock().unwrap_or_else(|e| e.into_inner());
            link.as_ref()
                .and_then(|link| match (link.session_key(), link.peer()) {
                    (Some(key), Some(peer)) => Some((key, peer)),
                    _ => None,
                })
        });
        let (key, peer) = match ble_session {
            Some(pair) => pair,
            None => {
                let peer = self.peer_node_id().ok_or(CoreError::NoSession)?;
                (wfd_master_key(token), peer)
            }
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
        self.start_receiver(conn, false);
        self.set_wifi_direct_ready();
        self.notify_peer_state();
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
        self.record_nearby_activity();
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
        let actions = {
            let mut nearby = self.lock_nearby();
            nearby.on_event(RouterEvent::WifiDirectStopped, Instant::now());
            nearby.drain_actions()
        };
        self.apply_nearby_actions(actions);
        self.notify_peer_state();
    }

    pub fn wfd_is_active(&self) -> bool {
        self.wfd_conn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|conn| conn.is_online())
    }

    fn emit_wfd_chunk(&self, data: Vec<u8>) {
        self.record_nearby_activity();
        if let Some(cb) = self.callbacks() {
            cb.on_wfd_chunk(data);
        }
    }

    /// Sends clipboard text over the nearby control link. Returns false when
    /// no link is ready (the caller should fall back to iroh).
    pub fn nearby_send_text(&self, text: &str) -> bool {
        self.nearby_send_json(serde_json::json!({
            "t": "text",
            "msg_id": new_msg_id(),
            "text": text,
        }))
    }

    pub fn nearby_send_notification(&self, notification: &NotificationMsg) -> bool {
        let msg_id = if notification.msg_id.is_empty() {
            new_msg_id()
        } else {
            notification.msg_id.clone()
        };
        let value = serde_json::json!({
            "t": "notify",
            "msg_id": msg_id,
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
            "msg_id": new_msg_id(),
            "ssid": offer.ssid,
            "passphrase": offer.passphrase,
            "host_ip": offer.host_ip,
            "port": offer.port,
            "token": offer.token,
            "expires_ms": offer.expires_ms,
            "frequency_mhz": offer.frequency_mhz,
            "bssid": offer.bssid,
        }))
    }

    fn nearby_send_json(&self, value: serde_json::Value) -> bool {
        let bytes = match serde_json::to_vec(&value) {
            Ok(bytes) => bytes,
            Err(err) => {
                log_warn!("nearby", "serializing nearby payload failed: {err}");
                return false;
            }
        };
        // The classic-Bluetooth link owns nearby traffic whenever it exists;
        // the legacy GATT path is only for hosts that never attach one.
        if self.bt_attached() {
            return self.bt_send_bytes(&bytes);
        }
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

    /// Frames `bytes` through the Bluetooth link and hands the wire bytes to
    /// the host callback. Returns false when the link is absent or not ready.
    fn bt_send_bytes(&self, bytes: &[u8]) -> bool {
        let out = {
            let mut slot = self.bt_link.lock().unwrap_or_else(|e| e.into_inner());
            let Some(link) = slot.as_mut() else {
                return false;
            };
            if !link.is_ready() {
                return false;
            }
            match link.send(bytes) {
                Ok(out) => out,
                Err(err) => {
                    log_warn!("nearby", "Bluetooth send failed: {err}");
                    return false;
                }
            }
        };
        self.record_tx(bytes.len() as u64);
        self.emit_bluetooth_bytes(out);
        true
    }

    /// Pushes this node's display name and current `(relay_url, direct_addresses)`
    /// over an already-ready Bluetooth RFCOMM link.
    pub fn sync_bt_reachability(&self) {
        self.send_name_over_bt();
    }

    /// Sends `{"t":"name","device_name":...,"relay_url":...,"direct_addresses":...}`
    /// when a classic-Bluetooth link is attached and ready; a no-op otherwise.
    fn send_name_over_bt(&self) {
        if !self.bt_attached() {
            return;
        }
        let (relay_url, direct_addresses) = self.local_reachability();
        let value = serde_json::json!({
            "t": "name",
            "device_name": self.device_name(),
            "relay_url": relay_url,
            "direct_addresses": direct_addresses,
        });
        self.nearby_send_json(value);
    }

    fn current_bt_peer(&self) -> Option<NodeId> {
        self.bt_link
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(|link| link.peer())
    }

    fn emit_nearby_chunk(&self, data: Vec<u8>) {
        if let Some(cb) = self.callbacks() {
            cb.on_nearby_chunk(data);
        }
    }

    fn emit_bluetooth_bytes(&self, data: Vec<u8>) {
        if data.is_empty() {
            return;
        }
        if let Some(cb) = self.callbacks() {
            cb.on_bluetooth_bytes(data);
        }
    }

    fn emit_bluetooth_state(&self, connected: bool) {
        if let Some(cb) = self.callbacks() {
            cb.on_bluetooth_state(connected);
        }
    }

    fn weak_self(&self) -> Weak<AirLoomCore> {
        let slot = self.self_ref.lock().unwrap_or_else(|e| e.into_inner());
        Weak::clone(&slot)
    }

    fn handle_nearby_payload(&self, payload: &[u8]) -> Result<()> {
        let value: serde_json::Value = serde_json::from_slice(payload)?;
        let kind = value.get("t").and_then(|v| v.as_str()).unwrap_or_default();
        let msg_id = value
            .get("msg_id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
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
                // Remember the fingerprint before the by-id check so a
                // channel without ids still applies local echo filtering.
                let _ = self.clipboard.filter_once(clipboard_hash_text(&text));
                if !msg_id.is_empty() && !self.msg_deduper.admit(&msg_id) {
                    log_debug!("nearby", "duplicate Bluetooth text dropped ({msg_id})");
                    return Ok(());
                }
                if let Some(cb) = self.callbacks() {
                    cb.on_clipboard_text(text);
                }
            }
            "notify" => {
                let notification: NotificationMsg = serde_json::from_value(value)?;
                if !msg_id.is_empty() && !self.msg_deduper.admit(&msg_id) {
                    log_debug!(
                        "nearby",
                        "duplicate Bluetooth notification dropped ({msg_id})"
                    );
                    return Ok(());
                }
                if !self.notifications.admit(&notification.dedup_key()) {
                    return Ok(());
                }
                if let Some(cb) = self.callbacks() {
                    cb.on_notification(notification);
                }
            }
            "offer" => {
                let offer: WifiDirectOffer = serde_json::from_value(value)?;
                if !self.admit_wfd_offer(&offer, &msg_id) {
                    log_debug!("nearby", "duplicate Bluetooth WFD offer dropped");
                    return Ok(());
                }
                if !offer.is_expired(now_ms()) {
                    self.prepare_high_speed_local();
                    if let Some(cb) = self.callbacks() {
                        cb.on_wifi_direct_offer(offer);
                    }
                }
            }
            "img" => {
                // Clipboard images that fit the metered-data budget never
                // touch iroh: they arrive base64-encoded on this link.
                if !msg_id.is_empty() && !self.msg_deduper.admit(&msg_id) {
                    log_debug!("nearby", "duplicate Bluetooth image dropped ({msg_id})");
                    return Ok(());
                }
                let name = value
                    .get("name")
                    .and_then(|v| v.as_str())
                    .filter(|name| !name.is_empty())
                    .unwrap_or("clipboard")
                    .to_string();
                let format = value
                    .get("format")
                    .and_then(|v| v.as_str())
                    .filter(|format| !format.is_empty())
                    .unwrap_or("png")
                    .to_string();
                let encoded = value
                    .get("data_b64")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                let blob = BASE64_STANDARD.decode(encoded).map_err(|_| {
                    CoreError::protocol("Bluetooth image payload is not valid base64")
                })?;
                let target = match value.get("target").and_then(|v| v.as_str()) {
                    Some("save_file") => ImageTarget::SaveFile,
                    _ => ImageTarget::Clipboard,
                };
                let meta = ClipboardImageMeta {
                    target,
                    format,
                    byte_len: blob.len() as u64,
                    sha256: hex::encode(Sha256::digest(&blob)),
                    suggested_name: Some(name),
                };
                let Some(core) = self.weak_self().upgrade() else {
                    return Ok(());
                };
                let runtime = self.runtime.clone();
                runtime.spawn(async move {
                    if let Err(err) = core.deliver_image(meta, blob).await {
                        log_warn!("clipboard", "Bluetooth image delivery failed: {err}");
                    }
                });
            }
            "wfd_signal" => {
                let signal: WfdSignal = serde_json::from_value(value)?;
                self.handle_wfd_signal(signal);
            }
            "prepare" => {
                self.prepare_high_speed_local();
            }
            "name" => {
                let Some(peer) = self.current_bt_peer() else {
                    return Ok(());
                };
                let raw = value
                    .get("device_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                let name = sanitize_peer_name(raw, "");
                if !name.is_empty() && !self.trust.rename(&peer, &name) {
                    log_debug!("nearby", "ignoring name update from an untrusted peer");
                    return Ok(());
                }
                let relay_url = value
                    .get("relay_url")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let direct_addresses: Vec<String> = value
                    .get("direct_addresses")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str())
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                if !direct_addresses.is_empty() || relay_url.is_some() {
                    self.trust
                        .set_reachability(&peer, direct_addresses.clone(), relay_url.clone());
                    {
                        let mut state = self.lock_state();
                        let prev = state.reconnect.take();
                        let merged_addrs = if direct_addresses.is_empty() {
                            prev.as_ref().map(|t| t.addrs.clone()).unwrap_or_default()
                        } else {
                            direct_addresses
                        };
                        let merged_relay = relay_url.or_else(|| prev.and_then(|t| t.relay));
                        state.reconnect = Some(ReconnectTarget {
                            node_id: Some(peer),
                            addrs: merged_addrs,
                            relay: merged_relay,
                        });
                    }
                    if !self.is_shutdown() && self.active_conn().is_err() {
                        self.trigger_iroh_reconnect();
                    }
                }
                if !name.is_empty() {
                    let mut state = self.lock_state();
                    if let Some(local_peer) = state.peer.as_mut() {
                        if local_peer.node_id == peer.to_string() {
                            local_peer.device_name = name.clone();
                        }
                    }
                }
                self.notify_peer_state();
            }
            "ping" => {
                let _ = self.nearby_send_json(serde_json::json!({ "t": "pong" }));
            }
            "pong" => {}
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
                RouterAction::StartWifiDirect => {
                    log_info!("nearby", "requesting on-demand Wi-Fi Direct setup");
                    if let Some(cb) = self.callbacks() {
                        cb.on_wifi_direct_prepare();
                    }
                }
                RouterAction::StopWifiDirect => {
                    log_info!("nearby", "stopping Wi-Fi Direct and releasing its radio");
                    let on_lan = self.lock_nearby().iroh_channel() == ChannelKind::Lan;
                    if let Some(cb) = self.callbacks() {
                        cb.on_wifi_direct_stop(if on_lan {
                            "lan_active".into()
                        } else {
                            "router_stop".into()
                        });
                    }
                    if on_lan {
                        self.send_wfd_signal(
                            WfdSignalKind::Abort,
                            Some("已切换为局域网直连，无需 Wi-Fi Direct".into()),
                        );
                    }
                }
                RouterAction::FallbackToIroh(reason) => {
                    log_warn!("nearby", "falling back to iroh: {}", reason)
                }
                RouterAction::Diagnostic(message) => {
                    log_info!("nearby", "{}", message);
                    if message.contains("5s LAN probe window") {
                        self.log_active_iroh_diagnostics("iroh still on Relay after 5s");
                    }
                }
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
        {
            let mut state = self.lock_state();
            state.channel = channel;
            if let Some(peer) = state.peer.as_mut() {
                peer.channel = channel;
                peer.channel_label = channel.label().to_string();
                peer.online = channel.is_online();
            }
        }
        self.notify_peer_state();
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
        self.pairing_payload_with_bt(None)
    }

    /// Same as [`Self::pairing_payload`], with the host's classic-bluetooth
    /// MAC embedded so the scanning phone can bond the near-field link.
    pub fn pairing_payload_with_bt(&self, bt_mac: Option<String>) -> Result<PairingPayload> {
        let code = self.pairing.issue(DEFAULT_CODE_TTL);
        let (relay_url, direct_addresses) = self.local_reachability();
        Ok(
            PairingPayload::new(self.local_id(), self.device_name(), code, relay_url)
                .with_direct_addresses(direct_addresses)
                .with_bt_mac(bt_mac),
        )
    }

    /// Addresses this node advertises to a peer for later iroh auto-connect.
    fn local_reachability(&self) -> (Option<String>, Vec<String>) {
        (self.relay_url(), self.transport.direct_addresses())
    }

    // -- QR v2 + Bluetooth pairing bootstrap --------------------------------

    /// Stores the phone-side 6-digit pairing code (shown on the PC / scanned
    /// from the QR). Drives the BLE pairing marker and the expected code in an
    /// incoming `bt_pair` frame.
    pub fn set_pairing_code(&self, code: &str) -> Result<()> {
        let trimmed = code.trim();
        if !pairing::is_six_digit_code(trimmed) {
            return Err(CoreError::InvalidPayload(
                "pairing code must be exactly 6 digits".into(),
            ));
        }
        *self
            .pairing_marker_code
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(trimmed.to_string());
        Ok(())
    }

    pub fn clear_pairing_code(&self) {
        *self
            .pairing_marker_code
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn pairing_code_active(&self) -> bool {
        self.pairing_marker_code
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// PC side: is there a live one-time code (QR dialog open / recently shown)?
    pub fn pairing_pending(&self) -> bool {
        self.pairing.current().is_some()
    }

    /// Current 30 s BLE pairing marker for the stored code, if any.
    pub fn pairing_marker_now(&self) -> Option<Vec<u8>> {
        let code = self
            .pairing_marker_code
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()?;
        let now = now_ms();
        let window_start = now / PAIRING_MARKER_WINDOW_MS * PAIRING_MARKER_WINDOW_MS;
        Some(pairing::pairing_marker(&code, window_start).to_vec())
    }

    /// PC side: does `token` match the pending pairing code's marker windows?
    pub fn pairing_marker_matches(&self, token: &[u8]) -> bool {
        let Some(code) = self.pairing.current() else {
            return false;
        };
        pairing::pairing_marker_matches(&code, token, now_ms())
    }

    /// Builds the v2 QR scan payload (issuing a pending code if needed).
    pub fn pairing_scan_payload(&self, bt_name: &str) -> Result<(PairingScan, u64)> {
        let code = match self.pairing.current() {
            Some(code) => code,
            None => self.pairing.issue(DEFAULT_CODE_TTL),
        };
        let expires_ms = self
            .pairing
            .expires_ms()
            .unwrap_or_else(|| now_ms().saturating_add(120_000));
        let bt_name = bt_name.trim();
        let name = if bt_name.is_empty() {
            self.device_name()
        } else {
            bt_name.to_string()
        };
        let scan = PairingScan::new(name, code, expires_ms);
        Ok((scan, expires_ms))
    }

    /// PC side: the `bt_pair` request written inside the OS-encrypted RFCOMM
    /// socket once the devices are bonded.
    pub fn bt_pair_request(&self) -> Result<Vec<u8>> {
        let Some(code) = self.pairing.current() else {
            return Err(CoreError::Pairing("no pending pairing code".into()));
        };
        let (relay_url, direct_addresses) = self.local_reachability();
        BtPairFrame::Request {
            v: BT_PAIR_VERSION,
            code,
            node_id: self.local_id().to_string(),
            device_name: self.device_name(),
            relay_url,
            direct_addresses,
        }
        .to_bytes()
    }

    /// Phone side: answers a `bt_pair` bootstrap frame. Returns `Ok(None)` for
    /// any other JSON frame so the caller can hand it to the encrypted BtLink
    /// path.
    pub fn bt_pair_answer(&self, payload: &[u8]) -> Result<Option<Vec<u8>>> {
        let value: serde_json::Value = match serde_json::from_slice(payload) {
            Ok(value) => value,
            Err(_) => return Ok(None),
        };
        let Some(kind) = value.get("t").and_then(|v| v.as_str()) else {
            return Ok(None);
        };
        if kind != "bt_pair" {
            return Ok(None);
        }
        let frame = BtPairFrame::from_bytes(payload)?;
        let BtPairFrame::Request {
            v,
            code,
            node_id,
            device_name,
            relay_url,
            direct_addresses,
        } = frame
        else {
            return Err(CoreError::Protocol(
                "expected a bt_pair request frame".into(),
            ));
        };
        if v != BT_PAIR_VERSION {
            return Err(CoreError::Protocol(format!(
                "unsupported Bluetooth pairing version {v}"
            )));
        }
        let expected = self
            .pairing_marker_code
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(expected) = expected else {
            return Err(CoreError::Pairing(
                "pairing code mismatch (no code set)".into(),
            ));
        };
        if !pairing::constant_time_eq(expected.as_bytes(), code.as_bytes()) {
            return Err(CoreError::Pairing("pairing code mismatch".into()));
        }
        let peer = parse_node_id(node_id.trim())?;
        let name = sanitize_peer_name(&device_name, "电脑");
        self.trust.add(&peer, name)?;
        {
            let mut state = self.lock_state();
            state.reconnect = Some(ReconnectTarget {
                node_id: Some(peer),
                addrs: direct_addresses,
                relay: relay_url,
            });
        }
        self.clear_pairing_code();
        let (local_relay, local_addrs) = self.local_reachability();
        let reply = BtPairFrame::Ok {
            v: BT_PAIR_VERSION,
            code,
            node_id: self.local_id().to_string(),
            device_name: self.device_name(),
            relay_url: local_relay,
            direct_addresses: local_addrs,
        };
        Ok(Some(reply.to_bytes()?))
    }

    /// PC side: accepts the phone's `bt_pair_ok` reply, consuming the pending
    /// pairing code and trusting the phone.
    pub fn bt_pair_accept(&self, payload: &[u8]) -> Result<String> {
        let frame = BtPairFrame::from_bytes(payload)?;
        let BtPairFrame::Ok {
            v,
            code,
            node_id,
            device_name,
            relay_url,
            direct_addresses,
        } = frame
        else {
            return Err(CoreError::Protocol(
                "expected a bt_pair_ok reply frame".into(),
            ));
        };
        if v != BT_PAIR_VERSION {
            return Err(CoreError::Protocol(format!(
                "unsupported Bluetooth pairing version {v}"
            )));
        }
        if !self.pairing.validate_and_consume(&code) {
            return Err(CoreError::Pairing("pairing code mismatch".into()));
        }
        let peer = parse_node_id(node_id.trim())?;
        let name = sanitize_peer_name(&device_name, "手机");
        self.trust.add(&peer, name)?;
        {
            let mut state = self.lock_state();
            state.reconnect = Some(ReconnectTarget {
                node_id: Some(peer),
                addrs: direct_addresses,
                relay: relay_url,
            });
        }
        Ok(peer.to_string())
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

    fn reconnect_target(&self) -> Option<(NodeId, Vec<String>, Option<String>)> {
        let cached = {
            let state = self.lock_state();
            state
                .reconnect
                .as_ref()
                .and_then(|t| t.node_id.map(|id| (id, t.addrs.clone(), t.relay.clone())))
        };
        if cached.is_some() {
            return cached;
        }
        self.trust
            .peers()
            .first()
            .and_then(|p| {
                p.node_id.parse::<NodeId>().ok().map(|id| {
                    (
                        id,
                        p.last_addrs.clone(),
                        p.last_relay.clone().or_else(|| self.relay_url()),
                    )
                })
            })
    }

    /// Resets auto-reconnect backoff and wakes the background iroh dialer immediately.
    pub fn trigger_iroh_reconnect(&self) {
        if self.is_shutdown() {
            return;
        }
        self.iroh_backoff_reset.store(true, Ordering::SeqCst);
        self.iroh_reconnect_notify.notify_waiters();
    }

    pub fn is_peer_online(&self) -> bool {
        self.peer_snapshot().map(|p| p.online).unwrap_or(false)
    }

    /// Re-dials the last peer (top-bar "待命" click).
    pub async fn reconnect(self: &Arc<Self>) -> Result<bool> {
        self.iroh_backoff_reset.store(true, Ordering::SeqCst);
        if self.active_conn().is_ok() {
            return Ok(true);
        }
        let _dial_guard = self.iroh_dial_lock.lock().await;
        if self.is_shutdown() {
            return Ok(false);
        }
        if self.active_conn().is_ok() {
            return Ok(true);
        }
        let Some((node_id, addrs, relay)) = self.reconnect_target() else {
            log_debug!("pairing", "reconnect skipped: no paired peer");
            return Ok(false);
        };
        timeout(
            crate::transport::iroh::CONNECT_TIMEOUT,
            self.dial_and_handshake(node_id, addrs, relay, None),
        )
        .await??;
        Ok(true)
    }

    /// Re-issues a pairing code for the current payload.
    pub fn refresh_pairing_code(&self) -> Result<PairingPayload> {
        self.pairing_payload_with_bt(None)
    }

    /// Re-issues a pairing code, keeping the host's bluetooth MAC hint.
    pub fn refresh_pairing_code_with_bt(&self, bt_mac: Option<String>) -> Result<PairingPayload> {
        self.pairing_payload_with_bt(bt_mac)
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
        if self.bt_ready() && self.nearby_send_text(text) {
            log_debug!("clipboard", "text delivered over Bluetooth control link");
            return Ok(true);
        }
        let conn = self.active_conn()?;
        let payload = serde_json::to_vec(&ClipboardTextMsg {
            msg_id: new_msg_id(),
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
        if notification.images.is_empty()
            && self.bt_ready()
            && self.nearby_send_notification(notification)
        {
            log_debug!(
                "notifications",
                "notification delivered over Bluetooth control link"
            );
            return Ok(true);
        }
        let conn = self.data_conn().await?;
        let mut notification = notification.clone();
        if notification.msg_id.is_empty() {
            notification.msg_id = new_msg_id();
        }
        let payload = serde_json::to_vec(&notification)?;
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
        // Images inside the zero-traffic budget ride the control link, even
        // when no iroh session exists. Larger images keep the iroh/WFD path.
        if bytes.len() as u64 <= self.bt_limit_bytes() && self.bt_ready() {
            let target_label = match target {
                ImageTarget::SaveFile => "save_file",
                ImageTarget::Clipboard => "clipboard",
            };
            let value = serde_json::json!({
                "t": "img",
                "msg_id": new_msg_id(),
                "name": suggested_name.clone().unwrap_or_else(|| "clipboard".into()),
                "format": format,
                "data_b64": BASE64_STANDARD.encode(bytes),
                "target": target_label,
            });
            if self.nearby_send_json(value) {
                log_debug!("clipboard", "image delivered over Bluetooth control link");
                return Ok(());
            }
        }
        let conn = self.data_conn_for(bytes.len() as u64).await?;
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

    /// Lists the browse roots this host exposes to the peer (hides internal
    /// upload staging directories such as `outbox` and `share`).
    pub fn roots(&self) -> Vec<RootInfo> {
        self.files
            .roots()
            .iter()
            .filter(|root| root.id != "outbox" && root.id != "share")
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
    ///
    /// Large files go through the strict zero-traffic valve: LAN / Wi-Fi Direct
    /// only, unless the user explicitly allowed metered data.
    pub async fn push_file(self: &Arc<Self>, root: &str, rel: &str) -> Result<String> {
        let (src, total) = self.local_file(root, rel)?;
        let conn = self.data_conn_for(total).await?;
        self.push_file_via(root, rel, &src, total, &conn).await
    }

    /// Sends a local file over iroh regardless of the zero-traffic policy.
    ///
    /// This is the explicit "改用中继发送" confirmation path offered after the
    /// valve refused a large send.
    pub async fn push_file_over_relay(self: &Arc<Self>, root: &str, rel: &str) -> Result<String> {
        let (src, total) = self.local_file(root, rel)?;
        let conn = self.active_conn()?;
        log_info!("transfer", "user confirmed relay send for {rel} ({total}B)");
        self.push_file_via(root, rel, &src, total, &conn).await
    }

    fn local_file(&self, root: &str, rel: &str) -> Result<(PathBuf, u64)> {
        let src = self.files.resolve(root, rel)?;
        let meta = std::fs::metadata(&src)?;
        if !meta.is_file() {
            return Err(CoreError::Unsupported(
                "only regular files can be sent".into(),
            ));
        }
        Ok((src, meta.len()))
    }

    async fn push_file_via(
        self: &Arc<Self>,
        root: &str,
        rel: &str,
        src: &Path,
        total: u64,
        conn: &Arc<dyn ConnectionHandle>,
    ) -> Result<String> {
        let transfer_id = new_transfer_id();
        let name = file_label(rel);
        self.set_transfer_meta(
            &transfer_id,
            Some(channel_display_name(conn.channel()).to_string()),
            None,
        );
        self.emit_progress(
            &transfer_id,
            TransferDirection::Send,
            &name,
            total,
            0,
            TransferState::Active,
            None,
        );
        let control = self.register_control(&transfer_id);
        let using_wfd = self.live_wfd_conn().is_some_and(|live| Arc::ptr_eq(&live, conn));
        let mut result = tokio::select! {
            res = self.push_file_inner(conn, src, root, rel, total, &transfer_id, &control) => res,
            _ = control.wait_cancelled() => Err(CoreError::Cancelled),
        };
        let user_cancelled =
            control.is_cancelled() || matches!(&result, Err(CoreError::Cancelled));
        if user_cancelled {
            result = Err(CoreError::Cancelled);
            if using_wfd && self.live_wfd_conn().is_some_and(|live| Arc::ptr_eq(&live, conn)) {
                self.wfd_detach();
                if let Some(cb) = self.callbacks() {
                    cb.on_wifi_direct_stop("cancelled".into());
                }
            }
        } else if result.is_err() && using_wfd {
            // Only detach/fail WFD if this exact tunnel instance is still the active
            // one; never send a stale Abort that could kill a freshly restarted AP.
            if self.live_wfd_conn().is_some_and(|live| Arc::ptr_eq(&live, conn)) {
                self.wfd_detach();
                self.set_wifi_direct_failed("Wi-Fi Direct transfer interrupted");
            } else if !self.wifi_direct_starting() && !self.wifi_direct_active() {
                self.fail_wifi_direct_local("Wi-Fi Direct transfer interrupted");
            }
            if total > self.bt_limit_bytes() && !self.allow_mobile_data() {
                if let Err(err) = &result {
                    log_info!(
                        "transfer",
                        "not retrying {transfer_id} over iroh: zero-traffic valve ({err})"
                    );
                }
                result = Err(CoreError::Transfer(format!(
                    "{ZERO_TRAFFIC_TIMEOUT}: Wi-Fi Direct dropped mid-transfer; relay needs explicit confirmation"
                )));
            } else if let Ok(fallback) = self.active_conn() {
                log_debug!("transfer", "retrying {} over iroh", transfer_id);
                self.set_transfer_meta(
                    &transfer_id,
                    Some(channel_display_name(fallback.channel()).to_string()),
                    None,
                );
                result = tokio::select! {
                    res = self.push_file_inner(&fallback, src, root, rel, total, &transfer_id, &control) => res,
                    _ = control.wait_cancelled() => Err(CoreError::Cancelled),
                };
                if control.is_cancelled() {
                    result = Err(CoreError::Cancelled);
                }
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
        control: &TransferControl,
    ) -> Result<()> {
        control.checkpoint().await?;
        let whole_hash = crate::files::hash_file(src).await?;
        control.checkpoint().await?;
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

        let mut sender = ChunkSender::open(src).await?;
        let progress = |n: u64| {
            self.record_nearby_activity();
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
            .send(&mut stream.send, start_offset, total, control, progress)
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
    /// Respects the 3 MiB strict zero-traffic valve unless mobile data is allowed.
    pub async fn fetch_file(
        self: &Arc<Self>,
        root: &str,
        rel: &str,
        dest_rel: &str,
    ) -> Result<String> {
        self.fetch_file_via(root, rel, dest_rel, false).await
    }

    /// Pulls a remote file over iroh regardless of the zero-traffic policy.
    pub async fn fetch_file_over_relay(
        self: &Arc<Self>,
        root: &str,
        rel: &str,
        dest_rel: &str,
    ) -> Result<String> {
        self.fetch_file_via(root, rel, dest_rel, true).await
    }

    async fn probe_remote_file_size(&self, root: &str, rel: &str) -> Option<u64> {
        let trimmed = rel.trim_matches('/');
        let (parent, name) = match trimmed.rsplit_once('/') {
            Some((dir, file)) => (dir, file),
            None => ("", trimmed),
        };
        if name.is_empty() {
            return None;
        }
        let entries = self.list_remote_dir(root, parent).await.ok()?;
        entries
            .into_iter()
            .find(|entry| !entry.is_dir && entry.name == name)
            .map(|entry| entry.size)
    }

    async fn fetch_file_via(
        self: &Arc<Self>,
        root: &str,
        rel: &str,
        dest_rel: &str,
        allow_relay: bool,
    ) -> Result<String> {
        // Clear stale non-hardware Wi-Fi prompt before probing WFD again so
        // enabling Wi-Fi mid-session takes effect without restarting the app.
        if !allow_relay
            && self
                .wifi_direct_error()
                .as_deref()
                .is_some_and(|err| err.contains("请先打开手机 Wi-Fi"))
        {
            self.clear_wifi_direct_error();
        }
        let probed_size = if !allow_relay
            && self.live_wfd_conn().is_none()
            && self.lock_nearby().iroh_channel() != ChannelKind::Lan
        {
            self.probe_remote_file_size(root, rel).await
        } else {
            None
        };
        let conn = if allow_relay {
            self.active_conn()?
        } else {
            self.data_conn_for(probed_size.unwrap_or(0)).await?
        };
        let using_wfd = self.live_wfd_conn().is_some_and(|live| Arc::ptr_eq(&live, &conn));
        let (result, known_total) = self
            .fetch_file_inner(&conn, root, rel, dest_rel, allow_relay)
            .await;
        if matches!(&result, Err(CoreError::Cancelled)) {
            if using_wfd && self.live_wfd_conn().is_some_and(|live| Arc::ptr_eq(&live, &conn)) {
                self.wfd_detach();
                if let Some(cb) = self.callbacks() {
                    cb.on_wifi_direct_stop("cancelled".into());
                }
            }
            return result;
        }
        if result.is_err() && using_wfd {
            if self.live_wfd_conn().is_some_and(|live| Arc::ptr_eq(&live, &conn)) {
                self.wfd_detach();
                self.set_wifi_direct_failed("Wi-Fi Direct download interrupted");
            } else if !self.wifi_direct_starting() && !self.wifi_direct_active() {
                self.fail_wifi_direct_local("Wi-Fi Direct download interrupted");
            }
            let total = known_total.or(probed_size).unwrap_or(0);
            if !allow_relay && total > self.bt_limit_bytes() && !self.allow_mobile_data() {
                if let Err(err) = &result {
                    log_info!(
                        "transfer",
                        "not retrying download {rel} over iroh: zero-traffic valve ({err})"
                    );
                }
                return Err(CoreError::Transfer(format!(
                    "{ZERO_TRAFFIC_TIMEOUT}: Wi-Fi Direct dropped mid-download; relay needs explicit confirmation"
                )));
            }
            if let Ok(fallback) = self.active_conn() {
                log_debug!("transfer", "retrying download over iroh");
                let (retry_res, _) = self
                    .fetch_file_inner(&fallback, root, rel, dest_rel, allow_relay)
                    .await;
                return retry_res;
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
        allow_relay: bool,
    ) -> (Result<String>, Option<u64>) {
        let mut stream = match conn.open_bi().await {
            Ok(s) => s,
            Err(err) => return (Err(err), None),
        };
        if let Err(err) = write_stream_type(&mut stream.send, StreamType::Data).await {
            return (Err(err), None);
        }
        let req = PullFileRequestMsg {
            root: root.to_string(),
            rel: rel.to_string(),
            dest_rel: dest_rel.to_string(),
        };
        if let Err(err) = write_json_frame(&mut stream.send, MsgKind::PullFileRequest, &req).await {
            return (Err(err), None);
        }

        let (kind, payload) = match timeout(REQUEST_TIMEOUT, read_frame(&mut stream.recv)).await {
            Ok(Ok(frame)) => frame,
            Ok(Err(err)) => return (Err(err), None),
            Err(err) => return (Err(err.into()), None),
        };
        if kind != MsgKind::FileAck {
            return (Err(CoreError::protocol("expected pull reply")), None);
        }
        let reply: Reply<FileStartMsg> = match serde_json::from_slice(&payload) {
            Ok(reply) => reply,
            Err(err) => return (Err(err.into()), None),
        };
        let start = match reply.into_result().map_err(CoreError::Transfer) {
            Ok(start) => start,
            Err(err) => return (Err(err), None),
        };

        let total = start.total_size;
        if !allow_relay
            && total > self.bt_limit_bytes()
            && !self.allow_mobile_data()
            && conn.channel() != ChannelKind::Lan
            && conn.channel() != ChannelKind::Bluetooth
            && self.live_wfd_conn().is_none()
        {
            let _ = stream.send.shutdown().await;
            let detail = self
                .wifi_direct_error()
                .unwrap_or_else(|| "跨网直连未就绪，已暂停下载以避免消耗移动数据".to_string());
            let code = if is_wfd_unsupported_detail(&detail) {
                ZERO_TRAFFIC_UNSUPPORTED
            } else {
                ZERO_TRAFFIC_TIMEOUT
            };
            log_info!(
                "nearby",
                "zero-traffic valve blocked a {total}B download ({code}: {detail})"
            );
            return (
                Err(CoreError::Transfer(format!("{code}: {detail}"))),
                Some(total),
            );
        }

        let dest_path = match self.output.prepare(dest_rel) {
            Ok(p) => p,
            Err(err) => return (Err(err), Some(total)),
        };
        let name = file_label(dest_rel);
        let transfer_id = start.transfer_id.clone();
        self.set_transfer_meta(
            &transfer_id,
            Some(channel_display_name(conn.channel()).to_string()),
            Some(dest_path.display().to_string()),
        );
        self.emit_progress(
            &transfer_id,
            TransferDirection::Receive,
            &name,
            total,
            0,
            TransferState::Active,
            None,
        );
        let control = self.register_control(&transfer_id);

        let resume = align_offset(OutputDir::resume_offset(&dest_path), CHUNK_SIZE as u64);
        let resume_msg = FileResumeMsg {
            start_offset: resume,
        };
        if let Err(err) = write_json_frame(&mut stream.send, MsgKind::FileResume, &resume_msg).await {
            let final_err = if control.is_cancelled() {
                CoreError::Cancelled
            } else {
                err
            };
            self.finish_transfer(
                &transfer_id,
                &name,
                TransferDirection::Receive,
                total,
                false,
                Some(final_err.to_string()),
            );
            return (Err(final_err), Some(total));
        }

        let mut receiver = match ChunkReceiver::open(dest_path, total, resume).await {
            Ok(r) => r,
            Err(err) => {
                let final_err = if control.is_cancelled() {
                    CoreError::Cancelled
                } else {
                    err
                };
                self.finish_transfer(
                    &transfer_id,
                    &name,
                    TransferDirection::Receive,
                    total,
                    false,
                    Some(final_err.to_string()),
                );
                return (Err(final_err), Some(total));
            }
        };
        let part_path = receiver.part_path().to_path_buf();
        let mut result = tokio::select! {
            res = async {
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
            } => res,
            _ = control.wait_cancelled() => Err(CoreError::Cancelled),
        };
        if control.is_cancelled() {
            result = Err(CoreError::Cancelled);
        }
        if result.is_err() {
            let _ = tokio::fs::remove_file(&part_path).await;
        }

        self.finish_transfer(
            &transfer_id,
            &name,
            TransferDirection::Receive,
            total,
            result.is_ok(),
            result.as_ref().err().map(|e| e.to_string()),
        );
        (result.map(|_| transfer_id), Some(total))
    }

    /// Pause / resume / cancel a transfer locally and tell the peer.
    pub async fn control_transfer(&self, transfer_id: &str, action: TransferAction) -> Result<()> {
        self.apply_transfer_action(transfer_id, action.clone());
        if let Some(conn) = self.live_wfd_conn().or_else(|| self.active_conn().ok()) {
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
        self.data_conn_for(0).await
    }

    /// Same routing point, but aware of the payload size.
    ///
    /// Phase 1 "strict zero traffic": a payload above
    /// [`ZERO_TRAFFIC_MIN_BYTES`] must not silently leave the device over a
    /// metered link. A LAN path or a Wi-Fi Direct tunnel is used as-is;
    /// otherwise the send waits up to [`ZERO_TRAFFIC_WAIT`] for Wi-Fi Direct and
    /// then fails with a `WFD_*` code unless the user allowed mobile data.
    async fn data_conn_for(&self, total: u64) -> Result<Arc<dyn ConnectionHandle>> {
        if let Some(conn) = self.live_wfd_conn() {
            if conn.is_online() {
                self.record_nearby_activity();
                log_debug!("nearby", "bulk data reused warm Wi-Fi Direct tunnel");
                return Ok(conn);
            }
            self.wfd_detach();
        }
        if self.lock_nearby().iroh_channel() == ChannelKind::Lan {
            // A real LAN is already zero-cost; never spin up the radio for it.
            return self.active_conn();
        }
        let bt_limit = self.bt_limit_bytes();
        if total == 0 {
            if let Ok(conn) = self.active_conn() {
                return Ok(conn);
            }
            if let Some(bt_conn) = self.live_bt_conn() {
                return Ok(bt_conn);
            }
        }
        if bt_limit > 0 && total > 0 && total <= bt_limit {
            if let Some(bt_conn) = self.live_bt_conn() {
                log_debug!("nearby", "small payload ({total}B <= {bt_limit}B) routed over Bluetooth");
                return Ok(bt_conn);
            }
        }
        let big = total > bt_limit;
        let budget = if big {
            ZERO_TRAFFIC_WAIT
        } else {
            SMALL_PAYLOAD_WAIT
        };
        let guard_zero_traffic = big && !self.allow_mobile_data();
        if guard_zero_traffic {
            self.wfd_wait_cancelled.store(false, Ordering::SeqCst);
        }
        self.prepare_high_speed_channel();
        let waiting_ui = guard_zero_traffic && self.nearby_wifi_direct_pending();
        if waiting_ui {
            self.notify_wfd_waiting(true);
        }
        let deadline = tokio::time::Instant::now() + budget;
        loop {
            if guard_zero_traffic && self.wfd_wait_cancelled.load(Ordering::SeqCst) {
                if waiting_ui {
                    self.notify_wfd_waiting(false);
                }
                return Err(CoreError::Cancelled);
            }
            if let Some(conn) = self.live_wfd_conn() {
                if waiting_ui {
                    self.notify_wfd_waiting(false);
                }
                log_debug!("nearby", "bulk data routed over Wi-Fi Direct");
                return Ok(conn);
            }
            if !self.nearby_wifi_direct_pending() {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(100)) => {}
                _ = self.wfd_wait_notify.notified() => {}
            }
        }
        if waiting_ui {
            self.notify_wfd_waiting(false);
        }
        if guard_zero_traffic && self.wfd_wait_cancelled.load(Ordering::SeqCst) {
            return Err(CoreError::Cancelled);
        }
        if guard_zero_traffic {
            let detail = self
                .wifi_direct_error()
                .unwrap_or_else(|| crate::transport::router::WIFI_DIRECT_TIMEOUT_REASON.to_string());
            let code = if is_wfd_unsupported_detail(&detail) {
                ZERO_TRAFFIC_UNSUPPORTED
            } else {
                ZERO_TRAFFIC_TIMEOUT
            };
            log_info!(
                "nearby",
                "zero-traffic valve blocked a {total}B send ({code}: {detail})"
            );
            return Err(CoreError::Transfer(format!("{code}: {detail}")));
        }
        log_debug!(
            "nearby",
            "Wi-Fi Direct not ready within {}s; bulk data uses iroh",
            budget.as_secs()
        );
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

    fn peer_node_id(&self) -> Option<NodeId> {
        let state = self.lock_state();
        state.peer.as_ref()?.node_id.parse().ok()
    }

    fn live_wfd_conn(&self) -> Option<Arc<dyn ConnectionHandle>> {
        self.wfd_conn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|conn| conn.is_online())
            .map(|conn| conn.clone() as Arc<dyn ConnectionHandle>)
    }

    fn live_bt_tunnel(&self) -> Option<Arc<WfdConnection>> {
        self.bt_tunnel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|conn| conn.is_online())
            .cloned()
    }

    fn live_bt_conn(&self) -> Option<Arc<dyn ConnectionHandle>> {
        self.live_bt_tunnel()
            .map(|conn| conn as Arc<dyn ConnectionHandle>)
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
        let (ble_online, wifi_direct, router_iroh) = {
            let nearby = self.lock_nearby();
            (
                nearby.ble_connected(),
                nearby.wifi_direct_active(),
                nearby.iroh_channel(),
            )
        };
        let iroh_channel = if iroh_online {
            Some(router_iroh)
                .filter(|c| *c != ChannelKind::Standby)
                .or_else(|| {
                    state
                        .session
                        .as_ref()
                        .map(|s| s.conn.channel())
                        .filter(|c| *c != ChannelKind::Standby)
                })
        } else {
            None
        };
        let channel = if iroh_channel == Some(ChannelKind::Lan) {
            ChannelKind::Lan
        } else if wifi_direct {
            ChannelKind::WifiDirect
        } else if ble_online {
            ChannelKind::Bluetooth
        } else if let Some(iroh) = iroh_channel {
            iroh
        } else {
            ChannelKind::Standby
        };
        let online = channel.is_online();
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
        {
            let mut emitted = self
                .last_emitted_peer
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if emitted.as_ref() == Some(&snapshot) {
                return;
            }
            *emitted = Some(snapshot.clone());
        }
        if let Some(cb) = self.callbacks() {
            cb.on_peer_state(snapshot);
        }
    }

    fn install_session(
        self: &Arc<Self>,
        conn: Arc<dyn ConnectionHandle>,
        peer: PeerSnapshot,
        mut target: ReconnectTarget,
    ) {
        let initial_channel = conn.channel();
        let remote = conn.remote_id();
        let live_addrs = conn.remote_addresses();
        if !live_addrs.is_empty() {
            let mut merged = live_addrs;
            for addr in target.addrs {
                if !merged.contains(&addr) {
                    merged.push(addr);
                }
            }
            target.addrs = merged;
        }
        self.trust
            .set_reachability(&remote, target.addrs.clone(), target.relay.clone());
        let old = {
            let mut state = self.lock_state();
            let old = state.session.replace(Session { conn: conn.clone() });
            state.peer = Some(peer);
            state.channel = initial_channel;
            state.reconnect = Some(target);
            old
        };
        if let Some(old) = old {
            old.conn.close("replaced by a new session");
        }
        self.touch_iroh_liveness();
        self.on_iroh_channel(initial_channel);
        if initial_channel == ChannelKind::Relay {
            self.log_iroh_conn_diagnostics("iroh connected on Relay", &conn);
        }
        self.start_receiver(conn.clone(), true);
        self.spawn_path_watcher(conn);
        self.notify_peer_state();
    }

    fn touch_iroh_liveness(&self) {
        self.last_iroh_rx_ms.store(now_ms(), Ordering::Relaxed);
    }

    fn notify_wfd_waiting(&self, waiting: bool) {
        if let Some(cb) = self.callbacks() {
            cb.on_wfd_waiting(waiting);
        }
    }

    /// Cancels an in-flight Wi-Fi Direct zero-traffic setup wait immediately.
    pub fn cancel_wfd_wait(&self) {
        self.wfd_wait_cancelled.store(true, Ordering::SeqCst);
        self.wfd_wait_notify.notify_waiters();
        self.notify_wfd_waiting(false);
        self.set_wifi_direct_failed("已取消局部直连");
        if let Some(cb) = self.callbacks() {
            cb.on_wifi_direct_stop("cancelled".into());
        }
    }

    /// Immediately drops the active iroh session when OS reports total network loss.
    pub async fn disconnect_iroh(&self) {
        let old = {
            let mut state = self.lock_state();
            state.channel = ChannelKind::Standby;
            state.session.take()
        };
        if let Some(session) = old {
            session.conn.close("network lost");
        }
        self.on_iroh_channel(ChannelKind::Standby);
        self.notify_peer_state();
        self.transport.network_change().await;
    }

    fn spawn_path_watcher(self: &Arc<Self>, conn: Arc<dyn ConnectionHandle>) {
        let weak = Arc::downgrade(self);
        self.runtime.spawn(async move {
            while let Some(next_channel) = conn.watch_channel_change().await {
                let Some(core) = weak.upgrade() else { break };
                if core.is_shutdown() {
                    break;
                }
                let is_current = core
                    .lock_state()
                    .session
                    .as_ref()
                    .map(|s| Arc::ptr_eq(&s.conn, &conn))
                    .unwrap_or(false);
                if !is_current {
                    break;
                }
                core.log_iroh_conn_diagnostics(
                    &format!("iroh path changed -> {}", next_channel.label()),
                    &conn,
                );
                if matches!(next_channel, ChannelKind::Lan | ChannelKind::RemoteP2p) {
                    core.persist_upgraded_addrs(&conn);
                }
                core.on_iroh_channel(next_channel);
                core.notify_peer_state();
            }
        });
    }

    /// Persists live observed direct IP addresses after an iroh path upgrade
    /// so subsequent cold starts dial the verified endpoint first.
    fn persist_upgraded_addrs(&self, conn: &Arc<dyn ConnectionHandle>) {
        let mut live = conn.remote_addresses();
        live.sort();
        live.dedup();
        if live.is_empty() {
            return;
        }
        let remote = conn.remote_id();
        let relay = {
            let mut state = self.lock_state();
            if let Some(target) = state.reconnect.as_mut() {
                if target.node_id == Some(remote) {
                    target.addrs = live.clone();
                }
                target.relay.clone()
            } else {
                None
            }
        };
        self.trust.set_reachability(&remote, live, relay);
    }

    fn log_iroh_conn_diagnostics(&self, context: &str, conn: &Arc<dyn ConnectionHandle>) {
        let paths = conn.describe_paths();
        let transport = self.transport.clone();
        let peer_id = conn.remote_id();
        let context = context.to_string();
        self.runtime.spawn(async move {
            let endpoint_info = transport.describe_remote(peer_id).await;
            log_info!(
                "iroh",
                "{context}: {endpoint_info}; paths=[{paths}]"
            );
        });
    }

    fn log_active_iroh_diagnostics(&self, context: &str) {
        if let Ok(conn) = self.active_conn() {
            self.log_iroh_conn_diagnostics(context, &conn);
        }
    }

    /// Refreshes local LAN interfaces/addresses and triggers a fresh dial probe
    /// when `iroh` is not yet on `ChannelKind::Lan`.
    pub async fn notify_network_change(self: &Arc<Self>) {
        self.transport.network_change().await;
        let addrs = self.transport.direct_addresses();
        log_info!(
            "iroh",
            "network changed; refreshed local addrs: [{}]",
            addrs.join(", ")
        );
        if self.is_shutdown() || self.channel() == ChannelKind::Lan {
            return;
        }
        if self.active_conn().is_err() {
            self.trigger_iroh_reconnect();
            if let Err(err) = self.reconnect().await {
                log_debug!("iroh", "network-change probe dial failed: {err}");
            }
        } else {
            self.refresh_channel();
        }
    }

    fn start_receiver(self: &Arc<Self>, conn: Arc<dyn ConnectionHandle>, is_iroh: bool) {
        let weak = Arc::downgrade(self);
        let runtime = self.runtime.clone();
        self.runtime.spawn(async move {
            loop {
                match conn.accept_bi().await {
                    Ok(stream) => {
                        let Some(core) = weak.upgrade() else { break };
                        if is_iroh {
                            core.touch_iroh_liveness();
                        }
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
            if is_iroh {
                if let Some(core) = weak.upgrade() {
                    core.mark_disconnected(&conn);
                }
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
        if is_current {
            self.on_iroh_channel(ChannelKind::Standby);
        }
        self.notify_peer_state();
        if is_current && !self.is_shutdown() {
            let transport = self.transport.clone();
            self.runtime.spawn(async move {
                transport.network_change().await;
            });
            self.trigger_iroh_reconnect();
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
            node_id: Some(remote),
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
            node_id: Some(remote),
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
                if !msg.msg_id.is_empty() && !self.msg_deduper.admit(&msg.msg_id) {
                    log_debug!(
                        "clipboard",
                        "duplicate clipboard text dropped ({})",
                        msg.msg_id
                    );
                    return Ok(());
                }
                if let Some(cb) = self.callbacks() {
                    cb.on_clipboard_text(msg.text);
                }
            }
            MsgKind::Notification => {
                let msg: NotificationMsg = serde_json::from_slice(&payload)?;
                if !msg.msg_id.is_empty() && !self.msg_deduper.admit(&msg.msg_id) {
                    log_debug!(
                        "notifications",
                        "duplicate notification dropped ({})",
                        msg.msg_id
                    );
                    return Ok(());
                }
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
            MsgKind::WifiDirectSignal => {
                let signal: WfdSignal = serde_json::from_slice(&payload)?;
                self.handle_wfd_signal(signal);
            }
            MsgKind::BtWake => {
                log_info!("nearby", "received BtWake over iroh control channel");
                if let Some(cb) = self.callbacks() {
                    cb.on_bt_wake();
                }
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
        self.set_transfer_meta(
            &transfer_id,
            Some(self.current_transfer_channel_label()),
            None,
        );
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
        self.set_transfer_meta(&transfer_id, None, Some(dest.display().to_string()));
        let mut receiver = ChunkReceiver::open(dest, total, resume).await?;
        let part_path = receiver.part_path().to_path_buf();
        let progress = |n: u64| {
            self.record_nearby_activity();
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
        let mut outcome = tokio::select! {
            res = async {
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
            } => res,
            _ = control.wait_cancelled() => Err(CoreError::Cancelled),
        };
        if control.is_cancelled() {
            outcome = Err(CoreError::Cancelled);
        }

        if outcome.is_err() {
            let _ = tokio::fs::remove_file(&part_path).await;
        }
        match &outcome {
            Ok(path) => {
                self.set_transfer_meta(&transfer_id, None, Some(path.display().to_string()));
                log_info!("files", "saved incoming file to {}", path.display());
            }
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
        self.set_transfer_meta(
            &transfer_id,
            Some(self.current_transfer_channel_label()),
            None,
        );
        self.emit_progress(
            &transfer_id,
            TransferDirection::Send,
            &name,
            total,
            0,
            TransferState::Active,
            None,
        );
        let control = self.register_control(&transfer_id);

        let (kind, payload) = match tokio::select! {
            res = read_frame(&mut stream.recv) => res,
            _ = control.wait_cancelled() => return Err(CoreError::Cancelled),
        } {
            Ok(frame) => frame,
            Err(err) => {
                let final_err = if control.is_cancelled() {
                    CoreError::Cancelled
                } else {
                    err
                };
                self.finish_transfer(
                    &transfer_id,
                    &name,
                    TransferDirection::Send,
                    total,
                    false,
                    Some(final_err.to_string()),
                );
                return Err(final_err);
            }
        };
        if kind != MsgKind::FileResume {
            let err = CoreError::protocol("expected file resume");
            self.finish_transfer(
                &transfer_id,
                &name,
                TransferDirection::Send,
                total,
                false,
                Some(err.to_string()),
            );
            return Err(err);
        }
        let resume: FileResumeMsg = serde_json::from_slice(&payload)?;
        let start_offset = align_offset(resume.start_offset.min(total), CHUNK_SIZE as u64);

        let whole_hash = tokio::select! {
            res = crate::files::hash_file(&src) => res?,
            _ = control.wait_cancelled() => {
                self.finish_transfer(
                    &transfer_id,
                    &name,
                    TransferDirection::Send,
                    total,
                    false,
                    Some(CoreError::Cancelled.to_string()),
                );
                return Err(CoreError::Cancelled);
            }
        };
        let mut sender = ChunkSender::open(&src).await?;
        let progress = |n: u64| {
            self.record_nearby_activity();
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
        let mut outcome = tokio::select! {
            res = async {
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
            } => res,
            _ = control.wait_cancelled() => Err(CoreError::Cancelled),
        };
        if control.is_cancelled() {
            outcome = Err(CoreError::Cancelled);
        }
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

    fn set_transfer_meta(&self, transfer_id: &str, channel: Option<String>, saved_path: Option<String>) {
        let mut guard = self.lock_state();
        let entry = guard
            .transfer_meta
            .entry(transfer_id.to_string())
            .or_insert((None, None));
        if channel.is_some() {
            entry.0 = channel;
        }
        if saved_path.is_some() {
            entry.1 = saved_path;
        }
    }

    fn current_transfer_channel_label(&self) -> String {
        if self.wifi_direct_active() {
            return "Wi-Fi 直连".to_string();
        }
        let kind = self.lock_state().channel;
        channel_display_name(kind).to_string()
    }

    fn emit_progress(
        &self,
        transfer_id: &str,
        direction: TransferDirection,
        name: &str,
        total: u64,
        transferred: u64,
        mut state: TransferState,
        error: Option<String>,
    ) {
        let (control, channel, saved_path) = {
            let guard = self.lock_state();
            let (ch, path) = guard
                .transfer_meta
                .get(transfer_id)
                .cloned()
                .unwrap_or((None, None));
            (guard.controls.get(transfer_id).cloned(), ch, path)
        };
        if let Some(control) = control {
            if control.is_cancelled() && matches!(state, TransferState::Active | TransferState::Paused) {
                return;
            }
            if control.is_paused() && state == TransferState::Active {
                state = TransferState::Paused;
            }
        }
        let update = TransferUpdate {
            transfer_id: transfer_id.to_string(),
            direction,
            name: name.to_string(),
            total,
            transferred: transferred.min(total),
            state,
            error,
            channel,
            saved_path,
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
        let prev_transferred = {
            let mut guard = self.lock_state();
            guard.controls.remove(transfer_id);
            guard
                .transfers
                .get(transfer_id)
                .map(|update| update.transferred)
                .unwrap_or(0)
        };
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
            if success { total } else { prev_transferred },
            state,
            error,
        );
        self.lock_state().transfer_meta.remove(transfer_id);
    }

    fn refresh_channel(&self) {
        let conn = self.active_conn().ok();
        let Some(conn) = conn else { return };
        self.on_iroh_channel(conn.channel());
        self.notify_peer_state();
    }

    /// Stops the endpoint and closes the session.
    pub async fn shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        self.iroh_reconnect_notify.notify_waiters();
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

/// Diagnostic helper: the nearby token this identity would advertise to `peer_id`
/// during the window containing `unix_secs`. Used by `--bt-probe` to check
/// whether the PC and phone derive the same rotating code.
pub fn nearby_token_for(secret_hex: &str, peer_id: &str, unix_secs: u64) -> Option<String> {
    let bytes = hex::decode(secret_hex.trim()).ok()?;
    let secret: [u8; 32] = bytes.try_into().ok()?;
    let local = iroh::SecretKey::from_bytes(&secret).public();
    let peer = peer_id.trim().parse::<NodeId>().ok()?;
    let shared = crate::transport::ble_link::derive_key(&secret, &local, &peer).ok()?;
    Some(hex::encode(crate::nearby_token::token_for(
        shared,
        crate::nearby_token::window_start(unix_secs),
    )))
}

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

fn is_wfd_unsupported_detail(detail: &str) -> bool {
    let lower = detail.to_ascii_lowercase();
    lower.contains("unsupported")
        || detail.contains("Wi-Fi 开关")
        || detail.contains("权限")
        || detail.contains("定位服务")
        || detail.contains("不可用")
}

async fn heartbeat_ping(conn: &Arc<dyn ConnectionHandle>) -> Result<()> {
    let mut stream = conn.open_bi().await?;
    write_stream_type(&mut stream.send, StreamType::Control).await?;
    let hb = HeartbeatMsg { sent_ms: now_ms() };
    write_json_frame(&mut stream.send, MsgKind::Heartbeat, &hb).await?;
    stream.send.shutdown().await?;
    let (kind, _reply): (MsgKind, HeartbeatMsg) = read_json_frame(&mut stream.recv).await?;
    if kind != MsgKind::Heartbeat {
        return Err(CoreError::protocol("expected heartbeat reply"));
    }
    Ok(())
}

fn start_heartbeat(core: Weak<AirLoomCore>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(HEARTBEAT_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        interval.tick().await;
        let mut missed: u32 = 0;
        loop {
            interval.tick().await;
            let Some(strong) = core.upgrade() else { break };
            if strong.is_shutdown() {
                break;
            }
            let Ok(conn) = strong.active_conn() else {
                missed = 0;
                continue;
            };
            match timeout(Duration::from_millis(2000), heartbeat_ping(&conn)).await {
                Ok(Ok(())) => {
                    missed = 0;
                    strong.touch_iroh_liveness();
                    strong.refresh_channel();
                }
                Ok(Err(_)) | Err(_) => {
                    missed = missed.saturating_add(1);
                    let silent_ms = now_ms().saturating_sub(
                        strong.last_iroh_rx_ms.load(std::sync::atomic::Ordering::Relaxed),
                    );
                    if missed >= 2 && silent_ms >= HEARTBEAT_TIMEOUT.as_millis() as u64 {
                        log_warn!(
                            "iroh",
                            "iroh heartbeat lost ({missed} misses, {silent_ms}ms silent); closing session"
                        );
                        conn.close("heartbeat timeout");
                        strong.mark_disconnected(&conn);
                        missed = 0;
                    } else {
                        strong.refresh_channel();
                    }
                }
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
            strong.refresh_channel();
        }
    });
}

fn start_iroh_auto_reconnect(core: Weak<AirLoomCore>) {
    tokio::spawn(async move {
        let mut backoff_idx: usize = 0;
        loop {
            let Some(strong) = core.upgrade() else { break };
            if strong.is_shutdown() {
                break;
            }
            let has_peer = !strong.trust.peers().is_empty();
            let iroh_up = strong.active_conn().is_ok();
            if !has_peer || iroh_up {
                backoff_idx = 0;
                let notify = strong.iroh_reconnect_notify.clone();
                drop(strong);
                tokio::select! {
                    _ = notify.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                }
                continue;
            }
            if !strong.iroh_backoff_reset.swap(false, Ordering::SeqCst) {
                let wait_secs =
                    RECONNECT_BACKOFF_SECS[backoff_idx.min(RECONNECT_BACKOFF_SECS.len() - 1)];
                let notify = strong.iroh_reconnect_notify.clone();
                drop(strong);
                tokio::select! {
                    _ = notify.notified() => {
                        let Some(s) = core.upgrade() else { break };
                        if s.iroh_backoff_reset.swap(false, Ordering::SeqCst) {
                            backoff_idx = 0;
                        }
                    }
                    _ = tokio::time::sleep(Duration::from_secs(wait_secs)) => {}
                }
            } else {
                backoff_idx = 0;
            }
            let Some(strong) = core.upgrade() else { break };
            if strong.is_shutdown() || strong.active_conn().is_ok() {
                continue;
            }
            // Never abort an in-flight dial on `notify_waiters()`: allow the
            // QUIC handshake (serialized via `iroh_dial_lock`) to complete cleanly.
            match strong.reconnect().await {
                Ok(true) => backoff_idx = 0,
                _ => {
                    backoff_idx = (backoff_idx + 1).min(RECONNECT_BACKOFF_SECS.len() - 1);
                    strong.transport.network_change().await;
                }
            }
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

/// Tunnel key for the BLE-less Wi-Fi Direct path.
///
/// The one-time token is 128 random bits generated by the host and delivered
/// only through an authenticated channel, so it is a valid shared secret for
/// phase 1. Phase 2 replaces this with an iroh-mediated ECDH handshake.
fn wfd_master_key(token: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"airloom-wfd-token-v1");
    hasher.update(token.as_bytes());
    hasher.finalize().into()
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

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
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
        assert!(CHUNK_SIZE >= 256 * 1024);
        assert_eq!(
            base64::engine::general_purpose::STANDARD.encode(b"hi"),
            "aGk="
        );
    }

    #[derive(Default)]
    struct CaptureCallbacks {
        texts: Mutex<Vec<String>>,
        bytes: Mutex<Vec<Vec<u8>>>,
        states: Mutex<Vec<bool>>,
        images: Mutex<Vec<(String, Vec<u8>, Option<String>)>>,
        wfd_prepares: std::sync::atomic::AtomicUsize,
        wfd_peer_aborts: Mutex<Vec<String>>,
    }

    impl CoreCallbacks for CaptureCallbacks {
        fn on_peer_state(&self, _peer: Option<PeerSnapshot>) {}
        fn on_clipboard_text(&self, text: String) {
            self.texts.lock().unwrap().push(text);
        }
        fn on_notification(&self, _notification: NotificationMsg) {}
        fn on_image(
            &self,
            _target: ImageTarget,
            format: String,
            bytes: Vec<u8>,
            saved_path: Option<String>,
        ) {
            self.images
                .lock()
                .unwrap()
                .push((format, bytes, saved_path));
        }
        fn on_transfer(&self, _update: TransferUpdate) {}
        fn on_nearby_chunk(&self, _data: Vec<u8>) {}
        fn on_bluetooth_bytes(&self, data: Vec<u8>) {
            self.bytes.lock().unwrap().push(data);
        }
        fn on_bluetooth_state(&self, connected: bool) {
            self.states.lock().unwrap().push(connected);
        }
        fn on_wfd_chunk(&self, _data: Vec<u8>) {}
        fn on_wifi_direct_prepare(&self) {
            self.wfd_prepares.fetch_add(1, Ordering::SeqCst);
        }
        fn on_wifi_direct_offer(&self, _offer: WifiDirectOffer) {}
        fn on_wifi_direct_peer_abort(&self, reason: String) {
            self.wfd_peer_aborts.lock().unwrap().push(reason);
        }
    }

    #[tokio::test]
    async fn nearby_token_requires_pairing_and_rotates() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let a = AirLoomCore::start(core_config(dir_a.path(), "Desktop"))
            .await
            .unwrap();
        let b = AirLoomCore::start(core_config(dir_b.path(), "Phone"))
            .await
            .unwrap();
        assert_eq!(a.nearby_token(), "");
        assert!(!a.nearby_token_matches("0123456789abcdef0123"));

        a.trust.add(&b.local_id(), "Phone").unwrap();
        b.trust.add(&a.local_id(), "Desktop").unwrap();
        let token = a.nearby_token();
        assert_eq!(token.len(), crate::nearby_token::NEARBY_TOKEN_BYTES * 2);
        assert_eq!(token, b.nearby_token());
        assert!(token
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert!(a.nearby_token_matches(&token));
        assert!(a.nearby_token_matches(&token.to_ascii_uppercase()));
        assert!(!a.nearby_token_matches("garbage"));
        assert!(!a.nearby_token_matches("00"));

        let now = now_unix();
        assert!(a.nearby_token_matches(&a.nearby_token_at(now - 900)));
        assert!(a.nearby_token_matches(&a.nearby_token_at(now + 900)));
        assert!(!a.nearby_token_matches(&a.nearby_token_at(now + 1800)));
        assert!(!a.nearby_token_matches(&a.nearby_token_at(now + 2700)));
        a.shutdown().await;
        b.shutdown().await;
    }

    #[tokio::test]
    async fn bt_handshake_text_and_image_delivery() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let host = AirLoomCore::start(core_config(dir_a.path(), "Desktop"))
            .await
            .unwrap();
        let client = AirLoomCore::start(core_config(dir_b.path(), "Phone"))
            .await
            .unwrap();
        let host_cb = Arc::new(CaptureCallbacks::default());
        host.set_callbacks(host_cb.clone());
        let client_cb = Arc::new(CaptureCallbacks::default());
        client.set_callbacks(client_cb.clone());

        // An unpaired peer must never start the handshake.
        assert!(client
            .bt_attach(16384, Some(host.local_id().to_string()))
            .is_err());
        host.trust.add(&client.local_id(), "Phone").unwrap();
        client.trust.add(&host.local_id(), "Desktop").unwrap();

        // Client role: hello goes out immediately and the link is ready.
        let hello = client
            .bt_attach(16384, Some(host.local_id().to_string()))
            .unwrap();
        assert!(!hello.is_empty());
        assert!(client.bt_ready());
        assert!(client.bt_attached());
        assert_eq!(*client_cb.states.lock().unwrap(), vec![true]);

        // Host role: waits for the hello, then becomes ready.
        assert!(host.bt_attach(16384, None).unwrap().is_empty());
        assert!(!host.bt_ready());
        assert!(host.bt_attached());
        host.bt_feed(hello).unwrap();
        assert!(host.bt_ready());
        assert_eq!(*host_cb.states.lock().unwrap(), vec![true]);
        // Host emits the hello reply and then its device-name sync frame.
        let replies = {
            let bytes = host_cb.bytes.lock().unwrap();
            assert_eq!(bytes.len(), 2);
            bytes.clone()
        };
        client.bt_feed(replies[0].clone()).unwrap();
        client.bt_feed(replies[1].clone()).unwrap();
        assert!(client.bt_ready());

        // Clipboard text rides the framed stream both ways.
        assert!(client.send_clipboard_text("bluetooth text").await.unwrap());
        let wire = {
            let bytes = client_cb.bytes.lock().unwrap();
            assert_eq!(bytes.len(), 1);
            bytes[0].clone()
        };
        host.bt_feed(wire).unwrap();
        assert_eq!(
            *host_cb.texts.lock().unwrap(),
            vec!["bluetooth text".to_string()]
        );

        // A small clipboard image is base64-wrapped over the same link.
        client
            .send_clipboard_image(
                b"\x89PNG-small",
                "png",
                ImageTarget::Clipboard,
                Some("shot".into()),
            )
            .await
            .unwrap();
        let wire = {
            let bytes = client_cb.bytes.lock().unwrap();
            assert_eq!(bytes.len(), 2);
            bytes[1].clone()
        };
        host.bt_feed(wire).unwrap();
        for _ in 0..100 {
            if !host_cb.images.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let images = host_cb.images.lock().unwrap();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].0, "png");
        assert_eq!(images[0].1, b"\x89PNG-small");
        assert!(images[0].2.is_none());
        drop(images);

        host.bt_detach();
        assert!(!host.bt_ready());
        assert!(!host.bt_attached());
        assert_eq!(*host_cb.states.lock().unwrap(), vec![true, false]);
        host.shutdown().await;
        client.shutdown().await;
    }

    #[tokio::test]
    async fn bt_pair_bootstrap_end_to_end() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let pc = AirLoomCore::start(core_config(dir_a.path(), "Desktop"))
            .await
            .unwrap();
        let phone = AirLoomCore::start(core_config(dir_b.path(), "Phone"))
            .await
            .unwrap();

        // PC shows QR v2; the phone scans/decodes it and stores the code.
        let (scan, expires) = pc.pairing_scan_payload("AIRLOOM-PC").unwrap();
        assert_eq!(expires, scan.exp_ms);
        assert!(!scan.is_expired(now_ms()));
        let encoded = scan.encode().unwrap();
        assert!(encoded.starts_with("airloom://pair/v2/"));
        let decoded = PairingScan::decode(&encoded).unwrap();
        assert_eq!(decoded.code, scan.code);
        assert_eq!(decoded.name, "AIRLOOM-PC");
        // Same pending code is reused while it is live.
        let (again, _) = pc.pairing_scan_payload("AIRLOOM-PC").unwrap();
        assert_eq!(again.code, scan.code);

        // Phone BLE marker is recognised by the PC watcher.
        phone.set_pairing_code(&decoded.code).unwrap();
        assert!(phone.pairing_code_active());
        let marker = phone.pairing_marker_now().unwrap();
        assert_eq!(marker.len(), crate::pairing::PAIRING_MARKER_BYTES);
        assert!(pc.pairing_marker_matches(&marker));
        // Invalid code is rejected on the phone side.
        assert!(phone.set_pairing_code("12ab56").is_err());
        assert!(phone.set_pairing_code("12345").is_err());
        phone.clear_pairing_code();
        assert!(!phone.pairing_code_active());
        assert!(phone.pairing_marker_now().is_none());
        phone.set_pairing_code(&decoded.code).unwrap();

        // A wrong code in a bt_pair request is rejected and keeps the code.
        let wrong = if scan.code == "000000" {
            "111111"
        } else {
            "000000"
        };
        let wrong_request = BtPairFrame::Request {
            v: BT_PAIR_VERSION,
            code: wrong.to_string(),
            node_id: pc.local_id().to_string(),
            device_name: "Desktop".into(),
            relay_url: None,
            direct_addresses: vec![],
        }
        .to_bytes()
        .unwrap();
        assert!(phone.bt_pair_answer(&wrong_request).is_err());
        assert!(phone.pairing_code_active());

        // Non-pairing JSON / garbage is left for the encrypted path.
        assert!(phone
            .bt_pair_answer(br#"{"t":"text","text":"hi"}"#)
            .unwrap()
            .is_none());
        assert!(phone.bt_pair_answer(b"not json").unwrap().is_none());

        // Full bootstrap: request -> answer -> accept.
        let request = pc.bt_pair_request().unwrap();
        let reply = phone.bt_pair_answer(&request).unwrap().unwrap();
        assert!(!phone.pairing_code_active(), "phone code is consumed");
        let phone_id = pc.bt_pair_accept(&reply).unwrap();
        assert_eq!(phone_id, phone.local_id().to_string());
        assert!(pc
            .trusted_peers()
            .iter()
            .any(|p| p.node_id == phone_id && p.device_name == "Phone"));
        assert!(phone
            .trusted_peers()
            .iter()
            .any(|p| p.node_id == pc.local_id().to_string() && p.device_name == "Desktop"));

        // The PC code was consumed too: replaying either frame fails.
        assert!(pc.bt_pair_accept(&reply).is_err());
        assert!(phone.bt_pair_answer(&request).is_err());

        // Missing code behaviours.
        let dir_c = tempfile::tempdir().unwrap();
        let fresh_pc = AirLoomCore::start(core_config(dir_c.path(), "Fresh PC"))
            .await
            .unwrap();
        assert!(fresh_pc.bt_pair_request().is_err());
        assert!(!fresh_pc.pairing_marker_matches(&marker));

        let dir_d = tempfile::tempdir().unwrap();
        let fresh_phone = AirLoomCore::start(core_config(dir_d.path(), "Fresh Phone"))
            .await
            .unwrap();
        assert!(fresh_phone.bt_pair_answer(&request).is_err());

        pc.shutdown().await;
        phone.shutdown().await;
    }

    #[tokio::test]
    async fn bt_link_name_sync_after_bootstrap() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let pc = AirLoomCore::start(core_config(dir_a.path(), "Desktop"))
            .await
            .unwrap();
        let phone = AirLoomCore::start(core_config(dir_b.path(), "Phone"))
            .await
            .unwrap();
        let pc_cb = Arc::new(CaptureCallbacks::default());
        pc.set_callbacks(pc_cb.clone());
        let phone_cb = Arc::new(CaptureCallbacks::default());
        phone.set_callbacks(phone_cb.clone());
        pc.trust.add(&phone.local_id(), "Phone").unwrap();
        phone.trust.add(&pc.local_id(), "Desktop").unwrap();

        // Phone is the RFCOMM client, PC the host (existing roles).
        let hello = phone
            .bt_attach(16384, Some(pc.local_id().to_string()))
            .unwrap();
        pc.bt_attach(16384, None).unwrap();
        pc.bt_feed(hello).unwrap();
        assert!(pc.bt_ready());
        // Host sent hello reply + its name frame.
        let host_frames = {
            let bytes = pc_cb.bytes.lock().unwrap();
            assert_eq!(bytes.len(), 2);
            bytes.clone()
        };
        for frame in host_frames {
            phone.bt_feed(frame).unwrap();
        }
        phone_cb.bytes.lock().unwrap().clear();

        // Phone renames itself while attached: PC learns the new name.
        phone.set_device_name("Phone Renamed").unwrap();
        assert_eq!(phone.device_name(), "Phone Renamed");
        let frame = {
            let mut bytes = phone_cb.bytes.lock().unwrap();
            assert_eq!(bytes.len(), 1);
            bytes.remove(0)
        };
        pc.bt_feed(frame).unwrap();
        assert!(pc
            .trusted_peers()
            .iter()
            .any(|p| p.node_id == phone.local_id().to_string()
                && p.device_name == "Phone Renamed"));

        // PC renames itself: the phone's trust store and peer snapshot follow.
        pc_cb.bytes.lock().unwrap().clear();
        pc.set_device_name("Desktop Renamed").unwrap();
        let frame = {
            let mut bytes = pc_cb.bytes.lock().unwrap();
            assert_eq!(bytes.len(), 1);
            bytes.remove(0)
        };
        phone.bt_feed(frame).unwrap();
        assert!(phone
            .trusted_peers()
            .iter()
            .any(|p| p.node_id == pc.local_id().to_string()
                && p.device_name == "Desktop Renamed"));
        let status = phone.status();
        assert_eq!(
            status.peer.as_ref().map(|p| p.device_name.as_str()),
            Some("Desktop Renamed")
        );

        // Empty names are rejected; long names are clamped.
        assert!(pc.set_device_name("   ").is_err());
        let long = "z".repeat(MAX_DEVICE_NAME + 5);
        pc.set_device_name(&long).unwrap();
        assert_eq!(pc.device_name().chars().count(), MAX_DEVICE_NAME);

        // Pairing trust bootstrap itself carries names as well.
        let dir_c = tempfile::tempdir().unwrap();
        let phone2 = AirLoomCore::start(core_config(dir_c.path(), "Phone2"))
            .await
            .unwrap();
        let pc2_dir = tempfile::tempdir().unwrap();
        let pc2 = AirLoomCore::start(core_config(pc2_dir.path(), "PC2"))
            .await
            .unwrap();
        let (scan, _) = pc2.pairing_scan_payload("PC2").unwrap();
        phone2.set_pairing_code(&scan.code).unwrap();
        let request = pc2.bt_pair_request().unwrap();
        let reply = phone2.bt_pair_answer(&request).unwrap().unwrap();
        assert_eq!(
            pc2.bt_pair_accept(&reply).unwrap(),
            phone2.local_id().to_string()
        );
        assert!(phone2
            .trusted_peers()
            .iter()
            .any(|p| p.node_id == pc2.local_id().to_string()));

        pc.shutdown().await;
        phone.shutdown().await;
        pc2.shutdown().await;
        phone2.shutdown().await;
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

    #[tokio::test]
    async fn bt_detach_immediately_clears_fake_online_when_iroh_is_offline() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let host = AirLoomCore::start(core_config(dir_a.path(), "Desktop"))
            .await
            .unwrap();
        let client = AirLoomCore::start(core_config(dir_b.path(), "Phone"))
            .await
            .unwrap();
        host.trust.add(&client.local_id(), "Phone").unwrap();
        client.trust.add(&host.local_id(), "Desktop").unwrap();

        let _hello = client
            .bt_attach(16384, Some(host.local_id().to_string()))
            .unwrap();
        let snap = client.peer_snapshot().unwrap();
        assert!(snap.online);
        assert_eq!(snap.channel, ChannelKind::Bluetooth);

        client.bt_detach();
        let snap_after = client.peer_snapshot().unwrap();
        assert!(!snap_after.online);
        assert_eq!(snap_after.channel, ChannelKind::Standby);

        host.shutdown().await;
        client.shutdown().await;
    }

    #[tokio::test]
    async fn fetch_file_blocks_large_download_over_relay_without_mobile_data() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let root_dir = dir_a.path().join("share");
        std::fs::create_dir_all(&root_dir).unwrap();
        let big_file = root_dir.join("big.bin");
        std::fs::write(&big_file, vec![0x5Au8; (DEFAULT_BT_LIMIT_BYTES + 1024) as usize]).unwrap();

        let mut cfg_a = core_config(dir_a.path(), "Desktop");
        cfg_a.roots = vec![("share".into(), root_dir)];
        let server = AirLoomCore::start(cfg_a).await.unwrap();
        let client = AirLoomCore::start(core_config(dir_b.path(), "Phone"))
            .await
            .unwrap();

        let code = server.pairing_payload().unwrap().pair_code;
        let payload = PairingPayload::new(server.local_id(), "Desktop", code, None)
            .with_direct_addresses(server.transport.direct_addresses());
        client.pair_device(&payload).await.unwrap();

        // Simulate a metered remote/relay session (not LAN, no WFD, allow_mobile_data=false).
        client.on_iroh_channel(ChannelKind::Relay);
        assert!(!client.allow_mobile_data());

        // Fast-fail by setting a pre-existing WFD error so data_conn_for doesn't wait 15s,
        // or test directly with set_wifi_direct_failed + probe_remote_file_size.
        client.set_wifi_direct_failed("WFD_UNSUPPORTED: simulated");
        let err = client
            .fetch_file("share", "big.bin", "big.bin")
            .await
            .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains(ZERO_TRAFFIC_UNSUPPORTED) || msg.contains(ZERO_TRAFFIC_TIMEOUT),
            "unexpected error: {msg}"
        );

        server.shutdown().await;
        client.shutdown().await;
    }

    #[tokio::test]
    async fn wfd_prepare_reaches_peer_and_abort_never_ping_pongs() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let server = AirLoomCore::start(core_config(dir_a.path(), "Desktop"))
            .await
            .unwrap();
        let client = AirLoomCore::start(core_config(dir_b.path(), "Phone"))
            .await
            .unwrap();

        let server_cb = Arc::new(CaptureCallbacks::default());
        let client_cb = Arc::new(CaptureCallbacks::default());
        server.set_callbacks(server_cb.clone());
        client.set_callbacks(client_cb.clone());

        let code = server.pairing_payload().unwrap().pair_code;
        let payload = PairingPayload::new(server.local_id(), "Desktop", code, None)
            .with_direct_addresses(server.transport.direct_addresses());
        client.pair_device(&payload).await.unwrap();

        // Force both endpoints out of LAN mode so Prepare/Abort go over iroh control stream.
        server.on_iroh_channel(ChannelKind::Relay);
        client.on_iroh_channel(ChannelKind::Relay);
        let initial_server_prepares = server_cb.wfd_prepares.load(Ordering::SeqCst);

        assert!(client.prepare_high_speed_channel());
        for _ in 0..40 {
            if server_cb.wfd_prepares.load(Ordering::SeqCst) > initial_server_prepares {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            server_cb.wfd_prepares.load(Ordering::SeqCst) > initial_server_prepares,
            "peer never received WfdSignalKind::Prepare"
        );

        // One Abort from client must arrive exactly once on server and must not echo back.
        client.set_wifi_direct_failed("WFD_UNSUPPORTED: 请先打开手机 Wi-Fi 开关");
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(server_cb.wfd_peer_aborts.lock().unwrap().len(), 1);
        assert_eq!(client_cb.wfd_peer_aborts.lock().unwrap().len(), 0);

        server.clear_wifi_direct_error();
        assert_eq!(server.wifi_direct_error(), None);

        server.shutdown().await;
        client.shutdown().await;
    }
}
