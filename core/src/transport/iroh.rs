//! iroh-backed transport: QUIC over UDP with optional custom relays.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use iroh::endpoint::{presets, QuicTransportConfig, VarInt};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl, SecretKey, TransportAddr};
use tokio::io::{AsyncRead, AsyncWrite};

use super::{BiStream, ChannelKind, ConnectionHandle, NodeId, Transport, TransportKind};
use crate::error::{CoreError, Result};
use crate::protocol::ALPN;

/// Connection attempt timeout.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Enlarged QUIC flow-control windows help throughput on high-latency relay paths.
const QUIC_RECEIVE_WINDOW_BYTES: u32 = 16 * 1024 * 1024;

/// Relay configuration for the endpoint.
#[derive(Debug, Clone, Default)]
pub enum RelayConfig {
    /// No relay at all (LAN / direct-only). Used by tests.
    Disabled,
    /// iroh's public relay set.
    #[default]
    Default,
    /// User-supplied relay map.
    Custom(Vec<String>),
}

/// Endpoint configuration.
#[derive(Debug, Clone)]
pub struct IrohConfig {
    pub secret_key: Option<SecretKey>,
    pub bind_addr: SocketAddr,
    pub relay: RelayConfig,
    pub alpn: Vec<Vec<u8>>,
}

impl Default for IrohConfig {
    fn default() -> Self {
        Self {
            secret_key: None,
            bind_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
            relay: RelayConfig::Default,
            alpn: vec![ALPN.to_vec()],
        }
    }
}

impl IrohConfig {
    /// Direct-only configuration bound to localhost (tests).
    pub fn local_direct(secret_key: Option<SecretKey>) -> Self {
        Self {
            secret_key,
            bind_addr: "127.0.0.1:0".parse().expect("valid literal"),
            relay: RelayConfig::Disabled,
            alpn: vec![ALPN.to_vec()],
        }
    }
}

/// The iroh transport.
pub struct IrohTransport {
    endpoint: Endpoint,
    device_name: String,
    relay_url: Option<String>,
    kind: TransportKind,
}

impl IrohTransport {
    /// Binds a QUIC endpoint and starts accepting connections.
    pub async fn bind(device_name: impl Into<String>, config: IrohConfig) -> Result<Self> {
        let relay_url = match &config.relay {
            RelayConfig::Custom(urls) if !urls.is_empty() => Some(urls[0].clone()),
            _ => None,
        };

        let transport_config = QuicTransportConfig::builder()
            .stream_receive_window(VarInt::from_u32(QUIC_RECEIVE_WINDOW_BYTES))
            .receive_window(VarInt::from_u32(QUIC_RECEIVE_WINDOW_BYTES))
            .build();

        let mut builder = Endpoint::builder(presets::N0)
            .transport_config(transport_config)
            .alpns(config.alpn.clone())
            .bind_addr(config.bind_addr)
            .map_err(|e| CoreError::transport(format!("invalid bind address: {e}")))?;

        builder = match config.relay {
            RelayConfig::Disabled => builder.relay_mode(RelayMode::Disabled),
            RelayConfig::Default => builder.relay_mode(RelayMode::Default),
            RelayConfig::Custom(urls) => {
                let mut parsed = Vec::with_capacity(urls.len());
                for url in urls {
                    let relay: RelayUrl = url
                        .parse()
                        .map_err(|e| CoreError::transport(format!("bad relay url {url}: {e}")))?;
                    parsed.push(relay);
                }
                builder.relay_mode(RelayMode::custom(parsed))
            }
        };

        if let Some(key) = config.secret_key {
            builder = builder.secret_key(key);
        }

        let endpoint = builder
            .bind()
            .await
            .map_err(|e| CoreError::transport(format!("bind endpoint: {e}")))?;

        Ok(Self {
            endpoint,
            device_name: device_name.into(),
            relay_url,
            kind: TransportKind::Iroh,
        })
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Actual bound UDP address (useful when binding port 0 in tests).
    pub fn bound_addr(&self) -> Option<SocketAddr> {
        self.endpoint
            .addr()
            .addrs
            .iter()
            .find_map(|addr| match addr {
                TransportAddr::Ip(sock) => Some(*sock),
                _ => None,
            })
    }

    /// Local `ip:port` addresses for the pairing payload.
    pub fn direct_addresses_vec(&self) -> Vec<String> {
        self.endpoint
            .addr()
            .addrs
            .iter()
            .filter_map(|addr| match addr {
                TransportAddr::Ip(sock) => Some(sock.to_string()),
                _ => None,
            })
            .collect()
    }

    /// Notify iroh that host network interfaces changed (e.g. Android 5G <-> Wi-Fi).
    pub async fn network_change(&self) {
        self.endpoint.network_change().await;
    }

    /// Diagnostic summary of what the iroh endpoint currently sees for `peer`.
    pub async fn describe_remote(&self, peer: NodeId) -> String {
        let local: Vec<String> = self
            .endpoint
            .addr()
            .addrs
            .iter()
            .map(|addr| format!("{addr:?}"))
            .collect();
        let remote = match self.endpoint.remote_info(peer).await {
            Some(info) => info
                .addrs()
                .map(|entry| format!("{:?}", entry.addr()))
                .collect::<Vec<_>>()
                .join(", "),
            None => "none".to_string(),
        };
        format!("local=[{}] remote=[{}]", local.join(", "), remote)
    }
}

#[async_trait]
impl Transport for IrohTransport {
    fn kind(&self) -> TransportKind {
        self.kind
    }

