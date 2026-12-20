//! Windows near-field transport: Wi-Fi Direct legacy data channel.
//!
//! The phone is the Wi-Fi Direct group owner and hands out an ephemeral
//! `WifiDirectOffer` (SSID, passphrase, host IP/port, token) over the control
//! channel. Windows joins that group as a client by installing a temporary
//! WLAN profile, connecting, then dialing the host's TCP port and presenting
//! the token. The old Windows-hosted SoftAP path stays as a compatibility
//! fallback for phones that still answer a Prepare signal by expecting the PC
//! to create the group (`prepare_from_peer`), but a normal local prepare never
//! starts it.
//!
//! Best-effort. A machine with Wi-Fi Direct disabled by policy silently stays
//! on iroh; the failure is written to the diagnostics log instead of
//! interrupting the user. Bluetooth itself lives in `bluetooth.rs` (central /
//! RFCOMM); this module only hosts the high-speed data channel.

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};
use windows::core::{HSTRING, PCWSTR};
use windows::Devices::Bluetooth::BluetoothAdapter;
use windows::Devices::WiFiDirect::{
    WiFiDirectAdvertisementListenStateDiscoverability, WiFiDirectAdvertisementPublisher,
    WiFiDirectAdvertisementPublisherStatus, WiFiDirectAdvertisementPublisherStatusChangedEventArgs,
    WiFiDirectConnectionListener, WiFiDirectConnectionRequestedEventArgs, WiFiDirectError,
};
use windows::Foundation::TypedEventHandler;
use windows::Security::Credentials::PasswordCredential;
use windows::Win32::NetworkManagement::IpHelper::{
    GetIfEntry, GetIpAddrTable, MIB_IFROW, MIB_IPADDRTABLE,
};
use windows::Win32::NetworkManagement::WiFi::{
    dot11_BSS_type_infrastructure, wlan_connection_mode_profile, wlan_interface_state_associating,
    wlan_interface_state_authenticating, wlan_interface_state_connected,
    wlan_interface_state_discovering, wlan_intf_opcode_channel_number,
    wlan_intf_opcode_current_connection, WlanCloseHandle, WlanConnect, WlanDeleteProfile,
    WlanEnumInterfaces, WlanFreeMemory, WlanGetAvailableNetworkList, WlanGetProfileList,
    WlanOpenHandle, WlanQueryInterface, WlanScan, WlanSetProfile, WLAN_AVAILABLE_NETWORK_LIST,
    WLAN_CONNECTION_ATTRIBUTES, WLAN_CONNECTION_PARAMETERS, WLAN_INTERFACE_INFO,
    WLAN_INTERFACE_INFO_LIST, WLAN_INTERFACE_STATE, WLAN_PROFILE_INFO_LIST,
};

use crate::state::AppState;

/// Wi-Fi Direct data port. Kept separate from the core LAN listener (47821)
/// so both sockets can bind on the same device.
const WFD_PORT: u16 = 47822;
/// A ready link with no traffic for this long is torn down (group owner side
/// gets the matching 15s Core idle timer).
const WFD_IDLE: Duration = Duration::from_secs(15);
/// Setup budget while waiting for the peer to associate. The client join path
/// can spend up to 24s (scan + 15s association + TCP/handshake); this watchdog
/// bound only has to outlive that budget so it never tears down a join in flight.
const WFD_STARTING_IDLE: Duration = Duration::from_secs(30);
/// Publisher readiness budget. `WiFiDirectAdvertisementPublisher.Start` only
/// kicks the advertisement off; success or failure arrives through
/// `StatusChanged`, so the AP is not "up" before that event.
const WFD_START_TIMEOUT: Duration = Duration::from_secs(8);
/// Token read and greeting write budget for one fresh TCP connection.
const WFD_HANDSHAKE: Duration = Duration::from_secs(5);
/// Larger socket buffers absorb weak-signal bursts while the AP link settles.
const WFD_SOCKET_BUFFER: usize = 1024 * 1024;
/// Generous per-write budget: a stalled link gets time to recover instead of
/// tearing down the tunnel on a short jitter spike.
const WFD_WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const WFD_GREETING: &[u8] = b"AIRLOOM-WFD/1\n";
const WFD_HANDSHAKE_TIMEOUT: &str = "TCP 握手超时（手机未完成直连认证）";
/// Informational only: Android dials the address it reads from
/// `WifiP2pInfo.groupOwnerAddress`, so this value must never be used to bind or
/// to route on the Windows side.
const WFD_HOST_IP_FALLBACK: &str = "192.168.137.1";

/// Overall budget for one Windows-client join attempt: scan, WLAN association,
/// DHCP readiness, TCP connect and the token handshake all have to finish
/// inside this window. The Core setup timer is 30s and Android's host accept
/// window is at least 32s, so 24s leaves room for both peers to retry.
const WFD_CLIENT_CONNECT: Duration = Duration::from_secs(24);
/// Maximum association wait after `WlanConnect`. Cold-start supplicants can
/// need well over the old 8s before the driver reports the group SSID.
const WFD_ASSOCIATE_TIMEOUT: Duration = Duration::from_secs(15);
/// If the first connect attempt has not associated after this long, rescan
/// and retry `WlanConnect` once instead of waiting out the full budget.
const WFD_ASSOCIATE_RETRY_AFTER: Duration = Duration::from_secs(5);
/// Let the driver discover the freshly started `DIRECT-*` beacon before the
/// first blind `WlanConnect`.
const WFD_SCAN_WAIT: Duration = Duration::from_secs(3);
/// Poll interval while waiting for the target SSID to appear in scan results.
const WFD_SCAN_POLL: Duration = Duration::from_millis(250);
/// One TCP dial attempt inside the overall client budget. A host whose DHCP
/// lease is still settling usually refuses the first dial or two.
const WFD_TCP_ATTEMPT: Duration = Duration::from_secs(3);
/// Pause between TCP dials while the direct link settles.
const WFD_TCP_RETRY: Duration = Duration::from_millis(200);
/// Poll interval while waiting for the WLAN association to reach the offer SSID.
const WFD_WLAN_POLL: Duration = Duration::from_millis(150);
/// Prefix reserved for ephemeral profiles installed by this client.
const WFD_TEMP_PROFILE_PREFIX: &str = "AirLoom-WFD-";
/// Data reader buffer: 512 KiB fills the 1 MiB socket window in two reads.
const WFD_READ_BUFFER: usize = 512 * 1024;
/// Pause socket reads once a stream's core receive queue reaches this level so
/// the TCP receive window throttles the sender instead of overflowing the
/// core's 8 MiB last-resort guard.
const WFD_RX_BACKPRESSURE_WATERMARK: u64 = 1024 * 1024;
/// Poll interval while a reader thread waits for the consumer to drain.
const WFD_RX_BACKPRESSURE_POLL: Duration = Duration::from_millis(8);
/// 2.4 GHz channels sit below 2.5 GHz; 5 GHz channels start at 4900 MHz.
const WFD_5G_MIN_MHZ: u32 = 4900;

struct Nearby {
    wfd: Mutex<Option<WiFiDirectAdvertisementPublisher>>,
    conn_listener: Mutex<Option<WiFiDirectConnectionListener>>,
    listener: Mutex<Option<TcpListener>>,
    accept_stop: Mutex<Option<Arc<AtomicBool>>>,
    accept_done: Mutex<Option<Arc<AtomicBool>>>,
    /// The currently attached platform writer, always paired with the core
    /// tunnel generation returned by `wfd_attach`. Replaced only after a new
    /// attach succeeded; cleared only by the reader of the same generation or
    /// by an explicit local stop/replace.
    stream: Mutex<Option<WfdSlot>>,
    /// Writer for an attach call that has not returned its Core generation
    /// yet. Core may emit frames from inside `wfd_attach` (and from its
    /// receiver task before the return is processed), so these are routed to
    /// the in-flight socket and never to the previous slot. Paired with a
    /// unique epoch; dropped at install/error and shut down by local stop.
    attaching: Mutex<Option<WfdPendingWriter>>,
    /// Platform-side epoch for explicit stop/replace and in-flight attach.
    /// Incremented under the `stream` lock when an attach starts and at
    /// invalidation time; an attach whose epoch is no longer current must not
    /// install its socket or route callbacks afterwards.
    transport_epoch: AtomicU64,
    last_activity: Mutex<Instant>,
    /// A `start_host` thread is creating credentials / bringing the AP up.
    wfd_starting: AtomicBool,
    /// A Windows-client join thread is switching WLAN / dialing / handshaking.
    joining: AtomicBool,
    /// Cancellation flag for the in-flight client join (set by teardown).
    join_cancel: Mutex<Option<Arc<AtomicBool>>>,
    /// Installed temporary WLAN profile and the network to restore after it.
    client: Mutex<Option<ClientJoin>>,
    /// Throughput metrics for the currently attached WFD link.
    metrics: Mutex<Option<LinkMetrics>>,
    /// The idle/teardown watchdog task is running (at most one per process).
    watchdog_running: AtomicBool,
}

/// Bookkeeping for one Windows-client WLAN join so teardown can undo it once.
#[derive(Clone)]
struct ClientJoin {
    /// Temporary profile this process installed; empty when no switch was needed.
    temp_profile: String,
    /// Profile that was associated before the join (reconnected on release).
    restore_profile: Option<String>,
}

/// One attached WFD socket bound to the exact core generation that accepted it.
struct WfdSlot {
    generation: u64,
    stream: TcpStream,
}

/// A socket whose `wfd_attach` is still running. `epoch` is the unique attach
/// epoch returned by `prepare_wfd_attach`; a newer attach or explicit stop
/// bumps `transport_epoch`, making this pending writer ineligible.
struct WfdPendingWriter {
    epoch: u64,
    stream: TcpStream,
}

impl WfdSlot {
    fn shutdown(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// How a reader loop ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum WfdReaderEnd {
    /// The peer closed the TCP stream.
    Eof,
    /// A local read failed (timeout/reset/etc).
    IoError,
    /// `wfd_receive` returned Err for this matching generation: core already
    /// detached the connection and reported the fatal frame error.
    CoreFatal,
    /// `wfd_receive` returned Ok(false): this generation is no longer current.
    CoreStale,
}

/// What the platform should do after a reader loop ended. Only a `detach`
/// that reported `true` proves this reader owned the live core tunnel and may
/// report a peer failure. Everything else is either a stale socket (no side
/// effects) or local cleanup of a tunnel core already dropped.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum WfdReaderEffect {
    Stale,
    CleanupOnly,
    ReportFailure,
}

fn classify_wfd_reader_end(
    end: WfdReaderEnd,
    detach_accepted: bool,
    removed_own_slot: bool,
) -> WfdReaderEffect {
    if end == WfdReaderEnd::CoreStale {
        return if removed_own_slot {
            WfdReaderEffect::CleanupOnly
        } else {
            WfdReaderEffect::Stale
        };
    }
    if detach_accepted {
        WfdReaderEffect::ReportFailure
    } else if removed_own_slot {
        WfdReaderEffect::CleanupOnly
    } else {
        WfdReaderEffect::Stale
    }
}

/// One attached WFD link's identity and throughput counters.
struct LinkMetrics {
    role: &'static str,
    setup_ms: u64,
    frequency_mhz: u32,
    connected_at: Instant,
    bytes_rx: u64,
    bytes_tx: u64,
}

/// Bumped whenever a client join starts or is invalidated, so stale join
/// threads and stale reader threads cannot report failures for a newer link.
static CLIENT_GENERATION: AtomicU64 = AtomicU64::new(0);

static NEARBY: OnceLock<Nearby> = OnceLock::new();
static WFD_LOG_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static WFD_LIFECYCLE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
const WFD_LOG_MAX_LINES: usize = 300;

fn lifecycle_lock() -> &'static Mutex<()> {
    WFD_LIFECYCLE_LOCK.get_or_init(|| Mutex::new(()))
}

fn nearby() -> &'static Nearby {
    NEARBY.get_or_init(|| Nearby {
        wfd: Mutex::new(None),
        conn_listener: Mutex::new(None),
        listener: Mutex::new(None),
        accept_stop: Mutex::new(None),
        accept_done: Mutex::new(None),
        stream: Mutex::new(None),
        attaching: Mutex::new(None),
        transport_epoch: AtomicU64::new(0),
        last_activity: Mutex::new(Instant::now()),
        wfd_starting: AtomicBool::new(false),
        joining: AtomicBool::new(false),
        join_cancel: Mutex::new(None),
        client: Mutex::new(None),
        metrics: Mutex::new(None),
        watchdog_running: AtomicBool::new(false),
    })
}

fn lock_wfd_slot() -> std::sync::MutexGuard<'static, Option<WfdSlot>> {
    nearby().stream.lock().unwrap_or_else(|err| err.into_inner())
}

fn lock_attaching() -> std::sync::MutexGuard<'static, Option<WfdPendingWriter>> {
    nearby().attaching.lock().unwrap_or_else(|err| err.into_inner())
}

