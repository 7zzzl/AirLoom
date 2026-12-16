//! Windows near-field transport: on-demand Wi-Fi Direct legacy access point.
//!
//! Best-effort. A machine with Wi-Fi Direct disabled by policy silently stays
//! on iroh; the failure is written to the diagnostics log instead of
//! interrupting the user. Bluetooth itself lives in `bluetooth.rs` (central /
//! RFCOMM); this module only hosts the high-speed data channel.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};
use windows::core::HSTRING;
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
    wlan_intf_opcode_channel_number, WlanCloseHandle, WlanEnumInterfaces, WlanFreeMemory,
    WlanOpenHandle, WlanQueryInterface, WLAN_INTERFACE_INFO_LIST,
};

use crate::state::AppState;

const WFD_PORT: u16 = 47821;
const WFD_IDLE: Duration = Duration::from_secs(45);
/// Setup budget while waiting for the peer to associate over WifiNetworkSpecifier
/// (60s Android < 70s Core < 80s PC watchdog so the AP never tears down prematurely).
const WFD_STARTING_IDLE: Duration = Duration::from_secs(80);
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

struct Nearby {
    wfd: Mutex<Option<WiFiDirectAdvertisementPublisher>>,
    conn_listener: Mutex<Option<WiFiDirectConnectionListener>>,
    listener: Mutex<Option<TcpListener>>,
    accept_stop: Mutex<Option<Arc<AtomicBool>>>,
    accept_done: Mutex<Option<Arc<AtomicBool>>>,
    stream: Mutex<Option<TcpStream>>,
    last_activity: Mutex<Instant>,
    /// A `start_host` thread is creating credentials / bringing the AP up.
    wfd_starting: AtomicBool,
}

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
        last_activity: Mutex::new(Instant::now()),
        wfd_starting: AtomicBool::new(false),
    })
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

/// Called by the file card / drag-drop path before a large transfer. Starts
/// the private access point only if it is not already up.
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
    ensure_host(app, &core);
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
    {
        wfd_log("WFD_RESET_BEFORE_START");
        stop_access_point_unlocked(false);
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
                        continue;
                    };
                    // Install the writer before attach: `wfd_attach` marks the
                    // channel ready, and a waiting transfer may emit its first
                    // frames immediately.
                    let writer = match stream.try_clone() {
                        Ok(writer) => writer,
                        Err(err) => {
                            log(&app, "warn", format!("WFD socket clone failed: {err}"));
                            continue;
                        }
                    };
                    *nearby().stream.lock().unwrap() = Some(writer);
                    if let Err(err) = core.wfd_attach(&token, true) {
                        nearby().stream.lock().unwrap().take();
                        log(&app, "warn", format!("WFD attach failed: {err}"));
                        continue;
                    }
                    *nearby().last_activity.lock().unwrap() = Instant::now();
                    log(&app, "info", "Wi-Fi Direct data tunnel authenticated");

                    let reader_core = core.clone();
                    let reader_app = app.clone();
                    std::thread::spawn(move || {
                        let mut buf = vec![0u8; 64 * 1024];
                        loop {
                            match stream.read(&mut buf) {
                                Ok(0) => break,
                                Ok(n) => {
                                    *nearby().last_activity.lock().unwrap() = Instant::now();
                                    if let Err(err) =
                                        reader_core.wfd_receive(buf[..n].to_vec())
                                    {
                                        log(
                                            &reader_app,
                                            "warn",
                                            format!("WFD frame read failed: {err}"),
                                        );
                                        break;
                                    }
                                }
                                Err(err) => {
                                    log(
                                        &reader_app,
                                        "warn",
                                        format!("WFD socket read failed: {err}"),
                                    );
                                    break;
                                }
                            }
                        }
                        nearby().stream.lock().unwrap().take();
                        reader_core.wfd_detach();
                        reader_core.set_wifi_direct_failed("Wi-Fi Direct socket closed");
                        log(&reader_app, "info", "Wi-Fi Direct data tunnel closed");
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

fn spawn_watchdog(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let Some(core) = app.state::<AppState>().core() else {
                break;
            };
            if !core.wifi_direct_active() && !core.wifi_direct_starting() {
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
            let idle_limit = if core.wifi_direct_active() {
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
    });
}

pub fn stop_from_core(reason: &str) {
    let had_hw = nearby().wfd.lock().unwrap().is_some()
        || nearby().listener.lock().unwrap().is_some()
        || nearby().conn_listener.lock().unwrap().is_some();
    if had_hw {
        wfd_log(&format!("WFD_STOP_FROM_CORE reason={reason}"));
        stop_access_point_inner(false);
    }
}

pub fn peer_abort(reason: &str) {
    wfd_log(&format!("WFD_PEER_ABORT reason={reason}"));
    stop_access_point_inner(false);
}

fn stop_access_point() {
    stop_access_point_inner(true);
}

fn stop_access_point_inner(detach_core: bool) {
    let _guard = lifecycle_lock().lock().unwrap();
    stop_access_point_unlocked(detach_core);
}

fn stop_access_point_unlocked(detach_core: bool) {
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
    if let Some(stream) = nearby().stream.lock().unwrap().take() {
        let _ = stream.shutdown(Shutdown::Both);
        stopped_any = true;
    }
    if stopped_any {
        wfd_log("WFD_AP_STOPPED");
    }
    if detach_core {
        if let Some(app) = OWNER.get() {
            if let Some(core) = app.state::<AppState>().core() {
                core.wfd_detach();
            }
        }
    }
}

/// Writes one encrypted WFD frame to the authenticated socket.
pub fn send_wfd_chunk(data: &[u8]) -> bool {
    let Some(mut stream) = nearby()
        .stream
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|stream| stream.try_clone().ok())
    else {
        return false;
    };
    if stream.write_all(data).is_err() {
        return false;
    }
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