    fn local_id(&self) -> NodeId {
        self.endpoint.id()
    }

    fn device_name(&self) -> String {
        self.device_name.clone()
    }

    fn direct_addresses(&self) -> Vec<String> {
        self.direct_addresses_vec()
    }

    fn relay_url(&self) -> Option<String> {
        // Prefer the relay this endpoint actually selected. With the default
        // relay map the chosen home relay is only known after the endpoint has
        // connected, and it must be the one carried in the pairing QR so a
        // peer on another network can dial through the same relay.
        for addr in self.endpoint.addr().addrs {
            if let TransportAddr::Relay(url) = addr {
                return Some(url.to_string());
            }
        }
        self.relay_url.clone()
    }

    async fn accept(&self) -> Result<Option<Arc<dyn ConnectionHandle>>> {
        let incoming = self
            .endpoint
            .accept()
            .await
            .ok_or_else(|| CoreError::transport("endpoint closed"))?;
        let accepting = incoming
            .accept()
            .map_err(|e| CoreError::transport(format!("accept: {e}")))?;
        let connection = accepting
            .await
            .map_err(|e| CoreError::transport(format!("accept handshake: {e}")))?;
        Ok(Some(Arc::new(IrohConnection {
            conn: Arc::new(connection),
            endpoint: self.endpoint.clone(),
        }) as Arc<dyn ConnectionHandle>))
    }

    async fn connect(
        &self,
        node_id: NodeId,
        addrs: &[String],
        relay_url: Option<&str>,
    ) -> Result<Arc<dyn ConnectionHandle>> {
        let mut target = EndpointAddr::new(node_id);
        for raw in addrs {
            let sock: SocketAddr = raw
                .parse()
                .map_err(|e| CoreError::transport(format!("bad direct address {raw}: {e}")))?;
            target = target.with_ip_addr(sock);
        }
        if let Some(relay) = relay_url {
            let url: RelayUrl = relay
                .parse()
                .map_err(|e| CoreError::transport(format!("bad relay url {relay}: {e}")))?;
            target = target.with_relay_url(url);
        }
        let fut = self.endpoint.connect(target, ALPN);
        let connection = tokio::time::timeout(CONNECT_TIMEOUT, fut)
            .await
            .map_err(|_| CoreError::Timeout(format!("connect to {node_id}")))?
            .map_err(|e| CoreError::transport(format!("connect: {e}")))?;
        Ok(Arc::new(IrohConnection {
            conn: Arc::new(connection),
            endpoint: self.endpoint.clone(),
        }))
    }

    async fn close(&self) {
        self.endpoint.close().await;
    }
}

struct IrohConnection {
    conn: Arc<iroh::endpoint::Connection>,
    endpoint: Endpoint,
}

impl IrohConnection {
    fn local_ips(&self) -> Vec<IpAddr> {
        self.endpoint
            .addr()
            .addrs
            .iter()
            .filter_map(|addr| match addr {
                TransportAddr::Ip(sock) => Some(sock.ip()),
                _ => None,
            })
            .collect()
    }