/// Start one attach: bump the transport epoch to a unique value, register the
/// callback writer for the socket, and return that epoch. Must be called under
/// the slot lock so it is ordered with `invalidate_wfd_slot` and installs.
/// Any earlier in-flight attach epoch becomes stale immediately.
fn prepare_wfd_attach(stream: TcpStream) -> u64 {
    let _slot = lock_wfd_slot();
    let epoch = nearby().transport_epoch.fetch_add(1, Ordering::SeqCst) + 1;
    *lock_attaching() = Some(WfdPendingWriter { epoch, stream });
    epoch
}

/// Drop the pending callback writer only when it is still the one belonging
/// to `epoch`. Never touches a newer attach's pending writer.
fn clear_wfd_attach(epoch: u64) {
    let mut pending = lock_attaching();
    if pending.as_ref().is_some_and(|writer| writer.epoch == epoch) {
        pending.take();
    }
}

/// Bind a successful `wfd_attach` generation to its writer. The live slot is
/// installed only when `epoch` is still current; the pending callback writer
/// belongs to the same socket and is dropped (not shut down) on success.
/// The epoch check, slot swap and pending cleanup happen under the slot lock
/// used by `invalidate_wfd_slot`/`prepare_wfd_attach` and by `send_wfd_chunk`,
/// so either a stop/newer attach wins (this socket is rejected and must be
/// closed/detached by the caller) or the installed slot is visible to them.
fn install_wfd_slot(
    generation: u64,
    stream: TcpStream,
    epoch: u64,
) -> Result<Option<WfdSlot>, TcpStream> {
    let mut slot = lock_wfd_slot();
    if nearby().transport_epoch.load(Ordering::SeqCst) != epoch {
        let mut pending = lock_attaching();
        if pending.as_ref().is_some_and(|writer| writer.epoch == epoch) {
            pending.take();
        }
        return Err(stream);
    }
    let mut pending = lock_attaching();
    if pending.as_ref().is_some_and(|writer| writer.epoch == epoch) {
        pending.take();
    }
    drop(pending);
    Ok(slot.replace(WfdSlot { generation, stream }))
}

/// Remove the platform writer only if it still belongs to `generation`.
/// A late reader of an older socket must never touch the newer slot.
fn take_wfd_slot_if(generation: u64) -> Option<WfdSlot> {
    let mut slot = lock_wfd_slot();
    if slot
        .as_ref()
        .is_some_and(|attached| attached.generation == generation)
    {
        slot.take()
    } else {
        None
    }
}

/// Explicit local stop/replace: bump the epoch and remove the writer
/// atomically with respect to `install_wfd_slot`.
fn invalidate_wfd_slot() -> Option<WfdSlot> {
    let mut slot = lock_wfd_slot();
    nearby().transport_epoch.fetch_add(1, Ordering::SeqCst);
    // Shut down any in-flight attach's callback writer too: its socket must
    // not finish the handshake after an explicit local stop. The attach
    // caller later sees the stale epoch and detaches only its generation.
    if let Some(pending) = lock_attaching().take() {
        let _ = pending.stream.shutdown(Shutdown::Both);
    }
    slot.take()
}

/// Client cleanup of the temporary WLAN profile is owned by the join attempt
/// that installed it. A late reader must not undo a newer join's network.
fn release_client_network_for(join_generation: u64) {
    if CLIENT_GENERATION.load(Ordering::SeqCst) == join_generation {
        release_client_network();
    } else {
        wfd_log(&format!(
            "WFD_CLIENT_RELEASE_SKIP stale_join_generation={join_generation}"
        ));
    }
}

fn format_wfd_ts() -> String {
    let secs = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0))
        + 8 * 3600;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}-{d:02} {hour:02}:{minute:02}:{second:02}")
}

fn wfd_log(entry: &str) {
    let lock = WFD_LOG_LOCK.get_or_init(|| Mutex::new(()));
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let path = std::env::temp_dir().join("airloom-wfd.log");
    let mut lines: Vec<String> = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    lines.push(format!("[{}] {}", format_wfd_ts(), entry));
    if lines.len() > WFD_LOG_MAX_LINES {
        let drop_count = lines.len() - WFD_LOG_MAX_LINES;
        lines.drain(..drop_count);
    }
    let mut content = lines.join("\n");
    content.push('\n');
    let _ = std::fs::write(&path, content);
}

fn channel_to_mhz(channel: u32) -> u32 {
    match channel {
        1..=13 => 2407 + channel * 5,
        14 => 2484,
        32..=177 => 5000 + channel * 5,
        _ => 0,
    }
}

fn current_wifi_frequency_mhz() -> u32 {
    unsafe {
        let mut negotiated = 0u32;
        let mut handle = windows::Win32::Foundation::HANDLE::default();
        if WlanOpenHandle(2, None, &mut negotiated, &mut handle) != 0 {
            wfd_log("WLAN_QUERY failed=WlanOpenHandle");
            return 0;
        }
        let mut list_ptr: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        let mut freq = 0u32;
        if WlanEnumInterfaces(handle, None, &mut list_ptr) == 0 && !list_ptr.is_null() {
            let count = (*list_ptr).dwNumberOfItems as usize;
            let infos = std::slice::from_raw_parts((*list_ptr).InterfaceInfo.as_ptr(), count);
            for info in infos {
                let mut size = 0u32;
                let mut data_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
                if WlanQueryInterface(
                    handle,
                    &info.InterfaceGuid,
                    wlan_intf_opcode_channel_number,
                    None,
                    &mut size,
                    &mut data_ptr,
                    None,
                ) == 0
                    && !data_ptr.is_null()
                    && size >= std::mem::size_of::<u32>() as u32
                {
                    let ch = *(data_ptr as *const u32);
                    WlanFreeMemory(data_ptr);
                    let mhz = channel_to_mhz(ch);
                    if mhz > 0 {
                        freq = mhz;
                        wfd_log(&format!("WLAN_CHANNEL ch={ch} freq_mhz={mhz}"));
                        break;
                    }
                } else if !data_ptr.is_null() {
                    WlanFreeMemory(data_ptr);
                }
            }
            WlanFreeMemory(list_ptr as *const _);
        }
        let _ = WlanCloseHandle(handle, None);
        if freq == 0 {
            wfd_log("WLAN_CHANNEL unavailable (freq_mhz=0)");
        }
        freq
    }
}

fn interface_bssid_if_softap(
    if_index: u32,
    non_softap_macs: &[[u8; 6]],
) -> Option<String> {
    const IF_TYPE_IEEE80211: u32 = 71;
    let mut row = MIB_IFROW::default();
    row.dwIndex = if_index;
    let status = unsafe { GetIfEntry(&mut row) };
    if status != 0 || row.dwType != IF_TYPE_IEEE80211 || row.dwPhysAddrLen != 6 {
        return None;
    }
    let mac: [u8; 6] = row.bPhysAddr[..6].try_into().ok()?;
    let all_zero = mac.iter().all(|&b| b == 0);
    let all_ff = mac.iter().all(|&b| b == 0xff);
    let multicast = (mac[0] & 0x01) != 0;
    if all_zero || all_ff || multicast {
        return None;
    }
    let descr_len = (row.dwDescrLen as usize).min(row.bDescr.len());
    let descr = String::from_utf8_lossy(&row.bDescr[..descr_len])
        .trim_end_matches('\0')
        .to_ascii_lowercase();
    let looks_virtual_wifi = descr.contains("wi-fi direct")
        || descr.contains("hosted network")
        || descr.contains("virtual");
    let rejected_adapter = descr.contains("ethernet")
        || descr.contains("virtualbox")
        || descr.contains("vmware")
        || descr.contains("hyper-v")
        || descr.contains("loopback")
        || descr.contains("bluetooth");
    if !looks_virtual_wifi || rejected_adapter {
        return None;
    }
    if non_softap_macs.iter().any(|other| other == &mac) {
        return None;
    }
    Some(format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    ))
}

fn local_ipv4_snapshot() -> (Vec<String>, Option<(String, Option<String>)>) {
    unsafe {
        let mut size = 0u32;
        let _ = GetIpAddrTable(None, &mut size, false);
        if size == 0 {
            return (Vec::new(), None);
        }
        let mut buf = vec![0u8; size as usize];
        let table = buf.as_mut_ptr() as *mut MIB_IPADDRTABLE;
        if GetIpAddrTable(Some(table), &mut size, false) != 0 {
            return (Vec::new(), None);
        }
        let count = (*table).dwNumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).table.as_ptr(), count);
        let mut ips = Vec::new();
        let mut softap_ip_index: Option<(String, u32)> = None;
        let mut non_softap_macs: Vec<[u8; 6]> = Vec::new();
        for row in rows {
            let ip = std::net::Ipv4Addr::from(row.dwAddr.to_ne_bytes());
            if ip.is_loopback() || ip.is_unspecified() {
                continue;
            }
            let ip_str = ip.to_string();
            if ip_str.starts_with("192.168.137.") {
                if softap_ip_index.is_none() {
                    softap_ip_index = Some((ip_str.clone(), row.dwIndex));
                }
            } else {
                let mut if_row = MIB_IFROW::default();
                if_row.dwIndex = row.dwIndex;
                if GetIfEntry(&mut if_row) == 0 && if_row.dwPhysAddrLen == 6 {
                    if let Ok(mac) = <[u8; 6]>::try_from(&if_row.bPhysAddr[..6]) {
                        non_softap_macs.push(mac);
                    }
                }
            }
            ips.push(ip_str);
        }
        let softap = softap_ip_index.map(|(ip, idx)| {
            let bssid = interface_bssid_if_softap(idx, &non_softap_macs);
            (ip, bssid)
        });
        (ips, softap)
    }
}

fn local_ipv4_addrs() -> Vec<String> {
    local_ipv4_snapshot().0
}

fn log(_app: &AppHandle, level: &str, message: impl Into<String>) {
    note(level, message);
}

/// Diagnostics entry without an app handle (callbacks already hold one).
pub fn note(level: &str, message: impl Into<String>) {
    let message = message.into();
    if std::env::var_os("AIRLOOM_NEARBY_DEBUG").is_some() {
        eprintln!("[nearby][{level}] {message}");
    }
    let level = match level {
        "error" => airloom_core::LogLevel::Error,
        "warn" => airloom_core::LogLevel::Warn,
        "debug" => airloom_core::LogLevel::Debug,
        _ => airloom_core::LogLevel::Info,
    };
    airloom_core::logging::log(level, "nearby", message);
}

static OWNER: OnceLock<AppHandle> = OnceLock::new();

/// Called by the file card / drag-drop path before a large transfer. Asks Core
/// to prepare the high-speed channel. Core sends a Prepare signal over the best
/// control channel (LAN > Bluetooth > Iroh); the phone is the Wi-Fi Direct group
/// owner, creates the group and publishes its offer, and `join_from_core` then
/// joins it. This path never starts a PC-hosted access point: `ensure_host` is
/// reachable only from `prepare_from_peer`, which old phone builds still reach
/// by answering Prepare with a PC-hosted group instead of publishing an offer.
pub fn prepare(app: &AppHandle) {
    let _ = OWNER.set(app.clone());
    let Some(core) = app.state::<AppState>().core() else {
        return;
    };
    if !core.prepare_high_speed_channel() {
        let diag = core.iroh_route_diag();
        wfd_log(&format!("WFD_PREPARE_SKIPPED router_refused {diag}"));
        return;
    }
    core.record_nearby_activity();
    *nearby().last_activity.lock().unwrap() = Instant::now();
}

/// A peer asked over BLE for the high-speed channel. The router already moved
/// to `Starting`; only the platform-side access point needs to be brought up.
pub fn prepare_from_peer(app: &AppHandle) {
    let _ = OWNER.set(app.clone());
    wfd_log("WFD_PREPARE_IN source=peer");
    let Some(core) = app.state::<AppState>().core() else {
        return;
    };
    core.record_nearby_activity();
    *nearby().last_activity.lock().unwrap() = Instant::now();
    ensure_host(app, &core);
}

fn ensure_host(app: &AppHandle, core: &Arc<airloom_core::AirLoomCore>) {
    let healthy_ap_up = !nearby().wfd_starting.load(Ordering::SeqCst)
        && nearby().wfd.lock().unwrap().is_some()
        && nearby().listener.lock().unwrap().is_some();
    let has_stream = nearby().stream.lock().unwrap().is_some();
    if core.wifi_direct_active() && healthy_ap_up && has_stream {
        *nearby().last_activity.lock().unwrap() = Instant::now();
        core.record_nearby_activity();
        wfd_log("WFD_HOT_REUSE stream=alive");
        return;
    }
    if (core.wifi_direct_active() || core.wifi_direct_starting()) && healthy_ap_up {
        *nearby().last_activity.lock().unwrap() = Instant::now();
        if let Some(offer) = core.wifi_direct_offer() {
            // The offer always has a delivery path now: BLE when the phone is
            // attached, the iroh control stream otherwise.
            let delivered = core.publish_wifi_direct_offer(&offer);
            wfd_log(&format!(
                "WFD_OFFER_RESENT ssid={} port={} delivered={delivered}",
                offer.ssid, offer.port
            ));
            log(
                app,
                "debug",
                format!("Wi-Fi Direct offer republished (delivered: {delivered})"),
            );
        }
        return;
    }

    // `prepare_high_speed` is a synchronous Tauri command, and readiness only
    // arrives after the publisher's startup budget: create the credentials and
    // bring the AP up on a dedicated thread so no caller blocks for seconds.
    if nearby().wfd_starting.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    let core = Arc::clone(core);
    std::thread::spawn(move || {
        start_host(&app, &core);
        nearby().wfd_starting.store(false, Ordering::SeqCst);
    });
}

