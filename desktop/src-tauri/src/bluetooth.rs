//! Windows near-field Bluetooth: BLE watcher + RFCOMM data link.
//!
//! The phone advertises a rotating token inside the service data of our
//! service UUID. We scan (active), verify the token against the core, then
//! dial the phone's RFCOMM service. The RFCOMM stream is the low-bandwidth
//! near-field channel; Wi-Fi Direct takes over for large files (`nearby.rs`).
//!
//! Everything here is best-effort: failures are reported through
//! `bluetooth_status` and the diagnostics log, never by interrupting the user.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::mpsc as tokio_mpsc;
use windows::core::GUID;
use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementPublisher, BluetoothLEAdvertisementPublisherStatus,
    BluetoothLEAdvertisementPublisherStatusChangedEventArgs,
    BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
    BluetoothLEAdvertisementWatcherStatus, BluetoothLEAdvertisementWatcherStoppedEventArgs,
    BluetoothLEScanningMode, BluetoothLEManufacturerData,
};
use windows::Devices::Bluetooth::Rfcomm::{RfcommDeviceService, RfcommServiceId};
use windows::Devices::Bluetooth::{
    BluetoothAdapter, BluetoothCacheMode, BluetoothDevice, BluetoothLEDevice,
};
use windows::Devices::Enumeration::DevicePairingResultStatus;
use windows::Devices::Radios::RadioState;
use windows::Foundation::TypedEventHandler;
use windows_future::{AsyncStatus, IAsyncOperation};
use windows::Networking::Sockets::{SocketProtectionLevel, StreamSocket};
use windows::Storage::Streams::{DataReader, DataWriter, InputStreamOptions};
use windows::Win32::Devices::Bluetooth::{
    BluetoothFindDeviceClose, BluetoothFindFirstDevice, BluetoothFindNextDevice,
    BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS,
};
use windows::Win32::Foundation::HANDLE;

use crate::state::AppState;

/// Service UUID shared with the phone and the core.
pub const SERVICE_UUID: GUID = GUID::from_u128(0x8f0a2c9d_4b6e_4f1a_9e2d_7c5b3a1d0e64);
const AD_TYPE_MANUFACTURER_DATA: u8 = 0xFF;
/// Company id used by the phone's manufacturer-data advertisement.
const MANUFACTURER_COMPANY_ID: [u8; 2] = [0xFF, 0xFF];
/// Advertisement magic: `ALRM` + kind byte + 10-byte token = 15 bytes.
const AD_MAGIC: [u8; 4] = *b"ALRM";
const AD_PAYLOAD_LEN: usize = 4 + 1 + TOKEN_LEN;
const AD_KIND_PAIRING: u8 = 0x01;
const AD_KIND_TOKEN: u8 = 0x02;
const AD_KIND_PC_BEACON: u8 = 0x03;
const TOKEN_LEN: usize = 10;
/// The phone is usually lying on the desk or in a pocket — do not be picky.
const MIN_RSSI: i16 = -92;
/// Retry delays after a failed attempt; stops automatic retries once exhausted.
const BACKOFF_SECS: [u64; 3] = [3, 5, 10];
/// Debounce window so back-to-back BLE packets within the same burst do not
/// spawn duplicate dial threads before `attempt` acquires `connecting`.
const ALRM_BURST_DEBOUNCE_MS: u64 = 1_500;
/// Send a lightweight ping when the RFCOMM stream is idle this long.
const KEEPALIVE_IDLE_MS: u64 = 4_000;
/// Close the RFCOMM socket if nothing arrived within this window after ping.
const KEEPALIVE_TIMEOUT_MS: u64 = 8_000;
/// How long a "is the phone bonded in Windows" check is cached so a pairing
/// marker advertisement does not query the bonded list on every packet.
const BOND_CACHE_TTL: Duration = Duration::from_secs(5);
/// Budget for the plaintext-inside-encrypted-RFCOMM pairing bootstrap frame.
const BOOTSTRAP_TIMEOUT: Duration = Duration::from_secs(30);
/// How long one Windows system-pairing prompt may stay unanswered before the
/// worker cancels and retries (the user asked for a 5 second retry cadence).
const PAIRING_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(5);
/// Total budget for the PC-initiated Windows system pairing stage.
const PAIRING_TOTAL_TIMEOUT: Duration = Duration::from_secs(30);
/// Grace period after seeing a matching phone BLE pairing marker before the
/// PC falls back to the Bluetooth-only (6-digit manual code) pairing path.
const PAIRING_MANUAL_GRACE: Duration = Duration::from_secs(2);
/// The QR/pairing session stays quiet and scanning until this long after open.
const PAIRING_SCAN_TTL: Duration = Duration::from_secs(120);
/// Upper bound for the bootstrap frame length (4-byte big-endian prefix).
const BOOTSTRAP_MAX: usize = 65_536;
/// RFCOMM is a byte stream, so fragmentation only bounds JSON payload size;
/// 16 KiB keeps a 3 MiB clipboard image at a few hundred fragments.
const ATTACH_MTU: u16 = 16_384;

struct Bt {
    app: Mutex<Option<AppHandle>>,
    watcher: Mutex<Option<BluetoothLEAdvertisementWatcher>>,
    publisher: Mutex<Option<BluetoothLEAdvertisementPublisher>>,
    /// Incremented on every watcher start/stop; stale callbacks are ignored.
    generation: AtomicU64,
    /// Incremented on every publisher start/stop; stale callbacks are ignored.
    pub_generation: AtomicU64,
    /// Incremented whenever a scheduled retry is replaced or canceled.
    retry_generation: AtomicU64,
    /// Incremented whenever a new RFCOMM link is established.
    connection_generation: AtomicU64,
    scanning: AtomicBool,
    publishing: AtomicBool,
    connected: AtomicBool,
    connecting: AtomicBool,
    shutting_down: AtomicBool,
    last_error: Mutex<Option<String>>,
    attempts: AtomicUsize,
    next_attempt: Mutex<Option<Instant>>,
    last_failure: Mutex<Option<Instant>>,
    last_alrm_wake_ms: AtomicU64,
    socket: Mutex<Option<StreamSocket>>,
    tx: Mutex<Option<tokio_mpsc::UnboundedSender<Vec<u8>>>>,
    last_rx_ms: AtomicU64,
    ping_sent: AtomicBool,
    notice_shown: AtomicBool,
    /// Diagnostics: advertisements carrying our payload, and token matches.
    adverts_seen: AtomicUsize,
    token_matches: AtomicUsize,
    token_hex: Mutex<Option<String>>,
    /// Human-readable hint for the current pairing/connection attempt.
    pairing_hint: Mutex<Option<String>>,
    /// Cached result of "is there a bonded phone?" (5 s TTL).
    bond_cache: Mutex<Option<(Instant, bool)>>,
    /// Cached Win32 classic pairing state read lock-free by `status()` / `emit_status()`.
    system_paired_cached: AtomicBool,
    win32_paired_cached: AtomicUsize,
    win32_cache_at: Mutex<Option<Instant>>,
    win32_refreshing: AtomicBool,
    raw_sample_logged: AtomicBool,
    /// Pairing-session generation + cancellation token. A stale worker/cancel
    /// must not be able to finish, clear or re-stage a newer QR round.
    pairing: Mutex<PairingControl>,
    pairing_done: AtomicBool,
    /// Set only after the phone has asked to pair (or OS pairing succeeded):
    /// allows an unpaired PC to dial RFCOMM for bootstrap.
    pairing_attach_allowed: AtomicBool,
    /// BLE address learned from the phone's matching pairing advertisement.
    pairing_ble_addr: AtomicU64,
    pairing_stage: Mutex<String>,
    /// Serializes top-level begin/cancel operations (state change + worker join).
    pairing_op: Mutex<()>,
    /// The background worker for the current/last round, joined on cancel/begin.
    pairing_worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// After the user cancelled pairing we stay quiet (no unpaired idle watcher)
    /// until the next explicit pairing round or a fresh Bluetooth start.
    pairing_idle_suppressed: AtomicBool,
}

/// Pure generation/cancellation state for one QR pairing round.
///
/// The control block is protected by `Bt::pairing`. Workers capture only the
/// `Arc<AtomicBool>` cancel token for their own generation, so cancellation
/// takes effect even while a WinRT wait is in flight and a late finish from an
/// older worker is rejected by the generation check.
struct PairingControl {
    generation: u64,
    active: bool,
    cancelled: Arc<AtomicBool>,
}

impl Default for PairingControl {
    fn default() -> Self {
        Self {
            generation: 0,
            active: false,
            cancelled: Arc::new(AtomicBool::new(true)),
        }
    }
}

impl PairingControl {
    fn begin(&mut self) -> u64 {
        self.cancelled.store(true, Ordering::SeqCst);
        self.generation = self.generation.wrapping_add(1).max(1);
        self.active = true;
        self.cancelled = Arc::new(AtomicBool::new(false));
        self.generation
    }

    fn cancel(&mut self) -> bool {
        let was_active = self.is_active();
        self.cancelled.store(true, Ordering::SeqCst);
        self.active = false;
        was_active
    }

    fn is_live(&self, generation: u64) -> bool {
        self.active
            && self.generation == generation
            && !self.cancelled.load(Ordering::SeqCst)
    }

    fn is_active(&self) -> bool {
        self.active && !self.cancelled.load(Ordering::SeqCst)
    }

    fn finish(&mut self, generation: u64) -> bool {
        if !self.is_live(generation) {
            return false;
        }
        self.cancelled.store(true, Ordering::SeqCst);
        self.active = false;
        true
    }

    #[cfg(test)]
    fn cancel_token(&self) -> Arc<AtomicBool> {
        self.cancelled.clone()
    }
}

fn lock_pairing() -> std::sync::MutexGuard<'static, PairingControl> {
    bt().pairing.lock().unwrap_or_else(|e| e.into_inner())
}

fn lock_pairing_op() -> std::sync::MutexGuard<'static, ()> {
    bt().pairing_op.lock().unwrap_or_else(|e| e.into_inner())
}

fn lock_pairing_worker() -> std::sync::MutexGuard<'static, Option<std::thread::JoinHandle<()>>> {
    bt().pairing_worker.lock().unwrap_or_else(|e| e.into_inner())
}

fn lock_pairing_stage() -> std::sync::MutexGuard<'static, String> {
    bt().pairing_stage.lock().unwrap_or_else(|e| e.into_inner())
}

static BT: OnceLock<Bt> = OnceLock::new();
static BT_LOG_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
const BT_LOG_MAX_LINES: usize = 200;

/// Guards the background "wait for the Bluetooth radio to come back" loop so
/// only one recovery thread polls at a time.
static RECOVERY: AtomicBool = AtomicBool::new(false);

struct ConnectingGuard;

impl ConnectingGuard {
    fn acquire() -> Option<Self> {
        if bt().connecting.swap(true, Ordering::SeqCst) {
            None
        } else {
            Some(Self)
        }
    }
}

impl Drop for ConnectingGuard {
    fn drop(&mut self) {
        bt().connecting.store(false, Ordering::SeqCst);
    }
}

fn format_local_ts() -> String {
    let secs = (now_epoch_ms() / 1000) as i64 + 8 * 3600;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;
    // Howard Hinnant's civil-from-days conversion.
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

fn bt_log(entry: &str) {
    let lock = BT_LOG_LOCK.get_or_init(|| Mutex::new(()));
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let path = std::env::temp_dir().join("airloom-bt.log");
    let mut lines: Vec<String> = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    lines.push(format!("[{}] {}", format_local_ts(), entry));
    if lines.len() > BT_LOG_MAX_LINES {
        let drop_count = lines.len() - BT_LOG_MAX_LINES;
        lines.drain(..drop_count);
    }
    let mut content = lines.join("\n");
    content.push('\n');
    let _ = std::fs::write(&path, content);
}

/// WinRT async APIs (`PairAsync`, device lookups, advertisement watchers)
/// need a COM apartment on the calling thread. Worker threads spawned with
/// `std::thread` start without one, so initialise MTA once per thread; on an
/// already-STA thread CoInitializeEx just returns RPC_E_CHANGED_MODE.
fn init_rt() {
    thread_local! {
        static COM_READY: std::cell::Cell<bool> = std::cell::Cell::new(false);
    }
    COM_READY.with(|ready| {
        if !ready.get() {
            use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            ready.set(true);
        }
    });
}
fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn spawn_keepalive(app: AppHandle, generation: u64) {
    std::thread::spawn(move || {
        init_rt();
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if bt().shutting_down.load(Ordering::SeqCst)
                || !bt().connected.load(Ordering::SeqCst)
                || bt().connection_generation.load(Ordering::SeqCst) != generation
            {
                break;
            }
            let last_rx = bt().last_rx_ms.load(Ordering::SeqCst);
            let idle_ms = now_epoch_ms().saturating_sub(last_rx);
            if idle_ms >= KEEPALIVE_TIMEOUT_MS {
                crate::nearby::note("warn", "蓝牙链路心跳超时（8 秒无响应），主动断开重连");
                end_connection(&app, generation);
                break;
            }
            if idle_ms >= KEEPALIVE_IDLE_MS && !bt().ping_sent.swap(true, Ordering::SeqCst) {
                if let Some(core) = app.state::<AppState>().core() {
                    let _ = core.bt_ping();
                }
            }
        }
    });
}

fn set_pairing_hint(app: &AppHandle, text: &str) {
    let mut slot = bt().pairing_hint.lock().unwrap();
    if slot.as_deref() != Some(text) {
        *slot = Some(text.to_string());
        drop(slot);
        emit_status(app);
    }
}

/// Cached `system_paired` for the advertisement hot path.
fn bonded_cached(app: &AppHandle) -> bool {
    let now = Instant::now();
    let mut guard = bt().bond_cache.lock().unwrap();
    if let Some((at, value)) = *guard {
        if now.duration_since(at) < BOND_CACHE_TTL {
            return value;
        }
    }
    let value = system_paired(app);
    *guard = Some((now, value));
    value
}

/// A device from the classic (BR/EDR) paired list, read through the Win32
/// Bluetooth API. Unlike WinRT's device enumeration, `BluetoothFindFirstDevice`
/// returns every authenticated/remembered device — including phones that the
/// AEP device collection omits — together with the real BD_ADDR.
#[derive(Clone, Debug)]
pub struct ClassicPeer {
    pub address: u64,
    pub name: String,
    pub phone_like: bool,
}

fn decode_bt_name(raw: &[u16; 248]) -> String {
    let end = raw.iter().position(|unit| *unit == 0).unwrap_or(raw.len());
    String::from_utf16_lossy(&raw[..end]).trim().to_string()
}

