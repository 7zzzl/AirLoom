//! Chunked, resumable file streaming over an already-open QUIC stream.
//!
//! Sender and receiver only ever hold one 1 MiB chunk in memory. Every chunk
//! carries its own SHA-256 prefix and the receiver verifies it before appending,
//! so a corrupted chunk cannot silently enter the partial file.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::sync::Notify;

use crate::error::{CoreError, Result};
use crate::files::{read_chunk_at, ChunkWriter};
use crate::protocol::{
    read_chunk_header, read_chunk_payload, write_chunk_frame, MsgKind, CHUNK_SIZE,
};

/// Cooperative pause/cancel flag shared with the transfer manager.
#[derive(Debug, Clone, Default)]
pub struct TransferControl {
    paused: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
}

impl TransferControl {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn pause(&self) {
        self.paused.store(true, Ordering::SeqCst);
    }

    pub fn resume(&self) {
        self.paused.store(false, Ordering::SeqCst);
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.cancel_notify.notify_waiters();
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Resolves as soon as this transfer is marked cancelled.
    pub async fn wait_cancelled(&self) {
        loop {
            let notified = self.cancel_notify.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }

    /// Returns an error if cancelled; waits while paused.
    pub async fn checkpoint(&self) -> Result<()> {
        loop {
            if self.is_cancelled() {
                return Err(CoreError::Cancelled);
            }
            if !self.is_paused() {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

pub fn chunk_sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// Streams a file from `start_offset` to `total` on `out` while computing the
/// whole-file SHA-256 incrementally, so no separate pre-transfer read is needed.
pub struct ChunkSender {
    file: tokio::fs::File,
    hasher: Sha256,
    hashed_until: u64,
    whole_hash: Option<[u8; 32]>,
}

impl ChunkSender {
    pub async fn open(path: impl AsRef<std::path::Path>) -> Result<Self> {
        Ok(Self::from_tokio_file(
            crate::files::open_for_read(path).await?,
        ))
    }

    pub async fn from_std_file(file: std::fs::File) -> Result<Self> {
        Ok(Self::from_tokio_file(tokio::fs::File::from_std(file)))
    }

    fn from_tokio_file(file: tokio::fs::File) -> Self {
        Self {
            file,
            hasher: Sha256::new(),
            hashed_until: 0,
            whole_hash: None,
        }
    }

    /// Whole-file SHA-256 once `send` has covered the declared total.
    pub fn whole_sha256(&self) -> Option<[u8; 32]> {
        self.whole_hash
    }

    async fn hash_prefix(
        &mut self,
        end: u64,
        control: &TransferControl,
    ) -> Result<()> {
        let mut buf = vec![0u8; CHUNK_SIZE];
        let mut offset = 0u64;
        while offset < end {
            control.checkpoint().await?;
            let want = ((end - offset) as usize).min(buf.len());
            let read = self.file.read(&mut buf[..want]).await?;
            if read == 0 {
                return Err(CoreError::Transfer(format!(
                    "source ended early while hashing prefix at offset {offset}"
                )));
            }
            self.hasher.update(&buf[..read]);
            offset += read as u64;
        }
        self.hashed_until = end;
        Ok(())
    }

    /// Sends chunks until `total` bytes have been covered and updates the
    /// streaming whole-file hash. Returns bytes sent.
    pub async fn send<W>(
        &mut self,
        out: &mut W,
        start_offset: u64,
        total: u64,
        control: &TransferControl,
        mut on_progress: impl FnMut(u64),
    ) -> Result<u64>
    where
        W: AsyncWrite + Unpin + ?Sized,
    {
        if start_offset > total {
            return Err(CoreError::Transfer(
                "start offset beyond file length".into(),
            ));
        }
        if self.hashed_until < start_offset {
            self.hash_prefix(start_offset, control).await?;
        }
        let mut offset = start_offset;
        while offset < total {
            control.checkpoint().await?;
            let remaining = (total - offset).min(CHUNK_SIZE as u64) as usize;
            let data = read_chunk_at(&mut self.file, offset, remaining).await?;
            if data.is_empty() {
                return Err(CoreError::Transfer(format!(
                    "source ended early at offset {offset}"
                )));
            }
            let hash = chunk_sha256(&data);
            write_chunk_frame(out, &hash, &data).await?;
            self.hasher.update(&data);
            offset += data.len() as u64;
            self.hashed_until = offset;
            on_progress(offset);
        }
        if self.hashed_until == total {
            let digest: [u8; 32] = self.hasher.clone().finalize().into();
            self.whole_hash = Some(digest);
        }
        Ok(offset - start_offset)
    }
}

/// Receives chunks into a `.airloom-part` file, computes the whole-file
/// SHA-256 while writing, and promotes it on success.
pub struct ChunkReceiver {
    writer: ChunkWriter,
    total: u64,
    received: u64,
    hasher: Sha256,
    hashed_until: u64,
}

impl ChunkReceiver {
    /// `resume_offset` must be chunk-aligned; the partial file is truncated to it.
    pub async fn open(
        final_path: impl Into<PathBuf>,
        total: u64,
        resume_offset: u64,
    ) -> Result<Self> {
        let writer = ChunkWriter::open(final_path, resume_offset).await?;
        let mut hasher = Sha256::new();
        if resume_offset > 0 {
            let mut partial = tokio::fs::File::open(writer.part_path()).await?;
            let mut buf = vec![0u8; CHUNK_SIZE];
            let mut remaining = resume_offset;
            while remaining > 0 {
                let want = (remaining as usize).min(buf.len());
                let read = partial.read(&mut buf[..want]).await?;
                if read == 0 {
                    return Err(CoreError::Transfer(
                        "partial file shorter than resume offset".into(),
                    ));
                }
                hasher.update(&buf[..read]);
                remaining -= read as u64;
            }
        }
        Ok(Self {
            writer,
            total,
            received: resume_offset,
            hasher,
            hashed_until: resume_offset,
        })
    }

    pub fn received(&self) -> u64 {
        self.received
    }

    pub fn total(&self) -> u64 {
        self.total
    }

    pub fn part_path(&self) -> &std::path::Path {
        self.writer.part_path()
    }

    /// Reads chunk frames until the declared total has been received.
    pub async fn receive<R>(
        &mut self,
        input: &mut R,
        control: &TransferControl,
        mut on_progress: impl FnMut(u64),
    ) -> Result<u64>
    where
        R: AsyncRead + Unpin + ?Sized,
    {
        while self.received < self.total {
            control.checkpoint().await?;
            let (kind, len) = read_chunk_header(input).await?;
            if kind != MsgKind::FileChunk {
                return Err(CoreError::protocol(format!(
                    "expected file chunk, got {kind:?}"
                )));
            }
            let (hash, data) = read_chunk_payload(input, len).await?;
            let actual = chunk_sha256(&data);
            if actual != hash {
                return Err(CoreError::Transfer(format!(
                    "chunk hash mismatch at offset {}",
                    self.received
                )));
            }
            if self.received + data.len() as u64 > self.total {
                return Err(CoreError::Transfer("chunk exceeds declared size".into()));
            }
            self.writer.write_chunk(self.received, &data).await?;
            self.hasher.update(&data);
            self.received += data.len() as u64;
            self.hashed_until = self.received;
            on_progress(self.received);
        }
        Ok(self.received)
    }

    /// Finalizes by comparing the streamed whole-file digest with the tail
    /// frame's expected hash, then atomically promoting the partial file.
    pub async fn finish(&mut self, expected_sha256: Option<[u8; 32]>) -> Result<PathBuf> {
        if self.received != self.total || self.hashed_until != self.total {
            return Err(CoreError::Transfer(format!(
                "incomplete transfer: {} of {} bytes",
                self.received, self.total
            )));
        }
        let digest: [u8; 32] = self.hasher.clone().finalize().into();
        self.writer.finish_with_digest(expected_sha256, digest).await
    }

    /// Removes only this receiver's own partial file while its target
    /// reservation is still held, so concurrent transfers cannot be affected.
    pub async fn discard_partial(&mut self) {
        self.writer.discard_partial().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::Digest;

    #[tokio::test]
    async fn streaming_roundtrip_with_progress() {
        let dir = tempfile::tempdir().unwrap();
        let src_path = dir.path().join("src.bin");
        let payload: Vec<u8> = (0..(CHUNK_SIZE * 2 + 77))
            .map(|i| (i % 253) as u8)
            .collect();
        std::fs::write(&src_path, &payload).unwrap();
        let whole: [u8; 32] = Sha256::digest(&payload).into();

        let (mut tx, mut rx) = tokio::io::duplex(256 * 1024);
        let dst_path = dir.path().join("dst.bin");

        let mut sender = ChunkSender::open(&src_path).await.unwrap();
        let mut receiver = ChunkReceiver::open(&dst_path, payload.len() as u64, 0)
            .await
            .unwrap();
        let control = TransferControl::new();
        let mut sent = 0u64;
        let mut got = 0u64;

        let send_fut = sender.send(&mut tx, 0, payload.len() as u64, &control, |n| sent = n);
        let recv_fut = receiver.receive(&mut rx, &control, |n| got = n);
        let (send_res, recv_res) = tokio::join!(send_fut, recv_fut);
        send_res.unwrap();
        recv_res.unwrap();

        assert_eq!(sent, payload.len() as u64);
        assert_eq!(got, payload.len() as u64);
        let final_path = receiver.finish(Some(whole)).await.unwrap();
        assert_eq!(std::fs::read(final_path).unwrap(), payload);
    }

    #[tokio::test]
    async fn resumes_from_chunk_offset() {
        let dir = tempfile::tempdir().unwrap();
        let src_path = dir.path().join("src.bin");
        let payload: Vec<u8> = (0..(CHUNK_SIZE * 2 + 5)).map(|i| (i % 97) as u8).collect();
        std::fs::write(&src_path, &payload).unwrap();
        let whole: [u8; 32] = Sha256::digest(&payload).into();
        let dst_path = dir.path().join("dst.bin");

        // Simulate an interrupted transfer with one chunk already on disk.
        {
            let mut w = ChunkWriter::open(&dst_path, 0).await.unwrap();
            w.write_chunk(0, &payload[..CHUNK_SIZE]).await.unwrap();
            w.flush().await.unwrap();
        }

        let (mut tx, mut rx) = tokio::io::duplex(256 * 1024);
        let mut sender = ChunkSender::open(&src_path).await.unwrap();
        let mut receiver = ChunkReceiver::open(&dst_path, payload.len() as u64, CHUNK_SIZE as u64)
            .await
            .unwrap();
        let control = TransferControl::new();

        let send_fut = sender.send(
            &mut tx,
            CHUNK_SIZE as u64,
            payload.len() as u64,
            &control,
            |_| {},
        );
        let recv_fut = receiver.receive(&mut rx, &control, |_| {});
        let (a, b) = tokio::join!(send_fut, recv_fut);
        a.unwrap();
        b.unwrap();
        let final_path = receiver.finish(Some(whole)).await.unwrap();
        assert_eq!(std::fs::read(final_path).unwrap(), payload);
    }

    #[tokio::test]
    async fn cancel_stops_sender() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("s.bin");
        std::fs::write(&src, vec![0u8; 64]).unwrap();
        let (mut tx, _rx) = tokio::io::duplex(1024);
        let mut sender = ChunkSender::open(&src).await.unwrap();
        let control = TransferControl::new();
        control.cancel();
        let err = sender
            .send(&mut tx, 0, 64, &control, |_| {})
            .await
            .unwrap_err();
        assert!(matches!(err, CoreError::Cancelled));
    }

    #[tokio::test]
    async fn corrupted_chunk_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("d.bin");
        let (mut tx, mut rx) = tokio::io::duplex(4096);
        let bad = vec![1u8; 10];
        // Write a frame whose hash does not match the data.
        write_chunk_frame(&mut tx, &[0u8; 32], &bad).await.unwrap();
        drop(tx);

        let mut receiver = ChunkReceiver::open(&dst, 10, 0).await.unwrap();
        let control = TransferControl::new();
        let err = receiver
            .receive(&mut rx, &control, |_| {})
            .await
            .unwrap_err();
        assert!(err.to_string().contains("chunk hash mismatch"));
        assert!(!dst.exists());
    }

    #[tokio::test]
    async fn streaming_sha256_matches_tail_and_resume_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let src_path = dir.path().join("src.bin");
        let payload: Vec<u8> = (0..(CHUNK_SIZE * 2 + 31))
            .map(|i| (i % 199) as u8)
            .collect();
        std::fs::write(&src_path, &payload).unwrap();
        let whole: [u8; 32] = Sha256::digest(&payload).into();
        let dst_path = dir.path().join("dst.bin");

        // Receiver resumes after one verified chunk already on disk.
        {
            let mut w = ChunkWriter::open(&dst_path, 0).await.unwrap();
            w.write_chunk(0, &payload[..CHUNK_SIZE]).await.unwrap();
            w.flush().await.unwrap();
        }
        let (mut tx, mut rx) = tokio::io::duplex(256 * 1024);
        let mut sender = ChunkSender::open(&src_path).await.unwrap();
        let mut receiver = ChunkReceiver::open(&dst_path, payload.len() as u64, CHUNK_SIZE as u64)
            .await
            .unwrap();
        let control = TransferControl::new();
        let send_fut = sender.send(
            &mut tx,
            CHUNK_SIZE as u64,
            payload.len() as u64,
            &control,
            |_| {},
        );
        let recv_fut = receiver.receive(&mut rx, &control, |_| {});
        let (a, b) = tokio::join!(send_fut, recv_fut);
        a.unwrap();
        b.unwrap();
        assert_eq!(sender.whole_sha256(), Some(whole));
        let final_path = receiver.finish(Some(whole)).await.unwrap();
        assert_eq!(std::fs::read(final_path).unwrap(), payload);
    }

    #[tokio::test]
    async fn tampered_tail_hash_is_rejected_and_part_removed() {
        let dir = tempfile::tempdir().unwrap();
        let dst_path = dir.path().join("dst.bin");
        let payload = b"streamed payload for tamper test".to_vec();
        let (mut tx, mut rx) = tokio::io::duplex(4096);
        let mut sender = ChunkSender::open({
            let p = dir.path().join("src.bin");
            std::fs::write(&p, &payload).unwrap();
            p
        })
        .await
        .unwrap();
        let control = TransferControl::new();
        let mut receiver = ChunkReceiver::open(&dst_path, payload.len() as u64, 0)
            .await
            .unwrap();
        let send_fut = sender.send(&mut tx, 0, payload.len() as u64, &control, |_| {});
        let recv_fut = receiver.receive(&mut rx, &control, |_| {});
        let (a, b) = tokio::join!(send_fut, recv_fut);
        a.unwrap();
        b.unwrap();
        assert_ne!(sender.whole_sha256().unwrap(), [0u8; 32]);

        let err = receiver.finish(Some([0u8; 32])).await.unwrap_err();
        assert!(err.to_string().contains("whole-file hash mismatch"));
        assert!(!dst_path.exists());
        assert!(!crate::files::OutputDir::part_path(&dst_path).exists());
    }
}
