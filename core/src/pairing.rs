//! Pairing: scannable payloads, one-time codes, and the persisted trust list.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use base64::Engine as _;
use hmac::{Hmac, Mac};
use iroh::EndpointId;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{CoreError, Result};
use crate::protocol::{now_ms, MAX_DEVICE_NAME};

/// Prefix carried inside the QR payload so scans can be recognized cheaply.
pub const PAYLOAD_PREFIX: &str = "airloom://pair/v1/";
/// Prefix of the v2 QR payload (QR only carries name + code; nothing else).
pub const PAYLOAD_PREFIX_V2: &str = "airloom://pair/v2/";
/// Default lifetime of a one-time pairing code.
pub const DEFAULT_CODE_TTL: Duration = Duration::from_secs(120);

/// Domain separation for the BLE pairing marker derived from the 6-digit code.
pub const PAIRING_MARKER_CONTEXT: &[u8] = b"AIRLOOM-PAIR-MARKER/1";
/// Number of HMAC bytes advertised as the BLE pairing marker.
pub const PAIRING_MARKER_BYTES: usize = 10;
/// Rotation window of the pairing marker (30 seconds).
pub const PAIRING_MARKER_WINDOW_MS: u64 = 30_000;
/// Version tag carried by the encrypted-socket bootstrap frame.
pub const BT_PAIR_VERSION: u8 = 1;

/// Payload encoded into the pairing QR code.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PairingPayload {
    pub version: u8,
    pub node_id: String,
    pub device_name: String,
    pub pair_code: String,
    pub relay_url: Option<String>,
    /// Live LAN addresses (`ip:port`) so pairing works with zero infrastructure.
    pub direct_addresses: Vec<String>,
    /// Classic-bluetooth MAC of the pairing host (`AA:BB:CC:DD:EE:FF`), so a
    /// scanning phone can bond the near-field link without discovery.
    pub bt_mac: Option<String>,
    pub generated_ms: u64,
}

impl PairingPayload {
    pub fn new(
        node_id: EndpointId,
        device_name: impl Into<String>,
        pair_code: impl Into<String>,
        relay_url: Option<String>,
    ) -> Self {
        Self {
            version: crate::protocol::PROTOCOL_VERSION,
            node_id: node_id.to_string(),
            device_name: device_name.into(),
            pair_code: pair_code.into(),
            relay_url,
            direct_addresses: Vec::new(),
            bt_mac: None,
            generated_ms: now_ms(),
        }
    }

    /// Attaches the endpoint's current direct addresses.
    pub fn with_direct_addresses(mut self, addrs: Vec<String>) -> Self {
        self.direct_addresses = addrs;
        self
    }

    /// Carries the pairing host's classic-bluetooth MAC in the QR payload.
    pub fn with_bt_mac(mut self, mac: Option<String>) -> Self {
        self.bt_mac = mac.filter(|m| !m.trim().is_empty());
        self
    }

    /// Sets a custom relay URL carried in the QR payload.
    pub fn with_relay_url(mut self, relay_url: Option<String>) -> Self {
        self.relay_url = relay_url;
        self
    }

    /// Validates the structural invariants of the payload.
    pub fn validate(&self) -> Result<()> {
        if self.version != crate::protocol::PROTOCOL_VERSION {
            return Err(CoreError::InvalidPayload(format!(
                "unsupported version {}",
                self.version
            )));
        }
        self.node_id
            .parse::<EndpointId>()
            .map_err(|e| CoreError::InvalidPayload(format!("bad node id: {e}")))?;
        let name = self.device_name.trim();
        if name.is_empty() || name.chars().count() > MAX_DEVICE_NAME {
            return Err(CoreError::InvalidPayload("bad device name".into()));
        }
        if !is_six_digit_code(&self.pair_code) {
            return Err(CoreError::InvalidPayload("bad pair code".into()));
        }
        for addr in &self.direct_addresses {
            addr.parse::<std::net::SocketAddr>().map_err(|e| {
                CoreError::InvalidPayload(format!("bad direct address {addr}: {e}"))
            })?;
        }
        if let Some(relay) = &self.relay_url {
            relay
                .parse::<iroh::RelayUrl>()
                .map_err(|e| CoreError::InvalidPayload(format!("bad relay url: {e}")))?;
        }
        Ok(())
    }