/// Enumerate the OS paired/remembered classic devices. No inquiry, no admin
/// rights: this only reads the local pairing table.
pub fn win32_paired_devices() -> Vec<ClassicPeer> {
    let mut out = Vec::new();
    unsafe {
        let params = BLUETOOTH_DEVICE_SEARCH_PARAMS {
            dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
            fReturnAuthenticated: true.into(),
            fReturnRemembered: true.into(),
            fReturnUnknown: false.into(),
            fReturnConnected: true.into(),
            fIssueInquiry: false.into(),
            cTimeoutMultiplier: 1,
            hRadio: HANDLE::default(),
        };
        let mut info = BLUETOOTH_DEVICE_INFO {
            dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
            ..Default::default()
        };
        let Ok(find) = BluetoothFindFirstDevice(&params, &mut info) else {
            return out;
        };
        loop {
            let address = info.Address.Anonymous.ullLong;
            let major = (info.ulClassofDevice >> 8) & 0x1f;
            out.push(ClassicPeer {
                address,
                name: decode_bt_name(&info.szName),
                phone_like: major == 2,
            });
            if BluetoothFindNextDevice(find, &mut info).is_err() {
                break;
            }
        }
        let _ = BluetoothFindDeviceClose(find);
    }
    out
}

fn format_mac(address: u64) -> String {
    let bytes = address.to_be_bytes();
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7]
    )
}

fn parse_mac(text: &str) -> Option<u64> {
    let hex: String = text
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect::<String>()
        .to_ascii_uppercase();
    if hex.len() != 12 {
        return None;
    }
    u64::from_str_radix(&hex, 16).ok()
}

/// Cached size of the Win32 paired list, read lock-free without Win32 I/O.
#[allow(dead_code)]
pub fn win32_paired_count() -> usize {
    bt().win32_paired_cached.load(Ordering::Relaxed)
}

/// The classic MAC remembered for the trusted phone, if any.
fn saved_phone_mac(app: &AppHandle) -> Option<u64> {
    let core = app.state::<AppState>().core()?;
    core.trusted_bt_mac().and_then(|mac| parse_mac(&mac))
}

fn pairing_session_active() -> bool {
    lock_pairing().is_active()
}

fn pairing_session_live(generation: u64) -> bool {
    lock_pairing().is_live(generation)
}

/// Generation-aware stage transition for the background pairing worker.
/// Returns false when the round was cancelled or replaced.
fn set_pairing_stage_for(app: &AppHandle, generation: u64, stage: &str) -> bool {
    let changed = {
        let control = lock_pairing();
        if !control.is_live(generation) {
            return false;
        }
        let mut slot = lock_pairing_stage();
        if slot.as_str() == stage {
            return true;
        }
        *slot = stage.to_string();
        true
    };
    if changed {
        emit_status(app);
    }
    true
}

/// Promote the *current* live round from waiting_scan to `stage` (the phone's
/// first pairing advertisement arrived). Never moves an already later stage
/// backwards, and never emits for a dead round.
fn promote_pairing_stage_from_waiting(app: &AppHandle, stage: &str) -> bool {
    let changed = {
        let control = lock_pairing();
        if !control.is_active() {
            return false;
        }
        let mut slot = lock_pairing_stage();
        if slot.as_str() != "waiting_scan" {
            return false;
        }
        *slot = stage.to_string();
        true
    };
    if changed {
        emit_status(app);
    }
    true
}

/// Atomically finish the live round. A stale worker cannot finish a newer
/// round and cannot clear the newer round's core pairing code (that clear
/// happens while the pairing lock still proves this generation is current).
fn complete_pairing_session(
    app: &AppHandle,
    generation: u64,
    hint: Option<&str>,
    done: bool,
    clear_core_pairing: bool,
) -> bool {
    let finished = {
        let mut control = lock_pairing();
        if !control.finish(generation) {
            return false;
        }
        if clear_core_pairing {
            if let Some(core) = app.state::<AppState>().core() {
                core.cancel_pairing();
            }
        }
        bt().pairing_done.store(done, Ordering::SeqCst);
        if !done {
            // A failed round must never leave a previous attach override live.
            bt().pairing_attach_allowed.store(false, Ordering::SeqCst);
        }
        *lock_pairing_stage() = if done { "done".to_string() } else { String::new() };
        if let Some(hint) = hint {
            *bt().pairing_hint.lock().unwrap_or_else(|e| e.into_inner()) = Some(hint.to_string());
        }
        true
    };
    if finished {
        emit_status(app);
    }
    finished
}

/// Stage-1 network trust is complete, so the QR dialog may close immediately
/// while Bluetooth pairing continues in this background session.
fn mark_pairing_ui_done_for(app: &AppHandle, generation: u64) -> bool {
    let changed = {
        let control = lock_pairing();
        if !control.is_live(generation) {
            return false;
        }
        !bt().pairing_done.swap(true, Ordering::SeqCst)
    };
    if changed {
        emit_status(app);
    }
    true
}

/// Allow the post-pairing attach override only while this generation is live.
fn allow_pairing_attach_for(generation: u64) -> bool {
    let control = lock_pairing();
    if !control.is_live(generation) {
        return false;
    }
    bt().pairing_attach_allowed.store(true, Ordering::SeqCst);
    true
}

#[derive(Clone, Copy)]
enum PairTarget {
    Classic(u64),
    Ble(u64),
}

impl PairTarget {
    fn address(self) -> u64 {
        match self {
            Self::Classic(address) | Self::Ble(address) => address,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Classic(_) => "classic",
            Self::Ble(_) => "ble",
        }
    }
}

fn push_pair_target(out: &mut Vec<PairTarget>, target: PairTarget) {
    let address = target.address();
    if let Some(existing) = out.iter_mut().find(|item| item.address() == address) {
        if matches!(target, PairTarget::Classic(_)) && !matches!(*existing, PairTarget::Classic(_)) {
            *existing = target;
        }
        return;
    }
    out.push(target);
}

/// Known-system identities for the trusted phone. This is what lets an already
/// OS-paired phone skip the 30 s BLE-address wait and Android's discoverable
/// window: Android hides its classic MAC on 10+, so the desktop must reuse the
/// trusted MAC or the Win32 paired table entry it already has.
fn app_pairing_candidates(app: &AppHandle) -> Vec<PairTarget> {
    let mut out = Vec::new();
    if let Some(address) = saved_phone_mac(app) {
        push_pair_target(&mut out, PairTarget::Classic(address));
    }
    let wanted = trusted_peer_name(app)
        .map(|name| name.trim().to_lowercase())
        .filter(|name| !name.is_empty());
    if let Some(wanted) = wanted {
        for peer in win32_paired_devices() {
            if peer.name.to_lowercase().contains(&wanted) {
                push_pair_target(&mut out, PairTarget::Classic(peer.address));
            }
        }
    }
    out
}

fn pairing_candidates(
    peer: Option<&airloom_core::NetworkPairPeer>,
    known: &[PairTarget],
) -> Vec<PairTarget> {
    let mut out = Vec::new();
    for target in known {
        push_pair_target(&mut out, *target);
    }
    if let Some(peer) = peer {
        if let Some(address) = peer.bt_mac.as_deref().and_then(parse_mac) {
            push_pair_target(&mut out, PairTarget::Classic(address));
        }
        if let Some(address) = peer.ble_id.as_deref().and_then(parse_mac) {
            push_pair_target(&mut out, PairTarget::Ble(address));
        }
    }
    let captured = bt().pairing_ble_addr.load(Ordering::SeqCst);
    if captured != 0 {
        push_pair_target(&mut out, PairTarget::Ble(captured));
    }
    out
}

/// Wait for a WinRT async operation while also honoring pairing-session
/// cancellation. Returns None on timeout or cancellation.
fn wait_async<T: windows::core::RuntimeType + 'static>(
    operation: &IAsyncOperation<T>,
    timeout: Duration,
    generation: u64,
) -> Result<Option<T>, String> {
    let deadline = Instant::now() + timeout;
    loop {
        if !pairing_session_live(generation) {
            let _ = operation.Cancel();
            return Ok(None);
        }
        match operation
            .Status()
            .map_err(|err| format!("读取系统配对状态失败：{err}"))?
        {
            AsyncStatus::Completed => {
                return operation
                    .GetResults()
                    .map(Some)
                    .map_err(|err| format!("读取系统配对结果失败：{err}"));
            }
            AsyncStatus::Canceled => return Ok(None),
            AsyncStatus::Error => {
                return Err("Windows 系统配对操作失败".to_string());
            }
            _ => {}
        }
        if Instant::now() >= deadline {
            let _ = operation.Cancel();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(60));
    }
}