    fn classify(&self) -> ChannelKind {
        let paths = self.conn.paths();
        let local_ips = self.local_ips();
        let mut selected_kind: Option<ChannelKind> = None;
        let mut has_any_ip = false;
        let mut has_lan_ip = false;
        let mut has_relay = false;
        for path in paths.iter() {
            match path.remote_addr() {
                TransportAddr::Ip(sock) => {
                    has_any_ip = true;
                    let lan = is_lan_ip(sock.ip()) || is_same_subnet_any(sock.ip(), &local_ips);
                    if lan {
                        has_lan_ip = true;
                    }
                    if path.is_selected() {
                        selected_kind = Some(if lan {
                            ChannelKind::Lan
                        } else {
                            ChannelKind::RemoteP2p
                        });
                    }
                }
                TransportAddr::Relay(_) => {
                    has_relay = true;
                    if path.is_selected() {
                        selected_kind = Some(ChannelKind::Relay);
                    }
                }
                _ => {
                    if path.is_selected() {
                        selected_kind = Some(ChannelKind::RemoteP2p);
                    }
                }
            }
        }
        // Hotspot / dual-stack stabilization: as long as a direct IP path is
        // live (not solely Relay) and any open direct path is RFC1918,
        // link-local (fe80::), or same-subnet, classify stably as `Lan` so a
        // cellular public IPv6 path never causes `Lan <-> RemoteP2p` jitter.
        if has_lan_ip && selected_kind != Some(ChannelKind::Relay) {
            return ChannelKind::Lan;
        }
        if let Some(kind) = selected_kind {
            return kind;
        }
        if has_any_ip {
            ChannelKind::RemoteP2p
        } else if has_relay {
            ChannelKind::Relay
        } else {
            ChannelKind::Standby
        }
    }
}

fn is_same_subnet(local: IpAddr, remote: IpAddr) -> bool {
    match (local, remote) {
        (IpAddr::V4(a), IpAddr::V4(b)) => {
            !a.is_unspecified() && !b.is_unspecified() && a.octets()[0..3] == b.octets()[0..3]
        }
        (IpAddr::V6(a), IpAddr::V6(b)) => {
            !a.is_unspecified() && !b.is_unspecified() && a.segments()[0..4] == b.segments()[0..4]
        }
        _ => false,
    }
}

fn is_same_subnet_any(remote: IpAddr, locals: &[IpAddr]) -> bool {
    locals.iter().any(|local| is_same_subnet(*local, remote))
}

fn is_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => is_lan_ipv6(v6),
    }
}

fn is_lan_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() {
        return true;
    }
    let segments = ip.segments();
    // Unique local (fc00::/7) and link-local (fe80::/10).
    (segments[0] & 0xfe00) == 0xfc00 || (segments[0] & 0xffc0) == 0xfe80
}

#[async_trait]
impl ConnectionHandle for IrohConnection {
    fn remote_id(&self) -> NodeId {
        self.conn.remote_id()
    }

    fn remote_addresses(&self) -> Vec<String> {
        self.conn
            .paths()
            .iter()
            .filter_map(|p| match p.remote_addr() {
                TransportAddr::Ip(sock) => Some(sock.to_string()),
                _ => None,
            })
            .collect()
    }

    fn channel(&self) -> ChannelKind {
        self.classify()
    }

    fn is_online(&self) -> bool {
        self.conn.close_reason().is_none()
    }

    async fn open_bi(&self) -> Result<BiStream> {
        let (send, recv) = self
            .conn
            .open_bi()
            .await
            .map_err(|e| CoreError::transport(format!("open_bi: {e}")))?;
        Ok(BiStream {
            send: Box::new(send) as Box<dyn AsyncWrite + Unpin + Send>,
            recv: Box::new(recv) as Box<dyn AsyncRead + Unpin + Send>,
        })
    }

