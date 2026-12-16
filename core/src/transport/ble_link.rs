//! Authenticated BLE control link carried over GATT.
//!
//! The host moves opaque bytes between a GATT characteristic and this module.
//! A short `hello` exchange proves possession of the paired Ed25519 identity;
//! a static X25519 shared secret derived from the two identity keys then keys
//! the existing [`BleFragmenter`]. Text, notifications and control frames are
//! JSON payloads inside that encrypted, fragmented stream. Files never travel
//! here: they go over the on-demand Wi-Fi Direct channel.

use std::time::Instant;

use curve25519_dalek::edwards::CompressedEdwardsY;
use iroh::EndpointId;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha512};
use x25519_dalek::{PublicKey, StaticSecret};

use crate::error::{CoreError, Result};

use super::ble::{BleFragmenter, BleReassembler, BLE_MAX_MESSAGE};

/// BLE control-plane protocol version.
pub const BLE_LINK_VERSION: u8 = 1;

#[derive(Debug, Serialize, Deserialize)]
struct Hello {
    v: u8,
    node: String,
    proof: String,
}

/// Result of feeding one GATT packet.
#[derive(Debug, Default)]
pub struct BleRx {
    /// A complete application payload (absent for a consumed hello).
    pub payload: Option<Vec<u8>>,
    /// The authenticated key was established by this packet.
    pub became_ready: bool,
}

/// Stateful, encrypted BLE control link for exactly one peer.
pub struct BleLink {
    local: EndpointId,
    secret: [u8; 32],
    peer: Option<EndpointId>,
    key: Option<[u8; 32]>,
    fragmenter: BleFragmenter,
    reassembler: BleReassembler,
}

impl BleLink {
    /// Creates a fresh link. `mtu` is the negotiated ATT payload size.
    pub fn new(local: EndpointId, secret: [u8; 32], mtu: usize) -> Self {
        Self::new_with_limit(local, secret, mtu, BLE_MAX_MESSAGE)
    }

    /// Creates a link that accepts logical frames up to `max_message` bytes.
    ///
    /// Classic-Bluetooth RFCOMM streams use a larger budget than GATT.
    pub fn new_with_limit(
        local: EndpointId,
        secret: [u8; 32],
        mtu: usize,
        max_message: usize,
    ) -> Self {
        Self {
            local,
            secret,
            peer: None,
            key: None,
            fragmenter: BleFragmenter::with_limit(mtu, max_message),
            reassembler: BleReassembler::with_limit(max_message),
        }
    }

    pub fn peer(&self) -> Option<EndpointId> {
        self.peer
    }

    pub fn is_ready(&self) -> bool {
        self.key.is_some()
    }

    /// Authenticated session key, used to derive the WFD tunnel keys.
    pub fn session_key(&self) -> Option<[u8; 32]> {
        self.key
    }

    /// Builds the client hello for a known trusted peer.
    pub fn hello(&mut self, peer: EndpointId) -> Result<Vec<Vec<u8>>> {
        let key = derive_key(&self.secret, &self.local, &peer)?;
        let proof = proof(&key, &self.local, &peer);
        let hello = Hello {
            v: BLE_LINK_VERSION,
            node: self.local.to_string(),
            proof,
        };
        let bytes = serde_json::to_vec(&hello)?;
        let out = self.fragmenter.fragment(&bytes)?;
        let mtu = self.fragmenter.mtu();
        let limit = self.fragmenter.max_message();
        self.peer = Some(peer);
        // The client knows the peer id up front, so it can switch to the
        // encrypted key immediately; the host reply is already sealed.
        self.key = Some(key);
        self.fragmenter = BleFragmenter::with_key_and_limit(mtu, key, limit);
        self.reassembler = BleReassembler::with_key_and_limit(key, limit);
        Ok(out)
    }

    /// Accepts one GATT packet. A hello switches the link to encrypted mode and
    /// is answered with the host hello.
    pub fn receive(&mut self, packet: &[u8]) -> Result<(BleRx, Vec<Vec<u8>>)> {
        let Some(payload) = self.reassembler.push(packet, Instant::now())? else {
            return Ok((BleRx::default(), Vec::new()));
        };

        if self.is_ready() {
            return Ok((
                BleRx {
                    payload: Some(payload),
                    became_ready: false,
                },
                Vec::new(),
            ));
        }

        let hello: Hello = serde_json::from_slice(&payload)
            .map_err(|e| CoreError::protocol(format!("bad BLE hello: {e}")))?;
        if hello.v != BLE_LINK_VERSION {
            return Err(CoreError::protocol("unsupported BLE link version"));
        }
        let peer: EndpointId = hello
            .node
            .parse()
            .map_err(|e| CoreError::protocol(format!("bad BLE peer id: {e}")))?;
        let key = derive_key(&self.secret, &self.local, &peer)?;
        let expected = proof(&key, &peer, &self.local);
        if !constant_time_eq(expected.as_bytes(), hello.proof.as_bytes()) {
            return Err(CoreError::Unauthorized(
                "BLE hello proof did not verify".into(),
            ));
        }

        self.peer = Some(peer);
        self.key = Some(key);
        let mtu = self.fragmenter.mtu();
        let limit = self.fragmenter.max_message();
        self.fragmenter = BleFragmenter::with_key_and_limit(mtu, key, limit);
        self.reassembler = BleReassembler::with_key_and_limit(key, limit);

        let reply = Hello {
            v: BLE_LINK_VERSION,
            node: self.local.to_string(),
            proof: proof(&key, &self.local, &peer),
        };
        let bytes = serde_json::to_vec(&reply)?;
        let out = self.fragmenter.fragment(&bytes)?;
        Ok((
            BleRx {
                payload: None,
                became_ready: true,
            },
            out,
        ))
    }

