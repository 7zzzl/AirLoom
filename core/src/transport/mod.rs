//! Transport abstraction.
//!
//! Phase one ships [`IrohTransport`] only, but everything above this module
//! talks to [`Transport`] / [`ConnectionHandle`], so Bluetooth and Wi-Fi Direct
//! backends can be added later without touching sync, file, or FFI code.

pub mod ble;
pub mod ble_link;
pub mod bt_link;
pub mod iroh;
pub mod lan;
pub mod router;
pub mod wfd_link;
pub mod wifidirect;

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};

use crate::error::Result;

pub use ble::{BleFragmenter, BleReassembler};
pub use ble_link::BleLink;
pub use bt_link::BtLink;
pub use iroh::IrohTransport;
pub use router::{NearbyRoute, RouterAction, RouterEvent, SmartRouter};
pub use wfd_link::{WfdConnection, WfdRole};
pub use wifidirect::WifiDirectOffer;

/// RFCOMM service UUID advertised and scanned by both platforms.
pub const AIRLOOM_RFCOMM_UUID: &str = "8f0a2c9d-4b6e-4f1a-9e2d-7c5b3a1d0e64";

/// A peer's public identity (iroh endpoint id / Ed25519 public key).
pub type NodeId = ::iroh::EndpointId;

/// Which transport backend produced a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportKind {
    Iroh,
    /// Reserved for the Bluetooth backend.
    Bluetooth,
    /// Reserved for the Wi-Fi Direct backend.
    WifiDirect,
}

impl fmt::Display for TransportKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransportKind::Iroh => write!(f, "iroh"),
            TransportKind::Bluetooth => write!(f, "bluetooth"),
            TransportKind::WifiDirect => write!(f, "wifi-direct"),
        }
    }
}

/// How the live connection is currently routed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    /// Direct path on the same LAN (private/loopback/link-local address).
    Lan,
    /// Dedicated authenticated TCP link on the same LAN (kept alive alongside
    /// Bluetooth and used before iroh is ever started).
    LocalLan,
    /// Direct path over the internet (public address, hole punched).
    RemoteP2p,
    /// Traffic relayed through an iroh relay (no direct path yet).
    Relay,
    /// Connected over BLE GATT (control, text, notifications).
    Bluetooth,
    /// On-demand Wi-Fi Direct data channel.
    WifiDirect,
    /// Connection is not carrying traffic (waiting / reconnecting).
    Standby,
}

impl ChannelKind {
    /// UI label used by both apps.
    pub fn label(self) -> &'static str {
        match self {
            ChannelKind::Lan | ChannelKind::LocalLan => "局域网",
            ChannelKind::RemoteP2p => "远程 P2P",
            ChannelKind::Relay => "远程中继",
            ChannelKind::Bluetooth => "蓝牙",
            // Product-facing name for the on-demand P2P/Wi-Fi Direct link.
            // The machine code (`ChannelKind::as_str` / FFI channel) stays wifi_direct.
            ChannelKind::WifiDirect => "近场直连",
            ChannelKind::Standby => "待命",
        }
    }

    pub fn is_online(self) -> bool {
        !matches!(self, ChannelKind::Standby)
    }
}

impl fmt::Display for ChannelKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// One bidirectional QUIC stream, type-erased for other transports.
pub struct BiStream {
    pub send: Box<dyn AsyncWrite + Unpin + Send>,
    pub recv: Box<dyn AsyncRead + Unpin + Send>,
}

impl fmt::Debug for BiStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BiStream").finish_non_exhaustive()
    }
}

/// An authenticated, open connection to one peer.
#[async_trait]
pub trait ConnectionHandle: Send + Sync {
    fn remote_id(&self) -> NodeId;

    /// Direct addresses reported by the peer at handshake time.
    fn remote_addresses(&self) -> Vec<String>;

    /// Live channel classification.
    fn channel(&self) -> ChannelKind;

    /// False once the connection has been closed.
    fn is_online(&self) -> bool;

    /// True once the connection has been closed or failed. Distinct from
    /// `!is_online()` for tunnels whose socket is alive while the encrypted
    /// handshake is still completing.
    fn is_closed(&self) -> bool {
        !self.is_online()
    }

    async fn open_bi(&self) -> Result<BiStream>;

    async fn accept_bi(&self) -> Result<BiStream>;

    /// Sends a lightweight authenticated heartbeat so the peer's link-idle
    /// timer stays fresh while a local pre-transfer step (such as hashing a
    /// large file) produces no application bytes yet. Transports without a
    /// peer-side idle reclaim (for example iroh) use the no-op default.
    fn keepalive(&self) -> Result<()> {
        Ok(())
    }

    /// Resolves once the underlying channel classification changes, or `None`
    /// when the connection closes.
    async fn watch_channel_change(&self) -> Option<ChannelKind> {
        None
    }

    /// Human-readable path diagnostics (local/remote addresses & selected path).
    fn describe_paths(&self) -> String {
        String::new()
    }

    fn close(&self, reason: &str);
}

/// A bound, listening transport backend.
#[async_trait]
pub trait Transport: Send + Sync {
    fn kind(&self) -> TransportKind;

    fn local_id(&self) -> NodeId;

    fn device_name(&self) -> String;

    /// Direct addresses the local endpoint is reachable on right now.
    fn direct_addresses(&self) -> Vec<String>;

    /// Configured custom relay URL, if any.
    fn relay_url(&self) -> Option<String>;

    /// Waits for the next inbound connection.
    async fn accept(&self) -> Result<Option<Arc<dyn ConnectionHandle>>>;

    /// Dials a peer. `addrs` are `ip:port` strings from the pairing payload or
    /// handshake; `relay_url` overrides the default relay for this dial.
    async fn connect(
        &self,
        node_id: NodeId,
        addrs: &[String],
        relay_url: Option<&str>,
    ) -> Result<Arc<dyn ConnectionHandle>>;

    async fn close(&self);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_labels_and_online_state() {
        assert_eq!(ChannelKind::Lan.label(), "局域网");
        assert_eq!(ChannelKind::RemoteP2p.label(), "远程 P2P");
        assert_eq!(ChannelKind::Relay.label(), "远程中继");
        assert_eq!(ChannelKind::Standby.label(), "待命");
        assert_eq!(ChannelKind::Bluetooth.label(), "蓝牙");
        assert_eq!(ChannelKind::WifiDirect.label(), "近场直连");
        assert!(!ChannelKind::Standby.is_online());
        assert!(ChannelKind::Relay.is_online());
        assert!(ChannelKind::Bluetooth.is_online());
    }
}