fn pair_target(
    target: PairTarget,
    deadline: Instant,
    generation: u64,
) -> Result<bool, String> {
    init_rt();
    let lookup_budget = PAIRING_ATTEMPT_TIMEOUT
        .min(deadline.saturating_duration_since(Instant::now()));
    let device_info = match target {
        PairTarget::Classic(address) => {
            bt_log(&format!("PAIRING_LOOKUP classic={}", format_mac(address)));
            let operation = BluetoothDevice::FromBluetoothAddressAsync(address)
                .map_err(|err| format!("查找系统蓝牙设备失败：{err}"))?;
            match wait_async(&operation, lookup_budget, generation)? {
                Some(device) => device
                    .DeviceInformation()
                    .map_err(|err| format!("读取系统蓝牙设备失败：{err}"))?,
                None => return Ok(false),
            }
        }
        PairTarget::Ble(address) => {
            bt_log(&format!("PAIRING_LOOKUP ble={}", format_mac(address)));
            let operation = BluetoothLEDevice::FromBluetoothAddressAsync(address)
                .map_err(|err| format!("查找 BLE 设备失败：{err}"))?;
            match wait_async(&operation, lookup_budget, generation)? {
                Some(device) => device
                    .DeviceInformation()
                    .map_err(|err| format!("读取 BLE 设备信息失败：{err}"))?,
                None => return Ok(false),
            }
        }
    };
    if !pairing_session_live(generation) {
        return Ok(false);
    }
    // An already OS-paired phone must not show the Windows pairing prompt
    // again. PairAsync would report AlreadyPaired only after the prompt path,
    // and on some adapters it still flashes the system dialog.
    let already_paired = device_info
        .Pairing()
        .map_err(|err| format!("准备系统蓝牙配对失败：{err}"))?
        .IsPaired()
        .map_err(|err| format!("读取系统配对状态失败：{err}"))?;
    if already_paired {
        if !pairing_session_live(generation) {
            return Ok(false);
        }
        bt_log("PAIRING_OS_OK status=AlreadyPaired");
        return Ok(true);
    }
    let mut last = String::from("无响应");
    while Instant::now() < deadline {
        if !pairing_session_live(generation) {
            return Ok(false);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining < Duration::from_millis(200) {
            break;
        }
        let pairing = device_info
            .Pairing()
            .map_err(|err| format!("准备系统蓝牙配对失败：{err}"))?;
        // Re-check immediately before PairAsync: a cancel that landed while we
        // were querying/preparing the pairer must not pop the Windows prompt.
        if !pairing_session_live(generation) {
            return Ok(false);
        }
        let operation = pairing
            .PairAsync()
            .map_err(|err| format!("发起系统蓝牙配对失败：{err}"))?;
        let wait = PAIRING_ATTEMPT_TIMEOUT.min(remaining);
        match wait_async(&operation, wait, generation)? {
            Some(result) => {
                let status = result
                    .Status()
                    .map_err(|err| format!("读取系统配对结果状态失败：{err}"))?;
                if status == DevicePairingResultStatus::Paired
                    || status == DevicePairingResultStatus::AlreadyPaired
                {
                    bt_log(&format!("PAIRING_OS_OK status={status:?}"));
                    return Ok(true);
                }
                last = format!("{status:?}");
                bt_log(&format!("PAIRING_OS_RETRY status={last}"));
            }
            None => {
                last = "等待弹窗超时".to_string();
                bt_log("PAIRING_OS_RETRY no_response");
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(format!("系统蓝牙配对未完成（{last}）"))
}

fn pair_with_candidates(
    app: &AppHandle,
    candidates: &[PairTarget],
    deadline: Instant,
    generation: u64,
) -> bool {
    for (index, target) in candidates.iter().enumerate() {
        if !pairing_session_live(generation) {
            return false;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let slots = (candidates.len() - index) as u32;
        let budget = if slots <= 1 {
            remaining
        } else {
            remaining / slots
        };
        let target_deadline = Instant::now() + budget;
        bt_log(&format!(
            "PAIRING_TARGET {} addr={} budget_ms={}",
            target.label(),
            format_mac(target.address()),
            budget.as_millis()
        ));
        let result = pair_target(*target, target_deadline, generation);
        if !pairing_session_live(generation) {
            return false;
        }
        match result {
            Ok(true) => return true,
            Ok(false) => {}
            Err(err) => {
                bt_log(&format!("PAIRING_TARGET_ERR {err}"));
                set_pairing_hint(app, &err);
            }
        }
    }
    false
}

/// Begin a QR pairing session. The PC stays quiet (no automatic RFCOMM dial,
/// no PC BLE beacon) while the modal is open; it only watches for the phone's
/// pairing request and then drives the Windows system pairing prompt.
///
/// Returns false only when the round was cancelled/replaced before its worker
/// could start. The previous round's worker is cancelled and joined before the
/// new worker can touch discovery or scan state.
pub fn begin_pairing_session(app: &AppHandle) -> bool {
    let _op = lock_pairing_op();
    let generation = {
        let mut control = lock_pairing();
        let generation = control.begin();
        bt().pairing_done.store(false, Ordering::SeqCst);
        bt().pairing_attach_allowed.store(false, Ordering::SeqCst);
        bt().pairing_ble_addr.store(0, Ordering::SeqCst);
        *lock_pairing_stage() = "waiting_scan".to_string();
        *bt().pairing_hint.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *bt().last_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
        generation
    };
    bt().pairing_idle_suppressed.store(false, Ordering::SeqCst);
    bt().retry_generation.fetch_add(1, Ordering::SeqCst);
    *bt().next_attempt.lock().unwrap_or_else(|e| e.into_inner()) = None;
    bt_log(&format!("PAIRING_SESSION_START gen={generation}"));
    let previous = lock_pairing_worker().take();
    if previous.is_some() {
        // A previous worker is still unwinding: stop any scan it owned before
        // joining it, so it cannot restart the watcher on its way out.
        stop_watcher_with_timeout(Some(Duration::from_millis(400)));
        if let Some(worker) = previous {
            let _ = worker.join();
        }
    }
    if !pairing_session_live(generation) {
        return false;
    }
    let handle = app.clone();
    let spawned = std::thread::Builder::new()
        .name(format!("airloom-pair-{generation}"))
        .spawn(move || {
            init_rt();
            if !pairing_session_live(generation) {
                return;
            }
            ensure_idle_discovery(&handle);
            if !pairing_session_live(generation) {
                return;
            }
            run_pairing_session(handle, generation);
        });
    match spawned {
        Ok(worker) => {
            *lock_pairing_worker() = Some(worker);
        }
        Err(err) => {
            bt_log(&format!("PAIRING_SESSION_SPAWN_ERR {err}"));
            complete_pairing_session(
                app,
                generation,
                Some("无法启动配对线程，请重试"),
                true,
                true,
            );
            return false;
        }
    }
    emit_status(app);
    true
}

/// Cancel an unfinished QR pairing session because the modal was closed.
/// Waits for the worker's WinRT wait (60 ms polling) to observe cancellation and
/// cancels the in-flight system operation; never leaves a scan running after
/// the user closed the dialog. Returns true only if a live session was cancelled.
pub fn cancel_pairing_session(app: &AppHandle) -> bool {
    end_pairing_session(app, true)
}

/// Stops the current pairing worker before issuing a refreshed code. Unlike a
/// modal cancel this deliberately keeps the core's failed-attempt budget, so
/// automatic QR refresh cannot be used to reset brute-force throttling.
pub fn suspend_pairing_session(app: &AppHandle) -> bool {
    end_pairing_session(app, false)
}

fn end_pairing_session(app: &AppHandle, clear_core_pairing: bool) -> bool {
    let _op = lock_pairing_op();
    let had = {
        let mut control = lock_pairing();
        let had = control.cancel();
        bt().pairing_done.store(false, Ordering::SeqCst);
        bt().pairing_ble_addr.store(0, Ordering::SeqCst);
        // The session is over; never leave the post-pairing attach override set.
        // A bootstrap attempt that already started keeps its own connection.
        bt().pairing_attach_allowed.store(false, Ordering::SeqCst);
        *lock_pairing_stage() = String::new();
        had
    };
    let worker = lock_pairing_worker().take();
    if let Some(worker) = worker {
        let _ = worker.join();
    }
    if had {
        // Keep the unpaired PC quiet after an explicit cancel: the idle path
        // must not immediately restart the watcher we are about to stop.
        bt().pairing_idle_suppressed.store(true, Ordering::SeqCst);
        stop_watcher_with_timeout(Some(Duration::from_millis(400)));
    }
    if clear_core_pairing {
        if let Some(core) = app.state::<AppState>().core() {
            core.cancel_pairing();
        }
    }
    bt_log(if had {
        "PAIRING_SESSION_CANCEL"
    } else {
        "PAIRING_SESSION_CANCEL_NOOP"
    });
    emit_status(app);
    had
}

fn run_pairing_session(app: AppHandle, generation: u64) {
    let scan_deadline = Instant::now() + PAIRING_SCAN_TTL;
    let mut ble_seen_at: Option<Instant> = None;
    let mut peer: Option<airloom_core::NetworkPairPeer> = None;

    while pairing_session_live(generation) {
        if let Some(core) = app.state::<AppState>().core() {
            if let Some(info) = core.network_pair_peer() {
                peer = Some(info);
                break;
            }
        }
        if bt().pairing_ble_addr.load(Ordering::SeqCst) != 0 {
            if ble_seen_at.is_none() {
                ble_seen_at = Some(Instant::now());
                if !set_pairing_stage_for(&app, generation, "exchanging") {
                    return;
                }
            }
            if ble_seen_at.is_some_and(|seen| seen.elapsed() >= PAIRING_MANUAL_GRACE) {
                break;
            }
        }
        if Instant::now() >= scan_deadline {
            if complete_pairing_session(
                &app,
                generation,
                Some("配对二维码已过期，请刷新后重试"),
                true,
                false,
            ) {
                ensure_idle_discovery(&app);
            }
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if !pairing_session_live(generation) {
        return;
    }

    if peer.is_some() {
        if !set_pairing_stage_for(&app, generation, "exchanging") {
            return;
        }
        // App-level trust now exists. Close the QR dialog now instead of
        // serializing the Windows Bluetooth prompt/connection behind it; this
        // worker keeps the session live and completes the Bluetooth leg.
        if !mark_pairing_ui_done_for(&app, generation) {
            return;
        }
    }
    // If the phone did not report a usable Bluetooth address, the matching
    // pairing advertisement carries its BLE address. Give the user time to
    // accept Android's Bluetooth permission prompt and start the pairing marker.
    let address_deadline = Instant::now() + Duration::from_secs(30);
    let known = app_pairing_candidates(&app);
    let mut candidates = pairing_candidates(peer.as_ref(), &known);
    while candidates.is_empty()
        && pairing_session_live(generation)
        && Instant::now() < address_deadline
    {
        std::thread::sleep(Duration::from_millis(100));
        if peer.is_none() {
            if let Some(core) = app.state::<AppState>().core() {
                if let Some(info) = core.network_pair_peer() {
                    peer = Some(info);
                }
            }
        }
        candidates = pairing_candidates(peer.as_ref(), &known);
    }
    if !pairing_session_live(generation) {
        return;
    }

    let mut os_paired = false;
    if !candidates.is_empty() {
        if !set_pairing_stage_for(&app, generation, "bluetooth") {
            return;
        }
        let deadline = Instant::now() + PAIRING_TOTAL_TIMEOUT;
        os_paired = pair_with_candidates(&app, &candidates, deadline, generation);
    }
    if !pairing_session_live(generation) {
        return;
    }

    let app_paired = is_paired(&app);
    if os_paired && !allow_pairing_attach_for(generation) {
        return;
    }
    bt_log(&format!(
        "PAIRING_RESULT app_paired={app_paired} os_paired={os_paired} have_peer={} candidates={}",
        peer.is_some(),
        candidates.len()
    ));
    if app_paired || os_paired {
        let hint = if app_paired && !os_paired {
            Some("应用已配对，蓝牙未完成系统配对")
        } else {
            None
        };
        // The QR path already wrote app trust in stage 1; a background
        // success must release the one-time code that used to be cleared by
        // closing the QR dialog. The manual-code path still needs its code
        // for the RFCOMM bootstrap, so it is cleared later by `closeQr`.
        // `complete_pairing_session` clears the core code only while the
        // generation is still current, so a cancelled/old worker cannot clear
        // the next round's freshly issued code.
        if !complete_pairing_session(&app, generation, hint, true, peer.is_some()) {
            return;
        }
        if os_paired {
            // The RFCOMM attach path manages its own discovery state; let it
            // dial first so a publisher cannot race the classic connection.
            std::thread::spawn(move || attempt(&app));
        } else {
            ensure_idle_discovery(&app);
        }
    } else {
        if !complete_pairing_session(
            &app,
            generation,
            Some("蓝牙配对未完成，请在手机上重新发起配对"),
            true,
            peer.is_some(),
        ) {
            return;
        }
        ensure_idle_discovery(&app);
    }
}

fn service_uuids(result: &windows::Devices::Bluetooth::Rfcomm::RfcommDeviceServicesResult) -> String {
    let Ok(list) = result.Services() else {
        return "list error".to_string();
    };
    let mut uuids = Vec::new();
    for index in 0..list.Size().unwrap_or(0) {
        let Ok(service) = list.GetAt(index) else {
            continue;
        };
        let Ok(service_id) = service.ServiceId() else {
            continue;
        };
        let Ok(uuid) = service_id.Uuid() else {
            continue;
        };
        uuids.push(format!(
            "{uuid:?}{}",
            if uuid == SERVICE_UUID { " <== AirLoom" } else { "" }
        ));
    }
    uuids.join(", ")
}

/// `--bt-probe`: dump what this PC can see over Bluetooth — the Win32 paired
/// list with real classic addresses, each device's RFCOMM services, and 8 s of
/// BLE advertisements carrying our strict `ALRM` payload. Plain text, written
/// to a file by `main.rs`.
pub fn probe() -> String {
    init_rt();
    let mut out = String::from("AirLoom bluetooth probe\n");
    let peers = win32_paired_devices();
    out.push_str(&format!("win32 paired devices: {}\n", peers.len()));
    for peer in &peers {
        out.push_str(&format!(
            "- {} | {} | class_major={} phone_like={}\n",
            peer.name,
            format_mac(peer.address),
            if peer.phone_like { "phone" } else { "other" },
            peer.phone_like
        ));
        for line in service_uuids_at(peer.address) {
            out.push_str(&format!("  {line}\n"));
        }
    }
    let mut identity: Option<(String, String)> = None;
    if let Some(path) = std::env::var_os("APPDATA") {
        let state = std::path::Path::new(&path)
            .join("AirLoom")
            .join("core")
            .join("state");
        let trust = state.join("trusted_peers.json");
        if let Ok(text) = std::fs::read_to_string(&trust) {
            out.push_str(&format!("trusted_peers.json: {text}\n"));
            let peer_id = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|value| {
                    value
                        .get("peers")
                        .and_then(|peers| peers.as_object())
                        .and_then(|map| map.keys().next().cloned())
                });
            if let (Some(peer_id), Ok(secret)) =
                (peer_id, std::fs::read_to_string(state.join("node_secret.key")))
            {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                if let Some(token) = airloom_core::node::nearby_token_for(&secret, &peer_id, now) {
                    out.push_str(&format!("expected nearby token (pc): {token}\n"));
                }
                identity = Some((secret, peer_id));
            }
        }
    }
    if let Some(peer) = peers.iter().find(|p| p.phone_like) {
        out.push_str(&dial_probe(peer.address));
    }

    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    match BluetoothLEAdvertisementWatcher::new() {
        Ok(watcher) => {
            let _ = watcher.SetScanningMode(BluetoothLEScanningMode::Active);
            let handler = TypedEventHandler::<
                BluetoothLEAdvertisementWatcher,
                BluetoothLEAdvertisementReceivedEventArgs,
            >::new(move |_sender, args| {
                if let Some(args) = args.as_ref() {
                    if let (Ok(adv), Ok(rssi)) =
                        (args.Advertisement(), args.RawSignalStrengthInDBm())
                    {
                        if let Some((kind, token)) = advertisement_payload(&adv) {
                            if let Ok(mut slot) = sink.lock() {
                                slot.push(format!(
                                    "kind={kind:#04x} token={} rssi={rssi}",
                                    hex::encode(token)
                                ));
                            }
                        }
                    }
                }
                Ok(())
            });
            if watcher.Received(&handler).is_ok() {
                let _ = watcher.Start();
                std::thread::sleep(Duration::from_secs(8));
                let _ = watcher.Stop();
                out.push_str("ble scan: done (8 s)\n");
            } else {
                out.push_str("ble scan: subscribe failed\n");
            }
        }
        Err(err) => out.push_str(&format!("ble watcher error: {err}\n")),
    }
    if let Ok(slot) = seen.lock() {
        out.push_str(&format!("ble ALRM adverts: {}\n", slot.len()));
        for line in slot.iter().take(40) {
            out.push_str(line);
            out.push('\n');
        }
        if let Some((secret, peer_id)) = &identity {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let scanned: Vec<String> = slot
                .iter()
                .filter_map(|line| line.split("token=").nth(1))
                .filter_map(|rest| rest.split_whitespace().next())
                .map(str::to_string)
                .collect();
            for k in -8i64..=8 {
                let secs = (now as i64 + k * 900).max(0) as u64;
                if let Some(token) = airloom_core::node::nearby_token_for(secret, peer_id, secs)
                {
                    if scanned.iter().any(|s| s == &token) {
                        out.push_str(&format!(
                            "phone token matches PC window offset {k:+} (window {})\n",
                            secs / 900 * 900
                        ));
                    }
                }
            }
        }
    }
    out
}

/// Probe-only: dial the phone's AirLoom RFCOMM service with the same protection
/// level the app uses, and report the Windows result (connect only, no data).
fn dial_probe(address: u64) -> String {
    let mut out = String::new();
    match find_service_on_address(address) {
        Ok(Some((service, _))) => match (service.ConnectionHostName(), service.ConnectionServiceName()) {
            (Ok(host), Ok(name)) => match StreamSocket::new() {
                Ok(socket) => {
                    let result = socket
                        .ConnectWithProtectionLevelAsync(
                            &host,
                            &name,
                            SocketProtectionLevel::BluetoothEncryptionWithAuthentication,
                        )
                        .and_then(|op| op.join());
                    match result {
                        Ok(()) => out.push_str(&format!(
                            "dial {}: connected OK (BluetoothEncryptionWithAuthentication)\n",
                            format_mac(address)
                        )),
                        Err(err) => out.push_str(&format!(
                            "dial {}: connect error (0x{:08X}): {err}\n",
                            format_mac(address),
                            err.code().0 as u32
                        )),
                    }
                }
                Err(err) => out.push_str(&format!("dial: socket error: {err}\n")),
            },
            _ => out.push_str("dial: service missing host/name\n"),
        },
        Ok(None) => out.push_str("dial: AirLoom service not found on this device\n"),
        Err(err) => out.push_str(&format!("dial: service query failed: {err}\n")),
    }
    out
}

/// Query the RFCOMM services of a classic address, bounded by a watchdog so an
/// unreachable device cannot hang the caller.
fn query_services_at(
    address: u64,
    cache: BluetoothCacheMode,
) -> Result<windows::Devices::Bluetooth::Rfcomm::RfcommDeviceServicesResult, String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        init_rt();
        let value = (|| -> Result<_, String> {
            let device = BluetoothDevice::FromBluetoothAddressAsync(address)
                .map_err(|e| e.to_string())?
                .join()
                .map_err(|e| e.to_string())?;
            device
                .GetRfcommServicesWithCacheModeAsync(cache)
                .map_err(|e| e.to_string())?
                .join()
                .map_err(|e| e.to_string())
        })();
        let _ = tx.send(value);
    });
    let timeout_secs = if cache == BluetoothCacheMode::Uncached { 10 } else { 4 };
    rx.recv_timeout(Duration::from_secs(timeout_secs))
        .map_err(|_| format!("SDP 查询超过 {timeout_secs} 秒"))?
}

fn service_uuids_at(address: u64) -> Vec<String> {
    let mut lines = Vec::new();
    for (label, cache) in [
        ("cached", BluetoothCacheMode::Cached),
        ("uncached", BluetoothCacheMode::Uncached),
    ] {
        match query_services_at(address, cache) {
            Ok(result) => lines.push(format!("{label} services: {}", service_uuids(&result))),
            Err(err) => lines.push(format!("{label} services error: {err}")),
        }
    }
    lines
}

fn bt() -> &'static Bt {
    BT.get_or_init(|| Bt {
        app: Mutex::new(None),
        watcher: Mutex::new(None),
        publisher: Mutex::new(None),
        generation: AtomicU64::new(0),
        pub_generation: AtomicU64::new(0),
        retry_generation: AtomicU64::new(0),
        connection_generation: AtomicU64::new(0),
        scanning: AtomicBool::new(false),
        publishing: AtomicBool::new(false),
        connected: AtomicBool::new(false),
        connecting: AtomicBool::new(false),
        shutting_down: AtomicBool::new(false),
        last_error: Mutex::new(None),
        attempts: AtomicUsize::new(0),
        next_attempt: Mutex::new(None),
        last_failure: Mutex::new(None),
        last_alrm_wake_ms: AtomicU64::new(0),
        socket: Mutex::new(None),
        tx: Mutex::new(None),
        last_rx_ms: AtomicU64::new(0),
        ping_sent: AtomicBool::new(false),
        notice_shown: AtomicBool::new(false),
        adverts_seen: AtomicUsize::new(0),
        token_matches: AtomicUsize::new(0),
        token_hex: Mutex::new(None),
        pairing_hint: Mutex::new(None),
        bond_cache: Mutex::new(None),
        system_paired_cached: AtomicBool::new(false),
        win32_paired_cached: AtomicUsize::new(0),
        win32_cache_at: Mutex::new(None),
        win32_refreshing: AtomicBool::new(false),
        raw_sample_logged: AtomicBool::new(false),
        pairing: Mutex::new(PairingControl::default()),
        pairing_done: AtomicBool::new(false),
        pairing_attach_allowed: AtomicBool::new(false),
        pairing_ble_addr: AtomicU64::new(0),
        pairing_stage: Mutex::new(String::new()),
        pairing_op: Mutex::new(()),
        pairing_worker: Mutex::new(None),
        pairing_idle_suppressed: AtomicBool::new(false),
    })
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BluetoothStatus {
    pub enabled: bool,
    pub scanning: bool,
    pub connected: bool,
    pub connecting: bool,
    /// iroh trust: the phone is a paired device for this node.
    pub paired: bool,
    /// System Bluetooth pairing: a bonded phone is visible to the OS.
    pub system_paired: bool,
    /// The most recent rotating token we verified, for cross-checking logs.
    pub token_prefix: String,
    pub adverts_seen: u32,
    pub token_matches: u32,
    pub last_error: Option<String>,
    /// What the PC-side Windows system pairing is currently doing.
    pub pairing_hint: Option<String>,
    /// Number of classic devices in the Win32 paired/remembered list.
    pub win32_paired: u32,
    /// QR pairing session is open and the PC is staying quiet until the phone
    /// initiates. `pairing_stage` is one of waiting_scan/exchanging/bluetooth/done.
    pub pairing_active: bool,
    /// Terminal state of the last QR pairing session; the modal closes on true.
    pub pairing_done: bool,
    pub pairing_stage: String,
}

fn set_error(message: impl Into<String>) {
    *bt().last_error.lock().unwrap() = Some(message.into());
}

fn clear_error() {
    *bt().last_error.lock().unwrap() = None;
}

fn emit_status(app: &AppHandle) {
    let _ = app.emit("bluetooth-state", status(app));
}

/// A fresh QR/code was shown on the PC: drop stale pairing progress/error so
/// the pairing dialog's status line starts clean.
pub fn reset_pairing_status() {
    *bt().pairing_hint.lock().unwrap() = None;
    *bt().last_error.lock().unwrap() = None;
}

pub fn is_connected() -> bool {
    bt().connected.load(Ordering::SeqCst)
}

/// This machine's classic-bluetooth MAC (`AA:BB:CC:DD:EE:FF`), when an
/// adapter exists. It rides inside the pairing QR so the scanning phone can
/// `createBond()` straight at this machine, without discoverable mode.
pub fn local_adapter_address() -> Option<String> {
    // Tauri commands invoke this on arbitrary worker threads; make sure the
    // WinRT apartment is initialized before touching BluetoothAdapter.
    init_rt();
    let adapter = BluetoothAdapter::GetDefaultAsync()
        .ok()
        .and_then(|operation| operation.join().ok())?;
    let raw = adapter.BluetoothAddress().ok()?;
    if raw == 0 {
        return None;
    }
    let hex = format!("{raw:012X}");
    let parts: Vec<&str> = hex
        .as_bytes()
        .chunks(2)
        .map(|pair| std::str::from_utf8(pair).unwrap_or("00"))
        .collect();
    Some(parts.join(":"))
}

/// Start the watcher once at app/core startup without blocking the UI thread,
/// and schedule one direct cold-start dial to the saved phone MAC (~1 s later)
/// so reconnect does not depend solely on BLE advertisement reception.
pub fn start(app: AppHandle) {
    *bt().app.lock().unwrap() = Some(app.clone());
    bt().shutting_down.store(false, Ordering::SeqCst);
    bt().pairing_idle_suppressed.store(false, Ordering::SeqCst);
    bt_log("START");
    maybe_refresh_win32_cache_async(&app);
    let handle = app.clone();
    std::thread::spawn(move || {
        init_rt();
        ensure_idle_discovery(&handle);
        if bt().shutting_down.load(Ordering::SeqCst)
            || bt().connected.load(Ordering::SeqCst)
            || bt().connecting.load(Ordering::SeqCst)
            || pairing_session_active()
            || !is_paired(&handle)
        {
            return;
        }
        let has_mac = saved_phone_mac(&handle).is_some() || refresh_win32_cache_sync(&handle);
        if has_mac && adapter_available() {
            bt().attempts.store(0, Ordering::SeqCst);
            bt().retry_generation.fetch_add(1, Ordering::SeqCst);
            *bt().next_attempt.lock().unwrap() = None;
            *bt().last_failure.lock().unwrap() = None;
            bt_log("COLD_START_DIAL");
            attempt(&handle);
        }
    });
}

/// Called when `iroh` comes back online: the phone app is demonstrably running
/// again, so clear any exhausted BT cooldown/retry count and trigger one dial.
pub fn on_iroh_peer_online(app: &AppHandle) {
    if bt().shutting_down.load(Ordering::SeqCst)
        || is_connected()
        || pairing_session_active()
        || !is_paired(app)
    {
        return;
    }
    let handle = app.clone();
    std::thread::spawn(move || {
        init_rt();
        if bt().shutting_down.load(Ordering::SeqCst)
            || is_connected()
            || pairing_session_active()
            || !is_paired(&handle)
        {
            return;
        }
        if saved_phone_mac(&handle).is_none() && !refresh_win32_cache_sync(&handle) {
            return;
        }
        if !adapter_available() {
            return;
        }
        bt().attempts.store(0, Ordering::SeqCst);
        bt().retry_generation.fetch_add(1, Ordering::SeqCst);
        *bt().next_attempt.lock().unwrap() = None;
        *bt().last_failure.lock().unwrap() = None;
        clear_error();
        if bt().connecting.load(Ordering::SeqCst) {
            bt_log("IROH_ONLINE_RESET_COOLDOWN_WHILE_CONNECTING");
            return;
        }
        bt_log("IROH_ONLINE_WAKE_DIAL");
        attempt(&handle);
    });
}

/// Phone sent a `BtWake` signal over iroh (either from its PendingIntent BLE
/// hardware scan or after cold start / serverSocket ready): reset BT cooldowns
/// and dial the saved phone MAC immediately.
pub fn on_bt_wake(app: &AppHandle) {
    if bt().shutting_down.load(Ordering::SeqCst)
        || is_connected()
        || pairing_session_active()
        || !is_paired(app)
    {
        return;
    }
    let handle = app.clone();
    std::thread::spawn(move || {
        init_rt();
        if bt().shutting_down.load(Ordering::SeqCst)
            || is_connected()
            || pairing_session_active()
            || !is_paired(&handle)
        {
            return;
        }
        if saved_phone_mac(&handle).is_none() && !refresh_win32_cache_sync(&handle) {
            return;
        }
        if !adapter_available() {
            return;
        }
        bt().attempts.store(0, Ordering::SeqCst);
        bt().retry_generation.fetch_add(1, Ordering::SeqCst);
        *bt().next_attempt.lock().unwrap() = None;
        *bt().last_failure.lock().unwrap() = None;
        clear_error();
        if bt().connecting.load(Ordering::SeqCst) {
            bt_log("BT_WAKE_RESET_WHILE_CONNECTING");
            return;
        }
        bt_log("BT_WAKE_DIAL");
        attempt(&handle);
    });
}

/// Stop scanning/advertising and tear down the RFCOMM link (app shutdown).
pub fn shutdown(app: &AppHandle) {
    let already_shutting_down = bt().shutting_down.swap(true, Ordering::SeqCst);
    // Cancel any in-flight pairing round so its worker stops waiting/cancels
    // the WinRT operation instead of holding shutdown behind a stale prompt.
    {
        let mut control = lock_pairing();
        control.cancel();
    }
    bt().pairing_attach_allowed.store(false, Ordering::SeqCst);
    bt().pairing_ble_addr.store(0, Ordering::SeqCst);
    let pending_worker = lock_pairing_worker().take();
    drop(pending_worker);
    bt().retry_generation.fetch_add(1, Ordering::SeqCst);
    *bt().next_attempt.lock().unwrap() = None;
    stop_watcher();
    stop_publisher();
    if let Some(socket) = bt().socket.lock().unwrap().take() {
        let _ = socket.Close();
    }
    *bt().tx.lock().unwrap() = None;
    bt().connected.store(false, Ordering::SeqCst);
    if !already_shutting_down {
        bt_log("SHUTDOWN");
    }
    if let Some(core) = app.state::<AppState>().core() {
        core.bt_detach();
    }
}

pub fn status(app: &AppHandle) -> BluetoothStatus {
    maybe_refresh_win32_cache_async(app);
    let paired = app
        .state::<AppState>()
        .core()
        .map(|core| !core.trusted_peers().is_empty())
        .unwrap_or(false);
    let token_prefix = bt()
        .token_hex
        .lock()
        .unwrap()
        .as_deref()
        .map(|hex| hex.chars().take(8).collect::<String>())
        .unwrap_or_default();
    BluetoothStatus {
        enabled: !bt().shutting_down.load(Ordering::SeqCst),
        scanning: bt().scanning.load(Ordering::SeqCst),
        connected: bt().connected.load(Ordering::SeqCst),
        connecting: bt().connecting.load(Ordering::SeqCst),
        paired,
        system_paired: bt().system_paired_cached.load(Ordering::Relaxed),
        token_prefix,
        adverts_seen: bt().adverts_seen.load(Ordering::SeqCst) as u32,
        token_matches: bt().token_matches.load(Ordering::SeqCst) as u32,
        last_error: bt().last_error.lock().unwrap().clone(),
        pairing_hint: bt().pairing_hint.lock().unwrap().clone(),
        win32_paired: bt().win32_paired_cached.load(Ordering::Relaxed) as u32,
        pairing_active: pairing_session_active(),
        pairing_done: bt().pairing_done.load(Ordering::SeqCst),
        pairing_stage: bt().pairing_stage.lock().unwrap().clone(),
    }
}

/// Name of the paired phone as known to iroh, used to recognise the OS entry.
fn trusted_peer_name(app: &AppHandle) -> Option<String> {
    let core = app.state::<AppState>().core()?;
    core.trusted_peers()
        .into_iter()
        .map(|peer| peer.device_name)
        .find(|name| !name.trim().is_empty())
}

fn is_phone_like_peer(peer: &ClassicPeer) -> bool {
    peer.phone_like
}

/// Refresh Win32 classic paired list on a worker thread and update atomic caches.
fn refresh_win32_cache_sync(app: &AppHandle) -> bool {
    let peer_name = trusted_peer_name(app).map(|name| name.to_lowercase());
    let peers = win32_paired_devices();
    let count = peers.len();
    let paired = peers.iter().any(|peer| {
        is_phone_like_peer(peer)
            || peer_name
                .as_deref()
                .map(|wanted| {
                    !wanted.trim().is_empty()
                        && peer
                            .name
                            .to_lowercase()
                            .contains(wanted.trim())
                })
                .unwrap_or(false)
    });
    bt().win32_paired_cached.store(count, Ordering::SeqCst);
    bt().system_paired_cached.store(paired, Ordering::SeqCst);
    *bt().win32_cache_at.lock().unwrap() = Some(Instant::now());
    paired
}

fn maybe_refresh_win32_cache_async(app: &AppHandle) {
    let fresh = bt()
        .win32_cache_at
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|at| at.elapsed() < BOND_CACHE_TTL);
    if fresh || bt().win32_refreshing.swap(true, Ordering::SeqCst) {
        return;
    }
    let handle = app.clone();
    std::thread::spawn(move || {
        refresh_win32_cache_sync(&handle);
        bt().win32_refreshing.store(false, Ordering::SeqCst);
    });
}

/// True when the OS shows a bonded phone in the classic paired list. Only call
/// on background worker threads (`status()` uses the atomic cache instead).
pub fn system_paired(app: &AppHandle) -> bool {
    refresh_win32_cache_sync(app)
}

/// Queue one core frame for the active RFCOMM socket. Never blocks.
pub fn send_bytes(data: Vec<u8>) -> bool {
    let tx = bt().tx.lock().unwrap().clone();
    match tx {
        Some(tx) => tx.send(data).is_ok(),
        None => false,
    }
}

/// One-time hint after pairing: near-field sync needs a system pairing.
pub fn maybe_notice(app: &AppHandle) {
    if bt().notice_shown.swap(true, Ordering::SeqCst) {
        return;
    }
    if is_connected() {
        return;
    }
    let paired = app
        .state::<AppState>()
        .core()
        .map(|core| !core.trusted_peers().is_empty())
        .unwrap_or(false);
    if !paired {
        bt().notice_shown.store(false, Ordering::SeqCst);
        return;
    }
    crate::state::toast(
        app,
        "info",
        "靠近手机可 0 流量同步：请在系统蓝牙中完成一次配对",
    );
}

/// Card-click connect: dial the bonded phone over RFCOMM right away.
/// Pairing is driven from the phone only; while no app trust exists, point the
/// user to the QR dialog instead of trying to dial by itself.
pub fn connect_now(app: &AppHandle) {
    bt().shutting_down.store(false, Ordering::SeqCst);
    bt().attempts.store(0, Ordering::SeqCst);
    bt().retry_generation.fetch_add(1, Ordering::SeqCst);
    *bt().next_attempt.lock().unwrap() = None;
    *bt().last_failure.lock().unwrap() = None;
    clear_error();
    if pairing_session_active() && !bt().pairing_attach_allowed.load(Ordering::SeqCst) {
        set_pairing_hint(app, "正在配对，请稍候…");
        emit_status(app);
        return;
    }
    if !is_paired(app) && !bt().pairing_attach_allowed.load(Ordering::SeqCst) {
        set_pairing_hint(app, "请先在手机上扫描电脑的配对二维码");
        emit_status(app);
        return;
    }
    set_pairing_hint(app, "正在通过蓝牙连接手机…");
    let handle = app.clone();
    std::thread::spawn(move || {
        init_rt();
        bt_log("MANUAL_OR_CAPSULE_CONNECT");
        if saved_phone_mac(&handle).is_none() && !refresh_win32_cache_sync(&handle) {
            *bt().last_error.lock().unwrap() = Some(
                "手机尚未完成蓝牙配对：请先在手机上扫描电脑的配对二维码并确认配对".to_string(),
            );
            bt_log("DIAL_SKIP not_system_paired");
            emit_status(&handle);
            return;
        }
        attempt(&handle);
    });
}

/// Blocking variant used by the top-left capsule manual reconnect flow on a
/// `spawn_blocking` worker: immediately clears cooldowns/retries and dials the
/// saved phone MAC directly without waiting for BLE advertisements.
pub fn connect_now_blocking(app: &AppHandle) -> bool {
    init_rt();
    bt().shutting_down.store(false, Ordering::SeqCst);
    if is_connected() {
        return true;
    }
    if pairing_session_active() && !bt().pairing_attach_allowed.load(Ordering::SeqCst) {
        set_pairing_hint(app, "正在配对，请稍候…");
        emit_status(app);
        return false;
    }
    if !is_paired(app) && !bt().pairing_attach_allowed.load(Ordering::SeqCst) {
        set_pairing_hint(app, "请先在手机上扫描电脑的配对二维码");
        emit_status(app);
        return false;
    }
    bt().attempts.store(0, Ordering::SeqCst);
    bt().retry_generation.fetch_add(1, Ordering::SeqCst);
    *bt().next_attempt.lock().unwrap() = None;
    *bt().last_failure.lock().unwrap() = None;
    clear_error();
    set_pairing_hint(app, "正在通过蓝牙连接手机…");
    bt_log("CAPSULE_CONNECT_NOW");
    if bt().connecting.load(Ordering::SeqCst) {
        let deadline = Instant::now() + Duration::from_secs(7);
        while bt().connecting.load(Ordering::SeqCst) && Instant::now() < deadline {
            if is_connected() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(80));
        }
        return is_connected();
    }
    if saved_phone_mac(app).is_none() && !refresh_win32_cache_sync(app) {
        *bt().last_error.lock().unwrap() = Some(
            "手机尚未完成蓝牙配对：请先在手机上扫描电脑的配对二维码并确认配对".to_string(),
        );
        bt_log("DIAL_SKIP not_system_paired");
        emit_status(app);
        return false;
    }
    attempt(app);
    is_connected()
}

/// Triggered when the desktop window regains focus: if paired and Bluetooth is
/// offline, refresh scanning and try one dial right away.
pub fn on_window_focused(app: &AppHandle) {
    if bt().shutting_down.load(Ordering::SeqCst) || is_connected() || pairing_session_active() {
        return;
    }
    let has_trusted = app
        .state::<AppState>()
        .core()
        .map(|core| !core.trusted_peers().is_empty())
        .unwrap_or(false);
    if !has_trusted {
        return;
    }
    let handle = app.clone();
    std::thread::spawn(move || {
        init_rt();
        if bt().shutting_down.load(Ordering::SeqCst)
            || is_connected()
            || pairing_session_active()
        {
            return;
        }
        if bt().connecting.load(Ordering::SeqCst) {
            ensure_idle_discovery(&handle);
            return;
        }
        bt().attempts.store(0, Ordering::SeqCst);
        bt().retry_generation.fetch_add(1, Ordering::SeqCst);
        *bt().next_attempt.lock().unwrap() = None;
        *bt().last_failure.lock().unwrap() = None;
        if adapter_available() {
            bt_log("WINDOW_FOCUS_DIAL");
            attempt(&handle);
        } else {
            ensure_idle_discovery(&handle);
        }
    });
}

/// Manual "connect over Bluetooth" button: skip the BLE wake-up and dial the
/// paired phone right away, using its real classic address from Win32.
pub fn manual_connect(app: &AppHandle) {
    bt().shutting_down.store(false, Ordering::SeqCst);
    bt().retry_generation.fetch_add(1, Ordering::SeqCst);
    *bt().next_attempt.lock().unwrap() = None;
    *bt().last_failure.lock().unwrap() = None;
    bt().attempts.store(0, Ordering::SeqCst);
    clear_error();
    if pairing_session_active() {
        set_pairing_hint(app, "正在配对，请稍候…");
        emit_status(app);
        return;
    }
    if !is_paired(app) && !bt().pairing_attach_allowed.load(Ordering::SeqCst) {
        set_pairing_hint(app, "请先在手机上扫描电脑的配对二维码");
        emit_status(app);
        return;
    }
    set_pairing_hint(app, "手动直连：正在查找已配对手机并拨号…");
    let handle = app.clone();
    std::thread::spawn(move || {
        init_rt();
        bt_log("MANUAL_CONNECT");
        attempt(&handle);
    });
}

/// The user forgot the paired phone. Invalidate scheduled reconnect/dial work
/// and the live RFCOMM socket as well as the core link, otherwise a pending
/// retry can probe or reconnect using the just-removed peer data until restart.
pub fn on_peer_forgotten(app: &AppHandle) {
    bt().retry_generation.fetch_add(1, Ordering::SeqCst);
    *bt().next_attempt.lock().unwrap_or_else(|e| e.into_inner()) = None;
    bt().attempts.store(0, Ordering::SeqCst);
    bt().pairing_attach_allowed.store(false, Ordering::SeqCst);
    bt().connection_generation.fetch_add(1, Ordering::SeqCst);
    if let Some(socket) = bt().socket.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = socket.Close();
    }
    *bt().tx.lock().unwrap_or_else(|e| e.into_inner()) = None;
    bt().connected.store(false, Ordering::SeqCst);
    bt().connecting.store(false, Ordering::SeqCst);
    if let Some(core) = app.state::<AppState>().core() {
        core.bt_detach();
    }
    ensure_idle_discovery(app);
    emit_status(app);
}

