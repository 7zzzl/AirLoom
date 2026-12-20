//! # airloom-core
//!
//! Shared Rust core for AirLoom: a purely local, cloud-business-server-free
//! bridge between Windows and Android.
//!
//! * [`transport`] — `Transport` abstraction plus the iroh QUIC implementation.
//! * [`protocol`] — the dual-stream (control/data) binary protocol.
//! * [`sync`] — clipboard and notification anti-echo deduplication.
//! * [`files`] — traversal-proof, whitelisted file service with thumbnails and
//!   resumable 1 MiB chunked transfers.
//! * [`pairing`] — QR payloads, one-time codes, persisted trust list.
//! * [`logging`] — in-memory ring diagnostics with text export.
//! * [`node`] — the `AirLoomCore` orchestrator used by both frontends.

#[cfg(target_os = "android")]
mod android;

pub mod chunk;
pub mod error;
pub mod ffi;
pub mod files;
pub mod logging;
pub mod nearby_token;
pub mod node;
pub mod pairing;
pub mod protocol;
pub mod sync;
pub mod transport;

uniffi::setup_scaffolding!();

pub use error::{CoreError, Result};
pub use logging::{export_logs, LogLevel, RingLog};
pub use nearby_token::{NEARBY_TOKEN_BYTES, NEARBY_TOKEN_WINDOW_SECS};
pub use node::{
    AirLoomCore, CoreCallbacks, CoreConfig, PeerSnapshot, RelaySetting, StatusSnapshot,
    TransferDirection, TransferState, TransferUpdate,
};
pub use pairing::{NetworkPairPeer, PairingPayload, TrustStore, TrustedPeer};
pub use protocol::{FileEntry, ImageTarget, NotificationMsg, TransferAction};
pub use transport::{
    BtLink, ChannelKind, ConnectionHandle, NodeId, Transport, TransportKind, WifiDirectOffer,
    AIRLOOM_RFCOMM_UUID,
};
