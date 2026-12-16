//! Encrypted, multiplexed byte tunnel carried by the on-demand Wi-Fi Direct
//! TCP socket.
//!
//! The phone and the Windows host already share an authenticated BLE session
//! key. That key derives one send key and one receive key; every tunnel frame
//! is sealed with ChaCha20-Poly1305 and bound to the one-time WFD token. The
//! platform layer only moves opaque bytes between the TCP socket and
//! [`WfdConnection::feed`] / the `on_wfd_chunk` callback.
//!
//! Frame layout (plaintext header, encrypted payload):
//! `[AWF1][ver u8][kind u8][stream u32 BE][counter u64 BE][len u32 BE][tag+data]`.
//!
//! Streams mirror the QUIC `open_bi`/`accept_bi` contract so the existing
//! `0x02 Data` handlers, 1 MiB chunking and resume logic are reused unchanged.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::task::{Context, Poll};

use async_trait::async_trait;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use iroh::EndpointId;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::mpsc;

use crate::error::{CoreError, Result};
use crate::transport::{BiStream, ChannelKind, ConnectionHandle};

const MAGIC: &[u8; 4] = b"AWF1";
const VERSION: u8 = 1;
const HEADER_LEN: usize = 22;
const TAG_LEN: usize = 16;
const MAX_FRAME: usize = 64 * 1024 * 1024 + TAG_LEN;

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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum FrameKind {
    Open = 0,
    Data = 1,
    Fin = 2,
    Reset = 3,
}

impl FrameKind {
    fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(FrameKind::Open),
            1 => Some(FrameKind::Data),
            2 => Some(FrameKind::Fin),
            3 => Some(FrameKind::Reset),
            _ => None,
        }
    }
}

/// Derives the directional tunnel keys from the BLE session key.
pub fn derive_keys(master: &[u8; 32], role: WfdRole) -> ([u8; 32], [u8; 32]) {
    let send = derive_key(master, role.send_direction());
    let recv = derive_key(master, role.receive_direction());
    (send, recv)
}

fn derive_key(master: &[u8; 32], direction: u8) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"airloom-wfd-v1");
    hasher.update(master);
    hasher.update([direction]);
    hasher.finalize().into()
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
}

struct Inner {
    role: WfdRole,
    remote: EndpointId,
    channel: ChannelKind,
    send_key: [u8; 32],
    recv_key: [u8; 32],
    token_hash: [u8; 16],
    sink: Sink,
    /// Serializes counter allocation, sealing and the socket write so frames
    /// reach the peer in counter order and never interleave on the wire.
    send_lock: Mutex<()>,
    send_counter: AtomicU64,
    last_recv_counter: Mutex<Option<u64>>,
    next_stream: AtomicU32,
    streams: Mutex<HashMap<u32, Stream>>,
    accept_tx: mpsc::UnboundedSender<BiStream>,
    accept_rx: Mutex<Option<mpsc::UnboundedReceiver<BiStream>>>,
    rx_buf: Mutex<Vec<u8>>,
    self_ref: Mutex<Weak<Inner>>,
    online: AtomicBool,
    closed: tokio::sync::watch::Sender<bool>,
}

impl Inner {
    fn send_frame(&self, kind: FrameKind, stream: u32, payload: &[u8]) -> Result<()> {
        if !self.online.load(Ordering::SeqCst) {
            return Err(CoreError::NoSession);
        }
        if payload.len() > MAX_FRAME {
            return Err(CoreError::protocol("WFD frame too large"));
        }
        let _send = self.send_lock.lock().unwrap_or_else(|e| e.into_inner());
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
        let sealed = seal(&self.send_key, &nonce(direction, counter), &aad, payload)?;
        let mut frame = Vec::with_capacity(HEADER_LEN + sealed.len());
        frame.extend_from_slice(&header);
        frame.extend_from_slice(&sealed);
        (self.sink)(frame);
        Ok(())
    }

    fn push_incoming(&self, stream: u32, data: Vec<u8>) {
        let tx = {
            let streams = self.streams.lock().unwrap_or_else(|e| e.into_inner());
            streams.get(&stream).map(|s| s.tx.clone())
        };
        if let Some(tx) = tx {
            // Never drop bulk payload under backpressure: the upper layer owns
            // the 1 MiB chunk/resume logic and expects a reliable byte stream.
            let _ = tx.send(data);
        }
    }

    fn open_stream(&self, stream: u32) {
        let Some(inner) = self
            .self_ref
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade()
        else {
            return;
        };
        let (tx, rx) = mpsc::unbounded_channel();
        {
            let mut streams = self.streams.lock().unwrap_or_else(|e| e.into_inner());
            streams.insert(stream, Stream { tx });
        }
        let writer = OwnedWriter {
            inner,
            stream,
            closed: false,
        };
        let _ = self.accept_tx.send(BiStream {
            send: Box::new(writer),
            recv: Box::new(WfdReader {
                rx,
                buffer: Vec::new(),
                offset: 0,
            }),
        });
    }

