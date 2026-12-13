// Temporary diagnostic: reports whether this PC can act as a BLE peripheral.
use windows::Devices::Bluetooth::BluetoothAdapter;

fn main() {
    match BluetoothAdapter::GetDefaultAsync().and_then(|op| op.join()) {
        Ok(adapter) => {
            println!(
                "address={:012X} le={} peripheral={} central={} classic={} advertisement_offload={}",
                adapter.BluetoothAddress().unwrap_or(0),
                adapter.IsLowEnergySupported().unwrap_or(false),
                adapter.IsPeripheralRoleSupported().unwrap_or(false),
                adapter.IsCentralRoleSupported().unwrap_or(false),
                adapter.IsClassicSupported().unwrap_or(false),
                adapter.IsAdvertisementOffloadSupported().unwrap_or(false),
            );
        }
        Err(err) => println!("no-bluetooth-adapter: {err}"),
    }
}
