//! TLV payload encoding/parsing: a concatenation of
//! `key(u32 BE) | size(u32 BE) | value` entries. Unknown keys are skipped,
//! declared sizes are validated against the datagram bounds, entry order is
//! irrelevant, and missing entries leave fields at their defaults.

use std::net::{Ipv6Addr, SocketAddrV4, SocketAddrV6};

use crate::link::proto::ids::NodeId;
use crate::link::proto::timing::{Beats, GhostTime, GhostTimeline, StartStopState, Tempo};

pub const KEY_TMLN: u32 = u32::from_be_bytes(*b"tmln");
pub const KEY_SESS: u32 = u32::from_be_bytes(*b"sess");
pub const KEY_STST: u32 = u32::from_be_bytes(*b"stst");
pub const KEY_MEP4: u32 = u32::from_be_bytes(*b"mep4");
pub const KEY_MEP6: u32 = u32::from_be_bytes(*b"mep6");
pub const KEY_HOST_TIME: u32 = u32::from_be_bytes(*b"__ht");
pub const KEY_GHOST_TIME: u32 = u32::from_be_bytes(*b"__gt");
pub const KEY_PREV_GHOST_TIME: u32 = u32::from_be_bytes(*b"_pgt");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed;

/// Parsed payload entries; unrecognized keys are skipped.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Payload {
    pub timeline: Option<GhostTimeline>,
    pub session: Option<NodeId>,
    pub start_stop: Option<StartStopState>,
    pub mep4: Option<SocketAddrV4>,
    /// IPv6 measurement endpoint (Link 3.1+), without scope: the gateway supplies it.
    pub mep6: Option<SocketAddrV6>,
    pub host_time: Option<i64>,
    pub ghost_time: Option<i64>,
    pub prev_ghost_time: Option<i64>,
}

fn read_i64(b: &[u8]) -> i64 {
    i64::from_be_bytes(b[..8].try_into().unwrap())
}

impl Payload {
    pub fn parse(mut b: &[u8]) -> Result<Payload, Malformed> {
        let mut p = Payload::default();
        while !b.is_empty() {
            if b.len() < 8 {
                return Err(Malformed); // truncated entry header
            }
            let key = u32::from_be_bytes(b[0..4].try_into().unwrap());
            let size = u32::from_be_bytes(b[4..8].try_into().unwrap()) as usize;
            if size > b.len() - 8 {
                return Err(Malformed); // declared size overruns the datagram
            }
            let v = &b[8..8 + size];
            // Known entries with an unexpected size are treated as unknown
            // (skipped) rather than failing the whole datagram.
            match (key, size) {
                (KEY_TMLN, 24) => {
                    p.timeline = Some(GhostTimeline {
                        tempo: Tempo::from_wire(read_i64(&v[0..])),
                        anchor_beat: Beats::from_micro_beats(read_i64(&v[8..])),
                        anchor_time: GhostTime::from_micros(read_i64(&v[16..])),
                    });
                }
                (KEY_SESS, 8) => p.session = Some(NodeId(v.try_into().unwrap())),
                (KEY_STST, 17) => {
                    p.start_stop = Some(StartStopState {
                        is_playing: v[0] != 0,
                        beats: Beats::from_micro_beats(read_i64(&v[1..])),
                        timestamp: GhostTime::from_micros(read_i64(&v[9..])),
                    });
                }
                (KEY_MEP4, 6) => {
                    let ip = std::net::Ipv4Addr::new(v[0], v[1], v[2], v[3]);
                    let port = u16::from_be_bytes([v[4], v[5]]);
                    p.mep4 = Some(SocketAddrV4::new(ip, port));
                }
                (KEY_MEP6, 18) => {
                    let ip = Ipv6Addr::from(<[u8; 16]>::try_from(&v[0..16]).unwrap());
                    let port = u16::from_be_bytes([v[16], v[17]]);
                    p.mep6 = Some(SocketAddrV6::new(ip, port, 0, 0));
                }
                (KEY_HOST_TIME, 8) => p.host_time = Some(read_i64(v)),
                (KEY_GHOST_TIME, 8) => p.ghost_time = Some(read_i64(v)),
                (KEY_PREV_GHOST_TIME, 8) => p.prev_ghost_time = Some(read_i64(v)),
                _ => {} // unknown key: skip using the size field
            }
            b = &b[8 + size..];
        }
        Ok(p)
    }
}

/// Incremental payload writer.
#[derive(Default)]
pub struct PayloadBuilder {
    buf: Vec<u8>,
}