/// Creates fresh credentials, brings the access point up, then hands the offer
/// to the peer. Any failure is reported through `core.set_wifi_direct_failed`
/// with one of the `WFD_UNSUPPORTED` / `WIFI_DISABLED` / `TCP_HANDSHAKE_TIMEOUT`
/// reason strings the phone surfaces.
fn start_host(app: &AppHandle, core: &Arc<airloom_core::AirLoomCore>) {
    let _guard = lifecycle_lock().lock().unwrap();
    // Always tear down any leftover AP/socket from a prior interrupted attempt
    // so two SSIDs never fight or collide on the TCP listener port.
    if nearby().wfd.lock().unwrap().is_some()
        || nearby().listener.lock().unwrap().is_some()
        || nearby().conn_listener.lock().unwrap().is_some()
        || nearby().stream.lock().unwrap().is_some()
    {
        wfd_log("WFD_RESET_BEFORE_START");
        // An explicit local replace: also clear the old core tunnel. The new
        // offer/tunnel is only created/attached afterwards under the same
        // lifecycle lock, so this reset cannot touch a newer generation.
        stop_access_point_unlocked(true);
    }
    wait_previous_accept_exit();

    let host_ip_override = std::env::var("AIRLOOM_WFD_HOST_IP").ok();
    let host_ip = host_ip_override
        .clone()
        .unwrap_or_else(|| WFD_HOST_IP_FALLBACK.to_string());
    let mut offer = match core.create_wifi_direct_offer(host_ip, WFD_PORT) {
        Ok(offer) => offer,
        Err(err) => {
            log(app, "warn", format!("Wi-Fi Direct offer failed: {err}"));
            return;
        }
    };

    match start_access_point(app, core, &mut offer, host_ip_override.is_some()) {
        Ok(listener) => {
            *nearby().listener.lock().unwrap() = Some(listener);
            // Sync any fallback port or resolved SoftAP gateway IP back into
            // `core.nearby_offer` so subsequent resends carry the true endpoint.
            core.update_wifi_direct_offer(&offer);
            // Reset idle tracking right when the AP + virtual NIC become reachable
            // so startup latency never counts against the peer join window.
            *nearby().last_activity.lock().unwrap() = Instant::now();
            core.record_nearby_activity();
            // The AP is up, so the credentials (including any OS-rewritten SSID)
            // are worth handing over now.
            let delivered = core.publish_wifi_direct_offer(&offer);
            wfd_log(&format!(
                "WFD_OFFER_SENT ssid={} port={} delivered={delivered}",
                offer.ssid, offer.port
            ));
            log(
                app,
                "info",
                format!(
                    "Wi-Fi Direct AP up (ssid={}, {}:{}, offer delivered: {delivered})",
                    offer.ssid, offer.host_ip, offer.port
                ),
            );
            spawn_watchdog(app.clone());
        }
        Err(reason) => {
            core.set_wifi_direct_failed(reason.clone());
            core.clear_wifi_direct_offer();
            log(app, "warn", format!("Wi-Fi Direct unavailable: {reason}"));
        }
    }
}

