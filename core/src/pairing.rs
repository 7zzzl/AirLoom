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

/// Number of random bytes in the short-lived BLE pairing discovery marker.
/// The marker is a high-entropy session identifier, never a keyed hash of the
/// 6-digit code, so capturing an advertisement cannot enable offline guessing.
pub const PAIRING_MARKER_BYTES: usize = 10;
/// Failed online pairing attempts allowed per issued code before it is destroyed.
pub const MAX_PAIRING_FAILURES: u32 = 5;
/// First backoff after an incorrect online pairing attempt.
pub const PAIRING_BACKOFF_BASE_MS: u64 = 500;
/// Upper bound of the exponential pairing-attempt backoff.
pub const PAIRING_BACKOFF_MAX_MS: u64 = 30_000;
/// The first aggregate failure is contained by that peer's own backoff only.
/// The shared global backoff starts from the second aggregate failure, so one
/// mistyped or stranger attempt cannot immediately delay the legitimate user.
pub const PAIRING_GLOBAL_BACKOFF_GRACE_FAILURES: u32 = 1;
/// How long a successfully consumed pairing round remains available for the
/// short Bluetooth discovery follow-up. It is never accepted as a credential.
pub const PAIRING_SESSION_TTL_MS: u64 = 120_000;
/// Keep per-peer failure history bounded in memory; stale entries are pruned.
const FAILURE_PEER_MEMORY_MS: u64 = 10 * 60 * 1000;
const MAX_TRACKED_FAILURE_PEERS: usize = 256;
/// Version tag carried by the bootstrap frame inside the bonded RFCOMM socket.
/// Version 2 replaces code-derived BLE markers with random discovery markers.
pub const BT_PAIR_VERSION: u8 = 2;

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
    /// Dedicated LAN TCP endpoints (`ip:port`) for the always-on LAN link.
    pub lan_addrs: Vec<String>,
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
            lan_addrs: Vec::new(),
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

    /// Carries the pairing host's dedicated LAN TCP endpoints.
    pub fn with_lan_addrs(mut self, addrs: Vec<String>) -> Self {
        self.lan_addrs = addrs;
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
        for addr in &self.lan_addrs {
            addr.parse::<std::net::SocketAddr>()
                .map_err(|e| CoreError::InvalidPayload(format!("bad LAN address {addr}: {e}")))?;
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

/// Generates a fresh random BLE pairing marker. It is independent of the code:
/// even a full advertisement capture leaves no offline-verifiable material.
pub fn random_pairing_marker() -> [u8; PAIRING_MARKER_BYTES] {
    loop {
        let mut marker = [0u8; PAIRING_MARKER_BYTES];
        rand::rng().fill_bytes(&mut marker);
        if marker.iter().any(|b| *b != 0) {
            return marker;
        }
    }
}

/// Structural check for a discovery marker. This deliberately does not prove
/// knowledge of the pairing code; only the rate-limited online handshake does.
pub fn valid_pairing_marker(token: &[u8]) -> bool {
    token.len() == PAIRING_MARKER_BYTES && token.iter().any(|b| *b != 0)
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
    /// PC -> phone: a fresh random challenge plus the PC's connection metadata.
    /// The short code is deliberately absent and never crosses the socket.
    #[serde(rename = "bt_pair")]
    Request {
        #[serde(default)]
        v: u8,
        #[serde(default)]
        challenge: String,
        #[serde(default)]
        node_id: String,
        #[serde(default)]
        device_name: String,
        #[serde(default)]
        relay_url: Option<String>,
        #[serde(default)]
        direct_addresses: Vec<String>,
        #[serde(default)]
        lan_addrs: Vec<String>,
    },
    /// Phone -> PC: proof that the phone knows the code for this challenge.
    #[serde(rename = "bt_pair_proof")]
    Proof {
        #[serde(default)]
        v: u8,
        #[serde(default)]
        challenge: String,
        #[serde(default)]
        proof: String,
        #[serde(default)]
        node_id: String,
        #[serde(default)]
        device_name: String,
        #[serde(default)]
        relay_url: Option<String>,
        #[serde(default)]
        direct_addresses: Vec<String>,
        #[serde(default)]
        lan_addrs: Vec<String>,
    },
    /// PC -> phone: host-role proof so the phone can authenticate the PC
    /// before either side adds the other to its trust store.
    #[serde(rename = "bt_pair_confirm")]
    Confirm {
        #[serde(default)]
        v: u8,
        #[serde(default)]
        challenge: String,
        #[serde(default)]
        proof: String,
        #[serde(default)]
        node_id: String,
        #[serde(default)]
        device_name: String,
        #[serde(default)]
        relay_url: Option<String>,
        #[serde(default)]
        direct_addresses: Vec<String>,
        #[serde(default)]
        lan_addrs: Vec<String>,
    },
}

/// Number of random bytes in a Bluetooth pairing challenge.
pub const BT_PAIR_CHALLENGE_BYTES: usize = 32;
/// Domain separator for the code-keyed Bluetooth proof.
const BT_PAIR_PROOF_DOMAIN: &[u8] = b"airloom/bt-pair-proof/v2";
pub const BT_PAIR_ROLE_HOST: &str = "host";
pub const BT_PAIR_ROLE_PHONE: &str = "phone";

/// Parse a 64-character lowercase hex challenge into 32 bytes.
pub fn parse_bt_pair_challenge(challenge_hex: &str) -> Result<[u8; BT_PAIR_CHALLENGE_BYTES]> {
    if challenge_hex.len() != BT_PAIR_CHALLENGE_BYTES * 2
        || !challenge_hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(CoreError::InvalidPayload(
            "Bluetooth pairing challenge must be 64 lowercase hex characters".into(),
        ));
    }
    let decoded = hex::decode(challenge_hex)
        .map_err(|_| CoreError::InvalidPayload("invalid Bluetooth pairing challenge".into()))?;
    let mut challenge = [0u8; BT_PAIR_CHALLENGE_BYTES];
    challenge.copy_from_slice(&decoded);
    Ok(challenge)
}

fn bt_pair_proof_bytes(
    code: &str,
    role: &str,
    challenge: &[u8; BT_PAIR_CHALLENGE_BYTES],
    host_id: &str,
    phone_id: &str,
) -> Result<[u8; 32]> {
    if !is_six_digit_code(code) || !matches!(role, BT_PAIR_ROLE_HOST | BT_PAIR_ROLE_PHONE) {
        return Err(CoreError::InvalidPayload(
            "invalid Bluetooth pairing proof inputs".into(),
        ));
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(code.as_bytes())
        .map_err(|_| CoreError::InvalidPayload("invalid Bluetooth pairing proof key".into()))?;
    // Length-delimited fields make the role, challenge and both endpoint ids
    // unambiguous even if an id ever contains separator-like characters.
    mac.update(BT_PAIR_PROOF_DOMAIN);
    for field in [
        role.as_bytes(),
        challenge.as_slice(),
        host_id.as_bytes(),
        phone_id.as_bytes(),
    ] {
        mac.update(&(field.len() as u32).to_be_bytes());
        mac.update(field);
    }
    let tag = mac.finalize().into_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(&tag);
    Ok(out)
}

/// HMAC-SHA256 over the domain-separated role, challenge and both canonical
/// node ids, keyed by the six-digit code. `host_id` and `phone_id` must be the
/// canonical parsed endpoint id strings from the caller.
pub fn bt_pair_proof_hex(
    code: &str,
    role: &str,
    challenge_hex: &str,
    host_id: &str,
    phone_id: &str,
) -> Result<String> {
    let challenge = parse_bt_pair_challenge(challenge_hex)?;
    let proof = bt_pair_proof_bytes(code, role, &challenge, host_id, phone_id)?;
    Ok(hex::encode(proof))
}

/// Constant-time verification of a lowercase hex proof. Any malformed input is
/// simply a non-match; the caller records it in the pairing failure limiter.
pub fn verify_bt_pair_proof(
    code: &str,
    role: &str,
    challenge_hex: &str,
    host_id: &str,
    phone_id: &str,
    proof_hex: &str,
) -> bool {
    if proof_hex.len() != 64
        || !proof_hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return false;
    }
    match bt_pair_proof_hex(code, role, challenge_hex, host_id, phone_id) {
        Ok(expected) => constant_time_eq(proof_hex.as_bytes(), expected.as_bytes()),
        Err(_) => false,
    }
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
    /// Random discovery marker for this round (advertised by the phone side).
    marker: [u8; PAIRING_MARKER_BYTES],
    expires_ms: u64,
}

/// Outcome of one online pairing-code verification attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingVerdict {
    /// Correct code: the pending code is consumed and the short discovery
    /// session starts its TTL countdown.
    Accepted,
    /// Wrong code. `destroyed` is true when this failure hit the limit and
    /// invalidated the pending code; `retry_after_ms` is the backoff that was
    /// recorded for both the peer and globally.
    Invalid {
        destroyed: bool,
        retry_after_ms: u64,
    },
    /// A previous failure's per-peer or global backoff has not elapsed. This
    /// attempt was rejected without checking the code or extending the lock.
    Backoff { retry_after_ms: u64 },
    /// The pending code's TTL elapsed and it has been cleared.
    Expired,
    /// No live pairing code exists (never issued, already consumed, or destroyed
    /// by repeated failures).
    NoPending,
}

