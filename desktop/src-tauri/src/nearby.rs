//! Windows near-field transports: BLE GATT peripheral + on-demand Wi-Fi
//! Direct legacy access point.
//!
//! Both are best-effort. A machine without peripheral-role Bluetooth, or with
//! Wi-Fi Direct disabled by policy, silently stays on iroh; the failure is
//! written to the diagnostics log instead of interrupting the user.

use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};
use windows::core::HSTRING;
use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementDataSection, BluetoothLEAdvertisementPublisher,
};
use windows::Devices::Bluetooth::GenericAttributeProfile::{
    GattCharacteristicProperties, GattLocalCharacteristic, GattLocalCharacteristicParameters,
    GattProtectionLevel, GattServiceProvider, GattWriteRequestedEventArgs,
};
use windows::Devices::Bluetooth::BluetoothAdapter;
use windows::Devices::WiFiDirect::WiFiDirectAdvertisementPublisher;
use windows::Foundation::TypedEventHandler;
use windows::Security::Credentials::PasswordCredential;
use windows::Storage::Streams::{DataReader, DataWriter};
use windows::core::{GUID, IInspectable};

use crate::state::AppState;

/// Fixed AirLoom GATT service. The phone scans for exactly this UUID.
pub const SERVICE_UUID: GUID = GUID::from_u128(0x8f1d2a10_7c4b_4e0a_9b11_6f0d5c2a3e71);
/// Bluetooth AD service-data payload must use the little-endian UUID bytes.
const SERVICE_UUID_LE: [u8; 16] = [
    0x10, 0x2a, 0x1d, 0x8f, 0x4b, 0x7c, 0x0a, 0x4e, 0x9b, 0x11, 0x6f, 0x0d, 0x5c, 0x2a, 0x3e,
    0x71,
];
/// GATT service-data AD type (Bluetooth Assigned Numbers 0x16).
const AD_TYPE_SERVICE_DATA: u8 = 0x16;
/// Phone writes encrypted fragments here.
pub const WRITE_UUID: GUID = GUID::from_u128(0x8f1d2a11_7c4b_4e0a_9b11_6f0d5c2a3e71);
const WFD_PORT: u16 = 47821;
const WFD_IDLE: Duration = Duration::from_secs(30);

struct Nearby {
    provider: Mutex<Option<GattServiceProvider>>,
    characteristic: Mutex<Option<GattLocalCharacteristic>>,
    advertisement: Mutex<Option<BluetoothLEAdvertisementPublisher>>,
    wfd: Mutex<Option<WiFiDirectAdvertisementPublisher>>,
    listener: Mutex<Option<TcpListener>>,
    stream: Mutex<Option<TcpStream>>,
    last_activity: Mutex<Instant>,
}

static NEARBY: OnceLock<Nearby> = OnceLock::new();

fn nearby() -> &'static Nearby {
    NEARBY.get_or_init(|| Nearby {
        provider: Mutex::new(None),
        characteristic: Mutex::new(None),
        advertisement: Mutex::new(None),
        wfd: Mutex::new(None),
        listener: Mutex::new(None),
        stream: Mutex::new(None),
        last_activity: Mutex::new(Instant::now()),
    })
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

/// Start the BLE peripheral. Returns false when the hardware cannot host a
/// GATT server; callers keep iroh running in that case.
pub fn start(app: AppHandle) -> bool {
    match start_inner(&app) {
        Ok(()) => true,
        Err(err) => {
            log(&app, "warn", format!("BLE peripheral unavailable: {err}"));
            false
        }
    }
}

