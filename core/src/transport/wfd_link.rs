//! Encrypted, multiplexed byte tunnel carried by the on-demand Wi-Fi Direct
//! TCP socket (also reused by the LAN and Bluetooth tunnels).
//!
//! The phone and the Windows host already share an authenticated BLE session
//! key. That long-term key is only used to authenticate a fresh v2 handshake;
//! it never encrypts tunnel frames directly. Each connection generates an
//! ephemeral X25519 key pair and a 32-byte nonce, authenticates its Hello with
//! HMAC-SHA256, and derives independent directional ChaCha20-Poly1305 keys
//! with HKDF-SHA256 from the new ECDH secret. Reconnecting therefore never
//! reuses a key/nonce pair even though the application counter starts at zero.
//!
//! Wire frames all start with `[AWF1][version=2 u8][type u8]`:
//! - `type = 0x80` is the fixed-size handshake Hello (167 bytes total).
//! - `type = 0..3` is an encrypted frame with plaintext header
//!   `[kind u8][stream u32 BE][counter u64 BE][len u32 BE]` (22 bytes total
//!   before the Poly1305 tag and ciphertext). The AEAD AAD binds that header
//!   and the one-time token hash. The legacy v1 derivation is intentionally
//!   not accepted: any other version is a fatal protocol error.
//!
//! Streams mirror the QUIC `open_bi`/`accept_bi` contract so the existing
//! `0x02 Data` handlers, `CHUNK_SIZE` (512 KiB) chunking and resume logic are reused.
//! Both stream methods wait for an authenticated handshake or a closed tunnel.

use std::collections::{HashMap, HashSet};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::task::{Context, Poll};

use async_trait::async_trait;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hmac::{Hmac, Mac};
use iroh::EndpointId;
use rand::RngCore;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::mpsc;
use x25519_dalek::{PublicKey, StaticSecret};

use crate::error::{CoreError, Result};
use crate::log_warn;
use crate::transport::{BiStream, ChannelKind, ConnectionHandle};

const MAGIC: &[u8; 4] = b"AWF1";
const VERSION: u8 = 2;
const HEADER_LEN: usize = 22;
const TAG_LEN: usize = 16;
const MAX_FRAME: usize = 64 * 1024 * 1024 + TAG_LEN;
/// Wire type reserved for the unencrypted-but-authenticated Hello frame. Data
/// frame kinds are 0..=3, so the two grammars can never overlap.
const HELLO_TYPE: u8 = 0x80;
/// Fixed Hello length keeps reassembly trivial:
/// `[magic 4][ver 1][type 1][role 1][sender 32][receiver 32][ephemeral 32]
///  [nonce 32][HMAC-SHA256 32]` = 167 bytes.
const HELLO_LEN: usize = 167;
const HELLO_BODY_LEN: usize = HELLO_LEN - 32;
const NONCE_LEN: usize = 32;
const HELLO_MAC_LABEL: &[u8] = b"airloom-wfd-v2 hello\0";
const HKDF_SALT_LABEL: &[u8] = b"airloom-wfd-v2 salt\0";
const HKDF_INFO_LABEL: &[u8] = b"airloom-wfd-v2 session keys\0";
/// Upper bound on unread/queued receive bytes for one stream, including bytes
/// already handed to a `WfdReader` but not yet consumed by its caller. This is
/// only the last-resort guard; platform reader threads apply backpressure well
/// below it (currently 1 MiB) so the TCP window throttles the sender instead
/// of ever tripping this fatal limit.
const MAX_STREAM_BUFFER_BYTES: usize = 8 * 1024 * 1024;
/// Largest payload emitted in a single encrypted Data frame. Larger writes are
/// split into partial writes so `write_all` iterates, keeping any frame (even a
/// 64 MiB image blob) bounded and preventing long `send_lock` monopolization.
const MAX_DATA_FRAME_BYTES: usize = 256 * 1024;
/// Upper bound on local streams that still own a send half. The receive
/// router is bounded separately so a closed send half cannot pin memory.
const MAX_CONCURRENT_STREAMS: usize = 64;
/// Incoming streams waiting for `accept_bi` are bounded to avoid an
/// unbounded accept queue when the local consumer stops accepting.
const MAX_PENDING_ACCEPTS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WfdRole {
    Host,
    Client,
}

impl WfdRole {
    fn send_direction(self) -> u8 {
        match self {
            WfdRole::Host => 0,
            WfdRole::Client => 1,
        }
    }

    fn from_wire(value: u8) -> Option<Self> {
        match value {
            0 => Some(WfdRole::Host),
            1 => Some(WfdRole::Client),
            _ => None,
        }
    }

    fn peer(self) -> Self {
        match self {
            WfdRole::Host => WfdRole::Client,
            WfdRole::Client => WfdRole::Host,
        }
    }

    fn receive_direction(self) -> u8 {
        1 - self.send_direction()
    }

    fn first_stream_id(self) -> u32 {
        match self {
            // Even ids belong to the host, odd ids to the phone.
            WfdRole::Host => 2,
            WfdRole::Client => 1,
        }
    }

    /// Only the initiator may send `Open`; its parity is the opposite of the
    /// local sender's parity. Data/Fin/Reset may be sent by either side on the
    /// same stream id.
    fn peer_owns_stream(self, stream: u32) -> bool {
        stream != 0 && stream % 2 == u32::from(self.receive_direction())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum FrameKind {
    Open = 0,
    Data = 1,
    Fin = 2,
    Reset = 3,
    /// Authenticated empty frame that refreshes the peer's link-idle lease
    /// without opening a stream or carrying application data.
    Ping = 4,
}

impl FrameKind {
    fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(FrameKind::Open),
            1 => Some(FrameKind::Data),
            2 => Some(FrameKind::Fin),
            3 => Some(FrameKind::Reset),
            4 => Some(FrameKind::Ping),
            _ => None,
        }
    }
}

fn hello_mac(master: &[u8; 32], body: &[u8]) -> [u8; 32] {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(master)
        .expect("HMAC-SHA256 accepts keys of any length");
    mac.update(HELLO_MAC_LABEL);
    mac.update(body);
    mac.finalize().into_bytes().into()
}

fn verify_hello_mac(master: &[u8; 32], frame: &[u8; HELLO_LEN]) -> bool {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(master)
        .expect("HMAC-SHA256 accepts keys of any length");
    mac.update(HELLO_MAC_LABEL);
    mac.update(&frame[..HELLO_BODY_LEN]);
    // `verify_slice` is constant-time for the fixed-size tag.
    mac.verify_slice(&frame[HELLO_BODY_LEN..]).is_ok()
}

/// Builds `[magic][ver][Hello type][role][sender][receiver][ephemeral pk]
/// [nonce][HMAC-SHA256(master, domain || all preceding bytes)]`.
fn build_hello(
    role: WfdRole,
    local: &EndpointId,
    remote: &EndpointId,
    ephemeral_public: &[u8; 32],
    nonce: &[u8; NONCE_LEN],
    master: &[u8; 32],
) -> [u8; HELLO_LEN] {
    let mut frame = [0u8; HELLO_LEN];
    frame[..4].copy_from_slice(MAGIC);
    frame[4] = VERSION;
    frame[5] = HELLO_TYPE;
    frame[6] = role.send_direction();
    frame[7..39].copy_from_slice(local.as_bytes());
    frame[39..71].copy_from_slice(remote.as_bytes());
    frame[71..103].copy_from_slice(ephemeral_public);
    frame[103..135].copy_from_slice(nonce);
    let tag = hello_mac(master, &frame[..HELLO_BODY_LEN]);
    frame[HELLO_BODY_LEN..].copy_from_slice(&tag);
    frame
}

fn hkdf_extract(salt: &[u8; 32], ikm: &[u8; 32]) -> [u8; 32] {
    let mut extract = <Hmac<Sha256> as Mac>::new_from_slice(salt)
        .expect("HMAC-SHA256 accepts keys of any length");
    extract.update(ikm);
    extract.finalize().into_bytes().into()
}

fn hkdf_expand_block(
    prk: &[u8; 32],
    info: &[u8],
    previous: Option<&[u8; 32]>,
    counter: u8,
) -> [u8; 32] {
    let mut expand =
        <Hmac<Sha256> as Mac>::new_from_slice(prk).expect("HMAC-SHA256 accepts keys of any length");
    if let Some(previous) = previous {
        expand.update(previous);
    }
    expand.update(info);
    expand.update(&[counter]);
    expand.finalize().into_bytes().into()
}

/// RFC 5869 HKDF-SHA256 (Extract + Expand for two blocks) with session- and
/// direction-specific input key material. `shared` is the fresh X25519 secret,
/// `master` is only the IKM (never a raw AEAD key), and both nonces are ordered
/// host-first in the salt. The transcript digest, both identities and both role
/// bytes in `info` prevent reflection/direction or identity confusion.
///
/// Output block 1 is always the host->client key and block 2 the
/// client->host key; this function returns `(send_key, recv_key)` for `role`.
fn derive_session_keys(
    role: WfdRole,
    local: &EndpointId,
    remote: &EndpointId,
    master: &[u8; 32],
    shared: &[u8; 32],
    token_hash: &[u8; 16],
    local_nonce: &[u8; NONCE_LEN],
    local_hello: &[u8; HELLO_LEN],
    peer_hello: &[u8; HELLO_LEN],
) -> ([u8; 32], [u8; 32]) {
    let mut salt_input = Sha256::new();
    salt_input.update(HKDF_SALT_LABEL);
    salt_input.update(shared);
    match role {
        WfdRole::Host => {
            salt_input.update(local_nonce);
            salt_input.update(&peer_hello[103..135]);
        }
        WfdRole::Client => {
            salt_input.update(&peer_hello[103..135]);
            salt_input.update(local_nonce);
        }
    }
    let salt: [u8; 32] = salt_input.finalize().into();
    let prk = hkdf_extract(&salt, master);

    let mut transcript = Sha256::new();
    let (host_id, client_id) = match role {
        WfdRole::Host => {
            transcript.update(local_hello);
            transcript.update(peer_hello);
            (local, remote)
        }
        WfdRole::Client => {
            transcript.update(peer_hello);
            transcript.update(local_hello);
            (remote, local)
        }
    };

    let mut info = Vec::with_capacity(HKDF_INFO_LABEL.len() + 32 + 16 + 64 + 2);
    info.extend_from_slice(HKDF_INFO_LABEL);
    info.extend_from_slice(&transcript.finalize());
    info.extend_from_slice(token_hash);
    info.extend_from_slice(host_id.as_bytes());
    info.extend_from_slice(client_id.as_bytes());
    info.extend_from_slice(&[
        WfdRole::Host.send_direction(),
        WfdRole::Client.send_direction(),
    ]);

    let host_to_client = hkdf_expand_block(&prk, &info, None, 1);
    let client_to_host = hkdf_expand_block(&prk, &info, Some(&host_to_client), 2);
    match role {
        WfdRole::Host => (host_to_client, client_to_host),
        WfdRole::Client => (client_to_host, host_to_client),
    }
}

struct SessionKeys {
    send_key: [u8; 32],
    recv_key: [u8; 32],
}

struct HandshakeState {
    /// Long-term BLE session key, retained only until the handshake completes.
    master: Option<[u8; 32]>,
    /// Ephemeral X25519 scalar. Dropped (not exported/logged) once both
    /// authenticated Hellos have been processed.
    local_secret: Option<StaticSecret>,
    local_nonce: [u8; NONCE_LEN],
    local_hello: [u8; HELLO_LEN],
    /// Raw authenticated peer Hello, needed for the canonical transcript.
    peer_hello: Option<[u8; HELLO_LEN]>,
    /// Raw X25519 shared secret; moved into the salt and zeroed on completion.
    peer_shared: Option<[u8; 32]>,
    keys: Option<SessionKeys>,
}

impl HandshakeState {
    /// Best-effort zeroization and release of every handshake-only secret.
    fn wipe(&mut self) {
        self.keys = None;
        self.peer_hello = None;
        if let Some(mut shared) = self.peer_shared.take() {
            shared.fill(0);
        }
        if let Some(mut master) = self.master.take() {
            master.fill(0);
        }
        self.local_secret = None;
        self.local_nonce.fill(0);
        self.local_hello.fill(0);
    }
}

fn nonce(direction: u8, counter: u64) -> Nonce {
    let mut bytes = [0u8; 12];
    bytes[0] = direction;
    bytes[4..].copy_from_slice(&counter.to_be_bytes());
    *Nonce::from_slice(&bytes)
}

