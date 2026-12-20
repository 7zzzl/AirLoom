//! BLE GATT fragmentation, reassembly and optional authenticated encryption.
//!
//! A GATT notification is small (typically 20–512 bytes). AirLoom puts one
//! logical protocol frame into a sequence of packets:
//!
//! ```text
//! [magic 0xA7][flags][msg_id u32 LE][index u16][total u16][len u16][payload]
//! ```
//!
//! `flags` bit 0 means the reassembled payload is a ChaCha20-Poly1305 sealed
//! blob (`nonce 12B || ciphertext+tag`). The key is the session key derived
//! during the authenticated BLE pairing handshake, so the same `0x01 Control`
//! frames can travel over BLE without weakening the end-to-end model.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use rand::RngCore;

use crate::error::{CoreError, Result};

/// Packet prefix that identifies an AirLoom BLE fragment.
pub const BLE_FRAME_MAGIC: u8 = 0xA7;
/// Header size in bytes.
pub const BLE_HEADER_LEN: usize = 12;
/// Default ATT payload budget after the 3-byte notification header.
pub const BLE_DEFAULT_MTU: usize = 244;
/// Largest logical frame accepted over BLE (larger payloads use Wi-Fi Direct).
pub const BLE_MAX_MESSAGE: usize = 64 * 1024;
/// Drop an incomplete message after this long.
pub const BLE_REASSEMBLY_TIMEOUT: Duration = Duration::from_secs(15);
const FLAG_ENCRYPTED: u8 = 0x01;
const MAX_INFLIGHT_MESSAGES: usize = 8;

/// Split a logical frame into GATT-sized packets.
#[derive(Debug)]
pub struct BleFragmenter {
    mtu: usize,
    next_id: u32,
    key: Option<[u8; 32]>,
    max_message: usize,
}

impl Default for BleFragmenter {
    fn default() -> Self {
        Self::new(BLE_DEFAULT_MTU)
    }
}

impl BleFragmenter {
    pub fn new(mtu: usize) -> Self {
        Self::with_limit(mtu, BLE_MAX_MESSAGE)
    }

    /// Like [`Self::new`], but allows frames up to `max_message` bytes.
    ///
    /// RFCOMM streams reuse this fragmenter with a much larger budget than a
    /// GATT notification link.
    pub fn with_limit(mtu: usize, max_message: usize) -> Self {
        Self {
            mtu: mtu.max(BLE_HEADER_LEN + 1),
            next_id: 1,
            key: None,
            max_message: max_message.max(1),
        }
    }

    pub fn with_key(mtu: usize, key: [u8; 32]) -> Self {
        Self::with_key_and_limit(mtu, key, BLE_MAX_MESSAGE)
    }

    pub fn with_key_and_limit(mtu: usize, key: [u8; 32], max_message: usize) -> Self {
        let mut fragmenter = Self::with_limit(mtu, max_message);
        fragmenter.key = Some(key);
        fragmenter
    }

    pub fn mtu(&self) -> usize {
        self.mtu
    }

    pub fn max_message(&self) -> usize {
        self.max_message
    }

    pub fn fragment(&mut self, message: &[u8]) -> Result<Vec<Vec<u8>>> {
        if message.len() > self.max_message {
            return Err(CoreError::protocol(format!(
                "BLE frame is {} bytes, limit is {}",
                message.len(),
                self.max_message
            )));
        }
        let mut flags = 0u8;
        let payload = if let Some(key) = self.key {
            flags |= FLAG_ENCRYPTED;
            seal(&key, message)?
        } else {
            message.to_vec()
        };
        let chunk = self.mtu - BLE_HEADER_LEN;
        let total = payload.len().div_ceil(chunk).max(1);
        if total > u16::MAX as usize {
            return Err(CoreError::protocol("BLE frame needs too many packets"));
        }
        let msg_id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);

        let mut packets = Vec::with_capacity(total);
        for index in 0..total {
            let start = index * chunk;
            let end = (start + chunk).min(payload.len());
            let part = &payload[start..end];
            let mut packet = Vec::with_capacity(BLE_HEADER_LEN + part.len());
            packet.push(BLE_FRAME_MAGIC);
            packet.push(flags);
            packet.extend_from_slice(&msg_id.to_le_bytes());
            packet.extend_from_slice(&(index as u16).to_le_bytes());
            packet.extend_from_slice(&(total as u16).to_le_bytes());
            packet.extend_from_slice(&(part.len() as u16).to_le_bytes());
            packet.extend_from_slice(part);
            packets.push(packet);
        }
        Ok(packets)
    }
}

#[derive(Debug)]
struct Assembly {
    total: u16,
    flags: u8,
    parts: Vec<Option<Vec<u8>>>,
    received: usize,
    bytes: usize,
    created: Instant,
}

impl Assembly {
    fn new(total: u16, flags: u8, now: Instant) -> Self {
        Self {
            total,
            flags,
            parts: vec![None; total as usize],
            received: 0,
            bytes: 0,
            created: now,
        }
    }
}