    /// `airloom://pair/v1/<base64url(json)>` — the exact string to draw as a QR.
    pub fn encode(&self) -> Result<String> {
        self.validate()?;
        let json = serde_json::to_vec(self)?;
        let data = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json);
        Ok(format!("{PAYLOAD_PREFIX}{data}"))
    }

    /// Parses a scanned payload, with or without the `airloom://` prefix.
    pub fn decode(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        let data = trimmed.strip_prefix(PAYLOAD_PREFIX).unwrap_or(trimmed);
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(data)
            .map_err(|e| CoreError::InvalidPayload(format!("base64: {e}")))?;
        let payload: Self = serde_json::from_slice(&bytes)
            .map_err(|e| CoreError::InvalidPayload(format!("json: {e}")))?;
        payload.validate()?;
        Ok(payload)
    }
}

/// Clamps a device name to what the protocol accepts (empty becomes "电脑").
fn normalize_device_name(name: &str) -> String {
    let clamped: String = name.trim().chars().take(MAX_DEVICE_NAME).collect();
    let clamped = clamped.trim();
    if clamped.is_empty() {
        "电脑".to_string()
    } else {
        clamped.to_string()
    }
}

/// HMAC-SHA256(code, `PAIRING_MARKER_CONTEXT || window_start_ms`), first 10 bytes.
pub fn pairing_marker(code: &str, window_start_ms: u64) -> [u8; PAIRING_MARKER_BYTES] {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(code.as_bytes()).expect("HMAC accepts keys of any length");
    mac.update(PAIRING_MARKER_CONTEXT);
    mac.update(&window_start_ms.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let mut marker = [0u8; PAIRING_MARKER_BYTES];
    marker.copy_from_slice(&digest[..PAIRING_MARKER_BYTES]);
    marker
}

/// Markers for the previous, current and next 30 s window.
pub fn pairing_marker_candidates(code: &str, now_ms: u64) -> Vec<[u8; PAIRING_MARKER_BYTES]> {
    let current = now_ms / PAIRING_MARKER_WINDOW_MS * PAIRING_MARKER_WINDOW_MS;
    let previous = current.saturating_sub(PAIRING_MARKER_WINDOW_MS);
    let next = current.saturating_add(PAIRING_MARKER_WINDOW_MS);
    vec![
        pairing_marker(code, previous),
        pairing_marker(code, current),
        pairing_marker(code, next),
    ]
}

/// Constant-time check of a 10-byte BLE marker against the code's windows.
pub fn pairing_marker_matches(code: &str, token: &[u8], now_ms: u64) -> bool {
    if token.len() != PAIRING_MARKER_BYTES {
        return false;
    }
    pairing_marker_candidates(code, now_ms)
        .iter()
        .any(|candidate| constant_time_eq(candidate, token))
}

/// v2 QR payload: the phone only needs the device name, code and expiry; the
/// rest of the pairing exchange happens on the OS-encrypted Bluetooth socket.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PairingScan {
    #[serde(rename = "v")]
    pub version: u8,
    pub name: String,
    pub code: String,
    #[serde(rename = "exp")]
    pub exp_ms: u64,
}

impl PairingScan {
    pub fn new(name: impl Into<String>, code: impl Into<String>, exp_ms: u64) -> Self {
        let name = name.into();
        Self {
            version: 2,
            name: normalize_device_name(&name),
            code: code.into(),
            exp_ms,
        }
    }