fn start_inner(app: &AppHandle) -> Result<(), String> {
    let adapter = BluetoothAdapter::GetDefaultAsync()
        .map_err(|err| format!("BluetoothAdapter.GetDefaultAsync: {err}"))?
        .join()
        .map_err(|err| format!("BluetoothAdapter result: {err}"))?;
    if !adapter
        .IsPeripheralRoleSupported()
        .map_err(|err| format!("IsPeripheralRoleSupported: {err}"))?
    {
        return Err("bluetooth adapter has no peripheral role".into());
    }
    if !adapter
        .IsLowEnergySupported()
        .map_err(|err| format!("IsLowEnergySupported: {err}"))?
    {
        return Err("bluetooth LE is not supported".into());
    }

    let result = GattServiceProvider::CreateAsync(SERVICE_UUID)
        .map_err(|err| format!("GattServiceProvider.CreateAsync: {err}"))?
        .join()
        .map_err(|err| format!("GattServiceProvider.CreateAsync result: {err}"))?;
    let provider = result
        .ServiceProvider()
        .map_err(|err| format!("GattServiceProvider.ServiceProvider: {err}"))?;
    let service = provider
        .Service()
        .map_err(|err| format!("GattServiceProvider.Service: {err}"))?;

    let parameters = GattLocalCharacteristicParameters::new()
        .map_err(|err| format!("GattLocalCharacteristicParameters: {err}"))?;
    parameters
        .SetCharacteristicProperties(
            GattCharacteristicProperties::Write
                | GattCharacteristicProperties::WriteWithoutResponse
                | GattCharacteristicProperties::Notify,
        )
        .map_err(|err| format!("SetCharacteristicProperties: {err}"))?;
    parameters
        .SetWriteProtectionLevel(GattProtectionLevel::Plain)
        .map_err(|err| format!("SetWriteProtectionLevel: {err}"))?;

    let characteristic = service
        .CreateCharacteristicAsync(WRITE_UUID, &parameters)
        .map_err(|err| format!("CreateCharacteristicAsync: {err}"))?
        .join()
        .map_err(|err| format!("CreateCharacteristicAsync result: {err}"))?
        .Characteristic()
        .map_err(|err| format!("CreateCharacteristicAsync characteristic: {err}"))?;

    let handler_app = app.clone();
    characteristic
        .WriteRequested(&TypedEventHandler::<
            GattLocalCharacteristic,
            GattWriteRequestedEventArgs,
        >::new(
            move |_sender, args| {
                let Some(args) = args.as_ref() else {
                    return Ok(());
                };
                let request = args.GetRequestAsync()?.join()?;
                let buffer = request.Value()?;
                let reader = DataReader::FromBuffer(&buffer)?;
                let len = reader.UnconsumedBufferLength()? as usize;
                let mut bytes = vec![0u8; len];
                reader.ReadBytes(&mut bytes)?;
                request.Respond()?;

                let core = handler_app.state::<AppState>().core();
                if let Some(core) = core {
                    if !core.nearby_attached() {
                        if let Err(err) = core.nearby_attach(244, None) {
                            log(&handler_app, "warn", format!("BLE attach failed: {err}"));
                            return Ok(());
                        }
                    }
                    core.record_nearby_activity();
                    if let Err(err) = core.nearby_receive(&bytes) {
                        log(&handler_app, "warn", format!("BLE frame rejected: {err}"));
                        core.nearby_detach();
                    }
                }
                Ok(())
            },
        ))
        .map_err(|err| err.to_string())?;

    // Windows does not tell us when a GATT central goes away unless we watch
    // the notification subscription. Keep the core link tied to that
    // lifecycle so a phone leaving range releases BLE (and the WFD tunnel).
    let session_app = app.clone();
    characteristic
        .SubscribedClientsChanged(&TypedEventHandler::<GattLocalCharacteristic, IInspectable>::new(
            move |sender, _| {
                let Some(sender) = sender.as_ref() else {
                    return Ok(());
                };
                let count = sender.SubscribedClients()?.Size()?;
                let core = session_app.state::<AppState>().core();
                if let Some(core) = core {
                    if count == 0 {
                        core.nearby_detach();
                    } else if !core.nearby_attached() {
                        if let Err(err) = core.nearby_attach(244, None) {
                            log(&session_app, "warn", format!("BLE attach failed: {err}"));
                        }
                    }
                }
                Ok(())
            },
        ))
        .map_err(|err| err.to_string())?;

    *nearby().provider.lock().unwrap() = Some(provider);
    *nearby().characteristic.lock().unwrap() = Some(characteristic);

    // Advertisement: fixed service + a non-identifying 8-byte badge. No
    // local name is published, so nearby scanners cannot learn the device name.
    let publisher = BluetoothLEAdvertisementPublisher::new()
        .map_err(|err| format!("AdvertisementPublisher: {err}"))?;
    let advertisement = publisher
        .Advertisement()
        .map_err(|err| format!("Advertisement: {err}"))?;
    let badge = app
        .state::<AppState>()
        .core()
        .map(|core| core.nearby_badge())
        .unwrap_or([0u8; 8]);
    // Legacy advertising has a 31-byte budget. A service-data section is
    // 16-byte UUID + 8-byte badge + AD overhead = 28 bytes, leaving room for
    // the mandatory flags; a separate 128-bit ServiceUuids entry would not fit.
    let writer = DataWriter::new().map_err(|err| format!("DataWriter: {err}"))?;
    writer
        .WriteBytes(&SERVICE_UUID_LE)
        .map_err(|err| format!("WriteBytes uuid: {err}"))?;
    writer
        .WriteBytes(&badge)
        .map_err(|err| format!("WriteBytes badge: {err}"))?;
    let section = BluetoothLEAdvertisementDataSection::new()
        .map_err(|err| format!("AdvertisementDataSection: {err}"))?;
    section
        .SetDataType(AD_TYPE_SERVICE_DATA)
        .map_err(|err| format!("SetDataType: {err}"))?;
    section
        .SetData(
            &writer
                .DetachBuffer()
                .map_err(|err| format!("DetachBuffer: {err}"))?,
        )
        .map_err(|err| format!("SetData: {err}"))?;
    advertisement
        .DataSections()
        .map_err(|err| format!("Advertisement.DataSections: {err}"))?
        .Append(&section)
        .map_err(|err| format!("DataSections.Append: {err}"))?;
    publisher
        .Start()
        .map_err(|err| format!("AdvertisementPublisher.Start: {err}"))?;
    *nearby().advertisement.lock().unwrap() = Some(publisher);

    log(app, "info", "BLE GATT peripheral advertising");
    Ok(())
}

