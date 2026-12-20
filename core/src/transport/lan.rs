//! Authenticated TCP link on the same LAN.
//!
//! The payload itself rides inside [`crate::transport::WfdConnection`], so the
//! same encrypted multiplexing used by Wi-Fi Direct is reused; this module only
//! owns the small hello handshake and local address discovery.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};

use netdev::interface::types::InterfaceType;
use socket2::{Domain, Protocol, Socket, Type};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::error::Result;
use crate::transport::NodeId;

/// Wire token bound into the encrypted tunnel framing.
pub const LAN_TOKEN: &str = "airloom-lan-v1";
const MAGIC: &[u8; 4] = b"ALAN";
const VERSION: u8 = 1;
const MAX_HELLO_NODE_ID: usize = 256;

/// 手机蜂窝数据网卡的名称特征（含 Android 的 CLAT IPv6 转换口）。
const CELLULAR_IFACE_TOKENS: &[&str] = &[
    "rmnet",
    "ccmni",
    "wwan",
    "pdp",
    "seth",
    "clat",
    "cellular",
    "mobile broadband",
];

/// VPN / 隧道虚拟网卡的名称、友好名称或驱动描述特征。
const VPN_IFACE_TOKENS: &[&str] = &[
    "utun",
    "tailscale",
    "wireguard",
    "openvpn",
    "tap-windows",
    "wintun",
    "clash",
    "mihomo",
    "sing-box",
    "v2ray",
    "xray",
    "zerotier",
    "nordlynx",
    "shadowsocks",
    "cloudflare warp",
    "teredo",
    "isatap",
    "6to4",
    "ipsec",
    "l2tp",
    "pptp",
    "sstp",
    "tunneling",
    "tunnel",
    "vpn",
    "pppoe",
];

/// 短前缀形式的 VPN 名称（`tun0`、`wg0`、`tap0`、`ppp0` 等）。
const VPN_IFACE_PREFIXES: &[&str] = &["tun", "utun", "wg", "tap", "ppp", "zt", "vpn"];

/// 容器 / 虚拟机虚拟网桥：不应作为局域网直连地址广播。
const VIRTUAL_IFACE_TOKENS: &[&str] = &[
    "vethernet",
    "hyper-v",
    "vmware",
    "virtualbox",
    "docker",
    "virbr",
    "vmnet",
    "vboxnet",
    "podman",
];

/// Local `ip:port` addresses advertised to a paired peer.
///
/// Enumerating interfaces (instead of only the default route) keeps the LAN
/// link discoverable when the phone is on a Wi-Fi network without internet
/// access. Loopback is deliberately never advertised: both peers normally
/// listen on the same port, so a `127.0.0.1` entry would make each side dial
/// its own listener every second and flood the log with untrusted-peer spam.
///
/// 顺序固定为 **私网 IPv4 优先、安全 IPv6 兜底**，并严格排除 loopback、
/// 手机蜂窝数据口、VPN/隧道网卡与未解析作用域的裸 `fe80::` 地址。
pub fn local_lan_addresses(port: u16) -> Vec<String> {
    let interfaces = netdev::get_interfaces();
    let mut out = collect_lan_addresses_from_interfaces(&interfaces, port);
    // Fallback for environments where interface enumeration is unavailable:
    // the primary route still gives the usual LAN address. 仅接受 RFC1918 私网
    // IPv4，绝不通过默认路由兜底广播公网 IPv6。
    if out.is_empty() {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect("8.8.8.8:80").is_ok() {
                if let Ok(addr) = sock.local_addr() {
                    if let IpAddr::V4(ip) = addr.ip() {
                        push_lan_v4(&mut out, ip, port);
                    }
                }
            }
        }
    }
    out
}

/// 纯函数形式的地址采集，按网卡规则筛选并保证 IPv4 全部排在 IPv6 之前。
pub(crate) fn collect_lan_addresses_from_interfaces(
    interfaces: &[netdev::Interface],
    port: u16,
) -> Vec<String> {
    let mut v4_out = Vec::new();
    let mut v6_out = Vec::new();
    for iface in interfaces {
        if !interface_allowed(iface) {
            continue;
        }
        for net in &iface.ipv4 {
            push_lan_v4(&mut v4_out, net.addr(), port);
        }
        for net in &iface.ipv6 {
            push_lan_v6(&mut v6_out, net.addr(), port);
        }
    }
    v4_out.extend(v6_out);
    v4_out
}