fn wait_previous_accept_exit() {
    let done = nearby().accept_done.lock().unwrap().clone();
    if let Some(done) = done {
        for _ in 0..20 {
            if done.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

/// Best-effort socket buffer tuning for the accepted Wi-Fi Direct data socket.
fn tune_wfd_socket(stream: &TcpStream) {
    let socket = socket2::SockRef::from(stream);
    let _ = socket.set_send_buffer_size(WFD_SOCKET_BUFFER);
    let _ = socket.set_recv_buffer_size(WFD_SOCKET_BUFFER);
}

fn bind_wfd_listener(preferred_port: u16) -> Result<(TcpListener, u16), String> {
    let mut last_err = None;
    for attempt in 0..8 {
        match TcpListener::bind(("0.0.0.0", preferred_port)) {
            Ok(listener) => {
                let local_addr = listener
                    .local_addr()
                    .map(|addr| addr.to_string())
                    .unwrap_or_else(|_| format!("0.0.0.0:{preferred_port}"));
                let port = listener
                    .local_addr()
                    .map(|addr| addr.port())
                    .unwrap_or(preferred_port);
                wfd_log(&format!("WFD_LISTEN_READY bind=0.0.0.0 addr={local_addr}"));
                return Ok((listener, port));
            }
            Err(err) if err.kind() == std::io::ErrorKind::AddrInUse && attempt < 7 => {
                last_err = Some(err);
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(err) => {
                last_err = Some(err);
                break;
            }
        }
    }
    if let Ok(listener) = TcpListener::bind(("0.0.0.0", 0)) {
        if let Ok(addr) = listener.local_addr() {
            wfd_log(&format!(
                "WFD_BIND_FALLBACK preferred={} actual={} addr={addr}",
                preferred_port,
                addr.port()
            ));
            return Ok((listener, addr.port()));
        }
    }
    let detail = last_err
        .map(|err| err.to_string())
        .unwrap_or_else(|| "bind failed".into());
    wfd_log(&format!("WFD_BIND_FAIL port={preferred_port} err={detail}"));
    Err(format!("Wi-Fi Direct AP: listen {preferred_port}: {detail}"))
}

fn wait_for_softap_ipv4() -> (Vec<String>, Option<String>, Option<String>) {
    const SOFTAP_IP_WAIT_STEPS: u32 = 50; // up to 5s for the SoftAP virtual NIC to receive 192.168.137.x
    let (mut last_ips, mut softap) = local_ipv4_snapshot();
    for step in 0..SOFTAP_IP_WAIT_STEPS {
        if let Some((go_ip, bssid)) = softap {
            return (last_ips, Some(go_ip), bssid);
        }
        if step + 1 < SOFTAP_IP_WAIT_STEPS {
            std::thread::sleep(Duration::from_millis(100));
            let next = local_ipv4_snapshot();
            last_ips = next.0;
            softap = next.1;
        }
    }
    (last_ips, None, None)
}

fn start_access_point(
    app: &AppHandle,
    core: &Arc<airloom_core::AirLoomCore>,
    offer: &mut airloom_core::WifiDirectOffer,
    has_ip_override: bool,
) -> Result<TcpListener, String> {
    offer.frequency_mhz = current_wifi_frequency_mhz();
    wfd_log(&format!(
        "WFD_AP_PREPARE ssid={} port={} freq_mhz={}",
        offer.ssid, offer.port, offer.frequency_mhz
    ));
    let publisher = WiFiDirectAdvertisementPublisher::new()
        .map_err(|err| format!("Wi-Fi Direct AP: publisher: {err}"))?;
    let advertisement = publisher
        .Advertisement()
        .map_err(|err| format!("Wi-Fi Direct AP: advertisement: {err}"))?;
    // Autonomous group owner + Intensive discoverability + Legacy AP must ALL
    // be configured before `Start()`, otherwise Windows emits zero/sparse beacons.
    advertisement
        .SetIsAutonomousGroupOwnerEnabled(true)
        .map_err(|err| format!("Wi-Fi Direct AP: autonomous group owner: {err}"))?;
    advertisement
        .SetListenStateDiscoverability(WiFiDirectAdvertisementListenStateDiscoverability::Intensive)
        .map_err(|err| format!("Wi-Fi Direct AP: discoverability: {err}"))?;
    let legacy = advertisement
        .LegacySettings()
        .map_err(|err| format!("Wi-Fi Direct AP: legacy settings: {err}"))?;
    legacy
        .SetIsEnabled(true)
        .map_err(|err| format!("Wi-Fi Direct AP: legacy enable: {err}"))?;
    legacy
        .SetSsid(&HSTRING::from(&offer.ssid))
        .map_err(|err| format!("Wi-Fi Direct AP: SSID: {err}"))?;
    let credential = PasswordCredential::new()
        .map_err(|err| format!("Wi-Fi Direct AP: credential: {err}"))?;
    credential
        .SetPassword(&HSTRING::from(&offer.passphrase))
        .map_err(|err| format!("Wi-Fi Direct AP: passphrase: {err}"))?;
    legacy
        .SetPassphrase(&credential)
        .map_err(|err| format!("Wi-Fi Direct AP: passphrase: {err}"))?;

    let conn_listener = WiFiDirectConnectionListener::new()
        .map_err(|err| format!("Wi-Fi Direct AP: connection listener: {err}"))?;
    let _conn_token = conn_listener
        .ConnectionRequested(&TypedEventHandler::<
            WiFiDirectConnectionListener,
            WiFiDirectConnectionRequestedEventArgs,
        >::new(move |_sender, args| {
            let dev_name = args
                .as_ref()
                .and_then(|a| a.GetConnectionRequest().ok())
                .and_then(|req| req.DeviceInformation().ok())
                .and_then(|info| info.Name().ok())
                .map(|n| n.to_string())
                .unwrap_or_else(|| "unknown".into());
            let ips = local_ipv4_addrs();
            wfd_log(&format!(
                "WFD_CONN_REQUESTED peer={dev_name} ips=[{}]",
                ips.join(", ")
            ));
            Ok(())
        }))
        .map_err(|err| format!("Wi-Fi Direct AP: ConnectionRequested: {err}"))?;
    *nearby().conn_listener.lock().unwrap() = Some(conn_listener);

    // Subscribe before `Start` and keep the handler alive for the lifetime of
    // `publisher` so late Aborted/Stopped transitions are captured in airloom-wfd.log.
    let (status_tx, status_rx) = mpsc::channel();
    publisher
        .StatusChanged(&TypedEventHandler::<
            WiFiDirectAdvertisementPublisher,
            WiFiDirectAdvertisementPublisherStatusChangedEventArgs,
        >::new(
            move |_sender, args| {
                let Some(args) = args.as_ref() else {
                    return Ok(());
                };
                let status = args.Status()?;
                let err_code = args.Error().map(|error| error.0).unwrap_or(-1);
                wfd_log(&format!("WFD_STATUS_CHANGED status={} error={err_code}", status.0));
                let outcome = match status {
                    WiFiDirectAdvertisementPublisherStatus::Started => WfdStarted::Started,
                    WiFiDirectAdvertisementPublisherStatus::Aborted => WfdStarted::Aborted(err_code),
                    // Created/Stopped carry nothing actionable for initial startup wait.
                    _ => return Ok(()),
                };
                let _ = status_tx.send(outcome);
                Ok(())
            },
        ))
        .map_err(|err| format!("Wi-Fi Direct AP: StatusChanged: {err}"))?;
    if let Err(err) = publisher.Start().map_err(start_error_reason) {
        wfd_log(&format!("WFD_START_FAIL err={err}"));
        nearby().conn_listener.lock().unwrap().take();
        return Err(err);
    }
    let started = status_rx.recv_timeout(WFD_START_TIMEOUT);
    match started {
        Ok(WfdStarted::Started) => {}
        Ok(WfdStarted::Aborted(error)) => {
            let reason = aborted_reason(error);
            wfd_log(&format!("WFD_ABORTED code={error} reason={reason}"));
            let _ = publisher.Stop();
            nearby().conn_listener.lock().unwrap().take();
            return Err(reason);
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            let msg = format!(
                "电脑热点启动超时（{} 秒未就绪）",
                WFD_START_TIMEOUT.as_secs()
            );
            wfd_log(&format!("WFD_START_TIMEOUT reason={msg}"));
            let _ = publisher.Stop();
            nearby().conn_listener.lock().unwrap().take();
            return Err(msg);
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            let msg = "电脑热点启动失败（状态监听中断）".to_string();
            wfd_log(&format!("WFD_START_DISCONNECTED reason={msg}"));
            let _ = publisher.Stop();
            nearby().conn_listener.lock().unwrap().take();
            return Err(msg);
        }
    }

    // Read back the actual SSID/passphrase once `Started` arrives in case
    // Windows rewrote or truncated the legacy settings.
    if let Ok(actual_ssid) = legacy.Ssid().map(|s| s.to_string()) {
        let trimmed = actual_ssid.trim();
        if !trimmed.is_empty() && trimmed != offer.ssid {
            log(
                app,
                "info",
                format!("Wi-Fi Direct SSID rewritten by OS: {} -> {trimmed}", offer.ssid),
            );
            wfd_log(&format!("WFD_SSID_REWRITTEN from={} to={trimmed}", offer.ssid));
            offer.ssid = trimmed.to_string();
        }
    }
    if let Ok(actual_pass) = legacy
        .Passphrase()
        .and_then(|cred| cred.Password())
        .map(|s| s.to_string())
    {
        if !actual_pass.is_empty() && actual_pass != offer.passphrase {
            offer.passphrase = actual_pass;
        }
    }
    let (listener, bound_port) = match bind_wfd_listener(offer.port) {
        Ok(pair) => pair,
        Err(err) => {
            let _ = publisher.Stop();
            nearby().conn_listener.lock().unwrap().take();
            return Err(err);
        }
    };
    offer.port = bound_port;
    listener
        .set_nonblocking(true)
        .map_err(|err| format!("Wi-Fi Direct AP: nonblocking listen: {err}"))?;
    let worker = listener
        .try_clone()
        .map_err(|err| format!("Wi-Fi Direct AP: clone listener: {err}"))?;

    let (ips, go_ip, bssid) = wait_for_softap_ipv4();
    match go_ip {
        Some(ip) => {
            if !has_ip_override {
                offer.host_ip = ip;
            }
            wfd_log(&format!(
                "WFD_GO_IP_READY ip={} bssid={} ips=[{}]",
                offer.host_ip,
                bssid.as_deref().unwrap_or("none"),
                ips.join(", ")
            ));
        }
        None if has_ip_override => {
            wfd_log(&format!(
                "WFD_GO_IP_OVERRIDE host_ip={} ips=[{}]",
                offer.host_ip,
                ips.join(", ")
            ));
        }
        None => {
            // Never hand the phone an offer before the SoftAP virtual NIC has
            // an address and the listener is actually reachable: that was the
            // main reason "hotspot connected" still ended in TCP timeouts.
            let reason = format!(
                "临时热点未分配 IP（等待 5 秒未出现 192.168.137.x，当前地址：[{}]）",
                ips.join(", ")
            );
            wfd_log(&format!("WFD_GO_IP_MISSING {reason}"));
            let _ = publisher.Stop();
            nearby().conn_listener.lock().unwrap().take();
            return Err(reason);
        }
    }
    if !has_ip_override {
        offer.bssid = bssid;
    }
    if let Some(ref bssid_str) = offer.bssid {
        wfd_log(&format!("WFD_SOFTAP_BSSID bssid={bssid_str}"));
    } else {
        wfd_log("WFD_SOFTAP_BSSID skipped (unverified or override)");
    }
    wfd_log(&format!(
        "WFD_AP_STARTED ssid={} freq_mhz={} bssid={} host_ip={} port={} listen=0.0.0.0:{} ips=[{}]",
        offer.ssid,
        offer.frequency_mhz,
        offer.bssid.as_deref().unwrap_or("none"),
        offer.host_ip,
        offer.port,
        offer.port,
        ips.join(", ")
    ));

    // The group, listener port and virtual NIC readiness have all been checked:
    // start the peer setup clock from here.
    core.wifi_direct_host_ready();

    *nearby().wfd.lock().unwrap() = Some(publisher);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let done_flag = Arc::new(AtomicBool::new(false));
    *nearby().accept_stop.lock().unwrap() = Some(Arc::clone(&stop_flag));
    *nearby().accept_done.lock().unwrap() = Some(Arc::clone(&done_flag));

    let expected = offer.token.clone().into_bytes();
    let app = app.clone();
    std::thread::spawn(move || {
        let mut rejected_late_attach = false;
        loop {
            match worker.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).ok();
                    tune_wfd_socket(&stream);
                    // A scanner may connect and never send the token, so both
                    // halves of the handshake are bounded.
                    stream.set_read_timeout(Some(WFD_HANDSHAKE)).ok();
                    stream.set_write_timeout(Some(WFD_HANDSHAKE)).ok();
                    // First frame is the one-time token, sent by the phone as
                    // its ASCII hex form (64 bytes). A wrong token only costs
                    // this socket; the access point itself stays up.
                    let mut header = vec![0u8; expected.len()];
                    let mut outcome = match stream.read_exact(&mut header) {
                        Ok(()) if header == expected => Handshake::Complete,
                        Ok(()) => Handshake::Rejected,
                        Err(err) if io_timeout(&err) => Handshake::TimedOut,
                        Err(_) => Handshake::Rejected,
                    };
                    if outcome == Handshake::Complete {
                        outcome = match stream.write_all(WFD_GREETING) {
                            Ok(()) => Handshake::Complete,
                            Err(err) if io_timeout(&err) => Handshake::TimedOut,
                            Err(_) => Handshake::Rejected,
                        };
                    }
                    match outcome {
                        Handshake::Complete => {}
                        Handshake::Rejected => continue,
                        Handshake::TimedOut => {
                            // Close the stalled socket and report it: no data
                            // frame ever arrived, so the tunnel never opened.
                            let _ = stream.shutdown(Shutdown::Both);
                            if let Some(core) = app.state::<AppState>().core() {
                                core.set_wifi_direct_failed(WFD_HANDSHAKE_TIMEOUT);
                            }
                            log(
                                &app,
                                "warn",
                                format!("Wi-Fi Direct handshake failed: {WFD_HANDSHAKE_TIMEOUT}"),
                            );
                            continue;
                        }
                    }
                    stream.set_read_timeout(None).ok();
                    stream.set_write_timeout(Some(WFD_WRITE_TIMEOUT)).ok();
                    let token = String::from_utf8_lossy(&header).into_owned();
                    let Some(core) = app.state::<AppState>().core() else {
                        let _ = stream.shutdown(Shutdown::Both);
                        continue;
                    };
                    // The writer clone stays local until attach returned the
                    // generation. Only a successful attach installs it, paired
                    // with that exact generation; any error drops it here.
                    let writer = match stream.try_clone() {
                        Ok(writer) => writer,
                        Err(err) => {
                            log(&app, "warn", format!("WFD socket clone failed: {err}"));
                            let _ = stream.shutdown(Shutdown::Both);
                            continue;
                        }
                    };
                    // Core may emit frames from inside `wfd_attach` or from
                    // its receiver task before we install the live slot.
                    // Register a pending callback writer keyed to a unique
                    // attach epoch first; a stop or a newer attach bumps the
                    // epoch and makes this writer ineligible.
                    let callback_writer = match stream.try_clone() {
                        Ok(callback_writer) => callback_writer,
                        Err(err) => {
                            log(&app, "warn", format!("WFD callback clone failed: {err}"));
                            let _ = stream.shutdown(Shutdown::Both);
                            let _ = writer.shutdown(Shutdown::Both);
                            continue;
                        }
                    };
                    let epoch_before_attach = prepare_wfd_attach(callback_writer);
                    let wfd_generation = match core.wfd_attach(&token, true) {
                        Ok(generation) => generation,
                        Err(err) => {
                            // B16 late rejection: immediately close the socket
                            // and leave no writer, slot or reader task behind.
                            clear_wfd_attach(epoch_before_attach);
                            let _ = stream.shutdown(Shutdown::Both);
                            let _ = writer.shutdown(Shutdown::Both);
                            log(&app, "warn", format!("WFD attach rejected: {err}"));
                            wfd_log(&format!(
                                "WFD_HOST_ATTACH_REJECTED epoch={epoch_before_attach} err={err}"
                            ));
                            rejected_late_attach = true;
                            break;
                        }
                    };
                    match install_wfd_slot(wfd_generation, writer, epoch_before_attach) {
                        Ok(old_slot) => {
                            if let Some(old_slot) = old_slot {
                                old_slot.shutdown();
                                wfd_log(&format!(
                                    "WFD_HOST_SLOT_REPLACED old_gen={} new_gen={wfd_generation}",
                                    old_slot.generation
                                ));
                            }
                        }
                        Err(rejected_writer) => {
                            // An explicit local stop/replace raced this attach.
                            // Detach only this exact generation; a newer tunnel
                            // is never touched. No reader is started.
                            let _ = core.wfd_detach(wfd_generation);
                            let _ = rejected_writer.shutdown(Shutdown::Both);
                            let _ = stream.shutdown(Shutdown::Both);
                            wfd_log(&format!(
                                "WFD_HOST_ATTACH_DISCARDED gen={wfd_generation} epoch={epoch_before_attach}"
                            ));
                            continue;
                        }
                    }
                    *nearby().last_activity.lock().unwrap() = Instant::now();
                    log(&app, "info", "Wi-Fi Direct data tunnel authenticated");
                    let host_freq = core
                        .wifi_direct_offer()
                        .map(|offer| offer.frequency_mhz)
                        .unwrap_or(0);
                    begin_link_metrics("host", 0, host_freq);

                    let reader_core = core.clone();
                    let reader_app = app.clone();
                    std::thread::spawn(move || {
                        let mut buf = vec![0u8; WFD_READ_BUFFER];
                        let mut end = WfdReaderEnd::Eof;
                        loop {
                            while reader_core.wfd_rx_backpressured(
                                wfd_generation,
                                WFD_RX_BACKPRESSURE_WATERMARK,
                            ) {
                                std::thread::sleep(WFD_RX_BACKPRESSURE_POLL);
                            }
                            match stream.read(&mut buf) {
                                Ok(0) => break,
                                Ok(n) => {
                                    *nearby().last_activity.lock().unwrap() = Instant::now();
                                    note_wfd_rx(n as u64);
                                    match reader_core
                                        .wfd_receive(wfd_generation, buf[..n].to_vec())
                                    {
                                        Ok(true) => {}
                                        Ok(false) => {
                                            // Core no longer owns this generation.
                                            // Never detach or report a failure for
                                            // a socket that was replaced.
                                            end = WfdReaderEnd::CoreStale;
                                            break;
                                        }
                                        Err(err) => {
                                            log(
                                                &reader_app,
                                                "warn",
                                                format!("WFD frame read failed: {err}"),
                                            );
                                            end = WfdReaderEnd::CoreFatal;
                                            break;
                                        }
                                    }
                                }
                                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                                Err(err) => {
                                    log(
                                        &reader_app,
                                        "warn",
                                        format!("WFD socket read failed: {err}"),
                                    );
                                    end = WfdReaderEnd::IoError;
                                    break;
                                }
                            }
                        }
                        // EOF/read errors detach only this exact generation.
                        // Ok(false) is already stale and must not even call
                        // detach. Only detach(true) may report a peer failure.
                        let detach_accepted = if end == WfdReaderEnd::CoreStale {
                            false
                        } else {
                            reader_core.wfd_detach(wfd_generation)
                        };
                        let removed_own_slot = match take_wfd_slot_if(wfd_generation) {
                            Some(slot) => {
                                slot.shutdown();
                                true
                            }
                            None => false,
                        };
                        let _ = stream.shutdown(Shutdown::Both);
                        match classify_wfd_reader_end(end, detach_accepted, removed_own_slot) {
                            WfdReaderEffect::ReportFailure => {
                                finish_link_metrics("peer_closed");
                                reader_core.set_wifi_direct_failed("Wi-Fi Direct socket closed");
                                log(&reader_app, "info", "Wi-Fi Direct data tunnel closed");
                            }
                            WfdReaderEffect::CleanupOnly => {
                                finish_link_metrics("peer_closed");
                                wfd_log(&format!(
                                    "WFD_HOST_TUNNEL_CLEANUP gen={wfd_generation} end={end:?}"
                                ));
                            }
                            WfdReaderEffect::Stale => {
                                wfd_log(&format!(
                                    "WFD_HOST_TUNNEL_CLOSED stale_generation={wfd_generation}"
                                ));
                            }
                        }
                    });
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    if stop_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(_) => break,
            }
            if stop_flag.load(Ordering::SeqCst) || nearby().listener.lock().unwrap().is_none() {
                break;
            }
        }
        drop(worker);
        done_flag.store(true, Ordering::SeqCst);
        if rejected_late_attach {
            // B16 late rejection: Core refused the attach, so take down the
            // whole AP/listener of this round instead of leaving it orphaned.
            wfd_log("WFD_HOST_ATTACH_REJECTED_STOP");
            stop_access_point();
        }
    });
    Ok(listener)
}

/// First-frame handshake result for one accepted socket.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Handshake {
    Complete,
    /// Wrong token or a non-timeout I/O error: drop the socket silently.
    Rejected,
    /// Nothing arrived inside `WFD_HANDSHAKE`: report it to the core.
    TimedOut,
}

/// What the publisher reported while the AP was coming up.
enum WfdStarted {
    Started,
    /// Aborted; carries the raw `WiFiDirectError` value.
    Aborted(i32),
}

/// Windows reports a socket timeout as `WouldBlock`, not `TimedOut`.
fn io_timeout(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

/// `Windows.Devices.WiFiDirect.WiFiDirectError` only defines `Success`,
/// `RadioNotAvailable` and `ResourceInUse` (there is no "WLAN not available"
/// member), so the radio-off case is the one the phone shows as unsupported.
fn aborted_reason(error: i32) -> String {
    let error = WiFiDirectError(error);
    match error {
        WiFiDirectError::RadioNotAvailable => {
            "WFD_UNSUPPORTED: 电脑端 Wi-Fi 无线电不可用或未开启".into()
        }
        WiFiDirectError::ResourceInUse => {
            "WFD_UNSUPPORTED: 电脑端 Wi-Fi Direct 热点正被占用".into()
        }
        _ => format!("电脑热点启动失败（Wi-Fi Direct 错误码 {}）", error.0),
    }
}

/// Maps the HRESULT of a failed `Start`/activation call. The WinRT error enum
/// cannot express "WLAN service is off" (no member), so those HRESULTs are the
/// only place that case shows up.
fn start_error_reason(err: windows::core::Error) -> String {
    // HRESULT_FROM_WIN32(ERROR_SERVICE_DISABLED / ERROR_SERVICE_NOT_ACTIVE):
    // WLAN AutoConfig (WlanSvc) is disabled or stopped.
    const SERVICE_DISABLED: i32 = 0x8007_0422u32 as i32;
    const SERVICE_NOT_ACTIVE: i32 = 0x8007_0426u32 as i32;
    match err.code().0 {
        SERVICE_DISABLED | SERVICE_NOT_ACTIVE => {
            "WFD_UNSUPPORTED: 电脑端 WLAN AutoConfig 服务未启用".into()
        }
        _ => format!("电脑热点启动失败（{err}）"),
    }
}

fn band_label(frequency_mhz: u32) -> &'static str {
    if frequency_mhz >= WFD_5G_MIN_MHZ {
        "5GHz"
    } else {
        "2.4GHz"
    }
}

fn note_wfd_rx(bytes: u64) {
    if let Some(metrics) = nearby().metrics.lock().unwrap().as_mut() {
        metrics.bytes_rx += bytes;
    }
}

fn note_wfd_tx(bytes: u64) {
    if let Some(metrics) = nearby().metrics.lock().unwrap().as_mut() {
        metrics.bytes_tx += bytes;
    }
}

/// Records the established link's setup cost and band once; throughput counters
/// keep accumulating until `finish_link_metrics` reports the average.
fn begin_link_metrics(role: &'static str, setup_ms: u64, frequency_mhz: u32) {
    *nearby().metrics.lock().unwrap() = Some(LinkMetrics {
        role,
        setup_ms,
        frequency_mhz,
        connected_at: Instant::now(),
        bytes_rx: 0,
        bytes_tx: 0,
    });
    wfd_log(&format!(
        "WFD_METRICS role={role} setup_ms={setup_ms} freq_mhz={frequency_mhz} band={}",
        band_label(frequency_mhz)
    ));
}

fn finish_link_metrics(reason: &str) {
    let Some(metrics) = nearby().metrics.lock().unwrap().take() else {
        return;
    };
    let elapsed = metrics.connected_at.elapsed();
    let secs = elapsed.as_secs_f64().max(0.001);
    let total = metrics.bytes_rx + metrics.bytes_tx;
    let avg_mb_s = (total as f64 / 1_000_000.0) / secs;
    wfd_log(&format!(
        "WFD_METRICS_END role={} reason={reason} setup_ms={} freq_mhz={} band={} rx_bytes={} tx_bytes={} elapsed_ms={} avg_mb_s={avg_mb_s:.2}",
        metrics.role,
        metrics.setup_ms,
        metrics.frequency_mhz,
        band_label(metrics.frequency_mhz),
        metrics.bytes_rx,
        metrics.bytes_tx,
        elapsed.as_millis()
    ));
}

fn utf16_to_string(field: &[u16]) -> String {
    let len = field.iter().position(|&unit| unit == 0).unwrap_or(field.len());
    String::from_utf16_lossy(&field[..len])
}

/// Currently associated WLAN network as `(profile name, SSID)`; `None` when the
/// adapter is disconnected or the query is unavailable.
fn wlan_state_name(state: WLAN_INTERFACE_STATE) -> &'static str {
    match state.0 {
        0 => "not_ready",
        1 => "connected",
        2 => "ad_hoc",
        3 => "disconnecting",
        4 => "disconnected",
        5 => "associating",
        6 => "discovering",
        7 => "authenticating",
        _ => "unknown",
    }
}