    fn close_stream(&self, stream: u32) {
        self.streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&stream);
    }

    /// Consumes complete frames and returns the number of bytes consumed.
    fn process(&self, data: &[u8]) -> Result<usize> {
        let mut offset = 0usize;
        while data.len().saturating_sub(offset) >= HEADER_LEN {
            let header = &data[offset..offset + HEADER_LEN];
            if &header[..4] != MAGIC {
                return Err(CoreError::protocol("bad WFD frame magic"));
            }
            if header[4] != VERSION {
                return Err(CoreError::protocol("unsupported WFD frame version"));
            }
            let kind = FrameKind::from_u8(header[5])
                .ok_or_else(|| CoreError::protocol("unknown WFD frame kind"))?;
            let stream = u32::from_be_bytes(header[6..10].try_into().unwrap());
            let counter = u64::from_be_bytes(header[10..18].try_into().unwrap());
            let len = u32::from_be_bytes(header[18..22].try_into().unwrap()) as usize;
            if len > MAX_FRAME {
                return Err(CoreError::protocol("WFD frame exceeds limit"));
            }
            let end = offset + HEADER_LEN + len + TAG_LEN;
            if data.len() < end {
                break;
            }
            let mut last = self
                .last_recv_counter
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if last.is_some_and(|value| counter <= value) {
                return Err(CoreError::protocol("replayed WFD frame"));
            }
            *last = Some(counter);
            drop(last);

            let mut aad = Vec::with_capacity(HEADER_LEN + 16);
            aad.extend_from_slice(header);
            aad.extend_from_slice(&self.token_hash);
            let plain = open(
                &self.recv_key,
                &nonce(self.role.receive_direction(), counter),
                &aad,
                &data[offset + HEADER_LEN..end],
            )?;
            offset = end;
            match kind {
                FrameKind::Open => self.open_stream(stream),
                FrameKind::Data => self.push_incoming(stream, plain),
                FrameKind::Fin => self.close_stream(stream),
                FrameKind::Reset => self.close_stream(stream),
            }
        }
        Ok(offset)
    }
}

struct WfdReader {
    rx: mpsc::UnboundedReceiver<Vec<u8>>,
    buffer: Vec<u8>,
    offset: usize,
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
        Poll::Ready(Ok(()))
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
        match self.inner.send_frame(FrameKind::Data, self.stream, buf) {
            Ok(()) => Poll::Ready(Ok(buf.len())),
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
        }
        Poll::Ready(Ok(()))
    }
}

/// A `ConnectionHandle` backed by one authenticated Wi-Fi Direct TCP socket.
pub struct WfdConnection {
    inner: Arc<Inner>,
}

impl WfdConnection {
    pub fn new(
        role: WfdRole,
        master: &[u8; 32],
        token: &str,
        remote: EndpointId,
        sink: Sink,
    ) -> Arc<Self> {
        Self::new_with_channel(role, master, token, remote, sink, ChannelKind::WifiDirect)
    }

    pub fn new_with_channel(
        role: WfdRole,
        master: &[u8; 32],
        token: &str,
        remote: EndpointId,
        sink: Sink,
        channel: ChannelKind,
    ) -> Arc<Self> {
        let (send_key, recv_key) = derive_keys(master, role);
        let mut token_hash = [0u8; 16];
        token_hash.copy_from_slice(&Sha256::digest(token.as_bytes())[..16]);
        let (accept_tx, accept_rx) = mpsc::unbounded_channel();
        let inner = Arc::new(Inner {
            role,
            remote,
            channel,
            send_key,
            recv_key,
            token_hash,
            sink,
            send_lock: Mutex::new(()),
            send_counter: AtomicU64::new(0),
            last_recv_counter: Mutex::new(None),
            next_stream: AtomicU32::new(role.first_stream_id()),
            streams: Mutex::new(HashMap::new()),
            accept_tx,
            accept_rx: Mutex::new(Some(accept_rx)),
            rx_buf: Mutex::new(Vec::new()),
            self_ref: Mutex::new(Weak::new()),
            online: AtomicBool::new(true),
            closed: tokio::sync::watch::channel(false).0,
        });
        *inner.self_ref.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(&inner);
        Arc::new(Self { inner })
    }

    /// Feeds bytes read from the TCP socket into the tunnel.
    pub fn feed(&self, data: &[u8]) -> Result<()> {
        let mut buf = self.inner.rx_buf.lock().unwrap_or_else(|e| e.into_inner());
        buf.extend_from_slice(data);
        let consumed = self.inner.process(&buf)?;
        buf.drain(..consumed);
        Ok(())
    }

