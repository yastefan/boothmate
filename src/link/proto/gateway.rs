//! Per-interface ("gateway") socket bundle. Each gateway owns a multicast
//! receive socket bound to ANY:20808, a unicast discovery socket used to send
//! all discovery traffic and receive RESPONSEs, and a measurement socket whose
//! address is advertised as `mep4` or `mep6`.
//!
//! IPv4 and, like Link 3.1+, IPv6 link-local (group ff12::8080, `mep6`).

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6, UdpSocket};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use socket2::{Domain, Protocol, Socket, Type};

pub const MULTICAST_ADDR: Ipv4Addr = Ipv4Addr::new(224, 76, 78, 75);
/// Link's IPv6 group (link-local scope), `ff12::8080`.
pub const MULTICAST_ADDR_V6: Ipv6Addr = Ipv6Addr::new(0xff12, 0, 0, 0, 0, 0, 0, 0x8080);
pub const LINK_PORT: u16 = 20808;

/// Blocking-recv timeout; bounds how quickly recv threads notice shutdown.
pub const RECV_TIMEOUT: Duration = Duration::from_millis(200);

/// A gateway's identity: its address and, for IPv6 link-local, the interface
/// index (scope). IPv4: scope 0.
pub type GatewayId = (IpAddr, u32);

pub struct Gateway {
    pub ip: IpAddr,
    /// Interface index for IPv6 link-local (0 for IPv4).
    pub scope: u32,
    /// Unicast discovery socket: sends ALIVEs (multicast out) and RESPONSEs,
    /// receives unicast RESPONSEs.
    pub discovery: UdpSocket,
    /// Ping/pong socket, both as initiator and responder.
    pub measurement: UdpSocket,
    /// What we advertise as `mep4` / `mep6` on this gateway.
    pub mep: SocketAddr,
    pub shutdown: AtomicBool,
}

fn new_udp(v6: bool) -> io::Result<Socket> {
    let domain = if v6 { Domain::IPV6 } else { Domain::IPV4 };
    let s = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
    if v6 {
        s.set_only_v6(true)?;
    }
    Ok(s)
}

/// The socket address of a gateway address (with the scope for IPv6).
fn sock_addr(ip: IpAddr, scope: u32, port: u16) -> SocketAddr {
    match ip {
        IpAddr::V4(a) => SocketAddr::V4(SocketAddrV4::new(a, port)),
        IpAddr::V6(a) => SocketAddr::V6(SocketAddrV6::new(a, port, 0, scope)),
    }
}

/// A fresh UDP socket bound to an ephemeral port on `ip`, still as a
/// `socket2::Socket` so callers can apply further options.
fn bound_unicast(ip: IpAddr, scope: u32) -> io::Result<Socket> {
    let sock = new_udp(ip.is_ipv6())?;
    sock.bind(&sock_addr(ip, scope, 0).into())?;
    Ok(sock)
}

/// Finish socket setup: convert to std and apply the shared recv timeout that
/// shutdown responsiveness depends on.
fn with_recv_timeout(sock: Socket) -> io::Result<UdpSocket> {
    let sock: UdpSocket = sock.into();
    sock.set_read_timeout(Some(RECV_TIMEOUT))?;
    Ok(sock)
}

impl Gateway {
    pub fn id(&self) -> GatewayId {
        (self.ip, self.scope)
    }

