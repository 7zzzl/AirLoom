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
use tokio::io::{AsyncRead, AsyncWrite};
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

/// Streams a file from `start_offset` to `total` on `out`.
pub struct ChunkSender {
    file: tokio::fs::File,
}

impl ChunkSender {
    pub async fn open(path: impl AsRef<std::path::Path>) -> Result<Self> {
        Ok(Self {
            file: crate::files::open_for_read(path).await?,
        })
    }

    /// Sends chunks until `total` bytes have been covered. Returns bytes sent.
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
            offset += data.len() as u64;
            on_progress(offset);
        }
        Ok(offset - start_offset)
    }
}

/// Receives chunks into a `.airloom-part` file and promotes it on success.
pub struct ChunkReceiver {
    writer: ChunkWriter,
    total: u64,
    received: u64,
}

impl ChunkReceiver {
    /// `resume_offset` must be chunk-aligned; the partial file is truncated to it.
    pub async fn open(
        final_path: impl Into<PathBuf>,
        total: u64,
        resume_offset: u64,
    ) -> Result<Self> {
        let writer = ChunkWriter::open(final_path, resume_offset).await?;
        Ok(Self {
            writer,
            total,
            received: resume_offset,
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
            self.received += data.len() as u64;
            on_progress(self.received);
        }
        Ok(self.received)
    }

    /// Finalizes with an optional whole-file digest check.
    pub async fn finish(self, expected_sha256: Option<[u8; 32]>) -> Result<PathBuf> {
        if self.received != self.total {
            return Err(CoreError::Transfer(format!(
                "incomplete transfer: {} of {} bytes",
                self.received, self.total
            )));
        }
        self.writer.finish(expected_sha256).await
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
}