    pub fn role(&self) -> WfdRole {
        self.inner.role
    }

    pub fn mark_offline(&self) {
        self.inner.online.store(false, Ordering::SeqCst);
        self.inner
            .streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        let _ = self.inner.closed.send(true);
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
        self.inner.online.load(Ordering::SeqCst)
    }

    async fn open_bi(&self) -> Result<BiStream> {
        if !self.is_online() {
            return Err(CoreError::NoSession);
        }
        let stream = self.inner.next_stream.fetch_add(2, Ordering::Relaxed);
        let (tx, rx) = mpsc::unbounded_channel();
        {
            // Install the stream before announcing it: the peer may answer as
            // soon as it sees Open, and that answer must not arrive before the
            // receiver exists.
            let mut streams = self.inner.streams.lock().unwrap_or_else(|e| e.into_inner());
            streams.insert(stream, Stream { tx });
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
            }),
        })
    }

    async fn accept_bi(&self) -> Result<BiStream> {
        let mut closed = self.inner.closed.subscribe();
        if *closed.borrow() || !self.is_online() {
            return Err(CoreError::NoSession);
        }
        let mut rx = self
            .inner
            .accept_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .ok_or(CoreError::NoSession)?;
        let received = tokio::select! {
            received = rx.recv() => received,
            _ = closed.changed() => None,
        };
        match received {
            Some(stream) => {
                *self
                    .inner
                    .accept_rx
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(rx);
                Ok(stream)
            }
            None => Err(CoreError::NoSession),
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

    fn node() -> EndpointId {
        SecretKey::generate().public()
    }

    fn pair() -> (Arc<WfdConnection>, Arc<WfdConnection>) {
        let host_slot: Arc<Mutex<Option<Arc<WfdConnection>>>> = Arc::new(Mutex::new(None));
        let client_slot: Arc<Mutex<Option<Arc<WfdConnection>>>> = Arc::new(Mutex::new(None));
        let host_id = node();
        let client_id = node();
        let master = [7u8; 32];
        let token = "one-time-token";

        let host_sink = {
            let slot = client_slot.clone();
            Arc::new(move |bytes: Vec<u8>| {
                if let Some(conn) = slot.lock().unwrap().as_ref() {
                    let _ = conn.feed(&bytes);
                }
            }) as Sink
        };
        let client_sink = {
            let slot = host_slot.clone();
            Arc::new(move |bytes: Vec<u8>| {
                if let Some(conn) = slot.lock().unwrap().as_ref() {
                    let _ = conn.feed(&bytes);
                }
            }) as Sink
        };

        let host = WfdConnection::new(WfdRole::Host, &master, token, client_id, host_sink);
        *host_slot.lock().unwrap() = Some(host.clone());
        let client = WfdConnection::new(WfdRole::Client, &master, token, host_id, client_sink);
        *client_slot.lock().unwrap() = Some(client.clone());
        (host, client)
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
    async fn fragmented_frames_are_reassembled() {
        let recorded = Arc::new(Mutex::new(Vec::<u8>::new()));
        let record = recorded.clone();
        let sink: Sink = Arc::new(move |bytes| {
            record.lock().unwrap().extend_from_slice(&bytes);
        });
        let host = WfdConnection::new(WfdRole::Host, &[7u8; 32], "t", node(), sink);
        let mut stream = host.open_bi().await.unwrap();
        tokio::io::AsyncWriteExt::write_all(&mut stream.send, &[9u8; 4096])
            .await
            .unwrap();
        let wire = recorded.lock().unwrap().clone();
        assert!(wire.len() > 4096);

        let receiver =
            WfdConnection::new(WfdRole::Client, &[7u8; 32], "t", node(), Arc::new(|_| {}));
        // Split inside the first frame header and then inside its payload.
        receiver.feed(&wire[..7]).unwrap();
        receiver.feed(&wire[7..40]).unwrap();
        receiver.feed(&wire[40..]).unwrap();
        let mut accepted = receiver.accept_bi().await.unwrap();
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
            tokio::join!(a, b);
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
    async fn tampered_frame_is_rejected() {
        let recorded = Arc::new(Mutex::new(Vec::<u8>::new()));
        let record = recorded.clone();
        let sink: Sink = Arc::new(move |bytes| {
            record.lock().unwrap().extend_from_slice(&bytes);
        });
        let solo = WfdConnection::new(WfdRole::Host, &[7u8; 32], "t", node(), sink);
        let _ = solo.open_bi().await;
        let mut bytes = recorded.lock().unwrap().clone();
        assert!(!bytes.is_empty());
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        let receiver =
            WfdConnection::new(WfdRole::Client, &[7u8; 32], "t", node(), Arc::new(|_| {}));
        assert!(receiver.feed(&bytes).is_err());
    }
}
