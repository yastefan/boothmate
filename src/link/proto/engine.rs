//! The session-management core: peer registry, discovery handling,
//! ping/pong clock-offset measurement, session arbitration, timeline priority
//! and start/stop propagation.
//!
//! Threading model: recv threads (three per gateway) and one housekeeping
//! thread all funnel into `Engine` methods that briefly lock `CoreState`.
//! Outbound packets are collected as actions while locked and sent after
//! unlocking. Lock order: gateway map before core state, never the reverse —
//! all locking lives in this module so the discipline has a single home.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread;
use std::time::{Duration, Instant};

use crate::link::proto::clock;
use crate::link::proto::gateway::{Gateway, GatewayId};
use crate::link::proto::ids::{NodeId, SessionId};
use crate::link::proto::msg::{self, DiscoveryKind};
use crate::link::proto::payload::{Payload, PayloadBuilder};
use crate::link::proto::timing::{
    update_client_timeline_from_session, Beats, GhostTime, GhostTimeline, GhostTransform, HostTime,
    HostTimeline, StartStopState, Tempo,
};

// Protocol timing, maintenance intervals, and safety limits.
pub const PEER_TTL: u8 = 5;
const ALIVE_PERIOD: Duration = Duration::from_millis(250);
const MIN_BROADCAST_INTERVAL: Duration = Duration::from_millis(50);
const PRUNE_PADDING: Duration = Duration::from_secs(1);
const RESCAN_PERIOD: Duration = Duration::from_secs(5);
const PING_TIMEOUT: Duration = Duration::from_millis(50);
const MAX_PING_RETRIES: u8 = 5;
const MEASUREMENT_POINTS: usize = 100; // need strictly more than this
const REMEASURE_PERIOD: Duration = Duration::from_secs(30);
const SESSION_EPS_MICROS: i64 = 500_000;
const GRACE_PERIOD: Duration = Duration::from_millis(1000);
const TICK: Duration = Duration::from_millis(10);
const MAX_PING_PAYLOAD: usize = 32;

/// A foreign session's tracked state; see `CoreState::other_sessions`.
#[derive(Default)]
pub(crate) struct ForeignSession {
    pub timeline: GhostTimeline,
    pub start_stop: StartStopState,
}

/// Registry record per (node_id, gateway) key: session membership
/// and measurement endpoint. Timelines are deliberately *not* cached per peer
/// — a timeline is a session property, held once in `session_tl` /
/// `other_sessions`.
pub(crate) struct Peer {
    pub session_id: SessionId,
    pub mep: Option<SocketAddr>,
    pub expires: Instant,
}

/// An in-flight ping/pong measurement, keyed by the responder's
/// measurement endpoint.
pub(crate) struct Measurement {
    pub sid: SessionId,
    /// The gateway whose measurement socket this exchange runs on; a dead
    /// `Weak` means the gateway was torn down and the measurement fails.
    pub gateway: Weak<Gateway>,
    /// Estimates of (responder ghost µs − our host µs); raw i64 because each
    /// point mixes the two frames by construction.
    pub data: Vec<i64>,
    pub deadline: Instant,
    pub retries: u8,
}

pub(crate) struct CoreState {
    pub node_id: NodeId,
    pub session_id: SessionId,
    /// Session timeline (what travels in `tmln`).
    pub session_tl: GhostTimeline,
    pub start_stop: StartStopState,
    pub transform: GhostTransform,
    /// Client-facing timeline.
    pub client_tl: HostTimeline,
    pub peers: HashMap<(NodeId, GatewayId), Peer>,
    /// Foreign sessions we have seen, kept until measurement failure or
    /// reset. The timeline is needed if this node joins the session; the
    /// transport state is retained for diagnostics but resets on join.
    pub other_sessions: HashMap<SessionId, ForeignSession>,
    pub measurements: HashMap<SocketAddr, Measurement>,
    /// Next periodic re-measurement of our own session (only when we are not
    /// the founder).
    pub next_own_measure: Option<Instant>,
    /// Local-modification grace period: until this instant, incoming
    /// session timelines are not adopted.
    pub guard_until: Option<Instant>,
    /// A state change happened; broadcast at the next opportunity.
    pub dirty: bool,
    pub last_broadcast: Option<Instant>,
}

impl CoreState {
    fn new(tempo: Tempo) -> CoreState {
        let host_now = clock::host_now();
        let node_id = NodeId::random();
        CoreState {
            node_id,
            session_id: node_id,
            session_tl: GhostTimeline {
                tempo,
                ..Default::default()
            },
            start_stop: StartStopState::default(),
            transform: GhostTransform {
                intercept: -host_now.micros(),
            },
            client_tl: HostTimeline {
                tempo,
                anchor_time: host_now,
                ..Default::default()
            },
            peers: HashMap::new(),
            other_sessions: HashMap::new(),
            measurements: HashMap::new(),
            next_own_measure: None,
            guard_until: None,
            dirty: false,
            last_broadcast: None,
        }
    }