fn seal(key: &[u8; 32], nonce: &Nonce, aad: &[u8], plain: &[u8]) -> Result<Vec<u8>> {
    let cipher = ChaCha20Poly1305::new(Key::from_slice(key));
    cipher
        .encrypt(nonce, Payload { msg: plain, aad })
        .map_err(|_| CoreError::protocol("WFD frame encryption failed"))
}

fn open(key: &[u8; 32], nonce: &Nonce, aad: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>> {
    let cipher = ChaCha20Poly1305::new(Key::from_slice(key));
    cipher
        .decrypt(
            nonce,
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map_err(|_| CoreError::protocol("WFD frame authentication failed"))
}

type Sink = Arc<dyn Fn(Vec<u8>) + Send + Sync>;

struct Stream {
    tx: mpsc::UnboundedSender<Vec<u8>>,
    /// Shared with the matching `WfdReader`; counts bytes still queued in the
    /// channel plus bytes buffered in the reader and not yet consumed.
    queued_bytes: Arc<AtomicUsize>,
}

struct Inner {
    role: WfdRole,
    local: EndpointId,
    remote: EndpointId,
    channel: ChannelKind,
    /// Per-connection handshake state and, once authenticated, its unique
    /// directional AEAD keys. No static master-derived tunnel key exists.
    crypto: Mutex<HandshakeState>,
    /// Set exactly once by `start_handshake` under `send_lock`, so the Hello
    /// is always emitted before any encrypted frame from this endpoint.
    hello_started: AtomicBool,
    /// True only after both authenticated Hellos were processed and fresh keys
    /// were installed. `is_online()` also requires the transport to be open.
    handshake_ready: AtomicBool,
    /// Wakes `open_bi`/`accept_bi` waiters when the handshake succeeds.
    handshake_tx: tokio::sync::watch::Sender<bool>,
    token_hash: [u8; 16],
    sink: Sink,
    /// Serializes counter allocation, sealing and the socket write so frames
    /// reach the peer in counter order and never interleave on the wire.
    send_lock: Mutex<()>,
    send_counter: AtomicU64,
    last_recv_counter: Mutex<Option<u64>>,
    next_stream: AtomicU32,
    /// Serializes local stream-id allocation together with sending `Open` so
    /// peers observe strictly increasing ids and the high-water check below
    /// cannot reject a legitimate concurrently opened stream.
    open_stream_lock: Mutex<()>,
    /// Streams whose local send half is still open. `poll_shutdown` (and an
    /// `OwnedWriter` dropped without shutdown) removes the entry immediately.
    streams: Mutex<HashSet<u32>>,
    /// Receive routing entries for live `WfdReader`s. Dropping the reader or
    /// receiving Fin/Reset removes its entry and releases queued frames.
    receivers: Mutex<HashMap<u32, Stream>>,
    /// High-water mark of authenticated inbound `Open` ids. The peer allocates
    /// monotonically, so a reused or out-of-order id is a protocol error.
    last_inbound_stream: AtomicU32,
    pending_accepts: AtomicUsize,
    accept_tx: mpsc::UnboundedSender<BiStream>,
    /// Kept behind an async mutex so multiple waiters can queue without any
    /// of them taking (and losing on cancellation) the sole receiver.
    accept_rx: tokio::sync::Mutex<mpsc::UnboundedReceiver<BiStream>>,
    rx_buf: Mutex<Vec<u8>>,
    /// Set after a frame fails authentication/framing checks. The next frame
    /// boundary is located by scanning for the magic prefix rather than by
    /// trusting the unauthenticated length field that just failed.
    rx_syncing: AtomicBool,
    self_ref: Mutex<Weak<Inner>>,
    online: AtomicBool,
    closed: tokio::sync::watch::Sender<bool>,
}

impl Inner {
    fn is_authenticated(&self) -> bool {
        self.online.load(Ordering::SeqCst) && self.handshake_ready.load(Ordering::Acquire)
    }

    fn send_frame(&self, kind: FrameKind, stream: u32, payload: &[u8]) -> Result<()> {
        if payload.len() > MAX_FRAME {
            return Err(CoreError::protocol("WFD frame too large"));
        }
        // The same lock that `start_handshake` uses while emitting Hello also
        // serializes key lookup, counter allocation, sealing and the socket
        // write. A frame can therefore never precede our Hello, and frames reach
        // the peer in counter order without interleaving.
        let _send = self.send_lock.lock().unwrap_or_else(|e| e.into_inner());
        if !self.is_authenticated() {
            return Err(CoreError::NoSession);
        }
        let send_key = {
            let state = self.crypto.lock().unwrap_or_else(|e| e.into_inner());
            state
                .keys
                .as_ref()
                .map(|keys| keys.send_key)
                .ok_or(CoreError::NoSession)?
        };
        let counter = self.send_counter.fetch_add(1, Ordering::Relaxed);
        let mut header = [0u8; HEADER_LEN];
        header[..4].copy_from_slice(MAGIC);
        header[4] = VERSION;
        header[5] = kind as u8;
        header[6..10].copy_from_slice(&stream.to_be_bytes());
        header[10..18].copy_from_slice(&counter.to_be_bytes());
        header[18..22].copy_from_slice(&(payload.len() as u32).to_be_bytes());

        let mut aad = Vec::with_capacity(HEADER_LEN + 16);
        aad.extend_from_slice(&header);
        aad.extend_from_slice(&self.token_hash);
        let direction = self.role.send_direction();
        let sealed = seal(&send_key, &nonce(direction, counter), &aad, payload)?;
        let mut frame = Vec::with_capacity(HEADER_LEN + sealed.len());
        frame.extend_from_slice(&header);
        frame.extend_from_slice(&sealed);
        (self.sink)(frame);
        Ok(())
    }

    /// Verifies a peer Hello using the long-term key only as the HMAC key.
    /// A Hello is accepted at most once. If our own Hello was already started,
    /// this atomically installs fresh keys and wakes `open_bi`/`accept_bi`.
    fn accept_hello(&self, frame: &[u8; HELLO_LEN]) -> Result<()> {
        let mut state = self.crypto.lock().unwrap_or_else(|e| e.into_inner());
        if state.keys.is_some() || state.peer_hello.is_some() {
            return Err(CoreError::protocol("duplicate WFD handshake hello"));
        }
        let Some(master) = state.master else {
            return Err(CoreError::NoSession);
        };
        // Authenticate before interpreting any peer-controlled field. A bad MAC
        // is a fatal handshake failure, never a fallback to v1 or a static key.
        if !verify_hello_mac(&master, frame) {
            return Err(CoreError::protocol("WFD handshake authentication failed"));
        }
        let Some(peer_role) = WfdRole::from_wire(frame[6]) else {
            return Err(CoreError::protocol("invalid WFD handshake role"));
        };
        if peer_role != self.role.peer() {
            return Err(CoreError::protocol("invalid WFD handshake role"));
        }
        if frame[7..39] != self.remote.as_bytes()[..] || frame[39..71] != self.local.as_bytes()[..]
        {
            return Err(CoreError::protocol(
                "WFD handshake identity does not match this connection",
            ));
        }
        let ephemeral: [u8; 32] = frame[71..103]
            .try_into()
            .expect("fixed Hello ephemeral key offset");
        if ephemeral.iter().all(|byte| *byte == 0) {
            return Err(CoreError::protocol("invalid WFD handshake ephemeral key"));
        }
        let Some(local_secret) = state.local_secret.as_ref() else {
            return Err(CoreError::NoSession);
        };
        let shared = local_secret.diffie_hellman(&PublicKey::from(ephemeral));
        let shared_bytes = shared.to_bytes();
        if shared_bytes.iter().all(|byte| *byte == 0) {
            return Err(CoreError::protocol("invalid WFD handshake shared secret"));
        }
        state.peer_hello = Some(*frame);
        state.peer_shared = Some(shared_bytes);
        self.try_complete_handshake(&mut state);
        Ok(())
    }

    /// Derives the session keys as soon as both the local Hello has been
    /// started and the peer Hello has been authenticated. The master and local
    /// ephemeral private key are released here; they are never used as AEAD keys.
    fn try_complete_handshake(&self, state: &mut HandshakeState) {
        if state.keys.is_some()
            || !self.hello_started.load(Ordering::Acquire)
            || state.peer_hello.is_none()
            || state.peer_shared.is_none()
            || state.master.is_none()
            || state.local_secret.is_none()
        {
            return;
        }
        let peer_hello = state.peer_hello.take().expect("checked above");
        let mut shared = state.peer_shared.take().expect("checked above");
        let mut master = state.master.take().expect("checked above");
        let (send_key, recv_key) = derive_session_keys(
            self.role,
            &self.local,
            &self.remote,
            &master,
            &shared,
            &self.token_hash,
            &state.local_nonce,
            &state.local_hello,
            &peer_hello,
        );
        master.fill(0);
        shared.fill(0);
        // Dropping the only copy of the ephemeral private scalar and clearing
        // `master` above means neither is retained after key establishment.
        state.local_secret = None;
        state.keys = Some(SessionKeys { send_key, recv_key });
        self.handshake_ready.store(true, Ordering::Release);
        self.handshake_tx.send_replace(true);
    }

    fn push_incoming(&self, stream: u32, data: Vec<u8>) -> Result<()> {
        // An empty Data frame carries no bytes; enqueueing an empty chunk would
        // make an AsyncRead return Ok with zero filled bytes (an apparent EOF).
        if data.is_empty() {
            return Ok(());
        }
        let (tx, queued_bytes) = {
            let receivers = self.receivers.lock().unwrap_or_else(|e| e.into_inner());
            match receivers.get(&stream) {
                Some(receiver) => (receiver.tx.clone(), receiver.queued_bytes.clone()),
                None => {
                    return Err(CoreError::protocol(
                        "WFD data frame for an unknown or closed stream",
                    ))
                }
            }
        };
        let len = data.len();
        // Reserve first, then enqueue, so the reader can never consume bytes
        // that were not accounted for. Exceeding the limit is a fatal protocol
        // error (the caller tears the connection down), never a silent drop.
        queued_bytes
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                current
                    .checked_add(len)
                    .filter(|next| *next <= MAX_STREAM_BUFFER_BYTES)
            })
            .map_err(|_| CoreError::protocol("WFD stream receive buffer limit exceeded"))?;
        if tx.send(data).is_err() {
            queued_bytes.fetch_sub(len, Ordering::AcqRel);
            return Err(CoreError::protocol("WFD stream receiver already closed"));
        }
        Ok(())
    }

    fn open_stream(&self, stream: u32) -> Result<()> {
        let Some(inner) = self
            .self_ref
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade()
        else {
            return Err(CoreError::NoSession);
        };
        let (tx, rx) = mpsc::unbounded_channel();
        let queued_bytes = Arc::new(AtomicUsize::new(0));
        let mut streams = self.streams.lock().unwrap_or_else(|e| e.into_inner());
        if streams.contains(&stream) {
            return Err(CoreError::protocol("duplicate WFD stream id"));
        }
        let mut receivers = self.receivers.lock().unwrap_or_else(|e| e.into_inner());
        if receivers.contains_key(&stream) {
            return Err(CoreError::protocol("duplicate WFD stream id"));
        }
        // A half-closed stream can be present in only one of the two tables
        // (send-only after its reader was dropped, or receive-only after local
        // shutdown). Count the union so independently capped halves can never
        // together exceed the advertised concurrent-stream limit.
        let active = receivers.len()
            + streams
                .iter()
                .filter(|id| !receivers.contains_key(id))
                .count();
        if active >= MAX_CONCURRENT_STREAMS {
            return Err(CoreError::protocol("WFD concurrent stream limit exceeded"));
        }
        self.pending_accepts
            .try_update(Ordering::AcqRel, Ordering::Acquire, |pending| {
                (pending < MAX_PENDING_ACCEPTS).then_some(pending + 1)
            })
            .map_err(|_| CoreError::protocol("WFD pending accept queue limit exceeded"))?;
        streams.insert(stream);
        receivers.insert(
            stream,
            Stream {
                tx,
                queued_bytes: queued_bytes.clone(),
            },
        );
        let writer = OwnedWriter {
            inner: inner.clone(),
            stream,
            closed: false,
        };
        let queued = self.accept_tx.send(BiStream {
            send: Box::new(writer),
            recv: Box::new(WfdReader {
                rx,
                buffer: Vec::new(),
                offset: 0,
                inner: Arc::downgrade(&inner),
                stream,
                queued_bytes,
            }),
        });
        if queued.is_err() {
            streams.remove(&stream);
            receivers.remove(&stream);
            self.pending_accepts.fetch_sub(1, Ordering::AcqRel);
            return Err(CoreError::NoSession);
        }
        Ok(())
    }

    /// Releases both halves of a stream entry. Called on Fin/Reset (the peer's
    /// send half is finished) and when a local open/write fails. A queued
    /// reader still drains already-enqueued frames before observing EOF.
    fn close_stream(&self, stream: u32) {
        self.streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&stream);
        self.receivers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&stream);
    }

    /// Retires only the local send half after sending Fin. The receive route
    /// stays alive for as long as its `WfdReader` exists so request/response
    /// streams can still read the peer's reply after a half-close.
    fn finish_local_stream(&self, stream: u32) {
        self.streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&stream);
    }

    /// Consumes complete handshake and encrypted frames and returns
    /// `(consumed_bytes, rejected_candidates)`.
    ///
    /// Hello frames are fixed-size and must authenticate before they can
    /// establish keys. Encrypted frames are accepted only after that point.
    /// Their replay counter advances only after AEAD authentication succeeds;
    /// unauthenticated tampered candidates are discarded and the parser scans
    /// forward for magic without trusting a forged length or moving the replay
    /// window. A non-increasing counter on an authentic frame remains fatal.
    fn process(&self, data: &[u8]) -> Result<(usize, usize)> {
        let mut offset = 0usize;
        let mut rejected = 0usize;
        let mut syncing = self.rx_syncing.load(Ordering::SeqCst);
        while offset < data.len() {
            if syncing {
                let rest = &data[offset..];
                if let Some(found) = rest.windows(MAGIC.len()).position(|window| window == MAGIC) {
                    offset += found;
                    syncing = false;
                } else {
                    // Keep a possibly split magic prefix for the next feed.
                    let keep = rest.len().min(MAGIC.len() - 1);
                    offset = data.len() - keep;
                    break;
                }
            }
            let remaining = data.len() - offset;
            // Need magic + version + wire type to tell the two grammars apart.
            if remaining < 6 {
                break;
            }
            if &data[offset..offset + 4] != MAGIC {
                rejected += 1;
                syncing = true;
                offset += 1;
                continue;
            }
            let version = data[offset + 4];
            if version != VERSION {
                // This also catches a legacy v1 connection immediately. We
                // never reinterpret an old header with the new key schedule.
                return Err(CoreError::protocol(format!(
                    "unsupported WFD protocol version {version}"
                )));
            }
            let wire_type = data[offset + 5];
            if wire_type == HELLO_TYPE {
                if remaining < HELLO_LEN {
                    break;
                }
                let hello: [u8; HELLO_LEN] = data[offset..offset + HELLO_LEN]
                    .try_into()
                    .expect("Hello length checked above");
                self.accept_hello(&hello)?;
                offset += HELLO_LEN;
                syncing = false;
                continue;
            }
            let Some(kind) = FrameKind::from_u8(wire_type) else {
                rejected += 1;
                syncing = true;
                offset += 1;
                continue;
            };
            if !self.handshake_ready.load(Ordering::Acquire) {
                // A well-formed encrypted header or ciphertext before the
                // authenticated handshake is a protocol failure, never a cue to
                // fall back to a static key. `feed` closes the tunnel for this
                // handshake-phase error so waiters cannot hang forever.
                return Err(CoreError::protocol(
                    "encrypted WFD frame received before handshake completed",
                ));
            }
            if remaining < HEADER_LEN {
                break;
            }
            let header = &data[offset..offset + HEADER_LEN];
            let stream = u32::from_be_bytes(header[6..10].try_into().unwrap());
            let counter = u64::from_be_bytes(header[10..18].try_into().unwrap());
            let len = u32::from_be_bytes(header[18..22].try_into().unwrap()) as usize;
            let Some(end) = offset
                .checked_add(HEADER_LEN)
                .and_then(|start| start.checked_add(len))
                .and_then(|end| end.checked_add(TAG_LEN))
                .filter(|_| len <= MAX_FRAME)
            else {
                rejected += 1;
                syncing = true;
                offset += 1;
                continue;
            };
            if data.len() < end {
                break;
            }
            let recv_key = {
                let state = self.crypto.lock().unwrap_or_else(|e| e.into_inner());
                state
                    .keys
                    .as_ref()
                    .map(|keys| keys.recv_key)
                    .ok_or(CoreError::NoSession)?
            };
            let mut aad = Vec::with_capacity(HEADER_LEN + 16);
            aad.extend_from_slice(header);
            aad.extend_from_slice(&self.token_hash);
            let plain = match open(
                &recv_key,
                &nonce(self.role.receive_direction(), counter),
                &aad,
                &data[offset + HEADER_LEN..end],
            ) {
                Ok(plain) => plain,
                Err(_) => {
                    // A local attacker can tamper with the plaintext header,
                    // including the counter or length. Never let that poison
                    // the replay window or stall the parser at a forged size.
                    rejected += 1;
                    syncing = true;
                    offset += 1;
                    continue;
                }
            };
            {
                let mut last = self
                    .last_recv_counter
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if last.is_some_and(|value| counter <= value) {
                    return Err(CoreError::protocol("replayed WFD frame"));
                }
                *last = Some(counter);
            }
            offset = end;
            syncing = false;
            match kind {
                FrameKind::Open => {
                    if !self.role.peer_owns_stream(stream) {
                        return Err(CoreError::protocol("invalid WFD stream id in Open"));
                    }
                    let last = self.last_inbound_stream.load(Ordering::SeqCst);
                    if stream <= last {
                        return Err(CoreError::protocol(
                            "WFD stream id was reused or opened out of order",
                        ));
                    }
                    // Only advance the high-water mark after all limits and
                    // uniqueness checks accepted this Open.
                    self.open_stream(stream)?;
                    self.last_inbound_stream.store(stream, Ordering::SeqCst);
                }
                FrameKind::Data => {
                    if stream == 0 {
                        return Err(CoreError::protocol("invalid WFD stream id 0"));
                    }
                    self.push_incoming(stream, plain)?;
                }
                FrameKind::Fin | FrameKind::Reset => {
                    if stream == 0 {
                        return Err(CoreError::protocol("invalid WFD stream id 0"));
                    }
                    // Idempotent close: a Fin for a stream whose reader was
                    // already dropped is harmless.
                    self.close_stream(stream);
                }
                FrameKind::Ping => {}
            }
        }
        self.rx_syncing.store(syncing, Ordering::SeqCst);
        Ok((offset, rejected))
    }
}

