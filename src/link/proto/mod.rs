//! Ableton Link protocol, pure Rust.
//!
//! Vendored from ablink 0.1.0 (https://github.com/akx/ablink, MIT, see LICENSE-ablink),
//! an unofficial, independent implementation of the Ableton Link protocol. Changes for
//! Boothmate: `set_tempo`, `force_beat_at_time` and the client-to-session timeline step follow
//! the official Link code again (in 0.1.0 a forced beat landed up to a bar off after commit),
//! interfaces come from `netdev`, IPv6 link-local gateways (`mep6`), edition
//! 2021, `instant_at`.
//!
//! Scope: peer discovery, clock-offset measurement, shared tempo / beat grid,
//! and start/stop synchronization over IPv4 and IPv6 link-local (added for
//! Boothmate, like Link 3.1+). The Link Audio extension is not implemented.
//!
//! Quantities carry their unit and clock frame in the type system: beat
//! magnitudes and quanta are [`Beats`], instants of the local clock are
//! [`HostTime`]. Tempo is plain `f64` BPM at the API surface.
//!
//! ```ignore
//! use ablink::{Beats, Link};
//!
//! let link = Link::new(120.0);
//! link.enable();
//! let now = link.now();
//! let mut state = link.capture_session_state();
//! state.set_tempo(128.0, now);
//! let beat = state.beat_at_time(now, Beats::from_f64(4.0));
//! link.commit_session_state(state);
//! ```

mod clock;
mod engine;
pub mod gateway;
mod ids;
mod msg;
mod payload;
mod timing;

use std::sync::Arc;

pub use clock::instant_at;
pub use engine::{DebugSnapshot, GatewayInfo, PeerInfo, SessionInfo};
pub use ids::{NodeId, SessionId};
pub use timing::{Beats, HostTime, MAX_BPM, MIN_BPM};

use engine::Engine;
use timing::{from_phase_encoded_beats, phase, to_phase_encoded_beats, HostTimeline, Tempo};

/// A local Link participant. Construct one per application,
/// [`enable`](Link::enable) it to join the local network's session, and use
/// [`capture_session_state`](Link::capture_session_state) /
/// [`commit_session_state`](Link::commit_session_state) to observe and modify
/// the shared timeline.
pub struct Link {
    engine: Arc<Engine>,
}

impl Link {
    /// Create a disabled Link instance with the given initial tempo (BPM,
    /// clamped to 20–999).
    pub fn new(bpm: f64) -> Link {
        Link {
            engine: Arc::new(Engine::new(Tempo::from_bpm(bpm))),
        }
    }

    /// Enable or disable network participation.
    ///
    /// Enabling starts with a fresh node and session identity so stale state
    /// from a previous run cannot take priority over an existing session.
    pub fn set_enabled(&self, enabled: bool) {
        if enabled {
            self.engine.enable();
        } else {
            self.engine.disable();
        }
    }

    pub fn enable(&self) {
        self.set_enabled(true);
    }

    /// Disable network participation and notify currently reachable peers.
    pub fn disable(&self) {
        self.set_enabled(false);
    }

    /// Whether network participation is enabled.
    pub fn is_enabled(&self) -> bool {
        self.engine.is_enabled()
    }

    /// The current [`HostTime`]; the time base for all [`SessionState`]
    /// queries.
    pub fn now(&self) -> HostTime {
        clock::host_now()
    }

    /// Number of *other* unique peers in our session.
    pub fn num_peers(&self) -> usize {
        self.engine.num_peers()
    }

    /// Snapshot the current session state for reading and modification.
    pub fn capture_session_state(&self) -> SessionState {
        let snap = self.engine.client_snapshot();
        SessionState {
            timeline: snap.timeline,
            start_stop: ClientStartStop {
                is_playing: snap.is_playing,
                time: snap.playing_time,
            },
            num_peers: snap.num_peers,
            timeline_dirty: false,
            start_stop_dirty: false,
        }
    }

    /// Apply the modifications made to a captured [`SessionState`]. Timeline
    /// changes are promoted to a higher-priority session timeline;
    /// transport changes are stamped and propagated.
    pub fn commit_session_state(&self, state: SessionState) {
        if state.timeline_dirty {
            self.engine.handle_client_timeline(state.timeline);
        }
        if state.start_stop_dirty {
            self.engine
                .handle_client_start_stop(state.start_stop.is_playing, state.start_stop.time);
        }
    }

    // -- convenience shortcuts --------------------------------------------

    /// Current tempo in BPM.
    pub fn tempo(&self) -> f64 {
        self.engine.client_snapshot().timeline.tempo.bpm()
    }

    /// Set the tempo, effective now.
    pub fn set_tempo(&self, bpm: f64) {
        let now = self.now();
        let timeline = self.engine.client_snapshot().timeline;
        self.engine.handle_client_timeline(HostTimeline {
            tempo: Tempo::from_bpm(bpm),
            anchor_beat: timeline.beats_at(now),
            anchor_time: now,
        });
    }

