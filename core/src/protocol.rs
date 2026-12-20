//! Wire protocol for the AirLoom dual-stream QUIC tunnel.
//!
//! Every logical message travels on its own QUIC bidirectional stream. The first
//! byte written by the initiator is the [`StreamType`], which isolates light
//! control traffic (`0x01`) from heavy data traffic (`0x02`) so a clipboard
//! heartbeat can never be blocked behind a file chunk.
//!
//! Frame layout: `[MsgKind u8][payload_len u32 LE][payload]`.
//! File chunks are binary: `[MsgKind 0x17][len u32][sha256 32B][chunk bytes]`.

use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::error::{CoreError, Result};

/// Protocol version carried in pairing payloads and handshakes.
pub const PROTOCOL_VERSION: u8 = 1;
/// ALPN registered on both endpoints.
pub const ALPN: &[u8] = b"airloom/1";

/// Fixed file chunk size: 256 KiB so cooperative pause takes effect under 100 ms.
pub const CHUNK_SIZE: usize = 512 * 1024;
/// Upper bound for a single control frame (clipboard text can be large).
pub const MAX_CONTROL_FRAME: u32 = 16 * 1024 * 1024;
/// Upper bound for a single data frame (original clipboard image ceiling).
pub const MAX_DATA_FRAME: u32 = 64 * 1024 * 1024;
pub const MAX_CLIPBOARD_TEXT: usize = 8 * 1024 * 1024;
pub const MAX_CLIPBOARD_IMAGE: usize = 64 * 1024 * 1024;
pub const MAX_DEVICE_NAME: usize = 64;
pub const MAX_REL_PATH: usize = 4096;

/// Stream-level discriminator: the very first byte on every bidi stream.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StreamType {
    /// Heartbeat, clipboard text, notifications, transfer control, handshake.
    Control = 0x01,
    /// Original images, directory listings, thumbnails, chunked file streams.
    Data = 0x02,
}

impl StreamType {
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0x01 => Some(StreamType::Control),
            0x02 => Some(StreamType::Data),
            _ => None,
        }
    }
}

/// Logical message tag, namespaced by the enclosing [`StreamType`].
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MsgKind {
    // Control stream.
    Handshake = 0x01,
    Heartbeat = 0x02,
    ClipboardText = 0x03,
    Notification = 0x04,
    TransferControl = 0x05,
    WifiDirectOffer = 0x06,
    /// Wi-Fi Direct signalling carried by the iroh control stream, so the data
    /// plane never depends on an optional Bluetooth link.
    WifiDirectSignal = 0x07,
    /// Phone wakes the PC over iroh to dial classic-Bluetooth RFCOMM immediately.
    BtWake = 0x08,
    /// Ordered replay of the phone's offline clipboard queue.
    ClipboardBatch = 0x09,
    /// Receiver confirms which queued message ids were durably committed.
    ClipboardAck = 0x0a,

    // Data stream.
    ClipboardImageMeta = 0x10,
    DirListRequest = 0x11,
    DirListReply = 0x12,
    ThumbnailRequest = 0x13,
    ThumbnailReply = 0x14,
    FileStart = 0x15,
    FileResume = 0x16,
    FileChunk = 0x17,
    FileEnd = 0x18,
    FileAck = 0x19,
    Blob = 0x1a,
    PullFileRequest = 0x1b,
    RootsRequest = 0x1c,
    RootsReply = 0x1d,
    DeleteRequest = 0x1e,
    DeleteReply = 0x1f,
    RenameRequest = 0x20,
    RenameReply = 0x21,
    DeleteEntryRequest = 0x22,
    DeleteEntryReply = 0x23,
    TextPreviewRequest = 0x24,
    TextPreviewReply = 0x25,
    ImagePreviewRequest = 0x26,
    ImagePreviewReply = 0x27,
}