/// Core told us the link state changed.
pub fn on_core_state(app: &AppHandle, connected: bool) {
    let was_connected = bt().connected.swap(connected, Ordering::SeqCst);
    // 核心因心跳超时/写入失败主动 detach（而非本模块 end_connection 发起）时，
    // 这里同步收尾本地 socket、写队列与重连调度，避免桌面停在假断开状态。
    if !connected && was_connected {
        let generation = bt().connection_generation.fetch_add(1, Ordering::SeqCst);
        if let Some(socket) = bt().socket.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = socket.Close();
        }
        *bt().tx.lock().unwrap_or_else(|e| e.into_inner()) = None;
        bt_log(&format!("CORE_DETACH gen={generation}"));
        crate::nearby::note("warn", "核心判定蓝牙链路失效，已断开并准备重连");
        if !bt().shutting_down.load(Ordering::SeqCst) {
            schedule_retry(app);
            ensure_idle_discovery(app);
        }
    }
    let handle = app.clone();
    std::thread::spawn(move || {
        if connected && !pairing_session_active() {
            stop_watcher();
            stop_publisher();
        }
        emit_status(&handle);
    });
}

fn is_paired(app: &AppHandle) -> bool {
    app.state::<AppState>()
        .core()
        .map(|core| !core.trusted_peers().is_empty())
        .unwrap_or(false)
}