/// 判断网卡是否允许参与局域网地址广播。
///
/// 只放行物理 Wi-Fi / 以太网以及手机热点 AP、Windows 移动热点虚拟网卡；
/// 蜂窝口、VPN、隧道、回环与常见虚拟网桥全部排除。
fn interface_allowed(iface: &netdev::Interface) -> bool {
    if !iface.is_up() || iface.is_loopback() || iface.is_point_to_point() {
        return false;
    }
    if matches!(
        iface.if_type,
        InterfaceType::Loopback
            | InterfaceType::Tunnel
            | InterfaceType::Ppp
            | InterfaceType::Slip
            | InterfaceType::Wwan
            | InterfaceType::Wwanpp
            | InterfaceType::Wwanpp2
    ) {
        return false;
    }
    let labels = [
        Some(iface.name.as_str()),
        iface.friendly_name.as_deref(),
        iface.description.as_deref(),
    ];
    for label in labels.into_iter().flatten() {
        let lower = label.trim().to_ascii_lowercase();
        if lower.is_empty() {
            continue;
        }
        if lower == "lo" || lower.starts_with("lo:") {
            return false;
        }
        if CELLULAR_IFACE_TOKENS
            .iter()
            .any(|token| lower.contains(token))
        {
            return false;
        }
        if VIRTUAL_IFACE_TOKENS
            .iter()
            .any(|token| lower.contains(token))
        {
            return false;
        }
        if VPN_IFACE_TOKENS
            .iter()
            .any(|token| lower.contains(token))
            || VPN_IFACE_PREFIXES
                .iter()
                .any(|prefix| lower.starts_with(prefix))
        {
            return false;
        }
    }
    true
}

fn push_lan_v4(out: &mut Vec<String>, ip: Ipv4Addr, port: u16) {
    if !advertisable_v4(ip) {
        return;
    }
    push_socket(out, IpAddr::V4(ip), port);
}

fn push_lan_v6(out: &mut Vec<String>, ip: Ipv6Addr, port: u16) {
    if !advertisable_v6(ip) {
        return;
    }
    push_socket(out, IpAddr::V6(ip), port);
}

fn push_socket(out: &mut Vec<String>, ip: IpAddr, port: u16) {
    let addr = SocketAddr::new(ip, port);
    let text = addr.to_string();
    if !out.contains(&text) {
        out.push(text);
    }
}

/// 只广播 RFC1918 私网 IPv4，避免把公网/运营商地址暴露成局域网。
fn advertisable_v4(ip: Ipv4Addr) -> bool {
    ip.is_private()
        && !ip.is_unspecified()
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_broadcast()
        && !ip.is_multicast()
        && !ip.is_documentation()
}

/// 只广播 ULA（`fc00::/7`）与全球单播（`2000::/3`）；拒绝 loopback、
/// 未指定、组播、IPv4 映射以及所有 `fe80::/10` 链路本地地址。
fn advertisable_v6(ip: Ipv6Addr) -> bool {
    if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() {
        return false;
    }
    if ip.to_ipv4_mapped().is_some() {
        return false;
    }
    let first = ip.segments()[0];
    if (first & 0xffc0) == 0xfe80 || (first & 0xffc0) == 0xfec0 {
        return false;
    }
    let is_ula = (first & 0xfe00) == 0xfc00;
    let is_global_unicast = (first & 0xe000) == 0x2000;
    is_ula || is_global_unicast
}

/// 判断对端广播的地址是否可作为安全拨号目标。
fn dialable_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => advertisable_v4(v4),
        IpAddr::V6(v6) => advertisable_v6(v6),
    }
}

/// Filters a peer's advertised LAN addresses into safe, unique dial targets.
///
/// Loopback (`127.0.0.0/8`, `::1`), unspecified, link-local, public/cellular
/// and tunnel-style entries, addresses that point at this node's own listener,
/// malformed entries and duplicates are all skipped. 私网 IPv4 始终排在安全
/// IPv6 之前，热点开启 IPv6 时由 IPv6 兜底。
pub fn dial_candidates(
    advertised: &[String],
    listen_port: u16,
    own_ips: &[IpAddr],
) -> Vec<SocketAddr> {
    let mut seen = HashSet::new();
    let mut v4 = Vec::new();
    let mut v6 = Vec::new();
    for raw in advertised {
        let Ok(addr) = raw.parse::<SocketAddr>() else {
            continue;
        };
        let ip = addr.ip();
        if !dialable_ip(ip) || addr.port() == 0 {
            continue;
        }
        if addr.port() == listen_port && own_ips.iter().any(|own| *own == ip) {
            continue;
        }
        if seen.insert(addr) {
            match ip {
                IpAddr::V4(_) => v4.push(addr),
                IpAddr::V6(_) => v6.push(addr),
            }
        }
    }
    v4.extend(v6);
    v4
}

