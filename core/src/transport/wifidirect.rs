//! On-demand Wi-Fi Direct session credentials.
//!
//! Credentials are generated per session, pushed over the already-encrypted BLE
//! control link, and expire quickly. They are never persisted or reused.

use std::net::IpAddr;
use std::time::{SystemTime, UNIX_EPOCH};

use rand::RngCore;
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};

/// Default credential lifetime.
pub const WIFI_DIRECT_OFFER_TTL_MS: u64 = 120_000;
const PASS_CHARSET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";

/// One ephemeral Wi-Fi Direct offer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WifiDirectOffer {
    /// SSID published by `WiFiDirectAdvertisementPublisher` / `WifiP2pConfig`.
    pub ssid: String,
    /// WPA2 passphrase, 8–63 printable characters.
    pub passphrase: String,
    /// Host address on the direct link.
    pub host_ip: String,
    /// TCP data port on the direct link.
    pub port: u16,
    /// One-time bearer token checked at the first data-frame header.
    pub token: String,
    /// Wall-clock expiry, milliseconds since the Unix epoch.
    pub expires_ms: u64,
    /// Host WLAN operating frequency in MHz (e.g. 2437 or 5180); 0 if unknown.
    #[serde(default)]
    pub frequency_mhz: u32,
    /// Host SoftAP / Wi-Fi Direct virtual interface BSSID (MAC), if verified.
    #[serde(default)]
    pub bssid: Option<String>,
}

impl WifiDirectOffer {
    /// Generate a fresh random offer. `host_ip` is validated as an IP literal.
    pub fn generate(host_ip: impl Into<String>, port: u16) -> Result<Self> {
        let host_ip = host_ip.into();
        let ip: IpAddr = host_ip
            .parse()
            .map_err(|_| CoreError::protocol("Wi-Fi Direct host IP is invalid"))?;
        if ip.is_unspecified() || ip.is_multicast() {
            return Err(CoreError::protocol("Wi-Fi Direct host IP is not unicast"));
        }
        if port == 0 {
            return Err(CoreError::protocol("Wi-Fi Direct data port is zero"));
        }
        Ok(Self {
            ssid: format!("DIRECT-AL-{}", random_hex(3)),
            passphrase: random_passphrase(32),
            host_ip,
            port,
            token: random_hex(32),
            expires_ms: now_ms() + WIFI_DIRECT_OFFER_TTL_MS,
            frequency_mhz: 0,
            bssid: None,
        })
    }

    pub fn with_frequency_mhz(mut self, frequency_mhz: u32) -> Self {
        self.frequency_mhz = frequency_mhz;
        self
    }

    pub fn with_bssid(mut self, bssid: Option<String>) -> Self {
        self.bssid = bssid;
        self
    }

    pub fn validate(&self, now_ms: u64) -> Result<()> {
        if !(1..=32).contains(&self.ssid.len()) {
            return Err(CoreError::protocol("Wi-Fi Direct SSID length is invalid"));
        }
        if !(8..=63).contains(&self.passphrase.len()) {
            return Err(CoreError::protocol(
                "Wi-Fi Direct passphrase length is invalid",
            ));
        }
        if !self.passphrase.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
            return Err(CoreError::protocol(
                "Wi-Fi Direct passphrase has invalid bytes",
            ));
        }
        if self.host_ip.parse::<IpAddr>().is_err() {
            return Err(CoreError::protocol("Wi-Fi Direct host IP is invalid"));
        }
        if self.port == 0 {
            return Err(CoreError::protocol("Wi-Fi Direct data port is zero"));
        }
        if self.token.len() < 32 {
            return Err(CoreError::protocol("Wi-Fi Direct token is too short"));
        }
        if self.is_expired(now_ms) {
            return Err(CoreError::protocol("Wi-Fi Direct offer expired"));
        }
        Ok(())
    }

    pub fn is_expired(&self, now_ms: u64) -> bool {
        now_ms >= self.expires_ms
    }
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

fn random_passphrase(len: usize) -> String {
    let mut rng = rand::rng();
    let mut out = String::with_capacity(len);
    for _ in 0..len {
        let idx = (rng.next_u32() as usize) % PASS_CHARSET.len();
        out.push(PASS_CHARSET[idx] as char);
    }
    out
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_unique_offers() {
        let a = WifiDirectOffer::generate("192.168.49.1", 45678).unwrap();
        let b = WifiDirectOffer::generate("192.168.49.1", 45678).unwrap();
        assert!(a.ssid.starts_with("DIRECT-AL-"));
        assert_eq!(a.passphrase.len(), 32);
        assert_eq!(a.token.len(), 64);
        assert_ne!(a.ssid, b.ssid);
        assert_ne!(a.token, b.token);
        a.validate(now_ms()).unwrap();
    }

    #[test]
    fn rejects_bad_credentials_and_expiry() {
        let mut offer = WifiDirectOffer::generate("192.168.49.1", 45678).unwrap();
        offer.port = 0;
        assert!(offer.validate(now_ms()).is_err());
        let mut offer = WifiDirectOffer::generate("192.168.49.1", 45678).unwrap();
        offer.passphrase = "short".into();
        assert!(offer.validate(now_ms()).is_err());
        let offer = WifiDirectOffer::generate("192.168.49.1", 45678).unwrap();
        assert!(offer.validate(offer.expires_ms).is_err());
    }

    #[test]
    fn rejects_invalid_host_ip() {
        assert!(WifiDirectOffer::generate("not-an-ip", 45678).is_err());
        assert!(WifiDirectOffer::generate("0.0.0.0", 45678).is_err());
    }
}