struct WfdReader {
    rx: mpsc::UnboundedReceiver<Vec<u8>>,
    buffer: Vec<u8>,
    offset: usize,
    /// Weak so a queued BiStream in `accept_rx` cannot keep `Inner` alive.
    inner: Weak<Inner>,
    stream: u32,
    queued_bytes: Arc<AtomicUsize>,
}

impl AsyncRead for WfdReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.offset >= self.buffer.len() {
            self.buffer.clear();
            self.offset = 0;
            match self.rx.poll_recv(cx) {
                Poll::Ready(Some(data)) => self.buffer = data,
                Poll::Ready(None) => return Poll::Ready(Ok(())),
                Poll::Pending => return Poll::Pending,
            }
        }
        let remaining = &self.buffer[self.offset..];
        let take = remaining.len().min(buf.remaining());
        buf.put_slice(&remaining[..take]);
        self.offset += take;
        // Bytes stop counting against the stream limit once the consumer has
        // actually taken them out of the reader buffer.
        self.queued_bytes.fetch_sub(take, Ordering::AcqRel);
        Poll::Ready(Ok(()))
    }
}

impl Drop for WfdReader {
    fn drop(&mut self) {
        // A reader dropped before Fin (including fire-and-forget senders that
        // only wrote + shutdown) must not leave its receive route or queued
        // payload behind. Match the exact generation of the route by its
        // per-stream counter, not just the numeric id.
        if let Some(inner) = self.inner.upgrade() {
            let mut receivers = inner.receivers.lock().unwrap_or_else(|e| e.into_inner());
            let matches = receivers
                .get(&self.stream)
                .is_some_and(|entry| Arc::ptr_eq(&entry.queued_bytes, &self.queued_bytes));
            if matches {
                receivers.remove(&self.stream);
            }
        }
        let remaining = self.buffer.len().saturating_sub(self.offset);
        if remaining > 0 {
            self.queued_bytes.fetch_sub(remaining, Ordering::AcqRel);
            self.buffer.clear();
        }
    }
}

struct OwnedWriter {
    inner: Arc<Inner>,
    stream: u32,
    closed: bool,
}

impl AsyncWrite for OwnedWriter {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        if self.closed {
            return Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into()));
        }
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let chunk = &buf[..buf.len().min(MAX_DATA_FRAME_BYTES)];
        match self.inner.send_frame(FrameKind::Data, self.stream, chunk) {
            Ok(()) => Poll::Ready(Ok(chunk.len())),
            Err(_) => Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into())),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        if !self.closed {
            self.closed = true;
            let _ = self.inner.send_frame(FrameKind::Fin, self.stream, &[]);
            // The local send half is retired even if the socket write failed
            // (for example after the connection went offline). The receive
            // route is intentionally left for its WfdReader so half-closed
            // request/response streams can still read the peer's reply.
            self.inner.finish_local_stream(self.stream);
        }
        Poll::Ready(Ok(()))
    }
}

impl Drop for OwnedWriter {
    fn drop(&mut self) {
        if !self.closed {
            self.closed = true;
            self.inner.finish_local_stream(self.stream);
            // Dropping a writer without shutdown cancels its direction so a
            // peer blocked reading a request sees a definite end-of-stream.
            let _ = self.inner.send_frame(FrameKind::Reset, self.stream, &[]);
        }
    }
}

/// A `ConnectionHandle` backed by one authenticated Wi-Fi Direct TCP socket.
pub struct WfdConnection {
    inner: Arc<Inner>,
}

impl WfdConnection {
    /// Creates a fresh connection participant. Randomness is generated here
    /// (infallibly), but no bytes are sent until [`start_handshake`] is called
    /// after the connection has been installed in its platform slot.
    pub fn new(
        role: WfdRole,
        local: EndpointId,
        remote: EndpointId,
        master: &[u8; 32],
        token: &str,
        sink: Sink,
    ) -> Arc<Self> {
        Self::new_with_channel(
            role,
            local,
            remote,
            master,
            token,
            sink,
            ChannelKind::WifiDirect,
        )
    }

    pub fn new_with_channel(
        role: WfdRole,
        local: EndpointId,
        remote: EndpointId,
        master: &[u8; 32],
        token: &str,
        sink: Sink,
        channel: ChannelKind,
    ) -> Arc<Self> {
        let mut secret_bytes = [0u8; 32];
        rand::rng().fill_bytes(&mut secret_bytes);
        let local_secret = StaticSecret::from(secret_bytes);
        secret_bytes.fill(0);
        let ephemeral_public = PublicKey::from(&local_secret).to_bytes();
        let mut local_nonce = [0u8; NONCE_LEN];
        rand::rng().fill_bytes(&mut local_nonce);
        let local_hello = build_hello(
            role,
            &local,
            &remote,
            &ephemeral_public,
            &local_nonce,
            master,
        );

        let mut token_hash = [0u8; 16];
        token_hash.copy_from_slice(&Sha256::digest(token.as_bytes())[..16]);
        let (accept_tx, accept_rx) = mpsc::unbounded_channel();
        let (handshake_tx, _handshake_rx) = tokio::sync::watch::channel(false);
        let handshake = HandshakeState {
            master: Some(*master),
            local_secret: Some(local_secret),
            local_nonce,
            local_hello,
            peer_hello: None,
            peer_shared: None,
            keys: None,
        };
        let inner = Arc::new(Inner {
            role,
            local,
            remote,
            channel,
            crypto: Mutex::new(handshake),
            hello_started: AtomicBool::new(false),
            handshake_ready: AtomicBool::new(false),
            handshake_tx,
            token_hash,
            sink,
            send_lock: Mutex::new(()),
            send_counter: AtomicU64::new(0),
            last_recv_counter: Mutex::new(None),
            next_stream: AtomicU32::new(role.first_stream_id()),
            open_stream_lock: Mutex::new(()),
            streams: Mutex::new(HashSet::new()),
            receivers: Mutex::new(HashMap::new()),
            last_inbound_stream: AtomicU32::new(0),
            pending_accepts: AtomicUsize::new(0),
            accept_tx,
            accept_rx: tokio::sync::Mutex::new(accept_rx),
            rx_buf: Mutex::new(Vec::new()),
            rx_syncing: AtomicBool::new(false),
            self_ref: Mutex::new(Weak::new()),
            online: AtomicBool::new(true),
            closed: tokio::sync::watch::channel(false).0,
        });
        *inner.self_ref.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(&inner);
        Arc::new(Self { inner })
    }