/// 绑定局域网监听器：通配地址同时监听 IPv4 与 IPv6（IPv6 使用 `IPV6_V6ONLY`，
/// 避免与 IPv4 通配端口冲突）；指定具体地址时只绑定该地址。
///
/// 返回的第二个元素是实际监听端口，0 表示未成功绑定。
pub async fn bind_lan_listeners(bind_addr: SocketAddr) -> (Vec<TcpListener>, u16) {
    let requested_port = bind_addr.port();
    let mut listeners = Vec::new();
    match bind_addr.ip() {
        IpAddr::V4(v4) if v4.is_unspecified() => {
            let v4_addr = SocketAddr::new(IpAddr::V4(v4), requested_port);
            let v4_listener = match TcpListener::bind(v4_addr).await {
                Ok(listener) => Some(listener),
                Err(err) => {
                    crate::log_warn!(
                        "lan",
                        "stable LAN port {requested_port} unavailable ({err}); using an ephemeral port"
                    );
                    TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).await.ok()
                }
            };
            let port = listener_port(v4_listener.as_ref());
            if let Some(listener) = v4_listener {
                listeners.push(listener);
            }
            if port > 0 {
                match bind_v6_only(SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), port)) {
                    Ok(listener) => listeners.push(listener),
                    Err(err) => {
                        crate::log_warn!(
                            "lan",
                            "IPv6 LAN listener unavailable on [::]:{port} ({err}); IPv4 only"
                        );
                    }
                }
            }
            (listeners, port)
        }
        IpAddr::V6(v6) if v6.is_unspecified() => {
            let v6_addr = SocketAddr::new(IpAddr::V6(v6), requested_port);
            let v6_listener = match bind_v6_only(v6_addr) {
                Ok(listener) => Some(listener),
                Err(err) => {
                    crate::log_warn!(
                        "lan",
                        "stable IPv6 LAN port {requested_port} unavailable ({err}); using an ephemeral port"
                    );
                    bind_v6_only(SocketAddr::new(IpAddr::V6(v6), 0)).ok()
                }
            };
            let port = listener_port(v6_listener.as_ref());
            if let Some(listener) = v6_listener {
                listeners.push(listener);
            }
            if port > 0 {
                match TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port))
                    .await
                {
                    Ok(listener) => listeners.push(listener),
                    Err(err) => {
                        crate::log_warn!(
                            "lan",
                            "IPv4 LAN listener unavailable on 0.0.0.0:{port} ({err}); IPv6 only"
                        );
                    }
                }
            }
            (listeners, port)
        }
        _ => {
            let listener = match TcpListener::bind(bind_addr).await {
                Ok(listener) => Some(listener),
                Err(err) => {
                    crate::log_warn!(
                        "lan",
                        "configured LAN address {bind_addr} unavailable ({err}); using an ephemeral port"
                    );
                    TcpListener::bind(SocketAddr::new(bind_addr.ip(), 0))
                        .await
                        .ok()
                }
            };
            let port = listener_port(listener.as_ref());
            if let Some(listener) = listener {
                listeners.push(listener);
            }
            (listeners, port)
        }
    }
}

fn bind_v6_only(addr: SocketAddr) -> std::io::Result<TcpListener> {
    let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
    socket.set_only_v6(true)?;
    socket.bind(&addr.into())?;
    socket.listen(1024)?;
    let listener: std::net::TcpListener = socket.into();
    listener.set_nonblocking(true)?;
    TcpListener::from_std(listener)
}

fn listener_port(listener: Option<&TcpListener>) -> u16 {
    listener
        .and_then(|l| l.local_addr().ok())
        .map(|a| a.port())
        .unwrap_or(0)
}

/// Dialer side: write our node id, then read the acceptor's id.
pub async fn write_hello(stream: &mut TcpStream, node: &NodeId) -> Result<()> {
    let id = node.to_string();
    let bytes = id.as_bytes();
    if bytes.len() > MAX_HELLO_NODE_ID {
        return Err(crate::error::CoreError::protocol("LAN node id too long"));
    }
    let mut buf = Vec::with_capacity(9 + bytes.len());
    buf.extend_from_slice(MAGIC);
    buf.push(VERSION);
    buf.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    buf.extend_from_slice(bytes);
    stream.write_all(&buf).await?;
    stream.flush().await?;
    Ok(())
}

