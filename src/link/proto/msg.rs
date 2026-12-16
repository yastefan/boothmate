//! Datagram formats for the two sub-protocols: discovery `_asdp_` and
//! measurement `_link_`.

use crate::link::proto::ids::NodeId;
use crate::link::proto::payload::Payload;

pub const DISCOVERY_HEADER: [u8; 8] = *b"_asdp_v\x01";
pub const MEASUREMENT_HEADER: [u8; 8] = *b"_link_v\x01";

/// Encoders must reject anything that would reach 512 bytes.
pub const MAX_DATAGRAM: usize = 511;

pub const MSG_PING: u8 = 1;
pub const MSG_PONG: u8 = 2;

/// Discovery message types; the discriminants are the wire bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum DiscoveryKind {
    Alive = 1,
    Response = 2,
    ByeBye = 3,
}

#[derive(Debug, Clone)]
pub struct Discovery {
    pub kind: DiscoveryKind,
    pub ttl: u8,
    pub sender: NodeId,
    pub payload: Payload,
}

/// Parse a discovery datagram; `None` means "ignore" (wrong header, unknown
/// type, nonzero groupId, or malformed payload).
pub fn parse_discovery(b: &[u8]) -> Option<Discovery> {
    if b.len() < 20 || b[0..8] != DISCOVERY_HEADER {
        return None;
    }
    let kind = match b[8] {
        1 => DiscoveryKind::Alive,
        2 => DiscoveryKind::Response,
        3 => DiscoveryKind::ByeBye,
        _ => return None,
    };
    let ttl = b[9];
    let group = u16::from_be_bytes([b[10], b[11]]);
    if group != 0 {
        return None;
    }
    let sender = NodeId(b[12..20].try_into().unwrap());
    let payload = Payload::parse(&b[20..]).ok()?;
    Some(Discovery {
        kind,
        ttl,
        sender,
        payload,
    })
}

pub fn encode_discovery(kind: DiscoveryKind, ttl: u8, sender: NodeId, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(20 + payload.len());
    out.extend_from_slice(&DISCOVERY_HEADER);
    out.push(kind as u8);
    out.push(ttl);
    out.extend_from_slice(&0u16.to_be_bytes()); // groupId, always 0 in v1
    out.extend_from_slice(&sender.0);
    out.extend_from_slice(payload);
    assert!(out.len() <= MAX_DATAGRAM, "discovery datagram too large");
    out
}

/// Parse a measurement datagram into (messageType, payload bytes).
pub fn parse_measurement(b: &[u8]) -> Option<(u8, &[u8])> {
    if b.len() < 9 || b[0..8] != MEASUREMENT_HEADER {
        return None;
    }
    match b[8] {
        t @ (MSG_PING | MSG_PONG) => Some((t, &b[9..])),
        _ => None,
    }
}

pub fn encode_measurement(mtype: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(9 + payload.len());
    out.extend_from_slice(&MEASUREMENT_HEADER);
    out.push(mtype);
    out.extend_from_slice(payload);
    assert!(out.len() <= MAX_DATAGRAM, "measurement datagram too large");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::proto::payload::PayloadBuilder;
    use crate::link::proto::timing::{GhostTimeline, StartStopState};
    use std::net::{Ipv4Addr, SocketAddrV4};

    #[test]
    fn complete_alive_size() {
        // Complete IPv4 ALIVE: header(20) + tmln(32) + sess(16) +
        // stst(25) + mep4(14) = 107 bytes.
        let payload = PayloadBuilder::new()
            .timeline(&GhostTimeline::default())
            .session(NodeId([7; 8]))
            .start_stop(&StartStopState::default())
            .mep4(SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 1), 1234))
            .finish();
        let bytes = encode_discovery(DiscoveryKind::Alive, 5, NodeId([7; 8]), &payload);
        assert_eq!(bytes.len(), 107);
        let parsed = parse_discovery(&bytes).unwrap();
        assert_eq!(parsed.kind, DiscoveryKind::Alive);
        assert_eq!(parsed.ttl, 5);
        assert_eq!(parsed.sender, NodeId([7; 8]));
        assert!(parsed.payload.timeline.is_some());
    }

    #[test]
    fn rejects_bad_header_and_group() {
        let payload = PayloadBuilder::new().session(NodeId([1; 8])).finish();
        let mut bytes = encode_discovery(DiscoveryKind::Alive, 5, NodeId([1; 8]), &payload);
        bytes[0] = b'X';
        assert!(parse_discovery(&bytes).is_none());
        let mut bytes = encode_discovery(DiscoveryKind::Alive, 5, NodeId([1; 8]), &payload);
        bytes[11] = 1; // groupId != 0
        assert!(parse_discovery(&bytes).is_none());
        assert!(parse_discovery(&bytes[..15]).is_none()); // short datagram
    }

    #[test]
    fn measurement_roundtrip() {
        let ping = PayloadBuilder::new().host_time(1234).finish();
        let bytes = encode_measurement(MSG_PING, &ping);
        let (t, pl) = parse_measurement(&bytes).unwrap();
        assert_eq!(t, MSG_PING);
        assert_eq!(pl, &ping[..]);
    }
}
