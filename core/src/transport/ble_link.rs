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

/// 握手状态机：客户端必须验证主机回复中的 proof 后才允许进入 Ready。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinkState {
    /// 尚未收到对端 hello（主机默认状态）。
    AwaitingHello,
    /// 客户端已发出 hello 并安装会话密钥，正在等待主机加密回复。
    ClientAwaitingReply { peer: EndpointId },
    /// 双向 proof 均已验证，可以收发应用层加密帧。
    Ready,
}

/// Stateful, encrypted BLE control link for exactly one peer.
pub struct BleLink {
    local: EndpointId,
    secret: [u8; 32],
    peer: Option<EndpointId>,
    key: Option<[u8; 32]>,
    state: LinkState,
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
            state: LinkState::AwaitingHello,
            fragmenter: BleFragmenter::with_limit(mtu, max_message),
            reassembler: BleReassembler::with_limit(max_message),
        }
    }

    pub fn peer(&self) -> Option<EndpointId> {
        self.peer
    }

    pub fn is_ready(&self) -> bool {
        self.state == LinkState::Ready && self.key.is_some()
    }

    /// Authenticated session key, used to derive the WFD tunnel keys.
    /// 只有主机 proof 验证通过、链路进入 Ready 后才对外暴露。
    pub fn session_key(&self) -> Option<[u8; 32]> {
        if self.is_ready() {
            self.key
        } else {
            None
        }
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
        // hello 本身使用明文分片发送；主机此时尚未安装密钥。
        let out = self.fragmenter.fragment(&bytes)?;
        let mtu = self.fragmenter.mtu();
        let limit = self.fragmenter.max_message();
        self.peer = Some(peer);
        // 客户端需要会话密钥才能解密主机回复，但此时不能对外宣称 Ready，
        // 必须等待并验证主机回复中的 proof。
        self.key = Some(key);
        self.state = LinkState::ClientAwaitingReply { peer };
        self.fragmenter = BleFragmenter::with_key_and_limit(mtu, key, limit);
        self.reassembler = BleReassembler::with_key_and_limit(key, limit);
        Ok(out)
    }

    /// Accepts one GATT packet without a trust-store check (protocol tests and
    /// callers that authenticate peers elsewhere).
    pub fn receive(&mut self, packet: &[u8]) -> Result<(BleRx, Vec<Vec<u8>>)> {
        self.receive_authorized(packet, |_| true)
    }

    /// Accepts one GATT packet and consults `is_trusted` only after the peer's
    /// cryptographic proof has been verified, before marking the link ready,
    /// emitting the host reply, or letting any payload through.
    pub fn receive_authorized<F>(
        &mut self,
        packet: &[u8],
        mut is_trusted: F,
    ) -> Result<(BleRx, Vec<Vec<u8>>)>
    where
        F: FnMut(&EndpointId) -> bool,
    {
        let payload = match self.reassembler.push(packet, Instant::now()) {
            Ok(Some(payload)) => payload,
            Ok(None) => return Ok((BleRx::default(), Vec::new())),
            Err(err) => {
                if self.state != LinkState::Ready {
                    self.reset();
                }
                return Err(err);
            }
        };

        match self.state {
            LinkState::Ready => Ok((
                BleRx {
                    payload: Some(payload),
                    became_ready: false,
                },
                Vec::new(),
            )),
            LinkState::ClientAwaitingReply { peer } => {
                let key = self.key.ok_or_else(|| {
                    CoreError::protocol("client awaiting BLE reply without session key")
                })?;
                let verified = (|| -> Result<()> {
                    let hello: Hello = serde_json::from_slice(&payload)
                        .map_err(|e| CoreError::protocol(format!("bad BLE hello reply: {e}")))?;
                    if hello.v != BLE_LINK_VERSION {
                        return Err(CoreError::protocol("unsupported BLE link version"));
                    }
                    let sender: EndpointId = hello
                        .node
                        .parse()
                        .map_err(|e| CoreError::protocol(format!("bad BLE peer id: {e}")))?;
                    if sender != peer {
                        return Err(CoreError::Unauthorized(
                            "BLE hello reply came from an unexpected peer".into(),
                        ));
                    }
                    let expected = proof(&key, &peer, &self.local);
                    if !constant_time_eq(expected.as_bytes(), hello.proof.as_bytes()) {
                        return Err(CoreError::Unauthorized(
                            "BLE host hello proof did not verify".into(),
                        ));
                    }
                    if !is_trusted(&peer) {
                        return Err(CoreError::Unauthorized(format!(
                            "BLE peer {} is not paired",
                            peer
                        )));
                    }
                    Ok(())
                })();
                if let Err(err) = verified {
                    self.reset();
                    return Err(err);
                }
                self.state = LinkState::Ready;
                Ok((
                    BleRx {
                        payload: None,
                        became_ready: true,
                    },
                    Vec::new(),
                ))
            }
            LinkState::AwaitingHello => {
                let verified = (|| -> Result<(EndpointId, [u8; 32])> {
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
                    if !is_trusted(&peer) {
                        return Err(CoreError::Unauthorized(format!(
                            "BLE peer {} is not paired",
                            peer
                        )));
                    }
                    Ok((peer, key))
                })();
                let (peer, key) = match verified {
                    Ok(values) => values,
                    Err(err) => {
                        self.reset();
                        return Err(err);
                    }
                };

                self.peer = Some(peer);
                self.key = Some(key);
                self.state = LinkState::Ready;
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
        }
    }

    /// Encrypts and fragments one application payload.
    pub fn send(&mut self, payload: &[u8]) -> Result<Vec<Vec<u8>>> {
        if !self.is_ready() {
            return Err(CoreError::protocol("BLE link is not authenticated"));
        }
        self.fragmenter.fragment(payload)
    }

    /// Drops partial frames and any unverified/half-open handshake state.
    pub fn reset(&mut self) {
        let mtu = self.fragmenter.mtu();
        let limit = self.fragmenter.max_message();
        self.key = None;
        self.peer = None;
        self.state = LinkState::AwaitingHello;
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
    derive_key_with_context(local_secret, local, peer, b"airloom-ble-v1")
}

/// Static ECDH key with an explicit protocol domain, used by the LAN TCP link.
pub fn derive_lan_key(
    local_secret: &[u8; 32],
    local: &EndpointId,
    peer: &EndpointId,
) -> Result<[u8; 32]> {
    derive_key_with_context(local_secret, local, peer, b"airloom-lan-v1")
}

fn derive_key_with_context(
    local_secret: &[u8; 32],
    local: &EndpointId,
    peer: &EndpointId,
    context: &[u8],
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
    hasher.update(context);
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
        // 客户端仅发出 hello，未验证主机 proof 前不得就绪。
        assert!(!client.is_ready());
        assert!(client.session_key().is_none());
        assert!(client.send(b"too-early").is_err());

        let mut host_reply = Vec::new();
        for packet in &hello {
            let (_, out) = host.receive(packet).unwrap();
            host_reply.extend(out);
        }
        assert!(host.is_ready());
        assert!(!host_reply.is_empty());

        let mut became_ready = false;
        for packet in &host_reply {
            let (rx, _) = client.receive(packet).unwrap();
            became_ready |= rx.became_ready;
            assert!(rx.payload.is_none());
        }
        assert!(became_ready);
        assert!(client.is_ready());
        assert!(client.session_key().is_some());

        let host_payload = host.send(b"host-ready").unwrap();
        let mut client_out = None;
        for packet in &host_payload {
            let (rx, _) = client.receive(packet).unwrap();
            if rx.payload.is_some() {
                client_out = rx.payload;
            }
        }
        assert_eq!(client_out.as_deref(), Some(&b"host-ready"[..]));
    }

    #[test]
    fn untrusted_peer_is_rejected_and_link_reset() {
        let (a_id, a_secret, b_id, b_secret) = pair();
        let mut client = BleLink::new(a_id, a_secret, 244);
        let hello = client.hello(b_id).unwrap();
        let mut host = BleLink::new(b_id, b_secret, 244);
        for packet in &hello {
            let err = host.receive_authorized(packet, |_| false).unwrap_err();
            assert!(matches!(err, CoreError::Unauthorized(_)), "{err:?}");
            break;
        }
        assert!(!host.is_ready());
        assert!(host.peer().is_none());
        assert!(host.session_key().is_none());
        // 重置后仍可接受合法信任的握手。
        let mut host = BleLink::new(b_id, b_secret, 244);
        let mut reply = Vec::new();
        for packet in &hello {
            let (_, out) = host
                .receive_authorized(packet, |peer| *peer == a_id)
                .unwrap();
            reply.extend(out);
        }
        assert!(host.is_ready());
    }

    #[test]
    fn client_rejects_forged_host_reply_and_resets() {
        let (a_id, a_secret, b_id, b_secret) = pair();
        let mut client = BleLink::new(a_id, a_secret, 244);
        let hello = client.hello(b_id).unwrap();
        let mut host = BleLink::new(b_id, b_secret, 244);
        let mut reply = Vec::new();
        for packet in &hello {
            let (_, out) = host.receive(packet).unwrap();
            reply.extend(out);
        }
        // 主机回复 proof 篡改一位后必须被拒绝并重置链路。
        let mut forged = reply[0].clone();
        let last = forged.last_mut().unwrap();
        *last ^= 0x01;
        // 单分片 hello 的密文篡改会直接触发 AEAD 失败；多分片场景同样拒绝。
        let err = client.receive(&forged).unwrap_err();
        assert!(
            matches!(err, CoreError::Unauthorized(_) | CoreError::Protocol(_)),
            "unexpected error: {err:?}"
        );
        assert!(!client.is_ready());
        assert!(client.peer().is_none());
        assert!(client.session_key().is_none());
    }

    #[test]
    fn plaintext_frame_is_rejected_after_key_installed() {
        let (a_id, a_secret, b_id, b_secret) = pair();
        let mut client = BleLink::new(a_id, a_secret, 244);
        let hello = client.hello(b_id).unwrap();
        let mut host = BleLink::new(b_id, b_secret, 244);
        let mut reply = Vec::new();
        for packet in &hello {
            let (_, out) = host.receive(packet).unwrap();
            reply.extend(out);
        }
        for packet in &reply {
            client.receive(packet).unwrap();
        }
        assert!(client.is_ready());

        // 已安装密钥后，攻击者发来的明文分片必须被拒绝。
        let plaintext = BleFragmenter::new(244)
            .fragment(b"{\"t\":\"text\",\"text\":\"injected\"}")
            .unwrap();
        let err = client.receive(&plaintext[0]).unwrap_err();
        assert!(err.to_string().contains("plaintext"), "{err}");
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
        let forged_packets = BleFragmenter::new(4096).fragment(&bytes).unwrap();
        assert!(host.receive(&forged_packets[0]).is_err());
        assert!(!host.is_ready());
    }
}