    async fn accept_bi(&self) -> Result<BiStream> {
        let (send, recv) = self
            .conn
            .accept_bi()
            .await
            .map_err(|e| CoreError::transport(format!("accept_bi: {e}")))?;
        Ok(BiStream {
            send: Box::new(send) as Box<dyn AsyncWrite + Unpin + Send>,
            recv: Box::new(recv) as Box<dyn AsyncRead + Unpin + Send>,
        })
    }

    async fn watch_channel_change(&self) -> Option<ChannelKind> {
        let initial = self.classify();
        let mut stream = self.conn.paths_stream();
        let matched = stream.wait_any(|_| self.classify() != initial).await?;
        drop(matched);
        Some(self.classify())
    }

    fn describe_paths(&self) -> String {
        let parts: Vec<String> = self
            .conn
            .paths()
            .iter()
            .map(|p| {
                format!(
                    "{:?}(sel={},relay={},rtt={}ms)",
                    p.remote_addr(),
                    p.is_selected(),
                    p.is_relay(),
                    p.rtt().as_millis()
                )
            })
            .collect();
        parts.join("; ")
    }

    fn close(&self, reason: &str) {
        self.conn.close(0u32.into(), reason.as_bytes());
    }
}

/// Convenience helper used by the node to build peers from `EndpointId`.
pub fn parse_node_id(raw: &str) -> Result<EndpointId> {
    raw.trim()
        .parse::<EndpointId>()
        .map_err(|e| CoreError::InvalidPayload(format!("node id: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lan_classification() {
        assert!(is_lan_ip("192.168.1.3".parse().unwrap()));
        assert!(is_lan_ip("10.1.2.3".parse().unwrap()));
        assert!(is_lan_ip("127.0.0.1".parse().unwrap()));
        assert!(is_lan_ip("fd00::1".parse().unwrap()));
        assert!(!is_lan_ip("8.8.8.8".parse().unwrap()));
        assert!(!is_lan_ip("2001:4860::1".parse().unwrap()));
    }

    #[test]
    fn default_config_binds_all_interfaces() {
        let cfg = IrohConfig::default();
        assert_eq!(cfg.bind_addr.ip().to_string(), "0.0.0.0");
        assert_eq!(cfg.alpn, vec![ALPN.to_vec()]);
        let local = IrohConfig::local_direct(None);
        assert_eq!(local.bind_addr.ip().to_string(), "127.0.0.1");
        assert_eq!(local.bind_addr.port(), 0);
    }

    #[tokio::test]
    async fn bind_and_dial_loopback() {
        let server = IrohTransport::bind("server", IrohConfig::local_direct(None))
            .await
            .unwrap();
        let client = IrohTransport::bind("client", IrohConfig::local_direct(None))
            .await
            .unwrap();

        assert_eq!(server.kind(), TransportKind::Iroh);
        assert_eq!(server.device_name(), "server");
        assert!(!server.direct_addresses().is_empty());

        let addr = server.bound_addr().expect("bound addr");
        let target = server.local_id();

        let dial = {
            let client = &client;
            let addrs = vec![addr.to_string()];
            async move { client.connect(target, &addrs, None).await }
        };
        let accept = {
            let server = &server;
            async move { server.accept().await }
        };
        let (dialed, accepted) = tokio::join!(dial, accept);
        let dialed = dialed.expect("dial succeeds");
        let accepted = accepted.expect("accept ok").expect("incoming");

        assert_eq!(dialed.remote_id(), server.local_id());
        assert_eq!(accepted.remote_id(), client.local_id());
        assert!(dialed.is_online());
        // Loopback is a LAN path in the classifier.
        assert_eq!(dialed.channel(), ChannelKind::Lan);

        // Round-trip a control frame over a stream.
        {
            let mut stream = dialed.open_bi().await.unwrap();
            crate::protocol::write_frame(
                &mut stream.send,
                crate::protocol::MsgKind::Heartbeat,
                b"ping",
            )
            .await
            .unwrap();
            let mut peer_stream = accepted.accept_bi().await.unwrap();
            let (kind, payload) = crate::protocol::read_frame(&mut peer_stream.recv)
                .await
                .unwrap();
            assert_eq!(kind, crate::protocol::MsgKind::Heartbeat);
            assert_eq!(payload, b"ping");
        }

        dialed.close("bye");
        server.close().await;
        client.close().await;
    }
}
