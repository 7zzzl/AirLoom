//! Local sanity check: listen for AirLoom's BLE service advertisement.
//!
//! Run the desktop app first, then:
//!   cargo run --manifest-path desktop/src-tauri/Cargo.toml --example ble_scan
use std::time::{Duration, Instant};

use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
    BluetoothLEScanningMode,
};
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::DataReader;

const SERVICE_UUID_LE: [u8; 16] = [
    0x10, 0x2a, 0x1d, 0x8f, 0x4b, 0x7c, 0x0a, 0x4e, 0x9b, 0x11, 0x6f, 0x0d, 0x5c, 0x2a, 0x3e,
    0x71,
];

fn main() -> windows::core::Result<()> {
    let watcher = BluetoothLEAdvertisementWatcher::new()?;
    watcher.SetScanningMode(BluetoothLEScanningMode::Active)?;
    watcher.Received(&TypedEventHandler::<
        BluetoothLEAdvertisementWatcher,
        BluetoothLEAdvertisementReceivedEventArgs,
    >::new(|_, args| {
        let Some(args) = args.as_ref() else {
            return Ok(());
        };
        let Ok(advertisement) = args.Advertisement() else {
            return Ok(());
        };
        let Ok(sections) = advertisement.DataSections() else {
            return Ok(());
        };
        for section in sections {
            if section.DataType().unwrap_or(0) != 0x16 {
                continue;
            }
            let Ok(buffer) = section.Data() else {
                continue;
            };
            let Ok(reader) = DataReader::FromBuffer(&buffer) else {
                continue;
            };
            let mut bytes = vec![0u8; reader.UnconsumedBufferLength().unwrap_or(0) as usize];
            if reader.ReadBytes(&mut bytes).is_err() || bytes.len() < 16 {
                continue;
            }
            if bytes[..16] == SERVICE_UUID_LE {
                println!(
                    "FOUND AirLoom peripheral address={:012X} rssi={} badge={:02X?}",
                    args.BluetoothAddress().unwrap_or(0),
                    args.RawSignalStrengthInDBm().unwrap_or(0),
                    &bytes[16..]
                );
            } else {
                println!(
                    "service-data from {:012X}: {:02X?}",
                    args.BluetoothAddress().unwrap_or(0),
                    &bytes[..16]
                );
            }
        }
        Ok(())
    }))?;
    watcher.Start()?;
    println!("scanning 10s for AirLoom GATT service...");
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
    watcher.Stop()?;
    Ok(())
}