impl MsgKind {
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0x01 => Some(MsgKind::Handshake),
            0x02 => Some(MsgKind::Heartbeat),
            0x03 => Some(MsgKind::ClipboardText),
            0x04 => Some(MsgKind::Notification),
            0x05 => Some(MsgKind::TransferControl),
            0x06 => Some(MsgKind::WifiDirectOffer),
            0x07 => Some(MsgKind::WifiDirectSignal),
            0x08 => Some(MsgKind::BtWake),
            0x09 => Some(MsgKind::ClipboardBatch),
            0x0a => Some(MsgKind::ClipboardAck),
            0x10 => Some(MsgKind::ClipboardImageMeta),
            0x11 => Some(MsgKind::DirListRequest),
            0x12 => Some(MsgKind::DirListReply),
            0x13 => Some(MsgKind::ThumbnailRequest),
            0x14 => Some(MsgKind::ThumbnailReply),
            0x15 => Some(MsgKind::FileStart),
            0x16 => Some(MsgKind::FileResume),
            0x17 => Some(MsgKind::FileChunk),
            0x18 => Some(MsgKind::FileEnd),
            0x19 => Some(MsgKind::FileAck),
            0x1a => Some(MsgKind::Blob),
            0x1b => Some(MsgKind::PullFileRequest),
            0x1c => Some(MsgKind::RootsRequest),
            0x1d => Some(MsgKind::RootsReply),
            0x1e => Some(MsgKind::DeleteRequest),
            0x1f => Some(MsgKind::DeleteReply),
            0x20 => Some(MsgKind::RenameRequest),
            0x21 => Some(MsgKind::RenameReply),
            0x22 => Some(MsgKind::DeleteEntryRequest),
            0x23 => Some(MsgKind::DeleteEntryReply),
            0x24 => Some(MsgKind::TextPreviewRequest),
            0x25 => Some(MsgKind::TextPreviewReply),
            0x26 => Some(MsgKind::ImagePreviewRequest),
            0x27 => Some(MsgKind::ImagePreviewReply),
            _ => None,
        }
    }

    pub fn stream_type(self) -> StreamType {
        match self {
            MsgKind::Handshake
            | MsgKind::Heartbeat
            | MsgKind::ClipboardText
            | MsgKind::Notification
            | MsgKind::TransferControl
            | MsgKind::WifiDirectOffer
            | MsgKind::WifiDirectSignal
            | MsgKind::BtWake
            | MsgKind::ClipboardBatch
            | MsgKind::ClipboardAck => StreamType::Control,
            _ => StreamType::Data,
        }
    }

    /// Maximum accepted payload length for this kind.
    pub fn max_payload(self) -> u32 {
        match self {
            MsgKind::FileChunk => (CHUNK_SIZE + 32) as u32,
            MsgKind::ClipboardImageMeta => MAX_CONTROL_FRAME,
            MsgKind::Blob => MAX_DATA_FRAME,
            k if k.stream_type() == StreamType::Control => MAX_CONTROL_FRAME,
            _ => MAX_DATA_FRAME,
        }
    }
}

// ---------------------------------------------------------------------------
// Framing
// ---------------------------------------------------------------------------

/// Writes one frame: `[kind][u32 LE len][payload]` and flushes.
pub async fn write_frame<W>(writer: &mut W, kind: MsgKind, payload: &[u8]) -> Result<()>
where
    W: AsyncWrite + Unpin + ?Sized,
{
    let len = u32::try_from(payload.len())
        .map_err(|_| CoreError::protocol("frame payload exceeds u32"))?;
    writer.write_u8(kind.as_u8()).await?;
    writer.write_u32_le(len).await?;
    writer.write_all(payload).await?;
    writer.flush().await?;
    Ok(())
}

/// Writes a JSON-encoded frame.
pub async fn write_json_frame<W, T>(writer: &mut W, kind: MsgKind, value: &T) -> Result<()>
where
    W: AsyncWrite + Unpin + ?Sized,
    T: Serialize,
{
    let payload = serde_json::to_vec(value)?;
    write_frame(writer, kind, &payload).await
}

/// Reads one frame header and payload, validating the kind against `max_payload`.
pub async fn read_frame<R>(reader: &mut R) -> Result<(MsgKind, Vec<u8>)>
where
    R: AsyncRead + Unpin + ?Sized,
{
    let raw_kind = reader.read_u8().await?;
    let kind = MsgKind::from_u8(raw_kind)
        .ok_or_else(|| CoreError::protocol(format!("unknown message kind 0x{raw_kind:02x}")))?;
    let len = reader.read_u32_le().await?;
    if len > kind.max_payload() {
        return Err(CoreError::protocol(format!(
            "frame too large for {:?}: {len} bytes",
            kind
        )));
    }
    let mut payload = vec![0u8; len as usize];
    reader.read_exact(&mut payload).await?;
    Ok((kind, payload))
}