    /// Reset to a fresh node and session identity with ghost time anchored at
    /// zero. A continuity reset carries the current beat forward; an enable
    /// reset starts a new timeline at beat zero.
    fn reset(&mut self, continuity: bool) {
        let host_now = clock::host_now();
        let old_tl = self.session_tl;
        let old_transform = self.transform;
        let old_playing = self.start_stop.is_playing;

        self.node_id = NodeId::random();
        self.session_id = self.node_id;
        let new_transform = GhostTransform {
            intercept: -host_now.micros(),
        };
        let anchor_beat = if continuity {
            old_tl.beats_at(old_transform.to_ghost(host_now))
        } else {
            Beats::ZERO
        };
        self.session_tl = GhostTimeline {
            tempo: old_tl.tempo,
            anchor_beat,
            anchor_time: GhostTime::from_micros(0),
        };
        // A reset nominally yields the default start/stop state; we keep the playing
        // flag on continuity resets so losing the last peer doesn't read as a
        // transport stop, while the zero timestamp still compares as oldest.
        self.start_stop = if continuity && old_playing {
            StartStopState {
                is_playing: true,
                beats: anchor_beat,
                timestamp: GhostTime::from_micros(0),
            }
        } else {
            StartStopState::default()
        };
        self.transform = new_transform;
        self.client_tl = update_client_timeline_from_session(
            &self.client_tl,
            &self.session_tl,
            host_now,
            new_transform,
        );
        self.other_sessions.clear();
        self.measurements.clear();
        self.guard_until = None;
        self.next_own_measure = None;
        self.dirty = true;
    }

    /// Drop everything learned from the network. Used around enable/disable;
    /// distinct from `reset`, which deliberately keeps foreign peers.
    fn clear_network_state(&mut self) {
        self.peers.clear();
        self.measurements.clear();
        self.other_sessions.clear();
        self.guard_until = None;
        self.next_own_measure = None;
        self.last_broadcast = None;
    }

    /// Unique peers in our own session.
    pub(crate) fn session_peer_count(&self) -> usize {
        self.peers
            .iter()
            .filter(|(_, p)| p.session_id == self.session_id)
            .map(|((node_id, _), _)| *node_id)
            .collect::<HashSet<_>>()
            .len()
    }

    /// Run a mutation that may change session membership; if it drops the
    /// last peer of our session, perform the beat-continuous reset. This is
    /// the single home of that rule.
    fn watch_membership(&mut self, f: impl FnOnce(&mut CoreState)) {
        let before = self.session_peer_count();
        f(self);
        if before > 0 && self.session_peer_count() == 0 {
            self.reset(true);
        }
    }

    /// Drop peers (BYEBYE, expiry, gateway close).
    fn remove_peers(&mut self, keys: &[(NodeId, GatewayId)]) {
        self.watch_membership(|core| {
            for key in keys {
                core.peers.remove(key);
            }
        });
    }

    /// Adopt new session timing and re-derive the client timeline preserving
    /// the client beat magnitude at `host_now`.
    fn update_session_timing(
        &mut self,
        tl: GhostTimeline,
        transform: GhostTransform,
        host_now: HostTime,
    ) {
        self.session_tl = tl;
        self.transform = transform;
        self.client_tl =
            update_client_timeline_from_session(&self.client_tl, &tl, host_now, transform);
    }

    /// An incoming timeline + start/stop state for our own session:
    /// timeline priority and last-writer-wins transport. Adopted
    /// changes set `dirty` so they are re-broadcast — nodes act as relays.
    pub(crate) fn apply_session_state(
        &mut self,
        timeline: GhostTimeline,
        start_stop: StartStopState,
        now: Instant,
        host_now: HostTime,
    ) {
        let guard = self.guard_until.is_some_and(|g| now < g);
        if !guard && timeline.anchor_beat > self.session_tl.anchor_beat {
            let transform = self.transform;
            self.update_session_timing(timeline, transform, host_now);
            self.dirty = true;
        }
        if start_stop.timestamp > self.start_stop.timestamp {
            self.start_stop = start_stop;
            self.dirty = true;
        }
    }

    /// Route an incoming peer state. State from this node's session competes
    /// with the current timeline and transport state. Foreign state updates
    /// the session registry and, when possible, starts clock measurement
    /// against the sender.
    #[allow(clippy::too_many_arguments)]
    fn process_peer_state(
        &mut self,
        session_id: SessionId,
        timeline: GhostTimeline,
        start_stop: StartStopState,
        mep: Option<SocketAddr>,
        gw: &Arc<Gateway>,
        now: Instant,
        host_now: HostTime,
        actions: &mut Vec<Action>,
    ) {
        if session_id == self.session_id {
            self.apply_session_state(timeline, start_stop, now, host_now);
        } else if let Some(known) = self.other_sessions.get_mut(&session_id) {
            // Same priority rules as for one's own session.
            if timeline.anchor_beat > known.timeline.anchor_beat {
                known.timeline = timeline;
            }
            if start_stop.timestamp > known.start_stop.timestamp {
                known.start_stop = start_stop;
            }
        } else {
            self.other_sessions.insert(
                session_id,
                ForeignSession {
                    timeline,
                    start_stop,
                },
            );
            if let Some(mep) = mep {
                self.start_measurement(gw, mep, session_id, now, actions);
            }
        }
    }