    /// Structural invariants of the v2 scan payload.
    pub fn validate(&self) -> Result<()> {
        if self.version != 2 {
            return Err(CoreError::InvalidPayload(format!(
                "unsupported pairing scan version {}",
                self.version
            )));
        }
        if !is_six_digit_code(&self.code) {
            return Err(CoreError::InvalidPayload("bad pair code".into()));
        }
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > MAX_DEVICE_NAME {
            return Err(CoreError::InvalidPayload("bad device name".into()));
        }
        if self.exp_ms == 0 {
            return Err(CoreError::InvalidPayload("missing expiry".into()));
        }
        Ok(())
    }

    /// `airloom://pair/v2/<base64url(json)>` — the exact string to draw as a QR.
    pub fn encode(&self) -> Result<String> {
        self.validate()?;
        let mut normalized = self.clone();
        normalized.name = normalize_device_name(&self.name);
        let json = serde_json::to_vec(&normalized)?;
        let data = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json);
        Ok(format!("{PAYLOAD_PREFIX_V2}{data}"))
    }

    /// Parses a v2 scan payload; v1 payloads are explicitly rejected.
    pub fn decode(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        if trimmed.starts_with(PAYLOAD_PREFIX) {
            return Err(CoreError::InvalidPayload(
                "v1 pairing payload is no longer supported".into(),
            ));
        }
        let Some(data) = trimmed.strip_prefix(PAYLOAD_PREFIX_V2) else {
            return Err(CoreError::InvalidPayload(
                "not an AirLoom v2 pairing code".into(),
            ));
        };
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(data)
            .map_err(|e| CoreError::InvalidPayload(format!("base64: {e}")))?;
        let mut scan: Self = serde_json::from_slice(&bytes)
            .map_err(|e| CoreError::InvalidPayload(format!("json: {e}")))?;
        scan.name = normalize_device_name(&scan.name);
        scan.validate()?;
        Ok(scan)
    }

    /// Expired once `now_ms` is more than 5 s past the advertised expiry.
    pub fn is_expired(&self, now_ms: u64) -> bool {
        now_ms > self.exp_ms.saturating_add(5_000)
    }
}

/// Plaintext bootstrap frames exchanged inside the OS-encrypted RFCOMM socket
/// (before the BtLink encrypted session is attached).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "t")]
pub enum BtPairFrame {
    #[serde(rename = "bt_pair")]
    Request {
        #[serde(default)]
        v: u8,
        #[serde(default)]
        code: String,
        #[serde(default)]
        node_id: String,
        #[serde(default)]
        device_name: String,
        #[serde(default)]
        relay_url: Option<String>,
        #[serde(default)]
        direct_addresses: Vec<String>,
    },
    #[serde(rename = "bt_pair_ok")]
    Ok {
        #[serde(default)]
        v: u8,
        #[serde(default)]
        code: String,
        #[serde(default)]
        node_id: String,
        #[serde(default)]
        device_name: String,
        #[serde(default)]
        relay_url: Option<String>,
        #[serde(default)]
        direct_addresses: Vec<String>,
    },
}

impl BtPairFrame {
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(self)?)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        Ok(serde_json::from_slice(bytes)?)
    }
}

pub fn is_six_digit_code(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())
}

fn random_code() -> String {
    let mut bytes = [0u8; 4];
    rand::rng().fill_bytes(&mut bytes);
    let value = u32::from_le_bytes(bytes) % 1_000_000;
    format!("{value:06}")
}

struct PendingCode {
    code: String,
    expires_ms: u64,
}

/// Holds at most one live one-time pairing code.
#[derive(Default)]
pub struct PairingManager {
    pending: Mutex<Option<PendingCode>>,
}