impl PairingVerdict {
    pub fn is_accepted(self) -> bool {
        matches!(self, Self::Accepted)
    }
}

#[derive(Default)]
struct FailureWindow {
    failures: u32,
    blocked_until_ms: u64,
    last_failure_ms: u64,
}

impl FailureWindow {
    fn backoff_ms(failures: u32) -> u64 {
        if failures == 0 {
            return 0;
        }
        let shift = failures.saturating_sub(1).min(20);
        PAIRING_BACKOFF_BASE_MS
            .saturating_mul(1u64 << shift)
            .min(PAIRING_BACKOFF_MAX_MS)
    }

    fn record_failure(&mut self, now: u64, grace_failures: u32) -> u64 {
        self.failures = self.failures.saturating_add(1);
        let delay = if self.failures > grace_failures {
            Self::backoff_ms(self.failures)
        } else {
            0
        };
        self.blocked_until_ms = now.saturating_add(delay);
        self.last_failure_ms = now;
        delay
    }

    fn retry_after_ms(&self, now: u64) -> u64 {
        if self.failures == 0 {
            return 0;
        }
        self.blocked_until_ms.saturating_sub(now)
    }
}

/// Consecutive-failure guard shared by every online code-verification entry
/// (iroh handshake, PC RFCOMM accept, phone RFCOMM answer). The global window
/// stops a distributed attacker from rotating identities; the per-peer window
/// additionally slows one peer even while other peers remain under the limit.
#[derive(Default)]
struct AttemptLimiter {
    global: FailureWindow,
    peers: BTreeMap<String, FailureWindow>,
}