/// Reads one frame and JSON-decodes it.
pub async fn read_json_frame<R, T>(reader: &mut R) -> Result<(MsgKind, T)>
where
    R: AsyncRead + Unpin + ?Sized,
    T: DeserializeOwned,
{
    let (kind, payload) = read_frame(reader).await?;
    let value = serde_json::from_slice(&payload)?;
    Ok((kind, value))
}

/// Writes a binary file chunk: `[0x17][len][sha256 32B][bytes]`.
pub async fn write_chunk_frame<W>(writer: &mut W, sha256: &[u8; 32], data: &[u8]) -> Result<()>
where
    W: AsyncWrite + Unpin + ?Sized,
{
    let total = 32usize
        .checked_add(data.len())
        .ok_or_else(|| CoreError::protocol("chunk length overflow"))?;
    let total_u32 = u32::try_from(total).map_err(|_| CoreError::protocol("chunk too large"))?;
    writer.write_u8(MsgKind::FileChunk.as_u8()).await?;
    writer.write_u32_le(total_u32).await?;
    writer.write_all(sha256).await?;
    writer.write_all(data).await?;
    writer.flush().await?;
    Ok(())
}

/// Reads a chunk frame whose header has already been consumed by [`read_chunk_header`].
pub async fn read_chunk_payload<R>(reader: &mut R, len: u32) -> Result<([u8; 32], Vec<u8>)>
where
    R: AsyncRead + Unpin + ?Sized,
{
    if len < 32 || len as usize > CHUNK_SIZE + 32 {
        return Err(CoreError::protocol(format!(
            "invalid chunk frame length {len}"
        )));
    }
    let mut hash = [0u8; 32];
    reader.read_exact(&mut hash).await?;
    let mut data = vec![0u8; len as usize - 32];
    reader.read_exact(&mut data).await?;
    Ok((hash, data))
}

/// Reads the kind + length prefix of the next frame without the payload.
pub async fn read_chunk_header<R>(reader: &mut R) -> Result<(MsgKind, u32)>
where
    R: AsyncRead + Unpin + ?Sized,
{
    let raw_kind = reader.read_u8().await?;
    let kind = MsgKind::from_u8(raw_kind)
        .ok_or_else(|| CoreError::protocol(format!("unknown message kind 0x{raw_kind:02x}")))?;
    let len = reader.read_u32_le().await?;
    if len > kind.max_payload() {
        return Err(CoreError::protocol(format!(
            "frame too large for {:?}: {len} bytes",
            kind
        )));
    }
    Ok((kind, len))
}

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

/// Generic request/response envelope.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "status", content = "data", rename_all = "snake_case")]
pub enum Reply<T> {
    Ok(T),
    Err(String),
}

impl<T> Reply<T> {
    pub fn into_result(self) -> std::result::Result<T, String> {
        match self {
            Reply::Ok(value) => Ok(value),
            Reply::Err(err) => Err(err),
        }
    }
}

/// Application handshake, sent as the first control-stream message.
///
/// A `pair_code` is present only when the dialer is claiming an active one-time
/// code. Trusted peers omit it and are authenticated by NodeID alone.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HandshakeRequest {
    pub version: u8,
    pub device_name: String,
    #[serde(default)]
    pub pair_code: Option<String>,
    #[serde(default)]
    pub direct_addresses: Vec<String>,
    #[serde(default)]
    pub relay_url: Option<String>,
    /// Phone Bluetooth identity supplied during stage-1 network pairing.
    #[serde(default)]
    pub bt_mac: Option<String>,
    #[serde(default)]
    pub ble_id: Option<String>,
    #[serde(default)]
    pub lan_addrs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HandshakeResponse {
    pub version: u8,
    pub accepted: bool,
    pub device_name: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub direct_addresses: Vec<String>,
    #[serde(default)]
    pub relay_url: Option<String>,
    #[serde(default)]
    pub lan_addrs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HeartbeatMsg {
    pub sent_ms: u64,
}

/// Ephemeral Wi-Fi Direct credentials sent over the BLE control link.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WifiDirectOfferMsg {
    pub ssid: String,
    pub passphrase: String,
    pub host_ip: String,
    pub port: u16,
    pub token: String,
    pub expires_ms: u64,
    #[serde(default)]
    pub frequency_mhz: u32,
    #[serde(default)]
    pub bssid: Option<String>,
}