impl PairingManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Issues (and replaces) the current one-time code.
    pub fn issue(&self, ttl: Duration) -> String {
        let code = random_code();
        let expires_ms = now_ms().saturating_add(ttl.as_millis() as u64);
        *self.lock() = Some(PendingCode {
            code: code.clone(),
            expires_ms,
        });
        code
    }

    /// Returns the live code without consuming it, if not expired.
    pub fn current(&self) -> Option<String> {
        let guard = self.lock();
        guard
            .as_ref()
            .filter(|p| p.expires_ms > now_ms())
            .map(|p| p.code.clone())
    }

    /// Expiry (unix ms) of the pending code, even after it has expired.
    pub fn expires_ms(&self) -> Option<u64> {
        self.lock().as_ref().map(|p| p.expires_ms)
    }

    /// Validates a dialer-supplied code; a successful check consumes it.
    pub fn validate_and_consume(&self, code: &str) -> bool {
        let mut guard = self.lock();
        let valid = guard
            .as_ref()
            .map(|p| {
                p.expires_ms > now_ms() && constant_time_eq(p.code.as_bytes(), code.as_bytes())
            })
            .unwrap_or(false);
        if valid {
            *guard = None;
        }
        valid
    }

    pub fn clear(&self) {
        *self.lock() = None;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<PendingCode>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Constant-time byte comparison for short secrets.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// A peer that has completed pairing.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct TrustedPeer {
    pub node_id: String,
    pub device_name: String,
    pub paired_ms: u64,
    /// Classic Bluetooth MAC of this peer, learned on the PC side when the
    /// RFCOMM link is established. Lets later reconnects dial the real address
    /// even when the OS paired-device enumeration misses the phone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bt_mac: Option<String>,
    /// Last known iroh `ip:port` addresses for cold-start / offline-DNS reconnect.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub last_addrs: Vec<String>,
    /// Last known home relay URL for this peer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_relay: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct TrustFile {
    peers: BTreeMap<String, TrustedPeer>,
}

/// Persisted allow-list of paired public keys.
///
/// Pure-local: nothing is uploaded, the JSON lives in the app data directory.
pub struct TrustStore {
    path: Option<PathBuf>,
    peers: Mutex<BTreeMap<String, TrustedPeer>>,
}

impl TrustStore {
    /// Ephemeral store (tests, or before the host knows its data dir).
    pub fn in_memory() -> Self {
        Self {
            path: None,
            peers: Mutex::new(BTreeMap::new()),
        }
    }

    /// Loads the store from `path`, treating a missing file as empty.
    /// Never overwrites a corrupt or newer-schema file with an empty list:
    /// backs it up to `.bak` and logs the parse error first.
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let peers = if path.exists() {
            let bytes = std::fs::read(&path)?;
            match serde_json::from_slice::<TrustFile>(&bytes) {
                Ok(file) => file.peers,
                Err(primary_err) => {
                    if let Ok(map) = serde_json::from_slice::<BTreeMap<String, TrustedPeer>>(&bytes)
                    {
                        map
                    } else if let Ok(list) = serde_json::from_slice::<Vec<TrustedPeer>>(&bytes) {
                        list.into_iter()
                            .filter(|p| !p.node_id.is_empty())
                            .map(|p| (p.node_id.clone(), p))
                            .collect()
                    } else {
                        let bak = PathBuf::from(format!("{}.bak", path.display()));
                        if let Err(copy_err) = std::fs::copy(&path, &bak) {
                            crate::log_warn!(
                                "pairing",
                                "trusted_peers.json 反序列化失败（{primary_err}），且备份到 {} 失败：{copy_err}",
                                bak.display()
                            );
                        } else {
                            crate::log_warn!(
                                "pairing",
                                "trusted_peers.json 反序列化失败（{primary_err}），已备份原文件到 {}，保留原文件不覆盖",
                                bak.display()
                            );
                        }
                        BTreeMap::new()
                    }
                }
            }
        } else {
            BTreeMap::new()
        };
        Ok(Self {
            path: Some(path),
            peers: Mutex::new(peers),
        })
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn is_trusted(&self, node_id: &EndpointId) -> bool {
        let key = node_id.to_string();
        self.lock().contains_key(&key)
    }