impl AttemptLimiter {
    fn retry_after_ms(&self, peer: &str, now: u64) -> u64 {
        let global = self.global.retry_after_ms(now);
        let peer = self
            .peers
            .get(peer)
            .map(|window| window.retry_after_ms(now))
            .unwrap_or(0);
        global.max(peer)
    }

    fn record_failure(&mut self, peer: &str, now: u64) -> (bool, u64) {
        self.peers.retain(|_, window| {
            window.failures > 0
                && now.saturating_sub(window.last_failure_ms) < FAILURE_PEER_MEMORY_MS
        });
        let global_delay = self
            .global
            .record_failure(now, PAIRING_GLOBAL_BACKOFF_GRACE_FAILURES);
        if !self.peers.contains_key(peer) && self.peers.len() >= MAX_TRACKED_FAILURE_PEERS {
            if let Some(oldest) = self
                .peers
                .iter()
                .min_by_key(|(_, window)| window.last_failure_ms)
                .map(|(key, _)| key.clone())
            {
                self.peers.remove(&oldest);
            }
        }
        let peer = self.peers.entry(peer.to_string()).or_default();
        let peer_delay = peer.record_failure(now, 0);
        let destroyed =
            self.global.failures >= MAX_PAIRING_FAILURES || peer.failures >= MAX_PAIRING_FAILURES;
        (destroyed, global_delay.max(peer_delay))
    }

    fn record_success(&mut self) {
        self.global = FailureWindow::default();
        self.peers.clear();
    }

    fn reset(&mut self) {
        self.global = FailureWindow::default();
        self.peers.clear();
    }
}

/// Hash unexpectedly long/untrusted peer identifiers so the bound map cannot be
/// filled with huge keys. Normal peer keys are NodeId strings or BT addresses.
fn normalize_peer_key(peer: &str) -> String {
    let trimmed = peer.trim();
    if trimmed.is_empty() {
        return "unknown".into();
    }
    if trimmed.len() > 128 {
        let digest = Sha256::digest(trimmed.as_bytes());
        format!("h:{}", hex::encode(&digest[..16]))
    } else {
        trimmed.to_ascii_lowercase()
    }
}

#[derive(Default)]
struct PairingState {
    pending: Option<PendingCode>,
    /// Expiry of the post-success discovery window. It carries no code and can
    /// never authorize a handshake; only `pending` is a credential.
    session_expires_ms: Option<u64>,
    limiter: AttemptLimiter,
}

impl PairingState {
    /// Clears an expired pending code and its failure history. Returns false if
    /// the pending code is still live or absent.
    fn expire_pending_if_needed(&mut self, now: u64) -> bool {
        let expired = self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.expires_ms <= now);
        if expired {
            self.pending = None;
            self.limiter.reset();
        }
        expired
    }

    fn has_live_marker_window(&mut self, now: u64) -> bool {
        self.expire_pending_if_needed(now);
        if self.pending.is_some() {
            return true;
        }
        match self.session_expires_ms {
            Some(expiry) if now < expiry => true,
            Some(_) => {
                self.session_expires_ms = None;
                false
            }
            None => false,
        }
    }
}

/// Holds at most one live one-time pairing code and enforces online throttling.
///
/// Every successful verification consumes the pending code and starts a short
/// discovery window (TTL-bounded) so the PC can still accept the phone's random
/// BLE pairing marker while the OS `PairAsync` prompt is open. The marker no
/// longer depends on the code and the session can never authorize a handshake.
/// The same state machine is used in reverse on the phone for the PC's RFCOMM
/// `bt_pair` code check.
#[derive(Default)]
pub struct PairingManager {
    state: Mutex<PairingState>,
}