/// Small wall-clock tolerance when checking a peer-issued WFD offer. Beyond
/// this, an offer must be rejected as expired regardless of its shape.
pub const WIFI_DIRECT_OFFER_CLOCK_SKEW_MS: u64 = 5_000;

impl WifiDirectOfferMsg {
    pub fn validate(&self, now_ms: u64) -> Result<()> {
        if !(1..=32).contains(&self.ssid.len()) {
            return Err(CoreError::protocol("Wi-Fi Direct SSID length is invalid"));
        }
        if !(8..=63).contains(&self.passphrase.len()) {
            return Err(CoreError::protocol(
                "Wi-Fi Direct passphrase length is invalid",
            ));
        }
        if !self
            .passphrase
            .bytes()
            .all(|byte| (0x20..=0x7e).contains(&byte))
        {
            return Err(CoreError::protocol(
                "Wi-Fi Direct passphrase has invalid bytes",
            ));
        }
        if self.host_ip.parse::<std::net::IpAddr>().is_err() || self.port == 0 {
            return Err(CoreError::protocol("Wi-Fi Direct endpoint is invalid"));
        }
        if self.token.len() < 32 {
            return Err(CoreError::protocol("Wi-Fi Direct token is too short"));
        }
        if now_ms
            >= self
                .expires_ms
                .saturating_add(WIFI_DIRECT_OFFER_CLOCK_SKEW_MS)
        {
            return Err(CoreError::protocol("Wi-Fi Direct offer expired"));
        }
        Ok(())
    }

    /// Converts an inbound offer into transport credentials after checking it
    /// against local wall time. Only a small bounded clock skew is tolerated;
    /// the offer's own timestamp can never extend its lifetime.
    pub fn to_offer(&self, now_ms: u64) -> Result<crate::transport::WifiDirectOffer> {
        self.validate(now_ms)?;
        Ok(crate::transport::WifiDirectOffer {
            ssid: self.ssid.clone(),
            passphrase: self.passphrase.clone(),
            host_ip: self.host_ip.clone(),
            port: self.port,
            token: self.token.clone(),
            expires_ms: self.expires_ms,
            frequency_mhz: self.frequency_mhz,
            bssid: self.bssid.clone(),
        })
    }
}

/// Wi-Fi Direct signalling kinds carried by [`MsgKind::WifiDirectSignal`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WfdSignalKind {
    /// Sender asks the host to publish an advertisement and a tunnel.
    Prepare,
    /// Host publishes fresh session credentials.
    Offer,
    /// Either side attached the authenticated tunnel successfully.
    Ready,
    /// The attempt stopped; `reason` carries a WFD_* code when known.
    Abort,
}

/// One Wi-Fi Direct control-plane signal.
///
/// Phase 1 carries these over the iroh control stream so that a missing
/// Bluetooth link can never block a direct transfer; the BLE path keeps using
/// its compact legacy JSON for as long as it is available.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WfdSignal {
    pub kind: WfdSignalKind,
    /// Random id shared by every transport that carries this signal, so a
    /// receiver can drop a duplicate arriving over Bluetooth and iroh.
    #[serde(default)]
    pub msg_id: String,
    #[serde(default)]
    pub request_id: String,
    #[serde(default)]
    pub offer: Option<WifiDirectOfferMsg>,
    #[serde(default)]
    pub reason: Option<String>,
}

impl WfdSignal {
    pub fn new(kind: WfdSignalKind) -> Self {
        Self {
            kind,
            msg_id: String::new(),
            request_id: String::new(),
            offer: None,
            reason: None,
        }
    }

    pub fn with_msg_id(mut self, msg_id: impl Into<String>) -> Self {
        self.msg_id = msg_id.into();
        self
    }

    pub fn with_offer(mut self, offer: &crate::transport::WifiDirectOffer) -> Self {
        self.offer = Some(offer.into());
        self
    }

    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }
}