    pub fn contains_str(&self, node_id: &str) -> bool {
        self.lock().contains_key(node_id)
    }

    /// Adds a peer and persists. Idempotent for a known peer (preserves bt_mac
    /// and paired_ms while refreshing device_name).
    pub fn add(&self, node_id: &EndpointId, device_name: impl Into<String>) -> Result<TrustedPeer> {
        let key = node_id.to_string();
        let name = device_name.into();
        let peer = {
            let mut peers = self.lock();
            let existing = peers.get(&key).cloned();
            let peer = TrustedPeer {
                node_id: key.clone(),
                device_name: name,
                paired_ms: existing.as_ref().map(|p| p.paired_ms).unwrap_or_else(now_ms),
                bt_mac: existing.as_ref().and_then(|p| p.bt_mac.clone()),
                last_addrs: existing
                    .as_ref()
                    .map(|p| p.last_addrs.clone())
                    .unwrap_or_default(),
                last_relay: existing.and_then(|p| p.last_relay),
            };
            peers.insert(key, peer.clone());
            peer
        };
        self.persist()?;
        Ok(peer)
    }

    /// Stores the classic Bluetooth address ("AA:BB:CC:DD:EE:FF") of a trusted
    /// peer. Returns false when the peer is unknown.
    pub fn set_bt_mac(&self, node_id: &EndpointId, mac: &str) -> bool {
        let mac = mac.trim().to_ascii_uppercase();
        if mac.is_empty() {
            return false;
        }
        let key = node_id.to_string();
        {
            let mut peers = self.lock();
            let Some(peer) = peers.get_mut(&key) else {
                return false;
            };
            if peer.bt_mac.as_deref() == Some(mac.as_str()) {
                return true;
            }
            peer.bt_mac = Some(mac);
        }
        let _ = self.persist();
        true
    }