fn with_wlan_handle<T>(f: impl FnOnce(windows::Win32::Foundation::HANDLE) -> T) -> Option<T> {
    unsafe {
        let mut negotiated = 0u32;
        let mut handle = windows::Win32::Foundation::HANDLE::default();
        if WlanOpenHandle(2, None, &mut negotiated, &mut handle) != 0 {
            return None;
        }
        let result = f(handle);
        let _ = WlanCloseHandle(handle, None);
        Some(result)
    }
}

fn wlan_interfaces(handle: windows::Win32::Foundation::HANDLE) -> Vec<WLAN_INTERFACE_INFO> {
    unsafe {
        let mut list_ptr: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        let mut out = Vec::new();
        if WlanEnumInterfaces(handle, None, &mut list_ptr) == 0 && !list_ptr.is_null() {
            let count = (*list_ptr).dwNumberOfItems as usize;
            let infos = std::slice::from_raw_parts((*list_ptr).InterfaceInfo.as_ptr(), count);
            out.extend_from_slice(infos);
            WlanFreeMemory(list_ptr as *const _);
        }
        out
    }
}

fn pick_wlan_interface(
    handle: windows::Win32::Foundation::HANDLE,
) -> Option<WLAN_INTERFACE_INFO> {
    let infos = wlan_interfaces(handle);
    infos
        .iter()
        .find(|info| info.isState == wlan_interface_state_connected)
        .or_else(|| {
            infos.iter().find(|info| {
                info.isState == wlan_interface_state_associating
                    || info.isState == wlan_interface_state_authenticating
                    || info.isState == wlan_interface_state_discovering
            })
        })
        .or_else(|| infos.first())
        .copied()
}

fn describe_wlan_interfaces(handle: windows::Win32::Foundation::HANDLE) -> String {
    let mut parts = Vec::new();
    for info in wlan_interfaces(handle) {
        parts.push(format!(
            "{}:{}:{:?}",
            utf16_to_string(&info.strInterfaceDescription),
            wlan_state_name(info.isState),
            info.InterfaceGuid
        ));
    }
    if parts.is_empty() {
        "none".to_string()
    } else {
        parts.join("|")
    }
}

/// Diagnostic snapshot for logs: adapter states plus the current profile/SSID.
fn wlan_diagnostics() -> String {
    let interfaces =
        with_wlan_handle(describe_wlan_interfaces).unwrap_or_else(|| "open_failed".to_string());
    format!(
        "iface=[{interfaces}] assoc={:?}",
        current_wlan_association()
    )
}

fn scan_contains_ssid(
    handle: windows::Win32::Foundation::HANDLE,
    interface: &windows::core::GUID,
    target_ssid: &str,
) -> bool {
    unsafe {
        let mut list_ptr: *mut WLAN_AVAILABLE_NETWORK_LIST = std::ptr::null_mut();
        let code = WlanGetAvailableNetworkList(handle, interface, 0, None, &mut list_ptr);
        if code != 0 || list_ptr.is_null() {
            return false;
        }
        let count = (*list_ptr).dwNumberOfItems as usize;
        let networks = (*list_ptr).Network.as_ptr();
        let mut found = false;
        for index in 0..count {
            let network = &*networks.add(index);
            let ssid = &network.dot11Ssid;
            let len = (ssid.uSSIDLength as usize).min(32);
            if std::str::from_utf8(&ssid.ucSSID[..len]).ok() == Some(target_ssid) {
                found = true;
                break;
            }
        }
        WlanFreeMemory(list_ptr as *const _);
        found
    }
}

fn trigger_wlan_scan() -> Result<(), String> {
    with_wlan_handle(|handle| {
        let Some(interface) = pick_wlan_interface(handle) else {
            wfd_log("WFD_CLIENT_SCAN_FAILED no_wlan_interface");
            return Err("没有可用的 WLAN 接口".to_string());
        };
        let code = unsafe { WlanScan(handle, &interface.InterfaceGuid, None, None, None) };
        wfd_log(&format!(
            "WFD_CLIENT_SCAN_TRIGGER code={code} iface=[{}]",
            describe_wlan_interfaces(handle)
        ));
        if code == 0 {
            Ok(())
        } else {
            Err(format!("WlanScan 返回码 {code}"))
        }
    })
    .unwrap_or_else(|| Err("WlanOpenHandle 失败".to_string()))
}

/// Triggers one active scan and polls scan results for up to `wait`. Returns
/// true as soon as the target SSID is visible; returning false only means the
/// caller should log a scan miss and still try connecting.
fn wait_for_scan_target(
    ssid: &str,
    wait: Duration,
    cancel: &AtomicBool,
) -> Result<bool, String> {
    let started = Instant::now();
    let deadline = started + wait;
    let mut last_scan = Instant::now();
    let scan_result = trigger_wlan_scan();
    if let Err(code) = &scan_result {
        wfd_log(&format!(
            "WFD_CLIENT_SCAN_UNAVAILABLE ssid={ssid} err={code}"
        ));
    }
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        let visible = with_wlan_handle(|handle| {
            let interface = pick_wlan_interface(handle)?;
            Some(scan_contains_ssid(handle, &interface.InterfaceGuid, ssid))
        })
        .flatten()
        .unwrap_or(false);
        if visible {
            wfd_log(&format!(
                "WFD_CLIENT_SCAN_FOUND ssid={ssid} elapsed_ms={}",
                started.elapsed().as_millis()
            ));
            return Ok(true);
        }
        let now = Instant::now();
        if now >= deadline {
            wfd_log(&format!(
                "WFD_CLIENT_SCAN_MISS ssid={ssid} elapsed_ms={} scan_ok={}",
                started.elapsed().as_millis(),
                scan_result.is_ok()
            ));
            return Ok(false);
        }
        if now.duration_since(last_scan) >= Duration::from_millis(1_200) {
            let _ = trigger_wlan_scan();
            last_scan = now;
        }
        std::thread::sleep(WFD_SCAN_POLL.min(deadline - now));
    }
}