/// Send one encrypted fragment to the connected phone.
pub fn send_chunk(data: &[u8]) -> bool {
    let characteristic = nearby().characteristic.lock().unwrap().clone();
    let Some(characteristic) = characteristic else {
        return false;
    };
    let result = (|| -> windows::core::Result<()> {
        let writer = DataWriter::new()?;
        writer.WriteBytes(data)?;
        let buffer = writer.DetachBuffer()?;
        characteristic.NotifyValueAsync(&buffer)?.join()?;
        Ok(())
    })();
    result.is_ok()
}

static OWNER: OnceLock<AppHandle> = OnceLock::new();

/// Called by the file card / drag-drop path before a large transfer. Starts
/// the private access point only if it is not already up.
pub fn prepare(app: &AppHandle) {
    let _ = OWNER.set(app.clone());
    let Some(core) = app.state::<AppState>().core() else {
        return;
    };
    core.prepare_high_speed_channel();
    core.record_nearby_activity();
    *nearby().last_activity.lock().unwrap() = Instant::now();
    ensure_host(app, &core);
}

/// A peer asked over BLE for the high-speed channel. The router already moved
/// to `Starting`; only the platform-side access point needs to be brought up.
pub fn prepare_from_peer(app: &AppHandle) {
    let _ = OWNER.set(app.clone());
    let Some(core) = app.state::<AppState>().core() else {
        return;
    };
    ensure_host(app, &core);
}

fn ensure_host(app: &AppHandle, core: &airloom_core::AirLoomCore) {
    if core.wifi_direct_active() || core.wifi_direct_starting() {
        if let Some(offer) = core.wifi_direct_offer() {
            let _ = core.nearby_send_offer(&offer);
        }
        // An AP that is already up is reused; only a brand-new negotiation
        // creates fresh credentials.
        if nearby().listener.lock().unwrap().is_some() {
            return;
        }
    }

    let host_ip =
        std::env::var("AIRLOOM_WFD_HOST_IP").unwrap_or_else(|_| "192.168.137.1".into());
    let offer = match core.create_wifi_direct_offer(host_ip, WFD_PORT) {
        Ok(offer) => offer,
        Err(err) => {
            log(app, "warn", format!("Wi-Fi Direct offer failed: {err}"));
            return;
        }
    };

    match start_access_point(app, &offer) {
        Ok(listener) => {
            *nearby().listener.lock().unwrap() = Some(listener);
            let sent = core.nearby_send_offer(&offer);
            log(app,
                "info",
                format!(
                    "Wi-Fi Direct AP up ({}:{}, offer {})",
                    offer.host_ip,
                    offer.port,
                    if sent { "sent over BLE" } else { "queued until BLE" }
                ),
            );
            spawn_watchdog(app.clone());
        }
        Err(err) => {
            core.set_wifi_direct_failed(format!("Wi-Fi Direct AP: {err}"));
            core.clear_wifi_direct_offer();
            log(app, "warn", format!("Wi-Fi Direct unavailable: {err}"));
        }
    }
}