/// Paired desktop stays in BLE beacon publisher mode when BT is idle;
/// unpaired desktop keeps BLE watcher active for QR pairing markers.
fn ensure_idle_discovery(app: &AppHandle) {
    if bt().shutting_down.load(Ordering::SeqCst) || is_connected() {
        return;
    }
    if pairing_session_active() {
        // The PC stays silent while the QR dialog is open: no beacon, no
        // RFCOMM dial. It only watches for the phone's pairing marker so the
        // Windows pairing prompt can target the right BLE address.
        stop_publisher();
        start_watcher(app);
        return;
    }
    if is_paired(app) {
        stop_watcher();
        start_publisher(app);
    } else if bt().pairing_idle_suppressed.load(Ordering::SeqCst) {
        // The user cancelled the pairing dialog: do not immediately restart
        // the unpaired watcher (and recovery) behind the closed modal.
        stop_watcher();
        stop_publisher();
    } else {
        stop_publisher();
        start_watcher(app);
    }
}

fn publisher_status_label(status: BluetoothLEAdvertisementPublisherStatus) -> &'static str {
    match status {
        BluetoothLEAdvertisementPublisherStatus::Created => "Created",
        BluetoothLEAdvertisementPublisherStatus::Waiting => "Waiting",
        BluetoothLEAdvertisementPublisherStatus::Started => "Started",
        BluetoothLEAdvertisementPublisherStatus::Stopping => "Stopping",
        BluetoothLEAdvertisementPublisherStatus::Stopped => "Stopped",
        BluetoothLEAdvertisementPublisherStatus::Aborted => "Aborted",
        _ => "Unknown",
    }
}

fn start_publisher(app: &AppHandle) {
    init_rt();
    if bt().shutting_down.load(Ordering::SeqCst) || is_connected() {
        return;
    }
    let Some(core) = app.state::<AppState>().core() else {
        return;
    };
    if core.trusted_peers().is_empty() {
        return;
    }
    let mut slot = bt().publisher.lock().unwrap();
    if let Some(existing) = slot.as_ref() {
        let active = matches!(
            existing.Status(),
            Ok(
                BluetoothLEAdvertisementPublisherStatus::Started
                    | BluetoothLEAdvertisementPublisherStatus::Waiting
                    | BluetoothLEAdvertisementPublisherStatus::Created
            )
        );
        if active {
            return;
        }
        *slot = None;
        bt().publishing.store(false, Ordering::SeqCst);
    }

    let build_and_start = || -> Result<BluetoothLEAdvertisementPublisher, String> {
        let local = core.local_id();
        let id_bytes = local.as_bytes();
        let mut payload = [0u8; AD_PAYLOAD_LEN];
        payload[0..4].copy_from_slice(&AD_MAGIC);
        payload[4] = AD_KIND_PC_BEACON;
        payload[5..5 + TOKEN_LEN].copy_from_slice(&id_bytes[..TOKEN_LEN]);

        let writer = DataWriter::new().map_err(|err| format!("BLE 发射缓冲创建失败：{err}"))?;
        writer
            .WriteBytes(&payload)
            .map_err(|err| format!("BLE 发射载荷写入失败：{err}"))?;
        let buffer = writer
            .DetachBuffer()
            .map_err(|err| format!("BLE 发射载荷导出失败：{err}"))?;

        let mfr = BluetoothLEManufacturerData::new()
            .map_err(|err| format!("BLE 厂商广播对象失败：{err}"))?;
        mfr.SetCompanyId(0xFFFF)
            .map_err(|err| format!("BLE 厂商 ID 设置失败：{err}"))?;
        mfr.SetData(&buffer)
            .map_err(|err| format!("BLE 厂商数据设置失败：{err}"))?;

        let publisher = BluetoothLEAdvertisementPublisher::new()
            .map_err(|err| format!("BLE 广播发射器不可用：{err}"))?;
        publisher
            .Advertisement()
            .map_err(|err| format!("读取 BLE 广播对象失败：{err}"))?
            .ManufacturerData()
            .map_err(|err| format!("读取 BLE 厂商列表失败：{err}"))?
            .Append(&mfr)
            .map_err(|err| format!("写入 BLE 厂商广播失败：{err}"))?;

        let pub_gen = bt().pub_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let status_app = app.clone();
        publisher
            .StatusChanged(&TypedEventHandler::<
                BluetoothLEAdvertisementPublisher,
                BluetoothLEAdvertisementPublisherStatusChangedEventArgs,
            >::new(move |_sender, args| {
                let Some(args) = args.as_ref() else {
                    return Ok(());
                };
                if pub_gen != bt().pub_generation.load(Ordering::SeqCst) {
                    return Ok(());
                }
                let Ok(status) = args.Status() else {
                    return Ok(());
                };
                let err_code = args.Error().map(|e| e.0).unwrap_or(-1);
                let label = publisher_status_label(status);
                bt_log(&format!(
                    "BLE_PUB_STATUS status={label}({}) error={err_code}",
                    status.0
                ));
                match status {
                    BluetoothLEAdvertisementPublisherStatus::Started => {
                        bt().publishing.store(true, Ordering::SeqCst);
                    }
                    BluetoothLEAdvertisementPublisherStatus::Stopped => {
                        bt().publishing.store(false, Ordering::SeqCst);
                    }
                    BluetoothLEAdvertisementPublisherStatus::Aborted => {
                        bt().publishing.store(false, Ordering::SeqCst);
                        *bt().publisher.lock().unwrap() = None;
                        if !bt().shutting_down.load(Ordering::SeqCst) && !is_connected() {
                            schedule_recovery(&status_app);
                        }
                    }
                    _ => {}
                }
                Ok(())
            }))
            .map_err(|err| format!("BLE 发射状态监听失败：{err}"))?;

        if let Err(err) = publisher.Start() {
            bt().pub_generation.fetch_add(1, Ordering::SeqCst);
            return Err(format!("BLE 发射启动失败：{err}"));
        }
        Ok(publisher)
    };

    match build_and_start() {
        Ok(publisher) => {
            *slot = Some(publisher);
            bt_log("BLE_PUB_START_OK");
        }
        Err(err) => {
            bt().publishing.store(false, Ordering::SeqCst);
            bt_log(&format!("BLE_PUB_START_FAIL err={err}"));
            if !adapter_available() {
                drop(slot);
                schedule_recovery(app);
            }
        }
    }
}

fn stop_publisher() {
    bt().pub_generation.fetch_add(1, Ordering::SeqCst);
    let publisher = bt().publisher.lock().unwrap().take();
    bt().publishing.store(false, Ordering::SeqCst);
    if let Some(publisher) = publisher {
        std::thread::spawn(move || {
            init_rt();
            let _ = publisher.Stop();
        });
    }
}

fn start_watcher(app: &AppHandle) {
    init_rt();
    if bt().shutting_down.load(Ordering::SeqCst) {
        return;
    }
    let error_msg = {
        let mut slot = bt().watcher.lock().unwrap();
        if let Some(existing) = slot.as_ref() {
            let started = matches!(
                existing.Status(),
                Ok(status) if status == BluetoothLEAdvertisementWatcherStatus::Started
            );
            if started {
                return;
            }
            // Aborted / Stopped / Stopping / Created: drop the dead instance and
            // build a fresh watcher below.
            *slot = None;
            bt().scanning.store(false, Ordering::SeqCst);
        }
        let build_and_start = || -> Result<BluetoothLEAdvertisementWatcher, String> {
            let watcher = BluetoothLEAdvertisementWatcher::new()
                .map_err(|err| format!("蓝牙扫描不可用：{err}"))?;
            watcher
                .SetScanningMode(BluetoothLEScanningMode::Active)
                .map_err(|err| format!("蓝牙扫描设置失败：{err}"))?;
            let generation = bt().generation.fetch_add(1, Ordering::SeqCst) + 1;
            let handle = app.clone();
            watcher
                .Received(&TypedEventHandler::<
                    BluetoothLEAdvertisementWatcher,
                    BluetoothLEAdvertisementReceivedEventArgs,
                >::new(move |_sender, args| {
                    if let Some(args) = args.as_ref() {
                        on_advertisement(&handle, args, generation);
                    }
                    Ok(())
                }))
                .map_err(|err| format!("蓝牙扫描订阅失败：{err}"))?;
            let stopped_handle = app.clone();
            watcher
                .Stopped(&TypedEventHandler::<
                    BluetoothLEAdvertisementWatcher,
                    BluetoothLEAdvertisementWatcherStoppedEventArgs,
                >::new(move |_sender, _args| {
                    on_watcher_stopped(&stopped_handle, generation);
                    Ok(())
                }))
                .map_err(|err| format!("蓝牙扫描订阅停止事件失败：{err}"))?;
            if let Err(err) = watcher.Start() {
                bt().generation.fetch_add(1, Ordering::SeqCst);
                return Err(format!("蓝牙扫描启动失败（蓝牙可能已关闭）：{err}"));
            }
            Ok(watcher)
        };
        match build_and_start() {
            Ok(watcher) => {
                *slot = Some(watcher);
                None
            }
            Err(err) => Some(err),
        }
    };
    if let Some(err) = error_msg {
        bt().scanning.store(false, Ordering::SeqCst);
        bt_log(&format!("WATCHER_START_FAIL err={err}"));
        set_error(err);
        schedule_recovery(app);
        emit_status(app);
        return;
    }
    bt().scanning.store(true, Ordering::SeqCst);
    bt_log("WATCHER_STARTED mode=Active");
    clear_error();
    emit_status(app);
}