impl From<&crate::transport::WifiDirectOffer> for WifiDirectOfferMsg {
    fn from(offer: &crate::transport::WifiDirectOffer) -> Self {
        Self {
            ssid: offer.ssid.clone(),
            passphrase: offer.passphrase.clone(),
            host_ip: offer.host_ip.clone(),
            port: offer.port,
            token: offer.token.clone(),
            expires_ms: offer.expires_ms,
            frequency_mhz: offer.frequency_mhz,
            bssid: offer.bssid.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ClipboardTextMsg {
    /// Random id used by the receiver to drop cross-transport duplicates.
    #[serde(default)]
    pub msg_id: String,
    pub text: String,
}

/// One queued clipboard entry replayed from the phone's offline queue.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ClipboardBatchItem {
    #[serde(default)]
    pub msg_id: String,
    pub text: String,
}

fn default_batch_final() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ClipboardBatchMsg {
    pub items: Vec<ClipboardBatchItem>,
    /// True for the last chunk of one replay. The PC writes only the newest
    /// item of the final chunk to its clipboard while recording all history.
    #[serde(default = "default_batch_final")]
    pub final_chunk: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ClipboardAckMsg {
    pub msg_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationImage {
    /// `image/jpeg` or `image/png`.
    pub mime: String,
    pub width: u32,
    pub height: u32,
    /// Base64-encoded compressed image bytes.
    pub data_base64: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct NotificationMsg {
    /// Random id used by the receiver to drop cross-transport duplicates.
    #[serde(default)]
    pub msg_id: String,
    pub package: String,
    pub title: String,
    pub body: String,
    pub posted_ms: u64,
    /// Human-readable application label, when the sender knows it.
    #[serde(default)]
    pub app_name: Option<String>,
    /// Optional base64-encoded PNG app icon (small, already scaled by sender).
    #[serde(default)]
    pub icon_png: Option<String>,
    /// Inline pictures carried by the notification (bounded by the sender).
    #[serde(default)]
    pub images: Vec<NotificationImage>,
}

impl NotificationMsg {
    /// Dedup key: package + title + body + image fingerprints.
    pub fn dedup_key(&self) -> String {
        let mut key = format!("{}\u{1f}{}\u{1f}{}", self.package, self.title, self.body);
        for image in &self.images {
            key.push('\u{1f}');
            key.push_str(&image_fingerprint(image));
        }
        key
    }
}

fn image_fingerprint(image: &NotificationImage) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(image.data_base64.as_bytes());
    let digest = hasher.finalize();
    format!(
        "{}:{}x{}:{}",
        image.mime,
        image.width,
        image.height,
        hex::encode(&digest[..8])
    )
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransferAction {
    Pause,
    Resume,
    Cancel,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TransferControlMsg {
    pub transfer_id: String,
    pub action: TransferAction,
    #[serde(default)]
    pub note: Option<String>,
}

/// Where the peer wants an incoming original image to land.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ImageTarget {
    /// Write into the OS clipboard.
    Clipboard,
    /// Save as a regular file.
    SaveFile,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ClipboardImageMeta {
    /// Random id used by the receiver to drop retried/cross-path duplicates.
    #[serde(default)]
    pub msg_id: String,
    pub target: ImageTarget,
    /// MIME-ish format label: `png`, `jpeg`, `bmp`, `webp`, `gif`.
    pub format: String,
    pub byte_len: u64,
    pub sha256: String,
    #[serde(default)]
    pub suggested_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DirListRequestMsg {
    pub root: String,
    pub rel: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ThumbnailRequestMsg {
    pub root: String,
    pub rel: String,
}

/// Initiator asks the peer to stream one whitelisted file back.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PullFileRequestMsg {
    pub root: String,
    pub rel: String,
    /// Where the initiator wants the file saved (relative to its output dir).
    pub dest_rel: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ThumbnailData {
    /// `jpeg` for now; kept explicit for future encoders.
    pub format: String,
    pub bytes_b64: String,
}

impl ThumbnailData {
    pub fn new_jpeg(bytes: &[u8]) -> Self {
        Self {
            format: "jpeg".to_string(),
            bytes_b64: base64::engine::general_purpose::STANDARD.encode(bytes),
        }
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        base64::engine::general_purpose::STANDARD
            .decode(&self.bytes_b64)
            .map_err(|e| CoreError::protocol(format!("thumbnail base64: {e}")))
    }
}

/// One directory entry as exposed by the file browser.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_ms: u64,
    pub is_image: bool,
}

/// A whitelisted browse root advertised to the paired host.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RootInfo {
    pub id: String,
    pub label: String,
}

/// Empty request body: asks the peer for its browse roots.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct RootsRequestMsg {}

/// Asks the peer to delete one file inside a whitelisted root.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeleteRequestMsg {
    pub root: String,
    pub rel: String,
}

/// Asks the peer to rename a file or directory inside a whitelisted root.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RenameRequestMsg {
    pub root: String,
    pub rel: String,
    pub new_name: String,
}

/// Asks the peer to move a file or directory to the recycle bin (Windows)
/// inside a whitelisted root.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeleteEntryRequestMsg {
    pub root: String,
    pub rel: String,
}

/// 请求读取远程文本文件的前段内容（默认最多 256 KiB）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TextPreviewRequestMsg {
    pub root: String,
    pub rel: String,
    #[serde(default)]
    pub max_bytes: u32,
}

/// 文本片段预览响应。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TextPreviewData {
    pub text: String,
    pub truncated: bool,
    pub total_size: u64,
}

/// 请求远程图片的轻量预览（长边缩放到 max_edge）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImagePreviewRequestMsg {
    pub root: String,
    pub rel: String,
    #[serde(default)]
    pub max_edge: u32,
}