    /// Updates the stored iroh reachability hints (`addrs`, `relay`) for a
    /// trusted peer so restarts and offline-DNS networks can dial immediately.
    pub fn set_reachability(
        &self,
        node_id: &EndpointId,
        addrs: Vec<String>,
        relay: Option<String>,
    ) -> bool {
        let key = node_id.to_string();
        let clean_addrs: Vec<String> = addrs
            .into_iter()
            .map(|a| a.trim().to_string())
            .filter(|a| !a.is_empty())
            .collect();
        let clean_relay = relay
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty());
        if clean_addrs.is_empty() && clean_relay.is_none() {
            return false;
        }
        let changed = {
            let mut peers = self.lock();
            let Some(peer) = peers.get_mut(&key) else {
                return false;
            };
            let mut updated = false;
            if !clean_addrs.is_empty() && peer.last_addrs != clean_addrs {
                peer.last_addrs = clean_addrs;
                updated = true;
            }
            if clean_relay.is_some() && peer.last_relay != clean_relay {
                peer.last_relay = clean_relay;
                updated = true;
            }
            updated
        };
        if changed {
            let _ = self.persist();
        }
        true
    }

    /// Updates the stored display name of an existing trusted peer.
    pub fn rename(&self, node_id: &EndpointId, device_name: &str) -> bool {
        let key = node_id.to_string();
        {
            let mut peers = self.lock();
            let Some(peer) = peers.get_mut(&key) else {
                return false;
            };
            if peer.device_name == device_name {
                return true;
            }
            peer.device_name = device_name.to_string();
        }
        let _ = self.persist();
        true
    }

    pub fn remove(&self, node_id: &EndpointId) -> Result<bool> {
        let removed = self.lock().remove(&node_id.to_string()).is_some();
        if removed {
            self.persist()?;
        }
        Ok(removed)
    }

    /// Removes every trusted peer (used by "forget all devices").
    pub fn clear(&self) -> Result<()> {
        self.lock().clear();
        self.persist()
    }

    pub fn peers(&self) -> Vec<TrustedPeer> {
        self.lock().values().cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    fn persist(&self) -> Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = TrustFile {
            peers: self.lock().clone(),
        };
        let bytes = serde_json::to_vec_pretty(&file)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, &bytes)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, TrustedPeer>> {
        self.peers.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Short human-readable digest of a node id for UI display.
pub fn short_id(node_id: &EndpointId) -> String {
    let text = node_id.to_string();
    text.chars().take(8).collect()
}

/// Fingerprint embedded in the trust list for out-of-band verification.
pub fn fingerprint(node_id: &EndpointId) -> String {
    let digest = sha2::Sha256::digest(node_id.to_string().as_bytes());
    hex::encode(&digest[..8])
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    fn endpoint_id() -> EndpointId {
        SecretKey::generate().public()
    }

    #[test]
    fn payload_roundtrip_and_prefix() {
        let node = endpoint_id();
        let payload = PairingPayload::new(node, "My Laptop", "123456", None);
        let encoded = payload.encode().unwrap();
        assert!(encoded.starts_with(PAYLOAD_PREFIX));
        let decoded = PairingPayload::decode(&encoded).unwrap();
        assert_eq!(decoded, payload);

        // Raw base64 (no prefix) is also accepted.
        let raw = encoded.strip_prefix(PAYLOAD_PREFIX).unwrap();
        assert_eq!(PairingPayload::decode(raw).unwrap(), payload);
    }

    #[test]
    fn payload_rejects_bad_fields() {
        let mut payload = PairingPayload::new(endpoint_id(), "Dev", "123456", None);
        payload.pair_code = "12ab56".into();
        assert!(payload.validate().is_err());
        payload.pair_code = "123456".into();
        payload.node_id = "not-a-key".into();
        assert!(payload.validate().is_err());
        payload.node_id = endpoint_id().to_string();
        payload.device_name = "   ".into();
        assert!(payload.validate().is_err());
        payload.device_name = "x".repeat(MAX_DEVICE_NAME + 1);
        assert!(payload.validate().is_err());
        assert!(PairingPayload::decode("garbage!!").is_err());
    }

    #[test]
    fn one_time_code_consumed_once() {
        let manager = PairingManager::new();
        let code = manager.issue(Duration::from_secs(60));
        assert_eq!(manager.current().as_deref(), Some(code.as_str()));
        assert!(manager.validate_and_consume(&code));
        assert!(!manager.validate_and_consume(&code));
        assert!(manager.current().is_none());
    }

    #[test]
    fn expired_code_is_rejected() {
        let manager = PairingManager::new();
        let code = manager.issue(Duration::from_millis(0));
        assert!(manager.current().is_none());
        assert!(!manager.validate_and_consume(&code));
    }

    #[test]
    fn wrong_code_does_not_consume() {
        let manager = PairingManager::new();
        let code = manager.issue(Duration::from_secs(60));
        assert!(!manager.validate_and_consume("000000"));
        assert!(manager.validate_and_consume(&code));
    }

    #[test]
    fn trust_store_persists_and_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trusted_peers.json");
        let node = endpoint_id();

        {
            let store = TrustStore::load(&path).unwrap();
            assert!(store.is_empty());
            store.add(&node, "Phone").unwrap();
            assert!(store.is_trusted(&node));
            assert_eq!(store.peers()[0].device_name, "Phone");
        }

        let reloaded = TrustStore::load(&path).unwrap();
        assert!(reloaded.is_trusted(&node));
        assert!(reloaded.remove(&node).unwrap());
        assert!(!reloaded.is_trusted(&node));
    }

    #[test]
    fn trust_store_preserves_bt_mac_on_readd_and_backs_up_corrupt_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trusted_peers.json");
        let node = endpoint_id();

        let store = TrustStore::load(&path).unwrap();
        store.add(&node, "Phone").unwrap();
        assert!(store.set_bt_mac(&node, "aa:bb:cc:dd:ee:ff"));
        // Re-adding on reconnect must keep bt_mac intact.
        let updated = store.add(&node, "Phone 2").unwrap();
        assert_eq!(updated.bt_mac.as_deref(), Some("AA:BB:CC:DD:EE:FF"));

        // Corrupt file must be backed up to .bak and never overwritten.
        let corrupt = dir.path().join("corrupt.json");
        std::fs::write(&corrupt, b"{not valid json").unwrap();
        let fallback = TrustStore::load(&corrupt).unwrap();
        assert!(fallback.is_empty());
        assert_eq!(
            std::fs::read(&corrupt).unwrap(),
            b"{not valid json",
            "original corrupt file must not be overwritten"
        );
        let bak = dir.path().join("corrupt.json.bak");
        assert!(bak.exists());
        assert_eq!(std::fs::read(&bak).unwrap(), b"{not valid json");
    }

    #[test]
    fn in_memory_trust_store_works() {
        let store = TrustStore::in_memory();
        let node = endpoint_id();
        assert!(!store.is_trusted(&node));
        store.add(&node, "Tablet").unwrap();
        assert!(store.is_trusted(&node));
        store.clear().unwrap();
        assert!(store.is_empty());
    }

    #[test]
    fn fingerprint_and_short_id() {
        let node = endpoint_id();
        assert_eq!(short_id(&node).len(), 8);
        assert_eq!(fingerprint(&node).len(), 16);
    }

    #[test]
    fn pairing_marker_deterministic_and_windowed() {
        let now = 1_500_000u64;
        let window = 1_500_000 / PAIRING_MARKER_WINDOW_MS * PAIRING_MARKER_WINDOW_MS;
        let marker = pairing_marker("123456", window);
        assert_eq!(marker.len(), PAIRING_MARKER_BYTES);
        assert_eq!(marker, pairing_marker("123456", window));
        assert_ne!(marker, pairing_marker("654321", window));

        // Matches the previous, current and next window.
        for offset in [-1i64, 0, 1] {
            let start = if offset < 0 {
                window.saturating_sub(PAIRING_MARKER_WINDOW_MS)
            } else {
                window + offset as u64 * PAIRING_MARKER_WINDOW_MS
            };
            assert!(pairing_marker_matches(
                "123456",
                &pairing_marker("123456", start),
                now
            ));
        }
        // Two windows apart (or the other direction) fails.
        assert!(!pairing_marker_matches(
            "123456",
            &pairing_marker("123456", window + 2 * PAIRING_MARKER_WINDOW_MS),
            now
        ));
        assert!(!pairing_marker_matches(
            "123456",
            &pairing_marker("123456", window.saturating_sub(2 * PAIRING_MARKER_WINDOW_MS)),
            now
        ));
        // Wrong code and wrong length fail.
        assert!(!pairing_marker_matches(
            "123456",
            &pairing_marker("654321", window),
            now
        ));
        assert!(!pairing_marker_matches("123456", &[], now));
        assert!(!pairing_marker_matches("123456", &[0u8; 9], now));
        assert!(!pairing_marker_matches("123456", &[0u8; 11], now));
    }

    #[test]
    fn pairing_marker_candidates_cover_adjacent_windows() {
        let now = 1_500_000u64;
        let candidates = pairing_marker_candidates("123456", now);
        assert_eq!(candidates.len(), 3);
        assert!(candidates.contains(&pairing_marker("123456", 1_500_000 / 30_000 * 30_000)));
        assert!(pairing_marker_matches("123456", &candidates[0], now));
        assert!(pairing_marker_matches("123456", &candidates[1], now));
        assert!(pairing_marker_matches("123456", &candidates[2], now));
    }

    #[test]
    fn pairing_scan_v2_roundtrip_and_prefix() {
        let exp = 1_900_000_000_000u64;
        let scan = PairingScan::new("My Laptop", "123456", exp);
        let encoded = scan.encode().unwrap();
        assert!(encoded.starts_with("airloom://pair/v2/"));
        let decoded = PairingScan::decode(&format!("  {encoded}\n")).unwrap();
        assert_eq!(decoded, scan);
        assert_eq!(decoded.version, 2);
        assert_eq!(decoded.code, "123456");
        assert_eq!(decoded.name, "My Laptop");
        assert_eq!(decoded.exp_ms, exp);

        // JSON field names are {"v":2,"name":...,"code":...,"exp":...}.
        let data = encoded.strip_prefix("airloom://pair/v2/").unwrap();
        let json = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(data)
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&json).unwrap();
        assert_eq!(value["v"], 2);
        assert_eq!(value["code"], "123456");
        assert_eq!(value["name"], "My Laptop");
        assert_eq!(value["exp"], exp);

        // v1 prefixes and non-v2 strings are explicitly rejected.
        let v1 = PairingPayload::new(endpoint_id(), "Dev", "123456", None)
            .encode()
            .unwrap();
        assert!(v1.starts_with("airloom://pair/v1/"));
        let err = PairingScan::decode(&v1).unwrap_err().to_string();
        assert!(err.contains("v1 pairing payload is no longer supported"));
        let err = PairingScan::decode("garbage").unwrap_err().to_string();
        assert!(err.contains("not an AirLoom v2 pairing code"));

        // Non-digit codes are rejected.
        assert!(PairingScan::new("Phone", "12ab56", exp).validate().is_err());
        assert!(PairingScan::new("Phone", "123456", exp).validate().is_ok());

        // Empty names fall back to "电脑"; long names are clamped.
        assert_eq!(PairingScan::new("   ", "123456", exp).name, "电脑");
        let long = "x".repeat(MAX_DEVICE_NAME + 10);
        assert_eq!(
            PairingScan::new(&long, "123456", exp).name.chars().count(),
            MAX_DEVICE_NAME
        );
    }

    #[test]
    fn pairing_scan_expiry_boundary() {
        let scan = PairingScan::new("Phone", "123456", 10_000);
        assert!(!scan.is_expired(10_000));
        assert!(!scan.is_expired(15_000));
        assert!(scan.is_expired(15_001));
        assert!(!PairingScan::new("Phone", "123456", 0).validate().is_ok());
    }

    #[test]
    fn bt_pair_frame_roundtrip() {
        let request = BtPairFrame::Request {
            v: BT_PAIR_VERSION,
            code: "123456".into(),
            node_id: "node-a".into(),
            device_name: "Laptop".into(),
            relay_url: Some("https://relay.example".into()),
            direct_addresses: vec!["192.168.1.2:4000".into()],
        };
        let bytes = request.to_bytes().unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["t"], "bt_pair");
        assert_eq!(BtPairFrame::from_bytes(&bytes).unwrap(), request);

        let reply = BtPairFrame::Ok {
            v: BT_PAIR_VERSION,
            code: "123456".into(),
            node_id: "node-b".into(),
            device_name: "Phone".into(),
            relay_url: None,
            direct_addresses: vec![],
        };
        let bytes = reply.to_bytes().unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["t"], "bt_pair_ok");
        assert_eq!(BtPairFrame::from_bytes(&bytes).unwrap(), reply);

        assert!(BtPairFrame::from_bytes(b"not json").is_err());
    }

    #[test]
    fn trust_store_rename_updates_existing_peer() {
        let store = TrustStore::in_memory();
        let node = endpoint_id();
        let other = endpoint_id();
        assert!(!store.rename(&node, "Nope"));
        store.add(&node, "Phone").unwrap();
        assert!(store.rename(&node, "New Phone"));
        assert_eq!(store.peers()[0].device_name, "New Phone");
        assert!(!store.rename(&other, "Other"));
        assert_eq!(store.peers().len(), 1);
    }
}