fn current_wlan_association() -> Option<(String, String)> {
    unsafe {
        let mut negotiated = 0u32;
        let mut handle = windows::Win32::Foundation::HANDLE::default();
        if WlanOpenHandle(2, None, &mut negotiated, &mut handle) != 0 {
            return None;
        }
        let mut list_ptr: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        let mut found = None;
        if WlanEnumInterfaces(handle, None, &mut list_ptr) == 0 && !list_ptr.is_null() {
            let count = (*list_ptr).dwNumberOfItems as usize;
            let infos = std::slice::from_raw_parts((*list_ptr).InterfaceInfo.as_ptr(), count);
            for info in infos {
                let mut size = 0u32;
                let mut data_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
                if WlanQueryInterface(
                    handle,
                    &info.InterfaceGuid,
                    wlan_intf_opcode_current_connection,
                    None,
                    &mut size,
                    &mut data_ptr,
                    None,
                ) == 0
                    && !data_ptr.is_null()
                    && size >= std::mem::size_of::<WLAN_CONNECTION_ATTRIBUTES>() as u32
                {
                    let attrs = &*(data_ptr as *const WLAN_CONNECTION_ATTRIBUTES);
                    if attrs.isState == wlan_interface_state_connected {
                        let profile = utf16_to_string(&attrs.strProfileName);
                        let ssid = &attrs.wlanAssociationAttributes.dot11Ssid;
                        let ssid_len = (ssid.uSSIDLength as usize).min(32);
                        let ssid_text = String::from_utf8_lossy(&ssid.ucSSID[..ssid_len]).into_owned();
                        if !ssid_text.is_empty() {
                            found = Some((profile, ssid_text));
                        }
                    }
                    WlanFreeMemory(data_ptr);
                    if found.is_some() {
                        break;
                    }
                } else if !data_ptr.is_null() {
                    WlanFreeMemory(data_ptr);
                }
            }
            WlanFreeMemory(list_ptr as *const _);
        }
        let _ = WlanCloseHandle(handle, None);
        found
    }
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// WPA2-PSK/AES profile for one ephemeral group SSID. The profile name is the
/// short ASCII `AirLoom-WFD-xxxx` label so it never collides with a saved
/// network of the same name as the group's SSID.
fn wlan_profile_xml(profile_name: &str, ssid: &str, passphrase: &str) -> String {
    let mut ssid_hex = String::with_capacity(ssid.len() * 2);
    for byte in ssid.as_bytes() {
        ssid_hex.push_str(&format!("{byte:02x}"));
    }
    let name = xml_escape(profile_name);
    let ssid_text = xml_escape(ssid);
    let key = xml_escape(passphrase);
    format!(
        "<?xml version=\"1.0\"?>\r\n\
<WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\">\r\n\
  <name>{name}</name>\r\n\
  <SSIDConfig>\r\n\
    <SSID>\r\n\
      <hex>{ssid_hex}</hex>\r\n\
      <name>{ssid_text}</name>\r\n\
    </SSID>\r\n\
  </SSIDConfig>\r\n\
  <connectionType>ESS</connectionType>\r\n\
  <connectionMode>manual</connectionMode>\r\n\
  <MSM>\r\n\
    <security>\r\n\
      <authEncryption>\r\n\
        <authentication>WPA2PSK</authentication>\r\n\
        <encryption>AES</encryption>\r\n\
        <useOneX>false</useOneX>\r\n\
      </authEncryption>\r\n\
      <sharedKey>\r\n\
        <keyType>passPhrase</keyType>\r\n\
        <protected>false</protected>\r\n\
        <keyMaterial>{key}</keyMaterial>\r\n\
      </sharedKey>\r\n\
    </security>\r\n\
  </MSM>\r\n\
</WLANProfile>\r\n"
    )
}

fn is_stale_airloom_profile(profile: &str) -> bool {
    profile.starts_with(WFD_TEMP_PROFILE_PREFIX)
}

/// Removes leftover ephemeral `AirLoom-WFD-*` profiles before installing the
/// next one. A stale manual profile can otherwise leave the driver stuck in a
/// failed association state across cold restarts.
fn cleanup_stale_airloom_profiles() {
    let removed = with_wlan_handle(|handle| {
        let mut removed = 0usize;
        for interface in wlan_interfaces(handle) {
            let mut list_ptr: *mut WLAN_PROFILE_INFO_LIST = std::ptr::null_mut();
            let code =
                unsafe { WlanGetProfileList(handle, &interface.InterfaceGuid, None, &mut list_ptr) };
            if code != 0 || list_ptr.is_null() {
                wfd_log(&format!(
                    "WFD_CLIENT_PROFILE_LIST_FAILED code={code} iface=[{}]",
                    describe_wlan_interfaces(handle)
                ));
                continue;
            }
            let count = unsafe { (*list_ptr).dwNumberOfItems as usize };
            let names: Vec<String> = (0..count)
                .map(|index| unsafe {
                    let info = &*(*list_ptr).ProfileInfo.as_ptr().add(index);
                    utf16_to_string(&info.strProfileName)
                })
                .collect();
            unsafe { WlanFreeMemory(list_ptr as *const _) };
            for name in names {
                if !is_stale_airloom_profile(&name) {
                    continue;
                }
                let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
                let delete_code = unsafe {
                    WlanDeleteProfile(
                        handle,
                        &interface.InterfaceGuid,
                        PCWSTR(wide.as_ptr()),
                        None,
                    )
                };
                wfd_log(&format!(
                    "WFD_CLIENT_PROFILE_CLEANUP profile={name} code={delete_code}"
                ));
                if delete_code == 0 {
                    removed += 1;
                }
            }
        }
        if removed > 0 {
            wfd_log(&format!(
                "WFD_CLIENT_PROFILE_CLEANUP_DONE removed={removed} iface=[{}]",
                describe_wlan_interfaces(handle)
            ));
        }
        removed
    });
    if removed.is_none() {
        wfd_log("WFD_CLIENT_PROFILE_CLEANUP_FAILED WlanOpenHandle");
    }
}

fn install_wlan_profile(profile: &str, ssid: &str, passphrase: &str) -> Result<(), String> {
    cleanup_stale_airloom_profiles();
    let xml = wlan_profile_xml(profile, ssid, passphrase);
    let wide: Vec<u16> = xml.encode_utf16().chain(std::iter::once(0)).collect();
    let result = with_wlan_handle(|handle| {
        let Some(interface) = pick_wlan_interface(handle) else {
            return Err("没有可用的 WLAN 接口".to_string());
        };
        let mut reason = 0u32;
        let code = unsafe {
            WlanSetProfile(
                handle,
                &interface.InterfaceGuid,
                0,
                PCWSTR(wide.as_ptr()),
                PCWSTR::null(),
                true,
                None,
                &mut reason,
            )
        };
        wfd_log(&format!(
            "WFD_CLIENT_PROFILE_INSTALL profile={profile} ssid={ssid} code={code} reason={reason} iface=[{}]",
            describe_wlan_interfaces(handle)
        ));
        if code == 0 {
            Ok(())
        } else {
            Err(format!(
                "WlanSetProfile 返回码 {code}（原因 {reason}，接口 [{}]）",
                describe_wlan_interfaces(handle)
            ))
        }
    })
    .unwrap_or_else(|| Err("WlanOpenHandle 失败".to_string()));
    result.map_err(|detail| format!("安装 WLAN 配置文件失败：{detail}"))
}

fn connect_wlan_profile(profile: &str) -> Result<(), String> {
    let wide: Vec<u16> = profile.encode_utf16().chain(std::iter::once(0)).collect();
    with_wlan_handle(|handle| {
        let Some(interface) = pick_wlan_interface(handle) else {
            let message = "没有可用的 WLAN 接口".to_string();
            wfd_log(&format!(
                "WFD_CLIENT_WLAN_CONNECT profile={profile} code=-1 err={message}"
            ));
            return Err(message);
        };
        let parameters = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: PCWSTR(wide.as_ptr()),
            pDot11Ssid: std::ptr::null_mut(),
            pDesiredBssidList: std::ptr::null_mut(),
            dot11BssType: dot11_BSS_type_infrastructure,
            dwFlags: 0,
        };
        let code = unsafe { WlanConnect(handle, &interface.InterfaceGuid, &parameters, None) };
        wfd_log(&format!(
            "WFD_CLIENT_WLAN_CONNECT profile={profile} code={code} {}",
            wlan_diagnostics()
        ));
        if code == 0 {
            Ok(())
        } else {
            Err(format!(
                "WlanConnect 返回码 {code}（{}）",
                wlan_diagnostics()
            ))
        }
    })
    .unwrap_or_else(|| Err("发起 WLAN 连接失败：WlanOpenHandle 失败".to_string()))
}

fn delete_wlan_profile(profile: &str) {
    let wide: Vec<u16> = profile.encode_utf16().chain(std::iter::once(0)).collect();
    let code = with_wlan_handle(|handle| {
        let Some(interface) = pick_wlan_interface(handle) else {
            return -1i32;
        };
        unsafe {
            WlanDeleteProfile(
                handle,
                &interface.InterfaceGuid,
                PCWSTR(wide.as_ptr()),
                None,
            ) as i32
        }
    });
    match code {
        Some(0) => {}
        Some(code) => wfd_log(&format!(
            "WFD_CLIENT_PROFILE_DELETE_FAILED profile={profile} code={code}"
        )),
        None => wfd_log(&format!(
            "WFD_CLIENT_PROFILE_DELETE_FAILED profile={profile} err=WlanOpenHandle"
        )),
    }
}

/// Removes the temporary client profile and reconnects the previous network.
/// Idempotent: the first caller consumes `client`, later calls are no-ops.
fn release_client_network() {
    let Some(join) = nearby().client.lock().unwrap().take() else {
        return;
    };
    if !join.temp_profile.is_empty() {
        delete_wlan_profile(&join.temp_profile);
        wfd_log(&format!(
            "WFD_CLIENT_PROFILE_REMOVED profile={}",
            join.temp_profile
        ));
    }
    if let Some(previous) = join.restore_profile.as_deref() {
        match connect_wlan_profile(previous) {
            Ok(()) => wfd_log(&format!("WFD_CLIENT_RESTORED profile={previous}")),
            Err(err) => wfd_log(&format!(
                "WFD_CLIENT_RESTORE_FAILED profile={previous} err={err}"
            )),
        }
    }
}

/// Polls until the WLAN association reaches the offer's SSID. `retry_at`
/// returns `Ok(false)` after the first 5s miss so the caller can rescan and
/// retry once; the final deadline is the 15s association budget.
fn wait_for_offer_ssid(
    ssid: &str,
    deadline: Instant,
    retry_at: Option<Instant>,
    cancel: &AtomicBool,
) -> Result<bool, String> {
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        if current_wlan_association()
            .map(|(_, current)| current == ssid)
            .unwrap_or(false)
        {
            return Ok(true);
        }
        let now = Instant::now();
        if let Some(retry_at) = retry_at {
            if now >= retry_at {
                return Ok(false);
            }
        }
        if now >= deadline {
            return Err(format!(
                "timeout after {}ms (WLAN did not associate to {ssid})",
                WFD_ASSOCIATE_TIMEOUT.as_millis()
            ));
        }
        let next = retry_at.map(|retry| retry.min(deadline)).unwrap_or(deadline);
        std::thread::sleep(WFD_WLAN_POLL.min(next.saturating_duration_since(now)));
    }
}

/// Scans for the freshly started group and joins it, retrying once after a
/// 5s association miss or an immediate `WlanConnect` error.
fn join_wlan_offer(
    profile: &str,
    ssid: &str,
    overall_deadline: Instant,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let scan_wait = WFD_SCAN_WAIT.min(overall_deadline.saturating_duration_since(Instant::now()));
    if scan_wait > Duration::from_millis(100) {
        match wait_for_scan_target(ssid, scan_wait, cancel)? {
            true => {}
            false => wfd_log(&format!(
                "WFD_CLIENT_SCAN_PROCEED_WITHOUT_TARGET ssid={ssid} {}",
                wlan_diagnostics()
            )),
        }
    }
    let associate_deadline =
        (Instant::now() + WFD_ASSOCIATE_TIMEOUT).min(overall_deadline);
    let mut last_error: Option<String> = None;
    for attempt in 0..2 {
        if cancel.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        if attempt > 0 {
            wfd_log(&format!(
                "WFD_CLIENT_ASSOCIATE_RETRY ssid={ssid} last_error={} {}",
                last_error.as_deref().unwrap_or("-"),
                wlan_diagnostics()
            ));
            let rescan_wait = Duration::from_secs(2)
                .min(associate_deadline.saturating_duration_since(Instant::now()));
            if rescan_wait > Duration::from_millis(100) {
                let _ = wait_for_scan_target(ssid, rescan_wait, cancel)?;
            }
        }
        let connect_started = Instant::now();
        match connect_wlan_profile(profile) {
            Ok(()) => {
                let retry_at = if attempt == 0 {
                    Some((connect_started + WFD_ASSOCIATE_RETRY_AFTER).min(associate_deadline))
                } else {
                    None
                };
                match wait_for_offer_ssid(ssid, associate_deadline, retry_at, cancel)? {
                    true => return Ok(()),
                    false => {
                        last_error = Some(format!(
                            "association did not complete within {}ms",
                            WFD_ASSOCIATE_RETRY_AFTER.as_millis()
                        ));
                        wfd_log(&format!(
                            "WFD_CLIENT_ASSOCIATE_SLOW ssid={ssid} elapsed_ms={} {}",
                            connect_started.elapsed().as_millis(),
                            wlan_diagnostics()
                        ));
                    }
                }
            }
            Err(err) => {
                wfd_log(&format!(
                    "WFD_CLIENT_CONNECT_ERROR attempt={} ssid={ssid} err={err}",
                    attempt + 1
                ));
                last_error = Some(err);
                if attempt == 0 && !cancel.load(Ordering::SeqCst) {
                    let pause = Duration::from_millis(250).min(
                        associate_deadline.saturating_duration_since(Instant::now()),
                    );
                    std::thread::sleep(pause);
                }
            }
        }
    }
    Err(last_error.unwrap_or_else(|| {
        format!(
            "timeout after {}ms (WLAN did not associate to {ssid})",
            WFD_ASSOCIATE_TIMEOUT.as_millis()
        )
    }))
}

/// Called from the Core callback when the phone (group owner) publishes its
/// `WifiDirectOffer`. Returns immediately: WLAN scan/switch, association, TCP
/// dial and token handshake run on a dedicated thread under one 24s budget.
pub fn join_from_core(app: &AppHandle, offer: &airloom_core::WifiDirectOffer) {
    let _ = OWNER.set(app.clone());
    let Some(core) = app.state::<AppState>().core() else {
        return;
    };
    core.record_nearby_activity();
    *nearby().last_activity.lock().unwrap() = Instant::now();
    wfd_log(&format!(
        "WFD_JOIN_REQUEST ssid={} host={}:{} freq_mhz={} band={} bssid={}",
        offer.ssid,
        offer.host_ip,
        offer.port,
        offer.frequency_mhz,
        band_label(offer.frequency_mhz),
        offer.bssid.as_deref().unwrap_or("-"),
    ));
    if nearby().wfd_starting.load(Ordering::SeqCst) {
        wfd_log("WFD_JOIN_SKIP host_setup_in_progress");
        return;
    }
    if nearby().stream.lock().unwrap().is_some() {
        wfd_log("WFD_JOIN_SKIP already_attached");
        return;
    }
    if nearby().joining.swap(true, Ordering::SeqCst) {
        wfd_log("WFD_JOIN_SKIP join_in_progress");
        return;
    }
    let generation = CLIENT_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let cancel = Arc::new(AtomicBool::new(false));
    *nearby().join_cancel.lock().unwrap() = Some(cancel.clone());
    spawn_watchdog(app.clone());
    let app = app.clone();
    let offer = offer.clone();
    std::thread::spawn(move || {
        let result = join_client(&app, &offer, generation, &cancel);
        nearby().joining.store(false, Ordering::SeqCst);
        {
            let mut slot = nearby().join_cancel.lock().unwrap();
            if slot.as_ref().is_some_and(|flag| Arc::ptr_eq(flag, &cancel)) {
                *slot = None;
            }
        }
        if let Err(reason) = result {
            // Undo a partially installed profile on every failure, including a
            // timeout, so the PC does not stay on the phone's group SSID.
            release_client_network();
            let invalidated = cancel.load(Ordering::SeqCst)
                || CLIENT_GENERATION.load(Ordering::SeqCst) != generation;
            if invalidated {
                // Teardown (Core Stop/Abort or idle) already owns the link
                // state; do not report a failure for a link nobody waits on.
                wfd_log(&format!("WFD_JOIN_CANCELLED {reason}"));
            } else {
                wfd_log(&format!("WFD_JOIN_FAILED {reason}"));
                log(&app, "warn", format!("Wi-Fi Direct join failed: {reason}"));
                if let Some(core) = app.state::<AppState>().core() {
                    core.clear_wifi_direct_offer();
                    core.set_wifi_direct_failed(&reason);
                }
            }
        }
    });
}