/// 图片轻量预览响应，图片字节以 base64 承载。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImagePreviewData {
    pub mime: String,
    pub width: u32,
    pub height: u32,
    pub data_base64: String,
}

impl ImagePreviewData {
    pub fn new(mime: &str, width: u32, height: u32, bytes: &[u8]) -> Self {
        Self {
            mime: mime.to_string(),
            width,
            height,
            data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        }
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        base64::engine::general_purpose::STANDARD
            .decode(&self.data_base64)
            .map_err(|e| CoreError::protocol(format!("image preview base64: {e}")))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileStartMsg {
    pub transfer_id: String,
    pub root: String,
    pub rel: String,
    pub total_size: u64,
    pub chunk_size: u32,
    /// True when the sender calculates the whole-file SHA-256 while streaming
    /// chunks and reports it only in [`FileEndMsg`]. Older receivers ignore
    /// unknown fields and still verify the tail digest against the saved file.
    #[serde(default)]
    pub streaming_sha256: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileResumeMsg {
    /// Chunk-aligned byte offset the receiver already holds.
    pub start_offset: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileEndMsg {
    /// Hex SHA-256 of the whole file, computed incrementally during streaming.
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileAckMsg {
    pub ok: bool,
    pub bytes_written: u64,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_and_kind_tags_roundtrip() {
        for raw in [0x01u8, 0x02] {
            assert_eq!(StreamType::from_u8(raw).unwrap().as_u8(), raw);
        }
        assert!(StreamType::from_u8(0x03).is_none());

        for raw in [
            0x01u8, 0x02, 0x03, 0x04, 0x05, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18,
            0x19, 0x1a, 0x1e, 0x1f, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27,
        ] {
            let kind = MsgKind::from_u8(raw).unwrap();
            assert_eq!(kind.as_u8(), raw);
        }
        assert!(MsgKind::from_u8(0x7f).is_none());
        assert_eq!(MsgKind::ClipboardText.stream_type(), StreamType::Control);
        assert_eq!(MsgKind::FileChunk.stream_type(), StreamType::Data);
        assert_eq!(MsgKind::TextPreviewRequest.stream_type(), StreamType::Data);
        assert_eq!(MsgKind::ImagePreviewReply.stream_type(), StreamType::Data);

        let preview = ImagePreviewData::new("image/jpeg", 10, 20, b"abc");
        assert_eq!(preview.to_bytes().unwrap(), b"abc");
    }

    #[tokio::test]
    async fn frame_roundtrip() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        let msg = ClipboardTextMsg {
            msg_id: "abc".into(),
            text: "hello 世界".to_string(),
        };
        write_json_frame(&mut a, MsgKind::ClipboardText, &msg)
            .await
            .unwrap();
        let (kind, got): (MsgKind, ClipboardTextMsg) = read_json_frame(&mut b).await.unwrap();
        assert_eq!(kind, MsgKind::ClipboardText);
        assert_eq!(got, msg);
    }

    #[tokio::test]
    async fn unknown_kind_is_rejected() {
        let (mut a, mut b) = tokio::io::duplex(64);
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            a.write_all(&[0x7f, 0, 0, 0, 0]).await.unwrap();
            a.shutdown().await.unwrap();
        });
        let err = read_frame(&mut b).await.unwrap_err();
        assert!(err.to_string().contains("unknown message kind"));
    }

    #[tokio::test]
    async fn chunk_frame_roundtrip() {
        let (mut a, mut b) = tokio::io::duplex(4096);
        let data = vec![7u8; 1000];
        let hash = [9u8; 32];
        write_chunk_frame(&mut a, &hash, &data).await.unwrap();
        let (kind, len) = read_chunk_header(&mut b).await.unwrap();
        assert_eq!(kind, MsgKind::FileChunk);
        let (got_hash, got) = read_chunk_payload(&mut b, len).await.unwrap();
        assert_eq!(got_hash, hash);
        assert_eq!(got, data);
    }

    #[test]
    fn notification_images_affect_dedup_key() {
        let base = NotificationMsg {
            package: "com.example.chat".into(),
            title: "Alice".into(),
            body: "hello".into(),
            ..Default::default()
        };
        assert_eq!(base.dedup_key(), base.clone().dedup_key());

        let mut with_image = base.clone();
        with_image.images.push(NotificationImage {
            mime: "image/png".into(),
            width: 10,
            height: 10,
            data_base64: "AA==".into(),
        });
        assert_ne!(base.dedup_key(), with_image.dedup_key());
    }

    #[test]
    fn msg_id_is_optional_on_the_wire() {
        let text: ClipboardTextMsg = serde_json::from_str(r#"{"text":"hi"}"#).unwrap();
        assert!(text.msg_id.is_empty());

        let notification: NotificationMsg =
            serde_json::from_str(r#"{"package":"p","title":"t","body":"b","posted_ms":1}"#)
                .unwrap();
        assert!(notification.msg_id.is_empty());

        let signal: WfdSignal =
            serde_json::from_str(r#"{"kind":"prepare","request_id":"r"}"#).unwrap();
        assert!(signal.msg_id.is_empty());
        assert_eq!(signal.kind, WfdSignalKind::Prepare);
    }

    #[test]
    fn wfd_signal_roundtrips_msg_id() {
        let signal = WfdSignal::new(WfdSignalKind::Ready).with_msg_id("deadbeef");
        let json = serde_json::to_string(&signal).unwrap();
        let back: WfdSignal = serde_json::from_str(&json).unwrap();
        assert_eq!(back.msg_id, "deadbeef");
    }

    fn sample_wfd_offer(expires_ms: u64) -> WifiDirectOfferMsg {
        WifiDirectOfferMsg {
            ssid: "DIRECT-AL-test".into(),
            passphrase: "abcdefgh".into(),
            host_ip: "192.168.49.1".into(),
            port: 8989,
            token: "a".repeat(32),
            expires_ms,
            frequency_mhz: 0,
            bssid: None,
        }
    }

    #[test]
    fn wfd_offer_is_checked_against_real_now_with_bounded_skew() {
        let expires = 1_000_000;
        let offer = sample_wfd_offer(expires);
        assert!(offer.to_offer(expires - 1).is_ok());
        assert!(offer
            .to_offer(expires + WIFI_DIRECT_OFFER_CLOCK_SKEW_MS - 1)
            .is_ok());
        assert!(offer
            .to_offer(expires + WIFI_DIRECT_OFFER_CLOCK_SKEW_MS)
            .is_err());
        assert!(offer.to_offer(expires + 600_000).is_err());
    }

    #[test]
    fn wfd_offer_rejects_non_printable_passphrase() {
        let mut offer = sample_wfd_offer(2_000_000);
        offer.passphrase = "abcde\n654".into();
        assert!(offer.to_offer(1_000_000).is_err());
        offer.passphrase = "abcdefgh\u{7f}".into();
        assert!(offer.to_offer(1_000_000).is_err());
    }
}