    /// Whether the shared transport is currently playing.
    pub fn is_playing(&self) -> bool {
        self.engine.client_snapshot().is_playing
    }

    /// Start or stop the transport, effective now.
    pub fn set_is_playing(&self, playing: bool) {
        self.engine.handle_client_start_stop(playing, self.now());
    }

    /// Diagnostic snapshot of the node's internals, for UIs and debugging.
    pub fn debug_snapshot(&self) -> DebugSnapshot {
        self.engine.debug_snapshot()
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.engine.disable();
    }
}

#[derive(Copy, Clone, PartialEq)]
struct ClientStartStop {
    is_playing: bool,
    /// Host time at which the transport state took / takes effect.
    time: HostTime,
}

/// A snapshot of the session timeline and transport state, expressed in host
/// time. Read with the query methods; modify with the setters and hand back
/// to [`Link::commit_session_state`].
///
/// `quantum` arguments express the length, in [`Beats`], of the bar or loop
/// period to align. Participants using the same quantum observe the same
/// phase.
pub struct SessionState {
    timeline: HostTimeline,
    start_stop: ClientStartStop,
    num_peers: usize,
    timeline_dirty: bool,
    start_stop_dirty: bool,
}

impl SessionState {
    /// Current session tempo in beats per minute.
    pub fn tempo(&self) -> f64 {
        self.timeline.tempo.bpm()
    }

    /// Set the tempo (BPM, clamped to 20–999), effective at `at_time`.
    pub fn set_tempo(&mut self, bpm: f64, at_time: HostTime) {
        // Like Link's SessionState::setTempo: keep the beat continuous at
        // `at_time` but keep the beat origin (the quantization reference).
        let desired = HostTimeline {
            tempo: Tempo::from_bpm(bpm),
            anchor_beat: self.timeline.beats_at(at_time),
            anchor_time: at_time,
        };
        self.timeline.tempo = desired.tempo;
        self.timeline.anchor_time = desired.time_at(self.timeline.anchor_beat);
        self.timeline_dirty = true;
    }

    /// The beat value at `time` for the given quantum ("phase-encoded": the
    /// value's phase mod `quantum` is the true grid phase, so
    /// `beat_at_time(t, q)` and `phase_at_time(t, q)` agree).
    pub fn beat_at_time(&self, time: HostTime, quantum: Beats) -> Beats {
        to_phase_encoded_beats(&self.timeline, time, quantum)
    }

    /// The phase at `time`, in `[0, quantum)`.
    pub fn phase_at_time(&self, time: HostTime, quantum: Beats) -> Beats {
        phase(
            to_phase_encoded_beats(&self.timeline, time, quantum),
            quantum,
        )
    }

    /// The host time at which `beat` occurs for the given quantum.
    pub fn time_at_beat(&self, beat: Beats, quantum: Beats) -> HostTime {
        from_phase_encoded_beats(&self.timeline, beat, quantum)
    }

    /// Attempt to map `beat` to `time`. With peers present the mapping is
    /// quantized: the beat is mapped to the nearest upcoming time at which
    /// the session phase matches, so other peers hear no discontinuity.
    pub fn request_beat_at_time(&mut self, beat: Beats, time: HostTime, quantum: Beats) {
        if self.num_peers == 0 || quantum <= Beats::ZERO {
            return self.force_beat_at_time(beat, time, quantum);
        }
        let current = to_phase_encoded_beats(&self.timeline, time, quantum);
        let delta = phase(beat - current, quantum);
        let target_time = time + self.timeline.tempo.micros_for(delta);
        self.force_beat_at_time(beat, target_time, quantum);
    }

    /// Map `beat` to `time` even when doing so introduces a phase
    /// discontinuity. Prefer
    /// [`request_beat_at_time`](Self::request_beat_at_time) when continuity
    /// matters.
    pub fn force_beat_at_time(&mut self, beat: Beats, time: HostTime, quantum: Beats) {
        force_impl(&mut self.timeline, beat, time, quantum);
        // quantization can leave the beat slightly above `beat`: retry 1 us later
        if to_phase_encoded_beats(&self.timeline, time, quantum) > beat {
            force_impl(&mut self.timeline, beat, time + 1, quantum);
        }
        self.timeline_dirty = true;
    }

    pub fn is_playing(&self) -> bool {
        self.start_stop.is_playing
    }

    /// The host time at which the current transport state took effect.
    pub fn time_for_is_playing(&self) -> HostTime {
        self.start_stop.time
    }

    /// Start/stop the transport, effective at `at_time`. Only applied if
    /// newer than the session's current transport state.
    pub fn set_is_playing(&mut self, playing: bool, at_time: HostTime) {
        self.start_stop = ClientStartStop {
            is_playing: playing,
            time: at_time,
        };
        self.start_stop_dirty = true;
    }

    /// Number of other peers in the session at capture time.
    pub fn num_peers(&self) -> usize {
        self.num_peers
    }
}