fn stop_watcher() {
    let _ = stop_watcher_with_timeout(None);
}

/// Stops the BLE watcher if active. When `wait_budget` is provided and a
/// watcher was actually active, waits briefly for `Stop()` before returning
/// so MediaTek combo adapters do not run SDP while Active LE scan is still live.
fn stop_watcher_with_timeout(wait_budget: Option<Duration>) -> bool {
    bt().generation.fetch_add(1, Ordering::SeqCst);
    let watcher = bt().watcher.lock().unwrap().take();
    bt().scanning.store(false, Ordering::SeqCst);
    let Some(watcher) = watcher else {
        return false;
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        init_rt();
        let _ = watcher.Stop();
        let _ = tx.send(());
    });
    if let Some(budget) = wait_budget {
        let _ = rx.recv_timeout(budget);
    }
    true
}

/// True when a default Bluetooth radio exists and is switched on.
/// `BluetoothAdapter::GetDefaultAsync` still succeeds when the radio is turned
/// off in Windows Settings, so we inspect `GetRadioAsync().State()` too.
fn adapter_available() -> bool {
    init_rt();
    let Some(adapter) = BluetoothAdapter::GetDefaultAsync()
        .ok()
        .and_then(|operation| operation.join().ok())
    else {
        return false;
    };
    match adapter.GetRadioAsync().and_then(|operation| operation.join()) {
        Ok(radio) => matches!(radio.State(), Ok(RadioState::On)),
        Err(_) => true,
    }
}

/// System stopped the advertisement watcher (usually because Bluetooth was
/// switched off). Clear the slot and wait for the radio to come back.
fn on_watcher_stopped(app: &AppHandle, generation: u64) {
    init_rt();
    if generation != bt().generation.load(Ordering::SeqCst) {
        return;
    }
    *bt().watcher.lock().unwrap() = None;
    bt().scanning.store(false, Ordering::SeqCst);
    set_pairing_hint(app, "蓝牙扫描已停止（蓝牙可能已关闭），等待蓝牙重新开启…");
    crate::nearby::note("warn", "系统停止了蓝牙扫描，等待蓝牙重新开启");
    bt_log("WATCHER_STOPPED radio_off_or_aborted");
    emit_status(app);
    schedule_recovery(app);
}

/// Light recovery loop: poll every 3 s until the Bluetooth radio is back, reset
/// the retry backoff, restart the watcher and make one dial attempt.
fn schedule_recovery(app: &AppHandle) {
    if bt().shutting_down.load(Ordering::SeqCst) {
        return;
    }
    if RECOVERY.swap(true, Ordering::SeqCst) {
        return;
    }
    let handle = app.clone();
    std::thread::spawn(move || {
        init_rt();
        loop {
            std::thread::sleep(Duration::from_secs(3));
            if bt().shutting_down.load(Ordering::SeqCst) {
                RECOVERY.store(false, Ordering::SeqCst);
                return;
            }
            if adapter_available() {
                break;
            }
        }
        bt().attempts.store(0, Ordering::SeqCst);
        bt().retry_generation.fetch_add(1, Ordering::SeqCst);
        *bt().next_attempt.lock().unwrap() = None;
        *bt().last_failure.lock().unwrap() = None;
        *bt().bond_cache.lock().unwrap() = None;
        *bt().win32_cache_at.lock().unwrap() = None;
        clear_error();
        set_pairing_hint(&handle, "蓝牙已开启，正在恢复扫描并连接手机…");
        bt_log("RADIO_ON_RECOVERY");
        RECOVERY.store(false, Ordering::SeqCst);
        ensure_idle_discovery(&handle);
        if pairing_session_active() {
            return;
        }
        if !is_paired(&handle) {
            // The one first-attach opportunity expired while the radio was off.
            // Do not turn it into a permanent dial override for an untrusted PC.
            bt().pairing_attach_allowed.store(false, Ordering::SeqCst);
            return;
        }
        if !bt().connected.load(Ordering::SeqCst) {
            attempt(&handle);
        }
    });
}

fn on_advertisement(app: &AppHandle, args: &BluetoothLEAdvertisementReceivedEventArgs, generation: u64) {
    init_rt();
    if generation != bt().generation.load(Ordering::SeqCst) {
        return;
    }
    if bt().shutting_down.load(Ordering::SeqCst)
        || bt().connected.load(Ordering::SeqCst)
        || bt().connecting.load(Ordering::SeqCst)
    {
        return;
    }
    let Ok(rssi) = args.RawSignalStrengthInDBm() else {
        return;
    };
    if rssi < MIN_RSSI {
        return;
    }
    let Ok(advertisement) = args.Advertisement() else {
        return;
    };
    if !bt().raw_sample_logged.swap(true, Ordering::SeqCst) {
        let mfr_count = advertisement.ManufacturerData().map(|m| m.Size().unwrap_or(0)).unwrap_or(0);
        let sec_count = advertisement.DataSections().map(|s| s.Size().unwrap_or(0)).unwrap_or(0);
        bt_log(&format!("RAW_BLE_SAMPLE rssi={rssi} mfrs={mfr_count} sections={sec_count}"));
    }
    // The phone announces itself with a strict 15-byte manufacturer-data
    // payload (`ALRM`, kind byte, 10-byte token). Any other shape is noise.
    let Some((kind, token)) = advertisement_payload(&advertisement) else {
        return;
    };
    bt().adverts_seen.fetch_add(1, Ordering::SeqCst);
    let Some(core) = app.state::<AppState>().core() else {
        return;
    };
    let token_hex = hex::encode(token);
    // The strict ALRM advertisement is only a doorbell: the phone is nearby.
    // The PC never dials an address taken from BLE (Android advertises a
    // rotating private address); it dials the real classic MAC from the Win32
    // pairing table and authenticates the phone on the encrypted link itself
    // (identity proof + pairing code). Token equality is a hint, not a gate —
    // an old rotating token must not stop a bonded phone from reconnecting.
    let token_ok = match kind {
        AD_KIND_PAIRING => core.pairing_marker_matches(&token),
        AD_KIND_TOKEN => core.nearby_token_matches(&token_hex),
        _ => false,
    };
    if pairing_session_active() {
        // During the QR session the PC only records the phone's BLE address
        // for the Windows PairAsync prompt. It never dials or shows legacy
        // Windows-settings guidance here.
        if kind == AD_KIND_PAIRING && token_ok {
            let address = args.BluetoothAddress().unwrap_or(0);
            if address != 0 {
                let control = lock_pairing();
                if control.is_active() {
                    let previous = bt().pairing_ble_addr.swap(address, Ordering::SeqCst);
                    if previous != address {
                        bt_log(&format!("PAIRING_BLE_ADDR {address:#x}"));
                    }
                }
            }
            promote_pairing_stage_from_waiting(app, "exchanging");
        }
        return;
    }
    if !is_paired(app) {
        bt_log(&format!(
            "ALRM_IGNORED_UNPAIRED_APP kind={kind:#04x} rssi={rssi} token={}",
            &token_hex[..8]
        ));
        return;
    }
    let known_phone = !core.trusted_peers().is_empty() || bonded_cached(app);
    let doorbell = match kind {
        AD_KIND_PAIRING => token_ok || core.pairing_pending() || known_phone,
        AD_KIND_TOKEN => token_ok || known_phone,
        _ => false,
    };
    if !doorbell {
        bt_log(&format!(
            "ALRM_IGNORED_UNPAIRED kind={kind:#04x} rssi={rssi} token={}",
            &token_hex[..8]
        ));
        return;
    }
    bt().token_matches.fetch_add(1, Ordering::SeqCst);
    let short_token = &token_hex[..8];
    {
        let mut slot = bt().token_hex.lock().unwrap();
        if slot.as_deref() != Some(token_hex.as_str()) {
            crate::nearby::note(
                "debug",
                match (kind, token_ok) {
                    (AD_KIND_PAIRING, true) => format!("蓝牙配对标记匹配：{short_token}"),
                    (AD_KIND_PAIRING, false) => {
                        format!("收到配对广播（标记未匹配，按附近手机唤醒）：{short_token}")
                    }
                    (_, true) => format!("蓝牙广播令牌匹配：{short_token}"),
                    (_, false) => {
                        format!("收到手机广播（令牌不同步，按附近手机唤醒）：{short_token}")
                    }
                },
            );
            *slot = Some(token_hex.clone());
            emit_status(app);
        }
    }
    if kind == AD_KIND_PAIRING {
        if bonded_cached(app) {
            // System pairing just completed (or was already done): dial right
            // away instead of waiting out the last failed-attempt backoff.
            *bt().next_attempt.lock().unwrap() = None;
            *bt().last_failure.lock().unwrap() = None;
            bt().attempts.store(0, Ordering::SeqCst);
            set_pairing_hint(app, "系统蓝牙已配对，正在通过蓝牙连接手机并校验配对码…");
        } else {
            // Do not gate on the bond cache: Windows sometimes reports no
            // bonded phone even though the OS pairing exists. Try to dial and
            // let the socket error tell the user if the OS bond is missing.
            set_pairing_hint(app, "收到手机配对标记，正在通过蓝牙连接手机…");
        }
    }

    // Any live ALRM doorbell from the phone resets prior retry caps and
    // cooldowns so re-entering range or foregrounding the phone dials promptly.
    let now_ms = now_epoch_ms();
    let prev_ms = bt().last_alrm_wake_ms.load(Ordering::SeqCst);
    if now_ms.saturating_sub(prev_ms) < ALRM_BURST_DEBOUNCE_MS {
        return;
    }
    bt().last_alrm_wake_ms.store(now_ms, Ordering::SeqCst);
    bt().attempts.store(0, Ordering::SeqCst);
    *bt().next_attempt.lock().unwrap() = None;
    *bt().last_failure.lock().unwrap() = None;
    clear_error();

    bt_log(&format!(
        "ALRM kind={kind:#04x} rssi={rssi} token_ok={token_ok} token={} -> reset_cooldown & dial",
        &token_hex[..8]
    ));
    bt().retry_generation.fetch_add(1, Ordering::SeqCst);
    let handle = app.clone();
    std::thread::spawn(move || attempt(&handle));
}


fn parse_alrm_bytes(bytes: &[u8]) -> Option<(u8, [u8; TOKEN_LEN])> {
    let body: &[u8] = if bytes.len() >= AD_PAYLOAD_LEN && bytes[0..4] == AD_MAGIC {
        &bytes[..AD_PAYLOAD_LEN]
    } else if bytes.len() >= 2 + AD_PAYLOAD_LEN
        && bytes[0..2] == MANUFACTURER_COMPANY_ID
        && bytes[2..6] == AD_MAGIC
    {
        &bytes[2..2 + AD_PAYLOAD_LEN]
    } else {
        return None;
    };
    let kind = body[4];
    if kind != AD_KIND_PAIRING && kind != AD_KIND_TOKEN {
        return None;
    }
    let token: [u8; TOKEN_LEN] = body[5..5 + TOKEN_LEN].try_into().ok()?;
    Some((kind, token))
}

fn read_ibuffer_bytes(
    buffer: &windows::Storage::Streams::IBuffer,
) -> Option<Vec<u8>> {
    let reader = DataReader::FromBuffer(buffer).ok()?;
    let len = reader.UnconsumedBufferLength().unwrap_or(0) as usize;
    if len < AD_PAYLOAD_LEN {
        return None;
    }
    let mut bytes = vec![0u8; len];
    reader.ReadBytes(&mut bytes).ok()?;
    Some(bytes)
}

/// Extract our advertisement payload from WinRT manufacturer data or raw sections.
///
/// Only a manufacturer-specific payload with company id `0xFFFF` and body
/// `ALRM` + kind byte + 10-byte token is accepted. Checking both `ManufacturerData`
/// and `DataSections` handles adapter/driver differences on Windows.
fn advertisement_payload(
    advertisement: &windows::Devices::Bluetooth::Advertisement::BluetoothLEAdvertisement,
) -> Option<(u8, [u8; TOKEN_LEN])> {
    if let Ok(mfrs) = advertisement.ManufacturerData() {
        for index in 0..mfrs.Size().unwrap_or(0) {
            let Ok(item) = mfrs.GetAt(index) else {
                continue;
            };
            if item.CompanyId().unwrap_or(0) != 0xFFFF {
                continue;
            }
            if let Some(bytes) = item.Data().ok().and_then(|b| read_ibuffer_bytes(&b)) {
                if let Some(parsed) = parse_alrm_bytes(&bytes) {
                    return Some(parsed);
                }
            }
        }
    }
    let sections = advertisement.DataSections().ok()?;
    for index in 0..sections.Size().unwrap_or(0) {
        let section = sections.GetAt(index).ok()?;
        if section.DataType().unwrap_or(0) != AD_TYPE_MANUFACTURER_DATA {
            continue;
        }
        let Some(bytes) = section.Data().ok().and_then(|b| read_ibuffer_bytes(&b)) else {
            continue;
        };
        if let Some(parsed) = parse_alrm_bytes(&bytes) {
            return Some(parsed);
        }
    }
    None
}

