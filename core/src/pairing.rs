//! Pairing: scannable payloads, one-time codes, and the persisted trust list.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use base64::Engine as _;
use iroh::EndpointId;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Digest;

use crate::error::{CoreError, Result};
use crate::protocol::{now_ms, MAX_DEVICE_NAME};

/// Prefix carried inside the QR payload so scans can be recognized cheaply.
pub const PAYLOAD_PREFIX: &str = "airloom://pair/v1/";
/// Default lifetime of a one-time pairing code.
pub const DEFAULT_CODE_TTL: Duration = Duration::from_secs(120);

/// Payload encoded into the pairing QR code.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PairingPayload {
    pub version: u8,
    pub node_id: String,
    pub device_name: String,
    pub pair_code: String,
    #[serde(default)]
    pub relay_url: Option<String>,
    /// Live LAN addresses (`ip:port`) so pairing works with zero infrastructure.
    #[serde(default)]
    pub direct_addresses: Vec<String>,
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
            generated_ms: now_ms(),
        }
    }

    /// Attaches the endpoint's current direct addresses.
    pub fn with_direct_addresses(mut self, addrs: Vec<String>) -> Self {
        self.direct_addresses = addrs;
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
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrustedPeer {
    pub node_id: String,
    pub device_name: String,
    pub paired_ms: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct TrustFile {
    #[serde(default)]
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
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let peers = if path.exists() {
            let bytes = std::fs::read(&path)?;
            let file: TrustFile = serde_json::from_slice(&bytes)
                .map_err(|e| CoreError::Pairing(format!("trust store {}: {e}", path.display())))?;
            file.peers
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

    /// Adds a peer and persists. Idempotent for a known peer (name refreshed).
    pub fn add(&self, node_id: &EndpointId, device_name: impl Into<String>) -> Result<TrustedPeer> {
        let peer = TrustedPeer {
            node_id: node_id.to_string(),
            device_name: device_name.into(),
            paired_ms: now_ms(),
        };
        self.lock().insert(peer.node_id.clone(), peer.clone());
        self.persist()?;
        Ok(peer)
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
}