    /// Begin a ping/pong measurement unless one is already running
    /// against this endpoint or session.
    fn start_measurement(
        &mut self,
        gw: &Arc<Gateway>,
        mep: SocketAddr,
        sid: SessionId,
        now: Instant,
        actions: &mut Vec<Action>,
    ) {
        if self.measurements.contains_key(&mep) || self.measurements.values().any(|m| m.sid == sid)
        {
            return;
        }
        self.measurements.insert(
            mep,
            Measurement {
                sid,
                gateway: Arc::downgrade(gw),
                data: Vec::with_capacity(2 * MEASUREMENT_POINTS + 2),
                deadline: now + PING_TIMEOUT,
                retries: 0,
            },
        );
        actions.push(Action::Measurement {
            gw: gw.clone(),
            to: mep,
            bytes: ping_bytes(None),
        });
    }

    fn measurement_succeeded(&mut self, m: Measurement, now: Instant, host_now: HostTime) {
        let mut data = m.data;
        data.sort_unstable();
        let offset = if data.len() % 2 == 1 {
            data[data.len() / 2]
        } else {
            (data[data.len() / 2 - 1] + data[data.len() / 2]) / 2
        };
        let transform = GhostTransform { intercept: offset };

        if m.sid == self.session_id {
            // Periodic re-measurement of our own session: track drift.
            let tl = self.session_tl;
            self.update_session_timing(tl, transform, host_now);
            self.next_own_measure = Some(now + REMEASURE_PERIOD);
            return;
        }
        let Some(timeline) = self.other_sessions.get(&m.sid).map(|f| f.timeline) else {
            return;
        };
        // Session arbitration: the older session wins (larger ghost
        // time); within ±0.5 s the smaller SessionId wins.
        let ghost_diff = transform.to_ghost(host_now) - self.transform.to_ghost(host_now);
        let join = ghost_diff > SESSION_EPS_MICROS
            || (ghost_diff.abs() < SESSION_EPS_MICROS && m.sid < self.session_id);
        if join {
            // Keep the abandoned session cached so it is not re-measured.
            let old = ForeignSession {
                timeline: self.session_tl,
                start_stop: self.start_stop,
            };
            let old_sid = self.session_id;
            self.other_sessions.insert(old_sid, old);
            self.other_sessions.remove(&m.sid);
            self.session_id = m.sid;
            self.start_stop = StartStopState::default(); // transport resets on join
            self.update_session_timing(timeline, transform, host_now);
            self.next_own_measure = Some(now + REMEASURE_PERIOD);
            self.dirty = true; // announce the new state immediately
        }
    }

    fn measurement_failed(&mut self, m: Measurement, now: Instant) {
        if m.sid == self.session_id {
            // Failed re-measurement of our current session: retry in 30 s.
            self.next_own_measure = Some(now + REMEASURE_PERIOD);
        } else {
            // Forget the foreign session; it will be re-measured if seen
            // again.
            self.other_sessions.remove(&m.sid);
        }
    }

    /// Prune peers whose advertised lifetime and the additional one-second
    /// expiry grace period have both elapsed.
    fn prune_peers(&mut self, now: Instant) {
        let expired: Vec<(NodeId, GatewayId)> = self
            .peers
            .iter()
            .filter(|(_, p)| now >= p.expires + PRUNE_PADDING)
            .map(|(k, _)| *k)
            .collect();
        if !expired.is_empty() {
            self.remove_peers(&expired);
        }
    }

    /// Measurement ping timeouts: retry with a fresh ping, fail after
    /// 5 timer-driven retries (or when the gateway is gone).
    fn tick_measurements(&mut self, now: Instant, actions: &mut Vec<Action>) {
        let mut failed = Vec::new();
        for (ep, m) in self.measurements.iter_mut() {
            if now < m.deadline {
                continue;
            }
            m.retries += 1;
            match m.gateway.upgrade() {
                Some(gw) if m.retries <= MAX_PING_RETRIES => {
                    m.deadline = now + PING_TIMEOUT;
                    actions.push(Action::Measurement {
                        gw,
                        to: *ep,
                        bytes: ping_bytes(None),
                    });
                }
                _ => failed.push(*ep),
            }
        }
        for ep in failed {
            let m = self.measurements.remove(&ep).unwrap();
            self.measurement_failed(m, now);
        }
    }

    /// Periodic re-measurement of our own session, skipped when we
    /// are the founder (our host clock defines ghost time then).
    fn tick_own_measure(&mut self, gws: &[Arc<Gateway>], now: Instant, actions: &mut Vec<Action>) {
        if !self.next_own_measure.is_some_and(|t| now >= t) {
            return;
        }
        self.next_own_measure = Some(now + REMEASURE_PERIOD);
        let sid = self.session_id;
        if sid == self.node_id || self.measurements.values().any(|m| m.sid == sid) {
            return;
        }
        // Prefer the session founder, otherwise any member.
        let target = self
            .peers
            .iter()
            .filter(|(_, p)| p.session_id == sid && p.mep.is_some())
            .max_by_key(|((node_id, _), _)| *node_id == sid)
            .map(|((_, gw_ip), p)| (p.mep.unwrap(), *gw_ip));
        let Some((mep, gw_ip)) = target else { return };
        let Some(gw) = gws.iter().find(|g| g.id() == gw_ip) else {
            return;
        };
        self.start_measurement(gw, mep, sid, now, actions);
    }