fn attempt(app: &AppHandle) {
    init_rt();
    if bt().shutting_down.load(Ordering::SeqCst) || bt().connected.load(Ordering::SeqCst) {
        return;
    }
    if pairing_session_active() && !bt().pairing_attach_allowed.load(Ordering::SeqCst) {
        bt_log("DIAL_SKIP pairing_session");
        return;
    }
    if !is_paired(app) && !bt().pairing_attach_allowed.load(Ordering::SeqCst) {
        bt_log("DIAL_SKIP unpaired_quiet");
        return;
    }
    if !adapter_available() {
        stop_watcher();
        stop_publisher();
        set_pairing_hint(app, "蓝牙已关闭，等待蓝牙重新开启…");
        bt_log("DIAL_SKIP adapter_off");
        schedule_recovery(app);
        emit_status(app);
        return;
    }
    if bt().connecting.load(Ordering::SeqCst) {
        bt_log("DIAL_SKIP already_connecting");
        return;
    }
    // Pause BLE watcher BEFORE acquiring `ConnectingGuard`, and give MediaTek
    // combo radios 200ms to release LE scan before classic SDP runs.
    if stop_watcher_with_timeout(Some(Duration::from_millis(400))) {
        std::thread::sleep(Duration::from_millis(200));
    }
    let Some(connecting_guard) = ConnectingGuard::acquire() else {
        bt_log("DIAL_SKIP already_connecting");
        return;
    };
    bt_log("DIAL_START");
    *bt().next_attempt.lock().unwrap() = None;
    emit_status(app);

    match connect(app) {
        Ok((socket, peer_hint)) => {
            stop_watcher();
            stop_publisher();
            bt().connected.store(true, Ordering::SeqCst);
            // The first attached connection has completed bootstrap (or was an
            // already trusted peer), so the pairing-time override is no longer
            // needed; subsequent dials rely on app-level trust alone.
            bt().pairing_attach_allowed.store(false, Ordering::SeqCst);
            bt().attempts.store(0, Ordering::SeqCst);
            bt().retry_generation.fetch_add(1, Ordering::SeqCst);
            *bt().next_attempt.lock().unwrap() = None;
            *bt().last_failure.lock().unwrap() = None;
            *bt().pairing_hint.lock().unwrap() = None;
            clear_error();
            let generation = bt().connection_generation.fetch_add(1, Ordering::SeqCst) + 1;
            bt().last_rx_ms.store(now_epoch_ms(), Ordering::SeqCst);
            bt().ping_sent.store(false, Ordering::SeqCst);
            *bt().socket.lock().unwrap() = Some(socket.clone());
            // Install the write queue before bt_attach: the core emits the
            // Bluetooth data-tunnel Hello synchronously inside bt_attach, so
            // an absent queue drops it and the tunnel handshake can never
            // complete (every file send then waits forever at 0%). The writer
            // thread starts only after the BtLink client hello is written
            // directly, so wire ordering remains hello first, tunnel frames next.
            let (tx, rx) = tokio_mpsc::unbounded_channel::<Vec<u8>>();
            *bt().tx.lock().unwrap() = Some(tx);
            let attached = (|| -> Result<(), String> {
                let core = app
                    .state::<AppState>()
                    .core()
                    .ok_or_else(|| "核心尚未就绪".to_string())?;
                let initial = core
                    .bt_attach(ATTACH_MTU, Some(peer_hint))
                    .map_err(|err| format!("蓝牙握手失败：{err}"))?;
                if !initial.is_empty() {
                    write_stream(&socket, &initial)?;
                }
                Ok(())
            })();
            if let Err(err) = attached {
                *bt().tx.lock().unwrap() = None;
                *bt().socket.lock().unwrap() = None;
                bt().connected.store(false, Ordering::SeqCst);
                let _ = socket.Close();
                if let Some(core) = app.state::<AppState>().core() {
                    core.bt_detach();
                }
                drop(connecting_guard);
                report_dial_failure(app, err);
                return;
            }
            spawn_writer(app.clone(), socket.clone(), generation, rx);
            spawn_reader(app.clone(), socket, generation);
            spawn_keepalive(app.clone(), generation);
            if let Some(core) = app.state::<AppState>().core() {
                core.sync_bt_reachability();
            }
            drop(connecting_guard);
            bt_log(&format!("DIAL_OK gen={generation}"));
            crate::nearby::note("info", "蓝牙近场链路已连接");
            emit_status(app);
        }
        Err(err) => {
            drop(connecting_guard);
            report_dial_failure(app, err);
        }
    }
}

fn report_dial_failure(app: &AppHandle, err: String) {
    set_error(err.clone());
    set_pairing_hint(app, &format!("蓝牙连接失败：{err}"));
    bt_log(&format!("DIAL_FAIL err={err}"));
    crate::nearby::note("warn", format!("蓝牙连接失败：{err}"));
    *bt().last_failure.lock().unwrap() = Some(Instant::now());
    schedule_retry(app);
    ensure_idle_discovery(app);
    emit_status(app);
}

fn schedule_retry(app: &AppHandle) {
    if bt().shutting_down.load(Ordering::SeqCst) || bt().connected.load(Ordering::SeqCst) {
        return;
    }
    if !adapter_available() {
        schedule_recovery(app);
        return;
    }
    let attempt_index = bt().attempts.fetch_add(1, Ordering::SeqCst);
    let Some(&secs) = BACKOFF_SECS.get(attempt_index) else {
        *bt().next_attempt.lock().unwrap() = None;
        // Automatic first attach has given up. An incomplete bootstrap must not
        // keep a stale "allowed" ticket that manual reconnect could reuse.
        bt().pairing_attach_allowed.store(false, Ordering::SeqCst);
        set_pairing_hint(
            app,
            "蓝牙自动重连 3 次均失败，已转为待命监听（靠近手机或点击左上角可重连）",
        );
        bt_log("RETRY_EXHAUSTED stop_timer");
        crate::nearby::note(
            "info",
            "蓝牙自动重连 3 次均失败，停止定时拨号并保持扫描",
        );
        emit_status(app);
        return;
    };
    bt_log(&format!("RETRY_SCHEDULED attempt={} delay={}s", attempt_index + 1, secs));
    let delay = Duration::from_secs(secs);
    let retry_gen = bt().retry_generation.fetch_add(1, Ordering::SeqCst) + 1;
    *bt().next_attempt.lock().unwrap() = Some(Instant::now() + delay);
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        if bt().retry_generation.load(Ordering::SeqCst) == retry_gen {
            attempt(&handle);
        }
    });
}

/// Dial the phone's RFCOMM service and hand the core the stream.
///
/// The classic MAC comes from the Win32 paired list (or from the MAC remembered
/// after a previous successful session) — never from the BLE advertisement,
/// whose address is a private random address that cannot be dialed. System
/// Bluetooth pairing is a prerequisite and is done manually in Windows
/// Settings; the BLE pairing marker only wakes us up.
fn dial_rfcomm_service(
    service: &RfcommDeviceService,
    dial_timeout: Duration,
) -> Result<StreamSocket, String> {
    let host = service
        .ConnectionHostName()
        .map_err(|err| format!("读取蓝牙地址失败：{err}"))?;
    let service_name = service
        .ConnectionServiceName()
        .map_err(|err| format!("读取蓝牙服务名失败：{err}"))?;
    let socket = StreamSocket::new().map_err(|err| format!("创建蓝牙套接字失败：{err}"))?;
    let async_op = socket
        .ConnectWithProtectionLevelAsync(
            &host,
            &service_name,
            SocketProtectionLevel::BluetoothEncryptionWithAuthentication,
        )
        .map_err(|err| format!("发起蓝牙连接失败：{err}"))?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        init_rt();
        let _ = tx.send(async_op.join());
    });
    let outcome = match rx.recv_timeout(dial_timeout) {
        Ok(Ok(())) => Ok(socket),
        Ok(Err(err)) => {
            bt_log(&format!(
                "DIAL_SOCKET_ERR hresult=0x{:08X} err={err}",
                err.code().0 as u32
            ));
            let _ = socket.Close();
            Err(format!(
                "蓝牙连接失败（0x{:08X}）：{err}（请确认手机端轻络正在运行并停在配对界面后重试）",
                err.code().0 as u32
            ))
        }
        Err(_) => {
            let secs = dial_timeout.as_secs();
            bt_log(&format!("DIAL_SOCKET_TIMEOUT timeout={secs}s"));
            let _ = socket.Close();
            Err(format!("蓝牙连接超时（{secs} 秒未响应），请重试"))
        }
    };
    let _ = service.Close();
    outcome
}

fn connect(app: &AppHandle) -> Result<(StreamSocket, String), String> {
    let (mac, service, from_cache) = if let Some(mac) = saved_phone_mac(app) {
        let mac_text = format_mac(mac);
        bt_log(&format!("CONNECT_TARGET saved_mac={mac_text}"));
        crate::nearby::note("debug", format!("使用已保存的手机蓝牙地址 {mac_text}"));
        let (service, from_cache) = find_service_on_address(mac)?.ok_or_else(|| {
            bt_log(&format!("CONNECT_NO_SERVICE saved_mac={mac_text}"));
            format!(
                "在已配对手机的蓝牙地址 {mac_text} 上没有找到轻络服务：请确认手机端轻络正在运行并停在配对界面后重试"
            )
        })?;
        (mac, service, from_cache)
    } else {
        bt_log("CONNECT_TARGET scan_win32_paired");
        let found = find_phone_service(app)?;
        found.ok_or_else(|| {
            let sys_paired = system_paired(app);
            bt_log(&format!("CONNECT_NO_SERVICE system_paired={sys_paired}"));
            if sys_paired {
                "电脑里有已配对的手机，但没找到它的轻络蓝牙服务：请确认手机端轻络正在运行、蓝牙已开启并停在配对界面，然后重试".to_string()
            } else {
                "还没有找到已配对的手机：请先在手机上扫描电脑的配对二维码并确认配对，然后重试".to_string()
            }
        })?
    };
    bt_log(&format!("DIAL_SOCKET mac={} from_cache={from_cache}", format_mac(mac)));
    let initial_timeout = if from_cache {
        Duration::from_secs(4)
    } else {
        Duration::from_secs(8)
    };
    let socket = match dial_rfcomm_service(&service, initial_timeout) {
        Ok(socket) => socket,
        Err(err) if from_cache => {
            bt_log(&format!("DIAL_CACHED_REJECTED err={err}; retry_uncached"));
            crate::nearby::note(
                "warn",
                format!("缓存 RFCOMM 通道拨号被拒（{err}），清除冷却并重试 Uncached 查询"),
            );
            *bt().last_failure.lock().unwrap() = None;
            *bt().next_attempt.lock().unwrap() = None;
            let _ = service.Close();
            let fresh = match query_uncached_fresh(mac)? {
                Some(service) => {
                    bt_log(&format!("SDP_RETRY_UNCACHED ok mac={}", format_mac(mac)));
                    service
                }
                None => {
                    bt_log(&format!("SDP_RETRY_UNCACHED none mac={}", format_mac(mac)));
                    return Err(err);
                }
            };
            dial_rfcomm_service(&fresh, Duration::from_secs(8))?
        }
        Err(err) => return Err(err),
    };

    let core = app
        .state::<AppState>()
        .core()
        .ok_or_else(|| "核心尚未就绪".to_string())?;
    // Previously paired peer: trust is already established, skip the pairing
    // bootstrap and go straight to the normal attach path. A fresh pairing has
    // no trusted peer yet: verify the 6-digit code over the OS-encrypted
    // RFCOMM socket before attaching.
    let mac_key = format_mac(mac);
    // Prefer the phone that just completed THIS network pairing round. Picking
    // the first trust entry could attach a freshly paired phone to a stale peer
    // (or send the fresh pairing down the plaintext bootstrap path) when more
    // than one old record exists on the PC.
    let peer_hint = match core.network_pair_peer().map(|peer| peer.node_id) {
        Some(node_id) => node_id,
        None => match core.trusted_peers().first() {
            Some(peer) => peer.node_id.clone(),
            None => run_bootstrap(&core, &mac_key, &socket)?,
        },
    };
    // Remember the real classic MAC for this phone so later reconnects dial it
    // directly, without depending on Windows' paired-device enumeration.
    if let Err(err) = core.set_trusted_bt_mac(&peer_hint, &format_mac(mac)) {
        crate::nearby::note("debug", format!("保存手机蓝牙地址失败：{err}"));
    }
    Ok((socket, peer_hint))
}

/// Plaintext-inside-OS-encrypted-socket bootstrap for a fresh pairing.
///
/// PC sends `4-byte big-endian length + core.bt_pair_request()` bytes. The
/// request carries only a random challenge, never the pairing code. The phone
/// proves knowledge of the code in its `Proof` reply; `core.bt_pair_accept()`
/// verifies that proof and returns the phone's node id plus a host-proof
/// `Confirm` frame. PC writes `Confirm` over the same socket and returns the
/// phone's node id for the quick-connect peer hint.
fn run_bootstrap(
    core: &airloom_core::AirLoomCore,
    peer_bt_addr: &str,
    socket: &StreamSocket,
) -> Result<String, String> {
    let request = core
        .bt_pair_request()
        .map_err(|err| format!("蓝牙配对握手准备失败：{err}"))?;
    if request.is_empty() || request.len() > BOOTSTRAP_MAX {
        return Err("蓝牙配对握手数据无效".to_string());
    }
    let (done, expired, watchdog) = watch_bootstrap_timeout(socket);
    let outcome = (|| -> Result<String, String> {
        let mut frame = Vec::with_capacity(4 + request.len());
        frame.extend_from_slice(&(request.len() as u32).to_be_bytes());
        frame.extend_from_slice(&request);
        write_stream(socket, &frame)?;
        let stream = socket
            .InputStream()
            .map_err(|err| format!("蓝牙读取流不可用：{err}"))?;
        let reader = DataReader::CreateDataReader(&stream)
            .map_err(|err| format!("创建蓝牙读取器失败：{err}"))?;
        let mut header = [0u8; 4];
        read_bootstrap_exact(&reader, &mut header)?;
        let length = u32::from_be_bytes(header) as usize;
        if length == 0 || length > BOOTSTRAP_MAX {
            return Err(format!("蓝牙配对握手数据长度无效：{length}"));
        }
        let mut payload = vec![0u8; length];
        read_bootstrap_exact(&reader, &mut payload)?;
        let (phone_id, confirm) = core
            .bt_pair_accept(peer_bt_addr, &payload)
            .map_err(|err| format!("蓝牙配对验证失败：{err}"))?;
        if confirm.is_empty() || confirm.len() > BOOTSTRAP_MAX {
            return Err("蓝牙配对确认数据无效".to_string());
        }
        let mut confirm_frame = Vec::with_capacity(4 + confirm.len());
        confirm_frame.extend_from_slice(&(confirm.len() as u32).to_be_bytes());
        confirm_frame.extend_from_slice(&confirm);
        write_stream(socket, &confirm_frame)?;
        let _ = reader.DetachStream();
        Ok(phone_id)
    })();
    done.store(true, Ordering::SeqCst);
    let _ = watchdog.join();
    match outcome {
        Ok(node_id) => Ok(node_id),
        Err(_) if expired.load(Ordering::SeqCst) => {
            Err("等待手机确认蓝牙配对超时（30 秒），请刷新配对码后重试".to_string())
        }
        Err(err) => Err(err),
    }
}