    /// Encrypts and fragments one application payload.
    pub fn send(&mut self, payload: &[u8]) -> Result<Vec<Vec<u8>>> {
        if !self.is_ready() {
            return Err(CoreError::protocol("BLE link is not authenticated"));
        }
        self.fragmenter.fragment(payload)
    }

    /// Drops partial frames after a disconnect.
    pub fn reset(&mut self) {
        let mtu = self.fragmenter.mtu();
        let limit = self.fragmenter.max_message();
        self.key = None;
        self.peer = None;
        self.fragmenter = BleFragmenter::with_limit(mtu, limit);
        self.reassembler = BleReassembler::with_limit(limit);
    }

    pub fn mtu(&self) -> usize {
        self.fragmenter.mtu()
    }

    /// Largest logical frame this link will accept.
    pub fn max_message(&self) -> usize {
        self.fragmenter.max_message()
    }
}

fn identity_scalar(seed: &[u8; 32]) -> [u8; 32] {
    let digest = Sha512::digest(seed);
    let mut scalar = [0u8; 32];
    scalar.copy_from_slice(&digest[..32]);
    scalar[0] &= 248;
    scalar[31] &= 127;
    scalar[31] |= 64;
    scalar
}

fn montgomery(public: &EndpointId) -> Result<[u8; 32]> {
    CompressedEdwardsY(*public.as_bytes())
        .decompress()
        .map(|point| point.to_montgomery().to_bytes())
        .ok_or_else(|| CoreError::protocol("peer identity is not a valid Ed25519 point"))
}

/// Static ECDH key shared by the two paired identities.
pub fn derive_key(
    local_secret: &[u8; 32],
    local: &EndpointId,
    peer: &EndpointId,
) -> Result<[u8; 32]> {
    let secret = StaticSecret::from(identity_scalar(local_secret));
    let peer_public = PublicKey::from(montgomery(peer)?);
    let shared = secret.diffie_hellman(&peer_public).to_bytes();
    let (first, second) = if local.to_string() <= peer.to_string() {
        (local.to_string(), peer.to_string())
    } else {
        (peer.to_string(), local.to_string())
    };
    let mut hasher = Sha256::new();
    hasher.update(b"airloom-ble-v1");
    hasher.update(shared);
    hasher.update(first.as_bytes());
    hasher.update(second.as_bytes());
    Ok(hasher.finalize().into())
}

fn proof(key: &[u8; 32], sender: &EndpointId, receiver: &EndpointId) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"airloom-ble-hello");
    hasher.update(key);
    hasher.update(sender.to_string().as_bytes());
    hasher.update(receiver.to_string().as_bytes());
    hex::encode(hasher.finalize())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Fills a caller-supplied buffer with fresh challenge bytes (used by hosts
/// that bind a per-connection nonce into their diagnostic log).
pub fn random_challenge() -> [u8; 16] {
    let mut nonce = [0u8; 16];
    rand::rng().fill_bytes(&mut nonce);
    nonce
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    fn pair() -> (EndpointId, [u8; 32], EndpointId, [u8; 32]) {
        let a = SecretKey::generate();
        let b = SecretKey::generate();
        (a.public(), a.to_bytes(), b.public(), b.to_bytes())
    }

    #[test]
    fn static_keys_agree_and_hellos_authenticate() {
        let (a_id, a_secret, b_id, b_secret) = pair();
        let ka = derive_key(&a_secret, &a_id, &b_id).unwrap();
        let kb = derive_key(&b_secret, &b_id, &a_id).unwrap();
        assert_eq!(ka, kb);

        let mut client = BleLink::new(a_id, a_secret, 244);
        let mut host = BleLink::new(b_id, b_secret, 244);
        let hello = client.hello(b_id).unwrap();
        for packet in &hello {
            host.receive(packet).unwrap();
        }
        assert!(host.is_ready());

        let host_reply = host.send(b"host-ready").unwrap();
        let mut client_out = None;
        for packet in &host_reply {
            let (rx, _) = client.receive(packet).unwrap();
            if rx.payload.is_some() {
                client_out = rx.payload;
            }
        }
        assert!(client.is_ready());
        assert_eq!(client_out.as_deref(), Some(&b"host-ready"[..]));
    }

    #[test]
    fn bad_proof_is_rejected() {
        let (a_id, a_secret, b_id, b_secret) = pair();
        let mut client = BleLink::new(a_id, a_secret, 244);
        let packets = client.hello(b_id).unwrap();
        let mut host = BleLink::new(b_id, b_secret, 244);
        let (_, _) = host.receive(&packets[0]).unwrap();
        // A different peer id yields a different proof.
        let (c_id, _, _, _) = pair();
        let key = derive_key(&b_secret, &b_id, &c_id).unwrap();
        let forged = Hello {
            v: BLE_LINK_VERSION,
            node: a_id.to_string(),
            proof: proof(&key, &a_id, &b_id),
        };
        let bytes = serde_json::to_vec(&forged).unwrap();
        let mut host = BleLink::new(b_id, b_secret, 4096);
        assert!(host.receive(&bytes).is_err());
    }
}