    /// ALIVE cadence: every 250 ms, or sooner on a state change but
    /// never more often than every 50 ms.
    fn tick_broadcast(&mut self, gws: &[Arc<Gateway>], now: Instant, actions: &mut Vec<Action>) {
        let due = match self.last_broadcast.map(|t| now.duration_since(t)) {
            None => true,
            Some(s) => s >= ALIVE_PERIOD || (self.dirty && s >= MIN_BROADCAST_INTERVAL),
        };
        if !due || gws.is_empty() {
            return;
        }
        for gw in gws {
            actions.push(Action::Multicast {
                gw: gw.clone(),
                bytes: self.state_message(DiscoveryKind::Alive, gw.mep),
            });
        }
        self.dirty = false;
        self.last_broadcast = Some(now);
    }

    /// Full peer-state payload: tmln + sess + stst + mep4 or mep6.
    fn state_message(&self, kind: DiscoveryKind, mep: SocketAddr) -> Vec<u8> {
        let payload = PayloadBuilder::new()
            .timeline(&self.session_tl)
            .session(self.session_id)
            .start_stop(&self.start_stop)
            .mep(mep)
            .finish();
        msg::encode_discovery(kind, PEER_TTL, self.node_id, &payload)
    }
}

/// A UDP send deferred until the core lock is released.
enum Action {
    Discovery {
        gw: Arc<Gateway>,
        to: SocketAddr,
        bytes: Vec<u8>,
    },
    Multicast {
        gw: Arc<Gateway>,
        bytes: Vec<u8>,
    },
    Measurement {
        gw: Arc<Gateway>,
        to: SocketAddr,
        bytes: Vec<u8>,
    },
}

fn flush(actions: Vec<Action>) {
    for a in actions {
        match a {
            Action::Discovery { gw, to, bytes } => gw.send_discovery(&bytes, to),
            Action::Multicast { gw, bytes } => gw.send_multicast(&bytes),
            Action::Measurement { gw, to, bytes } => gw.send_measurement(&bytes, to),
        }
    }
}

fn ping_bytes(prev_ghost_time: Option<i64>) -> Vec<u8> {
    let mut b = PayloadBuilder::new().host_time(clock::host_now().micros());
    if let Some(pgt) = prev_ghost_time {
        b = b.prev_ghost_time(pgt);
    }
    msg::encode_measurement(msg::MSG_PING, &b.finish())
}

/// The client-facing view of the session, copied out under one lock.
pub(crate) struct ClientSnapshot {
    pub timeline: HostTimeline,
    pub is_playing: bool,
    /// Host time at which the transport state took effect.
    pub playing_time: HostTime,
    pub num_peers: usize,
}

/// Diagnostic view of a node's internals (see `Link::debug_snapshot`).
#[derive(Clone, Debug)]
pub struct DebugSnapshot {
    pub enabled: bool,
    pub node_id: NodeId,
    pub session_id: SessionId,
    pub is_session_founder: bool,
    pub tempo_bpm: f64,
    pub is_playing: bool,
    /// Offset added to host time to obtain ghost time, in microseconds.
    pub ghost_offset_micros: i64,
    pub measurements_in_flight: usize,
    pub gateways: Vec<GatewayInfo>,
    pub peers: Vec<PeerInfo>,
    pub sessions: Vec<SessionInfo>,
}

#[derive(Clone, Copy, Debug)]
pub struct GatewayInfo {
    pub ip: std::net::IpAddr,
    pub measurement_port: u16,
}

#[derive(Clone, Copy, Debug)]
pub struct PeerInfo {
    pub node_id: NodeId,
    pub session_id: SessionId,
    /// The local interface this peer was seen on.
    pub gateway: GatewayId,
    pub measurement_endpoint: Option<SocketAddr>,
    pub in_our_session: bool,
    pub expires_in_secs: f32,
}

/// A session this node knows about: its own, plus foreign sessions whose
/// timelines are being tracked. Tempo is a session property, so it is
/// reported here rather than per peer.
#[derive(Clone, Copy, Debug)]
pub struct SessionInfo {
    pub session_id: SessionId,
    pub tempo_bpm: f64,
    /// The session's shared transport state — not a claim about what
    /// any individual peer's application is doing with it.
    pub is_playing: bool,
    pub is_current: bool,
}

pub(crate) struct Engine {
    core: Mutex<CoreState>,
    gateways: Mutex<HashMap<GatewayId, Arc<Gateway>>>,
    enabled: AtomicBool,
    /// Bumped on every enable/disable; the housekeeping thread exits when it
    /// no longer matches the generation it was spawned with. Gateway threads
    /// stop on their gateway's `shutdown` flag instead.
    generation: AtomicU64,
}

impl Engine {
    pub fn new(tempo: Tempo) -> Engine {
        Engine {
            core: Mutex::new(CoreState::new(tempo)),
            gateways: Mutex::new(HashMap::new()),
            enabled: AtomicBool::new(false),
            generation: AtomicU64::new(0),
        }
    }