/// Reassembles packets from one GATT link. Stale partial messages are dropped.
#[derive(Debug)]
pub struct BleReassembler {
    key: Option<[u8; 32]>,
    entries: HashMap<u32, Assembly>,
    max_message: usize,
}

impl Default for BleReassembler {
    fn default() -> Self {
        Self::new()
    }
}

impl BleReassembler {
    pub fn new() -> Self {
        Self::with_limit(BLE_MAX_MESSAGE)
    }

    /// Like [`Self::new`], but accepts frames up to `max_message` bytes.
    pub fn with_limit(max_message: usize) -> Self {
        Self {
            key: None,
            entries: HashMap::new(),
            max_message: max_message.max(1),
        }
    }

    pub fn with_key(key: [u8; 32]) -> Self {
        Self::with_key_and_limit(key, BLE_MAX_MESSAGE)
    }

    pub fn with_key_and_limit(key: [u8; 32], max_message: usize) -> Self {
        let mut reassembler = Self::with_limit(max_message);
        reassembler.key = Some(key);
        reassembler
    }

    pub fn max_message(&self) -> usize {
        self.max_message
    }

    pub fn inflight(&self) -> usize {
        self.entries.len()
    }

    /// Feed one GATT notification. Returns the logical frame once complete.
    pub fn push(&mut self, packet: &[u8], now: Instant) -> Result<Option<Vec<u8>>> {
        if packet.len() < BLE_HEADER_LEN || packet[0] != BLE_FRAME_MAGIC {
            return Err(CoreError::protocol("not an AirLoom BLE packet"));
        }
        let flags = packet[1];
        let msg_id = u32::from_le_bytes(packet[2..6].try_into().unwrap());
        let index = u16::from_le_bytes(packet[6..8].try_into().unwrap()) as usize;
        let total = u16::from_le_bytes(packet[8..10].try_into().unwrap());
        let len = u16::from_le_bytes(packet[10..12].try_into().unwrap()) as usize;
        if total == 0 || index >= total as usize || packet.len() != BLE_HEADER_LEN + len {
            return Err(CoreError::protocol("malformed BLE fragment header"));
        }
        if len == 0 {
            return Err(CoreError::protocol("empty BLE fragment"));
        }
        let encrypted = flags & FLAG_ENCRYPTED != 0;
        if self.key.is_some() && !encrypted {
            return Err(CoreError::protocol(
                "plaintext BLE frame rejected after session key installation",
            ));
        }
        if self.key.is_none() && encrypted {
            return Err(CoreError::protocol(
                "encrypted BLE frame without session key",
            ));
        }

        self.expire(now);
        if !self.entries.contains_key(&msg_id) {
            if self.entries.len() >= MAX_INFLIGHT_MESSAGES {
                return Err(CoreError::protocol("too many BLE messages in flight"));
            }
            self.entries
                .insert(msg_id, Assembly::new(total, flags, now));
        }
        let entry = self.entries.get_mut(&msg_id).unwrap();
        if entry.total != total || entry.flags != flags {
            self.entries.remove(&msg_id);
            return Err(CoreError::protocol("BLE fragment set mismatch"));
        }
        if entry.parts[index].is_some() {
            return Err(CoreError::protocol("duplicate BLE fragment"));
        }
        let part = packet[BLE_HEADER_LEN..].to_vec();
        entry.bytes += part.len();
        if entry.bytes > self.max_message.saturating_add(64) {
            self.entries.remove(&msg_id);
            return Err(CoreError::protocol("BLE message exceeds size limit"));
        }
        entry.parts[index] = Some(part);
        entry.received += 1;

        if entry.received != entry.total as usize {
            return Ok(None);
        }

        let entry = self.entries.remove(&msg_id).unwrap();
        let mut payload = Vec::with_capacity(entry.bytes);
        for part in entry.parts {
            payload
                .extend_from_slice(&part.ok_or_else(|| CoreError::protocol("missing fragment"))?);
        }
        if payload.len() > self.max_message.saturating_add(64) {
            return Err(CoreError::protocol("reassembled BLE frame too large"));
        }
        let plaintext = if encrypted {
            let key = self
                .key
                .ok_or_else(|| CoreError::protocol("encrypted BLE frame without session key"))?;
            open(&key, &payload)?
        } else {
            payload
        };
        if plaintext.len() > self.max_message {
            return Err(CoreError::protocol("BLE payload too large"));
        }
        Ok(Some(plaintext))
    }