fn start_access_point(
    app: &AppHandle,
    offer: &airloom_core::WifiDirectOffer,
) -> Result<TcpListener, String> {
    let publisher = WiFiDirectAdvertisementPublisher::new().map_err(|err| err.to_string())?;
    let advertisement = publisher.Advertisement().map_err(|err| err.to_string())?;
    let legacy = advertisement.LegacySettings().map_err(|err| err.to_string())?;
    legacy.SetIsEnabled(true).map_err(|err| err.to_string())?;
    legacy
        .SetSsid(&HSTRING::from(&offer.ssid))
        .map_err(|err| err.to_string())?;
    let credential = PasswordCredential::new().map_err(|err| err.to_string())?;
    credential
        .SetPassword(&HSTRING::from(&offer.passphrase))
        .map_err(|err| err.to_string())?;
    legacy
        .SetPassphrase(&credential)
        .map_err(|err| err.to_string())?;
    publisher.Start().map_err(|err| err.to_string())?;

    let listener = TcpListener::bind(("0.0.0.0", offer.port))
        .map_err(|err| format!("listen {}: {err}", offer.port))?;
    listener
        .set_nonblocking(true)
        .map_err(|err| err.to_string())?;
    let worker = listener.try_clone().map_err(|err| err.to_string())?;
    *nearby().wfd.lock().unwrap() = Some(publisher);

    let expected = offer.token.clone().into_bytes();
    let app = app.clone();
    std::thread::spawn(move || {
        loop {
            match worker.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).ok();
                    // A scanner may connect without sending the token. Bound
                    // the handshake so one stalled socket cannot block the AP.
                    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
                    let mut stream = stream;
                    // First frame is the one-time token. A wrong token gets a
                    // closed socket; the access point itself stays up.
                    let mut header = vec![0u8; expected.len()];
                    use std::io::{Read, Write};
                    let ok = stream.read_exact(&mut header).is_ok() && header == expected;
                    if !ok {
                        continue;
                    }
                    stream.set_read_timeout(None).ok();
                    let _ = stream.write_all(b"AIRLOOM-WFD/1\n");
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
                    std::thread::sleep(Duration::from_millis(250));
                }
                Err(_) => break,
            }
            // The listener is dropped when the watchdog stops the access point.
            if nearby().listener.lock().unwrap().is_none() {
                break;
            }
        }
    });
    Ok(listener)
}

fn spawn_watchdog(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let Some(core) = app.state::<AppState>().core() else {
                break;
            };
            if !core.wifi_direct_active() && !core.wifi_direct_starting() {
                stop_access_point();
                break;
            }
            let idle = nearby().last_activity.lock().unwrap().elapsed() >= WFD_IDLE;
            if idle {
                log(&app, "info", "Wi-Fi Direct idle for 30s, releasing");
                core.clear_wifi_direct_offer();
                core.set_wifi_direct_failed("idle timeout");
                stop_access_point();
                break;
            }
        }
    });
}

fn stop_access_point() {
    if let Some(publisher) = nearby().wfd.lock().unwrap().take() {
        let _ = publisher.Stop();
    }
    nearby().listener.lock().unwrap().take();
    if let Some(stream) = nearby().stream.lock().unwrap().take() {
        let _ = stream.shutdown(Shutdown::Both);
    }
    if let Some(app) = OWNER.get() {
        if let Some(core) = app.state::<AppState>().core() {
            core.wfd_detach();
        }
    }
}

/// Writes one encrypted WFD frame to the authenticated socket.
pub fn send_wfd_chunk(data: &[u8]) -> bool {
    use std::io::Write;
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

/// True when the Windows host exposes the BLE peripheral role.
pub fn peripheral_supported() -> bool {
    BluetoothAdapter::GetDefaultAsync()
        .ok()
        .and_then(|operation| operation.join().ok())
        .and_then(|adapter| adapter.IsPeripheralRoleSupported().ok())
        .unwrap_or(false)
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
                "adapter {address}, LE={}, peripheral={}",
                adapter.IsLowEnergySupported().unwrap_or(false),
                adapter.IsPeripheralRoleSupported().unwrap_or(false)
            )
        }
        None => "no Bluetooth adapter (off or absent)".into(),
    }
}