    fn lock_core(&self) -> MutexGuard<'_, CoreState> {
        self.core.lock().unwrap()
    }

    fn gateway_list(&self) -> Vec<Arc<Gateway>> {
        self.gateways.lock().unwrap().values().cloned().collect()
    }

    // ---- views for the public API (lib.rs) -------------------------------

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    pub fn num_peers(&self) -> usize {
        self.lock_core().session_peer_count()
    }

    pub fn client_snapshot(&self) -> ClientSnapshot {
        let core = self.lock_core();
        ClientSnapshot {
            timeline: core.client_tl,
            is_playing: core.start_stop.is_playing,
            playing_time: core.transform.to_host(core.start_stop.timestamp),
            num_peers: core.session_peer_count(),
        }
    }

    pub fn debug_snapshot(&self) -> DebugSnapshot {
        let gateways: Vec<GatewayInfo> = self
            .gateways
            .lock()
            .unwrap()
            .values()
            .map(|g| GatewayInfo {
                ip: g.ip,
                measurement_port: g.mep.port(),
            })
            .collect();
        let core = self.lock_core();
        let now = Instant::now();
        let peers = core
            .peers
            .iter()
            .map(|((node_id, gw_ip), p)| PeerInfo {
                node_id: *node_id,
                session_id: p.session_id,
                gateway: *gw_ip,
                measurement_endpoint: p.mep,
                in_our_session: p.session_id == core.session_id,
                expires_in_secs: p.expires.saturating_duration_since(now).as_secs_f32(),
            })
            .collect();
        let mut sessions = vec![SessionInfo {
            session_id: core.session_id,
            tempo_bpm: core.session_tl.tempo.bpm(),
            is_playing: core.start_stop.is_playing,
            is_current: true,
        }];
        sessions.extend(
            core.other_sessions
                .iter()
                .map(|(session_id, f)| SessionInfo {
                    session_id: *session_id,
                    tempo_bpm: f.timeline.tempo.bpm(),
                    is_playing: f.start_stop.is_playing,
                    is_current: false,
                }),
        );
        DebugSnapshot {
            enabled: self.is_enabled(),
            node_id: core.node_id,
            session_id: core.session_id,
            is_session_founder: core.session_id == core.node_id,
            tempo_bpm: core.session_tl.tempo.bpm(),
            is_playing: core.start_stop.is_playing,
            ghost_offset_micros: core.transform.intercept,
            measurements_in_flight: core.measurements.len(),
            gateways,
            peers,
            sessions,
        }
    }

    // ---- lifecycle -------------------------------------------------------

    pub fn enable(self: &Arc<Self>) {
        if self.enabled.swap(true, Ordering::SeqCst) {
            return;
        }
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        // Enabling always resets first so a re-enabled node cannot
        // impose its old tempo on an existing session.
        {
            let mut core = self.lock_core();
            core.clear_network_state();
            core.reset(false);
        }
        let weak = Arc::downgrade(self);
        thread::Builder::new()
            .name("ablink-housekeeping".into())
            .spawn(move || housekeeping(weak, generation))
            .expect("spawn housekeeping thread");
    }

    pub fn disable(&self) {
        if !self.enabled.swap(false, Ordering::SeqCst) {
            return;
        }
        self.generation.fetch_add(1, Ordering::SeqCst);
        let byebye = {
            let core = self.lock_core();
            msg::encode_discovery(DiscoveryKind::ByeBye, 0, core.node_id, &[])
        };
        let gws: Vec<Arc<Gateway>> = self
            .gateways
            .lock()
            .unwrap()
            .drain()
            .map(|(_, g)| g)
            .collect();
        for gw in gws {
            gw.send_multicast(&byebye); // graceful shutdown
            gw.shutdown.store(true, Ordering::SeqCst);
        }
        self.lock_core().clear_network_state();
    }

    // ---- packet handling ----------------------------------------

    pub fn on_discovery(&self, gw: &Arc<Gateway>, src: SocketAddr, data: &[u8]) {
        let Some(message) = msg::parse_discovery(data) else {
            return;
        };
        let now = Instant::now();
        let host_now = clock::host_now();
        let mut actions = Vec::new();
        {
            let mut core = self.lock_core();
            if message.sender == core.node_id {
                return; // we hear our own multicasts
            }
            match message.kind {
                DiscoveryKind::ByeBye => {
                    core.remove_peers(&[(message.sender, gw.id())]);
                }
                DiscoveryKind::Alive | DiscoveryKind::Response => {
                    // A state message without a session id is useless; the
                    // other entries fall back to defaults.
                    if let Some(session_id) = message.payload.session {
                        let timeline = message.payload.timeline.unwrap_or_default();
                        let start_stop = message.payload.start_stop.unwrap_or_default();
                        // The endpoint of this gateway's IP version (Link
                        // rejects IPv6 endpoints on IPv4 gateways too).
                        let mep = match gw.ip {
                            std::net::IpAddr::V4(_) => message.payload.mep4.map(SocketAddr::V4),
                            std::net::IpAddr::V6(_) => {
                                message.payload.mep6.map(|a| gw.scoped(SocketAddr::V6(a)))
                            }
                        };
                        // A peer switching to another session can leave us
                        // alone just like a timeout, hence the
                        // membership watch around the upsert.
                        core.watch_membership(|core| {
                            core.peers.insert(
                                (message.sender, gw.id()),
                                Peer {
                                    session_id,
                                    mep,
                                    expires: now + Duration::from_secs(u64::from(message.ttl)),
                                },
                            );
                            core.process_peer_state(
                                session_id,
                                timeline,
                                start_stop,
                                mep,
                                gw,
                                now,
                                host_now,
                                &mut actions,
                            );
                        });
                        if message.kind == DiscoveryKind::Alive {
                            // Unicast RESPONSE back to the source.
                            actions.push(Action::Discovery {
                                gw: gw.clone(),
                                to: src,
                                bytes: core.state_message(DiscoveryKind::Response, gw.mep),
                            });
                        }
                    }
                }
            }
        }
        flush(actions);
    }

    pub fn on_measurement(&self, gw: &Arc<Gateway>, src: SocketAddr, data: &[u8]) {
        let Some((mtype, payload)) = msg::parse_measurement(data) else {
            return;
        };
        match mtype {
            msg::MSG_PING => {
                // Responder: stateless; reject payloads over 32 bytes,
                // reply with sess + __gt + verbatim echo of the ping payload.
                if payload.len() > MAX_PING_PAYLOAD {
                    return;
                }
                let (session_id, transform) = {
                    let core = self.lock_core();
                    (core.session_id, core.transform)
                };
                let body = PayloadBuilder::new()
                    .session(session_id)
                    .ghost_time(transform.to_ghost(clock::host_now()).micros())
                    .raw(payload)
                    .finish();
                gw.send_measurement(&msg::encode_measurement(msg::MSG_PONG, &body), src);
            }
            msg::MSG_PONG => self.on_pong(gw, src, payload),
            _ => {}
        }
    }

    /// Initiator side: accumulate offset data points, chain the next
    /// ping, finish after >100 points with the median offset.
    fn on_pong(&self, gw: &Arc<Gateway>, src: SocketAddr, payload: &[u8]) {
        let host_recv = clock::host_now();
        let Ok(entries) = Payload::parse(payload) else {
            return;
        };
        let src4 = normalize(src);
        let now = Instant::now();
        let mut actions = Vec::new();
        {
            let mut core = self.lock_core();
            let Some(m) = core.measurements.get_mut(&src4) else {
                return;
            };
            if entries.session != Some(m.sid) {
                // The responder is no longer in the session we set out to
                // measure → fail.
                let m = core.measurements.remove(&src4).unwrap();
                core.measurement_failed(m, now);
            } else {
                let gt_send = entries.ghost_time.unwrap_or(0);
                let ht_ping = entries.host_time.unwrap_or(0); // our echoed send time
                let gt_prev = entries.prev_ghost_time.unwrap_or(0);
                if gt_send != 0 && ht_ping != 0 {
                    m.data.push(gt_send - (host_recv.micros() + ht_ping) / 2);
                    if gt_prev != 0 {
                        m.data.push((gt_send + gt_prev) / 2 - ht_ping);
                    }
                }
                if m.data.len() > MEASUREMENT_POINTS {
                    let m = core.measurements.remove(&src4).unwrap();
                    core.measurement_succeeded(m, now, host_recv);
                } else {
                    m.deadline = now + PING_TIMEOUT;
                    m.retries = 0;
                    actions.push(Action::Measurement {
                        gw: gw.clone(),
                        to: src,
                        bytes: ping_bytes(Some(gt_send)),
                    });
                }
            }
        }
        flush(actions);
    }

    // ---- periodic work ----------------------------------------------------

    pub fn tick(&self) {
        let now = Instant::now();
        let gws = self.gateway_list();
        let mut actions = Vec::new();
        {
            let mut core = self.lock_core();
            core.prune_peers(now);
            core.tick_measurements(now, &mut actions);
            core.tick_own_measure(&gws, now, &mut actions);
            core.tick_broadcast(&gws, now, &mut actions);
        }
        flush(actions);
    }

    /// Interface rescan: create gateways for new interfaces, tear down
    /// gateways whose interface disappeared.
    pub fn rescan(self: &Arc<Self>) {
        let current: HashSet<GatewayId> = crate::link::proto::gateway::usable_addrs()
            .into_iter()
            .collect();
        let mut gone: Vec<GatewayId> = Vec::new();
        let missing: Vec<GatewayId> = {
            let mut map = self.gateways.lock().unwrap();
            map.retain(|ip, gw| {
                let keep = current.contains(ip);
                if !keep {
                    gw.shutdown.store(true, Ordering::SeqCst);
                    gone.push(*ip);
                }
                keep
            });
            current
                .into_iter()
                .filter(|ip| !map.contains_key(ip))
                .collect()
        };
        // Peers seen on a closed gateway are dropped as if they said BYEBYE.
        if !gone.is_empty() {
            let mut core = self.lock_core();
            for ip in &gone {
                let keys: Vec<(NodeId, GatewayId)> = core
                    .peers
                    .keys()
                    .filter(|(_, gw_ip)| gw_ip == ip)
                    .copied()
                    .collect();
                core.remove_peers(&keys);
            }
        }
        // Socket setup (a dozen syscalls per interface) happens outside the
        // gateway lock so it never stalls tick() or snapshots.
        for ip in missing {
            let Ok((gw, mcast)) = Gateway::open(ip) else {
                continue;
            };
            let gw = Arc::new(gw);
            {
                let mut map = self.gateways.lock().unwrap();
                if map.contains_key(&ip) {
                    continue; // raced with a concurrent rescan
                }
                map.insert(ip, gw.clone());
            }
            self.spawn_gateway_threads(gw, mcast);
        }
    }

    fn spawn_gateway_threads(self: &Arc<Self>, gw: Arc<Gateway>, mcast: std::net::UdpSocket) {
        enum Kind {
            Multicast(std::net::UdpSocket),
            Discovery,
            Measurement,
        }
        for kind in [Kind::Multicast(mcast), Kind::Discovery, Kind::Measurement] {
            let weak = Arc::downgrade(self);
            let gw = gw.clone();
            let name = match kind {
                Kind::Multicast(_) => "ablink-mcast",
                Kind::Discovery => "ablink-discovery",
                Kind::Measurement => "ablink-measure",
            };
            thread::Builder::new()
                .name(name.into())
                .spawn(move || {
                    let mut buf = [0u8; 2048];
                    // The gateway's shutdown flag is the sole stop signal;
                    // both disable() and rescan() set it on teardown.
                    while !gw.shutdown.load(Ordering::SeqCst) {
                        let Some(engine) = weak.upgrade() else { return };
                        let sock = match &kind {
                            Kind::Multicast(s) => s,
                            Kind::Discovery => &gw.discovery,
                            Kind::Measurement => &gw.measurement,
                        };
                        match sock.recv_from(&mut buf) {
                            Ok((n, src)) => match kind {
                                Kind::Measurement => engine.on_measurement(&gw, src, &buf[..n]),
                                _ => engine.on_discovery(&gw, src, &buf[..n]),
                            },
                            Err(e)
                                if matches!(
                                    e.kind(),
                                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                                ) => {}
                            Err(_) => thread::sleep(Duration::from_millis(50)),
                        }
                    }
                })
                .expect("spawn gateway thread");
        }
    }

    // ---- client-driven changes ------------------------------

    /// Convert a client edit into a session timeline with the minimum priority
    /// increase needed for peers to adopt it.
    pub fn handle_client_timeline(&self, client_tl: HostTimeline) {
        let host_now = clock::host_now();
        let mut core = self.lock_core();
        // the client timeline's anchor is session beat 0
        let ghost_beat0 = core.transform.to_ghost(client_tl.anchor_time);
        if core.session_tl.beats_at(ghost_beat0) == Beats::ZERO
            && client_tl.tempo.wire_eq(core.session_tl.tempo)
        {
            core.client_tl = client_tl; // no session-visible change
            return;
        }
        let new_anchor_beat = core
            .session_tl
            .beats_at(core.transform.to_ghost(host_now))
            .max(core.session_tl.anchor_beat.nudge()); // outrank by the tiniest amount
        let anchor = GhostTimeline {
            tempo: client_tl.tempo,
            anchor_beat: Beats::ZERO,
            anchor_time: ghost_beat0,
        };
        core.session_tl = GhostTimeline {
            tempo: client_tl.tempo,
            anchor_beat: new_anchor_beat,
            anchor_time: anchor.time_at(new_anchor_beat),
        };
        let (session_tl, transform) = (core.session_tl, core.transform);
        core.client_tl =
            update_client_timeline_from_session(&client_tl, &session_tl, host_now, transform);
        core.guard_until = Some(Instant::now() + GRACE_PERIOD);
        core.dirty = true;
    }

    /// A local transport change, stamped with ghost time and applied only if
    /// newer than the session's current start/stop state.
    pub fn handle_client_start_stop(&self, is_playing: bool, at: HostTime) {
        let mut core = self.lock_core();
        let mut timestamp = core.transform.to_ghost(at);
        // Rapid local toggles can land in the same microsecond; nudge the
        // stamp so the change still registers as newer (cf. the +1 µbeat rule
        // for timeline promotion). Genuinely older stamps still lose.
        if timestamp == core.start_stop.timestamp {
            timestamp = timestamp.nudge();
        }
        if timestamp > core.start_stop.timestamp {
            core.start_stop = StartStopState {
                is_playing,
                beats: core.session_tl.beats_at(timestamp),
                timestamp,
            };
            core.dirty = true;
        }
    }
}