impl PairingManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Issues (and replaces) the current one-time code. Failure counters and
    /// backoff survive reissue so refreshing a code cannot reset an attacker's
    /// budget; `clear`/`clear_session` are the explicit cancel paths.
    pub fn issue(&self, ttl: Duration) -> String {
        let now = now_ms();
        let code = random_code();
        let mut state = self.lock();
        state.expire_pending_if_needed(now);
        state.pending = Some(PendingCode {
            code: code.clone(),
            marker: random_pairing_marker(),
            expires_ms: now.saturating_add(ttl.as_millis() as u64),
        });
        state.session_expires_ms = None;
        code
    }

    /// Phone side: installs the 6-digit code scanned/typed by the user and
    /// generates an independent random BLE discovery marker for this round.
    pub fn set_code(&self, code: &str, ttl: Duration) -> Result<()> {
        let code = code.trim();
        if !is_six_digit_code(code) {
            return Err(CoreError::InvalidPayload(
                "pairing code must be exactly 6 digits".into(),
            ));
        }
        let now = now_ms();
        let mut state = self.lock();
        state.expire_pending_if_needed(now);
        state.pending = Some(PendingCode {
            code: code.to_string(),
            marker: random_pairing_marker(),
            expires_ms: now.saturating_add(ttl.as_millis() as u64),
        });
        state.session_expires_ms = None;
        Ok(())
    }

    /// Returns the live code without consuming it, if not expired.
    pub fn current(&self) -> Option<String> {
        self.current_at(now_ms())
    }

    fn current_at(&self, now: u64) -> Option<String> {
        let mut state = self.lock();
        state.expire_pending_if_needed(now);
        state.pending.as_ref().map(|p| p.code.clone())
    }

    /// Expiry (unix ms) of a live pending code.
    pub fn expires_ms(&self) -> Option<u64> {
        let mut state = self.lock();
        state.expire_pending_if_needed(now_ms());
        state.pending.as_ref().map(|p| p.expires_ms)
    }

    /// Phone side: the random discovery marker for the live round, if any.
    pub fn marker(&self) -> Option<Vec<u8>> {
        let now = now_ms();
        let mut state = self.lock();
        state.expire_pending_if_needed(now);
        state.pending.as_ref().map(|p| p.marker.to_vec())
    }

    /// Verifies a code for `peer`, consuming it on success. A mismatch records
    /// both per-peer and global failure windows and returns the backoff; hitting
    /// `MAX_PAIRING_FAILURES` destroys the pending code immediately.
    pub fn validate_and_consume_for(&self, peer: &str, code: &str) -> PairingVerdict {
        self.validate_and_consume_at(normalize_peer_key(peer).as_str(), code, now_ms())
    }

    /// Verifies a challenge-bound proof against the pending code without ever
    /// revealing the code to the caller's protocol layer. The verifier runs
    /// under the same peer/global limiter as the code path: a false result
    /// consumes an attempt (and destroys the pending code at the limit), while
    /// only an accepted proof consumes the pending code and clears backoff.
    pub fn validate_proof_for<F>(&self, peer: &str, verify: F) -> PairingVerdict
    where
        F: FnOnce(&str) -> bool,
    {
        self.validate_proof_at(peer, now_ms(), verify)
    }

    fn validate_proof_at<F>(&self, peer: &str, now: u64, verify: F) -> PairingVerdict
    where
        F: FnOnce(&str) -> bool,
    {
        let mut state = self.lock();
        let Some(pending) = state.pending.as_ref() else {
            return PairingVerdict::NoPending;
        };
        if pending.expires_ms <= now {
            state.pending = None;
            state.limiter.reset();
            return PairingVerdict::Expired;
        }
        let normalized_peer = normalize_peer_key(peer);
        let retry_after_ms = state.limiter.retry_after_ms(&normalized_peer, now);
        if retry_after_ms > 0 {
            return PairingVerdict::Backoff { retry_after_ms };
        }
        if verify(pending.code.as_str()) {
            state.pending = None;
            state.session_expires_ms = Some(now.saturating_add(PAIRING_SESSION_TTL_MS));
            state.limiter.record_success();
            return PairingVerdict::Accepted;
        }
        let (destroyed, retry_after_ms) = state.limiter.record_failure(&normalized_peer, now);
        if destroyed {
            state.pending = None;
        }
        PairingVerdict::Invalid {
            destroyed,
            retry_after_ms,
        }
    }

    fn validate_and_consume_at(&self, peer: &str, code: &str, now: u64) -> PairingVerdict {
        let mut state = self.lock();
        let Some(pending) = state.pending.as_ref() else {
            return PairingVerdict::NoPending;
        };
        if pending.expires_ms <= now {
            state.pending = None;
            state.limiter.reset();
            return PairingVerdict::Expired;
        }
        let retry_after_ms = state.limiter.retry_after_ms(peer, now);
        if retry_after_ms > 0 {
            return PairingVerdict::Backoff { retry_after_ms };
        }
        let valid = constant_time_eq(pending.code.as_bytes(), code.as_bytes());
        if valid {
            state.pending = None;
            state.session_expires_ms = Some(now.saturating_add(PAIRING_SESSION_TTL_MS));
            state.limiter.record_success();
            return PairingVerdict::Accepted;
        }
        let (destroyed, retry_after_ms) = state.limiter.record_failure(peer, now);
        if destroyed {
            state.pending = None;
        }
        PairingVerdict::Invalid {
            destroyed,
            retry_after_ms,
        }
    }

    /// PC side: accepts a structurally valid random marker only while a pairing
    /// round is live (pending code, or the TTL-bounded discovery window after a
    /// successful code). The marker is a doorbell, never an authentication proof.
    pub fn marker_matches(&self, token: &[u8]) -> bool {
        valid_pairing_marker(token) && self.has_live_marker_window()
    }

    fn has_live_marker_window(&self) -> bool {
        self.lock().has_live_marker_window(now_ms())
    }

    /// Starts the short discovery window after a successful pairing whose code
    /// was consumed by a path outside this manager (kept for state restoration).
    pub fn session_active(&self) -> bool {
        let now = now_ms();
        let mut state = self.lock();
        match state.session_expires_ms {
            Some(expiry) if now < expiry => true,
            Some(_) => {
                state.session_expires_ms = None;
                false
            }
            None => false,
        }
    }

    /// Stops retaining the discovery window once pairing finishes.
    pub fn clear_session(&self) {
        self.lock().session_expires_ms = None;
    }

    /// Cancels the round and resets rate-limit state (explicit local cancel).
    pub fn clear(&self) {
        let mut state = self.lock();
        state.pending = None;
        state.session_expires_ms = None;
        state.limiter.reset();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, PairingState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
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
    /// Last known dedicated LAN TCP endpoints (`ip:port`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lan_addrs: Vec<String>,
}