/// Read exactly `buffer.len()` bytes from `reader`, blocking on WinRT
/// `LoadAsync`. A separate watchdog closes the socket on timeout.
fn read_bootstrap_exact(reader: &DataReader, buffer: &mut [u8]) -> Result<(), String> {
    let mut offset = 0;
    while offset < buffer.len() {
        let remaining = buffer.len() - offset;
        let loaded = reader
            .LoadAsync(remaining as u32)
            .map_err(|err| format!("蓝牙配对握手读取失败：{err}"))?
            .join()
            .map_err(|err| format!("蓝牙配对握手读取失败：{err}"))?;
        if loaded == 0 {
            return Err("手机中断了蓝牙配对握手".to_string());
        }
        let end = offset + loaded as usize;
        reader
            .ReadBytes(&mut buffer[offset..end])
            .map_err(|err| format!("蓝牙配对握手读取失败：{err}"))?;
        offset = end;
    }
    Ok(())
}

/// Closes the socket if the bootstrap exchange exceeds [`BOOTSTRAP_TIMEOUT`],
/// so the blocking WinRT joins above return and the attempt can fail cleanly.
fn watch_bootstrap_timeout(
    socket: &StreamSocket,
) -> (Arc<AtomicBool>, Arc<AtomicBool>, std::thread::JoinHandle<()>) {
    let done = Arc::new(AtomicBool::new(false));
    let expired = Arc::new(AtomicBool::new(false));
    let handle = {
        let socket = socket.clone();
        let done_flag = done.clone();
        let expired_flag = expired.clone();
        std::thread::spawn(move || {
            let deadline = Instant::now() + BOOTSTRAP_TIMEOUT;
            while Instant::now() < deadline {
                if done_flag.load(Ordering::SeqCst) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if !done_flag.load(Ordering::SeqCst) {
                expired_flag.store(true, Ordering::SeqCst);
                let _ = socket.Close();
            }
        })
    };
    (done, expired, handle)
}

/// Find our RFCOMM service on one of the Win32 paired devices: a device whose
/// name matches the trusted phone first, then any device whose class-of-device
/// says "phone". The WinRT AEP enumeration can miss a bonded phone, so this
/// reads the classic pairing table instead.
fn find_phone_service(
    app: &AppHandle,
) -> Result<Option<(u64, RfcommDeviceService, bool)>, String> {
    let peer_name = trusted_peer_name(app).map(|name| name.trim().to_lowercase());
    let peers = win32_paired_devices();
    let mut candidates: Vec<u64> = Vec::new();
    for peer in &peers {
        let name_matches = peer_name
            .as_deref()
            .map(|wanted| !wanted.is_empty() && peer.name.to_lowercase().contains(wanted))
            .unwrap_or(false);
        if name_matches {
            candidates.push(peer.address);
        }
    }
    for peer in &peers {
        if peer.phone_like && !candidates.contains(&peer.address) {
            candidates.push(peer.address);
        }
    }
    if candidates.is_empty() {
        return Ok(None);
    }
    for address in candidates.into_iter().take(4) {
        match find_service_on_address(address) {
            Ok(Some((service, from_cache))) => return Ok(Some((address, service, from_cache))),
            Ok(None) => {}
            Err(err) => crate::nearby::note(
                "debug",
                format!("查询 {} 的蓝牙服务失败：{err}", format_mac(address)),
            ),
        }
    }
    Ok(None)
}

fn service_with_uuid(
    result: &windows::Devices::Bluetooth::Rfcomm::RfcommDeviceServicesResult,
) -> Option<RfcommDeviceService> {
    let list = result.Services().ok()?;
    for index in 0..list.Size().unwrap_or(0) {
        let Ok(service) = list.GetAt(index) else {
            continue;
        };
        let Ok(service_id) = service.ServiceId() else {
            continue;
        };
        if service_id.Uuid().map(|uuid| uuid == SERVICE_UUID).unwrap_or(false) {
            return Some(service);
        }
    }
    None
}

/// Query one RFCOMM service id on a device, bounded by a watchdog: an uncached
/// SDP query to an unreachable bonded device can block for minutes.
fn query_service_id(
    device: &BluetoothDevice,
    cache: BluetoothCacheMode,
) -> Result<Option<RfcommDeviceService>, String> {
    let device = device.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        init_rt();
        let value = (|| -> Result<Option<RfcommDeviceService>, String> {
            let service_id = RfcommServiceId::FromUuid(SERVICE_UUID)
                .map_err(|err| format!("蓝牙服务 UUID 不可用：{err}"))?;
            // Try the filtered query first, then fall back to enumerating all
            // RFCOMM services: several Windows Bluetooth stacks miss custom
            // 128-bit UUIDs in `GetRfcommServicesForIdWithCacheModeAsync` even
            // when `GetRfcommServicesWithCacheModeAsync` lists them.
            if let Ok(op) = device.GetRfcommServicesForIdWithCacheModeAsync(&service_id, cache) {
                if let Ok(result) = op.join() {
                    if let Some(found) = service_with_uuid(&result) {
                        return Ok(Some(found));
                    }
                }
            }
            let all = device
                .GetRfcommServicesWithCacheModeAsync(cache)
                .map_err(|err| format!("读取 RFCOMM 服务列表失败：{err}"))?
                .join()
                .map_err(|err| format!("没有可用的 RFCOMM 服务记录：{err}"))?;
            Ok(service_with_uuid(&all))
        })();
        let _ = tx.send(value);
    });
    let timeout_dur = if cache == BluetoothCacheMode::Uncached {
        Duration::from_secs(10)
    } else {
        Duration::from_millis(2_500)
    };
    rx.recv_timeout(timeout_dur)
        .map_err(|_| format!("查询 RFCOMM 服务超时（{}ms）", timeout_dur.as_millis()))?
}

/// Opens one fresh `BluetoothDevice` handle for `address`, queries RFCOMM
/// services with `Cached`, and closes the handle immediately.
fn query_cached_fresh(address: u64) -> Result<Option<RfcommDeviceService>, String> {
    let device = BluetoothDevice::FromBluetoothAddressAsync(address)
        .map_err(|err| format!("蓝牙地址不可用：{err}"))?
        .join()
        .map_err(|err| format!("读取蓝牙设备失败：{err}"))?;
    let res = query_service_id(&device, BluetoothCacheMode::Cached);
    let _ = device.Close();
    res
}

/// Opens one fresh `BluetoothDevice` handle for `address`, queries RFCOMM
/// services with `Uncached`, and closes the `BluetoothDevice` handle immediately
/// so WinRT never retains stale SDP session state across retries.
fn query_uncached_fresh(address: u64) -> Result<Option<RfcommDeviceService>, String> {
    let device = BluetoothDevice::FromBluetoothAddressAsync(address)
        .map_err(|err| format!("蓝牙地址不可用：{err}"))?
        .join()
        .map_err(|err| format!("读取蓝牙设备失败：{err}"))?;
    let res = query_service_id(&device, BluetoothCacheMode::Uncached);
    let _ = device.Close();
    res
}

/// Find our RFCOMM service on one specific classic address: try `Cached` first
/// for fast reconnect (~2.5s cap), and transparently fall back to a fresh-handle
/// `Uncached` discovery if cached metadata is missing or timed out.
fn find_service_on_address(address: u64) -> Result<Option<(RfcommDeviceService, bool)>, String> {
    match query_cached_fresh(address) {
        Ok(Some(service)) => {
            bt_log(&format!("SDP_CACHED ok mac={}", format_mac(address)));
            return Ok(Some((service, true)));
        }
        Ok(None) => {
            bt_log(&format!(
                "SDP_CACHED miss mac={} -> fallback_uncached",
                format_mac(address)
            ));
        }
        Err(err) => {
            bt_log(&format!(
                "SDP_CACHED err={err} mac={} -> fallback_uncached",
                format_mac(address)
            ));
        }
    }
    match query_uncached_fresh(address) {
        Ok(Some(service)) => {
            bt_log(&format!("SDP_UNCACHED ok mac={}", format_mac(address)));
            return Ok(Some((service, false)));
        }
        Ok(None) => {
            bt_log(&format!("SDP_UNCACHED none mac={}", format_mac(address)));
            if !bt().shutting_down.load(Ordering::SeqCst) && !bt().connected.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(800));
                if let Ok(Some(service)) = query_uncached_fresh(address) {
                    bt_log(&format!("SDP_UNCACHED_RETRY ok mac={}", format_mac(address)));
                    return Ok(Some((service, false)));
                }
                bt_log(&format!("SDP_UNCACHED_RETRY none mac={}", format_mac(address)));
            }
            Ok(None)
        }
        Err(err) => {
            bt_log(&format!("SDP_UNCACHED err={err}"));
            Err(err)
        }
    }
}

fn write_stream(socket: &StreamSocket, data: &[u8]) -> Result<(), String> {
    let stream = socket
        .OutputStream()
        .map_err(|err| format!("蓝牙写入流不可用：{err}"))?;
    let writer =
        DataWriter::CreateDataWriter(&stream).map_err(|err| format!("创建蓝牙写入器失败：{err}"))?;
    writer
        .WriteBytes(data)
        .map_err(|err| format!("蓝牙写入失败：{err}"))?;
    writer
        .StoreAsync()
        .map_err(|err| format!("蓝牙写入失败：{err}"))?
        .join()
        .map_err(|err| format!("蓝牙写入失败：{err}"))?;
    let _ = writer.DetachStream();
    Ok(())
}

fn spawn_reader(app: AppHandle, socket: StreamSocket, generation: u64) {
    std::thread::spawn(move || {
        init_rt();
        if let Err(err) = read_loop(&app, &socket) {
            crate::nearby::note("debug", format!("蓝牙读取结束：{err}"));
        }
        end_connection(&app, generation);
    });
}

fn read_loop(app: &AppHandle, socket: &StreamSocket) -> Result<(), String> {
    let stream = socket
        .InputStream()
        .map_err(|err| format!("蓝牙读取流不可用：{err}"))?;
    let reader = DataReader::CreateDataReader(&stream)
        .map_err(|err| format!("创建蓝牙读取器失败：{err}"))?;
    reader
        .SetInputStreamOptions(InputStreamOptions::Partial)
        .map_err(|err| format!("设置蓝牙流式读取失败：{err}"))?;
    loop {
        if bt().shutting_down.load(Ordering::SeqCst) {
            return Ok(());
        }
        let loaded = reader
            .LoadAsync(4096)
            .map_err(|err| format!("蓝牙读取失败：{err}"))?
            .join()
            .map_err(|err| format!("蓝牙读取失败：{err}"))?;
        if loaded == 0 {
            return Ok(());
        }
        bt().last_rx_ms.store(now_epoch_ms(), Ordering::SeqCst);
        bt().ping_sent.store(false, Ordering::SeqCst);
        let mut buffer = vec![0u8; loaded as usize];
        reader
            .ReadBytes(&mut buffer)
            .map_err(|err| format!("蓝牙读取失败：{err}"))?;
        let Some(core) = app.state::<AppState>().core() else {
            return Err("核心尚未就绪".into());
        };
        core.bt_feed(buffer).map_err(|err| err.to_string())?;
    }
}

fn spawn_writer(
    app: AppHandle,
    socket: StreamSocket,
    generation: u64,
    mut rx: tokio_mpsc::UnboundedReceiver<Vec<u8>>,
) {
    std::thread::spawn(move || {
        init_rt();
        let result = (|| -> Result<(), String> {
            let stream = socket
                .OutputStream()
                .map_err(|err| format!("蓝牙写入流不可用：{err}"))?;
            let writer = DataWriter::CreateDataWriter(&stream)
                .map_err(|err| format!("创建蓝牙写入器失败：{err}"))?;
            while let Some(data) = rx.blocking_recv() {
                writer
                    .WriteBytes(&data)
                    .map_err(|err| format!("蓝牙写入失败：{err}"))?;
                writer
                    .StoreAsync()
                    .map_err(|err| format!("蓝牙写入失败：{err}"))?
                    .join()
                    .map_err(|err| format!("蓝牙写入失败：{err}"))?;
            }
            Ok(())
        })();
        if let Err(err) = result {
            crate::nearby::note("warn", err);
        }
        end_connection(&app, generation);
    });
}

/// Close the link once per generation and schedule a fresh attempt.
fn end_connection(app: &AppHandle, generation: u64) {
    if bt().connection_generation.load(Ordering::SeqCst) != generation {
        return;
    }
    bt().connection_generation.fetch_add(1, Ordering::SeqCst);
    if let Some(socket) = bt().socket.lock().unwrap().take() {
        let _ = socket.Close();
    }
    *bt().tx.lock().unwrap() = None;
    if !bt().connected.swap(false, Ordering::SeqCst) {
        return;
    }
    let route_diag = if let Some(core) = app.state::<AppState>().core() {
        core.bt_detach();
        core.iroh_route_diag()
    } else {
        "route=unknown iroh=core_missing".to_string()
    };
    bt_log(&format!("DISCONNECT gen={generation}"));
    bt_log(&format!("BT_DETACH_ROUTE {route_diag}"));
    crate::nearby::note("warn", "蓝牙近场链路断开，准备重连");
    if !bt().shutting_down.load(Ordering::SeqCst) {
        schedule_retry(app);
        ensure_idle_discovery(app);
    }
    emit_status(app);
}

#[cfg(test)]
mod tests {
    use super::PairingControl;

    #[test]
    fn generations_are_unique_and_older_tokens_are_cancelled_on_begin() {
        let mut control = PairingControl::default();
        assert!(!control.is_active());
        assert!(!control.is_live(0));
        let first = control.begin();
        let first_token = control.cancel_token();
        assert_eq!(first, 1);
        assert!(control.is_live(first));
        assert!(control.is_active());
        assert!(!first_token.load(std::sync::atomic::Ordering::SeqCst));

        let second = control.begin();
        let second_token = control.cancel_token();
        assert_eq!(second, 2);
        assert!(first_token.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!second_token.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!control.is_live(first));
        assert!(control.is_live(second));
        assert!(control.is_active());
    }

    #[test]
    fn cancel_is_idempotent_and_stops_the_live_generation() {
        let mut control = PairingControl::default();
        assert!(!control.cancel(), "cancelling before any round is a no-op");
        let generation = control.begin();
        let token = control.cancel_token();
        assert!(control.cancel());
        assert!(token.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!control.is_active());
        assert!(!control.is_live(generation));
        assert!(!control.cancel(), "a second cancel must report no active round");
        assert!(!control.finish(generation), "a cancelled round cannot finish");
    }

    #[test]
    fn stale_worker_cannot_finish_or_disturb_the_new_round() {
        let mut control = PairingControl::default();
        let old = control.begin();
        let new = control.begin();
        assert!(!control.finish(old));
        assert!(control.is_live(new));
        assert!(control.is_active());
        assert!(control.finish(new));
        assert!(!control.is_live(new));
        assert!(!control.is_active());
        assert!(!control.finish(new));
        let fresh = control.begin();
        assert_eq!(fresh, new + 1);
        assert!(control.is_live(fresh));
    }
}