impl PayloadBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    fn entry(&mut self, key: u32, value: &[u8]) {
        // Zero-size values are omitted entirely.
        if value.is_empty() {
            return;
        }
        self.buf.extend_from_slice(&key.to_be_bytes());
        self.buf
            .extend_from_slice(&(value.len() as u32).to_be_bytes());
        self.buf.extend_from_slice(value);
    }

    pub fn timeline(mut self, tl: &GhostTimeline) -> Self {
        let mut v = [0u8; 24];
        v[0..8].copy_from_slice(&tl.tempo.to_wire().to_be_bytes());
        v[8..16].copy_from_slice(&tl.anchor_beat.micro_beats().to_be_bytes());
        v[16..24].copy_from_slice(&tl.anchor_time.micros().to_be_bytes());
        self.entry(KEY_TMLN, &v);
        self
    }

    pub fn session(mut self, id: NodeId) -> Self {
        self.entry(KEY_SESS, &id.0);
        self
    }

    pub fn start_stop(mut self, s: &StartStopState) -> Self {
        let mut v = [0u8; 17];
        v[0] = s.is_playing as u8;
        v[1..9].copy_from_slice(&s.beats.micro_beats().to_be_bytes());
        v[9..17].copy_from_slice(&s.timestamp.micros().to_be_bytes());
        self.entry(KEY_STST, &v);
        self
    }

    pub fn mep4(mut self, ep: SocketAddrV4) -> Self {
        let mut v = [0u8; 6];
        v[0..4].copy_from_slice(&ep.ip().octets());
        v[4..6].copy_from_slice(&ep.port().to_be_bytes());
        self.entry(KEY_MEP4, &v);
        self
    }

    /// Link's EndpointV6: 16 address bytes, then the port.
    pub fn mep6(mut self, ep: SocketAddrV6) -> Self {
        let mut v = [0u8; 18];
        v[0..16].copy_from_slice(&ep.ip().octets());
        v[16..18].copy_from_slice(&ep.port().to_be_bytes());
        self.entry(KEY_MEP6, &v);
        self
    }

    /// The measurement endpoint of a gateway: mep4 or mep6.
    pub fn mep(self, ep: std::net::SocketAddr) -> Self {
        match ep {
            std::net::SocketAddr::V4(a) => self.mep4(a),
            std::net::SocketAddr::V6(a) => self.mep6(a),
        }
    }

    pub fn host_time(mut self, t: i64) -> Self {
        self.entry(KEY_HOST_TIME, &t.to_be_bytes());
        self
    }

    pub fn ghost_time(mut self, t: i64) -> Self {
        self.entry(KEY_GHOST_TIME, &t.to_be_bytes());
        self
    }

    pub fn prev_ghost_time(mut self, t: i64) -> Self {
        self.entry(KEY_PREV_GHOST_TIME, &t.to_be_bytes());
        self
    }

    /// Append pre-encoded entries verbatim (pong echo).
    pub fn raw(mut self, bytes: &[u8]) -> Self {
        self.buf.extend_from_slice(bytes);
        self
    }

    pub fn finish(self) -> Vec<u8> {
        self.buf
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn sample_timeline() -> GhostTimeline {
        GhostTimeline {
            tempo: Tempo::from_bpm(128.0),
            anchor_beat: Beats::from_micro_beats(42_000_000),
            anchor_time: GhostTime::from_micros(-7),
        }
    }

    #[test]
    fn roundtrip_full_state() {
        let id = NodeId(*b"ABCDEFGH");
        let tl = sample_timeline();
        let stst = StartStopState {
            is_playing: true,
            beats: Beats::from_micro_beats(16_000_000),
            timestamp: GhostTime::from_micros(99),
        };
        let mep = SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 10), 54321);
        let bytes = PayloadBuilder::new()
            .timeline(&tl)
            .session(id)
            .start_stop(&stst)
            .mep4(mep)
            .finish();
        let p = Payload::parse(&bytes).unwrap();
        assert_eq!(p.session, Some(id));
        assert_eq!(p.start_stop, Some(stst));
        assert_eq!(p.mep4, Some(mep));
        let mep6 = SocketAddrV6::new("fe80::1:2:3:4".parse().unwrap(), 20999, 0, 0);
        let bytes = PayloadBuilder::new().mep6(mep6).finish();
        assert_eq!(bytes.len(), 8 + 18);
        assert_eq!(Payload::parse(&bytes).unwrap().mep6, Some(mep6));
        let ptl = p.timeline.unwrap();
        assert_eq!(ptl.anchor_beat, tl.anchor_beat);
        assert_eq!(ptl.anchor_time, tl.anchor_time);
        assert_eq!(ptl.tempo.to_wire(), tl.tempo.to_wire());
    }

    #[test]
    fn unknown_keys_are_skipped() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&u32::from_be_bytes(*b"zzzz").to_be_bytes());
        bytes.extend_from_slice(&3u32.to_be_bytes());
        bytes.extend_from_slice(b"abc");
        let tail = PayloadBuilder::new().session(NodeId([1; 8])).finish();
        bytes.extend_from_slice(&tail);
        let p = Payload::parse(&bytes).unwrap();
        assert_eq!(p.session, Some(NodeId([1; 8])));
    }

    #[test]
    fn overrunning_size_is_malformed() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&KEY_SESS.to_be_bytes());
        bytes.extend_from_slice(&100u32.to_be_bytes());
        bytes.extend_from_slice(&[0u8; 8]); // only 8 bytes present
        assert_eq!(Payload::parse(&bytes), Err(Malformed));
    }

    #[test]
    fn wrong_sized_known_entry_is_skipped() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&KEY_SESS.to_be_bytes());
        bytes.extend_from_slice(&4u32.to_be_bytes());
        bytes.extend_from_slice(&[9u8; 4]);
        let p = Payload::parse(&bytes).unwrap();
        assert_eq!(p.session, None);
    }
}