    /// Sends this connection's fresh Hello exactly once. Call only **after**
    /// both peers have installed their connection into their routing slots;
    /// earlier synchronous sinks would otherwise drop bytes before delivery.
    ///
    /// Idempotent and serialized by `send_lock`, which is also taken by every
    /// encrypted frame, so Hello always precedes our first encrypted frame.
    pub fn start_handshake(&self) {
        let _send = self
            .inner
            .send_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !self.inner.online.load(Ordering::SeqCst) {
            return;
        }
        if self
            .inner
            .hello_started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let hello = {
            let mut state = self.inner.crypto.lock().unwrap_or_else(|e| e.into_inner());
            let hello = state.local_hello;
            // Complete before publishing Hello if the peer already sent its
            // own Hello. Thus any frame the peer sends after reading our Hello
            // is decrypted with keys that are already installed.
            self.inner.try_complete_handshake(&mut state);
            hello
        };
        (self.inner.sink)(hello.to_vec());
    }

    /// Feeds bytes read from the TCP socket into the tunnel.
    pub fn feed(&self, data: &[u8]) -> Result<()> {
        let mut buf = self.inner.rx_buf.lock().unwrap_or_else(|e| e.into_inner());
        buf.extend_from_slice(data);
        // A fatal error before authentication completes must close this local
        // participant too, waking any open/accept waiter. Errors after an
        // established handshake keep the prior contract: return Err and let the
        // upper layer detach the generation (B17 tests rely on that behavior).
        let handshake_was_ready = self.inner.handshake_ready.load(Ordering::Acquire);
        let outcome = self.inner.process(&buf);
        let (consumed, rejected) = match outcome {
            Ok(outcome) => outcome,
            Err(err) => {
                // Upper layers tear the connection down on fatal framing
                // errors. Clear the buffer anyway so a caller that keeps this
                // instance cannot re-process the same poison bytes forever.
                buf.clear();
                self.inner.rx_syncing.store(false, Ordering::SeqCst);
                drop(buf);
                if !handshake_was_ready {
                    self.mark_offline();
                }
                return Err(err);
            }
        };
        buf.drain(..consumed);
        drop(buf);
        if rejected > 0 {
            log_warn!(
                "wfd",
                "discarded {rejected} unauthenticated or malformed WFD frame candidate(s) without advancing the replay counter"
            );
        }
        Ok(())
    }

    pub fn role(&self) -> WfdRole {
        self.inner.role
    }

    /// True once this connection was failed or closed. Distinct from
    /// [`Self::is_online`]: a freshly attached socket is not online until the
    /// encrypted Hello handshake completes, but it is still alive and usable.
    pub fn is_closed(&self) -> bool {
        *self.inner.closed.borrow()
    }

    /// Maximum unread receive bytes currently queued across all live streams.
    /// Read-only and allocation-free, intended for platform reader threads to
    /// pause socket reads and propagate backpressure through the TCP window.
    pub fn max_queued_rx_bytes(&self) -> usize {
        if self.is_closed() {
            return 0;
        }
        let receivers = self.inner.receivers.lock().unwrap_or_else(|e| e.into_inner());
        receivers
            .values()
            .map(|stream| stream.queued_bytes.load(Ordering::Acquire))
            .max()
            .unwrap_or(0)
    }

    /// Permanently closes this connection participant, wipes handshake-only
    /// secrets and wakes every waiter with `NoSession`. Safe to call repeatedly.
    pub fn mark_offline(&self) {
        self.inner.online.store(false, Ordering::SeqCst);
        self.inner.handshake_ready.store(false, Ordering::SeqCst);
        {
            let mut state = self.inner.crypto.lock().unwrap_or_else(|e| e.into_inner());
            state.wipe();
        }
        self.inner
            .streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.inner
            .receivers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        // `send_replace` updates the watch value even when no waiter exists yet;
        // a later subscriber therefore never observes stale "open" state.
        let _ = self.inner.closed.send_replace(true);
        // Drop streams still waiting for accept. Their writers hold an Arc to
        // Inner, so leaving them queued would keep the closed tunnel alive.
        if let Ok(mut rx) = self.inner.accept_rx.try_lock() {
            while rx.try_recv().is_ok() {}
            self.inner.pending_accepts.store(0, Ordering::Release);
        }
    }

    /// Waits until the transport has completed its authenticated handshake or
    /// has been closed/failed. Never allocates a stream or calls the sink.
    async fn wait_until_ready(&self) -> Result<()> {
        let mut ready = self.inner.handshake_tx.subscribe();
        let mut closed = self.inner.closed.subscribe();
        loop {
            if self.is_online() {
                return Ok(());
            }
            if *closed.borrow() || !self.inner.online.load(Ordering::SeqCst) {
                return Err(CoreError::NoSession);
            }
            tokio::select! {
                changed = ready.changed() => {
                    if changed.is_err() {
                        return Err(CoreError::NoSession);
                    }
                }
                changed = closed.changed() => {
                    if changed.is_err() {
                        return Err(CoreError::NoSession);
                    }
                }
            }
        }
    }

    #[cfg(test)]
    fn has_local_stream(&self, stream: u32) -> bool {
        self.inner
            .streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&stream)
    }

    #[cfg(test)]
    fn has_receiver(&self, stream: u32) -> bool {
        self.inner
            .receivers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&stream)
    }
}

impl Drop for WfdConnection {
    fn drop(&mut self) {
        // Dropping the last public handle without calling close() must not
        // leave accept-queued BiStreams holding an Arc cycle to Inner.
        self.mark_offline();
    }
}

#[async_trait]
impl ConnectionHandle for WfdConnection {
    fn remote_id(&self) -> EndpointId {
        self.inner.remote
    }

    fn remote_addresses(&self) -> Vec<String> {
        Vec::new()
    }

    fn channel(&self) -> ChannelKind {
        self.inner.channel
    }

    fn is_online(&self) -> bool {
        // A transport socket exists from construction, but it is never
        // selectable/routable until both authenticated Hellos established keys.
        self.inner.is_authenticated()
    }

    fn is_closed(&self) -> bool {
        WfdConnection::is_closed(self)
    }

    fn keepalive(&self) -> Result<()> {
        self.inner.send_frame(FrameKind::Ping, 0, &[])
    }

