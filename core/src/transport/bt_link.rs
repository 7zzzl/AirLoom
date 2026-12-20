//! Encrypted control link over a classic-Bluetooth RFCOMM byte stream.
//!
//! RFCOMM hands us arbitrary `read()` chunks, while the authenticated protocol
//! in [`BleLink`] is packet oriented. `BtLink` adds a 4-byte big-endian length
//! prefix around every BLE packet so a stream reader can feed whatever it got:
//!
//! ```text
//! [len u32 BE][one BleLink packet] [len u32 BE][one BleLink packet] ...
//! ```
//!
//! The packets themselves are the existing hello/encrypted-fragment format, so
//! the RFCOMM transport inherits the same X25519 handshake and ChaCha20-Poly1305
//! confidentiality without a second protocol.

use iroh::EndpointId;

use crate::error::{CoreError, Result};

use super::ble_link::BleLink;

/// Hard cap for one length-prefixed frame (and for one logical payload).
///
/// Small files and clipboard images up to 20 MiB travel over the Bluetooth
/// RFCOMM link, so the cap accommodates 20 MiB payloads plus framing/base64.
pub const BT_FRAME_MAX: usize = 32 * 1024 * 1024;
/// Bytes of the big-endian frame length prefix.
const LENGTH_PREFIX: usize = 4;

/// Stateful RFCOMM link for one peer: framing around [`BleLink`].
pub struct BtLink {
    link: BleLink,
    rbuf: Vec<u8>,
    /// True when this end sent the client hello (as opposed to acting as host).
    client: bool,
}

impl BtLink {
    /// Creates a fresh link. `mtu` is the chosen RFCOMM chunk size.
    pub fn new(local: EndpointId, secret: [u8; 32], mtu: usize) -> Self {
        Self {
            link: BleLink::new_with_limit(local, secret, mtu, BT_FRAME_MAX),
            rbuf: Vec::new(),
            client: false,
        }
    }

    /// Sends the client hello and returns the framed bytes for the socket.
    /// The link is NOT ready until the host's encrypted reply and proof verify.
    pub fn attach_client(&mut self, peer: EndpointId) -> Result<Vec<u8>> {
        let packets = self.link.hello(peer)?;
        self.client = true;
        let mut out = Vec::new();
        for packet in packets {
            Self::push_frame(&mut out, &packet);
        }
        Ok(out)
    }