    /// Returns the gateway plus the multicast receive socket (which is handed
    /// to its dedicated recv thread rather than stored).
    pub fn open((ip, scope): GatewayId) -> io::Result<(Gateway, UdpSocket)> {
        let v6 = ip.is_ipv6();
        let mcast = new_udp(v6)?;
        mcast.set_reuse_address(true)?;
        // On BSD/macOS multiple processes binding the same wildcard UDP port
        // additionally need SO_REUSEPORT.
        #[cfg(all(unix, not(target_os = "linux")))]
        mcast.set_reuse_port(true)?;
        match ip {
            IpAddr::V4(ip4) => {
                mcast.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, LINK_PORT)).into())?;
                mcast.join_multicast_v4(&MULTICAST_ADDR, &ip4)?;
                #[cfg(target_os = "linux")]
                mcast.set_multicast_all_v4(false)?;
            }
            IpAddr::V6(_) => {
                mcast.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, LINK_PORT)).into())?;
                mcast.join_multicast_v6(&MULTICAST_ADDR_V6, scope)?;
                #[cfg(target_os = "linux")]
                mcast.set_multicast_all_v6(false)?;
            }
        }
        let mcast = with_recv_timeout(mcast)?;

        let discovery = bound_unicast(ip, scope)?;
        // Multicast loopback lets multiple participants on this machine
        // discover one another. Set it explicitly rather than depending on
        // the platform default.
        match ip {
            IpAddr::V4(ip4) => {
                discovery.set_multicast_if_v4(&ip4)?;
                discovery.set_multicast_loop_v4(true)?;
            }
            IpAddr::V6(_) => {
                discovery.set_multicast_if_v6(scope)?;
                discovery.set_multicast_loop_v6(true)?;
            }
        }
        let discovery = with_recv_timeout(discovery)?;

        let measurement = with_recv_timeout(bound_unicast(ip, scope)?)?;
        let port = measurement.local_addr()?.port();
        // Advertised without scope: the scope is local to each machine.
        let mep = sock_addr(ip, 0, port);

        Ok((
            Gateway {
                ip,
                scope,
                discovery,
                measurement,
                mep,
                shutdown: AtomicBool::new(false),
            },
            mcast,
        ))
    }

    /// A peer's IPv6 endpoint as reachable through this gateway (its scope).
    pub fn scoped(&self, ep: SocketAddr) -> SocketAddr {
        match ep {
            SocketAddr::V6(a) => {
                SocketAddr::V6(SocketAddrV6::new(*a.ip(), a.port(), 0, self.scope))
            }
            v4 => v4,
        }
    }

    pub fn send_discovery(&self, bytes: &[u8], to: SocketAddr) {
        let _ = self.discovery.send_to(bytes, to);
    }

    pub fn send_multicast(&self, bytes: &[u8]) {
        let to = match self.ip {
            IpAddr::V4(_) => SocketAddr::from((MULTICAST_ADDR, LINK_PORT)),
            IpAddr::V6(_) => SocketAddr::V6(SocketAddrV6::new(
                MULTICAST_ADDR_V6,
                LINK_PORT,
                0,
                self.scope,
            )),
        };
        let _ = self.discovery.send_to(bytes, to);
    }

    pub fn send_measurement(&self, bytes: &[u8], to: SocketAddr) {
        let _ = self.measurement.send_to(bytes, to);
    }
}

/// All usable gateway addresses, for the 5-second interface rescan: every
/// IPv4 address (loopback included) and, like Link 3.1+, the IPv6 link-local
/// addresses of interfaces that also have IPv4 (Link uses them as a fallback
/// where IPv4 multicast does not get through, e.g. on some Windows machines).
pub fn usable_addrs() -> Vec<GatewayId> {
    let mut out: Vec<GatewayId> = vec![];
    for i in netdev::get_interfaces().iter().filter(|i| i.is_up()) {
        let v4: Vec<Ipv4Addr> = i
            .ipv4
            .iter()
            .map(|n| n.addr())
            .filter(|ip| !ip.is_unspecified())
            .collect();
        if v4.is_empty() {
            continue;
        }
        out.extend(v4.into_iter().map(|a| (IpAddr::V4(a), 0)));
        if ipv6_enabled() && !i.is_loopback() {
            out.extend(
                i.ipv6
                    .iter()
                    .map(|n| n.addr())
                    .filter(|a| (a.segments()[0] & 0xffc0) == 0xfe80)
                    .map(|a| (IpAddr::V6(a), i.index)),
            );
        }
    }
    out.retain(|(ip, _)| ipv4_enabled() || ip.is_ipv6());
    out.sort_unstable();
    out.dedup();
    out
}

/// Test hook: `BOOTHMATE_LINK_IP=v4` or `v6` limits Link to one IP version.
fn ip_versions() -> String {
    std::env::var("BOOTHMATE_LINK_IP").unwrap_or_default()
}
fn ipv4_enabled() -> bool {
    ip_versions() != "v6"
}
fn ipv6_enabled() -> bool {
    ip_versions() != "v4"
}