/// Transient result of stage-1 network pairing: the PC has accepted the phone's
/// code and learned the Bluetooth identity it should hand to the OS pairing
/// prompt. It is intentionally not persisted.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct NetworkPairPeer {
    pub node_id: String,
    pub device_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bt_mac: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ble_id: Option<String>,
    pub paired_ms: u64,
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
                paired_ms: existing
                    .as_ref()
                    .map(|p| p.paired_ms)
                    .unwrap_or_else(now_ms),
                bt_mac: existing.as_ref().and_then(|p| p.bt_mac.clone()),
                last_addrs: existing
                    .as_ref()
                    .map(|p| p.last_addrs.clone())
                    .unwrap_or_default(),
                last_relay: existing.as_ref().and_then(|p| p.last_relay.clone()),
                lan_addrs: existing
                    .as_ref()
                    .map(|p| p.lan_addrs.clone())
                    .unwrap_or_default(),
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
            .filter(|a| a.parse::<std::net::SocketAddr>().is_ok())
            .collect();
        let clean_relay = relay
            .map(|r| r.trim().to_string())
            .filter(|r| r.parse::<iroh::RelayUrl>().is_ok());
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

    /// Stores the dedicated LAN TCP endpoints of a trusted peer.
    pub fn set_lan_addrs(&self, node_id: &EndpointId, addrs: Vec<String>) -> bool {
        let key = node_id.to_string();
        let clean: Vec<String> = addrs
            .into_iter()
            .map(|a| a.trim().to_string())
            .filter(|a| a.parse::<std::net::SocketAddr>().is_ok())
            .collect();
        if clean.is_empty() {
            return false;
        }
        let changed = {
            let mut peers = self.lock();
            let Some(peer) = peers.get_mut(&key) else {
                return false;
            };
            if peer.lan_addrs == clean {
                false
            } else {
                peer.lan_addrs = clean;
                true
            }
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

    /// Drops every peer except `node_id`. A fresh successful pairing uses this
    /// to replace stale trust data instead of keeping old key/material caches.
    pub fn retain_only(&self, node_id: &EndpointId) -> Result<()> {
        {
            let key = node_id.to_string();
            let mut peers = self.lock();
            peers.retain(|id, _| id == &key);
        }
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

    fn other_code(code: &str) -> &'static str {
        if code == "000000" {
            "111111"
        } else {
            "000000"
        }
    }

    #[test]
    fn one_time_code_consumed_once() {
        let manager = PairingManager::new();
        let code = manager.issue(Duration::from_secs(60));
        assert_eq!(manager.current().as_deref(), Some(code.as_str()));
        assert_eq!(
            manager.validate_and_consume_for("phone-a", &code),
            PairingVerdict::Accepted
        );
        assert_eq!(
            manager.validate_and_consume_for("phone-a", &code),
            PairingVerdict::NoPending
        );
        assert!(manager.current().is_none());
    }

    #[test]
    fn expired_code_is_rejected() {
        let manager = PairingManager::new();
        let code = manager.issue(Duration::from_millis(0));
        assert!(manager.current().is_none());
        assert_eq!(
            manager.validate_and_consume_for("phone-a", &code),
            PairingVerdict::NoPending
        );
        let code = manager.issue(Duration::from_millis(0));
        assert_eq!(
            manager.validate_and_consume_for("phone-a", &code),
            PairingVerdict::Expired
        );
    }

    #[test]
    fn wrong_code_does_not_consume_and_global_backoff_blocks_then_resets() {
        let manager = PairingManager::new();
        let code = manager.issue(Duration::from_secs(60));
        let now = now_ms();
        let verdict = manager.validate_and_consume_at("phone-a", other_code(&code), now);
        assert_eq!(
            verdict,
            PairingVerdict::Invalid {
                destroyed: false,
                retry_after_ms: PAIRING_BACKOFF_BASE_MS,
            }
        );
        assert_eq!(manager.current().as_deref(), Some(code.as_str()));
        // The offending peer is rejected before its code is even checked.
        assert_eq!(
            manager.validate_and_consume_at("phone-a", &code, now + PAIRING_BACKOFF_BASE_MS - 1),
            PairingVerdict::Backoff { retry_after_ms: 1 }
        );
        // One bad attempt from one peer must not delay an unrelated peer's
        // correct code: only that peer is in backoff until the aggregate
        // failure budget builds up. Success consumes the code and resets both
        // failure windows.
        assert_eq!(
            manager.validate_and_consume_at("phone-b", &code, now + 1),
            PairingVerdict::Accepted
        );
        let next = manager.issue(Duration::from_secs(60));
        assert_eq!(
            manager.validate_and_consume_for("phone-a", &next),
            PairingVerdict::Accepted
        );
    }

    #[test]
    fn aggregate_failures_enter_global_backoff_but_do_not_bypass_per_peer_throttle() {
        let manager = PairingManager::new();
        let code = manager.issue(Duration::from_secs(60));
        let now = now_ms();
        let wrong = other_code(&code);
        assert_eq!(
            manager.validate_and_consume_at("peer-a", wrong, now),
            PairingVerdict::Invalid {
                destroyed: false,
                retry_after_ms: PAIRING_BACKOFF_BASE_MS,
            }
        );
        assert_eq!(
            manager.validate_and_consume_at("peer-b", wrong, now + 1),
            PairingVerdict::Invalid {
                destroyed: false,
                retry_after_ms: PAIRING_BACKOFF_BASE_MS * 2,
            }
        );
        // From the second aggregate failure every peer is slowed before any
        // code comparison, including one presenting the correct code.
        assert_eq!(
            manager.validate_and_consume_at("peer-c", &code, now + 2),
            PairingVerdict::Backoff {
                retry_after_ms: PAIRING_BACKOFF_BASE_MS * 2 - 1,
            }
        );
        assert_eq!(
            manager.validate_and_consume_at("peer-a", &code, now + PAIRING_BACKOFF_BASE_MS + 1),
            PairingVerdict::Backoff {
                retry_after_ms: PAIRING_BACKOFF_BASE_MS,
            }
        );
        assert!(manager.current().is_some());
        assert_eq!(
            manager.validate_and_consume_at("peer-c", &code, now + 1 + PAIRING_BACKOFF_BASE_MS * 2),
            PairingVerdict::Accepted
        );
        let next = manager.issue(Duration::from_secs(60));
        assert_eq!(
            manager.validate_and_consume_at("peer-c", &next, now + 1 + PAIRING_BACKOFF_BASE_MS * 2),
            PairingVerdict::Accepted
        );
    }

    #[test]
    fn five_failures_destroy_pending_code_with_exponential_backoff() {
        let manager = PairingManager::new();
        let code = manager.issue(Duration::from_secs(60));
        let mut now = now_ms();
        let wrong = other_code(&code);
        for attempt in 1..MAX_PAIRING_FAILURES {
            let expected = PAIRING_BACKOFF_BASE_MS << (attempt - 1);
            assert_eq!(
                manager.validate_and_consume_at("attacker", wrong, now),
                PairingVerdict::Invalid {
                    destroyed: false,
                    retry_after_ms: expected,
                }
            );
            if attempt >= 2 {
                assert_eq!(
                    manager.validate_and_consume_at("other-peer", &code, now + expected - 1),
                    PairingVerdict::Backoff { retry_after_ms: 1 }
                );
            }
            now += expected;
        }
        let final_delay = PAIRING_BACKOFF_BASE_MS << (MAX_PAIRING_FAILURES - 1);
        assert_eq!(
            manager.validate_and_consume_at("attacker", wrong, now),
            PairingVerdict::Invalid {
                destroyed: true,
                retry_after_ms: final_delay,
            }
        );
        // The live code is gone immediately, even if the attacker now knows it.
        assert!(manager.current().is_none());
        assert!(manager.marker().is_none());
        assert_eq!(
            manager.validate_and_consume_at("other-peer", &code, now + final_delay),
            PairingVerdict::NoPending
        );
        // Re-issuing during the recorded backoff cannot bypass the penalty: the
        // new pending code exists, but verification is still delayed.
        let next = manager.issue(Duration::from_secs(60));
        assert_eq!(
            manager.validate_and_consume_at("attacker", &next, now + final_delay - 1),
            PairingVerdict::Backoff { retry_after_ms: 1 }
        );
        // Explicit local cancel (closing the pairing UI) resets the round.
        manager.clear();
        let next = manager.issue(Duration::from_secs(60));
        assert_eq!(
            manager.validate_and_consume_for("attacker", &next),
            PairingVerdict::Accepted
        );
    }

    #[test]
    fn set_code_validates_input_and_limits_same_phone_and_global_attempts() {
        let manager = PairingManager::new();
        assert!(manager.set_code("12345", Duration::from_secs(60)).is_err());
        assert!(manager.set_code("12ab56", Duration::from_secs(60)).is_err());
        assert!(manager.set_code("123456", Duration::from_secs(60)).is_ok());
        assert!(manager.current().is_some());
        let now = now_ms();
        assert_eq!(
            manager.validate_and_consume_at("pc-bt", "654321", now),
            PairingVerdict::Invalid {
                destroyed: false,
                retry_after_ms: PAIRING_BACKOFF_BASE_MS,
            }
        );
        assert_eq!(
            manager.validate_and_consume_at("pc-bt", "123456", now + 1),
            PairingVerdict::Backoff {
                retry_after_ms: PAIRING_BACKOFF_BASE_MS - 1
            }
        );
        // A second address contributes to the shared budget. Its wrong attempt
        // starts the aggregate backoff, which then blocks yet another address.
        assert_eq!(
            manager.validate_and_consume_at("pc-bt-2", "654321", now + 1),
            PairingVerdict::Invalid {
                destroyed: false,
                retry_after_ms: PAIRING_BACKOFF_BASE_MS * 2,
            }
        );
        assert_eq!(
            manager.validate_and_consume_at("pc-bt-3", "123456", now + 2),
            PairingVerdict::Backoff {
                retry_after_ms: PAIRING_BACKOFF_BASE_MS * 2 - 1
            }
        );
        assert!(manager.current().is_some());
    }

    #[test]
    fn random_marker_is_fresh_per_round_and_never_contains_code_material() {
        let first = PairingManager::new();
        let second = PairingManager::new();
        first.set_code("123456", Duration::from_secs(60)).unwrap();
        second.set_code("123456", Duration::from_secs(60)).unwrap();
        let a = first.marker().unwrap();
        let b = second.marker().unwrap();
        assert_eq!(a.len(), PAIRING_MARKER_BYTES);
        assert!(valid_pairing_marker(&a));
        assert_ne!(
            a, b,
            "independent rounds must not share a code-derived marker"
        );
        assert_ne!(
            a,
            {
                first.set_code("123456", Duration::from_secs(60)).unwrap();
                first.marker().unwrap()
            },
            "re-installing the same code starts a fresh random round"
        );
        assert!(first.marker_matches(&b));
        assert!(!first.marker_matches(&[]));
        assert!(!first.marker_matches(&[0u8; PAIRING_MARKER_BYTES]));
        assert!(!first.marker_matches(&[7u8; PAIRING_MARKER_BYTES + 1]));
    }

    #[test]
    fn consumed_code_opens_only_ttl_bounded_discovery_window() {
        let manager = PairingManager::new();
        let marker = vec![9u8; PAIRING_MARKER_BYTES];
        assert!(!manager.marker_matches(&marker));
        let code = manager.issue(Duration::from_secs(60));
        assert!(manager.marker_matches(&marker));
        assert_eq!(
            manager.validate_and_consume_for("phone-a", &code),
            PairingVerdict::Accepted
        );
        assert!(manager.current().is_none());
        // Marker-only acceptance survives just for the short discovery window.
        assert!(manager.session_active());
        assert!(manager.marker_matches(&marker));
        // The consumed code is not a credential anymore.
        assert_eq!(
            manager.validate_and_consume_for("phone-b", &code),
            PairingVerdict::NoPending
        );
        // Force the TTL boundary deterministically in the state.
        manager.lock().session_expires_ms = Some(now_ms().saturating_sub(1));
        assert!(!manager.session_active());
        assert!(!manager.marker_matches(&marker));
        let fresh = manager.issue(Duration::from_secs(60));
        assert_eq!(
            manager.validate_and_consume_for("phone-a", &fresh),
            PairingVerdict::Accepted
        );
        manager.clear_session();
        assert!(!manager.marker_matches(&marker));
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
    fn pairing_marker_is_high_entropy_and_structurally_checked() {
        let first = random_pairing_marker();
        let second = random_pairing_marker();
        assert_eq!(first.len(), PAIRING_MARKER_BYTES);
        assert!(valid_pairing_marker(&first));
        assert_eq!(first, first);
        assert_ne!(first, second);
        assert!(first.iter().any(|byte| *byte != first[0]));
        assert!(!valid_pairing_marker(&[]));
        assert!(!valid_pairing_marker(&[0u8; PAIRING_MARKER_BYTES]));
        assert!(!valid_pairing_marker(&[1u8; PAIRING_MARKER_BYTES - 1]));
        assert!(!valid_pairing_marker(&[1u8; PAIRING_MARKER_BYTES + 1]));
        let manager = PairingManager::new();
        assert!(!manager.marker_matches(&first));
        manager.issue(Duration::from_secs(60));
        let marker_a = manager.marker().unwrap();
        // Reissuing a code starts a new round with a fresh random marker.
        manager.issue(Duration::from_secs(60));
        assert_ne!(marker_a, manager.marker().unwrap());
        // Any well-formed random token is accepted only as a doorbell while a
        // round is live; there is no equality against the secret code or HMAC.
        assert!(manager.marker_matches(&second));
        manager.clear();
        assert!(!manager.marker_matches(&second));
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
        let challenge = "ab".repeat(BT_PAIR_CHALLENGE_BYTES);
        let host = "a".repeat(64);
        let phone = "b".repeat(64);
        let request = BtPairFrame::Request {
            v: BT_PAIR_VERSION,
            challenge: challenge.clone(),
            node_id: host.clone(),
            device_name: "Laptop".into(),
            relay_url: Some("https://relay.example".into()),
            direct_addresses: vec!["192.168.1.2:4000".into()],
            lan_addrs: vec!["192.168.1.2:5000".into()],
        };
        let bytes = request.to_bytes().unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["t"], "bt_pair");
        assert!(
            value.get("code").is_none(),
            "request must never carry the code"
        );
        assert_eq!(BtPairFrame::from_bytes(&bytes).unwrap(), request);

        let reply = BtPairFrame::Proof {
            v: BT_PAIR_VERSION,
            challenge: challenge.clone(),
            proof: bt_pair_proof_hex("123456", BT_PAIR_ROLE_PHONE, &challenge, &host, &phone)
                .unwrap(),
            node_id: phone.clone(),
            device_name: "Phone".into(),
            relay_url: None,
            direct_addresses: vec![],
            lan_addrs: vec![],
        };
        let bytes = reply.to_bytes().unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["t"], "bt_pair_proof");
        assert!(value.get("code").is_none());
        assert_eq!(BtPairFrame::from_bytes(&bytes).unwrap(), reply);

        let confirm = BtPairFrame::Confirm {
            v: BT_PAIR_VERSION,
            challenge: challenge.clone(),
            proof: bt_pair_proof_hex("123456", BT_PAIR_ROLE_HOST, &challenge, &host, &phone)
                .unwrap(),
            node_id: host.clone(),
            device_name: "Laptop".into(),
            relay_url: None,
            direct_addresses: vec![],
            lan_addrs: vec![],
        };
        let bytes = confirm.to_bytes().unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["t"], "bt_pair_confirm");
        assert_eq!(BtPairFrame::from_bytes(&bytes).unwrap(), confirm);
        assert!(BtPairFrame::from_bytes(b"not json").is_err());
    }

    #[test]
    fn bt_pair_proof_is_bound_to_code_role_challenge_and_ids() {
        let challenge = hex::encode([0xabu8; BT_PAIR_CHALLENGE_BYTES]);
        let other_challenge = hex::encode([8u8; BT_PAIR_CHALLENGE_BYTES]);
        let host = "a".repeat(64);
        let other_host = "c".repeat(64);
        let phone = "b".repeat(64);
        let proof =
            bt_pair_proof_hex("123456", BT_PAIR_ROLE_PHONE, &challenge, &host, &phone).unwrap();
        assert_eq!(proof.len(), 64);
        assert!(verify_bt_pair_proof(
            "123456",
            BT_PAIR_ROLE_PHONE,
            &challenge,
            &host,
            &phone,
            &proof
        ));
        assert!(!verify_bt_pair_proof(
            "123457",
            BT_PAIR_ROLE_PHONE,
            &challenge,
            &host,
            &phone,
            &proof
        ));
        assert!(!verify_bt_pair_proof(
            "123456",
            BT_PAIR_ROLE_HOST,
            &challenge,
            &host,
            &phone,
            &proof
        ));
        assert!(!verify_bt_pair_proof(
            "123456",
            BT_PAIR_ROLE_PHONE,
            &other_challenge,
            &host,
            &phone,
            &proof
        ));
        assert!(!verify_bt_pair_proof(
            "123456",
            BT_PAIR_ROLE_PHONE,
            &challenge,
            &other_host,
            &phone,
            &proof
        ));
        assert!(!verify_bt_pair_proof(
            "123456",
            BT_PAIR_ROLE_PHONE,
            &challenge,
            &host,
            &phone,
            "not-a-proof"
        ));
        assert!(parse_bt_pair_challenge(&challenge.to_uppercase()).is_err());
        assert!(bt_pair_proof_hex("12345", BT_PAIR_ROLE_PHONE, &challenge, &host, &phone).is_err());
    }

    #[test]
    fn pairing_proof_validation_shares_rate_limit_and_destroys_after_five_failures() {
        let accepted_manager = PairingManager::new();
        let code = accepted_manager.issue(Duration::from_secs(60));
        assert_eq!(code.len(), 6);
        let peer = "AA:BB:CC:DD:EE:01";
        let verdict = accepted_manager.validate_proof_for(peer, |candidate| candidate == code);
        assert_eq!(verdict, PairingVerdict::Accepted);
        assert!(
            accepted_manager.current().is_none(),
            "accepted proof consumes the code"
        );

        let manager = PairingManager::new();
        let code = manager.issue(Duration::from_secs(60));
        let mut clock = now_ms();
        for attempt in 1..=MAX_PAIRING_FAILURES {
            let verdict = manager.validate_proof_at(peer, clock, |candidate| {
                assert_eq!(candidate, code);
                false
            });
            let PairingVerdict::Invalid {
                destroyed,
                retry_after_ms,
            } = verdict
            else {
                panic!("attempt {attempt} should count as an invalid proof: {verdict:?}");
            };
            assert_eq!(destroyed, attempt == MAX_PAIRING_FAILURES);
            assert_eq!(manager.current().is_some(), attempt < MAX_PAIRING_FAILURES);
            clock = clock.saturating_add(retry_after_ms.saturating_add(1));
        }
        assert_eq!(
            manager.validate_proof_at(peer, clock, |_| true),
            PairingVerdict::NoPending
        );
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