fn join_client(
    app: &AppHandle,
    offer: &airloom_core::WifiDirectOffer,
    generation: u64,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let join_started = Instant::now();
    let deadline = join_started + WFD_CLIENT_CONNECT;
    let freq = offer.frequency_mhz;
    let band = band_label(freq);
    let host_ip = offer.host_ip.clone();
    let port = offer.port;

    // 1. WLAN: remember the current profile and join the phone's group.
    let previous = current_wlan_association();
    let previous_ssid = previous.as_ref().map(|(_, ssid)| ssid.clone());
    let restore_profile = match previous {
        Some((_profile, ssid)) if ssid == offer.ssid => None,
        Some((profile, _)) => Some(profile),
        None => None,
    };
    if previous_ssid.as_deref() != Some(offer.ssid.as_str()) {
        let temp_profile = format!("{WFD_TEMP_PROFILE_PREFIX}{generation:04X}");
        if cancel.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        wfd_log(&format!(
            "WFD_CLIENT_WLAN_START ssid={} temp_profile={temp_profile} {}",
            offer.ssid,
            wlan_diagnostics()
        ));
        install_wlan_profile(&temp_profile, &offer.ssid, &offer.passphrase)
            .map_err(|err| format!("Wi-Fi Direct 连接失败（WLAN 加入）：{err}"))?;
        // Record the profile before connecting so any later failure or teardown
        // can delete it and reconnect the previous network exactly once.
        *nearby().client.lock().unwrap() = Some(ClientJoin {
            temp_profile: temp_profile.clone(),
            restore_profile: restore_profile.clone(),
        });
        join_wlan_offer(&temp_profile, &offer.ssid, deadline, cancel)
            .map_err(|err| format!("Wi-Fi Direct 连接失败（WLAN 加入）：{err}"))?;
    } else {
        *nearby().client.lock().unwrap() = Some(ClientJoin {
            temp_profile: String::new(),
            restore_profile: None,
        });
    }
    let wlan_ms = join_started.elapsed().as_millis();
    wfd_log(&format!(
        "WFD_CLIENT_WLAN_JOINED ssid={} elapsed_ms={wlan_ms} band={band}",
        offer.ssid
    ));

    // 2. TCP connect inside the remaining budget. Every dial is bounded and the
    // loop stops at the shared deadline.
    let target: SocketAddr = format!("{}:{}", offer.host_ip, offer.port)
        .parse()
        .map_err(|err| format!("Wi-Fi Direct 连接失败（TCP 连接）：地址无效：{err}"))?;
    let mut stream = loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(format!(
                "timeout after {}ms connecting {target}",
                WFD_CLIENT_CONNECT.as_millis()
            ));
        }
        let attempt = WFD_TCP_ATTEMPT.min(deadline - now);
        match TcpStream::connect_timeout(&target, attempt) {
            Ok(stream) => break stream,
            Err(err) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(format!(
                        "timeout after {}ms connecting {target} ({err})",
                        WFD_CLIENT_CONNECT.as_millis()
                    ));
                }
                std::thread::sleep(WFD_TCP_RETRY.min(remaining));
            }
        }
    };
    let tcp_ms = join_started.elapsed().as_millis();
    wfd_log(&format!(
        "WFD_CLIENT_TCP_CONNECTED target={target} elapsed_ms={tcp_ms}"
    ));

    // 3. Token handshake, bounded by the remaining budget (never more than 5s).
    stream.set_nonblocking(false).ok();
    tune_wfd_socket(&stream);
    stream.set_nodelay(true).ok();
    let handshake_left = deadline.saturating_duration_since(Instant::now());
    if handshake_left.is_zero() {
        return Err(format!(
            "timeout after {}ms before token handshake",
            WFD_CLIENT_CONNECT.as_millis()
        ));
    }
    let handshake_timeout = handshake_left.min(WFD_HANDSHAKE);
    stream.set_read_timeout(Some(handshake_timeout)).ok();
    stream.set_write_timeout(Some(handshake_timeout)).ok();
    stream
        .write_all(offer.token.as_bytes())
        .map_err(|err| format!("token 发送失败：{err}"))?;
    let mut greeting = vec![0u8; WFD_GREETING.len()];
    stream
        .read_exact(&mut greeting)
        .map_err(|err| format!("未收到组主问候：{err}"))?;
    if greeting != WFD_GREETING {
        return Err(format!(
            "问候格式不符：{}",
            String::from_utf8_lossy(&greeting)
        ));
    }
    let handshake_ms = join_started.elapsed().as_millis();
    stream.set_read_timeout(None).ok();
    stream.set_write_timeout(Some(WFD_WRITE_TIMEOUT)).ok();

    // 4. Install the writer, attach in Core, then start the reader loop.
    let Some(core) = app.state::<AppState>().core() else {
        return Err("Wi-Fi Direct 连接失败：Core 未初始化".into());
    };
    if cancel.load(Ordering::SeqCst) || CLIENT_GENERATION.load(Ordering::SeqCst) != generation {
        return Err("cancelled".into());
    }
    let writer = stream
        .try_clone()
        .map_err(|err| format!("Wi-Fi Direct 连接失败（Socket）：clone 失败：{err}"))?;
    // Core may emit frames before `wfd_attach` returns (or before the install
    // below). Route them to a pending writer keyed to a unique attach epoch;
    // an explicit stop or newer attach bumps the epoch and invalidates it.
    let callback_writer = stream
        .try_clone()
        .map_err(|err| format!("Wi-Fi Direct 连接失败（Socket）：callback clone 失败：{err}"))?;
    let epoch_before_attach = prepare_wfd_attach(callback_writer);
    let wfd_generation = match core.wfd_attach(&offer.token, false) {
        Ok(wfd_generation) => wfd_generation,
        Err(err) => {
            clear_wfd_attach(epoch_before_attach);
            let _ = writer.shutdown(Shutdown::Both);
            let _ = stream.shutdown(Shutdown::Both);
            wfd_log(&format!(
                "WFD_CLIENT_ATTACH_REJECTED epoch={epoch_before_attach} err={err}"
            ));
            return Err(format!("Wi-Fi Direct 连接失败（attach）：{err}"));
        }
    };
    match install_wfd_slot(wfd_generation, writer, epoch_before_attach) {
        Ok(old_slot) => {
            if let Some(old_slot) = old_slot {
                old_slot.shutdown();
                wfd_log(&format!(
                    "WFD_CLIENT_SLOT_REPLACED old_gen={} new_gen={wfd_generation}",
                    old_slot.generation
                ));
            }
        }
        Err(rejected_writer) => {
            // An explicit local stop/replace raced this attach. Detach only
            // this exact generation and leave any newer tunnel untouched.
            let _ = core.wfd_detach(wfd_generation);
            let _ = rejected_writer.shutdown(Shutdown::Both);
            let _ = stream.shutdown(Shutdown::Both);
            wfd_log(&format!(
                "WFD_CLIENT_ATTACH_DISCARDED gen={wfd_generation} epoch={epoch_before_attach}"
            ));
            return Err("cancelled".into());
        }
    }
    *nearby().last_activity.lock().unwrap() = Instant::now();
    let setup_ms = join_started.elapsed().as_millis() as u64;
    begin_link_metrics("client", setup_ms, freq);
    wfd_log(&format!(
        "WFD_CLIENT_READY host={host_ip}:{port} freq_mhz={freq} band={band} wlan_ms={wlan_ms} tcp_ms={tcp_ms} handshake_ms={handshake_ms} setup_ms={setup_ms}"
    ));
    log(
        app,
        "info",
        format!("Wi-Fi Direct link ready as client ({host_ip}:{port}, {band}, {setup_ms} ms)"),
    );

    let reader_app = app.clone();
    let reader_core = Arc::clone(&core);
    let reader_host = host_ip.clone();
    let join_attempt = generation;
    std::thread::spawn(move || {
        let mut buf = vec![0u8; WFD_READ_BUFFER];
        let mut end = WfdReaderEnd::Eof;
        loop {
            while reader_core.wfd_rx_backpressured(
                wfd_generation,
                WFD_RX_BACKPRESSURE_WATERMARK,
            ) {
                std::thread::sleep(WFD_RX_BACKPRESSURE_POLL);
            }
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    *nearby().last_activity.lock().unwrap() = Instant::now();
                    note_wfd_rx(n as u64);
                    match reader_core.wfd_receive(wfd_generation, buf[..n].to_vec()) {
                        Ok(true) => {}
                        Ok(false) => {
                            // Core already dropped this exact generation (for
                            // example the offer expired). Never report a peer
                            // failure or touch whatever replaced it.
                            end = WfdReaderEnd::CoreStale;
                            break;
                        }
                        Err(err) => {
                            wfd_log(&format!(
                                "WFD_CLIENT_RECV_FAIL gen={wfd_generation} err={err}"
                            ));
                            end = WfdReaderEnd::CoreFatal;
                            break;
                        }
                    }
                }
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(err) => {
                    wfd_log(&format!(
                        "WFD_CLIENT_READ_FAIL gen={wfd_generation} err={err}"
                    ));
                    end = WfdReaderEnd::IoError;
                    break;
                }
            }
        }
        // Detach only this reader's generation. Only detach(true) proves this
        // reader owned the live link, so only then may it report a failure.
        let detach_accepted = if end == WfdReaderEnd::CoreStale {
            false
        } else {
            reader_core.wfd_detach(wfd_generation)
        };
        let removed_own_slot = match take_wfd_slot_if(wfd_generation) {
            Some(slot) => {
                slot.shutdown();
                true
            }
            None => false,
        };
        let _ = stream.shutdown(Shutdown::Both);
        match classify_wfd_reader_end(end, detach_accepted, removed_own_slot) {
            WfdReaderEffect::ReportFailure => {
                let reason = format!("Socket 断开：与组主 {reader_host} 的连接已关闭");
                wfd_log(&format!(
                    "WFD_CLIENT_TUNNEL_CLOSED gen={wfd_generation} {reason}"
                ));
                finish_link_metrics("peer_closed");
                // The WLAN profile belongs to the join attempt, not to this
                // socket: a late reader of an old tunnel never deletes a newer
                // join's profile.
                release_client_network_for(join_attempt);
                reader_core.set_wifi_direct_failed(format!(
                    "Wi-Fi Direct 连接失败（{reason}）"
                ));
                log(&reader_app, "info", "Wi-Fi Direct data tunnel closed");
            }
            WfdReaderEffect::CleanupOnly => {
                wfd_log(&format!(
                    "WFD_CLIENT_TUNNEL_CLEANUP gen={wfd_generation} end={end:?}"
                ));
                finish_link_metrics("peer_closed");
                release_client_network_for(join_attempt);
                log(&reader_app, "info", "Wi-Fi Direct data tunnel closed");
            }
            WfdReaderEffect::Stale => {
                wfd_log(&format!(
                    "WFD_CLIENT_TUNNEL_CLOSED stale_generation={wfd_generation}"
                ));
            }
        }
    });
    Ok(())
}

fn spawn_watchdog(app: AppHandle) {
    if nearby().watchdog_running.swap(true, Ordering::SeqCst) {
        return;
    }
    tauri::async_runtime::spawn(async move {
        // A one-tick mismatch is normal while wfd_attach returns and the
        // writer slot is installed, or while a reader clears its own slot.
        // Two consecutive mismatches (~2s apart) mean Core and the platform
        // socket disagree; tear both sides down rather than keep an orphan.
        let mut mismatch_ticks: u32 = 0;
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let Some(core) = app.state::<AppState>().core() else {
                break;
            };
            let core_active = core.wifi_direct_active();
            let core_starting = core.wifi_direct_starting();
            let host_starting = nearby().wfd_starting.load(Ordering::SeqCst);
            let joining = nearby().joining.load(Ordering::SeqCst);
            let slot_generation = nearby()
                .stream
                .lock()
                .unwrap()
                .as_ref()
                .map(|slot| slot.generation);
            let has_slot = slot_generation.is_some();
            if core_active != has_slot {
                mismatch_ticks = mismatch_ticks.saturating_add(1);
                wfd_log(&format!(
                    "WFD_WATCHDOG_MISMATCH core_active={core_active} slot_gen={slot_generation:?} tick={mismatch_ticks}"
                ));
                if mismatch_ticks >= 2 {
                    wfd_log(&format!(
                        "WFD_WATCHDOG_STOP reason=slot_mismatch core_active={core_active} slot_gen={slot_generation:?}"
                    ));
                    if core_active {
                        // Core believes a tunnel is live but the platform has
                        // no socket for it: report failure so Core clears that
                        // tunnel, then release every platform resource.
                        core.set_wifi_direct_failed("Wi-Fi Direct socket lost");
                    }
                    stop_access_point();
                    break;
                }
                continue;
            }
            mismatch_ticks = 0;
            if !core_active && !has_slot && !core_starting && !host_starting && !joining {
                let diag = core.iroh_route_diag();
                let err = core.wifi_direct_error();
                let reason = if let Some(detail) = err {
                    format!("router_off err={detail}")
                } else if diag.contains("online(局域网)") {
                    "lan_active".to_string()
                } else {
                    format!("router_off {diag}")
                };
                wfd_log(&format!("WFD_WATCHDOG_STOP reason={reason}"));
                stop_access_point();
                break;
            }
            let idle_limit = if core_active && has_slot {
                WFD_IDLE
            } else {
                WFD_STARTING_IDLE
            };
            let idle = nearby().last_activity.lock().unwrap().elapsed() >= idle_limit;
            if idle {
                log(
                    &app,
                    "info",
                    format!("Wi-Fi Direct idle for {}s, releasing", idle_limit.as_secs()),
                );
                wfd_log(&format!("WFD_WATCHDOG_STOP reason=idle_{}s", idle_limit.as_secs()));
                core.clear_wifi_direct_offer();
                core.set_wifi_direct_failed("idle timeout");
                stop_access_point();
                break;
            }
        }
        nearby().watchdog_running.store(false, Ordering::SeqCst);
    });
}