pub async fn read_hello(stream: &mut TcpStream) -> Result<NodeId> {
    let mut header = [0u8; 9];
    stream.read_exact(&mut header).await?;
    if &header[..4] != MAGIC {
        return Err(crate::error::CoreError::protocol("bad LAN hello magic"));
    }
    if header[4] != VERSION {
        return Err(crate::error::CoreError::protocol(
            "unsupported LAN hello version",
        ));
    }
    let len = u32::from_be_bytes([header[5], header[6], header[7], header[8]]) as usize;
    if len == 0 || len > MAX_HELLO_NODE_ID {
        return Err(crate::error::CoreError::protocol("bad LAN node id length"));
    }
    let mut raw = vec![0u8; len];
    stream.read_exact(&mut raw).await?;
    let text = String::from_utf8(raw)
        .map_err(|_| crate::error::CoreError::protocol("LAN node id is not UTF-8"))?;
    text.parse::<NodeId>()
        .map_err(|e| crate::error::CoreError::protocol(format!("bad LAN node id: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    fn test_iface(
        name: &str,
        friendly: Option<&str>,
        description: Option<&str>,
        if_type: InterfaceType,
        ipv4: &[&str],
        ipv6: &[&str],
    ) -> netdev::Interface {
        let mut iface = netdev::Interface::dummy();
        iface.name = name.to_string();
        iface.friendly_name = friendly.map(str::to_string);
        iface.description = description.map(str::to_string);
        iface.if_type = if_type;
        iface.flags = netdev::interface::flags::IFF_UP as u32;
        iface.ipv4 = ipv4.iter().map(|raw| raw.parse().unwrap()).collect();
        iface.ipv6 = ipv6.iter().map(|raw| raw.parse().unwrap()).collect();
        iface
    }

    #[test]
    fn advertised_lan_addresses_never_include_loopback() {
        let addrs = local_lan_addresses(47821);
        for raw in &addrs {
            let addr: SocketAddr = raw.parse().expect("advertised addr must parse");
            assert!(!addr.ip().is_loopback(), "loopback advertised: {raw}");
            assert!(!addr.ip().is_unspecified(), "unspecified advertised: {raw}");
        }
        assert!(
            !addrs
                .iter()
                .any(|raw| raw.starts_with("127.") || raw.starts_with("[::1]")),
            "unexpected loopback in {addrs:?}"
        );
    }

    #[test]
    fn hotspot_ap_ipv4_and_ipv6_are_advertised_with_ipv4_first() {
        let ap = test_iface(
            "ap0",
            None,
            None,
            InterfaceType::Unknown,
            &["192.168.43.1/24"],
            &["240e:3b0:2c10:1a20::1/64", "fd12:3456:789a::1/64", "fe80::1/64"],
        );
        let windows_hotspot = test_iface(
            "Microsoft Wi-Fi Direct Virtual Adapter",
            Some("Local Area Connection* 12"),
            Some("Microsoft Wi-Fi Direct Virtual Adapter #2"),
            InterfaceType::Wireless80211,
            &["192.168.137.1/24"],
            &["2409:8900:1234:5678::1/64"],
        );
        let addrs = collect_lan_addresses_from_interfaces(&[ap, windows_hotspot], 47821);
        assert_eq!(addrs[0], "192.168.43.1:47821");
        assert_eq!(addrs[1], "192.168.137.1:47821");
        assert!(addrs.contains(&"[fd12:3456:789a::1]:47821".to_string()));
        assert!(addrs.contains(&"[240e:3b0:2c10:1a20::1]:47821".to_string()));
        assert!(addrs.contains(&"[2409:8900:1234:5678::1]:47821".to_string()));
        assert!(!addrs.iter().any(|a| a.contains("fe80")));
        // IPv4 必须全部排在 IPv6 之前。
        let first_v6 = addrs.iter().position(|a| a.starts_with('[')).unwrap();
        assert!(addrs[..first_v6]
            .iter()
            .all(|a| !a.starts_with('[')));
        assert!(addrs[first_v6..].iter().all(|a| a.starts_with('[')));
    }

    #[test]
    fn cellular_vpn_loopback_and_link_local_are_never_advertised() {
        let rmnet = test_iface(
            "rmnet_data0",
            None,
            None,
            InterfaceType::Unknown,
            &["10.12.34.56/8"],
            &["2409:8900:abcd::1/64"],
        );
        let ccmni = test_iface(
            "ccmni0",
            None,
            None,
            InterfaceType::Wwanpp,
            &["10.0.0.8/8"],
            &["240e:ffff::8/64"],
        );
        let tun = test_iface(
            "tun0",
            None,
            None,
            InterfaceType::Tunnel,
            &["10.8.0.2/24"],
            &["fd00:8::2/64"],
        );
        let utun = test_iface(
            "utun0",
            None,
            None,
            InterfaceType::Unknown,
            &["10.9.0.2/24"],
            &["fd00:9::2/64"],
        );
        let tailscale = test_iface(
            "tailscale0",
            None,
            None,
            InterfaceType::Unknown,
            &["100.64.0.2/10"],
            &["fd7a:115c:a1e0::2/64"],
        );
        let wg = test_iface(
            "wg0",
            None,
            None,
            InterfaceType::Unknown,
            &["10.10.0.2/24"],
            &["fd00:a::2/64"],
        );
        let win_vpn = test_iface(
            "Ethernet 5",
            Some("MyClash"),
            Some("Wintun Userspace Tunnel"),
            InterfaceType::Ethernet,
            &["10.11.0.2/24"],
            &["fd00:b::2/64"],
        );
        let loopback = test_iface(
            "lo",
            None,
            None,
            InterfaceType::Loopback,
            &["127.0.0.1/8"],
            &["::1/128"],
        );
        let wifi_with_link_local = test_iface(
            "wlan0",
            None,
            None,
            InterfaceType::Wireless80211,
            &["192.168.1.5/24", "8.8.8.8/24"],
            &["fe80::abcd/64", "fd00:1::5/64"],
        );
        let addrs = collect_lan_addresses_from_interfaces(
            &[
                rmnet,
                ccmni,
                tun,
                utun,
                tailscale,
                wg,
                win_vpn,
                loopback,
                wifi_with_link_local,
            ],
            47821,
        );
        assert_eq!(
            addrs,
            vec![
                "192.168.1.5:47821".to_string(),
                "[fd00:1::5]:47821".to_string()
            ]
        );
        assert!(!addrs.iter().any(|a| a.contains("127.0.0.1")));
        assert!(!addrs.iter().any(|a| a.contains("[::1]")));
        assert!(!addrs.iter().any(|a| a.contains("fe80")));
        assert!(!addrs.iter().any(|a| a.contains("2409")));
        assert!(!addrs.iter().any(|a| a.contains("240e:ffff")));
        assert!(!addrs.iter().any(|a| a.contains("8.8.8.8")));
    }

    #[test]
    fn dial_candidates_sort_private_ipv4_before_safe_ipv6() {
        let own_v4 = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10));
        let own_v6: IpAddr = "240e:3b0:2c10:1a20::10".parse().unwrap();
        let advertised = vec![
            "[240e:3b0:2c10:1a20::1]:47821".to_string(),
            "[fd12:3456:789a::1]:47821".to_string(),
            "192.168.43.1:47821".to_string(),
            "192.168.137.1:47821".to_string(),
            "127.0.0.1:47821".to_string(),
            "[::1]:47821".to_string(),
            "[fe80::1]:47821".to_string(),
            "8.8.8.8:47821".to_string(),
            "[240e:3b0:2c10:1a20::1]:47821".to_string(),
        ];
        let got = dial_candidates(&advertised, 47821, &[own_v4, own_v6]);
        let want: Vec<SocketAddr> = vec![
            "192.168.43.1:47821".parse().unwrap(),
            "192.168.137.1:47821".parse().unwrap(),
            "[240e:3b0:2c10:1a20::1]:47821".parse().unwrap(),
            "[fd12:3456:789a::1]:47821".parse().unwrap(),
        ];
        assert_eq!(got, want);
    }

    #[test]
    fn dial_candidates_skip_loopback_self_and_duplicates() {
        let own_v4 = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10));
        let advertised = vec![
            "127.0.0.1:47821".to_string(),
            "127.0.0.2:47821".to_string(),
            "[::1]:47821".to_string(),
            "0.0.0.0:47821".to_string(),
            "192.168.1.10:47821".to_string(),
            "192.168.1.20:47821".to_string(),
            "192.168.1.20:47821".to_string(),
            "not-an-address".to_string(),
            "192.168.1.10:47822".to_string(),
        ];
        let got = dial_candidates(&advertised, 47821, &[own_v4]);
        let want: Vec<SocketAddr> = vec![
            "192.168.1.20:47821".parse().unwrap(),
            "192.168.1.10:47822".parse().unwrap(),
        ];
        assert_eq!(got, want);
        assert!(dial_candidates(
            &["[::1]:47821".to_string()],
            47821,
            &[IpAddr::V6(Ipv6Addr::LOCALHOST)]
        )
        .is_empty());
    }
}
