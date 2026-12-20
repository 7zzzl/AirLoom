//! Orchestrator: pairing + trust, the dual-stream protocol pump, clipboard and
//! notification sync, the safe file service, and channel/state reporting.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use rand::RngCore;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::chunk::{ChunkReceiver, ChunkSender, TransferControl};
use crate::error::{CoreError, Result};
use crate::files::{align_offset, FileAccess, OutputDir};
use crate::logging;
use crate::pairing::{
    self, bt_pair_proof_hex, parse_bt_pair_challenge, verify_bt_pair_proof, BtPairFrame,
    NetworkPairPeer, PairingManager, PairingPayload, PairingScan, TrustStore, TrustedPeer,
    BT_PAIR_CHALLENGE_BYTES, BT_PAIR_ROLE_HOST, BT_PAIR_ROLE_PHONE, BT_PAIR_VERSION,
    DEFAULT_CODE_TTL, MAX_PAIRING_FAILURES,
};
use crate::protocol::{
    now_ms, read_frame, read_json_frame, write_frame, write_json_frame, ClipboardAckMsg,
    ClipboardBatchItem, ClipboardBatchMsg, ClipboardImageMeta, ClipboardTextMsg, DeleteEntryRequestMsg,
    DeleteRequestMsg, DirListRequestMsg, FileAckMsg, FileEndMsg, FileEntry, FileResumeMsg,
    FileStartMsg, HandshakeRequest, HandshakeResponse, HeartbeatMsg, ImagePreviewData,
    ImagePreviewRequestMsg, ImageTarget, MsgKind, NotificationMsg, PullFileRequestMsg,
    RenameRequestMsg, Reply, RootInfo, RootsRequestMsg, StreamType, TextPreviewData,
    TextPreviewRequestMsg, ThumbnailData, ThumbnailRequestMsg, TransferAction, TransferControlMsg,
    WfdSignal, WfdSignalKind, ALPN, CHUNK_SIZE, MAX_CLIPBOARD_IMAGE, MAX_CLIPBOARD_TEXT,
    MAX_DEVICE_NAME, MAX_REL_PATH, PROTOCOL_VERSION,
};
use crate::sync::{
    clipboard_hash_text, new_msg_id, ClipboardDeduper, MessageDeduper, NotificationDeduper,
};
use crate::transport::iroh::{
    parse_node_id, IrohConfig as IrohEndpointConfig, IrohTransport, RelayConfig as IrohRelayConfig,
};
use crate::transport::{
    lan, BiStream, BleLink, BtLink, ChannelKind, ConnectionHandle, NearbyRoute, NodeId,
    RouterAction, RouterEvent, SmartRouter, Transport, WfdConnection, WfdRole, WifiDirectOffer,
};
use crate::{log_debug, log_info, log_warn};

/// Stable default TCP port for the authenticated LAN tunnel. It is covered by
/// the existing per-executable inbound firewall rule; if the port is occupied
/// the node falls back to an ephemeral port and advertises the actual one.
pub const DEFAULT_LAN_PORT: u16 = 47821;
/// Heartbeat cadence for liveness and channel refresh.
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(4);
/// Maximum silence before a missed heartbeat drops the active iroh session.
pub const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(8);
/// A LAN connection is only advertised as near-field while it has accepted a
/// heartbeat within this window. A half-open TCP socket can otherwise keep
/// `near_field_online()` true for hours after the phone leaves the network.
pub const LAN_LIVENESS_TIMEOUT: Duration = Duration::from_secs(15);
/// Close timeout for the LAN tunnel body. With no bytes at all for this long the
/// socket is considered dead and the reader tears it down.
pub const LAN_READ_TIMEOUT: Duration = Duration::from_secs(15);
/// LAN 链路意外断开后的短重连宽限：新旧连接平滑替换时保持「局域网」路由，
/// 避免状态瞬间回落到「蓝牙」。真正的断网由读取超时与心跳在宽限后收敛。
pub const LAN_REACQUIRE_GRACE: Duration = Duration::from_millis(2000);
/// 蓝牙应用层确认超时：超时后若期间没有任何入站字节，判定为半开连接并剔除。
pub const BT_ACK_TIMEOUT: Duration = Duration::from_secs(3);
/// 空闲多久后发送蓝牙保活 ping。
pub const BT_KEEPALIVE_IDLE_MS: u64 = 4_000;
/// 多久没有任何入站字节后剔除蓝牙假在线链路。
pub const BT_KEEPALIVE_TIMEOUT_MS: u64 = 12_000;
/// Consecutive LAN heartbeat failures before the connection is detached.
pub const LAN_HEARTBEAT_FAILURES: u32 = 2;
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
/// How long a large send waits for Wi-Fi Direct setup before it refuses.
/// The platform link attempt (including stale-group cleanup and fallbacks) is
/// capped at 16 seconds.
pub const ZERO_TRAFFIC_WAIT: Duration = Duration::from_secs(32);
/// Small payloads may use this short pre-warm only when a live data fallback
/// (an existing Bluetooth/iroh session) can carry them when Wi-Fi Direct is not ready.
pub const SMALL_PAYLOAD_WAIT: Duration = Duration::from_secs(3);