    async fn open_bi(&self) -> Result<BiStream> {
        self.wait_until_ready().await?;
        if !self.is_online() {
            return Err(CoreError::NoSession);
        }
        // Allocate the id and emit Open while holding this lock. Otherwise two
        // concurrent openers could put a higher id on the wire first and the
        // peer's strict high-water uniqueness check would reject the lower id.
        let _open = self
            .inner
            .open_stream_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let stream = self
            .inner
            .next_stream
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                current.checked_add(2)
            })
            .map_err(|_| CoreError::protocol("WFD stream id space exhausted"))?;
        let (tx, rx) = mpsc::unbounded_channel();
        let queued_bytes = Arc::new(AtomicUsize::new(0));
        {
            // Install the stream before announcing it: the peer may answer as
            // soon as it sees Open, and that answer must not arrive before the
            // receiver exists. Bounds are checked while holding the tables so
            // concurrent opens cannot overshoot either limit.
            let mut streams = self.inner.streams.lock().unwrap_or_else(|e| e.into_inner());
            if streams.contains(&stream) {
                return Err(CoreError::protocol("duplicate WFD stream id"));
            }
            let mut receivers = self
                .inner
                .receivers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if receivers.contains_key(&stream) {
                return Err(CoreError::protocol("duplicate WFD stream id"));
            }
            let active = receivers.len()
                + streams
                    .iter()
                    .filter(|id| !receivers.contains_key(id))
                    .count();
            if active >= MAX_CONCURRENT_STREAMS {
                return Err(CoreError::protocol("WFD concurrent stream limit exceeded"));
            }
            streams.insert(stream);
            receivers.insert(
                stream,
                Stream {
                    tx,
                    queued_bytes: queued_bytes.clone(),
                },
            );
        }
        if let Err(error) = self.inner.send_frame(FrameKind::Open, stream, &[]) {
            self.inner.close_stream(stream);
            return Err(error);
        }
        Ok(BiStream {
            send: Box::new(OwnedWriter {
                inner: self.inner.clone(),
                stream,
                closed: false,
            }),
            recv: Box::new(WfdReader {
                rx,
                buffer: Vec::new(),
                offset: 0,
                inner: Arc::downgrade(&self.inner),
                stream,
                queued_bytes,
            }),
        })
    }

    async fn accept_bi(&self) -> Result<BiStream> {
        self.wait_until_ready().await?;
        let mut closed = self.inner.closed.subscribe();
        if *closed.borrow() || !self.is_online() {
            let mut rx = self.inner.accept_rx.lock().await;
            while rx.try_recv().is_ok() {}
            self.inner.pending_accepts.store(0, Ordering::Release);
            return Err(CoreError::NoSession);
        }
        let mut rx = self.inner.accept_rx.lock().await;
        if *closed.borrow() || !self.is_online() {
            while rx.try_recv().is_ok() {}
            self.inner.pending_accepts.store(0, Ordering::Release);
            return Err(CoreError::NoSession);
        }
        // Both the receiver and the watch receiver are kept for the whole
        // select. Dropping this future simply releases the mutex guard; no
        // queued stream or accept receiver is lost.
        let received = tokio::select! {
            received = rx.recv() => received,
            _ = closed.changed() => None,
        };
        match received {
            Some(stream) => {
                if *closed.borrow() || !self.is_online() {
                    // The connection went away while the waiter held the lock.
                    // Drop every queued stream (including this one) instead of
                    // handing a stale stream to the upper layer.
                    drop(stream);
                    while rx.try_recv().is_ok() {}
                    self.inner.pending_accepts.store(0, Ordering::Release);
                    return Err(CoreError::NoSession);
                }
                self.inner.pending_accepts.fetch_sub(1, Ordering::AcqRel);
                Ok(stream)
            }
            None => {
                while rx.try_recv().is_ok() {}
                self.inner.pending_accepts.store(0, Ordering::Release);
                Err(CoreError::NoSession)
            }
        }
    }

    fn close(&self, _reason: &str) {
        self.mark_offline();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn node() -> EndpointId {
        SecretKey::generate().public()
    }

    struct TestPair {
        host: Arc<WfdConnection>,
        client: Arc<WfdConnection>,
        /// Bytes emitted by each endpoint, including handshake frames until
        /// `linked_pair_with` clears the logs after authentication.
        host_wire: Arc<Mutex<Vec<u8>>>,
        client_wire: Arc<Mutex<Vec<u8>>>,
    }

    /// Builds two v2 participants with slots installed before any Hello. When
    /// `forward` is false the sinks only record bytes, so tests can tamper or
    /// fragment a captured handshake/stream deterministically.
    fn build_pair(
        master: [u8; 32],
        token: &str,
        host_id: EndpointId,
        client_id: EndpointId,
        forward: bool,
    ) -> TestPair {
        let host_slot: Arc<Mutex<Option<Arc<WfdConnection>>>> = Arc::new(Mutex::new(None));
        let client_slot: Arc<Mutex<Option<Arc<WfdConnection>>>> = Arc::new(Mutex::new(None));
        let host_wire = Arc::new(Mutex::new(Vec::<u8>::new()));
        let client_wire = Arc::new(Mutex::new(Vec::<u8>::new()));

        let host_sink = {
            let slot = client_slot.clone();
            let log = host_wire.clone();
            Arc::new(move |bytes: Vec<u8>| {
                log.lock().unwrap().extend_from_slice(&bytes);
                if forward {
                    if let Some(conn) = slot.lock().unwrap().as_ref() {
                        let _ = conn.feed(&bytes);
                    }
                }
            }) as Sink
        };
        let client_sink = {
            let slot = host_slot.clone();
            let log = client_wire.clone();
            Arc::new(move |bytes: Vec<u8>| {
                log.lock().unwrap().extend_from_slice(&bytes);
                if forward {
                    if let Some(conn) = slot.lock().unwrap().as_ref() {
                        let _ = conn.feed(&bytes);
                    }
                }
            }) as Sink
        };

        let host = WfdConnection::new(WfdRole::Host, host_id, client_id, &master, token, host_sink);
        let client = WfdConnection::new(
            WfdRole::Client,
            client_id,
            host_id,
            &master,
            token,
            client_sink,
        );
        *host_slot.lock().unwrap() = Some(host.clone());
        *client_slot.lock().unwrap() = Some(client.clone());
        TestPair {
            host,
            client,
            host_wire,
            client_wire,
        }
    }

    /// Starts both sides but does not deliver either captured Hello. The
    /// returned Hello bytes are the exact wire frames and the logs are empty.
    fn started_unfed_with(
        master: [u8; 32],
        token: &str,
        host_id: EndpointId,
        client_id: EndpointId,
    ) -> (TestPair, Vec<u8>, Vec<u8>) {
        let pair = build_pair(master, token, host_id, client_id, false);
        assert!(!pair.host.is_online());
        assert!(!pair.client.is_online());
        pair.host.start_handshake();
        pair.client.start_handshake();
        let host_hello = std::mem::take(&mut *pair.host_wire.lock().unwrap());
        let client_hello = std::mem::take(&mut *pair.client_wire.lock().unwrap());
        assert_eq!(host_hello.len(), HELLO_LEN);
        assert_eq!(client_hello.len(), HELLO_LEN);
        (pair, host_hello, client_hello)
    }

    fn manual_pair_with(
        master: [u8; 32],
        token: &str,
        host_id: EndpointId,
        client_id: EndpointId,
    ) -> TestPair {
        let (pair, host_hello, client_hello) =
            started_unfed_with(master, token, host_id, client_id);
        pair.client.feed(&host_hello).unwrap();
        pair.host.feed(&client_hello).unwrap();
        assert!(pair.host.is_online());
        assert!(pair.client.is_online());
        pair
    }

    fn manual_pair() -> TestPair {
        manual_pair_with([7u8; 32], "one-time-token", node(), node())
    }

    /// Synchronous in-memory transport. Both Hellos are exchanged only after
    /// both connections and their slots exist, matching the node integration.
    fn linked_pair_with(
        master: [u8; 32],
        token: &str,
        host_id: EndpointId,
        client_id: EndpointId,
    ) -> TestPair {
        let pair = build_pair(master, token, host_id, client_id, true);
        pair.host.start_handshake();
        pair.client.start_handshake();
        assert!(pair.host.is_online());
        assert!(pair.client.is_online());
        assert_eq!(*pair.host.inner.last_recv_counter.lock().unwrap(), None);
        assert_eq!(*pair.client.inner.last_recv_counter.lock().unwrap(), None);
        pair.host_wire.lock().unwrap().clear();
        pair.client_wire.lock().unwrap().clear();
        pair
    }

    fn pair() -> (Arc<WfdConnection>, Arc<WfdConnection>) {
        let pair = linked_pair_with([7u8; 32], "one-time-token", node(), node());
        (pair.host, pair.client)
    }

    fn session_keys(conn: &WfdConnection) -> ([u8; 32], [u8; 32]) {
        let state = conn.inner.crypto.lock().unwrap();
        let keys = state.keys.as_ref().expect("session keys installed");
        (keys.send_key, keys.recv_key)
    }

    /// Wraps a typed protocol error returned by a fatal handshake rejection.
    fn assert_protocol_error(result: Result<()>, fragment: &str) {
        match result {
            Err(CoreError::Protocol(message)) => assert!(
                message.contains(fragment),
                "error {message:?} should contain {fragment:?}"
            ),
            other => panic!("expected protocol error containing {fragment:?}, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn reconnect_uses_fresh_keys_restarts_counters_and_handshake_is_idempotent() {
        let master = [7u8; 32];
        let token = "one-time-token";
        let host_id = node();
        let client_id = node();

        let first = linked_pair_with(master, token, host_id, client_id);
        let (host_send_one, host_recv_one) = session_keys(&first.host);
        let (client_send_one, client_recv_one) = session_keys(&first.client);
        // Direction labels are complementary: host sends with what the client
        // receives and vice versa, never with the same key in both directions.
        assert_eq!(host_send_one, client_recv_one);
        assert_eq!(host_recv_one, client_send_one);
        assert_ne!(host_send_one, host_recv_one);
        for key in [
            host_send_one,
            host_recv_one,
            client_send_one,
            client_recv_one,
        ] {
            assert_ne!(key, master, "master must never be installed as an AEAD key");
            assert_ne!(key, [0u8; 32]);
        }

        let mut first_stream = first.host.open_bi().await.unwrap();
        first_stream.send.write_all(b"first-session").await.unwrap();
        let first_wire = std::mem::take(&mut *first.host_wire.lock().unwrap());
        assert!(first_wire.len() >= HEADER_LEN + TAG_LEN);
        assert_eq!(first_wire[4], VERSION);
        assert_eq!(
            u64::from_be_bytes(first_wire[10..18].try_into().unwrap()),
            0,
            "the first post-handshake frame in a fresh session starts at counter 0"
        );
        let mut accepted_first = first.client.accept_bi().await.unwrap();
        let mut payload = [0u8; 13];
        accepted_first.recv.read_exact(&mut payload).await.unwrap();
        assert_eq!(&payload, b"first-session");
        assert_eq!(
            *first.client.inner.last_recv_counter.lock().unwrap(),
            Some(1)
        );

        // Calling start_handshake again (or racing it with another caller) is a
        // no-op and never injects another Hello into the session stream.
        first.host.start_handshake();
        first.host.start_handshake();
        assert!(first.host_wire.lock().unwrap().is_empty());
        drop(accepted_first);
        drop(first_stream);
        drop(first);

        // Exact same master key, token and identities, only a reconnect. Fresh
        // per-connection X25519 keys/nonces must yield unrelated key material.
        let second = linked_pair_with(master, token, host_id, client_id);
        let (host_send_two, host_recv_two) = session_keys(&second.host);
        let (client_send_two, client_recv_two) = session_keys(&second.client);
        assert_eq!(host_send_two, client_recv_two);
        assert_eq!(host_recv_two, client_send_two);
        assert_ne!(host_send_one, host_send_two);
        assert_ne!(host_recv_one, host_recv_two);
        assert_ne!(client_send_one, client_send_two);
        assert_ne!(client_recv_one, client_recv_two);
        assert_ne!(host_send_two, host_recv_two);

        let mut second_stream = second.host.open_bi().await.unwrap();
        second_stream.send.write_all(b"next").await.unwrap();
        let second_wire = std::mem::take(&mut *second.host_wire.lock().unwrap());
        assert_eq!(
            u64::from_be_bytes(second_wire[10..18].try_into().unwrap()),
            0,
            "counter allocation restarts from 0 for every new connection"
        );
        let mut accepted_second = second.client.accept_bi().await.unwrap();
        let mut next = [0u8; 4];
        accepted_second.recv.read_exact(&mut next).await.unwrap();
        assert_eq!(&next, b"next");
    }

    #[tokio::test]
    async fn keepalive_ping_is_authenticated_and_does_not_open_a_stream() {
        let pair = linked_pair_with([9u8; 32], "ping-token", node(), node());
        pair.host.keepalive().unwrap();
        let wire = std::mem::take(&mut *pair.host_wire.lock().unwrap());
        assert!(!wire.is_empty());
        assert_eq!(wire[4], VERSION);
        assert_eq!(wire[5], FrameKind::Ping as u8);

        // `linked_pair_with` forwards frames inside the sink, so the Ping has
        // already been delivered and accepted by the client.
        assert!(pair.host.is_online());
        assert!(pair.client.is_online());
        assert_eq!(
            *pair.client.inner.last_recv_counter.lock().unwrap(),
            Some(0)
        );
        let mut pending = pair.client.inner.accept_rx.try_lock().unwrap();
        assert!(pending.try_recv().is_err(), "Ping must not queue a stream");
        drop(pending);

        let mut stream = pair.client.open_bi().await.unwrap();
        stream.send.write_all(b"after-ping").await.unwrap();
        let mut accepted = pair.host.accept_bi().await.unwrap();
        let mut payload = [0u8; 10];
        accepted.recv.read_exact(&mut payload).await.unwrap();
        assert_eq!(&payload, b"after-ping");
    }

    #[test]
    fn session_key_schedule_binds_token_directions_and_transcript() {
        let master = [3u8; 32];
        let host_id = node();
        let client_id = node();
        let host_nonce = [21u8; 32];
        let client_nonce = [22u8; 32];
        let host_secret = StaticSecret::from([11u8; 32]);
        let client_secret = StaticSecret::from([12u8; 32]);
        let host_public = PublicKey::from(&host_secret).to_bytes();
        let client_public = PublicKey::from(&client_secret).to_bytes();
        let host_hello = build_hello(
            WfdRole::Host,
            &host_id,
            &client_id,
            &host_public,
            &host_nonce,
            &master,
        );
        let client_hello = build_hello(
            WfdRole::Client,
            &client_id,
            &host_id,
            &client_public,
            &client_nonce,
            &master,
        );
        let shared_host = host_secret
            .diffie_hellman(&PublicKey::from(client_public))
            .to_bytes();
        let shared_client = client_secret
            .diffie_hellman(&PublicKey::from(host_public))
            .to_bytes();
        assert_eq!(shared_host, shared_client);
        let mut token_a = [0u8; 16];
        token_a.copy_from_slice(&Sha256::digest(b"token-a")[..16]);
        let mut token_b = [0u8; 16];
        token_b.copy_from_slice(&Sha256::digest(b"token-b")[..16]);
        let host_a = derive_session_keys(
            WfdRole::Host,
            &host_id,
            &client_id,
            &master,
            &shared_host,
            &token_a,
            &host_nonce,
            &host_hello,
            &client_hello,
        );
        let client_a = derive_session_keys(
            WfdRole::Client,
            &client_id,
            &host_id,
            &master,
            &shared_client,
            &token_a,
            &client_nonce,
            &client_hello,
            &host_hello,
        );
        assert_eq!(host_a.0, client_a.1);
        assert_eq!(host_a.1, client_a.0);
        assert_ne!(host_a.0, host_a.1);
        let other_token = derive_session_keys(
            WfdRole::Host,
            &host_id,
            &client_id,
            &master,
            &shared_host,
            &token_b,
            &host_nonce,
            &host_hello,
            &client_hello,
        );
        assert_ne!(host_a.0, other_token.0);
        assert_ne!(host_a.1, other_token.1);
        // Changing an ephemeral shared secret (i.e. one reconnect) must change
        // both derived directions even with identical master/token/transcript.
        let mut other_shared = shared_host;
        other_shared[0] ^= 1;
        let other_session = derive_session_keys(
            WfdRole::Host,
            &host_id,
            &client_id,
            &master,
            &other_shared,
            &token_a,
            &host_nonce,
            &host_hello,
            &client_hello,
        );
        assert_ne!(host_a.0, other_session.0);
        assert_ne!(host_a.1, other_session.1);
    }

    #[tokio::test]
    async fn invalid_handshakes_fail_closed_wipe_keys_and_wake_open_waiters() {
        let master = [7u8; 32];
        let token = "one-time-token";
        let expectations = [
            "authentication failed",
            "invalid WFD handshake role",
            "identity does not match",
            "identity does not match",
            "unsupported WFD protocol version 1",
            "invalid WFD handshake ephemeral key",
        ];
        for (case, expected) in expectations.into_iter().enumerate() {
            let host_id = node();
            let client_id = node();
            let (pair, _host_hello, client_hello) =
                started_unfed_with(master, token, host_id, client_id);
            let mut open = Box::pin(pair.host.open_bi());
            assert!(
                tokio::time::timeout(Duration::from_millis(20), &mut open)
                    .await
                    .is_err(),
                "open_bi must wait for an authenticated handshake"
            );
            let wrong_receiver = node();
            let wrong_sender = node();
            let bad: Vec<u8> = match case {
                // Flip a bit inside the Hello's HMAC tag.
                0 => {
                    let mut hello = client_hello.clone();
                    hello[HELLO_LEN - 1] ^= 1;
                    hello
                }
                // Valid MAC, but a peer claiming the same role as us.
                1 => build_hello(
                    WfdRole::Host,
                    &host_id,
                    &client_id,
                    &[9u8; 32],
                    &[1u8; 32],
                    &master,
                )
                .to_vec(),
                // Valid MAC and complementary role, but the wrong receiver.
                2 => build_hello(
                    WfdRole::Client,
                    &client_id,
                    &wrong_receiver,
                    &[9u8; 32],
                    &[1u8; 32],
                    &master,
                )
                .to_vec(),
                // Valid MAC and complementary role, but the wrong sender.
                3 => build_hello(
                    WfdRole::Client,
                    &wrong_sender,
                    &host_id,
                    &[9u8; 32],
                    &[1u8; 32],
                    &master,
                )
                .to_vec(),
                // A genuine v2 Hello header downgraded to legacy version 1.
                4 => {
                    let mut hello = client_hello.clone();
                    hello[4] = 1;
                    hello
                }
                // A low-order/all-zero X25519 public key is rejected before ECDH.
                5 => build_hello(
                    WfdRole::Client,
                    &client_id,
                    &host_id,
                    &[0u8; 32],
                    &[1u8; 32],
                    &master,
                )
                .to_vec(),
                _ => unreachable!(),
            };
            assert_protocol_error(pair.host.feed(&bad), expected);
            assert!(!pair.host.is_online());
            assert!(!pair.host.inner.handshake_ready.load(Ordering::Acquire));
            {
                let state = pair.host.inner.crypto.lock().unwrap();
                assert!(state.keys.is_none());
                assert!(state.master.is_none());
                assert!(state.local_secret.is_none());
                assert!(state.peer_shared.is_none());
                assert!(state.local_hello.iter().all(|byte| *byte == 0));
            }
            let err = tokio::time::timeout(Duration::from_secs(1), &mut open)
                .await
                .expect("fatal handshake error wakes open_bi waiters")
                .expect_err("a failed handshake must never yield a stream");
            assert!(matches!(err, CoreError::NoSession));
            // No fallback or revival: an authentic peer Hello received after a
            // fatal handshake failure is refused and the tunnel remains closed.
            assert!(pair.host.feed(&client_hello).is_err());
            assert!(!pair.host.is_online());
            assert!(pair.host.open_bi().await.is_err());
        }
    }

    #[tokio::test]
    async fn truncated_handshake_does_not_authenticate_until_last_byte() {
        let host_id = node();
        let client_id = node();
        let (pair, host_hello, client_hello) =
            started_unfed_with([7u8; 32], "one-time-token", host_id, client_id);
        let mut open = Box::pin(pair.host.open_bi());
        pair.host.feed(&client_hello[..HELLO_LEN - 1]).unwrap();
        assert!(!pair.host.is_online());
        assert!(pair.host.inner.crypto.lock().unwrap().keys.is_none());
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut open)
                .await
                .is_err(),
            "a truncated Hello must not authenticate or release open_bi"
        );
        // The client completes its own key installation when it receives our
        // Hello; that must not make our host side authenticate a partial peer
        // Hello or release the already-waiting open_bi future.
        pair.client.feed(&host_hello).unwrap();
        assert!(pair.client.is_online());
        assert!(!pair.host.is_online());
        assert!(tokio::time::timeout(Duration::from_millis(20), &mut open)
            .await
            .is_err());

        // The final byte of the buffered Hello completes the handshake and
        // wakes the already-polled waiter without losing its future.
        pair.host.feed(&client_hello[HELLO_LEN - 1..]).unwrap();
        assert!(pair.host.is_online());
        let mut stream = tokio::time::timeout(Duration::from_secs(1), &mut open)
            .await
            .expect("open_bi wakes after completing the handshake")
            .unwrap();
        stream.send.write_all(b"resumed").await.unwrap();
        let wire = std::mem::take(&mut *pair.host_wire.lock().unwrap());
        assert_eq!(u64::from_be_bytes(wire[10..18].try_into().unwrap()), 0);
        pair.client.feed(&wire).unwrap();
        let mut accepted = pair.client.accept_bi().await.unwrap();
        let mut got = [0u8; 7];
        accepted.recv.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"resumed");
    }

    #[tokio::test]
    async fn opposite_direction_ciphertext_is_discarded_and_cannot_open_a_stream() {
        let pair = manual_pair();
        let sender_stream = pair.host.open_bi().await.unwrap();
        let host_wire = std::mem::take(&mut *pair.host_wire.lock().unwrap());
        assert_eq!(u64::from_be_bytes(host_wire[10..18].try_into().unwrap()), 0);
        // Replay the host->client Open back to the host's receive path. Even
        // though the header/stream-id is valid, it was sealed with the wrong
        // directional key and nonce domain, so it must not be accepted.
        pair.host.feed(&host_wire).unwrap();
        assert!(pair.host.is_online());
        assert_eq!(*pair.host.inner.last_recv_counter.lock().unwrap(), None);
        {
            // open_bi pre-installs the local stream/receiver so early replies
            // cannot race it. The rejected opposite-direction Open must not
            // add a second receiver (which is what would surface via accept).
            let receivers = pair.host.inner.receivers.lock().unwrap();
            assert_eq!(receivers.len(), 1);
            assert!(
                receivers.contains_key(&2),
                "only the host's local stream receiver remains"
            );
        }
        assert_eq!(pair.host.inner.streams.lock().unwrap().len(), 1);

        // A genuinely client-direction encrypted stream still authenticates.
        let mut client_stream = pair.client.open_bi().await.unwrap();
        client_stream.send.write_all(b"ok").await.unwrap();
        let client_wire = std::mem::take(&mut *pair.client_wire.lock().unwrap());
        pair.host.feed(&client_wire).unwrap();
        let mut accepted = pair.host.accept_bi().await.unwrap();
        let mut got = [0u8; 2];
        accepted.recv.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"ok");
        drop(accepted);
        drop(client_stream);
        drop(sender_stream);
    }

    #[tokio::test]
    async fn streams_are_bidirectional_and_reusable() {
        let (host, client) = pair();
        let server = {
            let client = client.clone();
            tokio::spawn(async move {
                let mut stream = client.accept_bi().await.unwrap();
                let mut buf = [0u8; 5];
                tokio::io::AsyncReadExt::read_exact(&mut stream.recv, &mut buf)
                    .await
                    .unwrap();
                assert_eq!(&buf, b"ping!");
                tokio::io::AsyncWriteExt::write_all(&mut stream.send, b"pong!")
                    .await
                    .unwrap();
                tokio::io::AsyncWriteExt::shutdown(&mut stream.send)
                    .await
                    .unwrap();
            })
        };

        let mut stream = host.open_bi().await.unwrap();
        tokio::io::AsyncWriteExt::write_all(&mut stream.send, b"ping!")
            .await
            .unwrap();
        tokio::io::AsyncWriteExt::shutdown(&mut stream.send)
            .await
            .unwrap();
        let mut buf = [0u8; 5];
        tokio::io::AsyncReadExt::read_exact(&mut stream.recv, &mut buf)
            .await
            .unwrap();
        assert_eq!(&buf, b"pong!");
        tokio::time::timeout(Duration::from_secs(1), server)
            .await
            .unwrap()
            .unwrap();

        let mut second = host.open_bi().await.unwrap();
        tokio::io::AsyncWriteExt::write_all(&mut second.send, b"x")
            .await
            .unwrap();
        let mut accepted = client.accept_bi().await.unwrap();
        let mut one = [0u8; 1];
        tokio::io::AsyncReadExt::read_exact(&mut accepted.recv, &mut one)
            .await
            .unwrap();
        assert_eq!(one, *b"x");
    }

    #[tokio::test]
    async fn burst_of_stream_frames_is_not_dropped() {
        let (host, client) = pair();
        let total = 32 * 1024;
        let payload: Vec<u8> = (0..total).map(|n| (n % 251) as u8).collect();
        let writer = {
            let payload = payload.clone();
            tokio::spawn(async move {
                let mut stream = host.open_bi().await.unwrap();
                // Many small writes exercise the receive queue before the
                // reader starts; no frame may be dropped.
                for chunk in payload.chunks(1024) {
                    tokio::io::AsyncWriteExt::write_all(&mut stream.send, chunk)
                        .await
                        .unwrap();
                }
                tokio::io::AsyncWriteExt::shutdown(&mut stream.send)
                    .await
                    .unwrap();
            })
        };
        let mut accepted = client.accept_bi().await.unwrap();
        let mut received = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut accepted.recv, &mut received)
            .await
            .unwrap();
        assert_eq!(received, payload);
        writer.await.unwrap();
    }

    #[tokio::test]
    async fn fragmented_handshake_and_frames_are_reassembled() {
        let (pair, host_hello, client_hello) = started_unfed_with([7u8; 32], "t", node(), node());
        // Split the authenticated Hello at every byte boundary. An incomplete
        // Hello must neither authenticate nor fall back to old keys.
        for (index, byte) in host_hello.iter().enumerate() {
            pair.client.feed(std::slice::from_ref(byte)).unwrap();
            if index + 1 < HELLO_LEN {
                assert!(!pair.client.is_online());
            }
        }
        assert!(pair.client.is_online());
        assert!(!pair.host.is_online());
        for (index, byte) in client_hello.iter().enumerate() {
            pair.host.feed(std::slice::from_ref(byte)).unwrap();
            if index + 1 < HELLO_LEN {
                assert!(!pair.host.is_online());
            }
        }
        assert!(pair.host.is_online());

        // The encrypted Open/Data frames must also reassemble across feeds.
        let mut stream = pair.host.open_bi().await.unwrap();
        tokio::io::AsyncWriteExt::write_all(&mut stream.send, &[9u8; 4096])
            .await
            .unwrap();
        let wire = std::mem::take(&mut *pair.host_wire.lock().unwrap());
        assert!(wire.len() > 4096);
        assert_eq!(*pair.client.inner.last_recv_counter.lock().unwrap(), None);

        // Split inside the first frame header and then inside its payload.
        pair.client.feed(&wire[..7]).unwrap();
        pair.client.feed(&wire[7..40]).unwrap();
        pair.client.feed(&wire[40..]).unwrap();
        let mut accepted = pair.client.accept_bi().await.unwrap();
        let mut buf = vec![0u8; 4096];
        tokio::io::AsyncReadExt::read_exact(&mut accepted.recv, &mut buf)
            .await
            .unwrap();
        assert_eq!(buf, vec![9u8; 4096]);
    }

    #[tokio::test]
    async fn concurrent_streams_keep_counter_order() {
        let (host, client) = pair();
        let mut first = client.open_bi().await.unwrap();
        let mut second = client.open_bi().await.unwrap();
        let mut host_first = host.accept_bi().await.unwrap();
        let mut host_second = host.accept_bi().await.unwrap();

        let writes = async {
            let a = tokio::io::AsyncWriteExt::write_all(&mut first.send, &[0xAA; 64 * 1024]);
            let b = tokio::io::AsyncWriteExt::write_all(&mut second.send, &[0x55; 64 * 1024]);
            let (a_res, b_res) = tokio::join!(a, b);
            a_res.unwrap();
            b_res.unwrap();
            tokio::io::AsyncWriteExt::shutdown(&mut first.send)
                .await
                .unwrap();
            tokio::io::AsyncWriteExt::shutdown(&mut second.send)
                .await
                .unwrap();
        };
        let reads = async {
            let mut a = vec![0u8; 64 * 1024];
            let mut b = vec![0u8; 64 * 1024];
            let (a_res, b_res) = tokio::join!(
                tokio::io::AsyncReadExt::read_exact(&mut host_first.recv, &mut a),
                tokio::io::AsyncReadExt::read_exact(&mut host_second.recv, &mut b),
            );
            a_res.unwrap();
            b_res.unwrap();
            (a, b)
        };
        let (_, (a, b)) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(writes, reads)
        })
        .await
        .expect("concurrent frames stalled");
        assert!(a.iter().all(|byte| *byte == 0xAA));
        assert!(b.iter().all(|byte| *byte == 0x55));
    }

    #[tokio::test]
    async fn tampered_frame_is_dropped_without_advancing_replay_counter() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let pair = manual_pair();
        let mut stream = pair.host.open_bi().await.unwrap();
        stream.send.write_all(b"payload").await.unwrap();
        let wire = std::mem::take(&mut *pair.host_wire.lock().unwrap());
        let first_len =
            HEADER_LEN + u32::from_be_bytes(wire[18..22].try_into().unwrap()) as usize + TAG_LEN;
        assert!(
            wire.len() > first_len,
            "expected an Open frame and a Data frame"
        );

        // The first (Open) frame is genuine; the second (Data) frame keeps a
        // plausible header but claims a huge counter and has a forged tag.
        let mut forged = wire.clone();
        forged[first_len + 10..first_len + 18].copy_from_slice(&u64::MAX.to_be_bytes());
        let last = forged.len() - 1;
        forged[last] ^= 0xff;
        let receiver = &pair.client;
        receiver.feed(&forged).unwrap();
        assert!(receiver.is_online());
        assert_eq!(
            *receiver.inner.last_recv_counter.lock().unwrap(),
            Some(0),
            "unauthenticated frame must not move the replay counter"
        );

        // The genuine next data frame (counter 1) still authenticates and is
        // delivered on the stream opened by the valid first frame.
        let mut accepted = receiver.accept_bi().await.unwrap();
        receiver.feed(&wire[first_len..]).unwrap();
        let mut got = vec![0u8; 7];
        accepted.recv.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"payload");
        assert_eq!(*receiver.inner.last_recv_counter.lock().unwrap(), Some(1));
    }

    #[tokio::test]
    async fn tampered_only_frame_is_dropped_and_connection_stays_online() {
        let pair = manual_pair();
        let _stream = pair.host.open_bi().await.unwrap();
        let mut bytes = std::mem::take(&mut *pair.host_wire.lock().unwrap());
        assert!(!bytes.is_empty());
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        let receiver = &pair.client;
        receiver.feed(&bytes).unwrap();
        assert!(receiver.is_online());
        assert_eq!(*receiver.inner.last_recv_counter.lock().unwrap(), None);
    }

    #[tokio::test]
    async fn tampered_length_is_resynchronised_without_swallowing_following_frames() {
        // Both a shrunken length and a length stretched across the following
        // frame must be rejected without losing that following authentic frame.
        // Each iteration uses a fresh authenticated pair/session because the
        // first frame opens a stream whose id cannot be reused.
        for case in 0..2 {
            let pair = manual_pair_with([9u8; 32], "token", node(), node());
            let mut stream = pair.host.open_bi().await.unwrap();
            stream.send.write_all(b"first").await.unwrap();
            stream.send.write_all(b"second").await.unwrap();
            let original = std::mem::take(&mut *pair.host_wire.lock().unwrap());
            let first_len = HEADER_LEN
                + u32::from_be_bytes(original[18..22].try_into().unwrap()) as usize
                + TAG_LEN;
            let stretched_len = (original.len() - first_len - HEADER_LEN - TAG_LEN) as u32;
            let forged_len = if case == 0 { 0 } else { stretched_len };
            let mut wire = original.clone();
            let tampered = &mut wire[first_len + 18..first_len + 22];
            tampered.copy_from_slice(&forged_len.to_be_bytes());

            let receiver = &pair.client;
            receiver.feed(&wire).unwrap();
            assert!(receiver.is_online());
            assert_eq!(
                *receiver.inner.last_recv_counter.lock().unwrap(),
                Some(2),
                "the authentic frame after a forged length must still be accepted"
            );
            let mut accepted = receiver.accept_bi().await.unwrap();
            let mut got = vec![0u8; 6];
            tokio::time::timeout(Duration::from_secs(1), accepted.recv.read_exact(&mut got))
                .await
                .expect("following frame was swallowed by the forged length")
                .unwrap();
            assert_eq!(&got, b"second");
        }
    }

    #[tokio::test]
    async fn cancelled_accept_does_not_lose_the_receiver() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let (host, client) = pair();
        // This waiter is canceled with no incoming stream. The old take()
        // implementation dropped the only receiver and every later accept
        // returned NoSession forever.
        let timed_out = tokio::time::timeout(Duration::from_millis(30), client.accept_bi()).await;
        assert!(timed_out.is_err());

        let mut sender = host.open_bi().await.unwrap();
        sender.send.write_all(b"still here").await.unwrap();
        let mut accepted = tokio::time::timeout(Duration::from_secs(1), client.accept_bi())
            .await
            .expect("receiver survived cancellation")
            .unwrap();
        let mut got = vec![0u8; 10];
        tokio::time::timeout(Duration::from_secs(1), accepted.recv.read_exact(&mut got))
            .await
            .expect("read did not stall")
            .unwrap();
        assert_eq!(&got, b"still here");
    }

    /// Independent sender for B17 tests: seals frames in the same wire format
    /// without using a second WfdConnection, so invalid ids and exact limit
    /// boundaries can be exercised deterministically.
    struct RawSender {
        send_key: [u8; 32],
        direction: u8,
        token_hash: [u8; 16],
        counter: u64,
        /// Keeps this test peer's slot/state alive; raw frames bypass its
        /// normal sender so B17 limits can be exercised deterministically.
        _sender: Arc<WfdConnection>,
    }

    impl RawSender {
        /// Completes a genuine v2 handshake for `role`, then takes that
        /// participant's derived directional key and token digest. Counters
        /// intentionally start at zero, proving a fresh session accepts them.
        fn new(master: [u8; 32], role: WfdRole) -> (Self, Arc<WfdConnection>) {
            let pair = manual_pair_with(master, "raw-token", node(), node());
            let (sender, receiver) = match role {
                WfdRole::Host => (pair.host, pair.client),
                WfdRole::Client => (pair.client, pair.host),
            };
            let (send_key, _) = session_keys(&sender);
            let raw = Self {
                send_key,
                direction: role.send_direction(),
                token_hash: sender.inner.token_hash,
                counter: 0,
                _sender: sender,
            };
            (raw, receiver)
        }

        fn frame(&mut self, kind: FrameKind, stream: u32, payload: &[u8]) -> Vec<u8> {
            let counter = self.counter;
            self.counter += 1;
            let mut header = [0u8; HEADER_LEN];
            header[..4].copy_from_slice(MAGIC);
            header[4] = VERSION;
            header[5] = kind as u8;
            header[6..10].copy_from_slice(&stream.to_be_bytes());
            header[10..18].copy_from_slice(&counter.to_be_bytes());
            header[18..22].copy_from_slice(&(payload.len() as u32).to_be_bytes());
            let mut aad = Vec::with_capacity(HEADER_LEN + 16);
            aad.extend_from_slice(&header);
            aad.extend_from_slice(&self.token_hash);
            let sealed = seal(
                &self.send_key,
                &nonce(self.direction, counter),
                &aad,
                payload,
            )
            .unwrap();
            let mut frame = Vec::with_capacity(HEADER_LEN + sealed.len());
            frame.extend_from_slice(&header);
            frame.extend_from_slice(&sealed);
            frame
        }
    }

    #[tokio::test]
    async fn shutdown_releases_send_half_while_reader_receives_reply_and_drop_cleans_route() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let (host, client) = pair();
        let mut stream = host.open_bi().await.unwrap();
        assert!(host.has_local_stream(2));
        assert!(host.has_receiver(2));
        stream.send.write_all(b"q").await.unwrap();
        stream.send.shutdown().await.unwrap();
        // The local send-half table entry is gone immediately, but the reader
        // can still receive the reply because the receive route is separate.
        assert!(!host.has_local_stream(2));
        assert!(host.has_receiver(2));

        let mut accepted = client.accept_bi().await.unwrap();
        let mut byte = [0u8; 1];
        accepted.recv.read_exact(&mut byte).await.unwrap();
        assert_eq!(&byte, b"q");
        // The request's Fin released the responder's receive route and send
        // slot, yet its writer must still be able to send the reply.
        assert!(!client.has_receiver(2));
        assert!(!client.has_local_stream(2));
        accepted.send.write_all(b"a").await.unwrap();
        accepted.send.shutdown().await.unwrap();

        let mut reply = [0u8; 1];
        stream.recv.read_exact(&mut reply).await.unwrap();
        assert_eq!(&reply, b"a");
        assert!(!host.has_receiver(2));
        drop(stream);
        assert!(!host.has_local_stream(2));
        assert!(!host.has_receiver(2));

        // Fire-and-forget shape used by send_message: write + shutdown, then
        // drop the BiStream without reading. Both tables must drain to zero
        // without waiting for a Fin that one-way notifications never send.
        let mut one_way = host.open_bi().await.unwrap();
        let one_way_id = host.inner.next_stream.load(Ordering::Relaxed) - 2;
        one_way.send.write_all(b"n").await.unwrap();
        one_way.send.shutdown().await.unwrap();
        drop(one_way);
        assert!(!host.has_local_stream(one_way_id));
        assert!(!host.has_receiver(one_way_id));
        assert!(host.inner.streams.lock().unwrap().is_empty());
        assert!(host.inner.receivers.lock().unwrap().is_empty());
        assert_eq!(host.inner.receivers.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn stream_receive_buffer_limit_is_enforced_accounted_and_reclaimed() {
        use tokio::io::AsyncReadExt;

        let (mut raw, receiver) = RawSender::new([7u8; 32], WfdRole::Host);
        receiver.feed(&raw.frame(FrameKind::Open, 2, &[])).unwrap();
        let payload = vec![0x5Au8; MAX_STREAM_BUFFER_BYTES];
        receiver
            .feed(&raw.frame(FrameKind::Data, 2, &payload))
            .unwrap();
        let queued = |receiver: &Arc<WfdConnection>| {
            receiver
                .inner
                .receivers
                .lock()
                .unwrap()
                .get(&2)
                .map(|entry| entry.queued_bytes.load(Ordering::SeqCst))
        };
        assert_eq!(queued(&receiver), Some(MAX_STREAM_BUFFER_BYTES));

        // One more byte beyond the per-stream cap is a fatal error, not a
        // silent drop or unbounded growth.
        let err = receiver
            .feed(&raw.frame(FrameKind::Data, 2, &[1u8]))
            .unwrap_err();
        assert!(
            matches!(err, CoreError::Protocol(ref message) if message.contains("receive buffer limit"))
        );
        assert_eq!(queued(&receiver), Some(MAX_STREAM_BUFFER_BYTES));
        assert!(receiver.is_online());

        let mut accepted = receiver.accept_bi().await.unwrap();
        let mut got = vec![0u8; MAX_STREAM_BUFFER_BYTES];
        accepted.recv.read_exact(&mut got).await.unwrap();
        assert!(got.iter().all(|byte| *byte == 0x5A));
        assert_eq!(queued(&receiver), Some(0));

        // Consuming the buffered payload frees accounting for later frames.
        receiver
            .feed(&raw.frame(FrameKind::Data, 2, &payload[..1024]))
            .unwrap();
        assert_eq!(queued(&receiver), Some(1024));

        // Dropping the reader before Fin releases its route, queued bytes and
        // local send entry (OwnedWriter::drop also runs here).
        drop(accepted);
        assert!(!receiver.has_receiver(2));
        assert!(!receiver.has_local_stream(2));
        assert!(receiver.inner.receivers.lock().unwrap().is_empty());
        assert!(receiver.inner.streams.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn pending_accept_and_concurrent_stream_limits_are_enforced() {
        use tokio::io::AsyncWriteExt;

        let (mut raw, receiver) = RawSender::new([7u8; 32], WfdRole::Host);
        let mut next_id = 2u32;
        for _ in 0..MAX_PENDING_ACCEPTS {
            receiver
                .feed(&raw.frame(FrameKind::Open, next_id, &[]))
                .unwrap();
            next_id += 2;
        }
        assert_eq!(
            receiver.inner.pending_accepts.load(Ordering::SeqCst),
            MAX_PENDING_ACCEPTS
        );
        let err = receiver
            .feed(&raw.frame(FrameKind::Open, next_id, &[]))
            .unwrap_err();
        assert!(
            matches!(err, CoreError::Protocol(ref message) if message.contains("pending accept"))
        );
        // The rejected Open did not advance the id high-water mark, so the
        // same id is accepted after an accept frees a queue slot.
        assert_eq!(
            receiver.inner.pending_accepts.load(Ordering::SeqCst),
            MAX_PENDING_ACCEPTS
        );

        let mut accepted = Vec::new();
        for _ in 0..MAX_PENDING_ACCEPTS {
            accepted.push(receiver.accept_bi().await.unwrap());
        }
        assert_eq!(receiver.inner.pending_accepts.load(Ordering::SeqCst), 0);
        receiver
            .feed(&raw.frame(FrameKind::Open, next_id, &[]))
            .unwrap();
        next_id += 2;
        accepted.push(receiver.accept_bi().await.unwrap());

        // All 64 concurrent stream slots are now occupied by live readers.
        while accepted.len() < MAX_CONCURRENT_STREAMS {
            receiver
                .feed(&raw.frame(FrameKind::Open, next_id, &[]))
                .unwrap();
            next_id += 2;
            accepted.push(receiver.accept_bi().await.unwrap());
        }
        assert_eq!(
            receiver.inner.receivers.lock().unwrap().len(),
            MAX_CONCURRENT_STREAMS
        );
        assert_eq!(
            receiver.inner.streams.lock().unwrap().len(),
            MAX_CONCURRENT_STREAMS
        );
        let err = receiver
            .feed(&raw.frame(FrameKind::Open, next_id, &[]))
            .unwrap_err();
        assert!(
            matches!(err, CoreError::Protocol(ref message) if message.contains("concurrent stream"))
        );
        assert_eq!(
            receiver.inner.receivers.lock().unwrap().len(),
            MAX_CONCURRENT_STREAMS
        );

        // Retiring one stream's local send half and dropping its reader frees
        // both a send slot and a receive slot; the previously rejected id is
        // still fresh and is accepted.
        let mut freed = accepted.pop().unwrap();
        freed.send.shutdown().await.unwrap();
        drop(freed);
        assert_eq!(
            receiver.inner.receivers.lock().unwrap().len(),
            MAX_CONCURRENT_STREAMS - 1
        );
        assert_eq!(
            receiver.inner.streams.lock().unwrap().len(),
            MAX_CONCURRENT_STREAMS - 1
        );
        receiver
            .feed(&raw.frame(FrameKind::Open, next_id, &[]))
            .unwrap();
        assert_eq!(
            receiver.inner.receivers.lock().unwrap().len(),
            MAX_CONCURRENT_STREAMS
        );
        assert_eq!(
            receiver.inner.streams.lock().unwrap().len(),
            MAX_CONCURRENT_STREAMS
        );
    }

    #[tokio::test]
    async fn local_open_limit_rejects_excess_and_recovers_after_shutdown() {
        // Manual pair: host's sink only records bytes, so `host_wire` contains
        // exactly the frames actually emitted by successful calls below.
        let pair = manual_pair();
        let solo = pair.host;
        let host_wire = pair.host_wire;
        let mut streams = Vec::new();
        for _ in 0..MAX_CONCURRENT_STREAMS {
            streams.push(solo.open_bi().await.unwrap());
        }
        let err = match solo.open_bi().await {
            Ok(_) => panic!("Open beyond the concurrent stream limit must fail"),
            Err(err) => err,
        };
        assert!(
            matches!(err, CoreError::Protocol(ref message) if message.contains("concurrent stream"))
        );
        assert_eq!(
            solo.inner.streams.lock().unwrap().len(),
            MAX_CONCURRENT_STREAMS
        );
        assert_eq!(
            solo.inner.receivers.lock().unwrap().len(),
            MAX_CONCURRENT_STREAMS
        );
        // Failed open did not send an Open frame: exactly one header+tag per
        // successful Open (empty payload) is present in the recorded wire log.
        assert_eq!(
            host_wire.lock().unwrap().len(),
            MAX_CONCURRENT_STREAMS * (HEADER_LEN + TAG_LEN)
        );

        tokio::io::AsyncWriteExt::shutdown(&mut streams[0].send)
            .await
            .unwrap();
        assert_eq!(
            solo.inner.streams.lock().unwrap().len(),
            MAX_CONCURRENT_STREAMS - 1
        );
        // Shutdown retires only the send half; its receive route remains until
        // the reader is dropped (a reply could still arrive), so release the
        // reader before expecting a new concurrent stream slot.
        assert_eq!(
            solo.inner.receivers.lock().unwrap().len(),
            MAX_CONCURRENT_STREAMS
        );
        drop(streams.remove(0));
        assert_eq!(
            solo.inner.receivers.lock().unwrap().len(),
            MAX_CONCURRENT_STREAMS - 1
        );
        let extra = solo.open_bi().await.unwrap();
        assert_eq!(
            solo.inner.streams.lock().unwrap().len(),
            MAX_CONCURRENT_STREAMS
        );
        drop(extra);
        assert_eq!(
            solo.inner.streams.lock().unwrap().len(),
            MAX_CONCURRENT_STREAMS - 1
        );
    }

    #[tokio::test]
    async fn invalid_duplicate_reused_and_unknown_stream_ids_are_rejected() {
        use tokio::io::AsyncReadExt;

        let (mut raw, receiver) = RawSender::new([7u8; 32], WfdRole::Host);
        // Host is the sender, so only even, non-zero ids may be opened.
        let err = receiver
            .feed(&raw.frame(FrameKind::Open, 0, &[]))
            .unwrap_err();
        assert!(
            matches!(err, CoreError::Protocol(ref message) if message.contains("invalid WFD stream id"))
        );
        let err = receiver
            .feed(&raw.frame(FrameKind::Open, 1, &[]))
            .unwrap_err();
        assert!(
            matches!(err, CoreError::Protocol(ref message) if message.contains("invalid WFD stream id"))
        );
        assert!(receiver.inner.receivers.lock().unwrap().is_empty());
        assert!(receiver.inner.streams.lock().unwrap().is_empty());

        receiver.feed(&raw.frame(FrameKind::Open, 2, &[])).unwrap();
        assert!(receiver.has_receiver(2));
        assert!(receiver.has_local_stream(2));
        // A duplicate live Open must not overwrite/replace the old receiver.
        let err = receiver
            .feed(&raw.frame(FrameKind::Open, 2, &[]))
            .unwrap_err();
        assert!(
            matches!(err, CoreError::Protocol(ref message) if message.contains("reused or opened out of order"))
        );
        receiver
            .feed(&raw.frame(FrameKind::Data, 2, b"orig"))
            .unwrap();
        let mut first = receiver.accept_bi().await.unwrap();
        let mut got = [0u8; 4];
        first.recv.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"orig");

        receiver.feed(&raw.frame(FrameKind::Open, 4, &[])).unwrap();
        // Opening below the high-water mark is invalid even if that id is new.
        let err = receiver
            .feed(&raw.frame(FrameKind::Open, 2, &[]))
            .unwrap_err();
        assert!(
            matches!(err, CoreError::Protocol(ref message) if message.contains("reused or opened out of order"))
        );
        // Fin releases both tables; reopening the closed id is still refused.
        receiver.feed(&raw.frame(FrameKind::Fin, 4, &[])).unwrap();
        assert!(!receiver.has_receiver(4));
        assert!(!receiver.has_local_stream(4));
        let err = receiver
            .feed(&raw.frame(FrameKind::Open, 4, &[]))
            .unwrap_err();
        assert!(
            matches!(err, CoreError::Protocol(ref message) if message.contains("reused or opened out of order"))
        );

        receiver.feed(&raw.frame(FrameKind::Open, 6, &[])).unwrap();
        receiver.feed(&raw.frame(FrameKind::Reset, 6, &[])).unwrap();
        assert!(!receiver.has_receiver(6));
        assert!(!receiver.has_local_stream(6));
        let err = receiver
            .feed(&raw.frame(FrameKind::Open, 6, &[]))
            .unwrap_err();
        assert!(
            matches!(err, CoreError::Protocol(ref message) if message.contains("reused or opened out of order"))
        );

        // Stream 0 is invalid on every frame kind. Data for a legal but
        // never-opened stream is an error; a stray Fin for it is harmless.
        for frame in [
            raw.frame(FrameKind::Data, 0, b"x"),
            raw.frame(FrameKind::Fin, 0, &[]),
        ] {
            let err = receiver.feed(&frame).unwrap_err();
            assert!(
                matches!(err, CoreError::Protocol(ref message) if message.contains("invalid WFD stream id 0"))
            );
        }
        let err = receiver
            .feed(&raw.frame(FrameKind::Data, 8, b"x"))
            .unwrap_err();
        assert!(
            matches!(err, CoreError::Protocol(ref message) if message.contains("unknown or closed stream"))
        );
        receiver.feed(&raw.frame(FrameKind::Fin, 8, &[])).unwrap();
        // The valid first stream survived every rejected frame.
        assert!(receiver.has_receiver(2));
        assert!(receiver.has_local_stream(2));
    }

    #[tokio::test]
    async fn remote_reset_and_unclean_writer_drop_release_both_tables() {
        let (host, client) = pair();
        let stream = host.open_bi().await.unwrap();
        assert!(host.has_local_stream(2));
        assert!(host.has_receiver(2));
        let accepted = client.accept_bi().await.unwrap();
        assert_eq!(client.inner.pending_accepts.load(Ordering::SeqCst), 0);
        // The responder drops without shutdown: its writer emits Reset, which
        // frees the initiator's local send slot and its receive route too.
        drop(accepted);
        assert!(!host.has_local_stream(2));
        assert!(!host.has_receiver(2));
        assert!(!client.has_local_stream(2));
        assert!(!client.has_receiver(2));
        drop(stream);

        // Dropping a local BiStream without shutdown is also not a leak: the
        // writer's Drop emits Reset, and the reader unregisters its route.
        let pending_ack = host.open_bi().await.unwrap();
        assert!(host.has_local_stream(4));
        assert!(host.has_receiver(4));
        drop(pending_ack);
        assert!(!host.has_local_stream(4));
        assert!(!host.has_receiver(4));
        assert!(host.inner.streams.lock().unwrap().is_empty());
        assert!(host.inner.receivers.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn slow_consumer_with_backpressure_pause_delivers_large_writes_without_overflow() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let pair = manual_pair();
        let host = pair.host.clone();
        let client = pair.client.clone();
        let host_wire = pair.host_wire.clone();
        let payload: Vec<u8> = (0..(6 * 1024 * 1024)).map(|n| (n % 251) as u8).collect();

        // Producer writes 512 KiB at a time; OwnedWriter must split every
        // Data frame to <= 256 KiB and let write_all iterate.
        let producer_payload = payload.clone();
        let producer = tokio::spawn(async move {
            let mut stream = host.open_bi().await.unwrap();
            for chunk in producer_payload.chunks(512 * 1024) {
                stream.send.write_all(chunk).await.unwrap();
            }
            stream.send.shutdown().await.unwrap();
        });
        producer.await.unwrap();

        let wire = std::mem::take(&mut *host_wire.lock().unwrap());
        let mut frames = Vec::new();
        let mut data_frames = 0usize;
        let mut offset = 0usize;
        while offset < wire.len() {
            assert!(wire.len() - offset >= HEADER_LEN + TAG_LEN);
            let kind = FrameKind::from_u8(wire[offset + 5]).unwrap();
            let len =
                u32::from_be_bytes(wire[offset + 18..offset + 22].try_into().unwrap()) as usize;
            if kind == FrameKind::Data {
                data_frames += 1;
                assert!(
                    len <= MAX_DATA_FRAME_BYTES,
                    "Data frame payload {len} exceeds the 256 KiB split limit"
                );
            }
            let end = offset + HEADER_LEN + len + TAG_LEN;
            frames.push(wire[offset..end].to_vec());
            offset = end;
        }
        assert_eq!(offset, wire.len());
        assert_eq!(data_frames, payload.len() / MAX_DATA_FRAME_BYTES);

        // Feed the Open frame first so the receiver can accept the stream.
        let mut frames = frames.into_iter();
        let open = frames.next().expect("Open frame");
        assert_eq!(FrameKind::from_u8(open[5]).unwrap(), FrameKind::Open);
        client.feed(&open).unwrap();
        let mut accepted = client.accept_bi().await.unwrap();

        // Slow consumer: sleep after each 64 KiB read.
        let consumer_payload = payload.clone();
        let consumer = tokio::spawn(async move {
            let mut got = Vec::with_capacity(consumer_payload.len());
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let n = accepted.recv.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                got.extend_from_slice(&buf[..n]);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert_eq!(got, consumer_payload);
        });

        // Platform-style reader: pause feeding when the core receive queue
        // reaches the 1 MiB watermark, mirroring TCP-window backpressure.
        let watermark = 1024 * 1024usize;
        let mut peak_queued = 0usize;
        let mut saw_backpressure = false;
        for frame in frames {
            loop {
                let queued = client.max_queued_rx_bytes();
                peak_queued = peak_queued.max(queued);
                if queued < watermark {
                    break;
                }
                saw_backpressure = true;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            client.feed(&frame).unwrap();
        }
        assert!(saw_backpressure, "backpressure pause was never exercised");
        assert!(
            peak_queued < MAX_STREAM_BUFFER_BYTES,
            "queued {peak_queued} bytes reached the fatal guard"
        );
        consumer.await.unwrap();
        assert!(client.is_online());
        assert!(!client.is_closed());
        assert_eq!(client.max_queued_rx_bytes(), 0);
    }
}