fn housekeeping(weak: Weak<Engine>, generation: u64) {
    let mut next_rescan = Instant::now();
    loop {
        let Some(engine) = weak.upgrade() else { return };
        if engine.generation.load(Ordering::SeqCst) != generation {
            return;
        }
        if Instant::now() >= next_rescan {
            engine.rescan();
            next_rescan = Instant::now() + RESCAN_PERIOD;
        }
        engine.tick();
        drop(engine);
        thread::sleep(TICK);
    }
}

/// Measurement key of a socket address: IPv6 flow info dropped (the scope
/// stays: link-local addresses are only unique per interface).
fn normalize(a: SocketAddr) -> SocketAddr {
    match a {
        SocketAddr::V6(v6) => SocketAddr::V6(std::net::SocketAddrV6::new(
            *v6.ip(),
            v6.port(),
            0,
            v6.scope_id(),
        )),
        v4 => v4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_engine(bpm: f64) -> Engine {
        Engine::new(Tempo::from_bpm(bpm))
    }

    fn finished_measurement(sid: SessionId, offset: i64) -> Measurement {
        Measurement {
            sid,
            gateway: Weak::new(),
            data: vec![offset; MEASUREMENT_POINTS + 1],
            deadline: Instant::now(),
            retries: 0,
        }
    }

    #[test]
    fn client_tempo_change_promotes_session_timeline() {
        let engine = test_engine(120.0);
        let (old_anchor, client_tl) = {
            let core = engine.lock_core();
            (core.session_tl.anchor_beat, core.client_tl)
        };
        let new_tl = HostTimeline {
            tempo: Tempo::from_bpm(140.0),
            ..client_tl
        };
        engine.handle_client_timeline(new_tl);
        let core = engine.lock_core();
        assert!(
            core.session_tl.anchor_beat > old_anchor,
            "priority must increase"
        );
        assert!(core.session_tl.tempo.wire_eq(Tempo::from_bpm(140.0)));
        assert!(core.client_tl.tempo.wire_eq(Tempo::from_bpm(140.0)));
        assert!(core.dirty);
    }

    #[test]
    fn incoming_timeline_needs_strictly_larger_anchor_beat() {
        let engine = test_engine(120.0);
        let mut core = engine.lock_core();
        let now = Instant::now();
        let host_now = clock::host_now();
        let before = core.session_tl;

        // Equal anchor beat: not adopted, even at a different tempo.
        let same_rank = GhostTimeline {
            tempo: Tempo::from_bpm(150.0),
            ..before
        };
        core.apply_session_state(same_rank, StartStopState::default(), now, host_now);
        assert_eq!(core.session_tl, before);

        // Strictly larger anchor beat: adopted and marked for re-broadcast.
        let outranking = GhostTimeline {
            anchor_beat: before.anchor_beat.nudge(),
            ..same_rank
        };
        core.apply_session_state(outranking, StartStopState::default(), now, host_now);
        assert_eq!(core.session_tl, outranking);
        assert!(core.dirty);

        // Incoming start/stop with a strictly newer timestamp is adopted too.
        let stst = StartStopState {
            is_playing: true,
            beats: Beats::ZERO,
            timestamp: core.transform.to_ghost(host_now),
        };
        core.apply_session_state(outranking, stst, now, host_now);
        assert!(core.start_stop.is_playing);
    }

    #[test]
    fn start_stop_last_writer_wins() {
        let engine = test_engine(120.0);
        engine.handle_client_start_stop(true, clock::host_now());
        let ts = engine.lock_core().start_stop.timestamp;
        assert!(engine.lock_core().start_stop.is_playing);
        // An older stamp must not win.
        engine.handle_client_start_stop(false, clock::host_now() + (-10_000_000));
        let core = engine.lock_core();
        assert!(core.start_stop.is_playing);
        assert_eq!(core.start_stop.timestamp, ts);
    }

    #[test]
    fn arbitration_prefers_older_session_and_smaller_id() {
        let engine = test_engine(120.0);
        let host_now = clock::host_now();
        let mut core = engine.lock_core();
        core.node_id = NodeId([9; 8]);
        core.session_id = core.node_id;

        // A session founded 10 s before ours (larger ghost time) wins.
        let older_sid = NodeId([0xAA; 8]);
        core.other_sessions
            .insert(older_sid, ForeignSession::default());
        let m = finished_measurement(older_sid, core.transform.intercept + 10_000_000);
        core.measurement_succeeded(m, Instant::now(), host_now);
        assert_eq!(core.session_id, older_sid);
        assert_eq!(core.start_stop, StartStopState::default());

        // A same-age session with a *larger* id does not win over it...
        let bigger_sid = NodeId([0xEE; 8]);
        core.other_sessions
            .insert(bigger_sid, ForeignSession::default());
        let m = finished_measurement(bigger_sid, core.transform.intercept);
        core.measurement_succeeded(m, Instant::now(), host_now);
        assert_eq!(core.session_id, older_sid);

        // ...but a same-age session with a smaller id does.
        let smaller_sid = NodeId([0x01; 8]);
        core.other_sessions
            .insert(smaller_sid, ForeignSession::default());
        let m = finished_measurement(smaller_sid, core.transform.intercept);
        core.measurement_succeeded(m, Instant::now(), host_now);
        assert_eq!(core.session_id, smaller_sid);
    }

    #[test]
    fn continuity_reset_preserves_beat() {
        let engine = test_engine(120.0);
        let mut core = engine.lock_core();
        let host_now = clock::host_now();
        let before_beats = core.session_tl.beats_at(core.transform.to_ghost(host_now));
        core.reset(true);
        let after_beats = core
            .session_tl
            .beats_at(core.transform.to_ghost(clock::host_now()));
        // beat magnitude carries over (within rounding + a few µs of clock)
        assert!(
            (after_beats - before_beats).micro_beats().abs() < 100_000,
            "{before_beats:?} vs {after_beats:?}"
        );
        assert_eq!(core.session_id, core.node_id);
        assert_eq!(core.session_tl.anchor_time, GhostTime::from_micros(0));
    }
}