/// Link's forceBeatAtTimeImpl: phase shift by sliding time, then fix the
/// beat magnitude through the beat origin.
fn force_impl(tl: &mut HostTimeline, beat: Beats, time: HostTime, quantum: Beats) {
    let cur = to_phase_encoded_beats(tl, time, quantum);
    let closest = timing::closest_phase_match(cur, beat, quantum);
    let dt = tl.time_at(tl.anchor_beat + (closest - cur)) - tl.time_at(tl.anchor_beat);
    tl.anchor_time = tl.anchor_time - dt;
    tl.anchor_beat = tl.anchor_beat + beat - closest;
}

#[cfg(test)]
mod tests {
    use super::*;

    const Q4: Beats = Beats::from_micro_beats(4_000_000);

    #[test]
    fn capture_modify_commit_tempo() {
        let link = Link::new(120.0);
        assert!((link.tempo() - 120.0).abs() < 1e-6);
        link.set_tempo(174.0);
        assert!((link.tempo() - 174.0).abs() < 0.001, "{}", link.tempo());
    }

    #[test]
    fn transport_roundtrip() {
        let link = Link::new(120.0);
        assert!(!link.is_playing());
        link.set_is_playing(true);
        assert!(link.is_playing());
        link.set_is_playing(false);
        assert!(!link.is_playing());
    }

    #[test]
    fn beat_advances_with_time() {
        let link = Link::new(120.0); // 2 beats per second
        let s = link.capture_session_state();
        let t0 = link.now();
        let b0 = s.beat_at_time(t0, Q4);
        let b1 = s.beat_at_time(t0 + 1_000_000, Q4);
        let advanced = (b1 - b0).to_f64();
        assert!(
            (advanced - 2.0).abs() < 0.01,
            "expected 2 beats, got {advanced}"
        );
    }

    #[test]
    fn phase_beat_consistency() {
        let link = Link::new(93.0);
        let s = link.capture_session_state();
        for dt in [0i64, 123_456, 5_000_000, 60_000_000] {
            let t = link.now() + dt;
            let beat = s.beat_at_time(t, Q4).to_f64();
            let phase = s.phase_at_time(t, Q4).to_f64();
            assert!(
                (beat.rem_euclid(4.0) - phase).abs() < 1e-3,
                "beat {beat} phase {phase}"
            );
        }
    }

    #[test]
    fn request_beat_at_time_alone_is_exact() {
        let link = Link::new(120.0);
        let mut s = link.capture_session_state();
        let t = link.now() + 1_000_000;
        s.request_beat_at_time(Beats::from_f64(0.0), t, Q4);
        assert!(s.beat_at_time(t, Q4).to_f64().abs() < 1e-3);
        link.commit_session_state(s);
    }

    /// Boothmate fix: in ablink 0.1.0 the forced beat moved on commit (tempo set first).
    #[test]
    fn forced_beat_survives_commit() {
        let link = Link::new(110.0);
        for (i, bpm) in [
            (0.0, 124.0),
            (1.0, 124.0),
            (2.0, 126.0),
            (3.0, 126.0),
            (5.0, 122.5),
        ] {
            let t = link.now() + 1000;
            let mut s = link.capture_session_state();
            s.set_tempo(bpm, t);
            s.force_beat_at_time(Beats::from_f64(i), t, Q4);
            assert!((s.beat_at_time(t, Q4).to_f64() - i).abs() < 1e-5);
            link.commit_session_state(s);
            let got = link.capture_session_state().beat_at_time(t, Q4).to_f64();
            assert!((got - i).abs() < 1e-5, "beat {i}: got {got}");
        }
    }

    /// Like Link: a tempo change keeps the beat at the given time and the bar phase.
    #[test]
    fn set_tempo_keeps_beat_and_phase() {
        let link = Link::new(120.0);
        let t = link.now() + 500_000;
        let mut s = link.capture_session_state();
        s.force_beat_at_time(Beats::from_f64(8.0), t, Q4);
        let t2 = t + 250_000;
        let b2 = s.beat_at_time(t2, Q4).to_f64();
        s.set_tempo(140.0, t2);
        assert!((s.beat_at_time(t2, Q4).to_f64() - b2).abs() < 1e-5);
        link.commit_session_state(s);
        let s = link.capture_session_state();
        assert!((s.beat_at_time(t2, Q4).to_f64() - b2).abs() < 1e-5);
        let t3 = s.time_at_beat(Beats::from_f64(12.0), Q4);
        assert!((s.phase_at_time(t3, Q4).to_f64()).abs() < 1e-5);
    }

    #[test]
    fn unmodified_commit_is_a_no_op() {
        let link = Link::new(120.0);
        let before = link.tempo();
        let s = link.capture_session_state();
        link.commit_session_state(s); // nothing dirty: must not promote
        assert!((link.tempo() - before).abs() < 1e-9);
    }

    #[test]
    fn enable_disable_cycles() {
        let link = Link::new(120.0);
        assert!(!link.is_enabled());
        link.enable();
        assert!(link.is_enabled());
        std::thread::sleep(std::time::Duration::from_millis(100));
        link.disable();
        assert!(!link.is_enabled());
    }
}