/// Waiting budget for Wi-Fi Direct before the normal routing/fallback path.
/// A BLE-only control link is not a data fallback: without a live session even
/// a small file needs the full setup budget (group creation, credentials, join).
fn data_wait_budget(big: bool, has_live_fallback: bool) -> Duration {
    if big || !has_live_fallback {
        ZERO_TRAFFIC_WAIT
    } else {
        SMALL_PAYLOAD_WAIT
    }
}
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
    /// Dedicated LAN listener. A stable port lets paired peers reconnect after
    /// both apps restart without first re-establishing a control connection.
    pub lan_bind_addr: SocketAddr,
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
            lan_bind_addr: SocketAddr::new(
                std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
                DEFAULT_LAN_PORT,
            ),
            relay: RelaySetting::Default,
            roots: Vec::new(),
        }
    }

    pub fn with_bind_addr(mut self, addr: SocketAddr) -> Self {
        self.bind_addr = addr;
        self
    }

    pub fn with_lan_bind_addr(mut self, addr: SocketAddr) -> Self {
        self.lan_bind_addr = addr;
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
    /// Current send/download stage: `hash`, `start`, `ack`, or `chunk`.
    /// Kept on terminal updates so a failure still carries its real stage.
    #[serde(default)]
    pub phase: Option<String>,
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
    /// Dedicated same-LAN TCP channel is live (distinct from iroh's LAN path).
    pub local_lan_online: bool,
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
    /// Whole-file hashing made real progress while a nearby send is active.
    /// Hosts renew their transport idle lease from this; the core only fires it
    /// after a successful streaming-hash tick, never while hashing is idle or
    /// after completion/failure/cancellation.
    fn on_wfd_hash_activity(&self) {}
    /// Peer sent a `BtWake` nudge over iroh requesting immediate RFCOMM dial.
    fn on_bt_wake(&self) {}

    /// Ordered batch replayed from the phone's offline queue. The host must
    /// write every item into its history; the host chooses what to put on the
    /// local clipboard (desktop writes only the newest one).
    fn on_clipboard_batch(&self, texts: Vec<String>) {
        for text in texts {
            self.on_clipboard_text(text);
        }
    }

    /// Chunk-aware variant. Hosts that only care about history can use the
    /// default; the PC uses `final_chunk` to write just one clipboard item.
    fn on_clipboard_batch_chunk(&self, texts: Vec<String>, _final_chunk: bool) {
        self.on_clipboard_batch(texts);
    }

    /// Confirmed offline-queue message ids; the phone may remove them.
    fn on_clipboard_ack(&self, _msg_ids: Vec<String>) {}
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

/// Source for an outgoing file transfer. Paths reopen for each attempt; file
/// descriptors (Android `content://` streams) are duplicated per attempt so a
/// failed Wi-Fi Direct attempt can retry over iroh without a staging copy.
#[derive(Clone)]
enum TransferSource {
    Path(PathBuf),
    #[cfg(unix)]
    Fd(Arc<OwnedFdSource>),
}

#[cfg(unix)]
struct OwnedFdSource(i32);

#[cfg(unix)]
extern "C" {
    fn dup(oldfd: i32) -> i32;
    fn close(fd: i32) -> i32;
}

#[cfg(unix)]
impl Drop for OwnedFdSource {
    fn drop(&mut self) {
        unsafe {
            close(self.0);
        }
    }
}

impl TransferSource {
    fn path(path: impl Into<PathBuf>) -> Self {
        Self::Path(path.into())
    }

    #[cfg(unix)]
    fn from_fd(fd: i32) -> Result<Self> {
        if fd < 0 {
            return Err(CoreError::InvalidPayload(
                "invalid file descriptor".into(),
            ));
        }
        Ok(Self::Fd(Arc::new(OwnedFdSource(fd))))
    }

    #[cfg(not(unix))]
    fn from_fd(_fd: i32) -> Result<Self> {
        Err(CoreError::Unsupported(
            "file descriptor streaming is unavailable on this platform".into(),
        ))
    }

    async fn open_sender(&self) -> Result<ChunkSender> {
        match self {
            TransferSource::Path(path) => ChunkSender::open(path).await,
            #[cfg(unix)]
            TransferSource::Fd(owned) => {
                let duped = unsafe { dup(owned.0) };
                if duped < 0 {
                    return Err(std::io::Error::last_os_error().into());
                }
                use std::os::fd::FromRawFd;
                // SAFETY: `duped` is a fresh descriptor owned by this File.
                let file = unsafe { std::fs::File::from_raw_fd(duped) };
                ChunkSender::from_std_file(file).await
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PushRoute {
    Auto,
    Lan,
    WifiDirect,
    Iroh,
}

fn parse_push_route(route: &str) -> Result<PushRoute> {
    match route.trim().to_ascii_lowercase().as_str() {
        "" | "auto" => Ok(PushRoute::Auto),
        "lan" | "lan_only" => Ok(PushRoute::Lan),
        "wifi_direct" | "wfd" | "force_wfd" => Ok(PushRoute::WifiDirect),
        "iroh" | "relay" | "remote" | "force_remote" => Ok(PushRoute::Iroh),
        other => Err(CoreError::InvalidPayload(format!(
            "unknown push route: {other}"
        ))),
    }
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
    /// Last time an Active progress update was pushed per transfer (150 ms gate).
    progress_emits: HashMap<String, Instant>,
    reconnect: Option<ReconnectTarget>,
}

/// Picks the channel shown in the status capsule from live transport state.
///
/// Fixed display priority:
/// 1. active Wi-Fi Direct tunnel (`近场直连`),
/// 2. same-LAN direct path (`局域网`),
/// 3. an active Bluetooth link (`蓝牙`) — always wins over background remote
///    iroh heartbeats/reconnects so a resident Bluetooth link never flickers,
/// 4. remote iroh P2P / relay, only when neither LAN nor Bluetooth is online.
fn select_peer_channel(
    wifi_direct_active: bool,
    lan_online: bool,
    iroh_channel: Option<ChannelKind>,
    ble_online: bool,
) -> ChannelKind {
    let iroh_channel = iroh_channel.filter(|kind| {
        matches!(
            kind,
            ChannelKind::Lan
                | ChannelKind::LocalLan
                | ChannelKind::RemoteP2p
                | ChannelKind::Relay
        )
    });
    if wifi_direct_active {
        return ChannelKind::WifiDirect;
    }
    if lan_online {
        return ChannelKind::LocalLan;
    }
    if let Some(lan @ (ChannelKind::Lan | ChannelKind::LocalLan)) = iroh_channel {
        return lan;
    }
    if ble_online {
        return ChannelKind::Bluetooth;
    }
    iroh_channel.unwrap_or(ChannelKind::Standby)
}

/// Trims and clamps a peer-supplied display name; empty names use `fallback`.
fn channel_display_name(kind: ChannelKind) -> &'static str {
    match kind {
        ChannelKind::WifiDirect => "近场直连",
        ChannelKind::Lan => "局域网",
        ChannelKind::LocalLan => "局域网",
        ChannelKind::Bluetooth => "蓝牙",
        ChannelKind::RemoteP2p => "远程 P2P",
        ChannelKind::Relay => "远程中继",
        ChannelKind::Standby => "远程",
    }
}

/// One atomic sample of the nearby router. Status feeds this snapshot to both
/// the peer selector and the top-level flags so a single status update can
/// never contain e.g. `nearby_state=active` together with an old channel.
#[derive(Clone, Copy)]
struct NearbyStatusSample {
    ble_connected: bool,
    wifi_direct_active: bool,
    wifi_direct_starting: bool,
    iroh_channel: ChannelKind,
}

impl NearbyStatusSample {
    fn capture(core: &AirLoomCore) -> Self {
        // Bluetooth counts as active while either the router flag or the
        // authenticated RFCOMM link says so; the resident link must survive
        // remote iroh heartbeat/reconnect churn in the status capsule.
        let bt_ready = core.bt_ready();
        let nearby = core.lock_nearby();
        Self {
            ble_connected: nearby.ble_connected() || bt_ready,
            wifi_direct_active: nearby.wifi_direct_active(),
            wifi_direct_starting: nearby.wifi_direct_starting(),
            iroh_channel: nearby.iroh_channel(),
        }
    }

    fn state_label(self) -> &'static str {
        if self.wifi_direct_starting {
            "connecting"
        } else if self.wifi_direct_active {
            "active"
        } else if self.ble_connected {
            "ble"
        } else {
            "idle"
        }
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

/// Credentials of the most recently admitted Wi-Fi Direct Offer. They are
/// retained briefly so a platform socket that arrives just after the router's
/// 20s setup timer fell back to `Off` can still revive the route, but are
/// consumed by the first successful attach (and cleared by every explicit
/// stop/failure/reset).
struct WfdPendingOffer {
    token: String,
    expires_ms: u64,
}

impl WfdPendingOffer {
    fn is_valid_for(&self, token: &str, now_ms: u64) -> bool {
        self.token == token && now_ms < self.expires_ms
    }
}

/// One installed generation. The generation is never reused, so a late read
/// or EOF from a previous socket can never feed or tear down this connection.
struct WfdSlotConn {
    generation: u64,
    conn: Arc<WfdConnection>,
}

#[derive(Default)]
struct WfdState {
    next_generation: u64,
    current: Option<WfdSlotConn>,
    pending_offer: Option<WfdPendingOffer>,
}

/// 已安装的专用 LAN 链路。`generation` 随每次安装递增，旧链路的退出
/// 回调只有在 generation 与当前槽位一致时才允许清理状态，避免被替换的
/// 旧连接把新连接的路由误降级回「蓝牙」。
struct LanLink {
    conn: Arc<dyn ConnectionHandle>,
    peer: NodeId,
    role: WfdRole,
    generation: u64,
    /// 通知读写任务立即收尾并关闭底层 TCP，换新/重置时旧 socket 不再悬挂。
    shutdown: tokio::sync::watch::Sender<bool>,
}

/// The running AirLoom node.
pub struct AirLoomCore {
    /// Bound iroh endpoint. It is dropped and rebound when the Android policy
    /// enters deep sleep or whenever a near-field channel takes over.
    transport: Mutex<Option<Arc<IrohTransport>>>,
    iroh_config: IrohEndpointConfig,
    /// Stable local identity, kept even while the iroh endpoint is released.
    node_id: NodeId,
    relay_url_cached: Mutex<Option<String>>,
    /// Last known direct addresses, used for QR/handshake before a rebind.
    iroh_addrs: Mutex<Vec<String>>,
    iroh_bind_lock: tokio::sync::Mutex<()>,
    /// Incremented whenever an endpoint release is requested. A bind that
    /// started before the request is discarded instead of installing a stale
    /// endpoint after release.
    iroh_release_epoch: AtomicU64,
    /// Dedicated authenticated LAN link, kept alive alongside Bluetooth.
    /// Every installed link carries a monotonically increasing generation so an
    /// old link's exit can never tear down the newer replacement.
    lan: Mutex<Option<LanLink>>,
    lan_next_generation: AtomicU64,
    lan_addrs: Mutex<Vec<String>>,
    /// Unix-ms timestamp of the last successful LAN heartbeat. 0 means "never
    /// confirmed"; no LAN connection may count as near-field without one.
    lan_last_ok_ms: AtomicU64,
    /// Unix-ms deadline of the short re-acquisition grace window after an
    /// unexpected LAN loss (see [`LAN_REACQUIRE_GRACE`]).
    lan_reacquire_until_ms: AtomicU64,
    lan_listen_port: u16,
    /// True after Android reports a foreground/background lifecycle. Desktop
    /// hosts stay always-on and never enter timed deep sleep.
    iroh_managed: AtomicBool,
    app_foreground: AtomicBool,
    /// Explicit "Iroh 远程发送" share routes pin iroh open even when a
    /// near-field path is online; each in-flight route holds one reference.
    iroh_share_override: AtomicUsize,
    /// True on Android, which now creates the Wi-Fi Direct group itself. The
    /// Windows peer stays a client and joins the advertised group.
    wifi_direct_host_mode: AtomicBool,
    /// Hard 5-minute deadline started when both near-field paths are down.
    sleep_deadline: Mutex<Option<Instant>>,
    /// Explicit one-minute Iroh window opened by the Android clipboard menu or
    /// Quick Settings tile; every new clipboard send extends it.
    temp_iroh_deadline: Mutex<Option<Instant>>,
    deep_sleep: AtomicBool,
    config: CoreConfig,
    /// Mutable display name (initialised from `config.device_name`); synced
    /// over the Bluetooth link and reported in status/pairing payloads.
    device_name: Mutex<String>,
    pairing: PairingManager,
    /// Phone-side pairing round: holds the scanned/typed code only for the
    /// inbound `bt_pair` check, plus a random BLE discovery marker and the same
    /// online failure limiter used by the PC side.
    phone_pairing: PairingManager,
    /// Random challenge emitted by the most recent PC-side `bt_pair` request.
    /// Only a phone Proof bound to this exact challenge is accepted; it is
    /// cleared as soon as a proof is accepted so a second reply cannot reuse it.
    bt_pair_challenge: Mutex<Option<[u8; BT_PAIR_CHALLENGE_BYTES]>>,
    /// Local Bluetooth identity reported to the peer during network pairing.
    /// Kept transient because Android restricts the classic MAC and the value
    /// is only needed for the OS pairing prompt.
    local_bt_mac: Mutex<Option<String>>,
    local_ble_id: Mutex<Option<String>>,
    /// PC-side stage-1 result: the phone's code was accepted over LAN/iroh and
    /// its Bluetooth identity is ready for the WinRT `PairAsync` prompt.
    network_pair: Mutex<Option<NetworkPairPeer>>,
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
    /// 最近一次收到蓝牙入站字节的时间（Unix 毫秒），用于心跳超时剔除假在线。
    bt_last_rx_ms: AtomicU64,
    /// 每次蓝牙重新 attach 递增，防止旧会话超时回调误伤新会话。
    bt_session_id: AtomicU64,
    /// 每次 `bt_feed` 递增，用于判断确认超时窗口内链路是否仍有入站活动。
    bt_rx_seq: AtomicU64,
    /// 宿主 socket 写入失败标记（由 FFI/桌面宿主在写失败后置位）。
    bt_io_failed: AtomicBool,
    /// 最近一次发送蓝牙保活 ping 的时间。
    bt_ping_sent_ms: AtomicU64,
    /// 等待远端蓝牙应用层 ack 的请求（ack_id -> 确认的 msg_id 列表）。
    pending_bt_acks: Mutex<HashMap<String, tokio::sync::oneshot::Sender<Vec<String>>>>,
    /// Multiplexed data tunnel carried over `bt_link` for small files.
    bt_tunnel: Mutex<Option<Arc<WfdConnection>>>,
    /// Generation-tagged real WFD slot plus the pending Offer that may
    /// authorise one late attach. Always release this lock before invoking
    /// platform callbacks.
    wfd: Mutex<WfdState>,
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
    /// 本机热点/Wi-Fi 地址变化时立即唤醒局域网拨号循环。
    lan_wake_notify: Arc<tokio::sync::Notify>,
    iroh_reconnect_notify: Arc<tokio::sync::Notify>,
    iroh_backoff_reset: AtomicBool,
    iroh_dial_lock: tokio::sync::Mutex<()>,
    shutdown: AtomicBool,
    /// Runtime captured at start: platform callbacks (WFD TCP threads) call
    /// back into the core outside any Tokio context.
    runtime: tokio::runtime::Handle,
}

/// RAII finalizer for an active transfer. Every exit path — normal return,
/// an early `return`, or a `?` error — finalizes the transfer once unless it
/// was explicitly completed through [`Self::finish`].
struct TransferGuard<'a> {
    core: &'a AirLoomCore,
    transfer_id: String,
    name: String,
    direction: TransferDirection,
    total: u64,
    finished: bool,
}

impl<'a> TransferGuard<'a> {
    fn new(
        core: &'a AirLoomCore,
        transfer_id: &str,
        name: &str,
        direction: TransferDirection,
        total: u64,
    ) -> Self {
        Self {
            core,
            transfer_id: transfer_id.to_string(),
            name: name.to_string(),
            direction,
            total,
            finished: false,
        }
    }

    fn finish(mut self, success: bool, error: Option<String>) {
        self.finished = true;
        self.core.finish_transfer(
            &self.transfer_id,
            &self.name,
            self.direction,
            self.total,
            success,
            error,
        );
    }
}

impl Drop for TransferGuard<'_> {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let cancelled = self
            .core
            .lock_state()
            .controls
            .get(&self.transfer_id)
            .is_some_and(|control| control.is_cancelled());
        let error = if cancelled {
            CoreError::Cancelled.to_string()
        } else {
            "transfer interrupted".to_string()
        };
        self.core.finish_transfer(
            &self.transfer_id,
            &self.name,
            self.direction,
            self.total,
            false,
            Some(error),
        );
    }
}

impl AirLoomCore {
    /// Binds the endpoint, loads identity + trust, and starts serving.
    pub async fn start(config: CoreConfig) -> Result<Arc<Self>> {
        logging::init(1000);
        logging::install_panic_hook();

        std::fs::create_dir_all(&config.data_dir)?;
        logging::init_file_log(
            config.data_dir.join("logs").join("airloom-core.log"),
            2 * 1024 * 1024,
        );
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
        let transport = Arc::new(
            IrohTransport::bind(config.device_name.clone(), endpoint_config.clone()).await?,
        );
        let node_id = transport.local_id();
        let relay_url_cached = transport.relay_url();
        let iroh_addrs = transport.direct_addresses();
        let (lan_listeners, lan_listen_port) =
            lan::bind_lan_listeners(config.lan_bind_addr).await;
        let lan_addrs = if lan_listen_port > 0 {
            crate::transport::lan::local_lan_addresses(lan_listen_port)
        } else {
            Vec::new()
        };

        let trust = TrustStore::load(config.data_dir.join("trusted_peers.json"))?;
        let files = if config.roots.is_empty() {
            FileAccess::defaults()
        } else {
            FileAccess::with_roots(config.roots.clone())?
        };
        let output = OutputDir::new(&config.output_dir)?;
        let cleaned = output.clean_stale_parts();
        if cleaned > 0 {
            log_info!(
                "files",
                "removed {cleaned} stale .airloom-part file(s) on startup"
            );
        }

        let device_name = config.device_name.clone();
        let core = Arc::new(Self {
            transport: Mutex::new(Some(transport)),
            iroh_config: endpoint_config,
            node_id,
            relay_url_cached: Mutex::new(relay_url_cached),
            iroh_addrs: Mutex::new(iroh_addrs),
            iroh_bind_lock: tokio::sync::Mutex::new(()),
            iroh_release_epoch: AtomicU64::new(0),
            lan: Mutex::new(None),
            lan_next_generation: AtomicU64::new(0),
            lan_addrs: Mutex::new(lan_addrs),
            lan_last_ok_ms: AtomicU64::new(0),
            lan_reacquire_until_ms: AtomicU64::new(0),
            lan_listen_port,
            iroh_managed: AtomicBool::new(false),
            app_foreground: AtomicBool::new(true),
            iroh_share_override: AtomicUsize::new(0),
            wifi_direct_host_mode: AtomicBool::new(false),
            sleep_deadline: Mutex::new(None),
            temp_iroh_deadline: Mutex::new(None),
            deep_sleep: AtomicBool::new(false),
            config,
            device_name: Mutex::new(device_name),
            pairing: PairingManager::new(),
            phone_pairing: PairingManager::new(),
            bt_pair_challenge: Mutex::new(None),
            local_bt_mac: Mutex::new(None),
            local_ble_id: Mutex::new(None),
            network_pair: Mutex::new(None),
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
                progress_emits: HashMap::new(),
                reconnect: None,
            }),
            nearby: Mutex::new(SmartRouter::new()),
            nearby_offer: Mutex::new(None),
            nearby_link: Mutex::new(None),
            bt_link: Mutex::new(None),
            bt_last_rx_ms: AtomicU64::new(0),
            bt_session_id: AtomicU64::new(0),
            bt_rx_seq: AtomicU64::new(0),
            bt_io_failed: AtomicBool::new(false),
            bt_ping_sent_ms: AtomicU64::new(0),
            pending_bt_acks: Mutex::new(HashMap::new()),
            bt_tunnel: Mutex::new(None),
            wfd: Mutex::new(WfdState::default()),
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
            lan_wake_notify: Arc::new(tokio::sync::Notify::new()),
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
        start_lan_heartbeat(Arc::downgrade(&core));
        start_nearby_timer(Arc::downgrade(&core));
        start_iroh_auto_reconnect(Arc::downgrade(&core));
        for listener in lan_listeners {
            spawn_lan_listener(Arc::downgrade(&core), listener);
        }
        start_lan_connector(Arc::downgrade(&core));
        start_policy_timer(Arc::downgrade(&core));
        Ok(core)
    }

    // -- identity / status ---------------------------------------------------

    pub fn set_callbacks(&self, callbacks: Arc<dyn CoreCallbacks>) {
        *self.callbacks.lock().unwrap_or_else(|e| e.into_inner()) = Some(callbacks);
    }

    fn self_arc(&self) -> Option<Arc<Self>> {
        self.self_ref
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade()
    }

    fn transport_snapshot(&self) -> Option<Arc<IrohTransport>> {
        self.transport
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn lan_lock(&self) -> std::sync::MutexGuard<'_, Option<LanLink>> {
        self.lan.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lan_last_ok_fresh(&self) -> bool {
        let last_ok = self.lan_last_ok_ms.load(Ordering::Relaxed);
        last_ok != 0
            && now_ms().saturating_sub(last_ok) <= LAN_LIVENESS_TIMEOUT.as_millis() as u64
    }

    /// 槽位中已有未关闭的链路（可能仍在完成加密 Hello 握手）。拨号循环以
    /// 此判断是否需要发起新连接，不能看 `is_online()`，否则双栈地址会在
    /// 握手完成前被连续拨号两次。
    fn lan_link_installed(&self) -> bool {
        self.lan_lock()
            .as_ref()
            .is_some_and(|link| !link.conn.is_closed())
    }

    /// 链路仍可复用：未关闭且最近确认过心跳/刚安装。
    fn lan_link_usable(&self, link: &LanLink) -> bool {
        !link.conn.is_closed() && self.lan_last_ok_fresh()
    }

    fn has_trusted_lan_target(&self) -> bool {
        self.trust
            .peers()
            .iter()
            .any(|peer| !peer.lan_addrs.is_empty())
    }

    pub fn lan_online(&self) -> bool {
        let online = {
            let slot = self.lan_lock();
            slot.as_ref().is_some_and(|link| {
                link.conn.is_online() && self.lan_last_ok_fresh()
            })
        };
        if online {
            return true;
        }
        // 短重连宽限：替换旧链路或瞬时抖动时保持「局域网」状态，等待新
        // 链路在毫秒级内接管，防止顶部标签在局域网与蓝牙之间反复跳变。
        now_ms() < self.lan_reacquire_until_ms.load(Ordering::Relaxed)
            && self.has_trusted_lan_target()
    }

    /// Drops the current LAN tunnel (if any). Explicit resets (network loss,
    /// peer forgotten, shutdown) use this; ordinary network-address refresh
    /// events must use [`Self::reset_stale_lan_connection`] so a healthy link
    /// is never torn down by repeat broadcasts.
    pub fn reset_lan_connection(&self) {
        self.lan_reacquire_until_ms.store(0, Ordering::Relaxed);
        let removed = self.lan_lock().take();
        let Some(link) = removed else {
            return;
        };
        self.lan_last_ok_ms.store(0, Ordering::Relaxed);
        let _ = link.shutdown.send(true);
        link.conn.close("LAN link reset");
        log_info!("lan", "LAN link reset; near-field policy re-evaluated");
        self.notify_peer_state();
        if let Some(core) = self.self_arc() {
            self.runtime.spawn(async move {
                core.apply_policy().await;
                core.wake_iroh_reconnect();
            });
        }
    }

    /// 网络事件（热点重复地址广播、次要接口增减）后的温和清理：健康活跃
    /// 的 LAN 连接保持不动，只清理已经半开/过期的陈旧链路。
    pub fn reset_stale_lan_connection(&self) {
        let stale = {
            let slot = self.lan_lock();
            slot.as_ref()
                .is_some_and(|link| !self.lan_link_usable(link))
        };
        if stale {
            self.reset_lan_connection();
        }
    }

    /// Clears both LAN and Wi-Fi Direct state. Used on network loss/switch and
    /// when the host resumes from sleep.
    pub fn reset_near_field_links(&self) {
        self.reset_lan_connection();
        self.wfd_force_reset();
    }

    fn near_field_online(&self) -> bool {
        self.lan_online() || self.bt_ready() || self.lock_nearby().wifi_direct_active()
    }

    fn temp_iroh_active(&self) -> bool {
        self.temp_iroh_deadline
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map(|deadline| Instant::now() < deadline)
            .unwrap_or(false)
    }

    fn iroh_dial_allowed(&self) -> bool {
        if self.is_shutdown() {
            return false;
        }
        let temp_active = self.temp_iroh_active();
        if self.deep_sleep.load(Ordering::SeqCst) && !temp_active {
            return false;
        }
        // Android's managed policy may prefer a live near-field link. Desktop
        // hosts are always-on: they must never refuse (or tear down) Iroh just
        // because a cached LAN/Bluetooth flag says a near-field path exists.
        if !self.iroh_managed.load(Ordering::SeqCst) {
            return true;
        }
        temp_active
            || self.iroh_share_override.load(Ordering::SeqCst) > 0
            || !self.near_field_online()
    }

    pub fn app_foreground(&self) -> bool {
        self.app_foreground.load(Ordering::SeqCst)
    }

    pub fn deep_sleep(&self) -> bool {
        self.deep_sleep.load(Ordering::SeqCst)
    }

    /// Android lifecycle hook. The desktop never calls this, so its node stays
    /// always-on and reachable for foreground phones.
    pub fn set_app_foreground(self: &Arc<Self>, foreground: bool) {
        self.iroh_managed.store(true, Ordering::SeqCst);
        self.app_foreground.store(foreground, Ordering::SeqCst);
        let core = Arc::clone(self);
        self.runtime.spawn(async move {
            if foreground {
                // Foreground: clear the sleep gate and let iroh race the
                // near-field probes; any near-field success closes it again.
                core.deep_sleep.store(false, Ordering::SeqCst);
                *core
                    .sleep_deadline
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = None;
                *core
                    .temp_iroh_deadline
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = None;
                if core.transport_snapshot().is_none() {
                    if let Err(err) = core.ensure_iroh_transport().await {
                        log_warn!("iroh", "foreground iroh bind failed: {err}");
                    }
                }
                core.apply_policy().await;
                core.trigger_iroh_reconnect();
            } else {
                core.apply_policy().await;
            }
        });
    }

    /// Wakes Iroh for an explicit user foreground action (screen on, opening a
    /// foreground service entry, or returning to the UI) without marking the
    /// app foreground for notification routing. It clears the deep-sleep gate
    /// and starts a normal five-minute background deadline if the user leaves.
    pub fn wake_iroh_for_foreground(self: &Arc<Self>) {
        self.iroh_managed.store(true, Ordering::SeqCst);
        self.deep_sleep.store(false, Ordering::SeqCst);
        *self
            .sleep_deadline
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        *self
            .temp_iroh_deadline
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        let core = Arc::clone(self);
        self.runtime.spawn(async move {
            if core.transport_snapshot().is_none() {
                if let Err(err) = core.ensure_iroh_transport().await {
                    log_warn!("iroh", "foreground wake iroh bind failed: {err}");
                }
            }
            core.apply_policy().await;
            core.trigger_iroh_reconnect();
        });
    }

    /// Opens an explicit 60-second Iroh window for a clipboard action triggered
    /// from the Android selection menu, Quick Settings tile or share sheet.
    /// It only matters when both near-field channels are unavailable; the
    /// normal policy closes it again after one minute of inactivity.
    pub fn begin_temp_iroh(self: &Arc<Self>) {
        self.iroh_managed.store(true, Ordering::SeqCst);
        *self
            .temp_iroh_deadline
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Instant::now() + Duration::from_secs(60));
        self.deep_sleep.store(false, Ordering::SeqCst);
        *self
            .sleep_deadline
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        let core = Arc::clone(self);
        self.runtime.spawn(async move {
            // An explicit menu/tile action must be able to wake Iroh even if a
            // platform near-field flag is stale. `apply_policy` honours the
            // active temporary window before its near-field release branch.
            if core.transport_snapshot().is_none() {
                if let Err(err) = core.ensure_iroh_transport().await {
                    log_warn!("iroh", "temporary iroh bind failed: {err}");
                }
            }
            core.apply_policy().await;
            core.trigger_iroh_reconnect();
        });
    }

    async fn ensure_iroh_transport(&self) -> Result<Option<Arc<IrohTransport>>> {
        if let Some(t) = self.transport_snapshot() {
            return Ok(Some(t));
        }
        if self.deep_sleep.load(Ordering::SeqCst) || self.is_shutdown() {
            return Ok(None);
        }
        let release_epoch = self.iroh_release_epoch.load(Ordering::SeqCst);
        let _guard = self.iroh_bind_lock.lock().await;
        if let Some(t) = self.transport_snapshot() {
            return Ok(Some(t));
        }
        if self.deep_sleep.load(Ordering::SeqCst) || self.is_shutdown() {
            return Ok(None);
        }
        let name = self.device_name();
        let transport = Arc::new(IrohTransport::bind(name, self.iroh_config.clone()).await?);
        // A release request that arrived while bind was still running must win.
        if self.iroh_release_epoch.load(Ordering::SeqCst) != release_epoch {
            log_info!(
                "iroh",
                "discarding stale iroh endpoint: a release was requested during bind"
            );
            transport.close().await;
            return Ok(None);
        }
        let relay = transport.relay_url();
        let addrs = transport.direct_addresses();
        *self
            .relay_url_cached
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = relay.clone();
        *self.iroh_addrs.lock().unwrap_or_else(|e| e.into_inner()) = addrs;
        *self.transport.lock().unwrap_or_else(|e| e.into_inner()) = Some(transport.clone());
        log_info!(
            "iroh",
            "endpoint rebound for foreground/remote use (relay={})",
            relay.as_deref().unwrap_or("none")
        );
        Ok(Some(transport))
    }

    async fn release_iroh_transport(&self, reason: &str) {
        // Mark the epoch before waiting for the lock so an in-flight bind sees
        // the release request and discards its result instead of installing it.
        self.iroh_release_epoch.fetch_add(1, Ordering::SeqCst);
        let _guard = self.iroh_bind_lock.lock().await;
        let transport = {
            self.transport
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
        };
        if let Some(transport) = transport {
            log_info!("iroh", "releasing iroh endpoint: {reason}");
            transport.close().await;
        }
    }

    fn local_direct_addresses(&self) -> Vec<String> {
        if let Some(t) = self.transport_snapshot() {
            let addrs = t.direct_addresses();
            *self.iroh_addrs.lock().unwrap_or_else(|e| e.into_inner()) = addrs.clone();
            addrs
        } else {
            self.iroh_addrs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        }
    }

    /// Applies the three-state policy: near-field, iroh grace, deep sleep.
    fn schedule_policy(&self) {
        if let Some(core) = self.self_arc() {
            self.runtime.spawn(async move {
                core.apply_policy().await;
                if core.iroh_dial_allowed() {
                    core.wake_iroh_reconnect();
                }
            });
        }
    }

    async fn apply_policy(self: &Arc<Self>) {
        if self.is_shutdown() {
            return;
        }
        let managed = self.iroh_managed.load(Ordering::SeqCst);
        if !managed {
            // Non-managed hosts (Windows desktop) keep Iroh alive permanently.
            // Near-field hints are only routing preferences there, never a
            // reason to close the endpoint or refuse a reconnect.
            *self
                .sleep_deadline
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            self.deep_sleep.store(false, Ordering::SeqCst);
            if self.transport_snapshot().is_none() {
                if let Err(err) = self.ensure_iroh_transport().await {
                    log_warn!("iroh", "background iroh bind failed: {err}");
                }
            }
            return;
        }
        let near = self.near_field_online();
        let temp_active = self.temp_iroh_active();
        if near {
            *self
                .sleep_deadline
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            self.deep_sleep.store(false, Ordering::SeqCst);
            if self.iroh_share_override.load(Ordering::SeqCst) > 0 || temp_active {
                // Explicit share or clipboard-temp actions win over a near-field
                // hint so the user's action can never be blocked by a cached
                // LAN/Bluetooth flag. The temporary window still expires after
                // one minute when no new clipboard item arrives.
                if !temp_active {
                    *self
                        .temp_iroh_deadline
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = None;
                }
                if self.transport_snapshot().is_none() {
                    if let Err(err) = self.ensure_iroh_transport().await {
                        log_warn!("iroh", "explicit iroh bind failed: {err}");
                    }
                }
                return;
            }
            *self
                .temp_iroh_deadline
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            let has_iroh =
                self.transport_snapshot().is_some() || self.lock_state().session.is_some();
            if has_iroh {
                self.disconnect_iroh().await;
            }
            if self.transport_snapshot().is_some() {
                self.release_iroh_transport("near-field online").await;
            }
            self.refresh_channel();
            return;
        }
        if self.app_foreground.load(Ordering::SeqCst) {
            *self
                .sleep_deadline
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *self
                .temp_iroh_deadline
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            self.deep_sleep.store(false, Ordering::SeqCst);
            if self.transport_snapshot().is_none() {
                if let Err(err) = self.ensure_iroh_transport().await {
                    log_warn!("iroh", "foreground iroh bind failed: {err}");
                }
            }
            return;
        }
        if self.deep_sleep.load(Ordering::SeqCst) {
            return;
        }
        let temp_deadline = *self
            .temp_iroh_deadline
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(deadline) = temp_deadline {
            if Instant::now() < deadline {
                if self.transport_snapshot().is_none() {
                    if let Err(err) = self.ensure_iroh_transport().await {
                        log_warn!("iroh", "temporary iroh bind failed: {err}");
                    }
                }
                return;
            }
            *self
                .temp_iroh_deadline
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *self
                .sleep_deadline
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            self.deep_sleep.store(true, Ordering::SeqCst);
            log_info!(
                "iroh",
                "1-minute temporary countdown expired; entering deep sleep"
            );
            self.disconnect_iroh().await;
            self.release_iroh_transport("1-minute temporary countdown expired")
                .await;
            self.refresh_channel();
            return;
        }
        let deadline = {
            let mut guard = self
                .sleep_deadline
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *guard.get_or_insert_with(|| Instant::now() + Duration::from_secs(300))
        };
        if Instant::now() < deadline {
            if self.transport_snapshot().is_none() {
                if let Err(err) = self.ensure_iroh_transport().await {
                    log_warn!("iroh", "background iroh bind failed: {err}");
                }
            }
            return;
        }
        // Both near-field paths are down and the hard countdown expired.
        self.deep_sleep.store(true, Ordering::SeqCst);
        *self
            .sleep_deadline
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        log_info!("iroh", "5-minute countdown expired; entering deep sleep");
        self.disconnect_iroh().await;
        self.release_iroh_transport("5-minute countdown expired")
            .await;
        self.refresh_channel();
    }

    /// Explicit share routes ("Iroh 远程发送") may override the near-field
    /// policy for the duration of one transfer.
    async fn force_iroh_conn_for_share(self: &Arc<Self>) -> Result<Arc<dyn ConnectionHandle>> {
        self.iroh_share_override.fetch_add(1, Ordering::SeqCst);
        self.deep_sleep.store(false, Ordering::SeqCst);
        *self
            .sleep_deadline
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        let result = async {
            if self.ensure_iroh_transport().await?.is_none() {
                return Err(CoreError::Transport(
                    "iroh is unavailable for explicit share".into(),
                ));
            }
            if let Ok(conn) = self.active_conn() {
                return Ok(conn);
            }
            self.trigger_iroh_reconnect();
            self.reconnect().await?;
            self.active_conn()
        }
        .await;
        if result.is_err() {
            self.finish_iroh_share();
        }
        result
    }

    fn finish_iroh_share(&self) {
        if self.iroh_share_override.load(Ordering::SeqCst) == 0 {
            return;
        }
        let previous = self.iroh_share_override.fetch_sub(1, Ordering::SeqCst);
        if previous <= 1 {
            self.schedule_policy();
        }
    }

    fn lan_role_preferred(&self, peer: NodeId, role: WfdRole) -> bool {
        let local_first = self.local_id().to_string() <= peer.to_string();
        (local_first && role == WfdRole::Client) || (!local_first && role == WfdRole::Host)
    }

    /// 新链路能否接管现有槽位：不同对端或旧链路已失效时直接接管；同一
    /// 对端已有健康链路时，只有角色严格更优的新链路才能替换。双端按同一
    /// 节点 ID 字典序结论一致，因此不会出现一端留旧、另一端留新的互踢。
    fn lan_new_link_wins(&self, existing: &LanLink, peer: NodeId, role: WfdRole) -> bool {
        if existing.peer != peer || !self.lan_link_usable(existing) {
            return true;
        }
        let new_preferred = self.lan_role_preferred(peer, role);
        let old_preferred = self.lan_role_preferred(peer, existing.role);
        new_preferred && !old_preferred
    }

    fn admit_lan_link(&self, peer: NodeId, role: WfdRole) -> bool {
        let slot = self.lan_lock();
        let Some(existing) = slot.as_ref() else {
            return true;
        };
        if self.lan_new_link_wins(existing, peer, role) {
            if existing.peer == peer && self.lan_link_usable(existing) {
                log_info!(
                    "lan",
                    "preferred LAN link to {} takes over from role={:?} (new role={:?})",
                    peer,
                    existing.role,
                    role
                );
            }
            true
        } else {
            log_info!(
                "lan",
                "keeping healthy LAN link to {}; rejecting duplicate (role={:?}, preferred={})",
                peer,
                role,
                self.lan_role_preferred(peer, role)
            );
            false
        }
    }

    fn ensure_lan_peer(&self, peer: NodeId) {
        let name = self
            .trust
            .peers()
            .into_iter()
            .find(|p| p.node_id == peer.to_string())
            .map(|p| p.device_name)
            .unwrap_or_else(|| "设备".to_string());
        let mut state = self.lock_state();
        let same = state
            .peer
            .as_ref()
            .map(|p| p.node_id == peer.to_string())
            .unwrap_or(false);
        if same {
            if let Some(current) = state.peer.as_mut() {
                current.channel = ChannelKind::LocalLan;
                current.channel_label = ChannelKind::LocalLan.label().to_string();
                current.online = true;
            }
            return;
        }
        state.peer = Some(PeerSnapshot {
            node_id: peer.to_string(),
            device_name: name,
            online: true,
            channel: ChannelKind::LocalLan,
            channel_label: ChannelKind::LocalLan.label().to_string(),
        });
    }

    /// Installs one authenticated LAN TCP tunnel. Duplicate connections are
    /// resolved deterministically: the side with the smaller node id keeps the
    /// connection it dialled, but if only the other direction arrives it is
    /// still accepted so either side can recover a failed dial. 已有健康链路
    /// 时绝不因重复拨号而拆掉连接；合法替换时先装新链路再关旧链路，旧链路
    /// 的退出回调因 generation 不匹配而被忽略。
    fn spawn_lan_transport(
        self: &Arc<Self>,
        stream: TcpStream,
        peer: NodeId,
        role: WfdRole,
    ) -> bool {
        if !self.admit_lan_link(peer, role) {
            return false;
        }
        let master = match crate::transport::ble_link::derive_lan_key(
            &self.identity_secret,
            &self.local_id(),
            &peer,
        ) {
            Ok(master) => master,
            Err(err) => {
                log_warn!("lan", "LAN key derivation failed: {err}");
                return false;
            }
        };
        let (bytes_tx, mut bytes_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        let sink_tx = bytes_tx.clone();
        let sink: Arc<dyn Fn(Vec<u8>) + Send + Sync> = Arc::new(move |bytes| {
            let _ = sink_tx.send(bytes);
        });
        let conn = WfdConnection::new_with_channel(
            role,
            self.local_id(),
            peer,
            &master,
            lan::LAN_TOKEN,
            sink,
            ChannelKind::LocalLan,
        );
        let dyn_conn: Arc<dyn ConnectionHandle> = conn.clone();
        let generation = self.lan_next_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let (shutdown_tx, _) = tokio::sync::watch::channel(false);
        let replaced = {
            let mut slot = self.lan_lock();
            // 在槽位锁内再次仲裁，保证并发安装时只有合法链路进入槽位。
            if let Some(existing) = slot.as_ref() {
                if !self.lan_new_link_wins(existing, peer, role) {
                    log_info!(
                        "lan",
                        "keeping healthy LAN link to {}; rejecting duplicate (role={:?}, preferred={})",
                        peer,
                        role,
                        self.lan_role_preferred(peer, role)
                    );
                    return false;
                }
            }
            let replaced_usable = slot
                .as_ref()
                .is_some_and(|existing| self.lan_link_usable(existing));
            self.lan_last_ok_ms.store(now_ms(), Ordering::Relaxed);
            if replaced_usable {
                // 新链路握手完成前保留重连宽限，避免替换瞬间状态落到蓝牙。
                self.lan_reacquire_until_ms.store(
                    now_ms() + LAN_REACQUIRE_GRACE.as_millis() as u64,
                    Ordering::Relaxed,
                );
            } else {
                self.lan_reacquire_until_ms.store(0, Ordering::Relaxed);
            }
            slot.replace(LanLink {
                conn: dyn_conn.clone(),
                peer,
                role,
                generation,
                shutdown: shutdown_tx.clone(),
            })
        };
        // 新链路已进入槽位后再关闭旧链路；旧链路的读任务/接收任务退出时
        // 会因 generation 与连接身份不匹配而被忽略，不会降级路由。
        if let Some(old) = replaced {
            let _ = old.shutdown.send(true);
            old.conn.close("replaced by new LAN link");
        }
        self.ensure_lan_peer(peer);
        // Send the fresh v2 Hello only after the participant is installed in
        // the slot; the reader task is already fed by the TCP socket and may
        // deliver the peer's Hello before or after this sends ours.
        conn.start_handshake();
        self.start_receiver(dyn_conn.clone(), false);
        self.notify_peer_state();
        let core = Arc::clone(self);
        self.runtime.spawn(async move {
            core.apply_policy().await;
            core.wake_iroh_reconnect();
        });

        let (mut reader, mut writer) = stream.into_split();
        drop(bytes_tx);
        let mut writer_shutdown = shutdown_tx.subscribe();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = writer_shutdown.changed() => break,
                    item = bytes_rx.recv() => match item {
                        Some(bytes) => {
                            if writer.write_all(&bytes).await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    },
                }
            }
            let _ = writer.shutdown().await;
        });
        let reader_conn = conn.clone();
        let mut reader_shutdown = shutdown_tx.subscribe();
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let read = tokio::select! {
                    _ = reader_shutdown.changed() => break,
                    result = timeout(LAN_READ_TIMEOUT, reader.read(&mut buf)) => result,
                };
                match read {
                    Ok(Ok(0)) => break,
                    Ok(Ok(n)) => {
                        if reader_conn.feed(&buf[..n]).is_err() {
                            break;
                        }
                    }
                    Ok(Err(_)) => break,
                    Err(_) => {
                        log_warn!("lan", "LAN link read timed out; detaching half-open tunnel");
                        break;
                    }
                }
            }
            reader_conn.mark_offline();
            drop(reader_conn);
            if let Some(core) = weak.upgrade() {
                core.detach_lan_link(&dyn_conn, generation);
            }
        });
        true
    }

    /// 旧链路退出入口：只有 generation 与当前槽位一致且是同一连接身份时
    /// 才清理状态；被替换的旧连接退出不得影响新链路或把路由降级回蓝牙。
    fn detach_lan_link(&self, conn: &Arc<dyn ConnectionHandle>, generation: u64) {
        let removed = {
            let mut slot = self.lan_lock();
            let matches = slot.as_ref().is_some_and(|link| {
                link.generation == generation && Arc::ptr_eq(&link.conn, conn)
            });
            if matches {
                self.lan_last_ok_ms.store(0, Ordering::Relaxed);
                slot.take()
            } else {
                None
            }
        };
        let Some(old) = removed else {
            return;
        };
        let _ = old.shutdown.send(true);
        old.conn.close("LAN link lost");
        log_info!(
            "lan",
            "LAN link lost (generation {generation}); near-field policy re-evaluated"
        );
        let grace = !self.is_shutdown() && self.has_trusted_lan_target();
        if grace {
            self.lan_reacquire_until_ms.store(
                now_ms() + LAN_REACQUIRE_GRACE.as_millis() as u64,
                Ordering::Relaxed,
            );
        }
        self.notify_peer_state();
        if let Some(core) = self.self_arc() {
            let policy_core = Arc::clone(&core);
            self.runtime.spawn(async move {
                policy_core.apply_policy().await;
                policy_core.wake_iroh_reconnect();
            });
            if grace {
                let weak = Arc::downgrade(&core);
                self.runtime.spawn(async move {
                    tokio::time::sleep(LAN_REACQUIRE_GRACE + Duration::from_millis(50)).await;
                    if let Some(core) = weak.upgrade() {
                        core.notify_peer_state();
                        core.refresh_channel();
                    }
                });
            }
        }
    }

    fn detach_lan_conn(&self, conn: &Arc<dyn ConnectionHandle>) {
        let generation = {
            let slot = self.lan_lock();
            slot.as_ref()
                .filter(|link| Arc::ptr_eq(&link.conn, conn))
                .map(|link| link.generation)
        };
        let Some(generation) = generation else {
            return;
        };
        self.detach_lan_link(conn, generation);
    }

    pub fn local_id(&self) -> NodeId {
        self.node_id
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
        self.send_reachability_over_nearby();
        Ok(())
    }

    pub fn channel(&self) -> ChannelKind {
        let bt_ready = self.bt_ready();
        let (wfd_active, ble_active) = {
            let nearby = self.lock_nearby();
            (
                nearby.wifi_direct_active(),
                nearby.ble_connected() || bt_ready,
            )
        };
        if wfd_active {
            return ChannelKind::WifiDirect;
        }
        if self.lan_online() {
            return ChannelKind::LocalLan;
        }
        if ble_active {
            return ChannelKind::Bluetooth;
        }
        let state = self.lock_state();
        if let Some(session) = state.session.as_ref().filter(|session| session.conn.is_online()) {
            // 实时读取 Iroh 当前选中路径，避免沿用可能滞后的状态缓存。
            let live = session.conn.channel();
            if live != ChannelKind::Standby {
                return match live {
                    ChannelKind::Lan | ChannelKind::LocalLan => ChannelKind::LocalLan,
                    other => other,
                };
            }
        }
        if state.session.as_ref().is_some_and(|session| session.conn.is_online())
        {
            return match state.channel {
                ChannelKind::Lan | ChannelKind::LocalLan => ChannelKind::LocalLan,
                other => other,
            };
        }
        ChannelKind::Standby
    }

    pub fn relay_url(&self) -> Option<String> {
        // Refresh on demand: the home relay is often selected only after the
        // endpoint has been bound, so a bind-time cache can be stale (None).
        if let Some(transport) = self.transport_snapshot() {
            if let Some(fresh) = transport.relay_url() {
                let mut cache = self
                    .relay_url_cached
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if cache.as_deref() != Some(fresh.as_str()) {
                    log_info!("iroh", "relay cache refreshed: {fresh}");
                    *cache = Some(fresh.clone());
                }
                return Some(fresh);
            }
        }
        self.relay_url_cached
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn export_logs(&self) -> String {
        logging::export_logs()
    }

    pub fn peers(&self) -> Vec<PeerSnapshot> {
        let snapshot = self.peer_snapshot();
        snapshot.into_iter().collect()
    }

    pub fn peer_snapshot(&self) -> Option<PeerSnapshot> {
        // Take one coherent nearby sample and pass it through to every derived
        // field; never re-lock the router halfway through building a peer.
        let nearby = NearbyStatusSample::capture(self);
        let local_lan_online = self.lan_online();
        let state = self.lock_state();
        self.peer_snapshot_locked(&state, nearby, local_lan_online)
    }

    pub fn status(&self) -> StatusSnapshot {
        // Atomic sampling: BLE / Wi-Fi Direct / selected channel / nearby_state
        // all come from this one router lock acquisition. The state lock is
        // taken afterwards and the same sample is reused for the peer view.
        let nearby = NearbyStatusSample::capture(self);
        let local_lan_online = self.lan_online();
        let state = self.lock_state();
        let peer = self.peer_snapshot_locked(&state, nearby, local_lan_online);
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
            ble_connected: nearby.ble_connected,
            wifi_direct_active: nearby.wifi_direct_active,
            local_lan_online,
            nearby_state: nearby.state_label().to_string(),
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
        self.prepare_high_speed_channel_inner(false)
    }

    /// Explicit "Wi-Fi Direct" share: start the direct link even while the LAN
    /// control path is online.
    pub fn prepare_high_speed_channel_forced(&self) -> bool {
        self.prepare_high_speed_channel_inner(true)
    }

    fn prepare_high_speed_channel_inner(&self, force: bool) -> bool {
        let was_idle = !self.wifi_direct_starting() && !self.wifi_direct_active();
        let host = self.wifi_direct_host_mode();
        let prepared = self.prepare_high_speed_local(host, force);
        if prepared {
            self.record_nearby_activity();
        }
        // Android hosts the group locally. The Windows client asks the peer to
        // host over the best control channel only when this request was for a
        // new session (never echo a Prepare that caused us to host).
        if prepared && was_idle && !host {
            self.request_wifi_direct_prepare();
        }
        prepared
    }

    /// True when this device creates the Wi-Fi Direct group (Android).
    pub fn wifi_direct_host_mode(&self) -> bool {
        self.wifi_direct_host_mode.load(Ordering::SeqCst)
    }

    /// Configures whether this process hosts the Wi-Fi Direct group or joins
    /// the peer's group. The phone owns group creation so it can request 5 GHz.
    pub fn set_wifi_direct_host_mode(&self, host: bool) {
        self.wifi_direct_host_mode.store(host, Ordering::SeqCst);
        log_info!("nearby", "Wi-Fi Direct host mode: {host}");
    }

    fn prepare_high_speed_local(&self, allow_host: bool, force: bool) -> bool {
        let now = Instant::now();
        let bt_ready = self.bt_ready();
        let (prepared, actions) = {
            let mut nearby = self.lock_nearby();
            if bt_ready && !nearby.ble_connected() {
                nearby.on_event(RouterEvent::BleConnected, now);
            }
            let prepared = if force {
                nearby.prepare_high_speed_forced(now)
            } else {
                nearby.prepare_high_speed(now)
            };
            (prepared, nearby.drain_actions())
        };
        self.apply_nearby_actions_with(actions, allow_host);
        prepared
    }

    /// Marks the router as joining an offer without asking the local host to
    /// advertise another group.
    fn note_wifi_direct_offer_local(&self) -> bool {
        let now = Instant::now();
        let live_iroh = self.control_conn().ok().map(|conn| conn.channel());
        let (prepared, actions) = {
            let mut nearby = self.lock_nearby();
            if let Some(channel) = live_iroh {
                if nearby.iroh_channel() == ChannelKind::Standby {
                    nearby.on_event(RouterEvent::IrohChannel(channel), now);
                }
            }
            let prepared = nearby.note_wifi_direct_offer(now);
            (prepared, nearby.drain_actions())
        };
        self.apply_nearby_actions_with(actions, false);
        if prepared {
            self.record_nearby_activity();
        }
        prepared
    }

    /// Asks the peer to publish an advertisement. Prefers the dedicated LAN
    /// link, then Bluetooth, then iroh.
    fn request_wifi_direct_prepare(&self) {
        let active = self.lock_nearby().wifi_direct_active();
        if active {
            return;
        }
        let mut signal = WfdSignal::new(WfdSignalKind::Prepare).with_msg_id(new_msg_id());
        signal.request_id = self.next_wfd_request_id();
        if self.send_wfd_on_lan(&signal) {
            return;
        }
        if self.bt_ready() && self.send_wfd_json(&signal) {
            return;
        }
        if self.nearby_ready() {
            self.nearby_send_json(serde_json::json!({ "t": "prepare" }));
            return;
        }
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
        // Publishing credentials makes this Offer the pending attach permit.
        // The first successful attach consumes it; idle/failure clears it so a
        // later stale socket cannot revive a reclaimed radio.
        self.remember_pending_wfd_offer(offer);
        let signal = WfdSignal::new(WfdSignalKind::Offer)
            .with_offer(offer)
            .with_msg_id(new_msg_id());
        if self.send_wfd_on_lan(&signal) {
            return true;
        }
        if self.bt_ready() && self.nearby_send_offer(offer) {
            return true;
        }
        if self.nearby_ready() && self.nearby_send_offer(offer) {
            return true;
        }
        self.spawn_control_signal(signal)
    }

    /// Sends one Wi-Fi Direct control signal to the peer (dedicated LAN first,
    /// then Bluetooth, then iroh). `reason` is carried for `Abort`.
    pub fn send_wfd_signal(&self, kind: WfdSignalKind, reason: Option<String>) {
        let mut signal = WfdSignal::new(kind).with_msg_id(new_msg_id());
        if let Some(reason) = reason {
            signal = signal.with_reason(reason);
        }
        if self.send_wfd_on_lan(&signal) {
            return;
        }
        if self.bt_ready() && self.send_wfd_json(&signal) {
            return;
        }
        self.spawn_control_signal(signal);
    }

    fn control_conn(&self) -> Result<Arc<dyn ConnectionHandle>> {
        if let Some(conn) = self.live_lan_conn() {
            return Ok(conn);
        }
        self.active_conn()
    }

    /// Sends a WFD signal over the dedicated LAN link when it is live. This is
    /// the lowest-latency credential path and needs no Bluetooth or relay.
    fn send_wfd_on_lan(&self, signal: &WfdSignal) -> bool {
        let Some(conn) = self.live_lan_conn() else {
            return false;
        };
        let weak = {
            let slot = self.self_ref.lock().unwrap_or_else(|e| e.into_inner());
            Weak::clone(&slot)
        };
        let Some(strong) = weak.upgrade() else {
            return false;
        };
        let signal = signal.clone();
        self.runtime.spawn(async move {
            let payload = match serde_json::to_vec(&signal) {
                Ok(payload) => payload,
                Err(err) => {
                    log_warn!("nearby", "WFD signal encode failed: {err}");
                    return;
                }
            };
            // If the LAN link drops between the priority check and the write,
            // fall back to the same delivery path used by control messages.
            if let Err(err) = send_message(&conn, MsgKind::WifiDirectSignal, &payload).await {
                log_debug!("nearby", "WFD signal over LAN failed: {err}");
                if let Err(err) = strong.send_control_signal(signal).await {
                    log_debug!("nearby", "WFD signal fallback failed: {err}");
                }
            }
        });
        true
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
        if strong.control_conn().is_err() {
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
        let conn = self.control_conn()?;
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
                if self.prepare_high_speed_local(true, true) {
                    if !was_idle {
                        if let Some(cb) = self.callbacks() {
                            cb.on_wifi_direct_prepare();
                        }
                    }
                }
            }
            WfdSignalKind::Offer => {
                let Some(offer) = signal.offer.as_ref() else {
                    log_warn!("nearby", "WFD offer signal without credentials");
                    return;
                };
                match offer.to_offer(now_ms()) {
                    Ok(offer) => {
                        if !self.admit_wfd_offer(&offer, &signal.msg_id) {
                            log_debug!("nearby", "duplicate WFD offer ignored (msg_id/token)");
                            return;
                        }
                        self.note_wifi_direct_offer_local();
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
        if !msg_id.is_empty() && !self.msg_deduper.admit_internal(&format!("wfd:{msg_id}")) {
            return false;
        }
        if !self
            .msg_deduper
            .admit_internal(&format!("offer:{}", offer.token))
        {
            return false;
        }
        // The deduper accepted a fresh Offer: it is now the only credential
        // allowed to authorise a late attach after the setup timer expires.
        // A duplicate/expired offer above deliberately leaves it untouched.
        self.remember_pending_wfd_offer(offer);
        true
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
        self.schedule_policy();
    }

    /// Updates the local router failure state without notifying the peer,
    /// preventing `Abort` ping-pong loops across endpoints.
    pub fn fail_wifi_direct_local(&self, reason: impl Into<String>) {
        let reason = reason.into();
        let actions = {
            let mut nearby = self.lock_nearby();
            nearby.on_event(RouterEvent::WifiDirectFailed(reason), Instant::now());
            nearby.drain_actions()
        };
        self.apply_nearby_actions(actions);
        // Router failure and the real slot must agree: never leave an orphan
        // Wi-Fi Direct socket once the router has fallen back to Off.
        let _ = self.discard_wfd_slot_and_pending("wifi-direct failed");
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
        self.remember_pending_wfd_offer(&offer);
        Ok(offer)
    }

    /// Updates the cached host offer after fallback port / virtual adapter IP resolution.
    pub fn update_wifi_direct_offer(&self, offer: &WifiDirectOffer) {
        *self.nearby_offer.lock().unwrap_or_else(|e| e.into_inner()) = Some(offer.clone());
        self.remember_pending_wfd_offer(offer);
    }

    pub fn wifi_direct_offer(&self) -> Option<WifiDirectOffer> {
        self.nearby_offer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn clear_wifi_direct_offer(&self) {
        *self.nearby_offer.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.clear_pending_wfd_offer();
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
        *self.nearby_link.lock().unwrap_or_else(|e| e.into_inner()) = Some(link);
        // 握手（含主机 proof 验证与本端 trust 校验）完成前不得宣称已连接。
        let packets = out.clone();
        for packet in &packets {
            self.emit_nearby_chunk(packet.clone());
        }
        Ok(out)
    }

    /// Feeds one GATT packet and applies any completed control message.
    pub fn nearby_receive(&self, packet: &[u8]) -> Result<Vec<Vec<u8>>> {
        let trust = &self.trust;
        let result = {
            let mut slot = self.nearby_link.lock().unwrap_or_else(|e| e.into_inner());
            let link = slot
                .as_mut()
                .ok_or_else(|| CoreError::protocol("BLE link is not attached"))?;
            link.receive_authorized(packet, |peer| trust.is_trusted(peer))
        };
        let (rx, out) = result?;
        if rx.became_ready {
            let peer = self
                .nearby_link
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .and_then(|link| link.peer());
            match peer {
                Some(peer) if trust.is_trusted(&peer) => {
                    self.ensure_nearby_peer(peer);
                    self.set_ble_connected(true);
                    log_info!("nearby", "BLE control link authenticated");
                    // A file card may have warmed the access point before the phone
                    // connected. Deliver that pending offer as soon as BLE is ready.
                    if let Some(offer) = self.wifi_direct_offer() {
                        self.nearby_send_offer(&offer);
                    }
                }
                _ => {
                    if let Some(link) = self
                        .nearby_link
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_mut()
                    {
                        link.reset();
                    }
                    self.set_ble_connected(false);
                    return Err(CoreError::Unauthorized(
                        "BLE peer is not paired".into(),
                    ));
                }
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
        self.wfd_force_reset();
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
        let local: NodeId = self.local_id();
        let mut link = BtLink::new(local, self.identity_secret, mtu as usize);
        let mut initial = Vec::new();
        if let Some(ref hint) = peer_hint {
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
        }
        // 静默替换旧链路：不能发出 `false` 状态回调，否则宿主在重连期间刚绑定的
        // 新 socket 会被旧会话的 detach 回调误关。
        self.bt_drop_current_link();
        *self.bt_link.lock().unwrap_or_else(|e| e.into_inner()) = Some(link);
        self.bt_rx_seq.store(0, Ordering::Relaxed);
        self.bt_last_rx_ms.store(now_ms(), Ordering::Relaxed);
        // 客户端只发送了 hello，必须等待主机回复 proof 校验通过后才在
        // `bt_feed` 中置为 ready、启动数据隧道并上报在线状态。
        Ok(initial)
    }

    /// Feeds raw RFCOMM bytes (any chunk size) and dispatches every completed
    /// encrypted payload. Outgoing wire bytes leave through
    /// `on_bluetooth_bytes`.
    pub fn bt_feed(&self, bytes: Vec<u8>) -> Result<()> {
        if !bytes.is_empty() {
            self.bt_last_rx_ms.store(now_ms(), Ordering::Relaxed);
            self.bt_rx_seq.fetch_add(1, Ordering::Relaxed);
        }
        let trust = &self.trust;
        let feed_result = {
            let mut slot = self.bt_link.lock().unwrap_or_else(|e| e.into_inner());
            match slot.as_mut() {
                None => Err(CoreError::protocol("Bluetooth link is not attached")),
                Some(link) => {
                    let was_ready = link.is_ready();
                    link.feed_authorized(&bytes, |peer| trust.is_trusted(peer))
                        .map(|(out, payloads)| {
                            (
                                out,
                                payloads,
                                !was_ready && link.is_ready(),
                                link.peer(),
                                link.session_key(),
                                link.is_client(),
                            )
                        })
                }
            }
        };
        let (out, payloads, became_ready, peer, session_key, is_client) = match feed_result {
            Ok(values) => values,
            Err(err) => {
                if matches!(err, CoreError::Unauthorized(_)) {
                    log_warn!("nearby", "rejected unauthorized Bluetooth handshake");
                    self.bt_detach();
                }
                return Err(err);
            }
        };
        if became_ready {
            // The encrypted link proves the session key, not that this device is
            // still in the local trust store. A stale reconnect can finish its
            // handshake after the peer was forgotten or the store was changed on
            // another host path. Never publish it as an online trusted peer or
            // start a data tunnel until that local check passes.
            if peer.is_some_and(|node_id| !trust.is_trusted(&node_id)) {
                log_warn!(
                    "nearby",
                    "rejected authenticated Bluetooth link from untrusted peer"
                );
                self.bt_detach();
                return Err(CoreError::Unauthorized(
                    "Bluetooth peer is not paired".into(),
                ));
            }
        }
        self.record_tx(out.len() as u64);
        self.emit_bluetooth_bytes(out);
        let outbound_failed = self.bt_io_failed.swap(false, Ordering::SeqCst);
        if became_ready {
            if outbound_failed {
                log_warn!("nearby", "Bluetooth host write failed during handshake; detaching");
                self.bt_detach();
                return Err(CoreError::transport(
                    "Bluetooth host write failed during handshake",
                ));
            }
            if let (Some(key), Some(peer)) = (session_key, peer) {
                let role = if is_client {
                    WfdRole::Client
                } else {
                    WfdRole::Host
                };
                self.start_bt_tunnel(role, key, peer);
            }
            if let Some(peer) = peer {
                self.ensure_nearby_peer(peer);
            }
            self.set_ble_connected(true);
            self.emit_bluetooth_state(true);
            self.notify_peer_state();
            if is_client {
                log_info!("nearby", "Bluetooth control link authenticated (client)");
            } else {
                log_info!("nearby", "Bluetooth control link authenticated");
            }
            // Push our display name so the peer can rename us in its trust store.
            self.send_reachability_over_nearby();
            // A file card may have warmed the access point before the phone
            // connected. Deliver that pending offer as soon as the link is up.
            if let Some(offer) = self.wifi_direct_offer() {
                self.nearby_send_offer(&offer);
            }
            self.schedule_policy();
        }
        for payload in payloads {
            if payload.starts_with(b"AWF1") {
                // Inbound tunnel frames include the peer's handshake Hello,
                // which arrives while the tunnel is not authenticated yet.
                // Routing through `is_online()` here would drop that Hello
                // forever and leave open_bi() waiting on a handshake that can
                // never complete.
                if let Some(tunnel) = self.installed_bt_tunnel() {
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
        if outbound_failed {
            log_warn!("nearby", "Bluetooth host write failed; detaching half-open link");
            self.bt_detach();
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
            self.local_id(),
            peer,
            &session_key,
            "airloom-bt-tunnel",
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
        // The tunnel slot now owns this participant; start the fresh v2
        // handshake before any application stream may use it.
        conn.start_handshake();
        strong.start_receiver(conn, false);
    }

    /// Drops the RFCOMM link, switches SmartRouter immediately (without
    /// disturbing any active iroh session or ReconnectTarget), and triggers an
    /// iroh reconnect probe if iroh is currently offline.
    /// 宿主在蓝牙 socket 写入失败时通知核心，使后续发送立即降级并剔除假在线。
    pub fn bt_note_io_failure(&self) {
        self.bt_io_failed.store(true, Ordering::SeqCst);
    }

    /// 蓝牙保活与假在线剔除：空闲发送 ping，长时间无任何入站字节则 detach。
    fn tick_bluetooth(&self) {
        if !self.bt_attached() {
            return;
        }
        if self.bt_io_failed.swap(false, Ordering::SeqCst) {
            log_warn!("nearby", "Bluetooth host write failed; detaching half-open link");
            self.bt_detach();
            return;
        }
        let now = now_ms();
        let last_rx = self.bt_last_rx_ms.load(Ordering::Relaxed);
        if last_rx == 0 || now.saturating_sub(last_rx) >= BT_KEEPALIVE_TIMEOUT_MS {
            log_warn!(
                "nearby",
                "Bluetooth keepalive timeout ({} ms without inbound bytes); detaching stale link",
                now.saturating_sub(last_rx)
            );
            self.bt_detach();
            return;
        }
        if self.bt_ready()
            && now.saturating_sub(last_rx) >= BT_KEEPALIVE_IDLE_MS
            && now.saturating_sub(self.bt_ping_sent_ms.load(Ordering::Relaxed))
                >= BT_KEEPALIVE_IDLE_MS
        {
            self.bt_ping_sent_ms.store(now, Ordering::Relaxed);
            let _ = self.nearby_send_json(serde_json::json!({ "t": "ping" }));
        }
    }

    fn bt_drop_current_link(&self) {
        self.bt_session_id.fetch_add(1, Ordering::SeqCst);
        self.clear_pending_bt_acks();
        self.bt_last_rx_ms.store(0, Ordering::Relaxed);
        self.bt_ping_sent_ms.store(0, Ordering::Relaxed);
        self.bt_io_failed.store(false, Ordering::SeqCst);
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
    }

    pub fn bt_detach(&self) {
        self.bt_drop_current_link();
        // Keep SmartRouter aligned with the live iroh session (if any) before
        // dropping BLE so the switch to iroh happens with zero delay.
        if let Ok(conn) = self.active_conn() {
            self.on_iroh_channel(conn.channel());
        }
        self.set_ble_connected(false);
        self.emit_bluetooth_state(false);
        self.notify_peer_state();
        if !self.is_shutdown() && self.active_conn().is_err() {
            self.schedule_policy();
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

    fn wfd_lock(&self) -> std::sync::MutexGuard<'_, WfdState> {
        self.wfd.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Arms the one pending Offer credential that may authorise a late attach.
    fn remember_pending_wfd_offer(&self, offer: &WifiDirectOffer) {
        self.wfd_lock().pending_offer = Some(WfdPendingOffer {
            token: offer.token.clone(),
            expires_ms: offer.expires_ms,
        });
    }

    fn clear_pending_wfd_offer(&self) {
        self.wfd_lock().pending_offer = None;
    }

    /// Atomically removes the installed slot and the pending Offer. The caller
    /// closes the returned connection outside the slot lock.
    fn take_wfd_slot_and_pending(&self) -> (Option<WfdSlotConn>, bool) {
        let mut slot = self.wfd_lock();
        let pending = slot.pending_offer.take();
        (slot.current.take(), pending.is_some())
    }

    /// Drops the real slot and pending Offer, closing the socket if any.
    fn discard_wfd_slot_and_pending(&self, reason: &str) -> bool {
        let (slot, _) = self.take_wfd_slot_and_pending();
        let had_slot = slot.is_some();
        if let Some(slot) = slot {
            slot.conn.close(reason);
        }
        had_slot
    }

    /// Applies the router side of an explicit close/reset. `WifiDirectStopped`
    /// emits no `StopWifiDirect` action, so this never calls back into platform
    /// radio teardown synchronously.
    fn finish_wfd_release(&self) {
        let actions = {
            let mut nearby = self.lock_nearby();
            nearby.on_event(RouterEvent::WifiDirectStopped, Instant::now());
            nearby.drain_actions()
        };
        self.apply_nearby_actions(actions);
        self.notify_peer_state();
        self.schedule_policy();
    }

    /// Attaches the Wi-Fi Direct tunnel after the platform exchanged the
    /// one-time token. `host` selects the directional frame keys. Returns the
    /// monotonically increasing generation that every subsequent feed / EOF /
    /// error for this socket must carry.
    ///
    /// A socket that arrives after the router's 20s setup timer went `Off` is
    /// admitted only while a matching, unexpired pending Offer exists (or when
    /// replacing an already-Ready connection). Without one the connection is
    /// closed immediately and no receiver task is spawned.
    ///
    /// Phase 1: the GATT link is optional. When it is absent the tunnel key is
    /// derived from the one-time token, which only ever travelled over an
    /// authenticated channel (iroh QUIC or the BLE-encrypted control link).
    pub fn wfd_attach(self: &Arc<Self>, token: &str, host: bool) -> Result<u64> {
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
        let local_id = self.local_id();
        let conn = WfdConnection::new(role, local_id, peer, &key, token, sink);

        let now = Instant::now();
        let wall_now = now_ms();
        // The slot lock serializes generation assignment, Offer consumption and
        // the router Ready transition against stale feeds/detaches.
        let mut slot_guard = self.wfd_lock();
        let Some(generation) = slot_guard.next_generation.checked_add(1) else {
            drop(slot_guard);
            conn.close("Wi-Fi Direct generation exhausted");
            return Err(CoreError::protocol(
                "Wi-Fi Direct generation space exhausted",
            ));
        };
        let pending_valid = slot_guard
            .pending_offer
            .as_ref()
            .is_some_and(|offer| offer.is_valid_for(token, wall_now));
        let pending_expired = slot_guard.pending_offer.is_some() && !pending_valid;
        let allowed = {
            let mut nearby = self.lock_nearby();
            let ready = nearby.wifi_direct_active();
            let starting = nearby.wifi_direct_starting();
            // Ready accepts a normal replacement. A tracked pending Offer must
            // still be valid even if the router has not ticked to Off yet. A
            // Starting setup without any tracked local Offer stays compatible
            // with platforms that attach directly. Off requires the Offer.
            let admissible = ready || pending_valid || (starting && !pending_expired);
            admissible && nearby.wifi_direct_attach_ready(now, pending_valid)
        };
        if !allowed {
            drop(slot_guard);
            conn.close("Wi-Fi Direct attach rejected: no valid pending offer");
            log_warn!(
                "nearby",
                "rejected late Wi-Fi Direct attach: no valid pending offer"
            );
            return Err(CoreError::protocol(
                "Wi-Fi Direct attach rejected: no valid pending offer",
            ));
        }
        slot_guard.next_generation = generation;
        // An Offer authorises exactly one attach; idle reclaim or a later
        // explicit failure must not let a stale socket revive it.
        slot_guard.pending_offer = None;
        let old = slot_guard.current.replace(WfdSlotConn {
            generation,
            conn: conn.clone(),
        });
        let actions = {
            let mut nearby = self.lock_nearby();
            nearby.drain_actions()
        };
        drop(slot_guard);

        if let Some(old) = old {
            old.conn.close("replaced by a new Wi-Fi Direct tunnel");
        }
        self.apply_nearby_actions(actions);
        // The generation slot is installed; now emit the fresh v2 Hello. The
        // peer cannot authenticate or open a stream until both Hellos verify.
        conn.start_handshake();
        // Every connection handle needs its own accept loop: incoming file and
        // directory requests arrive as streams on this tunnel, not on iroh.
        // Rejected late attaches return above and never reach this spawn.
        self.start_receiver(conn, false);
        // Tell the peer the tunnel is up so its 15s budget can end early.
        self.send_wfd_signal(WfdSignalKind::Ready, None);
        self.notify_peer_state();
        self.schedule_policy();
        log_info!(
            "nearby",
            "Wi-Fi Direct data tunnel attached ({}, generation {generation})",
            if host { "host" } else { "client" }
        );
        Ok(generation)
    }

    /// Feeds TCP bytes read by the platform from the WFD socket. Only an exact
    /// generation match touches the slot. Stale bytes are ignored completely
    /// (`Ok(false)`): no activity update, error or teardown of the current one.
    pub fn wfd_receive(&self, generation: u64, data: Vec<u8>) -> Result<bool> {
        let feed_result = {
            let slot = self.wfd_lock();
            let Some(current) = slot
                .current
                .as_ref()
                .filter(|current| current.generation == generation)
            else {
                return Ok(false);
            };
            let result = current.conn.feed(&data);
            if result.is_ok() {
                self.record_nearby_activity();
            }
            result
        };
        if let Err(err) = feed_result {
            log_warn!("nearby", "Wi-Fi Direct frame rejected: {err}");
            // Re-check under the lock: if a newer generation replaced this
            // socket while we were feeding, the old error must affect nothing.
            let removed = {
                let mut slot = self.wfd_lock();
                if slot
                    .current
                    .as_ref()
                    .is_some_and(|current| current.generation == generation)
                {
                    slot.pending_offer = None;
                    slot.current.take()
                } else {
                    None
                }
            };
            if let Some(removed) = removed {
                let reason = format!("Wi-Fi Direct frame rejected: {err}");
                removed.conn.close(&reason);
                self.set_wifi_direct_failed(reason);
            }
            return Err(err);
        }
        Ok(true)
    }

    /// Closes the data tunnel only when `generation` is still current. A late
    /// EOF/error from an older socket returns false with no side effects.
    pub fn wfd_detach(&self, generation: u64) -> bool {
        let removed = {
            let mut slot = self.wfd_lock();
            if slot
                .current
                .as_ref()
                .is_some_and(|current| current.generation == generation)
            {
                slot.pending_offer = None;
                slot.current.take()
            } else {
                None
            }
        };
        let Some(removed) = removed else {
            return false;
        };
        removed.conn.close("wifi-direct closed");
        self.finish_wfd_release();
        true
    }

    /// Explicit local radio-off cleanup. This is NOT the platform socket-EOF
    /// path (which must use [`Self::wfd_detach`] with its generation): it
    /// force-clears the installed slot, any pending Offer and the router's WFD
    /// state. Returns true when an installed slot was removed. It never calls
    /// `on_wifi_direct_stop` synchronously.
    pub fn wfd_reset(&self) -> bool {
        let (slot, _) = self.take_wfd_slot_and_pending();
        let had_slot = slot.is_some();
        if let Some(slot) = slot {
            slot.conn.close("Wi-Fi Direct reset by local policy");
        }
        self.finish_wfd_release();
        had_slot
    }

    /// Internal force reset for shutdown/local policy, independent of FFI.
    pub fn wfd_force_reset(&self) {
        let _ = self.wfd_reset();
    }

    /// True while a real generation is installed and the router still agrees
    /// that Wi-Fi Direct is Ready. The installed connection may still be
    /// completing its authenticated v2 Hello handshake, so this reports slot
    /// ownership/lifecycle rather than `ConnectionHandle::is_online()` (which is
    /// intentionally false until keys are installed and is what gates sends).
    pub fn wfd_is_active(&self) -> bool {
        let installed = self
            .wfd_lock()
            .current
            .as_ref()
            .is_some_and(|current| !current.conn.is_closed());
        installed && self.lock_nearby().wifi_direct_active()
    }

    /// True while `generation` is still the installed, open Wi-Fi Direct
    /// connection and its largest per-stream unread receive queue has reached
    /// `watermark_bytes`. Stale, closed or zero-watermark queries return false
    /// immediately so platform reader threads can never wait on a dead tunnel.
    pub fn wfd_rx_backpressured(&self, generation: u64, watermark_bytes: u64) -> bool {
        if watermark_bytes == 0 {
            return false;
        }
        let conn = {
            let slot = self.wfd_lock();
            let Some(current) = slot
                .current
                .as_ref()
                .filter(|current| current.generation == generation)
            else {
                return false;
            };
            current.conn.clone()
        };
        !conn.is_closed() && conn.max_queued_rx_bytes() as u64 >= watermark_bytes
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
        let msg_id = new_msg_id();
        self.nearby_send_text_with_id(&msg_id, text)
    }

    /// Sends text with a caller-owned id so retries remain idempotent.
    pub fn nearby_send_text_with_id(&self, msg_id: &str, text: &str) -> bool {
        self.nearby_send_json(serde_json::json!({
            "t": "text",
            "msg_id": msg_id,
            "text": text,
        }))
    }

    /// Bluetooth fallback for the offline queue. The host already caps each
    /// JSON payload to one BLE message, so successful transmission is the
    /// confirmation; the receiver still dedupes by msg_id if the link retries.
    pub fn nearby_send_batch(&self, items: &[ClipboardBatchItem], final_chunk: bool) -> bool {
        let items: Vec<serde_json::Value> = items
            .iter()
            .map(|item| {
                serde_json::json!({
                    "msg_id": item.msg_id,
                    "text": item.text,
                })
            })
            .collect();
        self.nearby_send_json(serde_json::json!({
            "t": "batch",
            "items": items,
            "final_chunk": final_chunk,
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
            "icon_png": notification.icon_png.clone(),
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
        if self.bt_io_failed.swap(false, Ordering::SeqCst) {
            log_warn!("nearby", "Bluetooth host write failed; detaching half-open link");
            self.bt_detach();
            return false;
        }
        true
    }

    fn clear_pending_bt_acks(&self) {
        self.pending_bt_acks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    fn register_bt_ack(&self, ack_id: &str) -> tokio::sync::oneshot::Receiver<Vec<String>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.pending_bt_acks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(ack_id.to_string(), tx);
        rx
    }

    fn cancel_bt_ack(&self, ack_id: &str) {
        self.pending_bt_acks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(ack_id);
    }

    fn complete_bt_ack(&self, ack_id: &str, msg_ids: Vec<String>) {
        let sender = self
            .pending_bt_acks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(ack_id);
        if let Some(sender) = sender {
            let _ = sender.send(msg_ids);
        }
    }

    fn send_nearby_ack(&self, ack_id: &str, msg_ids: Vec<String>) {
        if ack_id.is_empty() && msg_ids.is_empty() {
            return;
        }
        let _ = self.nearby_send_json(serde_json::json!({
            "t": "ack",
            "ack_id": ack_id,
            "msg_ids": msg_ids,
        }));
    }

    fn handle_bt_ack_timeout(&self, session_id: u64, seq_before: u64) {
        if self.bt_session_id.load(Ordering::SeqCst) != session_id {
            return;
        }
        if self.bt_rx_seq.load(Ordering::Relaxed) != seq_before {
            return;
        }
        log_warn!(
            "nearby",
            "Bluetooth ack timed out with no inbound activity; detaching half-open link"
        );
        self.bt_detach();
    }

    async fn nearby_send_text_confirmed(&self, msg_id: &str, text: &str) -> bool {
        let ack_id = new_msg_id();
        let rx = self.register_bt_ack(&ack_id);
        let session_id = self.bt_session_id.load(Ordering::SeqCst);
        let seq_before = self.bt_rx_seq.load(Ordering::Relaxed);
        let sent = self.nearby_send_json(serde_json::json!({
            "t": "text",
            "msg_id": msg_id,
            "text": text,
            "ack_id": ack_id,
        }));
        if !sent {
            self.cancel_bt_ack(&ack_id);
            return false;
        }
        match timeout(BT_ACK_TIMEOUT, rx).await {
            Ok(Ok(ids)) => ids.iter().any(|id| id == msg_id),
            _ => {
                self.cancel_bt_ack(&ack_id);
                self.handle_bt_ack_timeout(session_id, seq_before);
                false
            }
        }
    }

    async fn nearby_send_batch_confirmed(
        &self,
        items: &[ClipboardBatchItem],
        final_chunk: bool,
    ) -> Option<Vec<String>> {
        let ack_id = new_msg_id();
        let rx = self.register_bt_ack(&ack_id);
        let session_id = self.bt_session_id.load(Ordering::SeqCst);
        let seq_before = self.bt_rx_seq.load(Ordering::Relaxed);
        let items: Vec<serde_json::Value> = items
            .iter()
            .map(|item| {
                serde_json::json!({
                    "msg_id": item.msg_id,
                    "text": item.text,
                })
            })
            .collect();
        let sent = self.nearby_send_json(serde_json::json!({
            "t": "batch",
            "ack_id": ack_id,
            "items": items,
            "final_chunk": final_chunk,
        }));
        if !sent {
            self.cancel_bt_ack(&ack_id);
            return None;
        }
        match timeout(BT_ACK_TIMEOUT, rx).await {
            Ok(Ok(ids)) => Some(ids),
            _ => {
                self.cancel_bt_ack(&ack_id);
                self.handle_bt_ack_timeout(session_id, seq_before);
                None
            }
        }
    }

    /// Pushes this node's display name and current `(relay_url, direct_addresses)`
    /// over an already-ready Bluetooth RFCOMM (or legacy BLE) link.
    pub fn sync_bt_reachability(&self) {
        self.send_reachability_over_nearby();
    }

    /// 通过已连接的蓝牙/近场信令发送 `{"t":"name", ..., "lan_addrs":[...]}`，
    /// 让对端立刻拿到本机最新的局域网点对点地址。
    fn send_reachability_over_nearby(&self) {
        let (relay_url, direct_addresses) = self.local_reachability();
        let value = serde_json::json!({
            "t": "name",
            "device_name": self.device_name(),
            "relay_url": relay_url,
            "direct_addresses": direct_addresses,
            "lan_addrs": self.local_lan_addrs(),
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

    fn current_nearby_peer(&self) -> Option<NodeId> {
        if let Some(peer) = self.current_bt_peer() {
            return Some(peer);
        }
        self.nearby_link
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
        // 兜底信任校验：任何控制载荷都必须来自仍在本地信任列表中的已认证对端。
        let peer = self.current_nearby_peer().ok_or_else(|| {
            CoreError::Unauthorized("nearby payload without an authenticated peer".into())
        })?;
        if !self.trust.is_trusted(&peer) {
            return Err(CoreError::Unauthorized(format!(
                "nearby peer {} is not paired",
                peer
            )));
        }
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
            "ack" => {
                let ack_id = value
                    .get("ack_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let msg_ids: Vec<String> = value
                    .get("msg_ids")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str())
                            .map(|s| s.to_string())
                            .collect()
                    })
                    .unwrap_or_default();
                if !ack_id.is_empty() {
                    self.complete_bt_ack(&ack_id, msg_ids);
                }
            }
            "text" => {
                let text = value
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let ack_id = value
                    .get("ack_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let ack_ids = if msg_id.is_empty() {
                    Vec::new()
                } else {
                    vec![msg_id.clone()]
                };
                if text.is_empty() {
                    self.send_nearby_ack(&ack_id, ack_ids);
                    return Ok(());
                }
                // 内容哈希仅用于抑制本端剪贴板回显，不用于丢弃新消息（只按 msg_id 去重）。
                self.clipboard.remember(clipboard_hash_text(&text));
                if !msg_id.is_empty() && !self.msg_deduper.admit(&msg_id) {
                    log_debug!("nearby", "duplicate Bluetooth text dropped ({msg_id})");
                    self.send_nearby_ack(&ack_id, ack_ids);
                    return Ok(());
                }
                if let Some(cb) = self.callbacks() {
                    cb.on_clipboard_text(text);
                }
                self.send_nearby_ack(&ack_id, ack_ids);
            }
            "batch" => {
                #[derive(serde::Deserialize)]
                struct NearbyBatchItem {
                    #[serde(default)]
                    msg_id: String,
                    #[serde(default)]
                    text: String,
                }
                #[derive(serde::Deserialize)]
                struct NearbyBatch {
                    #[serde(default)]
                    ack_id: String,
                    #[serde(default)]
                    items: Vec<NearbyBatchItem>,
                    #[serde(default = "default_true")]
                    final_chunk: bool,
                }
                fn default_true() -> bool {
                    true
                }
                let batch: NearbyBatch = serde_json::from_value(value)?;
                let mut texts = Vec::new();
                let mut acked = Vec::new();
                for item in batch.items {
                    if !item.msg_id.is_empty() {
                        acked.push(item.msg_id.clone());
                    }
                    if item.text.is_empty() {
                        continue;
                    }
                    self.clipboard.remember(clipboard_hash_text(&item.text));
                    if !item.msg_id.is_empty() && !self.msg_deduper.admit(&item.msg_id) {
                        continue;
                    }
                    texts.push(item.text);
                }
                if !texts.is_empty() || batch.final_chunk {
                    if let Some(cb) = self.callbacks() {
                        cb.on_clipboard_batch_chunk(texts, batch.final_chunk);
                    }
                }
                self.send_nearby_ack(&batch.ack_id, acked);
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
                if offer.is_expired(now_ms()) {
                    log_debug!("nearby", "expired Bluetooth WFD offer dropped");
                    return Ok(());
                }
                if !self.admit_wfd_offer(&offer, &msg_id) {
                    log_debug!("nearby", "duplicate Bluetooth WFD offer dropped");
                    return Ok(());
                }
                self.note_wifi_direct_offer_local();
                if let Some(cb) = self.callbacks() {
                    cb.on_wifi_direct_offer(offer);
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
                    msg_id,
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
                self.prepare_high_speed_local(true, true);
            }
            "name" => {
                // 蓝牙 RFCOMM 与旧版 BLE 信令共享同一载荷解析，二者都能更新。
                let Some(peer) = self.current_nearby_peer() else {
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
                let lan_addrs: Vec<String> = value
                    .get("lan_addrs")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str())
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty() && s.len() <= 64)
                            .take(32)
                            .collect()
                    })
                    .unwrap_or_default();
                if !lan_addrs.is_empty() && self.trust.set_lan_addrs(&peer, lan_addrs.clone()) {
                    log_info!(
                        "lan",
                        "peer {peer} advertised fresh LAN addresses: [{}]",
                        lan_addrs.join(", ")
                    );
                    self.lan_wake_notify.notify_waiters();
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
                        self.wake_iroh_reconnect();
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
        let now = Instant::now();
        // Reconcile the router's claimed WFD state with the real installed
        // generation before advancing any timers. This keeps an idle reclaim,
        // a stale Ready route and an orphan live socket from surviving a tick.
        //
        // A freshly attached v2 socket is not yet `is_online()`: that flag only
        // turns on after the encrypted Hello handshake. It is still alive,
        // however, so liveness here is `!is_closed()`. The router idle timer
        // (reset when the Hello is emitted and on every valid inbound frame)
        // bounds how long an unauthenticated socket may linger.
        let (slot_present, slot_usable) = {
            let slot = self.wfd_lock();
            (
                slot.current.is_some(),
                slot.current
                    .as_ref()
                    .is_some_and(|current| !current.conn.is_closed()),
            )
        };
        let router_ready = self.lock_nearby().wifi_direct_active();
        if router_ready && !slot_usable {
            // Router Ready without a usable real socket behind it: drop any
            // closed/failed residue and fall the router back. Re-check under
            // the slot lock so a fresh attach that raced the snapshot is untouched.
            let removed = {
                let mut slot = self.wfd_lock();
                let still_dead = !slot
                    .current
                    .as_ref()
                    .is_some_and(|current| !current.conn.is_closed());
                if still_dead {
                    slot.pending_offer = None;
                    slot.current.take()
                } else {
                    None
                }
            };
            if let Some(slot) = removed {
                slot.conn
                    .close("Wi-Fi Direct connection is no longer active");
            }
            let actions = {
                let mut nearby = self.lock_nearby();
                if nearby.wifi_direct_active() {
                    nearby.on_event(
                        RouterEvent::WifiDirectFailed(
                            "Wi-Fi Direct connection is no longer active".into(),
                        ),
                        now,
                    );
                }
                nearby.drain_actions()
            };
            self.apply_nearby_actions(actions);
        } else if !router_ready && slot_present {
            // A real WFD socket exists while the router does not own it as
            // Ready (starting timeout/fallback/drift). It is an orphan: close
            // it immediately instead of letting it hold resources indefinitely.
            let removed = {
                let mut slot = self.wfd_lock();
                slot.pending_offer = None;
                slot.current.take()
            };
            if let Some(slot) = removed {
                slot.conn.close("orphan Wi-Fi Direct connection");
            }
            let actions = {
                let mut nearby = self.lock_nearby();
                if nearby.wifi_direct_starting() {
                    nearby.on_event(RouterEvent::WifiDirectStopped, now);
                }
                nearby.drain_actions()
            };
            self.apply_nearby_actions(actions);
        }
        let slot_usable_now = {
            let slot = self.wfd_lock();
            slot.current
                .as_ref()
                .is_some_and(|current| !current.conn.is_closed())
        };
        let actions = {
            let mut nearby = self.lock_nearby();
            nearby.tick_with_slot(now, Some(slot_usable_now));
            nearby.drain_actions()
        };
        self.apply_nearby_actions(actions);
    }

    fn apply_nearby_actions(&self, actions: Vec<RouterAction>) {
        self.apply_nearby_actions_with(actions, true);
    }

    fn apply_nearby_actions_with(&self, actions: Vec<RouterAction>, notify_host: bool) {
        for action in actions {
            match action {
                RouterAction::RouteChanged(route) => self.apply_nearby_route(route),
                RouterAction::StartWifiDirect => {
                    if notify_host {
                        log_info!("nearby", "requesting on-demand Wi-Fi Direct setup");
                        if let Some(cb) = self.callbacks() {
                            cb.on_wifi_direct_prepare();
                        }
                    } else {
                        log_debug!(
                            "nearby",
                            "Wi-Fi Direct client starting; waiting for the peer's group offer"
                        );
                    }
                }
                RouterAction::StopWifiDirect => {
                    log_info!("nearby", "stopping Wi-Fi Direct and releasing its radio");
                    // Idle-release / LAN-preemption / failure paths that emit
                    // StopWifiDirect must also reclaim the real slot and the
                    // pending Offer. Close before the platform callback and
                    // without holding the slot lock so callbacks can re-enter.
                    let _ = self.discard_wfd_slot_and_pending("Wi-Fi Direct stopped by router");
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
        // Recompute with the same display priority as `status()` so a router
        // transition (including remote iroh events) can never overwrite a
        // resident Bluetooth or LAN label in the cached peer snapshot.
        let actual_iroh = self
            .active_conn()
            .ok()
            .filter(|conn| conn.is_online())
            .map(|conn| conn.channel());
        let bt_ready = self.bt_ready();
        let (wifi_active, ble_active) = {
            let nearby = self.lock_nearby();
            (
                nearby.wifi_direct_active(),
                nearby.ble_connected() || bt_ready,
            )
        };
        let lan_online = self.lan_online()
            || matches!(
                actual_iroh,
                Some(ChannelKind::Lan | ChannelKind::LocalLan)
            );
        let route_channel = route.channel();
        let iroh_candidate = match actual_iroh {
            Some(kind @ (ChannelKind::Lan | ChannelKind::LocalLan | ChannelKind::RemoteP2p | ChannelKind::Relay)) => {
                Some(kind)
            }
            _ => match route_channel {
                kind @ (ChannelKind::Lan
                | ChannelKind::LocalLan
                | ChannelKind::RemoteP2p
                | ChannelKind::Relay) => Some(kind),
                _ => None,
            },
        };
        let mut channel = select_peer_channel(
            wifi_active || route_channel == ChannelKind::WifiDirect,
            lan_online,
            iroh_candidate,
            ble_active,
        );
        if channel == ChannelKind::Standby && route_channel.is_online() {
            channel = route_channel;
        }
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
        let removed = self.trust.remove(&parsed)?;
        if !removed {
            return Ok(false);
        }
        // Forgetting a device must also end every live path and clear the cached
        // peer. Merely removing the trust record left an already-installed
        // session/Bluetooth peer showing online until the next restart.
        let (stale_session, stale_lan) = {
            let mut state = self.lock_state();
            let stale_session = state
                .session
                .as_ref()
                .is_some_and(|session| session.conn.remote_id() == parsed);
            let session = if stale_session {
                let current = state.session.take();
                state.channel = ChannelKind::Standby;
                current
            } else {
                None
            };
            if state
                .peer
                .as_ref()
                .is_some_and(|peer| peer.node_id == node_id)
            {
                state.peer = None;
            }
            if state.reconnect.as_ref().and_then(|target| target.node_id) == Some(parsed) {
                state.reconnect = None;
            }
            let lan = {
                let mut slot = self.lan_lock();
                if slot
                    .as_ref()
                    .is_some_and(|link| link.peer == parsed)
                {
                    self.lan_last_ok_ms.store(0, Ordering::Relaxed);
                    self.lan_reacquire_until_ms.store(0, Ordering::Relaxed);
                    slot.take()
                } else {
                    None
                }
            };
            (session, lan)
        };
        if let Some(session) = stale_session {
            session.conn.close("peer forgotten");
            self.on_iroh_channel(ChannelKind::Standby);
        }
        if let Some(lan) = stale_lan {
            let _ = lan.shutdown.send(true);
            lan.conn.close("peer forgotten");
        }
        // Conservative: trust is single-peer in normal use, so tear down any
        // classic/BLE/Wi-Fi-Direct/nearby state instead of leaving a live data
        // channel bound to the forgotten identity.
        self.bt_detach();
        // nearby_detach also force-resets Wi-Fi Direct; a forgotten device must
        // not keep an authenticated BLE GATT session alive either.
        self.nearby_detach();
        self.notify_peer_state();
        Ok(true)
    }

    // -- pairing -------------------------------------------------------------

    /// Issues a fresh one-time code and builds the QR payload.
    pub fn pairing_payload(&self) -> Result<PairingPayload> {
        self.pairing_payload_with_bt(None)
    }

    /// Same as [`Self::pairing_payload`], with the host's classic-bluetooth
    /// MAC embedded so the scanning phone can bond the near-field link.
    pub fn pairing_payload_with_bt(&self, bt_mac: Option<String>) -> Result<PairingPayload> {
        self.clear_pairing_session();
        let code = self.pairing.issue(DEFAULT_CODE_TTL);
        let (relay_url, direct_addresses) = self.local_reachability();
        Ok(
            PairingPayload::new(self.local_id(), self.device_name(), code, relay_url)
                .with_direct_addresses(direct_addresses)
                .with_bt_mac(bt_mac)
                .with_lan_addrs(self.local_lan_addrs()),
        )
    }

    /// Addresses this node advertises to a peer for later iroh auto-connect.
    fn local_reachability(&self) -> (Option<String>, Vec<String>) {
        (self.relay_url(), self.local_direct_addresses())
    }

    pub fn local_lan_addrs(&self) -> Vec<String> {
        // Re-enumerate so a Wi-Fi change, hotspot toggle or an initially
        // offline interface is reflected immediately. 即使当前无可用地址也
        // 覆盖缓存，避免热点关闭后继续通告旧地址。
        if self.lan_listen_port > 0 {
            let fresh = crate::transport::lan::local_lan_addresses(self.lan_listen_port);
            *self.lan_addrs.lock().unwrap_or_else(|e| e.into_inner()) = fresh.clone();
            return fresh;
        }
        self.lan_addrs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 刷新本机局域网可达地址，通过已连接的蓝牙/近场信令通道通告对端，
    /// 并立即唤醒局域网拨号循环。用于热点开关、移动热点或网络地址变化。
    pub fn refresh_lan_reachability(&self) {
        if self.is_shutdown() {
            return;
        }
        let addrs = self.local_lan_addrs();
        // 健康活跃的 LAN 连接不因热点重复地址广播或次要接口地址增减而被
        // 拆掉重连；只有已经失效/过期的陈旧链路才在这里清理，真正断网由
        // 读超时与心跳判定。
        let stale = {
            let slot = self.lan_lock();
            slot.as_ref()
                .is_some_and(|link| !self.lan_link_usable(link))
        };
        if stale {
            self.reset_lan_connection();
        }
        log_info!(
            "lan",
            "local LAN reachability refreshed: [{}]",
            addrs.join(", ")
        );
        self.send_reachability_over_nearby();
        self.lan_wake_notify.notify_waiters();
    }

    // -- QR v2 + Bluetooth pairing bootstrap --------------------------------

    /// Stores the phone-side 6-digit pairing code (shown on the PC / scanned
    /// from the QR) for the default TTL. The BLE discovery marker is generated
    /// independently at random for this round, never derived from the code.
    pub fn set_pairing_code(&self, code: &str) -> Result<()> {
        self.phone_pairing.set_code(code, DEFAULT_CODE_TTL)
    }

    pub fn clear_pairing_code(&self) {
        self.phone_pairing.clear();
    }

    pub fn pairing_code_active(&self) -> bool {
        self.phone_pairing.current().is_some()
    }

    /// PC side: is there a live one-time code (QR dialog open) or the short
    /// post-success discovery window? The latter never accepts a pairing code.
    pub fn pairing_pending(&self) -> bool {
        self.pairing.current().is_some() || self.pairing.session_active()
    }

    /// Records the local device's Bluetooth identity (used by the phone side
    /// right before it dials the PC over LAN/iroh). Empty values are ignored.
    pub fn set_local_bt_identity(&self, bt_mac: Option<String>, ble_id: Option<String>) {
        let mac = bt_mac
            .map(|m| m.trim().to_ascii_uppercase())
            .filter(|m| !m.is_empty() && m != "02:00:00:00:00:00");
        let ble = ble_id
            .map(|b| b.trim().to_string())
            .filter(|b| !b.is_empty());
        *self.local_bt_mac.lock().unwrap_or_else(|e| e.into_inner()) = mac;
        *self.local_ble_id.lock().unwrap_or_else(|e| e.into_inner()) = ble;
    }

    pub fn local_bt_identity(&self) -> (Option<String>, Option<String>) {
        (
            self.local_bt_mac
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            self.local_ble_id
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        )
    }

    /// Stage-1 result for the PC: the phone's Bluetooth identity, if its code
    /// has just been accepted over the network.
    pub fn network_pair_peer(&self) -> Option<NetworkPairPeer> {
        self.network_pair
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Ends the retained BLE pairing window and clears the stage-1 event.
    pub fn clear_pairing_session(&self) {
        self.pairing.clear_session();
        *self.network_pair.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Cancels the whole pairing round (modal closed): the pending code is
    /// invalidated too, so no one can pair after the QR disappeared.
    pub fn cancel_pairing(&self) {
        self.pairing.clear();
        *self.network_pair.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Phone side: the current random BLE discovery marker for the live round.
    pub fn pairing_marker_now(&self) -> Option<Vec<u8>> {
        self.phone_pairing.marker()
    }

    /// PC side: true when `token` is a well-formed random discovery marker and
    /// a pairing round is live (pending code or the short post-success window).
    /// This is only a doorbell for finding the phone's Bluetooth address; it is
    /// never proof that the advertiser knows the 6-digit code.
    pub fn pairing_marker_matches(&self, token: &[u8]) -> bool {
        self.pairing.marker_matches(token)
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

    fn bt_pair_error(verdict: pairing::PairingVerdict) -> Result<()> {
        match verdict {
            pairing::PairingVerdict::Accepted => Ok(()),
            pairing::PairingVerdict::NoPending => Err(CoreError::Pairing(
                "pairing code mismatch (no live code)".into(),
            )),
            pairing::PairingVerdict::Expired => Err(CoreError::Pairing(
                "pairing code expired; request a new code".into(),
            )),
            pairing::PairingVerdict::Backoff { retry_after_ms } => Err(CoreError::Pairing(
                format!("too many pairing attempts; retry after {retry_after_ms} ms"),
            )),
            pairing::PairingVerdict::Invalid {
                destroyed,
                retry_after_ms,
            } => Err(CoreError::Pairing(if destroyed {
                format!(
                        "pairing proof mismatch; code invalidated after {MAX_PAIRING_FAILURES} failures, retry after {retry_after_ms} ms"
                    )
            } else {
                format!("pairing proof mismatch; retry after {retry_after_ms} ms")
            })),
        }
    }

    /// PC side: emits a fresh random challenge with the PC's metadata inside
    /// the OS-encrypted RFCOMM socket. The six-digit code is intentionally not
    /// part of the frame; the challenge is remembered until a Proof bound to
    /// the current code and this exact challenge is accepted.
    pub fn bt_pair_request(&self) -> Result<Vec<u8>> {
        if self.pairing.current().is_none() {
            return Err(CoreError::Pairing("no pending pairing code".into()));
        }
        let mut challenge = [0u8; BT_PAIR_CHALLENGE_BYTES];
        rand::rng().fill_bytes(&mut challenge);
        *self
            .bt_pair_challenge
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(challenge);
        let challenge_hex = hex::encode(challenge);
        let (relay_url, direct_addresses) = self.local_reachability();
        BtPairFrame::Request {
            v: BT_PAIR_VERSION,
            challenge: challenge_hex,
            node_id: self.local_id().to_string(),
            device_name: self.device_name(),
            relay_url,
            direct_addresses,
            lan_addrs: self.local_lan_addrs(),
        }
        .to_bytes()
    }

    /// Phone side: answers a `bt_pair` Request with an HMAC Proof keyed by the
    /// locally stored code. Returns `Ok(None)` for any other JSON frame so the
    /// caller can hand it to the encrypted BtLink path. No trust is changed and
    /// the code is not consumed until the PC's Confirm proof is verified.
    pub fn bt_pair_answer(&self, peer: &str, payload: &[u8]) -> Result<Option<Vec<u8>>> {
        let _ = peer;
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
            challenge,
            node_id,
            ..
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
        let host_id = parse_node_id(node_id.trim())?;
        let phone_id = self.local_id();
        if host_id == phone_id {
            return Err(CoreError::Protocol(
                "cannot pair with the local node".into(),
            ));
        }
        // Strict canonical challenge validation happens before any HMAC output.
        parse_bt_pair_challenge(&challenge)?;
        let Some(code) = self.phone_pairing.current() else {
            return Err(CoreError::Pairing(
                "pairing code mismatch (no code set)".into(),
            ));
        };
        let proof = bt_pair_proof_hex(
            &code,
            BT_PAIR_ROLE_PHONE,
            &challenge,
            &host_id.to_string(),
            &phone_id.to_string(),
        )?;
        let (local_relay, local_addrs) = self.local_reachability();
        let reply = BtPairFrame::Proof {
            v: BT_PAIR_VERSION,
            challenge,
            proof,
            node_id: phone_id.to_string(),
            device_name: self.device_name(),
            relay_url: local_relay,
            direct_addresses: local_addrs,
            lan_addrs: self.local_lan_addrs(),
        };
        Ok(Some(reply.to_bytes()?))
    }

    /// PC side: verifies the phone's challenge-bound Proof through the shared
    /// failure limiter, only then trusts the phone, and returns the phone node
    /// id plus the host-proof Confirm frame that must be written back to the
    /// phone before the encrypted BtLink attach begins.
    pub fn bt_pair_accept(&self, peer: &str, payload: &[u8]) -> Result<(String, Vec<u8>)> {
        let limiter_peer = if peer.trim().is_empty() {
            "unknown-bt-peer"
        } else {
            peer
        };
        let record_invalid = |message: String| -> CoreError {
            let _ = self.pairing.validate_proof_for(limiter_peer, |_| false);
            CoreError::Protocol(message)
        };
        let frame = match BtPairFrame::from_bytes(payload) {
            Ok(frame) => frame,
            Err(_) => {
                return Err(record_invalid(
                    "invalid Bluetooth pairing proof frame".into(),
                ));
            }
        };
        let BtPairFrame::Proof {
            v,
            challenge,
            proof,
            node_id,
            device_name,
            relay_url,
            direct_addresses,
            lan_addrs,
        } = frame
        else {
            return Err(record_invalid("expected a bt_pair proof frame".into()));
        };
        if v != BT_PAIR_VERSION {
            return Err(record_invalid(format!(
                "unsupported Bluetooth pairing version {v}"
            )));
        }
        let phone_id = match parse_node_id(node_id.trim()) {
            Ok(phone_id) => phone_id,
            Err(_) => return Err(record_invalid("invalid phone node id".into())),
        };
        let host_id = self.local_id();
        if phone_id == host_id {
            return Err(record_invalid("cannot pair with the local node".into()));
        }
        let host_id_str = host_id.to_string();
        let phone_id_str = phone_id.to_string();
        let challenge_matches = self
            .bt_pair_challenge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|expected| challenge.as_bytes() == hex::encode(expected).as_bytes());
        let mut confirm_proof = String::new();
        let verdict = self.pairing.validate_proof_for(limiter_peer, |code| {
            if !challenge_matches
                || !verify_bt_pair_proof(
                    code,
                    BT_PAIR_ROLE_PHONE,
                    &challenge,
                    &host_id_str,
                    &phone_id_str,
                    &proof,
                )
            {
                return false;
            }
            match bt_pair_proof_hex(
                code,
                BT_PAIR_ROLE_HOST,
                &challenge,
                &host_id_str,
                &phone_id_str,
            ) {
                Ok(host_proof) => {
                    confirm_proof = host_proof;
                    true
                }
                Err(_) => false,
            }
        });
        Self::bt_pair_error(verdict)?;
        *self
            .bt_pair_challenge
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;

        let name = sanitize_peer_name(&device_name, "\u{624b}\u{673a}");
        self.trust.add(&phone_id, name)?;
        self.trust.set_lan_addrs(&phone_id, lan_addrs);
        self.trust
            .set_reachability(&phone_id, direct_addresses.clone(), relay_url.clone());
        self.trust.retain_only(&phone_id)?;
        {
            let mut state = self.lock_state();
            state.reconnect = Some(ReconnectTarget {
                node_id: Some(phone_id),
                addrs: direct_addresses,
                relay: relay_url,
            });
        }
        let (local_relay, local_addrs) = self.local_reachability();
        let confirm = BtPairFrame::Confirm {
            v: BT_PAIR_VERSION,
            challenge,
            proof: confirm_proof,
            node_id: host_id_str,
            device_name: self.device_name(),
            relay_url: local_relay,
            direct_addresses: local_addrs,
            lan_addrs: self.local_lan_addrs(),
        };
        Ok((phone_id.to_string(), confirm.to_bytes()?))
    }

    /// Phone side: verifies the PC's host-role Confirm proof through the same
    /// phone pairing limiter. Only a valid Confirm consumes the code and trusts
    /// the PC (and retains no other peer); every malformed, wrong-version or
    /// wrong-proof Confirm records an attempt and returns an error.
    pub fn bt_pair_confirm(&self, peer: &str, payload: &[u8]) -> Result<bool> {
        let limiter_peer = if peer.trim().is_empty() {
            "unknown-phone-bt-peer"
        } else {
            peer
        };
        let record_invalid = |message: String| -> CoreError {
            let _ = self
                .phone_pairing
                .validate_proof_for(limiter_peer, |_| false);
            CoreError::Protocol(message)
        };
        let value: serde_json::Value = match serde_json::from_slice(payload) {
            Ok(value) => value,
            Err(_) => {
                return Err(record_invalid(
                    "invalid Bluetooth pairing confirmation frame".into(),
                ));
            }
        };
        let Some(kind) = value.get("t").and_then(|v| v.as_str()) else {
            return Err(record_invalid("expected a bt_pair_confirm frame".into()));
        };
        if kind != "bt_pair_confirm" {
            return Err(record_invalid("expected a bt_pair_confirm frame".into()));
        }
        let frame = match BtPairFrame::from_bytes(payload) {
            Ok(frame) => frame,
            Err(_) => {
                return Err(record_invalid(
                    "invalid Bluetooth pairing confirmation frame".into(),
                ));
            }
        };
        let BtPairFrame::Confirm {
            v,
            challenge,
            proof,
            node_id,
            device_name,
            relay_url,
            direct_addresses,
            lan_addrs,
        } = frame
        else {
            return Err(record_invalid("expected a bt_pair_confirm frame".into()));
        };
        if v != BT_PAIR_VERSION {
            return Err(record_invalid(format!(
                "unsupported Bluetooth pairing version {v}"
            )));
        }
        let host_id = parse_node_id(node_id.trim()).ok();
        let phone_id = self.local_id();
        let phone_id_str = phone_id.to_string();
        let host_id_str = host_id.as_ref().map(ToString::to_string);
        let valid_host = host_id_str.as_deref().is_some_and(|h| h != phone_id_str);
        let verdict = self.phone_pairing.validate_proof_for(limiter_peer, |code| {
            let Some(host_id_str) = host_id_str.as_deref() else {
                return false;
            };
            valid_host
                && verify_bt_pair_proof(
                    code,
                    BT_PAIR_ROLE_HOST,
                    &challenge,
                    host_id_str,
                    &phone_id_str,
                    &proof,
                )
        });
        Self::bt_pair_error(verdict)?;
        let Some(host_id) = host_id else {
            return Err(CoreError::Protocol("invalid PC node id".into()));
        };
        // The proof consumed the pending code; clear the transient limiter and
        // any session flag explicitly so a used code can never remain active.
        self.clear_pairing_code();
        let name = sanitize_peer_name(&device_name, "\u{7535}\u{8111}");
        self.trust.add(&host_id, name)?;
        self.trust.set_lan_addrs(&host_id, lan_addrs);
        self.trust
            .set_reachability(&host_id, direct_addresses.clone(), relay_url.clone());
        self.trust.retain_only(&host_id)?;
        {
            let mut state = self.lock_state();
            state.reconnect = Some(ReconnectTarget {
                node_id: Some(host_id),
                addrs: direct_addresses,
                relay: relay_url,
            });
        }
        Ok(true)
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
            return result;
        }
        // A QR/manual-code pairing is explicit: refresh this PC's cached trust
        // record and drop other stale peers so old key material cannot linger.
        // The old reachability hints are preserved by `add`; the handshake's
        // freshly learned hints then replace them.
        let learned = {
            let state = self.lock_state();
            state
                .reconnect
                .as_ref()
                .filter(|t| t.node_id == Some(node))
                .map(|t| (t.addrs.clone(), t.relay.clone()))
        };
        self.trust.add(&node, payload.device_name.clone())?;
        self.trust.set_lan_addrs(&node, payload.lan_addrs.clone());
        if let Some(mac) = payload
            .bt_mac
            .as_deref()
            .map(|m| m.trim().to_ascii_uppercase())
            .filter(|m| !m.is_empty() && m != "02:00:00:00:00:00")
        {
            self.trust.set_bt_mac(&node, &mac);
        }
        let (mut addrs, mut relay) = learned.unwrap_or_default();
        if addrs.is_empty() {
            addrs = payload.direct_addresses.clone();
        }
        if relay.is_none() {
            relay = payload.relay_url.clone();
        }
        self.trust.set_reachability(&node, addrs, relay);
        self.trust.retain_only(&node)?;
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
        self.trust.peers().first().and_then(|p| {
            p.node_id
                .parse::<NodeId>()
                .ok()
                .map(|id| (id, p.last_addrs.clone(), p.last_relay.clone()))
        })
    }

    /// Resets auto-reconnect backoff and wakes the background iroh dialer immediately.
    /// Only explicit user actions and successful reconnects should reset backoff.
    pub fn trigger_iroh_reconnect(&self) {
        if self.is_shutdown() {
            return;
        }
        self.iroh_backoff_reset.store(true, Ordering::SeqCst);
        self.iroh_reconnect_notify.notify_waiters();
    }

    /// Wakes the background iroh dialer for an automatic event (network
    /// change, LAN attach/detach, session loss) without erasing the current
    /// backoff history.
    fn wake_iroh_reconnect(&self) {
        if self.is_shutdown() {
            return;
        }
        self.iroh_reconnect_notify.notify_waiters();
    }

    pub fn is_peer_online(&self) -> bool {
        self.peer_snapshot().map(|p| p.online).unwrap_or(false)
    }

    /// Re-dials the last peer (top-bar "待命" click).
    pub async fn reconnect(self: &Arc<Self>) -> Result<bool> {
        // Backoff reset belongs to explicit user actions or a successful
        // reconnect, not to every internal retry entry.
        if self.active_conn().is_ok() {
            return Ok(true);
        }
        let _dial_guard = self.iroh_dial_lock.lock().await;
        if !self.iroh_dial_allowed() {
            log_info!(
                "iroh",
                "reconnect suppressed by policy (managed={}, near_field={}, deep_sleep={})",
                self.iroh_managed.load(Ordering::SeqCst),
                self.near_field_online(),
                self.deep_sleep.load(Ordering::SeqCst)
            );
            return Ok(false);
        }
        if let Err(err) = self.ensure_iroh_transport().await {
            log_warn!("iroh", "reconnect could not bind endpoint: {err}");
            return Err(err);
        }
        if self.transport_snapshot().is_none() {
            log_info!(
                "iroh",
                "reconnect deferred: endpoint is unavailable (deep sleep)"
            );
            return Ok(false);
        }
        if self.active_conn().is_ok() {
            return Ok(true);
        }
        let Some((node_id, addrs, relay)) = self.reconnect_target() else {
            log_debug!("pairing", "reconnect skipped: no paired peer");
            return Ok(false);
        };
        log_info!(
            "iroh",
            "reconnect dialing {node_id}: {} cached direct address(es), relay={}",
            addrs.len(),
            relay.as_deref().unwrap_or("none (discovery only)")
        );
        timeout(
            crate::transport::iroh::CONNECT_TIMEOUT,
            self.dial_and_handshake(node_id, addrs, relay, None),
        )
        .await
        .map_err(|_| CoreError::transport("iroh reconnect timed out"))??;
        log_info!("iroh", "reconnect succeeded");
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
        let msg_id = new_msg_id();
        let result = self.send_clipboard_text_with_id(&msg_id, text).await;
        if !matches!(result, Ok(true)) {
            // 未真正发出时撤销内容哈希，避免 3 秒内重试/手动发送被误判为回显。
            self.clipboard.forget(&hash);
        }
        result
    }

    /// Sends clipboard text with a stable id. Near-field routing is
    /// `LAN > Bluetooth`; iroh is only used after both near-field paths fail.
    pub async fn send_clipboard_text_with_id(&self, msg_id: &str, text: &str) -> Result<bool> {
        let bytes = text.as_bytes().len();
        if bytes > MAX_CLIPBOARD_TEXT {
            return Err(CoreError::Transfer("clipboard text too large".into()));
        }
        let msg_id = if msg_id.is_empty() {
            new_msg_id()
        } else {
            msg_id.to_string()
        };
        let payload = serde_json::to_vec(&ClipboardTextMsg {
            msg_id: msg_id.clone(),
            text: text.to_string(),
        })?;
        if let Some(conn) = self.live_lan_conn() {
            match send_message(&conn, MsgKind::ClipboardText, &payload).await {
                Ok(()) => {
                    self.record_tx(payload.len() as u64);
                    log_debug!("clipboard", "text delivered over dedicated LAN link");
                    return Ok(true);
                }
                Err(err) => {
                    log_warn!("lan", "clipboard text LAN send failed: {err}");
                    self.detach_lan_conn(&conn);
                }
            }
        }
        if self.bt_ready() && self.nearby_send_text_confirmed(&msg_id, text).await {
            log_debug!("clipboard", "text delivered over Bluetooth control link");
            return Ok(true);
        }
        if let Ok(conn) = self.active_conn() {
            send_message(&conn, MsgKind::ClipboardText, &payload).await?;
            self.record_tx(payload.len() as u64);
            return Ok(true);
        }
        Ok(false)
    }

    /// Replays an ordered offline queue. Items are sent in chunks with stable
    /// ids; each network chunk waits for the receiver's acknowledgement.
    /// Bluetooth has no app-level ack, so a successful BLE write confirms that
    /// chunk (the receiver still dedupes by msg_id on retries).
    pub async fn send_clipboard_batch(
        &self,
        items: Vec<ClipboardBatchItem>,
    ) -> Result<Vec<String>> {
        let mut remaining: Vec<ClipboardBatchItem> = items
            .into_iter()
            .filter(|item| !item.text.is_empty())
            .collect();
        if remaining.is_empty() {
            return Ok(Vec::new());
        }
        let mut acked = Vec::new();
        while !remaining.is_empty() {
            let mut advanced = false;
            // LAN first.
            if let Some(conn) = self.live_lan_conn() {
                let acked_before = acked.len();
                let count = batch_chunk_count(&remaining, 4 * 1024 * 1024);
                let chunk: Vec<ClipboardBatchItem> = remaining[..count].to_vec();
                let is_final = count == remaining.len();
                match send_batch_chunk(&conn, &chunk, is_final).await {
                    Ok(ids) => {
                        let mut keep = Vec::new();
                        for item in remaining {
                            if ids.iter().any(|id| id == &item.msg_id) {
                                acked.push(item.msg_id.clone());
                            } else {
                                keep.push(item);
                            }
                        }
                        remaining = keep;
                        advanced = acked.len() > acked_before;
                        if !advanced {
                            log_warn!("lan", "queue batch LAN ack matched no queued item");
                            self.detach_lan_conn(&conn);
                        }
                    }
                    Err(err) => {
                        log_warn!("lan", "queue batch LAN send failed: {err}");
                        self.detach_lan_conn(&conn);
                    }
                }
                if advanced {
                    continue;
                }
            }
            // Bluetooth fallback: wait for the receiver's application-level ack
            // before treating any queue item as delivered.
            if self.bt_ready() {
                let count = batch_chunk_count(&remaining, 48 * 1024);
                let chunk: Vec<ClipboardBatchItem> = remaining[..count].to_vec();
                let is_final = count == remaining.len();
                if let Some(ids) = self.nearby_send_batch_confirmed(&chunk, is_final).await {
                    let acked_before = acked.len();
                    let mut keep = Vec::new();
                    for item in remaining {
                        if ids.iter().any(|id| id == &item.msg_id) {
                            acked.push(item.msg_id.clone());
                        } else {
                            keep.push(item);
                        }
                    }
                    remaining = keep;
                    if acked.len() > acked_before {
                        continue;
                    }
                    log_warn!("nearby", "queue batch Bluetooth ack matched no queued item");
                }
            }
            // Iroh fallback.
            if let Ok(conn) = self.active_conn() {
                let acked_before = acked.len();
                let count = batch_chunk_count(&remaining, 4 * 1024 * 1024);
                let chunk: Vec<ClipboardBatchItem> = remaining[..count].to_vec();
                let is_final = count == remaining.len();
                match send_batch_chunk(&conn, &chunk, is_final).await {
                    Ok(ids) => {
                        let mut keep = Vec::new();
                        for item in remaining {
                            if ids.iter().any(|id| id == &item.msg_id) {
                                acked.push(item.msg_id.clone());
                            } else {
                                keep.push(item);
                            }
                        }
                        remaining = keep;
                        if acked.len() > acked_before {
                            continue;
                        }
                        log_warn!("clipboard", "queue batch iroh ack matched no queued item");
                    }
                    Err(err) => {
                        log_warn!("clipboard", "queue batch iroh send failed: {err}");
                    }
                }
            }
            if !advanced {
                break;
            }
        }
        Ok(acked)
    }

    /// Forwards an Android notification (deduped by package+title+body).
    ///
    /// Notifications are strictly near-field: LAN, Bluetooth, or Wi-Fi Direct.
    /// They never fall back to Iroh, which must not be woken in the background
    /// just to deliver a notification while the user may be away.
    pub async fn send_notification(&self, notification: &NotificationMsg) -> Result<bool> {
        let dedup_key = notification.dedup_key();
        if !self.notifications.admit(&dedup_key) {
            return Ok(false);
        }
        let mut notification = notification.clone();
        if notification.msg_id.is_empty() {
            notification.msg_id = new_msg_id();
        }
        if let Some(conn) = self.live_lan_conn() {
            let payload = serde_json::to_vec(&notification)?;
            match send_message(&conn, MsgKind::Notification, &payload).await {
                Ok(()) => {
                    self.record_tx(payload.len() as u64);
                    return Ok(true);
                }
                Err(err) => {
                    log_warn!("lan", "notification LAN send failed: {err}");
                    self.detach_lan_conn(&conn);
                }
            }
        }
        if notification.images.is_empty()
            && self.bt_ready()
            && self.nearby_send_notification(&notification)
        {
            log_debug!(
                "notifications",
                "notification delivered over Bluetooth control link"
            );
            return Ok(true);
        }
        if let Some(conn) = self.live_wfd_conn() {
            let payload = serde_json::to_vec(&notification)?;
            match send_message(&conn, MsgKind::Notification, &payload).await {
                Ok(()) => {
                    self.record_tx(payload.len() as u64);
                    return Ok(true);
                }
                Err(err) => {
                    self.set_wifi_direct_failed("Wi-Fi Direct notification interrupted");
                    self.notifications.forget(&dedup_key);
                    return Err(err);
                }
            }
        }
        // No near-field channel. A background phone must never wake Iroh just to
        // deliver a notification, so the host keeps the item in its local queue.
        // If the user has opened the app, the foreground Iroh session may be
        // used to flush the queue.
        if self.app_foreground.load(Ordering::SeqCst) {
            if let Ok(conn) = self.active_conn() {
                let payload = serde_json::to_vec(&notification)?;
                if let Err(err) = send_message(&conn, MsgKind::Notification, &payload).await {
                    log_warn!(
                        "notifications",
                        "notification foreground Iroh send failed: {err}"
                    );
                } else {
                    self.record_tx(payload.len() as u64);
                    return Ok(true);
                }
            }
        }
        // Forget the short dedup entry so a retry after reconnect still works.
        self.notifications.forget(&dedup_key);
        Ok(false)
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
        // LAN outranks Bluetooth for clipboard images.
        if let Some(conn) = self.live_lan_conn() {
            match self
                .send_clipboard_image_inner(&conn, bytes, format, target, suggested_name.clone())
                .await
            {
                Ok(()) => {
                    log_debug!("clipboard", "image delivered over dedicated LAN link");
                    return Ok(());
                }
                Err(err) => {
                    log_warn!("lan", "clipboard image LAN send failed: {err}");
                    self.detach_lan_conn(&conn);
                }
            }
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

    /// Background clipboard image capture is locked to LAN. It must never
    /// fall back to metered iroh, Bluetooth or Wi-Fi Direct.
    pub async fn send_clipboard_image_lan_only(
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
        let conn = self.live_lan_conn().ok_or_else(|| {
            CoreError::Transfer("LAN_OFFLINE: background image waits for local LAN".into())
        })?;
        match self
            .send_clipboard_image_inner(&conn, bytes, format, target, suggested_name)
            .await
        {
            Ok(()) => Ok(()),
            Err(err) => {
                self.detach_lan_conn(&conn);
                Err(err)
            }
        }
    }

    /// Explicit "Wi-Fi Direct 近场直连" share route for clipboard images.
    pub async fn send_clipboard_image_wifi_direct(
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
        let conn = self.wfd_conn_for(bytes.len() as u64).await?;
        match self
            .send_clipboard_image_inner(&conn, bytes, format, target, suggested_name)
            .await
        {
            Ok(()) => Ok(()),
            Err(err) => {
                self.set_wifi_direct_failed("Wi-Fi Direct image share interrupted");
                Err(err)
            }
        }
    }

    /// Explicit "Iroh 远程发送" share route for clipboard images.
    pub async fn send_clipboard_image_iroh(
        self: &Arc<Self>,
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
        let conn = self.force_iroh_conn_for_share().await?;
        let result = self
            .send_clipboard_image_inner(&conn, bytes, format, target, suggested_name)
            .await;
        self.finish_iroh_share();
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
            msg_id: new_msg_id(),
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

    /// Renames one file or directory inside a whitelisted root on the paired
    /// peer. Uses the same LAN > Bluetooth > remote route as directory lists.
    pub async fn rename_entry(
        &self,
        root: &str,
        rel: &str,
        new_name: &str,
    ) -> Result<FileEntry> {
        let req = RenameRequestMsg {
            root: root.to_string(),
            rel: rel.to_string(),
            new_name: new_name.to_string(),
        };
        let payload = serde_json::to_vec(&req)?;
        let reply: Reply<FileEntry> = self
            .data_roundtrip(MsgKind::RenameRequest, &payload)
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

    /// 读取远程文本片段（默认最多 256 KiB），复用局域网 > 蓝牙 > 远程控制通道。
    pub async fn read_text_preview(
        &self,
        root: &str,
        rel: &str,
        max_bytes: u32,
    ) -> Result<TextPreviewData> {
        let req = TextPreviewRequestMsg {
            root: root.to_string(),
            rel: rel.to_string(),
            max_bytes,
        };
        let payload = serde_json::to_vec(&req)?;
        let reply: Reply<TextPreviewData> = self
            .data_roundtrip(MsgKind::TextPreviewRequest, &payload)
            .await?;
        reply.into_result().map_err(CoreError::Transfer)
    }

    /// 读取远程图片轻量预览（默认长边 1600px），复用同一数据控制通道。
    pub async fn read_image_preview(
        &self,
        root: &str,
        rel: &str,
        max_edge: u32,
    ) -> Result<ImagePreviewData> {
        let req = ImagePreviewRequestMsg {
            root: root.to_string(),
            rel: rel.to_string(),
            max_edge,
        };
        let payload = serde_json::to_vec(&req)?;
        let reply: Reply<ImagePreviewData> = self
            .data_roundtrip(MsgKind::ImagePreviewRequest, &payload)
            .await?;
        reply.into_result().map_err(CoreError::Transfer)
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

    /// Moves one file or directory inside a whitelisted root on the paired
    /// peer to its Recycle Bin. Uses the same LAN > Bluetooth > remote route
    /// as directory lists.
    pub async fn delete_entry(&self, root: &str, rel: &str) -> Result<()> {
        let req = DeleteEntryRequestMsg {
            root: root.to_string(),
            rel: rel.to_string(),
        };
        let payload = serde_json::to_vec(&req)?;
        let reply: Reply<()> = self
            .data_roundtrip(MsgKind::DeleteEntryRequest, &payload)
            .await?;
        reply.into_result().map_err(CoreError::PathRejected)?;
        Ok(())
    }

    // -- file transfer -------------------------------------------------------

    /// Pushes a local (whitelisted) file to the peer.
    ///
    /// Large files go through the strict zero-traffic valve: LAN / Wi-Fi Direct
    /// only, unless the user explicitly allowed metered data.
    pub async fn push_file(self: &Arc<Self>, root: &str, rel: &str) -> Result<String> {
        let (src, total) = self.local_file(root, rel)?;
        let source = TransferSource::path(src);
        let conn = self.data_conn_for(total).await?;
        self.push_file_via(root, rel, &source, total, &conn).await
    }

    /// Pushes a local host path without copying it into a whitelisted staging
    /// root first. `rel` is the filename advertised to the receiver; `route` is
    /// `auto`, `lan`, `wifi_direct` (`force_wfd`) or `iroh` (`force_remote`).
    pub async fn push_file_from_path(
        self: &Arc<Self>,
        source: &Path,
        rel: &str,
        route: &str,
    ) -> Result<String> {
        let meta = std::fs::metadata(source)?;
        if !meta.is_file() {
            return Err(CoreError::Unsupported(
                "only regular files can be sent".into(),
            ));
        }
        let source = TransferSource::path(source.to_path_buf());
        self.push_source_via_route(&source, rel, meta.len(), route)
            .await
    }

    /// Streams a host-owned file descriptor (Android `content://` URI) to the
    /// peer. The core takes ownership of `fd` and closes it after the transfer.
    pub async fn push_file_fd_route(
        self: &Arc<Self>,
        fd: i32,
        rel: &str,
        total: u64,
        route: &str,
    ) -> Result<String> {
        let source = TransferSource::from_fd(fd)?;
        self.push_source_via_route(&source, rel, total, route)
            .await
    }

    async fn push_source_via_route(
        self: &Arc<Self>,
        source: &TransferSource,
        rel: &str,
        total: u64,
        route: &str,
    ) -> Result<String> {
        let route = parse_push_route(route)?;
        match route {
            PushRoute::Auto => {
                let conn = self.data_conn_for(total).await?;
                self.push_file_via("share", rel, source, total, &conn).await
            }
            PushRoute::Lan => {
                let conn = self.live_lan_conn().ok_or_else(|| {
                    CoreError::Transfer("LAN_OFFLINE: send waits for local LAN".into())
                })?;
                match self.push_file_via("share", rel, source, total, &conn).await {
                    Ok(id) => Ok(id),
                    Err(err) => {
                        self.detach_lan_conn(&conn);
                        Err(err)
                    }
                }
            }
            PushRoute::WifiDirect => {
                let conn = self.wfd_conn_for(total).await?;
                self.push_file_via("share", rel, source, total, &conn).await
            }
            PushRoute::Iroh => {
                let conn = self.force_iroh_conn_for_share().await?;
                let result = self.push_file_via("share", rel, source, total, &conn).await;
                self.finish_iroh_share();
                result
            }
        }
    }

    /// Sends a local file over iroh regardless of the zero-traffic policy.
    ///
    /// This is the explicit "改用中继发送" confirmation path offered after the
    /// valve refused a large send.
    pub async fn push_file_over_relay(self: &Arc<Self>, root: &str, rel: &str) -> Result<String> {
        let (src, total) = self.local_file(root, rel)?;
        let source = TransferSource::path(src);
        let conn = self.force_iroh_conn_for_share().await?;
        log_info!("transfer", "user confirmed relay send for {rel} ({total}B)");
        let result = self.push_file_via(root, rel, &source, total, &conn).await;
        self.finish_iroh_share();
        result
    }

    /// Explicit local-LAN share route: no fallback to Bluetooth, Wi-Fi Direct
    /// or iroh. Used when the share sheet already saw a LAN session online.
    pub async fn push_file_lan_only(self: &Arc<Self>, root: &str, rel: &str) -> Result<String> {
        let (src, total) = self.local_file(root, rel)?;
        let source = TransferSource::path(src);
        let conn = self
            .live_lan_conn()
            .ok_or_else(|| CoreError::Transfer("LAN_OFFLINE: share waits for local LAN".into()))?;
        match self.push_file_via(root, rel, &source, total, &conn).await {
            Ok(id) => Ok(id),
            Err(err) => {
                self.detach_lan_conn(&conn);
                Err(err)
            }
        }
    }

    /// Explicit "Wi-Fi Direct 近场直连" share route: waits for the direct
    /// tunnel and never falls back to iroh or Bluetooth.
    pub async fn push_file_wifi_direct(self: &Arc<Self>, root: &str, rel: &str) -> Result<String> {
        let (src, total) = self.local_file(root, rel)?;
        let source = TransferSource::path(src);
        let conn = self.wfd_conn_for(total).await?;
        self.push_file_via(root, rel, &source, total, &conn).await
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
        source: &TransferSource,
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
            Some("start"),
        );
        let control = self.register_control(&transfer_id);
        let using_wfd = self
            .live_wfd_conn()
            .is_some_and(|live| Arc::ptr_eq(&live, conn));
        if using_wfd {
            self.pin_wifi_direct_for_transfer();
        }
        let mut result = tokio::select! {
            res = self.push_file_inner(conn, source, root, rel, total, &transfer_id, &control) => res,
            _ = control.wait_cancelled() => Err(CoreError::Cancelled),
        };
        let user_cancelled = control.is_cancelled() || matches!(&result, Err(CoreError::Cancelled));
        if user_cancelled {
            result = Err(CoreError::Cancelled);
            if using_wfd
                && self
                    .live_wfd_conn()
                    .is_some_and(|live| Arc::ptr_eq(&live, conn))
            {
                self.wfd_force_reset();
                if let Some(cb) = self.callbacks() {
                    cb.on_wifi_direct_stop("cancelled".into());
                }
            }
        } else if result.is_err() && using_wfd {
            // Only detach/fail WFD if this exact tunnel instance is still the active
            // one; never send a stale Abort that could kill a freshly restarted AP.
            if self
                .live_wfd_conn()
                .is_some_and(|live| Arc::ptr_eq(&live, conn))
            {
                self.wfd_force_reset();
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
                let raw = result
                    .as_ref()
                    .err()
                    .map(|err| err.to_string())
                    .unwrap_or_else(|| "unknown error".into());
                let phase = self
                    .lock_state()
                    .transfers
                    .get(&transfer_id)
                    .and_then(|update| update.phase.clone())
                    .unwrap_or_else(|| "start".into());
                result = Err(CoreError::Transfer(format!(
                    "{ZERO_TRAFFIC_TIMEOUT}: Wi-Fi Direct {phase} failed: {raw}; relay needs explicit confirmation"
                )));
            } else if let Ok(fallback) = self.active_conn() {
                log_debug!("transfer", "retrying {} over iroh", transfer_id);
                self.set_transfer_meta(
                    &transfer_id,
                    Some(channel_display_name(fallback.channel()).to_string()),
                    None,
                );
                result = tokio::select! {
                    res = self.push_file_inner(&fallback, source, root, rel, total, &transfer_id, &control) => res,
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
        source: &TransferSource,
        root: &str,
        rel: &str,
        total: u64,
        transfer_id: &str,
        control: &TransferControl,
    ) -> Result<()> {
        control.checkpoint().await?;
        self.set_transfer_phase(transfer_id, "start");
        control.checkpoint().await?;
        let mut stream = conn.open_bi().await?;
        write_stream_type(&mut stream.send, StreamType::Data).await?;
        let start = FileStartMsg {
            transfer_id: transfer_id.to_string(),
            root: root.to_string(),
            rel: rel.to_string(),
            total_size: total,
            chunk_size: CHUNK_SIZE as u32,
            streaming_sha256: true,
        };
        write_json_frame(&mut stream.send, MsgKind::FileStart, &start).await?;
        self.set_transfer_phase(transfer_id, "ack");

        let (kind, payload) = timeout(REQUEST_TIMEOUT, read_frame(&mut stream.recv)).await??;
        if kind != MsgKind::FileAck {
            return Err(CoreError::protocol("expected resume reply"));
        }
        let reply: Reply<FileResumeMsg> = serde_json::from_slice(&payload)?;
        let resume = reply.into_result().map_err(CoreError::Transfer)?;
        let start_offset = align_offset(resume.start_offset.min(total), CHUNK_SIZE as u64);

        let mut sender = source.open_sender().await?;
        self.set_transfer_phase(transfer_id, "chunk");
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
                Some("chunk"),
            );
        };
        sender
            .send(&mut stream.send, start_offset, total, control, progress)
            .await?;
        let whole_hash = sender.whole_sha256().ok_or_else(|| {
            CoreError::Transfer("streaming hash did not cover the whole file".into())
        })?;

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
        let using_wfd = self
            .live_wfd_conn()
            .is_some_and(|live| Arc::ptr_eq(&live, &conn));
        if using_wfd {
            self.pin_wifi_direct_for_transfer();
        }
        let (result, known_total) = self
            .fetch_file_inner(&conn, root, rel, dest_rel, allow_relay)
            .await;
        if matches!(&result, Err(CoreError::Cancelled)) {
            if using_wfd
                && self
                    .live_wfd_conn()
                    .is_some_and(|live| Arc::ptr_eq(&live, &conn))
            {
                self.wfd_force_reset();
                if let Some(cb) = self.callbacks() {
                    cb.on_wifi_direct_stop("cancelled".into());
                }
            }
            return result;
        }
        if result.is_err() && using_wfd {
            if self
                .live_wfd_conn()
                .is_some_and(|live| Arc::ptr_eq(&live, &conn))
            {
                self.wfd_force_reset();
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
            Some("start"),
        );
        let control = self.register_control(&transfer_id);
        let transfer = TransferGuard::new(
            self,
            &transfer_id,
            &name,
            TransferDirection::Receive,
            total,
        );

        let resume = align_offset(OutputDir::resume_offset(&dest_path), CHUNK_SIZE as u64);
        let resume_msg = FileResumeMsg {
            start_offset: resume,
        };
        if let Err(err) = write_json_frame(&mut stream.send, MsgKind::FileResume, &resume_msg).await
        {
            let final_err = if control.is_cancelled() {
                CoreError::Cancelled
            } else {
                err
            };
            transfer.finish(false, Some(final_err.to_string()));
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
                transfer.finish(false, Some(final_err.to_string()));
                return (Err(final_err), Some(total));
            }
        };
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
                        Some("chunk"),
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
        if let Err(err) = &result {
            if should_discard_partial_on_error(err) {
                receiver.discard_partial().await;
            }
        }

        transfer.finish(result.is_ok(), result.as_ref().err().map(|e| e.to_string()));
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

    /// An Iroh data path that the zero-traffic policy allows for bulk traffic.
    /// Same-LAN is always zero-cost; relay/remote P2P is only eligible when the
    /// user explicitly allowed metered data. Classify the selected Iroh path
    /// live: Android's nearby route label may still say "Bluetooth" until the
    /// network tick catches up, and a stale router label must never bypass the
    /// zero-traffic guard after a path falls back to a relay.
    fn live_iroh_data_conn(&self) -> Option<Arc<dyn ConnectionHandle>> {
        let conn = self.active_conn().ok()?;
        if !conn.is_online() {
            return None;
        }
        let actual = conn.channel();
        if matches!(actual, ChannelKind::Lan | ChannelKind::LocalLan) {
            return Some(conn);
        }
        if self.allow_mobile_data() && matches!(actual, ChannelKind::RemoteP2p | ChannelKind::Relay)
        {
            return Some(conn);
        }
        None
    }

    /// Same routing point, but aware of the payload size.
    ///
    /// Phase 1 "strict zero traffic": a payload above
    /// [`ZERO_TRAFFIC_MIN_BYTES`] must not silently leave the device over a
    /// metered link. A LAN path or a Wi-Fi Direct tunnel is used as-is;
    /// otherwise the send waits up to [`ZERO_TRAFFIC_WAIT`] for Wi-Fi Direct and
    /// then fails with a `WFD_*` code unless the user allowed mobile data.
    /// Waits for a live Wi-Fi Direct tunnel for an explicitly chosen near-field
    /// share, with no fallback to iroh/Bluetooth.
    async fn wfd_conn_for(&self, total: u64) -> Result<Arc<dyn ConnectionHandle>> {
        if let Some(conn) = self.live_wfd_conn() {
            if conn.is_online() {
                self.pin_wifi_direct_for_transfer();
                self.record_nearby_activity();
                return Ok(conn);
            }
            self.wfd_force_reset();
        }
        self.prepare_high_speed_channel_forced();
        let deadline = tokio::time::Instant::now() + ZERO_TRAFFIC_WAIT;
        loop {
            if let Some(conn) = self.live_wfd_conn() {
                if conn.is_online() {
                    self.pin_wifi_direct_for_transfer();
                    self.record_nearby_activity();
                    log_debug!("nearby", "explicit Wi-Fi Direct share used for {total}B");
                    return Ok(conn);
                }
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
        let detail = self
            .wifi_direct_error()
            .unwrap_or_else(|| "Wi-Fi Direct 近场直连不可用".to_string());
        Err(CoreError::Transfer(format!("WFD_UNAVAILABLE: {detail}")))
    }

    async fn data_conn_for(&self, total: u64) -> Result<Arc<dyn ConnectionHandle>> {
        // A file/Directory request is itself an explicit data-channel intent.
        // Bluetooth alone only carries the control tunnel; wake the on-demand
        // Iroh window here as well so a browser opened while BLE is online
        // never fails with "no active peer session" while the data path is
        // still asleep. This is the same temporary window the UI already uses.
        if !self.temp_iroh_active() {
            if let Some(core) = self.self_arc() {
                core.begin_temp_iroh();
            }
        }
        // A live authenticated WFD tunnel is itself the user's direct data
        // route. Pick and pin it before refresh_channel()/LAN checks so an
        // iroh LAN reclassification cannot abort it once file data is ready.
        if let Some(conn) = self.live_wfd_conn() {
            self.pin_wifi_direct_for_transfer();
            self.record_nearby_activity();
            log_debug!("nearby", "bulk data reused live Wi-Fi Direct tunnel");
            return Ok(conn);
        }
        let bt_limit = self.bt_limit_bytes();
        let big = total > bt_limit;
        let guard_zero_traffic = big && !self.allow_mobile_data();
        if guard_zero_traffic && (self.wifi_direct_starting() || self.wifi_direct_active()) {
            // Setup is already in flight for a strict zero-traffic send; keep
            // an opportunistic pre-warm from being reclaimed by refresh_channel.
            self.pin_wifi_direct_for_transfer();
        }
        // Refresh the selected Iroh path before choosing a bulk route. A BT
        // session may have moved onto the same Wi-Fi LAN since the last tick;
        // routing it into Wi-Fi Direct would needlessly tear down the station
        // link (and some OEMs reject createGroup right there).
        self.refresh_channel();
        let wfd_pinned = self.wifi_direct_forced();
        if !wfd_pinned {
            // Same-LAN traffic is already zero-cost and usually much faster than
            // group formation. It wins over a warm WFD slot as well as Bluetooth.
            if self.lan_online() {
                if let Some(conn) = self.live_lan_conn() {
                    self.record_nearby_activity();
                    log_debug!("nearby", "bulk data reused dedicated local-LAN tunnel");
                    return Ok(conn);
                }
            }
            // A live iroh session whose selected path is LAN is zero-cost too.
            if let Some(conn) = self.live_iroh_data_conn() {
                self.record_nearby_activity();
                log_debug!(
                    "nearby",
                    "data routed over live iroh data path ({:?})",
                    conn.channel()
                );
                return Ok(conn);
            }
        }
        if self.wifi_direct_starting() || self.wifi_direct_active() {
            if let Some(conn) = self.live_wfd_conn() {
                self.pin_wifi_direct_for_transfer();
                self.record_nearby_activity();
                log_debug!("nearby", "bulk data reused warm Wi-Fi Direct tunnel");
                return Ok(conn);
            }
        }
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
                log_debug!(
                    "nearby",
                    "small payload ({total}B <= {bt_limit}B) routed over Bluetooth"
                );
                return Ok(bt_conn);
            }
        }
        // The short wait is only safe when a small payload can fall back to an
        // existing direct/iroh data session. With BLE-only control (or a cold
        // temporary iroh window) there is nothing to receive that fallback a few
        // seconds later; keep waiting for Wi-Fi Direct using the full budget.
        let has_live_fallback = !big && self.active_conn().is_ok();
        let budget = data_wait_budget(big, has_live_fallback);
        if guard_zero_traffic {
            self.wfd_wait_cancelled.store(false, Ordering::SeqCst);
        }
        // On a shared Wi-Fi LAN the on-demand Iroh session can settle in a
        // few hundred ms. Give that zero-cost route a short head start before
        // asking Android to form a P2P group: Wi-Fi Direct + an active station
        // on 5 GHz is exactly where many OEM P2P stacks reject createGroup.
        // A metered/relay-only connection is deliberately not accepted here:
        // the zero-traffic guard below still requires LAN or Wi-Fi Direct.
        if guard_zero_traffic {
            let grace = tokio::time::Instant::now() + Duration::from_millis(1_800);
            while tokio::time::Instant::now() < grace {
                if let Some(conn) = self.live_wfd_conn() {
                    self.pin_wifi_direct_for_transfer();
                    self.record_nearby_activity();
                    log_debug!("nearby", "bulk data routed over Wi-Fi Direct during grace");
                    return Ok(conn);
                }
                self.refresh_channel();
                if self.wifi_direct_forced() {
                    break;
                }
                if let Some(conn) = self.live_iroh_data_conn() {
                    self.record_nearby_activity();
                    log_debug!(
                        "nearby",
                        "bulk data switched to iroh LAN before Wi-Fi Direct"
                    );
                    return Ok(conn);
                }
                if self.active_conn().is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
            if self.wfd_wait_cancelled.load(Ordering::SeqCst) {
                return Err(CoreError::Cancelled);
            }
        }
        if guard_zero_traffic {
            // A large zero-traffic send is an explicit direct-link intent, not
            // an opportunistic pre-warm: keep the tunnel forced until ready or
            // failure instead of letting an iroh LAN event abort it mid-setup.
            self.prepare_high_speed_channel_forced();
            self.pin_wifi_direct_for_transfer();
        } else {
            self.prepare_high_speed_channel();
        }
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
                self.pin_wifi_direct_for_transfer();
                self.record_nearby_activity();
                log_debug!("nearby", "bulk data routed over Wi-Fi Direct");
                return Ok(conn);
            }
            // A LAN route may come online while a P2P group is still forming.
            // For an unpinned attempt prefer it immediately (both paths are
            // zero-cost); a pinned/forced direct transfer waits for WFD.
            self.refresh_channel();
            if !self.wifi_direct_forced() {
                if let Some(conn) = self.live_iroh_data_conn() {
                    if waiting_ui {
                        self.notify_wfd_waiting(false);
                    }
                    self.record_nearby_activity();
                    log_debug!(
                        "nearby",
                        "bulk data switched to iroh data path while waiting"
                    );
                    return Ok(conn);
                }
            }
            if !self.nearby_wifi_direct_pending() {
                // No P2P attempt remains in flight. If a mobile-data fallback
                // is allowed, a connected iroh session is still usable; for the
                // guarded path there is no zero-cost route to wait for.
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
            let detail = self.wifi_direct_error().unwrap_or_else(|| {
                crate::transport::router::WIFI_DIRECT_TIMEOUT_REASON.to_string()
            });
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

    /// Connection for lightweight control/query RPC (`0x02 Data` directory
    /// listings, roots, thumbnails and deletes): same-LAN first, then the
    /// Bluetooth RFCOMM tunnel, and only fall back to the existing remote /
    /// Wi-Fi Direct data path when neither near-field route is available.
    async fn query_data_conn(&self) -> Result<Arc<dyn ConnectionHandle>> {
        if let Some(conn) = self.live_lan_conn() {
            self.record_nearby_activity();
            log_debug!("nearby", "file query routed over dedicated local-LAN tunnel");
            return Ok(conn);
        }
        if let Some(conn) = self.live_lan_iroh_conn() {
            self.record_nearby_activity();
            log_debug!("nearby", "file query routed over iroh LAN path");
            return Ok(conn);
        }
        if let Some(conn) = self.live_bt_conn() {
            self.record_nearby_activity();
            log_debug!("nearby", "file query routed over Bluetooth RFCOMM tunnel");
            return Ok(conn);
        }
        self.data_conn_for(0).await
    }

    fn live_lan_iroh_conn(&self) -> Option<Arc<dyn ConnectionHandle>> {
        let conn = self.active_conn().ok()?;
        if !conn.is_online() {
            return None;
        }
        matches!(
            conn.channel(),
            ChannelKind::Lan | ChannelKind::LocalLan
        )
        .then_some(conn)
    }

    /// One data-stream request that transparently retries on iroh when the WFD
    /// tunnel disappears after the route was selected.
    async fn data_roundtrip<T: DeserializeOwned>(
        &self,
        kind: MsgKind,
        payload: &[u8],
    ) -> Result<T> {
        let conn = self.query_data_conn().await?;
        let using_wfd = self.live_wfd_conn().is_some_and(|wfd| Arc::ptr_eq(&wfd, &conn));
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

    fn live_lan_conn(&self) -> Option<Arc<dyn ConnectionHandle>> {
        self.lan_lock()
            .as_ref()
            .filter(|link| link.conn.is_online())
            .map(|link| link.conn.clone())
    }

    fn wifi_direct_forced(&self) -> bool {
        self.lock_nearby().wifi_direct_forced()
    }

    /// Keeps a ready or in-flight Wi-Fi Direct tunnel pinned to the active
    /// transfer so an iroh LAN/path change cannot send Abort and close it
    /// between attach and the first file chunk.
    fn pin_wifi_direct_for_transfer(&self) -> bool {
        let (pinned, actions) = {
            let mut nearby = self.lock_nearby();
            let pinned = nearby.pin_wifi_direct(Instant::now());
            (pinned, nearby.drain_actions())
        };
        self.apply_nearby_actions(actions);
        pinned
    }

    fn live_wfd_conn(&self) -> Option<Arc<dyn ConnectionHandle>> {
        let conn = {
            let slot = self.wfd_lock();
            slot.current
                .as_ref()
                .filter(|current| current.conn.is_online())
                .map(|current| current.conn.clone() as Arc<dyn ConnectionHandle>)
        }?;
        // An orphan/offline slot must never route bulk data even if its socket
        // still reports online. Both the real slot and router must agree.
        if !self.lock_nearby().wifi_direct_active() {
            return None;
        }
        Some(conn)
    }

    fn installed_bt_tunnel(&self) -> Option<Arc<WfdConnection>> {
        self.bt_tunnel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|conn| !conn.is_closed())
            .cloned()
    }

    fn live_bt_conn(&self) -> Option<Arc<dyn ConnectionHandle>> {
        // The RFCOMM link can be authenticated before the nested v2 tunnel
        // handshake finishes (for example right after a small transfer or a
        // reconnect). Keep that connecting tunnel selectable: open_bi() waits
        // for its Hello exchange, whereas dropping it here made push_file()
        // fall through to Iroh and report "no active peer session" even though
        // Bluetooth was online. A closed/replaced tunnel stays ineligible.
        self.bt_tunnel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|conn| !conn.is_closed())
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

    fn peer_snapshot_locked(
        &self,
        state: &State,
        nearby: NearbyStatusSample,
        local_lan_online: bool,
    ) -> Option<PeerSnapshot> {
        let peer = state.peer.as_ref()?;
        let iroh_online = state
            .session
            .as_ref()
            .map(|s| s.conn.is_online())
            .unwrap_or(false);
        let iroh_channel = if iroh_online {
            // 优先使用当前连接实时选中的路径；路由缓存只作为实时结果不可用时的兜底。
            state
                .session
                .as_ref()
                .map(|s| s.conn.channel())
                .filter(|c| {
                    matches!(
                        c,
                        ChannelKind::Lan
                            | ChannelKind::LocalLan
                            | ChannelKind::RemoteP2p
                            | ChannelKind::Relay
                    )
                })
                .or_else(|| {
                    Some(nearby.iroh_channel)
                        .filter(|c| matches!(c, ChannelKind::RemoteP2p | ChannelKind::Relay))
                })
        } else {
            None
        };
        let channel = select_peer_channel(
            nearby.wifi_direct_active,
            local_lan_online,
            iroh_channel,
            nearby.ble_connected,
        );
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
        if let Some(transport) = self.transport_snapshot() {
            transport.network_change().await;
        }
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
        let Some(transport) = self.transport_snapshot() else {
            log_info!("iroh", "{context}: endpoint released; paths=[{paths}]");
            return;
        };
        let peer_id = conn.remote_id();
        let context = context.to_string();
        self.runtime.spawn(async move {
            let endpoint_info = transport.describe_remote(peer_id).await;
            log_info!("iroh", "{context}: {endpoint_info}; paths=[{paths}]");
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
        // 先刷新局域网地址并通过蓝牙/信令通告对端，热点开启时立刻触发 LAN 建连。
        self.refresh_lan_reachability();
        if let Some(transport) = self.transport_snapshot() {
            transport.network_change().await;
        }
        let addrs = self.local_direct_addresses();
        log_info!(
            "iroh",
            "network changed; refreshed local addrs: [{}]",
            addrs.join(", ")
        );
        if self.is_shutdown() {
            return;
        }
        self.apply_policy().await;
        if self.near_field_online() {
            return;
        }
        if self.active_conn().is_err() {
            if let Err(err) = self.reconnect().await {
                log_warn!("iroh", "network-change probe dial failed: {err}");
            }
        } else {
            self.refresh_channel();
        }
    }

    /// Called when a receiver's accept loop exits. Only the installed WFD
    /// generation may clean up the slot; an old receiver racing a replacement
    /// must leave the new connection untouched.
    fn on_wfd_connection_ended(&self, conn: &Arc<dyn ConnectionHandle>) {
        let removed = {
            let mut slot = self.wfd_lock();
            let is_current = slot.current.as_ref().is_some_and(|current| {
                let current_conn: Arc<dyn ConnectionHandle> = current.conn.clone();
                Arc::ptr_eq(&current_conn, conn)
            });
            if is_current {
                slot.pending_offer = None;
                slot.current.take()
            } else {
                None
            }
        };
        let Some(removed) = removed else {
            return;
        };
        removed.conn.close("Wi-Fi Direct receive loop ended");
        self.finish_wfd_release();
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
            } else if let Some(core) = weak.upgrade() {
                let channel = conn.channel();
                if channel == ChannelKind::LocalLan {
                    core.detach_lan_conn(&conn);
                } else if channel == ChannelKind::WifiDirect {
                    core.on_wfd_connection_ended(&conn);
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
            if let Some(transport) = self.transport_snapshot() {
                self.runtime.spawn(async move {
                    transport.network_change().await;
                });
            }
            self.wake_iroh_reconnect();
        }
    }

    async fn dial_and_handshake(
        self: &Arc<Self>,
        node_id: NodeId,
        addrs: Vec<String>,
        relay: Option<String>,
        code: Option<String>,
    ) -> Result<()> {
        let relay_for_dial = relay;
        let Some(transport) = self.ensure_iroh_transport().await? else {
            return Err(CoreError::transport("iroh endpoint is not available"));
        };
        log_info!(
            "iroh",
            "dialing {node_id}: {} direct address(es), relay={}",
            addrs.len(),
            relay_for_dial.as_deref().unwrap_or("none (discovery only)")
        );
        let conn = transport
            .connect(node_id, &addrs, relay_for_dial.as_deref())
            .await
            .map_err(|err| {
                log_warn!(
                    "iroh",
                    "dial failed for {node_id} ({} direct address(es), relay={}): {err}",
                    addrs.len(),
                    relay_for_dial.as_deref().unwrap_or("none")
                );
                err
            })?;
        match self
            .handshake_as_dialer(&conn, code, addrs, relay_for_dial)
            .await
        {
            Ok(()) => Ok(()),
            Err(err) => {
                log_warn!("iroh", "dialed {node_id} but handshake failed: {err}");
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
        let (bt_mac, ble_id) = self.local_bt_identity();
        let request = HandshakeRequest {
            version: PROTOCOL_VERSION,
            device_name: self.device_name(),
            pair_code: code,
            direct_addresses: self.local_direct_addresses(),
            relay_url: self.relay_url(),
            bt_mac,
            ble_id,
            lan_addrs: self.local_lan_addrs(),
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
        self.trust
            .set_lan_addrs(&remote, response.lan_addrs.clone());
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
        let stream_type = timeout(HANDSHAKE_TIMEOUT, read_stream_type(&mut stream.recv)).await??;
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
        let fresh_pair = request.pair_code.is_some();
        let mut accepted = trusted;
        let mut reason: Option<String> = None;
        // A supplied code always wins: an explicit re-pair must present the
        // fresh code even if this NodeID was previously trusted.
        if let Some(code) = request.pair_code.as_deref() {
            let policy_peer = remote.to_string();
            match self.pairing.validate_and_consume_for(&policy_peer, code) {
                pairing::PairingVerdict::Accepted => accepted = true,
                pairing::PairingVerdict::Invalid {
                    destroyed: true, ..
                } => {
                    accepted = false;
                    reason =
                        Some("invalid pairing code; too many failures, request a new code".into());
                }
                pairing::PairingVerdict::Backoff { .. } => {
                    accepted = false;
                    reason = Some("too many pairing attempts; try again later".into());
                }
                pairing::PairingVerdict::Expired => {
                    accepted = false;
                    reason = Some("pairing code expired".into());
                }
                pairing::PairingVerdict::NoPending => {
                    accepted = false;
                    reason = Some("no live pairing code".into());
                }
                pairing::PairingVerdict::Invalid { .. } => {
                    accepted = false;
                    reason = Some("invalid or expired pairing code".into());
                }
            }
        } else if !trusted {
            reason = Some("device is not paired".into());
        }
        let (direct_addresses, current_relay_url, current_lan_addrs) = (
            self.local_direct_addresses(),
            self.relay_url(),
            self.local_lan_addrs(),
        );
        if !accepted {
            let response = HandshakeResponse {
                version: PROTOCOL_VERSION,
                accepted: false,
                device_name: self.device_name(),
                reason: reason.clone(),
                channel: Some(conn.channel().label().to_string()),
                direct_addresses,
                relay_url: current_relay_url,
                lan_addrs: current_lan_addrs,
            };
            write_json_frame(&mut stream.send, MsgKind::Handshake, &response).await?;
            stream.send.shutdown().await?;
            return Err(CoreError::Unauthorized(
                reason.unwrap_or_else(|| "rejected".into()),
            ));
        }
        // Persist the host's side of the trust decision BEFORE telling the
        // dialer that it was accepted. Previously the response was sent first:
        // if the process was interrupted here, or the phone disconnected while
        // the host was still writing, the phone could already report success
        // while the host never committed (or only partly committed) the peer.
        let phone_mac = request
            .bt_mac
            .as_deref()
            .map(|m| m.trim().to_ascii_uppercase())
            .filter(|m| !m.is_empty() && m != "02:00:00:00:00:00");
        let phone_ble = request
            .ble_id
            .as_deref()
            .map(|b| b.trim().to_string())
            .filter(|b| !b.is_empty());
        let name = request.device_name;
        let previous_bt_mac = if fresh_pair {
            let remote_key = remote.to_string();
            self.trust
                .peers()
                .into_iter()
                .find(|peer| peer.node_id == remote_key)
                .and_then(|peer| peer.bt_mac)
                .map(|mac| mac.trim().to_ascii_uppercase())
                .filter(|mac| !mac.is_empty() && mac != "02:00:00:00:00:00")
        } else {
            None
        };
        if fresh_pair {
            // Re-pair starts from a clean trust record: old Bluetooth data and
            // other stale peers must not survive as key material in the cache.
            self.trust.remove(&remote)?;
        }
        let added = self.trust.add(&remote, name.clone())?;
        self.trust.set_lan_addrs(&remote, request.lan_addrs.clone());
        if fresh_pair {
            self.trust.retain_only(&remote)?;
            // Android 10+ hides its classic Bluetooth address. A re-pair of an
            // already trusted phone must not discard the address we learned
            // earlier, or the desktop waits 30 s for a discoverable marker.
            let stored_bt_mac = phone_mac.clone().or(previous_bt_mac);
            if let Some(mac) = stored_bt_mac.as_deref() {
                self.trust.set_bt_mac(&remote, mac);
            }
            *self.network_pair.lock().unwrap_or_else(|e| e.into_inner()) = Some(NetworkPairPeer {
                node_id: remote.to_string(),
                device_name: name.clone(),
                bt_mac: stored_bt_mac.clone(),
                ble_id: phone_ble.clone(),
                paired_ms: added.paired_ms,
            });
            log_info!(
                "pairing",
                "network pairing accepted {} (bt_mac={:?}, ble_id={:?})",
                remote,
                stored_bt_mac,
                phone_ble
            );
        }
        let response = HandshakeResponse {
            version: PROTOCOL_VERSION,
            accepted: true,
            device_name: self.device_name(),
            reason: None,
            channel: Some(conn.channel().label().to_string()),
            direct_addresses,
            relay_url: current_relay_url,
            lan_addrs: current_lan_addrs,
        };
        timeout(
            HANDSHAKE_TIMEOUT,
            write_json_frame(&mut stream.send, MsgKind::Handshake, &response),
        )
        .await??;
        timeout(HANDSHAKE_TIMEOUT, stream.send.shutdown()).await??;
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
                if msg.text.is_empty() {
                    return Ok(());
                }
                // 仅登记内容哈希以抑制本端回显；真正的新消息只按 msg_id 去重，
                // 避免相同文本在新 msg_id 下（重抄/跨通道回退）被误丢弃。
                self.clipboard.remember(clipboard_hash_text(&msg.text));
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
            MsgKind::ClipboardBatch => {
                let msg: ClipboardBatchMsg = serde_json::from_slice(&payload)?;
                let mut acked = Vec::new();
                let mut texts = Vec::new();
                for item in msg.items {
                    if !item.msg_id.is_empty() {
                        acked.push(item.msg_id.clone());
                    }
                    if item.text.is_empty() {
                        continue;
                    }
                    self.clipboard.remember(clipboard_hash_text(&item.text));
                    let admitted = item.msg_id.is_empty() || self.msg_deduper.admit(&item.msg_id);
                    if admitted {
                        texts.push(item.text);
                    }
                }
                if !texts.is_empty() || msg.final_chunk {
                    if let Some(cb) = self.callbacks() {
                        cb.on_clipboard_batch_chunk(texts, msg.final_chunk);
                    }
                }
                let ack = ClipboardAckMsg { msg_ids: acked };
                write_json_frame(&mut stream.send, MsgKind::ClipboardAck, &ack).await?;
                stream.send.shutdown().await?;
            }
            MsgKind::ClipboardAck => {
                let ack: ClipboardAckMsg = serde_json::from_slice(&payload)?;
                if let Some(cb) = self.callbacks() {
                    cb.on_clipboard_ack(ack.msg_ids);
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
                let result = self
                    .files
                    .thumbnail_jpeg_async(&req.root, &req.rel, crate::files::THUMB_SIZE)
                    .await;
                let reply: Reply<ThumbnailData> = match result {
                    Ok(bytes) => Reply::Ok(ThumbnailData::new_jpeg(&bytes)),
                    Err(err) => Reply::Err(err.to_string()),
                };
                write_json_frame(&mut stream.send, MsgKind::ThumbnailReply, &reply).await?;
                stream.send.shutdown().await?;
            }
            MsgKind::TextPreviewRequest => {
                let req: TextPreviewRequestMsg = serde_json::from_slice(&payload)?;
                let reply: Reply<TextPreviewData> =
                    match self.files.read_text_preview(&req.root, &req.rel, req.max_bytes) {
                        Ok(preview) => Reply::Ok(TextPreviewData {
                            text: preview.text,
                            truncated: preview.truncated,
                            total_size: preview.total_size,
                        }),
                        Err(err) => Reply::Err(err.to_string()),
                    };
                write_json_frame(&mut stream.send, MsgKind::TextPreviewReply, &reply).await?;
                stream.send.shutdown().await?;
            }
            MsgKind::ImagePreviewRequest => {
                let req: ImagePreviewRequestMsg = serde_json::from_slice(&payload)?;
                let result = self
                    .files
                    .image_preview_async(&req.root, &req.rel, req.max_edge)
                    .await;
                let reply: Reply<ImagePreviewData> = match result {
                    Ok(preview) => Reply::Ok(ImagePreviewData::new(
                        &preview.mime,
                        preview.width,
                        preview.height,
                        &preview.bytes,
                    )),
                    Err(err) => Reply::Err(err.to_string()),
                };
                write_json_frame(&mut stream.send, MsgKind::ImagePreviewReply, &reply).await?;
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
                if !meta.msg_id.is_empty() && !self.msg_deduper.admit(&meta.msg_id) {
                    log_debug!(
                        "clipboard",
                        "duplicate clipboard image dropped ({})",
                        meta.msg_id
                    );
                    return Ok(());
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
            MsgKind::RenameRequest => {
                let req: RenameRequestMsg = serde_json::from_slice(&payload)?;
                let reply: Reply<FileEntry> =
                    match self.files.rename_entry(&req.root, &req.rel, &req.new_name) {
                        Ok(entry) => {
                            log_info!(
                                "files",
                                "renamed {} to {} at peer request",
                                req.rel,
                                entry.name
                            );
                            Reply::Ok(entry)
                        }
                        Err(err) => Reply::Err(err.to_string()),
                    };
                write_json_frame(&mut stream.send, MsgKind::RenameReply, &reply).await?;
                stream.send.shutdown().await?;
            }
            MsgKind::DeleteEntryRequest => {
                let req: DeleteEntryRequestMsg = serde_json::from_slice(&payload)?;
                let reply: Reply<()> = match self.files.delete_entry(&req.root, &req.rel) {
                    Ok(()) => {
                        log_info!("files", "moved {} to recycle bin at peer request", req.rel);
                        Reply::Ok(())
                    }
                    Err(err) => Reply::Err(err.to_string()),
                };
                write_json_frame(&mut stream.send, MsgKind::DeleteEntryReply, &reply).await?;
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
            Some("start"),
        );
        let transfer = TransferGuard::new(
            self,
            &transfer_id,
            &name,
            TransferDirection::Receive,
            total,
        );

        let dest = match self.output.prepare(&start.rel) {
            Ok(path) => path,
            Err(err) => {
                let reply: Reply<FileResumeMsg> = Reply::Err(err.to_string());
                write_json_frame(&mut stream.send, MsgKind::FileAck, &reply).await?;
                transfer.finish(false, Some(err.to_string()));
                return Ok(());
            }
        };
        if dest.is_dir() {
            let reply: Reply<FileResumeMsg> = Reply::Err("destination is a directory".into());
            write_json_frame(&mut stream.send, MsgKind::FileAck, &reply).await?;
            transfer.finish(false, Some("destination is a directory".into()));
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
                Some("chunk"),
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

        if let Err(err) = &outcome {
            if should_discard_partial_on_error(err) {
                receiver.discard_partial().await;
            }
        }
        match &outcome {
            Ok(path) => {
                self.set_transfer_meta(&transfer_id, None, Some(path.display().to_string()));
                log_info!("files", "saved incoming file to {}", path.display());
            }
            Err(err) => {
                log_warn!(
                    "files",
                    "failed to receive {} ({total} bytes): {err}",
                    name
                );
                let ack: Reply<FileAckMsg> = Reply::Err(err.to_string());
                let _ = write_json_frame(&mut stream.send, MsgKind::FileAck, &ack).await;
                let _ = stream.send.shutdown().await;
            }
        }
        transfer.finish(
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
            streaming_sha256: true,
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
            Some("start"),
        );
        let control = self.register_control(&transfer_id);
        let transfer = TransferGuard::new(
            self,
            &transfer_id,
            &name,
            TransferDirection::Send,
            total,
        );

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
                transfer.finish(false, Some(final_err.to_string()));
                return Err(final_err);
            }
        };
        if kind != MsgKind::FileResume {
            let err = CoreError::protocol("expected file resume");
            transfer.finish(false, Some(err.to_string()));
            return Err(err);
        }
        let resume: FileResumeMsg = serde_json::from_slice(&payload)?;
        let start_offset = align_offset(resume.start_offset.min(total), CHUNK_SIZE as u64);
        let mut sender = ChunkSender::open(&src).await?;
        self.set_transfer_phase(&transfer_id, "chunk");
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
                Some("chunk"),
            );
        };
        let mut outcome = tokio::select! {
            res = async {
                sender
                    .send(&mut stream.send, start_offset, total, &control, progress)
                    .await?;
                let whole_hash = sender.whole_sha256().ok_or_else(|| {
                    CoreError::Transfer("streaming hash did not cover the whole file".into())
                })?;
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
        transfer.finish(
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

    fn set_transfer_meta(
        &self,
        transfer_id: &str,
        channel: Option<String>,
        saved_path: Option<String>,
    ) {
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
        channel_display_name(self.channel()).to_string()
    }

    /// Advances the visible stage of a live transfer without inventing byte
    /// progress. The stage is persisted on the last update, so a later failure
    /// keeps the stage where it happened.
    fn set_transfer_phase(&self, transfer_id: &str, phase: &str) {
        let snapshot = self.lock_state().transfers.get(transfer_id).cloned();
        if let Some(update) = snapshot {
            if update.state == TransferState::Active {
                self.emit_progress(
                    transfer_id,
                    update.direction,
                    &update.name,
                    update.total,
                    update.transferred,
                    TransferState::Active,
                    None,
                    Some(phase),
                );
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
        mut state: TransferState,
        error: Option<String>,
        phase: Option<&str>,
    ) {
        let (control, channel, saved_path, previous_phase) = {
            let guard = self.lock_state();
            let (ch, path) = guard
                .transfer_meta
                .get(transfer_id)
                .cloned()
                .unwrap_or((None, None));
            let previous_phase = guard
                .transfers
                .get(transfer_id)
                .and_then(|update| update.phase.clone());
            (
                guard.controls.get(transfer_id).cloned(),
                ch,
                path,
                previous_phase,
            )
        };
        // Active updates may advance the stage; paused/terminal updates keep
        // the last true stage so a failure is never mislabeled as a different
        // stage (nor hidden behind a generic WFD message).
        let phase_for_update = if state == TransferState::Active {
            phase.map(str::to_string).or(previous_phase)
        } else {
            previous_phase
        };
        if let Some(control) = control {
            if control.is_cancelled()
                && matches!(state, TransferState::Active | TransferState::Paused)
            {
                return;
            }
            if control.is_paused() && state == TransferState::Active {
                state = TransferState::Paused;
            }
        }
        // Active byte progress is high-frequency and gated to 150 ms. A stage
        // transition is always emitted immediately so "校验中" can replace
        // "准备中" without waiting for the first chunk.
        {
            let now = Instant::now();
            let mut guard = self.lock_state();
            if state == TransferState::Active {
                let same_phase = guard
                    .transfers
                    .get(transfer_id)
                    .and_then(|update| update.phase.as_deref())
                    == phase_for_update.as_deref();
                if same_phase {
                    if let Some(last) = guard.progress_emits.get(transfer_id) {
                        if now.duration_since(*last) < Duration::from_millis(150) {
                            return;
                        }
                    }
                }
                guard.progress_emits.insert(transfer_id.to_string(), now);
            } else {
                guard.progress_emits.remove(transfer_id);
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
            phase: phase_for_update,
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
            None,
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
        if let Some(link) = self.lan_lock().take() {
            let _ = link.shutdown.send(true);
            link.conn.close("shutdown");
        }
        if let Some(transport) = self.transport_snapshot() {
            transport.close().await;
        }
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

fn spawn_lan_listener(core: Weak<AirLoomCore>, listener: tokio::net::TcpListener) {
    tokio::spawn(async move {
        loop {
            let Some(strong) = core.upgrade() else { break };
            if strong.is_shutdown() {
                break;
            }
            let (mut stream, _addr) = match listener.accept().await {
                Ok(v) => v,
                Err(err) => {
                    log_warn!("lan", "accept error: {err}");
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    continue;
                }
            };
            let core_for_task = strong.clone();
            tokio::spawn(async move {
                let _ = stream.set_nodelay(true);
                let peer = match timeout(Duration::from_secs(6), lan::read_hello(&mut stream)).await
                {
                    Ok(Ok(peer)) => peer,
                    _ => return,
                };
                if !core_for_task.trust.is_trusted(&peer) {
                    log_warn!("lan", "rejected untrusted LAN peer {}", peer);
                    return;
                }
                // 在回 Hello 之前仲裁重复连接：若本端已有更优/等价健康链路，
                // 直接关闭流而不回包，拨号端读不到 Hello 就不会安装这条注定
                // 被关闭的链路，从根源消除双端互相踢线与反复“LAN link lost”。
                if !core_for_task.admit_lan_link(peer, WfdRole::Host) {
                    return;
                }
                match timeout(
                    Duration::from_secs(6),
                    lan::write_hello(&mut stream, &core_for_task.local_id()),
                )
                .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => {
                        log_warn!("lan", "hello reply failed: {err}");
                        return;
                    }
                    Err(_) => return,
                }
                core_for_task.spawn_lan_transport(stream, peer, WfdRole::Host);
            });        }
    });
}

fn start_lan_connector(core: Weak<AirLoomCore>) {
    let Some(initial) = core.upgrade() else {
        return;
    };
    let wake = Arc::clone(&initial.lan_wake_notify);
    drop(initial);
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(1));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = ticker.tick() => {}
                _ = wake.notified() => {}
            }
            let Some(strong) = core.upgrade() else { break };
            if strong.is_shutdown() {
                break;
            }
            if strong.lan_link_installed() {
                continue;
            }
            let peers = strong.trust.peers();
            let own_ips: Vec<IpAddr> = {
                let mut ips: Vec<IpAddr> = if strong.lan_listen_port > 0 {
                    lan::local_lan_addresses(strong.lan_listen_port)
                        .iter()
                        .filter_map(|raw| raw.parse::<SocketAddr>().ok())
                        .map(|addr| addr.ip())
                        .collect()
                } else {
                    Vec::new()
                };
                let bind_ip = strong.config.lan_bind_addr.ip();
                if !bind_ip.is_unspecified() && !ips.contains(&bind_ip) {
                    ips.push(bind_ip);
                }
                ips
            };
            'peers: for trusted in peers {
                if strong.lan_link_installed() || strong.is_shutdown() {
                    break;
                }
                let Ok(peer) = trusted.node_id.parse::<NodeId>() else {
                    continue;
                };
                if peer == strong.local_id() {
                    continue;
                }
                for sock in lan::dial_candidates(
                    &trusted.lan_addrs,
                    strong.lan_listen_port,
                    &own_ips,
                ) {
                    if strong.lan_link_installed() {
                        break 'peers;
                    }
                    let connect =
                        timeout(Duration::from_millis(1200), TcpStream::connect(sock)).await;
                    let Ok(Ok(mut stream)) = connect else {
                        continue;
                    };
                    let _ = stream.set_nodelay(true);
                    match timeout(
                        Duration::from_millis(1200),
                        lan::write_hello(&mut stream, &strong.local_id()),
                    )
                    .await
                    {
                        Ok(Ok(())) => {}
                        _ => continue,
                    }
                    let reply =
                        timeout(Duration::from_millis(1200), lan::read_hello(&mut stream)).await;
                    let Ok(Ok(remote)) = reply else {
                        continue;
                    };
                    if remote != peer {
                        log_warn!(
                            "lan",
                            "hello identity mismatch: expected {peer}, got {remote}"
                        );
                        continue;
                    }
                    let installed = strong.spawn_lan_transport(stream, peer, WfdRole::Client);
                    if installed || strong.lan_link_installed() {
                        break 'peers;
                    }
                }
            }
        }
    });
}

fn start_policy_timer(core: Weak<AirLoomCore>) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(1));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            let Some(strong) = core.upgrade() else { break };
            if strong.is_shutdown() {
                break;
            }
            strong.apply_policy().await;
        }
    });
}

fn spawn_accept_loop(core: Weak<AirLoomCore>) {
    tokio::spawn(async move {
        loop {
            let Some(strong) = core.upgrade() else { break };
            if strong.is_shutdown() {
                break;
            }
            let Some(transport) = strong.transport_snapshot() else {
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            };
            match transport.accept().await {
                Ok(Some(conn)) => {
                    let core = strong.clone();
                    tokio::spawn(async move {
                        if let Err(err) = core.respond_handshake(conn.clone()).await {
                            log_warn!("pairing", "rejected inbound connection: {err}");
                            conn.close("handshake rejected");
                        }
                    });
                }
                Ok(None) => {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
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
                        strong
                            .last_iroh_rx_ms
                            .load(std::sync::atomic::Ordering::Relaxed),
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

/// Keeps the LAN path honest: a half-open TCP tunnel left behind by a Wi-Fi
/// switch can otherwise keep `lan_online()` true forever and suppress Iroh.
fn start_lan_heartbeat(core: Weak<AirLoomCore>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(HEARTBEAT_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        interval.tick().await;
        let mut misses: u32 = 0;
        loop {
            interval.tick().await;
            let Some(strong) = core.upgrade() else { break };
            if strong.is_shutdown() {
                break;
            }
            let conn = strong
                .lan_lock()
                .as_ref()
                .map(|link| link.conn.clone());
            let Some(conn) = conn else {
                misses = 0;
                continue;
            };
            if !conn.is_online() {
                misses = 0;
                continue;
            }
            match timeout(Duration::from_millis(2000), heartbeat_ping(&conn)).await {
                Ok(Ok(())) => {
                    misses = 0;
                    strong.lan_last_ok_ms.store(now_ms(), Ordering::Relaxed);
                }
                Ok(Err(_)) | Err(_) => {
                    misses = misses.saturating_add(1);
                    if misses >= LAN_HEARTBEAT_FAILURES {
                        log_warn!(
                            "lan",
                            "LAN heartbeat lost ({misses} misses); detaching half-open tunnel"
                        );
                        strong.detach_lan_conn(&conn);
                        misses = 0;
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
            strong.tick_bluetooth();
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
            if !strong.iroh_dial_allowed() {
                backoff_idx = 0;
                let notify = strong.iroh_reconnect_notify.clone();
                drop(strong);
                tokio::select! {
                    _ = notify.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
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
                    if let Some(transport) = strong.transport_snapshot() {
                        transport.network_change().await;
                    }
                }
            }
        }
    });
}

fn batch_chunk_count(items: &[ClipboardBatchItem], max_bytes: usize) -> usize {
    let mut total = 0usize;
    let mut count = 0usize;
    for item in items {
        let estimate = item.text.len() + item.msg_id.len() + 48;
        if count > 0 && total + estimate > max_bytes {
            break;
        }
        total += estimate;
        count += 1;
    }
    count.max(1).min(items.len())
}

async fn send_batch_chunk(
    conn: &Arc<dyn ConnectionHandle>,
    items: &[ClipboardBatchItem],
    final_chunk: bool,
) -> Result<Vec<String>> {
    let payload = serde_json::to_vec(&ClipboardBatchMsg {
        items: items.to_vec(),
        final_chunk,
    })?;
    let mut stream = conn.open_bi().await?;
    write_stream_type(&mut stream.send, StreamType::Control).await?;
    write_frame(&mut stream.send, MsgKind::ClipboardBatch, &payload).await?;
    stream.send.shutdown().await?;
    let (kind, reply) = timeout(REQUEST_TIMEOUT, read_frame(&mut stream.recv)).await??;
    if kind != MsgKind::ClipboardAck {
        return Err(CoreError::protocol(
            "expected clipboard batch acknowledgement",
        ));
    }
    let ack: ClipboardAckMsg = serde_json::from_slice(&reply)?;
    Ok(ack.msg_ids)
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

/// Only user cancellation or a hash-integrity failure invalidates a partial
/// file. Recoverable interruptions (socket close, timeout, IO) keep the
/// verified `.airloom-part` so retrying the same send resumes via FileResume.
fn should_discard_partial_on_error(err: &CoreError) -> bool {
    match err {
        CoreError::Cancelled => true,
        CoreError::Transfer(message) => message.contains("hash mismatch"),
        _ => false,
    }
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
    use crate::pairing::PAIRING_BACKOFF_BASE_MS;

    #[test]
    fn explicit_push_route_modes_accept_force_and_alias_names() {
        assert_eq!(parse_push_route("force_wfd").unwrap(), PushRoute::WifiDirect);
        assert_eq!(
            parse_push_route("force_remote").unwrap(),
            PushRoute::Iroh
        );
        assert_eq!(parse_push_route("wifi_direct").unwrap(), PushRoute::WifiDirect);
        assert_eq!(parse_push_route("iroh").unwrap(), PushRoute::Iroh);
        assert!(parse_push_route("unknown_mode").is_err());
    }


    fn core_config(dir: &Path, name: &str) -> CoreConfig {
        CoreConfig::new(dir, name)
            .with_bind_addr("127.0.0.1:0".parse().unwrap())
            .with_lan_bind_addr("127.0.0.1:0".parse().unwrap())
            .with_relay(RelaySetting::Disabled)
    }

    async fn tcp_pair() -> (TcpStream, TcpStream) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test tcp pair");
        let addr = listener.local_addr().unwrap();
        let (client, server) = tokio::join!(TcpStream::connect(addr), listener.accept());
        (client.unwrap(), server.unwrap().0)
    }

    async fn wait_until_test(mut condition: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if condition() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// 启动两个互信节点。`lan_addrs` 故意填不可拨号的地址：仅用于让
    /// `has_trusted_lan_target()` 为真，同时避免后台拨号循环干扰测试。
    async fn lan_test_pair() -> (
        tempfile::TempDir,
        tempfile::TempDir,
        Arc<AirLoomCore>,
        Arc<AirLoomCore>,
    ) {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let a = AirLoomCore::start(core_config(dir_a.path(), "Alpha"))
            .await
            .unwrap();
        let b = AirLoomCore::start(core_config(dir_b.path(), "Bravo"))
            .await
            .unwrap();
        a.trust.add(&b.local_id(), "Bravo").unwrap();
        b.trust.add(&a.local_id(), "Alpha").unwrap();
        a.trust
            .set_lan_addrs(&b.local_id(), vec!["100.64.0.1:47821".into()]);
        b.trust
            .set_lan_addrs(&a.local_id(), vec!["100.64.0.2:47821".into()]);
        (dir_a, dir_b, a, b)
    }

    fn lan_generation(core: &AirLoomCore) -> Option<u64> {
        core.lan_lock().as_ref().map(|link| link.generation)
    }

    fn lan_role(core: &AirLoomCore) -> Option<WfdRole> {
        core.lan_lock().as_ref().map(|link| link.role)
    }

    fn lan_live_conn(core: &AirLoomCore) -> Option<Arc<dyn ConnectionHandle>> {
        core.live_lan_conn()
    }

    fn mark_ble_connected_for_test(core: &AirLoomCore) {
        core.lock_nearby()
            .on_event(RouterEvent::BleConnected, Instant::now());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn healthy_lan_link_survives_repeated_peer_address_broadcasts() {
        let (_da, _db, a, b) = lan_test_pair().await;
        let (sa, sb) = tcp_pair().await;
        assert!(a.spawn_lan_transport(sa, b.local_id(), WfdRole::Client));
        assert!(b.spawn_lan_transport(sb, a.local_id(), WfdRole::Host));
        assert!(
            wait_until_test(|| a.lan_online() && b.lan_online()).await,
            "LAN link never became online"
        );
        let gen_a = lan_generation(&a).unwrap();
        let gen_b = lan_generation(&b).unwrap();
        let conn_a = lan_live_conn(&a).unwrap();
        let conn_b = lan_live_conn(&b).unwrap();

        // 模拟热点双栈地址重复广播 + 本机接口刷新 + 网络事件温和复位。
        for i in 0..4 {
            let peer_addrs = vec![
                "172.26.133.5:47821".to_string(),
                format!("[2409:8931:8a85:a2b::{i}]:47821"),
            ];
            assert!(a.trust.set_lan_addrs(&b.local_id(), peer_addrs.clone()));
            assert!(b.trust.set_lan_addrs(&a.local_id(), peer_addrs));
            a.refresh_lan_reachability();
            b.refresh_lan_reachability();
            a.reset_stale_lan_connection();
            b.reset_stale_lan_connection();
            a.lan_wake_notify.notify_waiters();
            b.lan_wake_notify.notify_waiters();
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        // 再让拨号循环经过至少一个周期。
        tokio::time::sleep(Duration::from_millis(1100)).await;

        assert_eq!(lan_generation(&a), Some(gen_a), "healthy link A was replaced");
        assert_eq!(lan_generation(&b), Some(gen_b), "healthy link B was replaced");
        assert!(Arc::ptr_eq(&conn_a, &lan_live_conn(&a).unwrap()));
        assert!(Arc::ptr_eq(&conn_b, &lan_live_conn(&b).unwrap()));
        assert!(a.lan_online() && b.lan_online());
        assert_eq!(a.status().channel, ChannelKind::LocalLan);
        assert_eq!(a.status().channel_label, "局域网");
        assert_eq!(b.status().channel, ChannelKind::LocalLan);
        assert_eq!(b.status().channel_label, "局域网");
        a.shutdown().await;
        b.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn replacing_lan_link_keeps_route_on_lan_without_bluetooth_dip() {
        let (_da, _db, a, b) = lan_test_pair().await;
        let (small, large, small_id, large_id) = if a.local_id().to_string() <= b.local_id().to_string()
        {
            (Arc::clone(&a), Arc::clone(&b), a.local_id(), b.local_id())
        } else {
            (Arc::clone(&b), Arc::clone(&a), b.local_id(), a.local_id())
        };
        // 蓝牙在线：若 LAN 状态短暂丢失，顶部通道会立刻显示「蓝牙」。
        mark_ble_connected_for_test(&small);
        mark_ble_connected_for_test(&large);

        // 先建立非优选链路 Y：较大节点主动拨号(Client)，较小节点接受(Host)。
        let (s_y, l_y) = tcp_pair().await;
        assert!(large.spawn_lan_transport(l_y, small_id, WfdRole::Client));
        assert!(small.spawn_lan_transport(s_y, large_id, WfdRole::Host));
        assert!(
            wait_until_test(|| small.lan_online() && large.lan_online()).await,
            "non-preferred LAN link never came online"
        );
        assert_eq!(small.status().channel, ChannelKind::LocalLan);
        assert_eq!(large.status().channel, ChannelKind::LocalLan);
        let old_gen_small = lan_generation(&small).unwrap();
        let old_gen_large = lan_generation(&large).unwrap();
        let old_conn_small = lan_live_conn(&small).unwrap();

        // 优选链路 X：较小节点主动拨号(Client)，较大节点接受(Host)。
        let (s_x, l_x) = tcp_pair().await;
        assert!(
            small.spawn_lan_transport(s_x, large_id, WfdRole::Client),
            "preferred link must take over the non-preferred one"
        );
        let new_gen_small = lan_generation(&small).unwrap();
        assert_ne!(new_gen_small, old_gen_small);
        // 新链路握手完成前也必须保持「局域网」，不能闪回「蓝牙」。
        assert_eq!(small.status().channel, ChannelKind::LocalLan);
        assert_eq!(small.status().channel_label, "局域网");
        assert!(!old_conn_small.is_online());

        // 等待旧小端链路的读任务退出，旧 generation 不得清掉新链路。
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(lan_generation(&small), Some(new_gen_small));
        assert_eq!(small.status().channel, ChannelKind::LocalLan);

        // 大端的旧链路被小端关闭后退出：仍处于重连宽限内，保持局域网而非蓝牙。
        assert!(
            wait_until_test(|| lan_generation(&large).is_none()
                || lan_generation(&large) != Some(old_gen_large))
                .await,
            "old link on large side never exited"
        );
        assert_eq!(
            large.status().channel,
            ChannelKind::LocalLan,
            "old link exit must not downgrade the route to Bluetooth"
        );
        assert_eq!(large.status().channel_label, "局域网");

        // 大端安装同一条优选链路 X，双端收敛到同一条连接。
        assert!(large.spawn_lan_transport(l_x, small_id, WfdRole::Host));
        assert!(
            wait_until_test(|| small.lan_online() && large.lan_online()).await,
            "replacement LAN link never came online"
        );
        assert_eq!(lan_role(&small), Some(WfdRole::Client));
        assert_eq!(lan_role(&large), Some(WfdRole::Host));
        assert_ne!(lan_generation(&large).unwrap(), old_gen_large);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(small.status().channel, ChannelKind::LocalLan);
        assert_eq!(large.status().channel, ChannelKind::LocalLan);
        assert_eq!(small.status().channel_label, "局域网");
        assert_eq!(large.status().channel_label, "局域网");
        small.shutdown().await;
        large.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_dual_dial_converges_to_single_stable_preferred_link() {
        let (_da, _db, a, b) = lan_test_pair().await;
        let (small, large, small_id, large_id) = if a.local_id().to_string() <= b.local_id().to_string()
        {
            (Arc::clone(&a), Arc::clone(&b), a.local_id(), b.local_id())
        } else {
            (Arc::clone(&b), Arc::clone(&a), b.local_id(), a.local_id())
        };
        mark_ble_connected_for_test(&small);
        mark_ble_connected_for_test(&large);

        let (x_small, x_large) = tcp_pair().await;
        let (y_small, y_large) = tcp_pair().await;
        let barrier = Arc::new(tokio::sync::Barrier::new(4));
        let mut handles = Vec::new();
        {
            let core = Arc::clone(&small);
            let barrier = Arc::clone(&barrier);
            handles.push(tokio::spawn(async move {
                barrier.wait().await;
                core.spawn_lan_transport(x_small, large_id, WfdRole::Client)
            }));
        }
        {
            let core = Arc::clone(&large);
            let barrier = Arc::clone(&barrier);
            handles.push(tokio::spawn(async move {
                barrier.wait().await;
                core.spawn_lan_transport(x_large, small_id, WfdRole::Host)
            }));
        }
        {
            let core = Arc::clone(&small);
            let barrier = Arc::clone(&barrier);
            handles.push(tokio::spawn(async move {
                barrier.wait().await;
                core.spawn_lan_transport(y_small, large_id, WfdRole::Host)
            }));
        }
        {
            let core = Arc::clone(&large);
            let barrier = Arc::clone(&barrier);
            handles.push(tokio::spawn(async move {
                barrier.wait().await;
                core.spawn_lan_transport(y_large, small_id, WfdRole::Client)
            }));
        }
        for handle in handles {
            handle.await.unwrap();
        }

        assert!(
            wait_until_test(|| small.lan_online() && large.lan_online()).await,
            "concurrent dials never converged to an online LAN link"
        );
        assert_eq!(lan_role(&small), Some(WfdRole::Client));
        assert_eq!(lan_role(&large), Some(WfdRole::Host));
        let gen_small = lan_generation(&small).unwrap();
        let gen_large = lan_generation(&large).unwrap();

        // 稳定后再次收到重复拨号：健康连接必须保持不动。
        let (z_small, z_large) = tcp_pair().await;
        drop(z_small);
        assert!(!large.spawn_lan_transport(z_large, small_id, WfdRole::Client));
        // 给潜在竞态/心跳一个窗口，确认没有互相踢线。
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(lan_generation(&small), Some(gen_small));
        assert_eq!(lan_generation(&large), Some(gen_large));
        assert!(small.lan_online() && large.lan_online());
        assert_eq!(small.status().channel, ChannelKind::LocalLan);
        assert_eq!(large.status().channel, ChannelKind::LocalLan);
        assert_eq!(small.status().channel_label, "局域网");
        assert_eq!(large.status().channel_label, "局域网");
        small.shutdown().await;
        large.shutdown().await;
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
    fn partial_file_cleanup_only_triggers_on_cancel_or_hash_mismatch() {
        assert!(should_discard_partial_on_error(&CoreError::Cancelled));
        assert!(should_discard_partial_on_error(&CoreError::Transfer(
            "chunk hash mismatch at offset 524288".into()
        )));
        assert!(should_discard_partial_on_error(&CoreError::Transfer(
            "whole-file hash mismatch: expected aa, got bb".into()
        )));
        assert!(!should_discard_partial_on_error(&CoreError::Io(
            std::io::ErrorKind::UnexpectedEof.into()
        )));
        assert!(!should_discard_partial_on_error(&CoreError::NoSession));
        assert!(!should_discard_partial_on_error(&CoreError::protocol(
            "expected file end"
        )));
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
        nearby_chunks: Mutex<Vec<Vec<u8>>>,
        states: Mutex<Vec<bool>>,
        images: Mutex<Vec<(String, Vec<u8>, Option<String>)>>,
        wfd_prepares: std::sync::atomic::AtomicUsize,
        wfd_stops: std::sync::atomic::AtomicUsize,
        wfd_peer_aborts: Mutex<Vec<String>>,
        wfd_chunks: Mutex<Vec<Vec<u8>>>,
        wfd_hash_activity: AtomicUsize,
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
        fn on_nearby_chunk(&self, data: Vec<u8>) {
            self.nearby_chunks.lock().unwrap().push(data);
        }
        fn on_bluetooth_bytes(&self, data: Vec<u8>) {
            self.bytes.lock().unwrap().push(data);
        }
        fn on_bluetooth_state(&self, connected: bool) {
            self.states.lock().unwrap().push(connected);
        }
        fn on_wfd_chunk(&self, data: Vec<u8>) {
            self.wfd_chunks.lock().unwrap().push(data);
        }
        fn on_wfd_hash_activity(&self) {
            self.wfd_hash_activity.fetch_add(1, Ordering::SeqCst);
        }
        fn on_wifi_direct_prepare(&self) {
            self.wfd_prepares.fetch_add(1, Ordering::SeqCst);
        }
        fn on_wifi_direct_stop(&self, _reason: String) {
            self.wfd_stops.fetch_add(1, Ordering::SeqCst);
        }
        fn on_wifi_direct_offer(&self, _offer: WifiDirectOffer) {}
        fn on_wifi_direct_peer_abort(&self, reason: String) {
            self.wfd_peer_aborts.lock().unwrap().push(reason);
        }
    }

    /// Drives a trusted host/client BtLink handshake to Ready on both ends.
    fn connect_bt_pair(
        host: &Arc<AirLoomCore>,
        host_cb: &Arc<CaptureCallbacks>,
        client: &Arc<AirLoomCore>,
        client_cb: &Arc<CaptureCallbacks>,
    ) {
        host_cb.bytes.lock().unwrap().clear();
        client_cb.bytes.lock().unwrap().clear();
        let hello = client
            .bt_attach(16384, Some(host.local_id().to_string()))
            .unwrap();
        assert!(!hello.is_empty());
        assert!(!client.bt_ready(), "client must await host proof");
        assert!(host.bt_attach(16384, None).unwrap().is_empty());
        host.bt_feed(hello).unwrap();
        assert!(host.bt_ready());
        let frames = {
            let mut bytes = host_cb.bytes.lock().unwrap();
            std::mem::take(&mut *bytes)
        };
        assert!(!frames.is_empty());
        for frame in frames {
            client.bt_feed(frame).unwrap();
        }
        assert!(client.bt_ready());
    }

    async fn pump_bluetooth_until_done<F: Fn() -> bool>(
        host: &Arc<AirLoomCore>,
        host_cb: &Arc<CaptureCallbacks>,
        client: &Arc<AirLoomCore>,
        client_cb: &Arc<CaptureCallbacks>,
        done: F,
    ) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let client_wire = {
                let mut bytes = client_cb.bytes.lock().unwrap();
                std::mem::take(&mut *bytes)
            };
            for wire in client_wire {
                host.bt_feed(wire).unwrap();
            }
            let host_wire = {
                let mut bytes = host_cb.bytes.lock().unwrap();
                std::mem::take(&mut *bytes)
            };
            for wire in host_wire {
                client.bt_feed(wire).unwrap();
            }
            if done() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "Bluetooth ack timed out"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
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

    struct PumpCallbacks {
        bytes: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
        transfers: Mutex<Vec<TransferUpdate>>,
    }

    impl CoreCallbacks for PumpCallbacks {
        fn on_peer_state(&self, _peer: Option<PeerSnapshot>) {}
        fn on_clipboard_text(&self, _text: String) {}
        fn on_notification(&self, _notification: NotificationMsg) {}
        fn on_image(
            &self,
            _target: ImageTarget,
            _format: String,
            _bytes: Vec<u8>,
            _saved_path: Option<String>,
        ) {
        }
        fn on_transfer(&self, update: TransferUpdate) {
            self.transfers.lock().unwrap().push(update);
        }
        fn on_bluetooth_bytes(&self, data: Vec<u8>) {
            let _ = self.bytes.send(data);
        }
        fn on_bluetooth_state(&self, _connected: bool) {}
    }

    #[tokio::test]
    async fn bluetooth_tunnel_completes_handshake_and_pushes_small_file() {
        let dir_pc = tempfile::tempdir().unwrap();
        let dir_phone = tempfile::tempdir().unwrap();
        let share = dir_pc.path().join("share");
        std::fs::create_dir_all(&share).unwrap();
        let payload = b"# AirLoom Bluetooth transfer\nsmall markdown file\n".to_vec();
        std::fs::write(share.join("note.md"), &payload).unwrap();

        let mut pc_cfg = core_config(dir_pc.path(), "Desktop");
        pc_cfg.roots = vec![("share".into(), share)];
        let pc = AirLoomCore::start(pc_cfg).await.unwrap();
        let phone = AirLoomCore::start(core_config(dir_phone.path(), "Phone"))
            .await
            .unwrap();
        pc.trust.add(&phone.local_id(), "Phone").unwrap();
        phone.trust.add(&pc.local_id(), "Desktop").unwrap();

        let (pc_tx, mut pc_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        let (phone_tx, mut phone_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        let pc_cb = Arc::new(PumpCallbacks {
            bytes: pc_tx,
            transfers: Mutex::new(Vec::new()),
        });
        let phone_cb = Arc::new(PumpCallbacks {
            bytes: phone_tx,
            transfers: Mutex::new(Vec::new()),
        });
        pc.set_callbacks(pc_cb.clone());
        phone.set_callbacks(phone_cb.clone());

        // Windows dials as RFCOMM client; the phone accepts as host. The
        // client's BtLink hello is written on the wire first, so it is fed to
        // the phone before the queued data-tunnel Hello is pumped.
        let pc_hello = pc
            .bt_attach(16384, Some(phone.local_id().to_string()))
            .unwrap();
        assert!(phone.bt_attach(16384, None).unwrap().is_empty());
        phone.bt_feed(pc_hello).unwrap();
        assert!(phone.bt_ready());

        // Bytes emitted by the phone's callback go into the PC and vice versa.
        let phone_to_pc = {
            let pc = pc.clone();
            tokio::spawn(async move {
                while let Some(chunk) = phone_rx.recv().await {
                    if pc.bt_feed(chunk).is_err() {
                        break;
                    }
                }
            })
        };
        let pc_to_phone = {
            let phone = phone.clone();
            tokio::spawn(async move {
                while let Some(chunk) = pc_rx.recv().await {
                    if phone.bt_feed(chunk).is_err() {
                        break;
                    }
                }
            })
        };

        timeout(Duration::from_secs(3), async {
            loop {
                let pc_ready = pc
                    .live_bt_conn()
                    .is_some_and(|conn| conn.is_online());
                let phone_ready = phone
                    .live_bt_conn()
                    .is_some_and(|conn| conn.is_online());
                if pc_ready && phone_ready {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Bluetooth data tunnel handshake must complete");

        let transfer_id = timeout(
            Duration::from_secs(5),
            pc.push_file("share", "note.md"),
        )
        .await
        .expect("small Bluetooth send must not hang")
        .expect("small file should travel over the Bluetooth tunnel");
        assert!(!transfer_id.is_empty());

        let saved = std::path::PathBuf::from(phone.status().output_dir).join("note.md");
        assert_eq!(std::fs::read(saved).unwrap(), payload);
        for cb in [&pc_cb, &phone_cb] {
            let transfers = cb.transfers.lock().unwrap();
            assert!(
                transfers.iter().any(|update| update.transfer_id == transfer_id
                    && update.state == TransferState::Completed
                    && update.transferred == update.total),
                "both ends must report 100% completion: {transfers:?}"
            );
        }

        phone_to_pc.abort();
        pc_to_phone.abort();
        pc.shutdown().await;
        phone.shutdown().await;
    }

    #[tokio::test]
    async fn bluetooth_directory_browse_prefers_rfcomm_over_remote_iroh() {
        struct RemoteStubConn(NodeId);

        #[async_trait::async_trait]
        impl ConnectionHandle for RemoteStubConn {
            fn remote_id(&self) -> NodeId {
                self.0
            }
            fn remote_addresses(&self) -> Vec<String> {
                Vec::new()
            }
            fn channel(&self) -> ChannelKind {
                ChannelKind::RemoteP2p
            }
            fn is_online(&self) -> bool {
                true
            }
            async fn open_bi(&self) -> Result<BiStream> {
                Err(CoreError::Transfer(
                    "remote iroh must not be used for Bluetooth directory browsing".into(),
                ))
            }
            async fn accept_bi(&self) -> Result<BiStream> {
                Err(CoreError::NoSession)
            }
            fn close(&self, _reason: &str) {}
        }

        let dir_pc = tempfile::tempdir().unwrap();
        let dir_phone = tempfile::tempdir().unwrap();
        let share = dir_pc.path().join("share");
        let docs = share.join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::write(share.join("alpha.txt"), b"alpha").unwrap();
        std::fs::write(docs.join("nested.txt"), b"nested").unwrap();

        let mut pc_cfg = core_config(dir_pc.path(), "Desktop");
        pc_cfg.roots = vec![("docsroot".into(), share)];
        let pc = AirLoomCore::start(pc_cfg).await.unwrap();
        let phone = AirLoomCore::start(core_config(dir_phone.path(), "Phone"))
            .await
            .unwrap();
        pc.trust.add(&phone.local_id(), "Phone").unwrap();
        phone.trust.add(&pc.local_id(), "Desktop").unwrap();

        let (pc_tx, mut pc_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        let (phone_tx, mut phone_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        pc.set_callbacks(Arc::new(PumpCallbacks {
            bytes: pc_tx,
            transfers: Mutex::new(Vec::new()),
        }));
        phone.set_callbacks(Arc::new(PumpCallbacks {
            bytes: phone_tx,
            transfers: Mutex::new(Vec::new()),
        }));

        let pc_hello = pc
            .bt_attach(16384, Some(phone.local_id().to_string()))
            .unwrap();
        assert!(phone.bt_attach(16384, None).unwrap().is_empty());
        phone.bt_feed(pc_hello).unwrap();

        let phone_to_pc = {
            let pc = pc.clone();
            tokio::spawn(async move {
                while let Some(chunk) = phone_rx.recv().await {
                    if pc.bt_feed(chunk).is_err() {
                        break;
                    }
                }
            })
        };
        let pc_to_phone = {
            let phone = phone.clone();
            tokio::spawn(async move {
                while let Some(chunk) = pc_rx.recv().await {
                    if phone.bt_feed(chunk).is_err() {
                        break;
                    }
                }
            })
        };

        timeout(Duration::from_secs(3), async {
            loop {
                let pc_ready = pc.live_bt_conn().is_some_and(|conn| conn.is_online());
                let phone_ready = phone
                    .live_bt_conn()
                    .is_some_and(|conn| conn.is_online());
                if pc_ready && phone_ready {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Bluetooth data tunnel handshake must complete");

        // A live remote iroh session must not steal directory queries away from
        // the resident Bluetooth RFCOMM tunnel.
        phone.ensure_nearby_peer(pc.local_id());
        {
            let mut state = phone.lock_state();
            state.session = Some(Session {
                conn: Arc::new(RemoteStubConn(pc.local_id())),
            });
            state.channel = ChannelKind::RemoteP2p;
        }
        phone.on_iroh_channel(ChannelKind::RemoteP2p);
        assert_eq!(phone.status().channel, ChannelKind::Bluetooth);

        let roots = timeout(Duration::from_secs(5), phone.list_remote_roots())
            .await
            .expect("root listing over Bluetooth must not hang")
            .expect("root listing must use Bluetooth, not remote iroh");
        assert!(roots.iter().any(|root| root.id == "docsroot"));

        let entries = timeout(Duration::from_secs(5), phone.list_remote_dir("docsroot", ""))
            .await
            .expect("directory listing over Bluetooth must not hang")
            .expect("directory listing must use Bluetooth, not remote iroh");
        assert!(entries.iter().any(|entry| entry.name == "alpha.txt" && !entry.is_dir));
        assert!(entries.iter().any(|entry| entry.name == "docs" && entry.is_dir));

        let nested = timeout(
            Duration::from_secs(5),
            phone.list_remote_dir("docsroot", "docs"),
        )
        .await
        .expect("subdirectory listing over Bluetooth must not hang")
        .expect("subdirectory listing must use Bluetooth, not remote iroh");
        assert!(nested.iter().any(|entry| entry.name == "nested.txt"));

        phone_to_pc.abort();
        pc_to_phone.abort();
        pc.shutdown().await;
        phone.shutdown().await;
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

        // Client role: hello goes out immediately, but the link stays unready
        // until the host's encrypted reply proof verifies.
        let hello = client
            .bt_attach(16384, Some(host.local_id().to_string()))
            .unwrap();
        assert!(!hello.is_empty());
        assert!(!client.bt_ready());
        assert!(client.bt_attached());
        assert!(client_cb.states.lock().unwrap().is_empty());
        assert!(client_cb.bytes.lock().unwrap().is_empty());

        // Host role: waits for the hello, then becomes ready.
        assert!(host.bt_attach(16384, None).unwrap().is_empty());
        assert!(!host.bt_ready());
        assert!(host.bt_attached());
        host.bt_feed(hello).unwrap();
        assert!(host.bt_ready());
        assert_eq!(*host_cb.states.lock().unwrap(), vec![true]);
        // Host emits the RFCOMM reply, then its v2 tunnel Hello and device-name
        // sync frame.
        let replies = {
            let bytes = host_cb.bytes.lock().unwrap();
            assert_eq!(bytes.len(), 3);
            bytes.clone()
        };
        for reply in replies {
            client.bt_feed(reply).unwrap();
        }
        assert!(client.bt_ready());
        assert_eq!(*client_cb.states.lock().unwrap(), vec![true]);
        // Once the host proof verified, the client starts its v2 data-tunnel
        // handshake and emits the encrypted-first Hello record plus its name.
        let client_tunnel_hello = {
            let bytes = client_cb.bytes.lock().unwrap();
            assert_eq!(bytes.len(), 2);
            bytes[0].clone()
        };
        // The tunnel is mutually authenticated before application data flows.
        host.bt_feed(client_tunnel_hello).unwrap();
        host_cb.bytes.lock().unwrap().clear();
        client_cb.bytes.lock().unwrap().clear();

        // Clipboard text rides the framed stream both ways and waits for the
        // receiver's application-level ack before reporting delivery.
        let send_task = {
            let client = client.clone();
            tokio::spawn(async move { client.send_clipboard_text("bluetooth text").await })
        };
        pump_bluetooth_until_done(&host, &host_cb, &client, &client_cb, || {
            send_task.is_finished()
        })
        .await;
        assert!(send_task.await.unwrap().unwrap());
        assert_eq!(
            *host_cb.texts.lock().unwrap(),
            vec!["bluetooth text".to_string()]
        );
        client_cb.bytes.lock().unwrap().clear();
        host_cb.bytes.lock().unwrap().clear();

        // Offline queue batches also wait for the receiver's application ack.
        let batch_id = "0123456789abcdef0123456789abcdef".to_string();
        let batch_task = {
            let client = client.clone();
            let batch_id = batch_id.clone();
            tokio::spawn(async move {
                client
                    .send_clipboard_batch(vec![ClipboardBatchItem {
                        msg_id: batch_id,
                        text: "bluetooth batch".to_string(),
                    }])
                    .await
            })
        };
        pump_bluetooth_until_done(&host, &host_cb, &client, &client_cb, || {
            batch_task.is_finished()
        })
        .await;
        let acked = batch_task.await.unwrap().unwrap();
        assert_eq!(acked, vec![batch_id]);
        assert!(host_cb
            .texts
            .lock()
            .unwrap()
            .contains(&"bluetooth batch".to_string()));
        client_cb.bytes.lock().unwrap().clear();
        host_cb.bytes.lock().unwrap().clear();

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
            assert_eq!(bytes.len(), 1);
            bytes[0].clone()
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

    fn flip_json_hex_field(payload: &[u8], field: &str) -> Vec<u8> {
        let mut value: serde_json::Value = serde_json::from_slice(payload).unwrap();
        let original = value[field].as_str().unwrap();
        let mut bytes = original.as_bytes().to_vec();
        assert!(!bytes.is_empty());
        bytes[0] = if bytes[0] == b'0' { b'1' } else { b'0' };
        value[field] = serde_json::Value::String(String::from_utf8(bytes).unwrap());
        serde_json::to_vec(&value).unwrap()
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

        let phone_bt = "AA:BB:CC:DD:EE:01";
        let pc_bt = "AA:BB:CC:DD:EE:02";
        let attacker_pc_bt = "AA:BB:CC:DD:EE:99";
        let attacker_phone_bt = "AA:BB:CC:DD:EE:98";

        // Non-pairing JSON / garbage is left for the encrypted path.
        assert!(phone
            .bt_pair_answer(phone_bt, br#"{"t":"text","text":"hi"}"#)
            .unwrap()
            .is_none());
        assert!(phone
            .bt_pair_answer(phone_bt, b"not json")
            .unwrap()
            .is_none());

        // Step 1 (PC -> phone): Request carries a fresh random challenge, never
        // the six-digit code. It is remembered by the PC for this round.
        let request = pc.bt_pair_request().unwrap();
        let request_json: serde_json::Value = serde_json::from_slice(&request).unwrap();
        assert_eq!(request_json["t"], "bt_pair");
        assert_eq!(request_json["v"], BT_PAIR_VERSION);
        assert!(
            request_json.get("code").is_none(),
            "the PC must not reveal the code"
        );
        let challenge =
            parse_bt_pair_challenge(request_json["challenge"].as_str().unwrap()).unwrap();
        assert_eq!(challenge.len(), BT_PAIR_CHALLENGE_BYTES);

        // Step 2 (phone -> PC): answering only proves knowledge of the code.
        // The phone neither consumes the code nor trusts the PC yet.
        let reply = phone.bt_pair_answer(phone_bt, &request).unwrap().unwrap();
        assert!(
            phone.pairing_code_active(),
            "phone keeps its code until Confirm"
        );
        assert!(phone.trusted_peers().is_empty());

        // A bad phone-role proof from another Bluetooth address is rejected
        // without adding trust. The live round is not consumed.
        let wrong_reply = flip_json_hex_field(&reply, "proof");
        assert!(pc.bt_pair_accept(attacker_pc_bt, &wrong_reply).is_err());
        assert!(
            pc.trusted_peers().is_empty(),
            "failed phone proof must not gain trust"
        );
        assert!(pc.pairing_pending());

        // The PC verifies Proof and returns the host-proof Confirm. Only after
        // that proof check does the PC trust the phone.
        let (phone_id, confirm) = pc.bt_pair_accept(pc_bt, &reply).unwrap();
        assert_eq!(phone_id, phone.local_id().to_string());
        assert!(pc
            .trusted_peers()
            .iter()
            .any(|p| p.node_id == phone_id && p.device_name == "Phone"));
        assert!(phone.pairing_code_active());
        assert!(
            phone.trusted_peers().is_empty(),
            "the phone must not trust the PC before verifying Confirm"
        );

        // A wrong host proof from another phone address is rejected and its
        // pending code stays live (the failure is rate-limited normally).
        let wrong_confirm = flip_json_hex_field(&confirm, "proof");
        assert!(phone
            .bt_pair_confirm(attacker_phone_bt, &wrong_confirm)
            .is_err());
        assert!(
            phone.trusted_peers().is_empty(),
            "bad Confirm must not add trust"
        );
        assert!(
            phone.pairing_code_active(),
            "bad Confirm must not consume the code"
        );
        assert_eq!(
            phone.bt_pair_answer(phone_bt, &request).unwrap(),
            Some(reply.clone()),
            "the phone can still answer while only a bad Confirm was seen"
        );

        // Step 3 (PC -> phone): the matching host-role proof authenticates the
        // PC, consumes the phone code, and retains only that PC.
        assert!(phone.bt_pair_confirm(phone_bt, &confirm).unwrap());
        assert!(
            !phone.pairing_code_active(),
            "Confirm consumes the phone code"
        );
        assert!(phone
            .trusted_peers()
            .iter()
            .any(|p| p.node_id == pc.local_id().to_string() && p.device_name == "Desktop"));

        // Replaying any bootstrap frame after success cannot revive the pairing
        // or grant trust. The PC code was consumed by accepting Proof.
        assert!(pc.bt_pair_accept(pc_bt, &reply).is_err());
        assert!(phone.bt_pair_answer(phone_bt, &request).is_err());
        assert!(phone.bt_pair_confirm(phone_bt, &confirm).is_err());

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
        assert!(fresh_phone.bt_pair_answer(phone_bt, &request).is_err());
        assert!(fresh_phone.bt_pair_confirm(phone_bt, &confirm).is_err());
        assert!(fresh_phone.trusted_peers().is_empty());

        pc.shutdown().await;
        phone.shutdown().await;
        fresh_pc.shutdown().await;
        fresh_phone.shutdown().await;
    }

    #[tokio::test]
    async fn bt_pair_accept_rate_limits_bad_proofs_without_trust() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let pc = AirLoomCore::start(core_config(dir_a.path(), "Desktop"))
            .await
            .unwrap();
        let phone = AirLoomCore::start(core_config(dir_b.path(), "Phone"))
            .await
            .unwrap();
        let (scan, _) = pc.pairing_scan_payload("PC").unwrap();
        phone.set_pairing_code(&scan.code).unwrap();
        let request = pc.bt_pair_request().unwrap();
        let reply = phone
            .bt_pair_answer("AA:BB:CC:DD:EE:01", &request)
            .unwrap()
            .unwrap();
        let wrong_reply = flip_json_hex_field(&reply, "proof");

        for attempt in 1..=MAX_PAIRING_FAILURES {
            assert!(
                pc.bt_pair_accept("AA:BB:CC:DD:EE:02", &wrong_reply)
                    .is_err(),
                "wrong proof attempt {attempt} must fail"
            );
            assert!(
                pc.trusted_peers().is_empty(),
                "no trust after wrong proof attempt {attempt}"
            );
            if attempt < MAX_PAIRING_FAILURES {
                assert!(
                    pc.bt_pair_request().is_ok(),
                    "round is still live before the failure limit"
                );
                // Honor the per-peer/global exponential backoff before the next
                // proof is actually evaluated, so all five failures accumulate.
                let backoff = PAIRING_BACKOFF_BASE_MS << (attempt - 1);
                tokio::time::sleep(Duration::from_millis(backoff + 80)).await;
            }
        }
        assert!(!pc.pairing_pending(), "the code is destroyed at the limit");
        assert!(pc.trusted_peers().is_empty());
        assert!(
            pc.bt_pair_accept("AA:BB:CC:DD:EE:02", &reply).is_err(),
            "even a correct proof cannot revive the destroyed code"
        );
        assert!(pc.bt_pair_request().is_err(), "a fresh QR code is required");
        assert!(pc.trusted_peers().is_empty());

        pc.shutdown().await;
        phone.shutdown().await;
    }

    #[tokio::test]
    async fn bt_pair_confirm_rate_limits_bad_confirm_and_does_not_trust_pc() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let pc = AirLoomCore::start(core_config(dir_a.path(), "Desktop"))
            .await
            .unwrap();
        let phone = AirLoomCore::start(core_config(dir_b.path(), "Phone"))
            .await
            .unwrap();
        let (scan, _) = pc.pairing_scan_payload("PC").unwrap();
        phone.set_pairing_code(&scan.code).unwrap();
        let request = pc.bt_pair_request().unwrap();
        let reply = phone
            .bt_pair_answer("AA:BB:CC:DD:EE:11", &request)
            .unwrap()
            .unwrap();
        let (_, confirm) = pc.bt_pair_accept("AA:BB:CC:DD:EE:12", &reply).unwrap();
        let wrong_confirm = flip_json_hex_field(&confirm, "proof");
        assert!(phone.trusted_peers().is_empty());

        for attempt in 1..=MAX_PAIRING_FAILURES {
            assert!(
                phone
                    .bt_pair_confirm("AA:BB:CC:DD:EE:11", &wrong_confirm)
                    .is_err(),
                "wrong Confirm attempt {attempt} must fail"
            );
            assert!(
                phone.trusted_peers().is_empty(),
                "bad PC proof must never trust the PC (attempt {attempt})"
            );
            if attempt < MAX_PAIRING_FAILURES {
                assert!(
                    phone.pairing_code_active(),
                    "phone round stays live before the limit"
                );
                let backoff = PAIRING_BACKOFF_BASE_MS << (attempt - 1);
                tokio::time::sleep(Duration::from_millis(backoff + 80)).await;
            }
        }
        assert!(
            !phone.pairing_code_active(),
            "the phone code is destroyed at the limit"
        );
        assert!(phone.trusted_peers().is_empty());
        assert!(
            phone
                .bt_pair_confirm("AA:BB:CC:DD:EE:11", &confirm)
                .is_err(),
            "even the correct host proof cannot revive a destroyed phone code"
        );
        assert!(phone.bt_pair_answer("AA:BB:CC:DD:EE:11", &request).is_err());
        assert!(phone.trusted_peers().is_empty());

        pc.shutdown().await;
        phone.shutdown().await;
    }

    #[tokio::test]
    async fn bt_pair_rejects_wrong_challenge_and_role_reflection() {
        // Pair A: a proof for another challenge is rejected; reflecting the
        // phone-role Proof to the phone as Confirm is rejected too.
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let pc = AirLoomCore::start(core_config(dir_a.path(), "Desktop"))
            .await
            .unwrap();
        let phone = AirLoomCore::start(core_config(dir_b.path(), "Phone"))
            .await
            .unwrap();
        let (scan, _) = pc.pairing_scan_payload("PC").unwrap();
        phone.set_pairing_code(&scan.code).unwrap();
        let request = pc.bt_pair_request().unwrap();
        let reply = phone
            .bt_pair_answer("AA:BB:CC:DD:EE:21", &request)
            .unwrap()
            .unwrap();

        let wrong_challenge_reply = flip_json_hex_field(&reply, "challenge");
        assert!(pc
            .bt_pair_accept("AA:BB:CC:DD:EE:22", &wrong_challenge_reply)
            .is_err());
        assert!(pc.trusted_peers().is_empty());
        assert!(
            pc.pairing_pending(),
            "wrong challenge does not consume the round"
        );

        // The phone's own Proof has the phone role, so it cannot serve as the
        // host-role Confirm that makes the phone trust the PC.
        assert!(phone.bt_pair_confirm("AA:BB:CC:DD:EE:99", &reply).is_err());
        assert!(phone.trusted_peers().is_empty());
        assert!(phone.pairing_code_active());

        let (_, confirm) = pc.bt_pair_accept("AA:BB:CC:DD:EE:21", &reply).unwrap();
        assert!(phone
            .bt_pair_confirm("AA:BB:CC:DD:EE:21", &confirm)
            .unwrap());
        assert!(phone
            .trusted_peers()
            .iter()
            .any(|p| p.node_id == pc.local_id().to_string()));

        // Pair B: a MAC made with the host role cannot be reflected back to the
        // PC as its expected phone-role Proof.
        let dir_c = tempfile::tempdir().unwrap();
        let dir_d = tempfile::tempdir().unwrap();
        let pc2 = AirLoomCore::start(core_config(dir_c.path(), "Desktop2"))
            .await
            .unwrap();
        let phone2 = AirLoomCore::start(core_config(dir_d.path(), "Phone2"))
            .await
            .unwrap();
        let (scan2, _) = pc2.pairing_scan_payload("PC2").unwrap();
        phone2.set_pairing_code(&scan2.code).unwrap();
        let request2 = pc2.bt_pair_request().unwrap();
        let reply2 = phone2
            .bt_pair_answer("AA:BB:CC:DD:EE:31", &request2)
            .unwrap()
            .unwrap();
        let BtPairFrame::Proof {
            v,
            challenge,
            node_id,
            device_name,
            relay_url,
            direct_addresses,
            lan_addrs,
            ..
        } = BtPairFrame::from_bytes(&reply2).unwrap()
        else {
            panic!("expected proof frame");
        };
        let host_role_proof = bt_pair_proof_hex(
            &scan2.code,
            BT_PAIR_ROLE_HOST,
            &challenge,
            &pc2.local_id().to_string(),
            &phone2.local_id().to_string(),
        )
        .unwrap();
        let reflected = BtPairFrame::Proof {
            v,
            challenge,
            proof: host_role_proof,
            node_id,
            device_name,
            relay_url,
            direct_addresses,
            lan_addrs,
        }
        .to_bytes()
        .unwrap();
        assert!(pc2.bt_pair_accept("AA:BB:CC:DD:EE:32", &reflected).is_err());
        assert!(pc2.trusted_peers().is_empty());
        assert!(pc2.pairing_pending());
        // The authentic phone-role proof still works from the legitimate side.
        assert!(pc2.bt_pair_accept("AA:BB:CC:DD:EE:31", &reply2).is_ok());

        pc.shutdown().await;
        phone.shutdown().await;
        pc2.shutdown().await;
        phone2.shutdown().await;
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
        assert!(!phone.bt_ready());
        assert!(
            phone_cb.bytes.lock().unwrap().is_empty(),
            "client must not emit tunnel frames before host proof"
        );
        pc.bt_attach(16384, None).unwrap();
        pc.bt_feed(hello).unwrap();
        assert!(pc.bt_ready());
        // Host sent the RFCOMM reply, its v2 tunnel Hello and its name frame.
        let host_frames = {
            let bytes = pc_cb.bytes.lock().unwrap();
            assert_eq!(bytes.len(), 3);
            bytes.clone()
        };
        for frame in host_frames {
            phone.bt_feed(frame).unwrap();
        }
        assert!(phone.bt_ready());
        let phone_tunnel_hello = {
            let bytes = phone_cb.bytes.lock().unwrap();
            // Client tunnel Hello + initial device-name frame emitted after Ready.
            assert_eq!(bytes.len(), 2);
            bytes[0].clone()
        };
        // Deliver the phone's tunnel Hello too; then both data tunnels are
        // authenticated before name updates and clipboard traffic.
        pc.bt_feed(phone_tunnel_hello).unwrap();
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
        assert!(
            pc.trusted_peers()
                .iter()
                .any(|p| p.node_id == phone.local_id().to_string()
                    && p.device_name == "Phone Renamed")
        );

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
            .any(|p| p.node_id == pc.local_id().to_string() && p.device_name == "Desktop Renamed"));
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
        let reply = phone2
            .bt_pair_answer("AA:BB:CC:DD:EE:11", &request)
            .unwrap()
            .unwrap();
        let (accepted_id, confirm) = pc2.bt_pair_accept("AA:BB:CC:DD:EE:12", &reply).unwrap();
        assert_eq!(accepted_id, phone2.local_id().to_string());
        assert!(pc2
            .trusted_peers()
            .iter()
            .any(|p| p.node_id == phone2.local_id().to_string() && p.device_name == "Phone2"));
        assert!(
            phone2.trusted_peers().is_empty(),
            "the phone must verify Confirm before trusting the PC"
        );
        assert!(phone2
            .bt_pair_confirm("AA:BB:CC:DD:EE:11", &confirm)
            .unwrap());
        assert!(phone2
            .trusted_peers()
            .iter()
            .any(|p| p.node_id == pc2.local_id().to_string() && p.device_name == "PC2"));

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
        let host_cb = Arc::new(CaptureCallbacks::default());
        host.set_callbacks(host_cb.clone());
        let client_cb = Arc::new(CaptureCallbacks::default());
        client.set_callbacks(client_cb.clone());

        connect_bt_pair(&host, &host_cb, &client, &client_cb);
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
    async fn failed_clipboard_send_forgets_echo_hash_so_retry_is_not_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let core = AirLoomCore::start(core_config(dir.path(), "Phone"))
            .await
            .unwrap();
        let hash = clipboard_hash_text("retry-me");
        assert!(!core.send_clipboard_text("retry-me").await.unwrap());
        assert!(
            !core.clipboard.is_recent(&hash),
            "a failed send must forget its digest so an immediate retry is attempted"
        );
        assert!(!core.send_clipboard_text("retry-me").await.unwrap());
        core.shutdown().await;
    }

    #[tokio::test]
    async fn bluetooth_write_failure_and_keepalive_timeout_detach_fake_online() {
        let dir_host = tempfile::tempdir().unwrap();
        let host = AirLoomCore::start(core_config(dir_host.path(), "Desktop"))
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let core = AirLoomCore::start(core_config(dir.path(), "Phone"))
            .await
            .unwrap();
        host.trust.add(&core.local_id(), "Phone").unwrap();
        core.trust.add(&host.local_id(), "Desktop").unwrap();
        let host_cb = Arc::new(CaptureCallbacks::default());
        host.set_callbacks(host_cb.clone());
        let cb = Arc::new(CaptureCallbacks::default());
        core.set_callbacks(cb.clone());

        connect_bt_pair(&host, &host_cb, &core, &cb);
        core.bt_note_io_failure();
        assert!(!core.bt_ping(), "write failure must fail the send and detach");
        assert!(!core.bt_attached());
        assert!(!core.bt_ready());
        assert_eq!(*cb.states.lock().unwrap(), vec![true, false]);

        connect_bt_pair(&host, &host_cb, &core, &cb);
        core.bt_last_rx_ms.store(
            now_ms().saturating_sub(BT_KEEPALIVE_TIMEOUT_MS + 1_000),
            Ordering::Relaxed,
        );
        core.tick_bluetooth();
        assert!(
            !core.bt_attached(),
            "heartbeat timeout must evict a half-open Bluetooth link"
        );
        assert!(!core.bt_ready());
        host.shutdown().await;
        core.shutdown().await;
    }

    #[tokio::test]
    async fn bluetooth_ack_timeout_detaches_only_when_session_stays_silent() {
        let dir = tempfile::tempdir().unwrap();
        let core = AirLoomCore::start(core_config(dir.path(), "Phone"))
            .await
            .unwrap();
        let host_id = iroh::SecretKey::generate().public();
        core.trust.add(&host_id, "Desktop").unwrap();
        let _hello = core
            .bt_attach(16384, Some(host_id.to_string()))
            .unwrap();
        let session = core.bt_session_id.load(Ordering::SeqCst);
        let seq = core.bt_rx_seq.load(Ordering::Relaxed);

        // Inbound bytes arrived during the ack window: the link is alive, keep it.
        core.bt_rx_seq.fetch_add(1, Ordering::Relaxed);
        core.handle_bt_ack_timeout(session, seq);
        assert!(core.bt_attached());

        // No inbound bytes at all: the connection is half-open, detach it.
        let silent_seq = core.bt_rx_seq.load(Ordering::Relaxed);
        core.handle_bt_ack_timeout(session, silent_seq);
        assert!(!core.bt_attached());
        core.shutdown().await;
    }

    #[tokio::test]
    async fn bluetooth_receiver_acks_and_admits_same_text_with_new_msg_id() {
        let dir_host = tempfile::tempdir().unwrap();
        let host = AirLoomCore::start(core_config(dir_host.path(), "Desktop"))
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let core = AirLoomCore::start(core_config(dir.path(), "Phone"))
            .await
            .unwrap();
        host.trust.add(&core.local_id(), "Phone").unwrap();
        core.trust.add(&host.local_id(), "Desktop").unwrap();
        let host_cb = Arc::new(CaptureCallbacks::default());
        host.set_callbacks(host_cb.clone());
        let cb = Arc::new(CaptureCallbacks::default());
        core.set_callbacks(cb.clone());
        connect_bt_pair(&host, &host_cb, &core, &cb);
        cb.bytes.lock().unwrap().clear();

        let first = serde_json::to_vec(&serde_json::json!({
            "t": "text",
            "msg_id": "11111111111111111111111111111111",
            "text": "same-text",
            "ack_id": "ack-1",
        }))
        .unwrap();
        core.handle_nearby_payload(&first).unwrap();
        assert_eq!(*cb.texts.lock().unwrap(), vec!["same-text".to_string()]);
        assert!(
            !cb.bytes.lock().unwrap().is_empty(),
            "receiver must emit an application ack for Bluetooth text"
        );

        // Same content with a fresh msg_id is a real new message and must be delivered.
        cb.bytes.lock().unwrap().clear();
        let second = serde_json::to_vec(&serde_json::json!({
            "t": "text",
            "msg_id": "22222222222222222222222222222222",
            "text": "same-text",
            "ack_id": "ack-2",
        }))
        .unwrap();
        core.handle_nearby_payload(&second).unwrap();
        assert_eq!(cb.texts.lock().unwrap().len(), 2);
        assert!(!cb.bytes.lock().unwrap().is_empty());

        // A retry with the same msg_id is deduplicated for delivery but still acked.
        cb.bytes.lock().unwrap().clear();
        core.handle_nearby_payload(&second).unwrap();
        assert_eq!(cb.texts.lock().unwrap().len(), 2);
        assert!(!cb.bytes.lock().unwrap().is_empty());

        cb.bytes.lock().unwrap().clear();
        let batch = serde_json::to_vec(&serde_json::json!({
            "t": "batch",
            "ack_id": "ack-3",
            "final_chunk": true,
            "items": [{
                "msg_id": "33333333333333333333333333333333",
                "text": "same-text",
            }],
        }))
        .unwrap();
        core.handle_nearby_payload(&batch).unwrap();
        assert_eq!(cb.texts.lock().unwrap().len(), 3);
        assert!(!cb.bytes.lock().unwrap().is_empty());

        let mut rx = core.register_bt_ack("ack-local");
        core.handle_nearby_payload(
            br#"{"t":"ack","ack_id":"ack-local","msg_ids":["33333333333333333333333333333333"]}"#,
        )
        .unwrap();
        assert_eq!(
            rx.try_recv().unwrap(),
            vec!["33333333333333333333333333333333".to_string()]
        );
        host.shutdown().await;
        core.shutdown().await;
    }

    #[tokio::test]
    async fn iroh_peer_snapshot_uses_live_relay_path_over_stale_cached_p2p() {
        struct RelayStubConn(NodeId);

        #[async_trait::async_trait]
        impl ConnectionHandle for RelayStubConn {
            fn remote_id(&self) -> NodeId {
                self.0
            }
            fn remote_addresses(&self) -> Vec<String> {
                Vec::new()
            }
            fn channel(&self) -> ChannelKind {
                ChannelKind::Relay
            }
            fn is_online(&self) -> bool {
                true
            }
            async fn open_bi(&self) -> Result<BiStream> {
                Err(CoreError::NoSession)
            }
            async fn accept_bi(&self) -> Result<BiStream> {
                Err(CoreError::NoSession)
            }
            fn close(&self, _reason: &str) {}
        }

        let dir = tempfile::tempdir().unwrap();
        let core = AirLoomCore::start(core_config(dir.path(), "Phone"))
            .await
            .unwrap();
        let peer_id = iroh::SecretKey::generate().public();
        core.ensure_nearby_peer(peer_id);
        {
            let mut state = core.lock_state();
            state.session = Some(Session {
                conn: Arc::new(RelayStubConn(peer_id)),
            });
            state.channel = ChannelKind::RemoteP2p;
            if let Some(peer) = state.peer.as_mut() {
                peer.channel = ChannelKind::RemoteP2p;
                peer.channel_label = ChannelKind::RemoteP2p.label().to_string();
            }
        }
        // Router cache still holds the stale RemoteP2p hint.
        core.on_iroh_channel(ChannelKind::RemoteP2p);

        let status = core.status();
        assert_eq!(status.channel, ChannelKind::Relay);
        assert_eq!(status.channel_label, "远程中继");
        let peer = status.peer.expect("peer snapshot");
        assert_eq!(peer.channel, ChannelKind::Relay);
        assert_eq!(peer.channel_label, "远程中继");
        assert_eq!(core.channel(), ChannelKind::Relay);
        core.shutdown().await;
    }

    #[tokio::test]
    async fn fetch_file_prefers_live_lan_even_when_router_was_marked_relay() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let root_dir = dir_a.path().join("share");
        std::fs::create_dir_all(&root_dir).unwrap();
        let big_file = root_dir.join("big.bin");
        std::fs::write(
            &big_file,
            vec![0x5Au8; (DEFAULT_BT_LIMIT_BYTES + 1024) as usize],
        )
        .unwrap();

        let mut cfg_a = core_config(dir_a.path(), "Desktop");
        cfg_a.roots = vec![("share".into(), root_dir)];
        let server = AirLoomCore::start(cfg_a).await.unwrap();
        let client = AirLoomCore::start(core_config(dir_b.path(), "Phone"))
            .await
            .unwrap();

        let code = server.pairing_payload().unwrap().pair_code;
        let payload = PairingPayload::new(server.local_id(), "Desktop", code, None)
            .with_direct_addresses(server.local_direct_addresses());
        client.pair_device(&payload).await.unwrap();

        // A stale Bluetooth/relay hint must not divert an already-working LAN
        // transfer into metered/relay or trigger Wi-Fi Direct group creation.
        client.on_iroh_channel(ChannelKind::Relay);
        assert!(!client.allow_mobile_data());
        client.set_wifi_direct_failed("WFD_UNSUPPORTED: simulated");

        let transfer_id = client
            .fetch_file("share", "big.bin", "big.bin")
            .await
            .expect("live LAN path must carry the large download without Wi-Fi Direct");
        assert!(!transfer_id.is_empty());
        let received = std::path::PathBuf::from(client.status().output_dir).join("big.bin");
        assert_eq!(
            std::fs::read(received).unwrap(),
            vec![0x5Au8; (DEFAULT_BT_LIMIT_BYTES + 1024) as usize]
        );

        server.shutdown().await;
        client.shutdown().await;
    }

    #[test]
    fn zero_traffic_budget_gives_ble_only_small_payloads_full_wfd_wait() {
        assert_eq!(data_wait_budget(false, false), ZERO_TRAFFIC_WAIT);
        assert_eq!(data_wait_budget(false, true), SMALL_PAYLOAD_WAIT);
        assert_eq!(data_wait_budget(true, false), ZERO_TRAFFIC_WAIT);
        assert_eq!(data_wait_budget(true, true), ZERO_TRAFFIC_WAIT);
    }

    #[tokio::test]
    async fn bulk_data_waiting_for_wfd_fails_closed_without_mobile_data() {
        let dir = tempfile::tempdir().unwrap();
        let core = wfd_test_core(&dir, "MeteredPhone").await;
        core.set_wifi_direct_failed("WFD_UNSUPPORTED: simulated");
        assert!(!core.allow_mobile_data());
        assert!(!core.lan_online());
        let err = core
            .data_conn_for(DEFAULT_BT_LIMIT_BYTES + 1024)
            .await
            .err()
            .expect("a large payload must not silently use metered relay");
        let msg = err.to_string();
        assert!(
            msg.contains(ZERO_TRAFFIC_UNSUPPORTED) || msg.contains(ZERO_TRAFFIC_TIMEOUT),
            "unexpected error: {msg}"
        );
        core.shutdown().await;
    }

    struct WfdPumpCallbacks {
        chunks: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
        stops: AtomicUsize,
        peer_aborts: Mutex<Vec<String>>,
    }

    impl CoreCallbacks for WfdPumpCallbacks {
        fn on_peer_state(&self, _peer: Option<PeerSnapshot>) {}
        fn on_clipboard_text(&self, _text: String) {}
        fn on_notification(&self, _notification: NotificationMsg) {}
        fn on_image(
            &self,
            _target: ImageTarget,
            _format: String,
            _bytes: Vec<u8>,
            _saved_path: Option<String>,
        ) {
        }
        fn on_transfer(&self, _update: TransferUpdate) {}
        fn on_wfd_chunk(&self, data: Vec<u8>) {
            let _ = self.chunks.send(data);
        }
        fn on_wifi_direct_stop(&self, _reason: String) {
            self.stops.fetch_add(1, Ordering::SeqCst);
        }
        fn on_wifi_direct_peer_abort(&self, reason: String) {
            self.peer_aborts.lock().unwrap().push(reason);
        }
    }

    fn set_test_peer(core: &Arc<AirLoomCore>, peer_node_id: &str, name: &str) {
        core.lock_state().peer = Some(PeerSnapshot {
            node_id: peer_node_id.to_string(),
            device_name: name.into(),
            online: true,
            channel: ChannelKind::Relay,
            channel_label: ChannelKind::Relay.label().to_string(),
        });
        core.on_iroh_channel(ChannelKind::Relay);
    }

    #[tokio::test]
    async fn ready_wfd_is_pinned_and_carries_files_after_iroh_lan_change() {
        let dir_phone = tempfile::tempdir().unwrap();
        let dir_pc = tempfile::tempdir().unwrap();
        let phone_share = dir_phone.path().join("share");
        let pc_share = dir_pc.path().join("share");
        std::fs::create_dir_all(&phone_share).unwrap();
        std::fs::create_dir_all(&pc_share).unwrap();
        let payload_size = (DEFAULT_BT_LIMIT_BYTES + 64 * 1024) as usize;
        let from_phone = vec![0xA7u8; payload_size];
        let from_pc = vec![0x3Cu8; payload_size];
        std::fs::write(phone_share.join("from-phone.bin"), &from_phone).unwrap();
        std::fs::write(pc_share.join("from-pc.bin"), &from_pc).unwrap();

        let mut phone_cfg = core_config(dir_phone.path(), "Phone");
        phone_cfg.roots = vec![("share".into(), phone_share)];
        let mut pc_cfg = core_config(dir_pc.path(), "Desktop");
        pc_cfg.roots = vec![("share".into(), pc_share)];
        let phone = AirLoomCore::start(phone_cfg).await.unwrap();
        let pc = AirLoomCore::start(pc_cfg).await.unwrap();
        phone.set_wifi_direct_host_mode(true);
        let pc_id = pc.local_id().to_string();
        let phone_id = phone.local_id().to_string();
        set_test_peer(&phone, &pc_id, "Desktop");
        set_test_peer(&pc, &phone_id, "Phone");

        let (phone_tx, mut phone_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        let (pc_tx, mut pc_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        let phone_cb = Arc::new(WfdPumpCallbacks {
            chunks: phone_tx,
            stops: AtomicUsize::new(0),
            peer_aborts: Mutex::new(Vec::new()),
        });
        let pc_cb = Arc::new(WfdPumpCallbacks {
            chunks: pc_tx,
            stops: AtomicUsize::new(0),
            peer_aborts: Mutex::new(Vec::new()),
        });
        phone.set_callbacks(phone_cb.clone());
        pc.set_callbacks(pc_cb.clone());

        // Reproduce a non-forced pre-warm on the phone host, then complete the
        // authenticated v2 WFD handshake with the desktop client.
        assert!(phone.prepare_high_speed_channel());
        assert!(phone.wifi_direct_starting());
        assert!(!phone.wifi_direct_forced());
        let offer = phone.create_wifi_direct_offer("127.0.0.1", 47822).unwrap();
        let phone_gen = phone.wfd_attach(&offer.token, true).unwrap();
        assert!(pc.note_wifi_direct_offer_local());
        pc.remember_pending_wfd_offer(&offer);
        let pc_gen = pc.wfd_attach(&offer.token, false).unwrap();

        let phone_to_pc = {
            let pc = pc.clone();
            tokio::spawn(async move {
                while let Some(chunk) = phone_rx.recv().await {
                    if pc.wfd_receive(pc_gen, chunk).is_err() {
                        break;
                    }
                }
            })
        };
        let pc_to_phone = {
            let phone = phone.clone();
            tokio::spawn(async move {
                while let Some(chunk) = pc_rx.recv().await {
                    if phone.wfd_receive(phone_gen, chunk).is_err() {
                        break;
                    }
                }
            })
        };
        timeout(Duration::from_secs(3), async {
            loop {
                if phone.live_wfd_conn().is_some() && pc.live_wfd_conn().is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("both ends must complete the authenticated WFD handshake");

        // Phone -> PC: write has selected WFD. A late iroh LAN path event must
        // not send Abort/close the tunnel before or during the file transfer.
        let total = from_phone.len() as u64;
        let conn = phone.data_conn_for(total).await.unwrap();
        assert_eq!(conn.channel(), ChannelKind::WifiDirect);
        assert!(phone.wifi_direct_forced());
        phone.on_iroh_channel(ChannelKind::Lan);
        assert!(phone.wifi_direct_active());
        assert!(phone.live_wfd_conn().is_some());
        assert_eq!(phone_cb.stops.load(Ordering::SeqCst), 0);
        assert!(pc_cb.peer_aborts.lock().unwrap().is_empty());

        let transfer_id = timeout(
            Duration::from_secs(5),
            phone.push_file("share", "from-phone.bin"),
        )
        .await
        .expect("WFD transfer must not hang")
        .expect("large phone->PC transfer must use the pinned WFD tunnel");
        assert!(!transfer_id.is_empty());
        let received_pc = std::path::PathBuf::from(pc.status().output_dir).join("from-phone.bin");
        assert_eq!(std::fs::read(received_pc).unwrap(), from_phone);

        // PC -> Phone over the same pinned WFD tunnel, again with a LAN event.
        let pc_total = from_pc.len() as u64;
        let pc_conn = pc.data_conn_for(pc_total).await.unwrap();
        assert_eq!(pc_conn.channel(), ChannelKind::WifiDirect);
        pc.on_iroh_channel(ChannelKind::Lan);
        assert!(pc.wifi_direct_active());
        assert!(pc.live_wfd_conn().is_some());
        assert_eq!(pc_cb.stops.load(Ordering::SeqCst), 0);
        let transfer_id_back = timeout(
            Duration::from_secs(5),
            pc.push_file("share", "from-pc.bin"),
        )
        .await
        .expect("PC->phone WFD transfer must not hang")
        .expect("large PC->phone transfer must use the pinned WFD tunnel");
        assert!(!transfer_id_back.is_empty());
        let received_phone =
            std::path::PathBuf::from(phone.status().output_dir).join("from-pc.bin");
        assert_eq!(std::fs::read(received_phone).unwrap(), from_pc);

        phone_to_pc.abort();
        pc_to_phone.abort();
        phone.shutdown().await;
        pc.shutdown().await;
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
            .with_direct_addresses(server.local_direct_addresses());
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

    async fn wfd_test_core(dir: &tempfile::TempDir, name: &str) -> Arc<AirLoomCore> {
        let core = AirLoomCore::start(core_config(dir.path(), name))
            .await
            .unwrap();
        let local = core.local_id().to_string();
        core.lock_state().peer = Some(PeerSnapshot {
            node_id: local,
            device_name: "Peer".into(),
            online: true,
            channel: ChannelKind::Relay,
            channel_label: "relay".into(),
        });
        core
    }

    /// Drives the router through a real setup time-out so the next attach is
    /// the late path (router already fell back to Off).
    fn force_wfd_setup_timeout(core: &Arc<AirLoomCore>) {
        let now = Instant::now();
        let actions = {
            let mut nearby = core.lock_nearby();
            nearby.on_event(RouterEvent::IrohChannel(ChannelKind::Relay), now);
            assert!(nearby.prepare_high_speed(now));
            assert!(nearby.wifi_direct_starting());
            let timed_out =
                now + crate::transport::router::WIFI_DIRECT_SETUP_TIMEOUT + Duration::from_secs(1);
            nearby.tick_with_slot(timed_out, Some(false));
            assert!(!nearby.wifi_direct_starting());
            assert!(!nearby.wifi_direct_active());
            nearby.drain_actions()
        };
        core.apply_nearby_actions(actions);
    }

    #[tokio::test]
    async fn wfd_late_attach_requires_pending_offer_and_idle_reclaims_real_slot() {
        let dir = tempfile::tempdir().unwrap();
        let core = wfd_test_core(&dir, "Late").await;
        let cb = Arc::new(CaptureCallbacks::default());
        core.set_callbacks(cb.clone());
        force_wfd_setup_timeout(&core);

        // Once the 20s setup timer has fallen back to Off, a socket without a
        // matching Offer must neither flip the router Ready nor consume a
        // generation.
        let err = core
            .wfd_attach("never-offered-token", true)
            .expect_err("late unoffered attach must be rejected");
        assert!(err.to_string().contains("no valid pending offer"), "{err}");
        assert!(!core.wfd_is_active());
        assert!(!core.wifi_direct_active());
        {
            let slot = core.wfd_lock();
            assert!(slot.current.is_none());
            assert!(slot.pending_offer.is_none());
            assert_eq!(slot.next_generation, 0);
        }

        let offer = core.create_wifi_direct_offer("127.0.0.1", 41888).unwrap();
        let gen = core.wfd_attach(&offer.token, true).unwrap();
        assert_eq!(gen, 1);
        assert!(core.wfd_is_active());
        assert!(core.wifi_direct_active());
        assert!(core.wfd_lock().pending_offer.is_none());

        // Make the live (but silent) socket old enough for the idle valve. The
        // tick must reclaim the real slot, not only flip the router state.
        let aged = Instant::now()
            .checked_sub(
                crate::transport::router::WIFI_DIRECT_IDLE_TIMEOUT + Duration::from_secs(1),
            )
            .unwrap();
        core.lock_nearby().on_event(RouterEvent::Activity, aged);
        core.tick_nearby();
        assert!(!core.wfd_is_active());
        assert!(!core.wifi_direct_active());
        assert_eq!(cb.wfd_stops.load(Ordering::SeqCst), 1);
        {
            let slot = core.wfd_lock();
            assert!(slot.current.is_none());
            assert!(slot.pending_offer.is_none());
            assert_eq!(slot.next_generation, 1);
        }
        // Late detach and a second use of the consumed Offer are inert.
        assert!(!core.wfd_detach(gen));
        assert_eq!(cb.wfd_stops.load(Ordering::SeqCst), 1);
        assert!(core.wfd_attach(&offer.token, true).is_err());
        assert!(!core.wfd_is_active());
        core.shutdown().await;
    }

    #[tokio::test]
    async fn wfd_replacement_retains_only_latest_generation_and_stale_input_is_inert() {
        let dir = tempfile::tempdir().unwrap();
        let core = wfd_test_core(&dir, "Replace").await;
        let cb = Arc::new(CaptureCallbacks::default());
        core.set_callbacks(cb.clone());
        force_wfd_setup_timeout(&core);

        let offer_a = core.create_wifi_direct_offer("127.0.0.1", 41889).unwrap();
        let gen_a = core.wfd_attach(&offer_a.token, true).unwrap();
        let offer_b = core.create_wifi_direct_offer("127.0.0.1", 41890).unwrap();
        let gen_b = core.wfd_attach(&offer_b.token, false).unwrap();
        assert_eq!((gen_a, gen_b), (1, 2));
        assert!(core.wfd_is_active());
        assert!(core.wfd_lock().pending_offer.is_none());

        // The superseded socket's EOF/error and bytes cannot touch gen B.
        assert!(!core.wfd_detach(gen_a));
        assert!(core.wfd_is_active());
        let aged = Instant::now()
            .checked_sub(
                crate::transport::router::WIFI_DIRECT_IDLE_TIMEOUT + Duration::from_secs(1),
            )
            .unwrap();
        core.lock_nearby().on_event(RouterEvent::Activity, aged);
        assert!(!core
            .wfd_receive(gen_a, b"stale generation garbage".to_vec())
            .unwrap());
        assert!(core.wfd_is_active());
        assert_eq!(cb.wfd_stops.load(Ordering::SeqCst), 0);

        // If the stale feed had refreshed activity, the router would not stop
        // here. It must time out purely because the current generation is idle.
        core.tick_nearby();
        assert!(!core.wfd_is_active());
        assert!(!core.wifi_direct_active());
        assert_eq!(cb.wfd_stops.load(Ordering::SeqCst), 1);
        assert!(!core.wfd_receive(gen_b, b"after cleanup".to_vec()).unwrap());
        assert!(!core.wfd_detach(gen_b));
        assert_eq!(cb.wfd_stops.load(Ordering::SeqCst), 1);
        core.shutdown().await;
    }

    #[tokio::test]
    async fn wfd_matching_fatal_feed_rejects_only_current_generation() {
        let dir = tempfile::tempdir().unwrap();
        let core = wfd_test_core(&dir, "Fatal").await;
        force_wfd_setup_timeout(&core);
        let offer = core.create_wifi_direct_offer("127.0.0.1", 41891).unwrap();
        let cb = Arc::new(CaptureCallbacks::default());
        core.set_callbacks(cb.clone());
        let gen = core.wfd_attach(&offer.token, true).unwrap();
        assert_eq!(gen, 1);

        // Complete the v2 X25519 + HMAC handshake in both directions. The
        // host emitted its Hello when the slot was installed; the peer now
        // answers with its own Hello and waits for the session keys.
        let master = wfd_master_key(&offer.token);
        let frames_one: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
        let sink_one = frames_one.clone();
        let sink_one: Arc<dyn Fn(Vec<u8>) + Send + Sync> = Arc::new(move |bytes| {
            sink_one
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(bytes);
        });
        let peer_one = WfdConnection::new(
            WfdRole::Client,
            core.local_id(),
            core.local_id(),
            &master,
            &offer.token,
            sink_one,
        );
        peer_one.start_handshake();
        let host_hello = cb.wfd_chunks.lock().unwrap()[0].clone();
        peer_one.feed(&host_hello).unwrap();
        let client_hello = frames_one.lock().unwrap()[0].clone();
        assert!(core.wfd_receive(gen, client_hello).unwrap());
        let _stream_one = peer_one.open_bi().await.unwrap();
        let frame_one = {
            let frames = frames_one.lock().unwrap();
            assert_eq!(frames.len(), 2, "expected client Hello then encrypted Open");
            frames[1].clone()
        };

        // Replaying a valid encrypted frame is a fatal protocol error on the
        // installed generation, even though its AEAD tag verifies.
        assert!(core.wfd_receive(gen, frame_one.clone()).unwrap());
        assert!(core.wfd_is_active());
        assert_eq!(core.wifi_direct_error(), None);
        let err = core
            .wfd_receive(gen, frame_one.clone())
            .expect_err("replayed authenticated frame must fail");
        assert!(err.to_string().contains("replayed WFD frame"), "{err}");
        assert!(!core.wfd_is_active());
        assert!(!core.wifi_direct_active());
        assert_eq!(
            core.wifi_direct_error().as_deref(),
            Some("Wi-Fi Direct frame rejected: protocol error: replayed WFD frame")
        );
        {
            let slot = core.wfd_lock();
            assert!(slot.current.is_none());
            assert!(slot.pending_offer.is_none());
            assert_eq!(slot.next_generation, 1);
        }

        // A fresh Offer revives the router and yields a strictly newer
        // generation. An old generation carrying old-key bytes is ignored
        // without failing or disturbing the replacement tunnel.
        let offer_b = core.create_wifi_direct_offer("127.0.0.1", 41892).unwrap();
        let gen_b = core.wfd_attach(&offer_b.token, false).unwrap();
        assert_eq!(gen_b, 2);
        assert_eq!(core.wifi_direct_error(), None);
        assert!(core.wfd_is_active());
        assert!(!core.wfd_receive(gen, frame_one).unwrap());
        assert!(core.wfd_is_active());
        assert!(core.wifi_direct_active());
        assert_eq!(core.wifi_direct_error(), None);
        core.shutdown().await;
    }

    #[tokio::test]
    async fn wfd_detach_and_reset_clear_real_state_without_platform_stop_callback() {
        let dir = tempfile::tempdir().unwrap();
        let core = wfd_test_core(&dir, "Explicit").await;
        let cb = Arc::new(CaptureCallbacks::default());
        core.set_callbacks(cb.clone());
        force_wfd_setup_timeout(&core);
        let offer_a = core.create_wifi_direct_offer("127.0.0.1", 41893).unwrap();
        let gen_a = core.wfd_attach(&offer_a.token, true).unwrap();

        // Peer EOF / local detach releases core + router state synchronously,
        // but the platform Stop callback is only for router-initiated stops.
        assert!(core.wfd_detach(gen_a));
        assert_eq!(cb.wfd_stops.load(Ordering::SeqCst), 0);
        assert!(!core.wfd_is_active());
        assert!(!core.wifi_direct_active());
        assert_eq!(core.wifi_direct_error(), None);
        {
            let slot = core.wfd_lock();
            assert!(slot.current.is_none());
            assert!(slot.pending_offer.is_none());
            assert_eq!(slot.next_generation, 1);
        }

        let offer_b = core.create_wifi_direct_offer("127.0.0.1", 41894).unwrap();
        let gen_b = core.wfd_attach(&offer_b.token, false).unwrap();
        assert_eq!(gen_b, 2);
        assert!(core.wfd_reset());
        assert_eq!(cb.wfd_stops.load(Ordering::SeqCst), 0);
        assert!(!core.wfd_is_active());
        assert!(!core.wifi_direct_active());
        assert_eq!(core.wifi_direct_error(), None);
        {
            let slot = core.wfd_lock();
            assert!(slot.current.is_none());
            assert!(slot.pending_offer.is_none());
            // Reset clears the socket and pending Offer but never rewinds the
            // uniqueness counter.
            assert_eq!(slot.next_generation, 2);
        }
        assert!(!core.wfd_reset());
        assert_eq!(cb.wfd_stops.load(Ordering::SeqCst), 0);
        assert!(core.wfd_attach(&offer_b.token, true).is_err());
        assert!(!core.wfd_is_active());
        core.shutdown().await;
    }

    #[test]
    fn active_peer_status_priority_prefers_wfd_lan_bluetooth_then_remote() {
        let active = select_peer_channel(true, true, Some(ChannelKind::Lan), true);
        assert_eq!(active, ChannelKind::WifiDirect);
        assert_eq!(active.label(), "近场直连");
        assert_eq!(channel_display_name(active), "近场直连");

        assert_eq!(
            select_peer_channel(false, true, Some(ChannelKind::Relay), true),
            ChannelKind::LocalLan
        );
        assert_eq!(
            select_peer_channel(false, false, Some(ChannelKind::Lan), true),
            ChannelKind::Lan
        );
        // Bluetooth must win over background remote P2P / relay events.
        assert_eq!(
            select_peer_channel(false, false, Some(ChannelKind::RemoteP2p), true),
            ChannelKind::Bluetooth
        );
        assert_eq!(
            select_peer_channel(false, false, Some(ChannelKind::Relay), true),
            ChannelKind::Bluetooth
        );
        assert_eq!(
            select_peer_channel(false, false, None, true),
            ChannelKind::Bluetooth
        );
        assert_eq!(
            select_peer_channel(false, false, Some(ChannelKind::Standby), true),
            ChannelKind::Bluetooth
        );
        // Remote is shown only once LAN and Bluetooth are both unavailable.
        assert_eq!(
            select_peer_channel(false, false, Some(ChannelKind::RemoteP2p), false),
            ChannelKind::RemoteP2p
        );
        assert_eq!(
            select_peer_channel(false, false, Some(ChannelKind::Relay), false),
            ChannelKind::Relay
        );
        assert_eq!(
            select_peer_channel(false, false, Some(ChannelKind::Standby), false),
            ChannelKind::Standby
        );
    }

    #[tokio::test]
    async fn bluetooth_status_is_not_overwritten_by_remote_iroh_events() {
        struct RemoteStubConn {
            id: NodeId,
            channel: Arc<Mutex<ChannelKind>>,
        }

        #[async_trait::async_trait]
        impl ConnectionHandle for RemoteStubConn {
            fn remote_id(&self) -> NodeId {
                self.id
            }
            fn remote_addresses(&self) -> Vec<String> {
                Vec::new()
            }
            fn channel(&self) -> ChannelKind {
                *self.channel.lock().unwrap_or_else(|e| e.into_inner())
            }
            fn is_online(&self) -> bool {
                true
            }
            async fn open_bi(&self) -> Result<BiStream> {
                Err(CoreError::NoSession)
            }
            async fn accept_bi(&self) -> Result<BiStream> {
                Err(CoreError::NoSession)
            }
            fn close(&self, _reason: &str) {}
        }

        let dir = tempfile::tempdir().unwrap();
        let core = AirLoomCore::start(core_config(dir.path(), "Phone"))
            .await
            .unwrap();
        let peer_id = iroh::SecretKey::generate().public();
        let stub_channel = Arc::new(Mutex::new(ChannelKind::RemoteP2p));
        core.ensure_nearby_peer(peer_id);
        {
            let mut state = core.lock_state();
            state.session = Some(Session {
                conn: Arc::new(RemoteStubConn {
                    id: peer_id,
                    channel: stub_channel.clone(),
                }),
            });
            state.channel = ChannelKind::RemoteP2p;
            if let Some(peer) = state.peer.as_mut() {
                peer.channel = ChannelKind::RemoteP2p;
                peer.channel_label = ChannelKind::RemoteP2p.label().to_string();
            }
        }
        core.set_ble_connected(true);
        // Simulate a background iroh heartbeat/path event while Bluetooth stays up.
        core.on_iroh_channel(ChannelKind::RemoteP2p);
        *stub_channel.lock().unwrap() = ChannelKind::Relay;
        core.on_iroh_channel(ChannelKind::Relay);
        core.notify_peer_state();

        let status = core.status();
        assert_eq!(status.channel, ChannelKind::Bluetooth);
        assert_eq!(
            status.peer.as_ref().unwrap().channel,
            ChannelKind::Bluetooth
        );
        assert_eq!(core.channel(), ChannelKind::Bluetooth);

        core.set_ble_connected(false);
        assert_eq!(core.status().channel, ChannelKind::Relay);
        assert_eq!(core.status().channel_label, "远程中继");
        assert_eq!(
            core.status().peer.unwrap().channel_label,
            "远程中继"
        );
        core.shutdown().await;
    }

    async fn preview_stream_roundtrip(
        core: &Arc<AirLoomCore>,
        kind: MsgKind,
        payload: &[u8],
    ) -> (MsgKind, Vec<u8>) {
        use tokio::io::AsyncWriteExt as _;

        let (mut client_out, server_in) = tokio::io::duplex(128 * 1024);
        let (server_out, mut client_in) = tokio::io::duplex(128 * 1024);
        let stream = BiStream {
            send: Box::new(server_out),
            recv: Box::new(server_in),
        };
        let handler_core = core.clone();
        let task = tokio::spawn(async move { handler_core.handle_stream(stream).await });
        write_stream_type(&mut client_out, kind.stream_type())
            .await
            .unwrap();
        write_frame(&mut client_out, kind, payload).await.unwrap();
        client_out.shutdown().await.unwrap();
        let reply = read_frame(&mut client_in).await.unwrap();
        task.await.unwrap().unwrap();
        reply
    }

    #[tokio::test]
    async fn preview_rpc_serves_bounded_text_and_image_previews() {
        let dir_pc = tempfile::tempdir().unwrap();
        let share = dir_pc.path().join("share");
        let docs = share.join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::write(docs.join("note.txt"), "你好 AirLoom".as_bytes()).unwrap();
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            300,
            100,
            image::Rgb([10, 20, 30]),
        ));
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        std::fs::write(docs.join("pic.png"), png).unwrap();

        let mut pc_cfg = core_config(dir_pc.path(), "Desktop");
        pc_cfg.roots = vec![("docsroot".into(), share)];
        let pc = AirLoomCore::start(pc_cfg).await.unwrap();

        let text_req = serde_json::to_vec(&TextPreviewRequestMsg {
            root: "docsroot".into(),
            rel: "docs/note.txt".into(),
            max_bytes: 4,
        })
        .unwrap();
        let (kind, payload) = preview_stream_roundtrip(&pc, MsgKind::TextPreviewRequest, &text_req)
            .await;
        assert_eq!(kind, MsgKind::TextPreviewReply);
        let reply: Reply<TextPreviewData> = serde_json::from_slice(&payload).unwrap();
        let text = reply.into_result().unwrap();
        assert_eq!(text.text, "你");
        assert!(text.truncated);
        assert_eq!(text.total_size, "你好 AirLoom".len() as u64);

        let image_req = serde_json::to_vec(&ImagePreviewRequestMsg {
            root: "docsroot".into(),
            rel: "docs/pic.png".into(),
            max_edge: 100,
        })
        .unwrap();
        let (kind, payload) = preview_stream_roundtrip(&pc, MsgKind::ImagePreviewRequest, &image_req)
            .await;
        assert_eq!(kind, MsgKind::ImagePreviewReply);
        let reply: Reply<ImagePreviewData> = serde_json::from_slice(&payload).unwrap();
        let image = reply.into_result().unwrap();
        assert_eq!(image.mime, "image/jpeg");
        assert_eq!((image.width, image.height), (100, 33));
        let bytes = image.to_bytes().unwrap();
        assert_eq!(&bytes[..2], &[0xFF, 0xD8]);

        let bad_req = serde_json::to_vec(&TextPreviewRequestMsg {
            root: "docsroot".into(),
            rel: "../escape.txt".into(),
            max_bytes: 0,
        })
        .unwrap();
        let (kind, payload) = preview_stream_roundtrip(&pc, MsgKind::TextPreviewRequest, &bad_req)
            .await;
        assert_eq!(kind, MsgKind::TextPreviewReply);
        let reply: Reply<TextPreviewData> = serde_json::from_slice(&payload).unwrap();
        assert!(reply.into_result().is_err());

        pc.shutdown().await;
    }

    #[tokio::test]
    async fn wfd_rx_backpressure_query_tracks_generation_queue_and_close() {
        let dir = tempfile::tempdir().unwrap();
        let core = wfd_test_core(&dir, "Backpressure").await;
        let local = core.local_id();
        let master = wfd_master_key("bp-token");
        let receiver_frames: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
        let peer_frames: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
        let receiver_log = receiver_frames.clone();
        let receiver_sink: Arc<dyn Fn(Vec<u8>) + Send + Sync> = Arc::new(move |bytes| {
            receiver_log
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(bytes);
        });
        let peer_log = peer_frames.clone();
        let peer_sink: Arc<dyn Fn(Vec<u8>) + Send + Sync> = Arc::new(move |bytes| {
            peer_log
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(bytes);
        });
        let receiver = WfdConnection::new(
            WfdRole::Host,
            local,
            local,
            &master,
            "bp-token",
            receiver_sink,
        );
        let peer = WfdConnection::new(
            WfdRole::Client,
            local,
            local,
            &master,
            "bp-token",
            peer_sink,
        );
        receiver.start_handshake();
        peer.start_handshake();
        let host_hello = receiver_frames.lock().unwrap().remove(0);
        let client_hello = peer_frames.lock().unwrap().remove(0);
        peer.feed(&host_hello).unwrap();
        receiver.feed(&client_hello).unwrap();
        assert!(receiver.is_online() && peer.is_online());

        let generation = 41u64;
        core.wfd_lock().current = Some(WfdSlotConn {
            generation,
            conn: receiver.clone(),
        });

        let mut peer_stream = peer.open_bi().await.unwrap();
        let frames: Vec<_> = peer_frames.lock().unwrap().drain(..).collect();
        for frame in frames {
            receiver.feed(&frame).unwrap();
        }
        let mut accepted = receiver.accept_bi().await.unwrap();

        let watermark = 1024u64 * 1024;
        assert!(!core.wfd_rx_backpressured(generation, watermark));
        assert!(!core.wfd_rx_backpressured(generation + 1, watermark));
        assert!(!core.wfd_rx_backpressured(generation, 0));

        peer_stream
            .send
            .write_all(&vec![0xABu8; watermark as usize])
            .await
            .unwrap();
        let frames: Vec<_> = peer_frames.lock().unwrap().drain(..).collect();
        for frame in frames {
            receiver.feed(&frame).unwrap();
        }
        assert!(core.wfd_rx_backpressured(generation, watermark));
        assert!(!core.wfd_rx_backpressured(generation, watermark + 1));
        assert!(!core.wfd_rx_backpressured(generation + 1, watermark));

        let mut got = vec![0u8; watermark as usize];
        accepted.recv.read_exact(&mut got).await.unwrap();
        assert!(got.iter().all(|byte| *byte == 0xAB));
        assert!(!core.wfd_rx_backpressured(generation, watermark));

        peer_stream
            .send
            .write_all(&vec![0xCDu8; watermark as usize])
            .await
            .unwrap();
        let frames: Vec<_> = peer_frames.lock().unwrap().drain(..).collect();
        for frame in frames {
            receiver.feed(&frame).unwrap();
        }
        assert!(core.wfd_rx_backpressured(generation, watermark));
        receiver.close("test close");
        assert!(!core.wfd_rx_backpressured(generation, watermark));
        assert!(!core.wfd_rx_backpressured(generation, 1));
        core.shutdown().await;
    }

    fn duplex_bi_stream(capacity: usize) -> (tokio::io::DuplexStream, BiStream) {
        let (client, server) = tokio::io::duplex(capacity);
        let (server_read, server_write) = tokio::io::split(server);
        (
            client,
            BiStream {
                send: Box::new(server_write),
                recv: Box::new(server_read),
            },
        )
    }

    #[tokio::test]
    async fn interrupted_push_receive_keeps_partial_and_resumes_aligned() {
        let dir = tempfile::tempdir().unwrap();
        let core = AirLoomCore::start(core_config(dir.path(), "Resume"))
            .await
            .unwrap();
        let payload: Vec<u8> = (0..(CHUNK_SIZE + 4096))
            .map(|i| (i % 251) as u8)
            .collect();
        let total = payload.len() as u64;
        let whole_hex = hex::encode(Sha256::digest(&payload));
        let dest = core.output.prepare("resume.bin").unwrap();
        let part = OutputDir::part_path(&dest);

        // First attempt: one verified chunk lands on disk, then the peer socket
        // vanishes abruptly (recoverable network interruption).
        let (mut first_client, first_stream) = duplex_bi_stream(2 * 1024 * 1024);
        let first_core = core.clone();
        let first_task = tokio::spawn(async move {
            first_core
                .receive_push_file(
                    first_stream,
                    FileStartMsg {
                        transfer_id: "resume-1".into(),
                        root: "share".into(),
                        rel: "resume.bin".into(),
                        total_size: total,
                        chunk_size: CHUNK_SIZE as u32,
                        streaming_sha256: true,
                    },
                )
                .await
        });
        let (kind, body) = read_frame(&mut first_client).await.unwrap();
        assert_eq!(kind, MsgKind::FileAck);
        let reply: Reply<FileResumeMsg> = serde_json::from_slice(&body).unwrap();
        assert_eq!(reply.into_result().unwrap().start_offset, 0);

        let first_chunk = &payload[..CHUNK_SIZE];
        crate::protocol::write_chunk_frame(
            &mut first_client,
            &crate::chunk::chunk_sha256(first_chunk),
            first_chunk,
        )
        .await
        .unwrap();
        first_client.flush().await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while OutputDir::resume_offset(&dest) < CHUNK_SIZE as u64 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("first verified chunk must be persisted to .airloom-part");

        drop(first_client);
        let first_outcome = tokio::time::timeout(Duration::from_secs(5), first_task)
            .await
            .expect("first receive task must unwind after socket close")
            .unwrap();
        assert!(first_outcome.is_ok(), "{first_outcome:?}");
        assert!(!dest.exists());
        assert!(
            part.exists(),
            "recoverable interruption must keep the verified .airloom-part"
        );
        assert_eq!(
            std::fs::metadata(&part).unwrap().len(),
            CHUNK_SIZE as u64
        );

        // Retrying the same file must report the chunk-aligned resume offset
        // and finish from there without re-sending the first chunk.
        let (mut second_client, second_stream) = duplex_bi_stream(2 * 1024 * 1024);
        let second_core = core.clone();
        let second_task = tokio::spawn(async move {
            second_core
                .receive_push_file(
                    second_stream,
                    FileStartMsg {
                        transfer_id: "resume-2".into(),
                        root: "share".into(),
                        rel: "resume.bin".into(),
                        total_size: total,
                        chunk_size: CHUNK_SIZE as u32,
                        streaming_sha256: true,
                    },
                )
                .await
        });
        let (kind, body) = read_frame(&mut second_client).await.unwrap();
        assert_eq!(kind, MsgKind::FileAck);
        let reply: Reply<FileResumeMsg> = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            reply.into_result().unwrap().start_offset,
            CHUNK_SIZE as u64
        );

        let remaining = &payload[CHUNK_SIZE..];
        crate::protocol::write_chunk_frame(
            &mut second_client,
            &crate::chunk::chunk_sha256(remaining),
            remaining,
        )
        .await
        .unwrap();
        write_json_frame(
            &mut second_client,
            MsgKind::FileEnd,
            &FileEndMsg {
                sha256: whole_hex,
            },
        )
        .await
        .unwrap();
        let (kind, body) = read_frame(&mut second_client).await.unwrap();
        assert_eq!(kind, MsgKind::FileAck);
        let ack: Reply<FileAckMsg> = serde_json::from_slice(&body).unwrap();
        assert!(ack.into_result().unwrap().ok);
        let second_outcome = tokio::time::timeout(Duration::from_secs(5), second_task)
            .await
            .expect("resumed receive task must finish")
            .unwrap();
        assert!(second_outcome.is_ok(), "{second_outcome:?}");
        assert_eq!(std::fs::read(&dest).unwrap(), payload);
        assert!(!part.exists());
        core.shutdown().await;
    }

    #[tokio::test]
    async fn ble_gatt_host_rejects_untrusted_peer_and_client_requires_host_proof() {
        let dir_host = tempfile::tempdir().unwrap();
        let host = AirLoomCore::start(core_config(dir_host.path(), "Desktop"))
            .await
            .unwrap();
        let dir_client = tempfile::tempdir().unwrap();
        let client = AirLoomCore::start(core_config(dir_client.path(), "Phone"))
            .await
            .unwrap();
        let host_cb = Arc::new(CaptureCallbacks::default());
        host.set_callbacks(host_cb.clone());
        let client_cb = Arc::new(CaptureCallbacks::default());
        client.set_callbacks(client_cb.clone());
        // Client trusts host, but host does NOT trust client yet.
        client.trust.add(&host.local_id(), "Desktop").unwrap();

        let hello = client
            .nearby_attach(244, Some(host.local_id().to_string()))
            .unwrap();
        assert!(!client.nearby_ready());
        assert!(!client.status().ble_connected);
        assert!(host.nearby_attach(244, None).unwrap().is_empty());
        let mut rejected = false;
        for packet in &hello {
            match host.nearby_receive(packet) {
                Ok(out) => assert!(out.is_empty(), "untrusted peer must not receive a reply"),
                Err(err) => {
                    assert!(matches!(err, CoreError::Unauthorized(_)), "{err:?}");
                    rejected = true;
                }
            }
        }
        assert!(rejected, "untrusted BLE hello must be rejected");
        assert!(!host.nearby_ready());
        assert!(!host.status().ble_connected);
        assert!(
            host_cb.nearby_chunks.lock().unwrap().is_empty(),
            "untrusted peer must not receive the host hello reply"
        );

        // Once paired, the full GATT handshake completes only after the client
        // verifies the host's encrypted proof, and encrypted payloads round-trip.
        host.trust.add(&client.local_id(), "Phone").unwrap();
        let hello = client
            .nearby_attach(244, Some(host.local_id().to_string()))
            .unwrap();
        assert!(!client.nearby_ready());
        assert!(!client.status().ble_connected);
        assert!(host.nearby_attach(244, None).unwrap().is_empty());
        let mut reply = Vec::new();
        for packet in &hello {
            reply.extend(host.nearby_receive(packet).unwrap());
        }
        assert!(host.nearby_ready());
        assert!(host.status().ble_connected);
        assert!(!reply.is_empty());
        // Client is still not ready until it verifies the host reply proof.
        assert!(!client.nearby_ready());
        assert!(!client.status().ble_connected);
        for packet in &reply {
            assert!(client.nearby_receive(packet).unwrap().is_empty());
        }
        assert!(client.nearby_ready());
        assert!(client.status().ble_connected);
        assert!(host.nearby_ready());

        client_cb.nearby_chunks.lock().unwrap().clear();
        let offer = WifiDirectOffer::generate("192.168.49.1", 47822).unwrap();
        assert!(client.nearby_send_offer(&offer));
        let chunks: Vec<_> = client_cb
            .nearby_chunks
            .lock()
            .unwrap()
            .drain(..)
            .collect();
        assert!(!chunks.is_empty());
        for chunk in chunks {
            assert!(host.nearby_receive(&chunk).unwrap().is_empty());
        }

        host.shutdown().await;
        client.shutdown().await;
    }

    #[tokio::test]
    async fn bt_host_rejects_untrusted_client_without_reply_and_client_requires_host_proof() {
        let dir_host = tempfile::tempdir().unwrap();
        let host = AirLoomCore::start(core_config(dir_host.path(), "Desktop"))
            .await
            .unwrap();
        let dir_client = tempfile::tempdir().unwrap();
        let client = AirLoomCore::start(core_config(dir_client.path(), "Phone"))
            .await
            .unwrap();
        let host_cb = Arc::new(CaptureCallbacks::default());
        host.set_callbacks(host_cb.clone());
        let client_cb = Arc::new(CaptureCallbacks::default());
        client.set_callbacks(client_cb.clone());
        client.trust.add(&host.local_id(), "Desktop").unwrap();

        let hello = client
            .bt_attach(16384, Some(host.local_id().to_string()))
            .unwrap();
        assert!(!client.bt_ready(), "client must await host proof");
        assert!(client.bt_attached());
        assert!(client_cb.states.lock().unwrap().is_empty());
        assert!(host.bt_attach(16384, None).unwrap().is_empty());
        let err = host
            .bt_feed(hello)
            .expect_err("untrusted Bluetooth client must be rejected");
        assert!(matches!(err, CoreError::Unauthorized(_)), "{err:?}");
        assert!(!host.bt_ready());
        assert!(!host.bt_attached());
        assert!(
            host_cb.bytes.lock().unwrap().is_empty(),
            "untrusted peer must not receive the host hello reply"
        );
        assert!(
            !host_cb.states.lock().unwrap().iter().any(|state| *state),
            "untrusted peer must never be reported online"
        );

        // Pairing both sides allows the same flow to complete symmetrically.
        host.trust.add(&client.local_id(), "Phone").unwrap();
        host_cb.bytes.lock().unwrap().clear();
        host_cb.states.lock().unwrap().clear();
        host.bt_detach();
        host_cb.states.lock().unwrap().clear();

        let hello = client
            .bt_attach(16384, Some(host.local_id().to_string()))
            .unwrap();
        assert!(!client.bt_ready());
        assert!(host.bt_attach(16384, None).unwrap().is_empty());
        host.bt_feed(hello).unwrap();
        assert!(host.bt_ready());
        assert_eq!(*host_cb.states.lock().unwrap(), vec![true]);
        let frames: Vec<_> = host_cb.bytes.lock().unwrap().drain(..).collect();
        for frame in frames {
            client.bt_feed(frame).unwrap();
        }
        assert!(client.bt_ready());
        assert_eq!(*client_cb.states.lock().unwrap(), vec![true]);

        host.shutdown().await;
        client.shutdown().await;
    }

    #[tokio::test]
    async fn forget_peer_detaches_ble_session_and_clears_nearby_state() {
        let dir_host = tempfile::tempdir().unwrap();
        let host = AirLoomCore::start(core_config(dir_host.path(), "Phone"))
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let core = AirLoomCore::start(core_config(dir.path(), "Desktop"))
            .await
            .unwrap();
        let peer = host.local_id();
        host.trust.add(&core.local_id(), "Desktop").unwrap();
        core.trust.add(&peer, "Phone").unwrap();
        let cb = Arc::new(CaptureCallbacks::default());
        core.set_callbacks(cb.clone());

        // 客户端发送 hello 后尚未验证主机 proof，不得宣称已连接。
        let hello = core
            .nearby_attach(16384, Some(peer.to_string()))
            .unwrap();
        assert!(core.nearby_attached());
        assert!(!core.nearby_ready());
        assert!(!core.status().ble_connected);

        assert!(host.nearby_attach(16384, None).unwrap().is_empty());
        let mut reply = Vec::new();
        for packet in &hello {
            reply.extend(host.nearby_receive(packet).unwrap());
        }
        assert!(host.nearby_ready());
        assert!(host.status().ble_connected);
        for packet in &reply {
            assert!(core.nearby_receive(packet).unwrap().is_empty());
        }
        assert!(core.nearby_ready());
        assert!(core.status().ble_connected);

        assert!(core.forget_peer(&peer.to_string()).unwrap());
        assert!(
            !core.nearby_attached(),
            "forgotten peer's BLE GATT link must be detached"
        );
        assert!(!core.nearby_ready());
        assert!(!core.status().ble_connected);
        assert!(!core.trust.is_trusted(&peer));
        assert!(core.peer_snapshot().is_none());
        assert!(
            core.nearby_receive(b"garbage").is_err(),
            "detached BLE link must reject further payloads"
        );
        assert!(cb.states.lock().unwrap().contains(&false));
        host.shutdown().await;
        core.shutdown().await;
    }

    #[tokio::test]
    async fn transfer_guard_finalizes_dropped_and_completed_transfers_once() {
        let dir = tempfile::tempdir().unwrap();
        let core = AirLoomCore::start(core_config(dir.path(), "Guard"))
            .await
            .unwrap();

        // Early drop (e.g. a `?` error path) must finalize as Failed and free
        // the control entry instead of leaving the transfer Active.
        core.emit_progress(
            "guard-drop",
            TransferDirection::Receive,
            "a.bin",
            10,
            0,
            TransferState::Active,
            None,
            Some("start"),
        );
        let _control = core.register_control("guard-drop");
        {
            let _guard = TransferGuard::new(
                &core,
                "guard-drop",
                "a.bin",
                TransferDirection::Receive,
                10,
            );
        }
        let dropped = core
            .transfers()
            .into_iter()
            .find(|update| update.transfer_id == "guard-drop")
            .unwrap();
        assert_eq!(dropped.state, TransferState::Failed);
        assert!(dropped.error.is_some());
        assert!(!core.lock_state().controls.contains_key("guard-drop"));

        // A cancelled transfer dropped early is reported as Cancelled.
        core.emit_progress(
            "guard-cancel",
            TransferDirection::Send,
            "b.bin",
            10,
            0,
            TransferState::Active,
            None,
            Some("start"),
        );
        let cancelled_control = core.register_control("guard-cancel");
        cancelled_control.cancel();
        drop(TransferGuard::new(
            &core,
            "guard-cancel",
            "b.bin",
            TransferDirection::Send,
            10,
        ));
        let cancelled = core
            .transfers()
            .into_iter()
            .find(|update| update.transfer_id == "guard-cancel")
            .unwrap();
        assert_eq!(cancelled.state, TransferState::Cancelled);
        assert!(!core.lock_state().controls.contains_key("guard-cancel"));

        // Explicit completion is preserved and the Drop pass is a no-op.
        core.emit_progress(
            "guard-ok",
            TransferDirection::Receive,
            "c.bin",
            10,
            0,
            TransferState::Active,
            None,
            Some("start"),
        );
        let _control = core.register_control("guard-ok");
        let guard = TransferGuard::new(
            &core,
            "guard-ok",
            "c.bin",
            TransferDirection::Receive,
            10,
        );
        guard.finish(true, None);
        let completed = core
            .transfers()
            .into_iter()
            .find(|update| update.transfer_id == "guard-ok")
            .unwrap();
        assert_eq!(completed.state, TransferState::Completed);
        assert_eq!(completed.transferred, 10);
        assert!(!core.lock_state().controls.contains_key("guard-ok"));
        core.shutdown().await;
    }

    #[tokio::test]
    async fn receive_push_file_early_directory_exit_finishes_transfer() {
        let dir = tempfile::tempdir().unwrap();
        let core = AirLoomCore::start(core_config(dir.path(), "EarlyExit"))
            .await
            .unwrap();
        let blocked = core.output.prepare("already-a-dir").unwrap();
        std::fs::create_dir(&blocked).unwrap();

        let (_client, stream) = duplex_bi_stream(64 * 1024);
        let result = core
            .receive_push_file(
                stream,
                FileStartMsg {
                    transfer_id: "early-dir".into(),
                    root: "share".into(),
                    rel: "already-a-dir".into(),
                    total_size: 16,
                    chunk_size: CHUNK_SIZE as u32,
                    streaming_sha256: true,
                },
            )
            .await;
        assert!(result.is_ok(), "{result:?}");
        let update = core
            .transfers()
            .into_iter()
            .find(|update| update.transfer_id == "early-dir")
            .expect("early exit must still publish a terminal transfer update");
        assert_eq!(update.state, TransferState::Failed);
        assert_eq!(update.error.as_deref(), Some("destination is a directory"));
        assert!(!core.lock_state().controls.contains_key("early-dir"));
        core.shutdown().await;
    }
}