pub fn stop_from_core(reason: &str) {
    let has_state = nearby().wfd.lock().unwrap().is_some()
        || nearby().listener.lock().unwrap().is_some()
        || nearby().conn_listener.lock().unwrap().is_some()
        || nearby().attaching.lock().unwrap().is_some()
        || nearby().stream.lock().unwrap().is_some()
        || nearby().client.lock().unwrap().is_some()
        || nearby().joining.load(Ordering::SeqCst);
    if has_state {
        wfd_log(&format!("WFD_STOP_FROM_CORE reason={reason}"));
        // Core already moved the router to Off/LAN; release the platform side
        // (socket, temporary WLAN profile, Core tunnel) completely as well.
        stop_access_point_inner(true);
    }
}

pub fn peer_abort(reason: &str) {
    wfd_log(&format!("WFD_PEER_ABORT reason={reason}"));
    stop_access_point_inner(true);
}

fn stop_access_point() {
    stop_access_point_inner(true);
}

fn stop_access_point_inner(reset_core: bool) {
    let _guard = lifecycle_lock().lock().unwrap();
    stop_access_point_unlocked(reset_core);
}

fn stop_access_point_unlocked(reset_core: bool) {
    // Invalidate any in-flight client join and ask it to stop polling.
    CLIENT_GENERATION.fetch_add(1, Ordering::SeqCst);
    if let Some(cancel) = nearby().join_cancel.lock().unwrap().take() {
        cancel.store(true, Ordering::SeqCst);
    }
    let mut stopped_any = false;
    if let Some(flag) = nearby().accept_stop.lock().unwrap().take() {
        flag.store(true, Ordering::SeqCst);
    }
    if let Some(publisher) = nearby().wfd.lock().unwrap().take() {
        let _ = publisher.Stop();
        stopped_any = true;
    }
    if nearby().conn_listener.lock().unwrap().take().is_some() {
        stopped_any = true;
    }
    if nearby().listener.lock().unwrap().take().is_some() {
        stopped_any = true;
    }
    // Removing the live slot and bumping the transport epoch happen under the
    // same lock as install_wfd_slot, so an attach that is still in flight
    // either sees the new epoch and rejects its socket, or its slot is the one
    // removed here and shut down.
    if let Some(slot) = invalidate_wfd_slot() {
        slot.shutdown();
        stopped_any = true;
    }
    if stopped_any {
        wfd_log("WFD_AP_STOPPED");
    }
    finish_link_metrics("teardown");
    // Delete the temporary group profile and reconnect the previous network.
    release_client_network();
    if reset_core {
        // Only an explicit local stop/replace resets Core. The Core contract
        // guarantees wfd_reset does not synchronously call back into the
        // platform while the lifecycle lock is held here.
        if let Some(app) = OWNER.get() {
            if let Some(core) = app.state::<AppState>().core() {
                core.wfd_reset();
            }
        }
    }
}

/// Writes one encrypted WFD frame to the authenticated socket.
pub fn send_wfd_chunk(data: &[u8]) -> bool {
    // Hold both locks only long enough to pick and clone the socket. A frame
    // emitted during an in-flight attach goes to that attach's pending
    // writer, never to the slot being replaced; otherwise it goes to the
    // live slot. The pending writer is eligible only while its unique epoch
    // is current (prepared but not invalidated by stop/newer attach).
    let cloned = {
        let slot = lock_wfd_slot();
        let pending = lock_attaching();
        let current_epoch = nearby().transport_epoch.load(Ordering::SeqCst);
        let pending_stream = pending
            .as_ref()
            .filter(|writer| writer.epoch == current_epoch)
            .and_then(|writer| writer.stream.try_clone().ok());
        pending_stream.or_else(|| {
            slot.as_ref()
                .and_then(|live| live.stream.try_clone().ok())
        })
    };
    let Some(mut stream) = cloned else {
        return false;
    };
    if stream.write_all(data).is_err() {
        return false;
    }
    note_wfd_tx(data.len() as u64);
    *nearby().last_activity.lock().unwrap() = Instant::now();
    true
}

/// Human readable Bluetooth adapter state for the verification report.
pub fn adapter_report() -> String {
    match BluetoothAdapter::GetDefaultAsync()
        .ok()
        .and_then(|operation| operation.join().ok())
    {
        Some(adapter) => {
            let address = adapter
                .BluetoothAddress()
                .map(|value| format!("{value:012X}"))
                .unwrap_or_else(|_| "unknown".into());
            format!(
                "adapter {address}, LE={}",
                adapter.IsLowEnergySupported().unwrap_or(false)
            )
        }
        None => "no Bluetooth adapter (off or absent)".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        classify_wfd_reader_end, clear_wfd_attach, install_wfd_slot, invalidate_wfd_slot,
        is_stale_airloom_profile, nearby, prepare_wfd_attach, send_wfd_chunk, WfdReaderEffect,
        WfdReaderEnd, WFD_ASSOCIATE_RETRY_AFTER, WFD_ASSOCIATE_TIMEOUT, WFD_CLIENT_CONNECT,
        WFD_SCAN_WAIT, WFD_STARTING_IDLE, WFD_TEMP_PROFILE_PREFIX, WFD_WLAN_POLL,
    };
    use std::io::Read;
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    fn tcp_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let peer = TcpStream::connect(address).unwrap();
        let (local, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        (local, peer)
    }

    fn read_exact(peer: &mut TcpStream, expected: &[u8]) {
        let mut buffer = vec![0u8; expected.len()];
        peer.read_exact(&mut buffer).unwrap();
        assert_eq!(buffer, expected);
    }

    #[test]
    fn wfd_cold_start_budgets_cover_scan_association_and_retry() {
        assert_eq!(WFD_ASSOCIATE_TIMEOUT.as_millis(), 15_000);
        assert_eq!(WFD_ASSOCIATE_RETRY_AFTER, Duration::from_secs(5));
        assert!(WFD_SCAN_WAIT > Duration::ZERO);
        assert!(WFD_WLAN_POLL < WFD_ASSOCIATE_RETRY_AFTER);
        assert!(WFD_CLIENT_CONNECT >= WFD_SCAN_WAIT + WFD_ASSOCIATE_TIMEOUT);
        assert!(WFD_STARTING_IDLE >= WFD_CLIENT_CONNECT);
    }

    #[test]
    fn stale_profile_cleanup_matches_only_airloom_wfd_profiles() {
        assert!(is_stale_airloom_profile("AirLoom-WFD-0001"));
        assert!(is_stale_airloom_profile(&format!("{WFD_TEMP_PROFILE_PREFIX}FFFF")));
        assert!(!is_stale_airloom_profile("DIRECT-0C-Xiaomi 15 Pro"));
        assert!(!is_stale_airloom_profile("HomeWiFi"));
        assert!(!is_stale_airloom_profile("AirLoom-WFD"));
    }

    #[test]
    fn matching_eof_detach_true_reports_peer_failure() {
        assert_eq!(
            classify_wfd_reader_end(WfdReaderEnd::Eof, true, true),
            WfdReaderEffect::ReportFailure
        );
        assert_eq!(
            classify_wfd_reader_end(WfdReaderEnd::IoError, true, false),
            WfdReaderEffect::ReportFailure
        );
        assert_eq!(
            classify_wfd_reader_end(WfdReaderEnd::CoreFatal, true, true),
            WfdReaderEffect::ReportFailure
        );
    }

    #[test]
    fn stale_generation_never_reports_failure_or_touches_new_slot() {
        // An old socket's EOF: wfd_detach(old_gen) returned false, and the
        // newer generation's slot was not ours to remove.
        assert_eq!(
            classify_wfd_reader_end(WfdReaderEnd::Eof, false, false),
            WfdReaderEffect::Stale
        );
        assert_eq!(
            classify_wfd_reader_end(WfdReaderEnd::IoError, false, false),
            WfdReaderEffect::Stale
        );
        assert_eq!(
            classify_wfd_reader_end(WfdReaderEnd::CoreFatal, false, false),
            WfdReaderEffect::Stale
        );
    }

    #[test]
    fn core_ok_false_is_stale_even_if_we_remove_our_own_orphan_slot() {
        // Ok(false) means Core already moved on: no failure report, even when
        // the platform still had our orphaned slot to clean up.
        assert_eq!(
            classify_wfd_reader_end(WfdReaderEnd::CoreStale, false, false),
            WfdReaderEffect::Stale
        );
        assert_eq!(
            classify_wfd_reader_end(WfdReaderEnd::CoreStale, false, true),
            WfdReaderEffect::CleanupOnly
        );
        // detach is never called for CoreStale, but even a stray true cannot
        // turn it into a failure report.
        assert_eq!(
            classify_wfd_reader_end(WfdReaderEnd::CoreStale, true, true),
            WfdReaderEffect::CleanupOnly
        );
    }

    #[test]
    fn fatal_error_with_detach_false_and_own_slot_is_cleanup_only() {
        // Core fatal error already cleared the matching generation; detach
        // returns false and only platform cleanup remains.
        assert_eq!(
            classify_wfd_reader_end(WfdReaderEnd::CoreFatal, false, true),
            WfdReaderEffect::CleanupOnly
        );
        // Same for an EOF where Core had already been reset locally.
        assert_eq!(
            classify_wfd_reader_end(WfdReaderEnd::Eof, false, true),
            WfdReaderEffect::CleanupOnly
        );
    }

    #[test]
    fn pending_attach_writer_routes_and_stop_invalidates_epochs() {
        // Only this test touches the process-wide WFD static state.
        let _ = invalidate_wfd_slot();
        let (local1, mut peer1) = tcp_pair();
        let (local2, mut peer2) = tcp_pair();

        // 1. Frames emitted while wfd_attach is still running go to the
        // pending writer (the attached socket), even before a slot exists.
        let epoch1 = prepare_wfd_attach(local1.try_clone().unwrap());
        assert_eq!(nearby().transport_epoch.load(Ordering::SeqCst), epoch1);
        assert!(send_wfd_chunk(b"pending-1"));
        read_exact(&mut peer1, b"pending-1");

        // 2. Installing with the current attach epoch moves that socket live
        // and removes the pending writer.
        let old = install_wfd_slot(11, local1.try_clone().unwrap(), epoch1)
            .expect("current epoch must install");
        assert!(old.is_none());
        assert!(nearby().attaching.lock().unwrap().is_none());
        assert!(send_wfd_chunk(b"live-1"));
        read_exact(&mut peer1, b"live-1");

        // 3. A newer attach bumps the epoch. Its pending writer takes the
        // frames, and a late install using the old epoch is rejected without
        // touching the newer pending writer.
        let epoch2 = prepare_wfd_attach(local2.try_clone().unwrap());
        assert!(epoch2 > epoch1);
        assert!(send_wfd_chunk(b"pending-2"));
        read_exact(&mut peer2, b"pending-2");
        let rejected = install_wfd_slot(12, local1.try_clone().unwrap(), epoch1);
        assert!(rejected.is_err());
        {
            let pending = nearby().attaching.lock().unwrap();
            assert_eq!(pending.as_ref().map(|writer| writer.epoch), Some(epoch2));
        }

        // 4. Installing the newer generation replaces the old live slot and
        // subsequent frames flow on the new socket.
        let old = install_wfd_slot(12, local2.try_clone().unwrap(), epoch2)
            .expect("newest epoch must install");
        assert_eq!(old.map(|slot| slot.generation), Some(11));
        assert!(nearby().attaching.lock().unwrap().is_none());
        assert!(send_wfd_chunk(b"live-2"));
        read_exact(&mut peer2, b"live-2");

        // 5. Explicit local stop removes the live slot and shuts down an
        // in-flight pending writer; its late install is rejected and no
        // further frame can be routed.
        let (local3, mut peer3) = tcp_pair();
        let epoch3 = prepare_wfd_attach(local3.try_clone().unwrap());
        let stopped = invalidate_wfd_slot();
        assert_eq!(stopped.map(|slot| slot.generation), Some(12));
        assert!(nearby().attaching.lock().unwrap().is_none());
        assert!(!send_wfd_chunk(b"after-stop"));
        assert!(install_wfd_slot(13, local3.try_clone().unwrap(), epoch3).is_err());
        let mut eof = [0u8; 1];
        assert_eq!(peer3.read(&mut eof).unwrap_or(0), 0);
        // clear_wfd_attach for an old epoch never removes a newer pending
        // writer.
        let (local4, mut peer4) = tcp_pair();
        let epoch4 = prepare_wfd_attach(local4.try_clone().unwrap());
        clear_wfd_attach(epoch3);
        assert!(send_wfd_chunk(b"pending-4"));
        read_exact(&mut peer4, b"pending-4");
        clear_wfd_attach(epoch4);
        assert!(nearby().attaching.lock().unwrap().is_none());
        drop(local4);
        let _ = invalidate_wfd_slot();
    }
}