    pub fn expire(&mut self, now: Instant) {
        self.entries.retain(|_, entry| {
            now.saturating_duration_since(entry.created) < BLE_REASSEMBLY_TIMEOUT
        });
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

fn seal(key: &[u8; 32], plaintext: &[u8]) -> Result<Vec<u8>> {
    let cipher = ChaCha20Poly1305::new(key.into());
    let mut nonce = [0u8; 12];
    rand::rng().fill_bytes(&mut nonce);
    let sealed = cipher
        .encrypt(Nonce::from_slice(&nonce), plaintext)
        .map_err(|_| CoreError::protocol("BLE encryption failed"))?;
    let mut out = Vec::with_capacity(12 + sealed.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    Ok(out)
}

fn open(key: &[u8; 32], payload: &[u8]) -> Result<Vec<u8>> {
    if payload.len() < 12 + 16 {
        return Err(CoreError::protocol("sealed BLE frame is truncated"));
    }
    let cipher = ChaCha20Poly1305::new(key.into());
    cipher
        .decrypt(Nonce::from_slice(&payload[..12]), &payload[12..])
        .map_err(|_| CoreError::protocol("BLE frame authentication failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(now: Instant, secs: u64) -> Instant {
        now + Duration::from_secs(secs)
    }

    #[test]
    fn fragments_and_reassembles_out_of_order() {
        let now = Instant::now();
        let payload = vec![7u8; 1000];
        let packets = BleFragmenter::new(20).fragment(&payload).unwrap();
        assert!(packets.len() > 1);
        assert!(packets.iter().all(|p| p.len() <= 20));
        let mut reassembler = BleReassembler::new();
        let mut result = None;
        for packet in packets.iter().rev() {
            if let Some(message) = reassembler.push(packet, now).unwrap() {
                result = Some(message);
            }
        }
        assert_eq!(result.unwrap(), payload);
        assert_eq!(reassembler.inflight(), 0);
    }

    #[test]
    fn duplicate_fragment_is_rejected() {
        let now = Instant::now();
        let packets = BleFragmenter::new(20).fragment(&[9u8; 100]).unwrap();
        let mut reassembler = BleReassembler::new();
        assert!(reassembler.push(&packets[0], now).unwrap().is_none());
        assert!(reassembler.push(&packets[0], now).is_err());
    }

    #[test]
    fn rejects_plaintext_frames_once_session_key_is_installed() {
        let now = Instant::now();
        let key = [7u8; 32];
        let plaintext = vec![0xA7u8; 64]; // 原始明文帧（不含 FLAG_ENCRYPTED）
        let packets = BleFragmenter::new(64).fragment(&plaintext).unwrap();
        let mut reassembler = BleReassembler::with_key(key);
        let err = reassembler.push(&packets[0], now).unwrap_err();
        assert!(
            err.to_string().contains("plaintext"),
            "unexpected error: {err}"
        );

        // 未安装密钥时拒绝携带加密标志的帧。
        let encrypted = BleFragmenter::with_key(64, key).fragment(&plaintext).unwrap();
        let mut plain_reassembler = BleReassembler::new();
        let err = plain_reassembler.push(&encrypted[0], now).unwrap_err();
        assert!(
            err.to_string().contains("without session key"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn encrypted_roundtrip_and_tamper_detection() {
        let now = Instant::now();
        let key = [42u8; 32];
        let payload = b"AirLoom clipboard text over BLE".to_vec();
        let packets = BleFragmenter::with_key(64, key).fragment(&payload).unwrap();
        let mut reassembler = BleReassembler::with_key(key);
        let mut result = None;
        for packet in &packets {
            if let Some(message) = reassembler.push(packet, now).unwrap() {
                result = Some(message);
            }
        }
        assert_eq!(result.unwrap(), payload);

        let mut tampered = BleFragmenter::with_key(64, key).fragment(&payload).unwrap();
        let last = tampered.last_mut().unwrap();
        *last.last_mut().unwrap() ^= 0xff;
        let mut reassembler = BleReassembler::with_key(key);
        let mut error = None;
        for packet in &tampered {
            if let Err(err) = reassembler.push(packet, now) {
                error = Some(err);
            }
        }
        assert!(error.is_some());
    }

    #[test]
    fn stale_partial_message_expires() {
        let now = Instant::now();
        let packets = BleFragmenter::new(20).fragment(&[1u8; 100]).unwrap();
        let mut reassembler = BleReassembler::new();
        reassembler.push(&packets[0], now).unwrap();
        assert_eq!(reassembler.inflight(), 1);
        reassembler.expire(at(now, 20));
        assert_eq!(reassembler.inflight(), 0);
    }

    #[test]
    fn rejects_oversized_logical_frame() {
        let oversized = vec![0u8; BLE_MAX_MESSAGE + 1];
        assert!(BleFragmenter::default().fragment(&oversized).is_err());
    }

    #[test]
    fn configurable_limit_streams_larger_frames() {
        let now = Instant::now();
        let payload = vec![0x5Au8; BLE_MAX_MESSAGE + 1024];
        assert!(BleFragmenter::default().fragment(&payload).is_err());

        let mut fragmenter = BleFragmenter::with_limit(256, 8 * 1024 * 1024);
        let packets = fragmenter.fragment(&payload).unwrap();
        assert!(packets.len() > 1);

        let mut reassembler = BleReassembler::with_limit(8 * 1024 * 1024);
        let mut complete = None;
        for packet in &packets {
            complete = reassembler.push(packet, now).unwrap();
        }
        assert_eq!(complete.unwrap(), payload);
    }
}