    /// Feeds bytes read from the socket without an external trust check.
    ///
    /// Returns `(bytes to write back to the socket, completed payloads)`.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<(Vec<u8>, Vec<Vec<u8>>)> {
        self.feed_authorized(bytes, |_| true)
    }

    /// Feeds bytes read from the socket, consulting `is_trusted` after the
    /// hello proof verifies and before the host reply is emitted or the link
    /// becomes ready.
    pub fn feed_authorized<F>(
        &mut self,
        bytes: &[u8],
        mut is_trusted: F,
    ) -> Result<(Vec<u8>, Vec<Vec<u8>>)>
    where
        F: FnMut(&EndpointId) -> bool,
    {
        self.rbuf.extend_from_slice(bytes);

        let mut frames = Vec::new();
        let mut offset = 0usize;
        while self.rbuf.len() - offset >= LENGTH_PREFIX {
            let len = u32::from_be_bytes(
                self.rbuf[offset..offset + LENGTH_PREFIX]
                    .try_into()
                    .expect("length prefix is four bytes"),
            ) as usize;
            if len == 0 || len > BT_FRAME_MAX {
                self.rbuf.clear();
                return Err(CoreError::protocol(format!(
                    "Bluetooth frame length {len} is outside 1..={BT_FRAME_MAX}"
                )));
            }
            if self.rbuf.len() - offset < LENGTH_PREFIX + len {
                break;
            }
            let start = offset + LENGTH_PREFIX;
            frames.push(self.rbuf[start..start + len].to_vec());
            offset = start + len;
        }
        if offset > 0 {
            self.rbuf.drain(..offset);
        }

        let mut out = Vec::new();
        let mut payloads = Vec::new();
        for frame in frames {
            let (rx, packets) = match self.link.receive_authorized(&frame, &mut is_trusted) {
                Ok(result) => result,
                Err(err) => {
                    self.link.reset();
                    self.rbuf.clear();
                    return Err(err);
                }
            };
            for packet in packets {
                Self::push_frame(&mut out, &packet);
            }
            if let Some(payload) = rx.payload {
                if self.link.is_ready() {
                    payloads.push(payload);
                } else {
                    // A payload surfaced before Ready can only be a protocol
                    // violation; never hand it to the application layer.
                    return Err(CoreError::protocol(
                        "Bluetooth payload arrived before link authentication",
                    ));
                }
            }
        }
        Ok((out, payloads))
    }

    /// Encrypts and frames one application payload.
    pub fn send(&mut self, payload: &[u8]) -> Result<Vec<u8>> {
        let packets = self.link.send(payload)?;
        let mut out = Vec::new();
        for packet in packets {
            Self::push_frame(&mut out, &packet);
        }
        Ok(out)
    }

    pub fn is_ready(&self) -> bool {
        self.link.is_ready()
    }

    pub fn is_client(&self) -> bool {
        self.client
    }

    pub fn peer(&self) -> Option<EndpointId> {
        self.link.peer()
    }

    pub fn session_key(&self) -> Option<[u8; 32]> {
        self.link.session_key()
    }

    pub fn mtu(&self) -> usize {
        self.link.mtu()
    }

    pub fn max_message(&self) -> usize {
        self.link.max_message()
    }

    /// Drops partial frames and the session key after a disconnect.
    pub fn reset(&mut self) {
        self.link.reset();
        self.rbuf.clear();
        self.client = false;
    }

    fn push_frame(out: &mut Vec<u8>, packet: &[u8]) {
        out.extend_from_slice(&(packet.len() as u32).to_be_bytes());
        out.extend_from_slice(packet);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (EndpointId, [u8; 32], EndpointId, [u8; 32]) {
        let a = iroh::SecretKey::generate();
        let b = iroh::SecretKey::generate();
        (a.public(), a.to_bytes(), b.public(), b.to_bytes())
    }

    #[test]
    fn hello_and_payloads_survive_stream_chunking() {
        let (a_id, a_secret, b_id, b_secret) = pair();
        let mut client = BtLink::new(a_id, a_secret, 244);
        let mut host = BtLink::new(b_id, b_secret, 244);

        let hello = client.attach_client(b_id).unwrap();
        assert!(!client.is_ready(), "客户端在验证主机 proof 前不得就绪");
        assert!(client.send(b"too-early").is_err());
        assert!(!host.is_ready());

        // Feed the hello in awkward chunk sizes, like RFCOMM read() would.
        let mut payloads = Vec::new();
        let mut out = Vec::new();
        for chunk in hello.chunks(7) {
            let (write, done) = host.feed(chunk).unwrap();
            out.extend_from_slice(&write);
            payloads.extend(done);
        }
        assert!(host.is_ready());
        assert_eq!(host.peer(), Some(a_id));
        assert!(payloads.is_empty());
        assert!(!out.is_empty());

        // 客户端验证主机回复后才进入 Ready。
        let mut became_ready = false;
        for chunk in out.chunks(5) {
            let (_, done) = client.feed(chunk).unwrap();
            became_ready |= client.is_ready();
            assert!(done.is_empty());
        }
        assert!(became_ready);
        assert!(client.is_ready());

        let wire = client.send(b"rfcomm payload").unwrap();
        let (_, done) = host.feed(&wire).unwrap();
        assert_eq!(done, vec![b"rfcomm payload".to_vec()]);
    }

    #[test]
    fn large_payload_crosses_the_frame_layer() {
        let (a_id, a_secret, b_id, b_secret) = pair();
        let mut client = BtLink::new(a_id, a_secret, 4096);
        let mut host = BtLink::new(b_id, b_secret, 4096);

        let hello = client.attach_client(b_id).unwrap();
        let (reply, _) = host.feed(&hello).unwrap();
        assert!(host.is_ready());
        let (_, done) = client.feed(&reply).unwrap();
        assert!(done.is_empty());
        assert!(client.is_ready());

        let payload = vec![0xA5u8; 200 * 1024];
        let wire = client.send(&payload).unwrap();
        assert!(wire.len() > payload.len());

        let mut done = Vec::new();
        for chunk in wire.chunks(997) {
            let (write, payloads) = host.feed(chunk).unwrap();
            assert!(write.is_empty());
            done.extend(payloads);
        }
        assert_eq!(done, vec![payload]);
    }

    #[test]
    fn oversized_and_zero_length_frames_error_without_panicking() {
        let (a_id, a_secret, _, _) = pair();
        let mut link = BtLink::new(a_id, a_secret, 244);

        assert!(link.feed(&[0, 0, 0, 0]).is_err());
        let too_big = ((BT_FRAME_MAX + 1) as u32).to_be_bytes();
        assert!(link.feed(&too_big).is_err());
        assert!(link.feed(&[0xFF, 0xFF, 0xFF, 0xFF, 0x00]).is_err());
    }

    #[test]
    fn fragmented_frame_waits_for_the_rest() {
        let (a_id, a_secret, b_id, b_secret) = pair();
        let mut client = BtLink::new(a_id, a_secret, 244);
        let mut host = BtLink::new(b_id, b_secret, 244);

        let hello = client.attach_client(b_id).unwrap();
        let (write, done) = host.feed(&hello[..5]).unwrap();
        assert!(write.is_empty());
        assert!(done.is_empty());
        assert!(!host.is_ready());

        let (write, _) = host.feed(&hello[5..]).unwrap();
        assert!(!write.is_empty());
        assert!(host.is_ready());
    }

    #[test]
    fn untrusted_host_handshake_is_rejected_without_reply() {
        let (a_id, a_secret, b_id, b_secret) = pair();
        let mut client = BtLink::new(a_id, a_secret, 244);
        let mut host = BtLink::new(b_id, b_secret, 244);
        let hello = client.attach_client(b_id).unwrap();
        let err = host
            .feed_authorized(&hello, |_| false)
            .expect_err("untrusted peer must be rejected");
        assert!(matches!(err, CoreError::Unauthorized(_)), "{err:?}");
        assert!(!host.is_ready());
        assert!(host.peer().is_none());

        // 客户端收到非法回复帧必须重置链路并保持未就绪。
        let mut forged = Vec::new();
        forged.extend_from_slice(&4u32.to_be_bytes());
        forged.extend_from_slice(b"junk");
        assert!(client.feed(&forged).is_err());
        assert!(!client.is_ready());
        assert!(client.session_key().is_none());
    }

    #[test]
    fn send_requires_a_ready_link() {
        let (a_id, a_secret, b_id, _) = pair();
        let mut link = BtLink::new(a_id, a_secret, 244);
        assert!(link.send(b"nope").is_err());
        assert!(!link.is_ready());
        let _hello = link.attach_client(b_id).unwrap();
        assert!(!link.is_ready(), "客户端必须等待主机 proof 验证");
        assert!(link.send(b"still-nope").is_err());
    }
}
