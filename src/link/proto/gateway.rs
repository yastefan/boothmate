//! Per-interface ("gateway") socket bundle. Each gateway owns a multicast
//! receive socket bound to ANY:20808, a unicast discovery socket used to send
//! all discovery traffic and receive RESPONSEs, and a measurement socket whose
//! address is advertised as `mep4`.
//!
//! IPv4 only; IPv6 link-local gateways are not implemented (mep6 entries from
//! peers are ignored).

use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use socket2::{Domain, Protocol, Socket, Type};

pub const MULTICAST_ADDR: Ipv4Addr = Ipv4Addr::new(224, 76, 78, 75);
pub const LINK_PORT: u16 = 20808;

/// Blocking-recv timeout; bounds how quickly recv threads notice shutdown.
pub const RECV_TIMEOUT: Duration = Duration::from_millis(200);

pub struct Gateway {
    pub ip: Ipv4Addr,
    /// Unicast discovery socket: sends ALIVEs (multicast out) and RESPONSEs,
    /// receives unicast RESPONSEs.
    pub discovery: UdpSocket,
    /// Ping/pong socket, both as initiator and responder.
    pub measurement: UdpSocket,
    /// What we advertise as `mep4` on this gateway.
    pub mep: SocketAddrV4,
    pub shutdown: AtomicBool,
}

fn new_udp() -> io::Result<Socket> {
    Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))
}

/// A fresh UDP socket bound to an ephemeral port on `ip`, still as a
/// `socket2::Socket` so callers can apply further options.
fn bound_unicast(ip: Ipv4Addr) -> io::Result<Socket> {
    let sock = new_udp()?;
    sock.bind(&SocketAddr::from((ip, 0)).into())?;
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
    /// Returns the gateway plus the multicast receive socket (which is handed
    /// to its dedicated recv thread rather than stored).
    pub fn open(ip: Ipv4Addr) -> io::Result<(Gateway, UdpSocket)> {
        let mcast = new_udp()?;
        mcast.set_reuse_address(true)?;
        // On BSD/macOS multiple processes binding the same wildcard UDP port
        // additionally need SO_REUSEPORT.
        #[cfg(all(unix, not(target_os = "linux")))]
        mcast.set_reuse_port(true)?;
        mcast.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, LINK_PORT)).into())?;
        mcast.join_multicast_v4(&MULTICAST_ADDR, &ip)?;
        #[cfg(target_os = "linux")]
        mcast.set_multicast_all_v4(false)?;
        let mcast = with_recv_timeout(mcast)?;

        let discovery = bound_unicast(ip)?;
        discovery.set_multicast_if_v4(&ip)?;
        // Multicast loopback lets multiple participants on this machine
        // discover one another. Set it explicitly rather than depending on
        // the platform default.
        discovery.set_multicast_loop_v4(true)?;
        let discovery = with_recv_timeout(discovery)?;

        let measurement = with_recv_timeout(bound_unicast(ip)?)?;
        let mep = match measurement.local_addr()? {
            SocketAddr::V4(a) => SocketAddrV4::new(ip, a.port()),
            _ => unreachable!("IPv4 socket"),
        };

        Ok((
            Gateway {
                ip,
                discovery,
                measurement,
                mep,
                shutdown: AtomicBool::new(false),
            },
            mcast,
        ))
    }

    pub fn send_discovery(&self, bytes: &[u8], to: SocketAddr) {
        let _ = self.discovery.send_to(bytes, to);
    }

    pub fn send_multicast(&self, bytes: &[u8]) {
        let _ = self
            .discovery
            .send_to(bytes, SocketAddr::from((MULTICAST_ADDR, LINK_PORT)));
    }

    pub fn send_measurement(&self, bytes: &[u8], to: SocketAddr) {
        let _ = self.measurement.send_to(bytes, to);
    }
}

/// All usable IPv4 interface addresses (loopback included), for the 5-second
/// interface rescan.
pub fn usable_ipv4_addrs() -> Vec<Ipv4Addr> {
    let mut out: Vec<Ipv4Addr> = netdev::get_interfaces()
        .iter()
        .filter(|i| i.is_up())
        .flat_map(|i| i.ipv4.iter().map(|n| n.addr()))
        .filter(|ip| !ip.is_unspecified())
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}
