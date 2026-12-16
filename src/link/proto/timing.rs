//! Beat/time math: tempo, timelines, the host↔ghost clock transform and the
//! client-side phase-encoding conventions.
//!
//! Quantities are newtypes so the compiler separates the three axes that all
//! travel as raw i64 on the wire: beat magnitudes ([`Beats`]), host-clock
//! instants ([`HostTime`]) and ghost-clock instants ([`GhostTime`]). The only
//! way to move between the two clock frames is a [`GhostTransform`].

use std::ops::{Add, AddAssign, Sub};

pub const MIN_BPM: f64 = 20.0;
pub const MAX_BPM: f64 = 999.0;

/// A beat magnitude (or span) in micro-beats. Quanta are beat spans
/// and use this type too.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Beats(i64);

impl Beats {
    /// Beat 0 — the shared origin of the quantization grid.
    pub const ZERO: Beats = Beats(0);

    pub fn from_f64(beats: f64) -> Beats {
        Beats((beats * 1e6).round() as i64)
    }

    pub fn to_f64(self) -> f64 {
        self.0 as f64 / 1e6
    }

    pub const fn from_micro_beats(micro_beats: i64) -> Beats {
        Beats(micro_beats)
    }

    pub const fn micro_beats(self) -> i64 {
        self.0
    }

    /// Advance by one micro-beat, the smallest representable beat increment.
    pub fn nudge(self) -> Beats {
        Beats(self.0 + 1)
    }
}

impl Add for Beats {
    type Output = Beats;
    fn add(self, rhs: Beats) -> Beats {
        Beats(self.0 + rhs.0)
    }
}

impl AddAssign for Beats {
    fn add_assign(&mut self, rhs: Beats) {
        self.0 += rhs.0;
    }
}

impl Sub for Beats {
    type Output = Beats;
    fn sub(self, rhs: Beats) -> Beats {
        Beats(self.0 - rhs.0)
    }
}

/// An instant of the local monotonic host clock, in microseconds.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct HostTime(i64);

impl HostTime {
    pub const fn from_micros(micros: i64) -> HostTime {
        HostTime(micros)
    }

    pub const fn micros(self) -> i64 {
        self.0
    }
}

/// Shift an instant by a µs duration.
impl Add<i64> for HostTime {
    type Output = HostTime;
    fn add(self, micros: i64) -> HostTime {
        HostTime(self.0 + micros)
    }
}

/// Shift an instant back by a µs duration.
impl Sub<i64> for HostTime {
    type Output = HostTime;
    fn sub(self, micros: i64) -> HostTime {
        HostTime(self.0 - micros)
    }
}

/// The µs duration between two instants.
impl Sub for HostTime {
    type Output = i64;
    fn sub(self, rhs: HostTime) -> i64 {
        self.0 - rhs.0
    }
}

/// An instant of the session's shared ghost clock, in microseconds.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct GhostTime(i64);

impl GhostTime {
    pub const fn from_micros(micros: i64) -> GhostTime {
        GhostTime(micros)
    }

    pub const fn micros(self) -> i64 {
        self.0
    }

    /// Advance by one microsecond, the smallest representable time increment.
    pub fn nudge(self) -> GhostTime {
        GhostTime(self.0 + 1)
    }
}

/// The µs duration between two ghost instants.
impl Sub for GhostTime {
    type Output = i64;
    fn sub(self, rhs: GhostTime) -> i64 {
        self.0 - rhs.0
    }
}

/// Tempo stored as fractional microseconds per beat and clamped to
/// 20–999 BPM.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Tempo {
    micros_per_beat: f64,
}

impl Tempo {
    pub fn from_bpm(bpm: f64) -> Self {
        let bpm = bpm.clamp(MIN_BPM, MAX_BPM);
        Tempo {
            micros_per_beat: 60e6 / bpm,
        }
    }

    /// From a wire `i64` count of microseconds per beat; re-clamps.
    pub fn from_wire(micros_per_beat: i64) -> Self {
        Self::from_bpm(60e6 / (micros_per_beat.max(1) as f64))
    }

    pub fn to_wire(self) -> i64 {
        self.micros_per_beat.round() as i64
    }

    pub fn bpm(self) -> f64 {
        60e6 / self.micros_per_beat
    }

    /// Equality at wire precision (whole µs/beat) — the resolution at which
    /// tempo is transmitted and therefore semantically comparable.
    pub fn wire_eq(self, other: Tempo) -> bool {
        self.to_wire() == other.to_wire()
    }

    /// The beat span covering a µs duration at this tempo.
    pub fn beats_in(self, micros: i64) -> Beats {
        Beats((micros as f64 / self.micros_per_beat * 1e6).round() as i64)
    }

    /// The µs duration of a beat span at this tempo.
    pub fn micros_for(self, beats: Beats) -> i64 {
        (beats.0 as f64 / 1e6 * self.micros_per_beat).round() as i64
    }
}

impl Default for Tempo {
    fn default() -> Self {
        Tempo::from_bpm(120.0)
    }
}

/// The session timeline: a bijection between beats and *ghost* time,
/// anchored so that beat `anchor_beat` occurs at `anchor_time`. This is what
/// travels in the `tmln` payload entry.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct GhostTimeline {
    pub tempo: Tempo,
    pub anchor_beat: Beats,
    pub anchor_time: GhostTime,
}

impl GhostTimeline {
    pub fn beats_at(&self, time: GhostTime) -> Beats {
        self.anchor_beat + self.tempo.beats_in(time.0 - self.anchor_time.0)
    }

    pub fn time_at(&self, beats: Beats) -> GhostTime {
        GhostTime(self.anchor_time.0 + self.tempo.micros_for(beats - self.anchor_beat))
    }
}

/// The client-facing timeline: the same beat grid anchored in *host*
/// time, with `anchor_time` at the host time of session beat 0.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct HostTimeline {
    pub tempo: Tempo,
    pub anchor_beat: Beats,
    pub anchor_time: HostTime,
}

impl HostTimeline {
    pub fn beats_at(&self, time: HostTime) -> Beats {
        self.anchor_beat + self.tempo.beats_in(time.0 - self.anchor_time.0)
    }

    pub fn time_at(&self, beats: Beats) -> HostTime {
        HostTime(self.anchor_time.0 + self.tempo.micros_for(beats - self.anchor_beat))
    }
}

/// Host-time → ghost-time mapping, the sole crossing between the two clock
/// frames. Both clocks advance in microseconds at the same rate, so the
/// mapping stores only their offset.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct GhostTransform {
    /// microseconds
    pub intercept: i64,
}

impl GhostTransform {
    pub fn to_ghost(self, host: HostTime) -> GhostTime {
        GhostTime(host.0 + self.intercept)
    }

    pub fn to_host(self, ghost: GhostTime) -> HostTime {
        HostTime(ghost.0 - self.intercept)
    }
}

/// Session start/stop state. `beats` is on the session timeline and
/// `timestamp` is the ghost time at which the transport changed. The
/// all-zero default represents an initial state with no observed change: it
/// compares as oldest under the strictly-newer-timestamp rule and is
/// therefore never adopted as an update.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct StartStopState {
    pub is_playing: bool,
    pub beats: Beats,
    pub timestamp: GhostTime,
}

/// `beats mod quantum` mapped into `[0, quantum)`, with correct handling of
/// negative beats; quantum <= 0 → 0.
pub fn phase(beats: Beats, quantum: Beats) -> Beats {
    if quantum.0 <= 0 {
        Beats(0)
    } else {
        Beats(beats.0.rem_euclid(quantum.0))
    }
}

/// The smallest value >= `beats` sharing `target`'s residue mod `quantum`:
/// add however much of a quantum it takes to reach that residue.
fn next_phase_match(beats: Beats, target: Beats, quantum: Beats) -> Beats {
    beats + phase(target - beats, quantum)
}

/// The unique value with `target`'s residue mod `quantum` inside the
/// half-open, quantum-wide window centered on `beats` — residues repeat with
/// period `quantum`, so searching upward from the window's lower edge finds
/// exactly one.
pub fn closest_phase_match(beats: Beats, target: Beats, quantum: Beats) -> Beats {
    next_phase_match(beats - Beats(quantum.0 / 2), target, quantum)
}

/// `beat_at_time`, defined by two requirements: the returned value must
/// (a) satisfy `beat_at_time(t, q).rem_euclid(q) == phase_at_time(t, q)` —
/// its own residue mod `quantum` *is* the grid phase, which is measured
/// relative to the timeline's beat anchor — and (b) stay within ±quantum/2 of
/// the raw beat value. Exactly one value meets both, and
/// `closest_phase_match` constructs it.
pub fn to_phase_encoded_beats(tl: &HostTimeline, time: HostTime, quantum: Beats) -> Beats {
    let raw = tl.beats_at(time);
    if quantum.0 <= 0 {
        return raw;
    }
    closest_phase_match(raw, raw - tl.anchor_beat, quantum)
}

/// Inverse of `to_phase_encoded_beats`: the time at which the phase-encoded
/// beat value occurs.
pub fn from_phase_encoded_beats(tl: &HostTimeline, beats: Beats, quantum: Beats) -> HostTime {
    if quantum.0 <= 0 {
        return tl.time_at(beats);
    }
    let from_anchor = beats - tl.anchor_beat;
    tl.time_at(tl.anchor_beat + from_anchor - phase(from_anchor, quantum) + phase(beats, quantum))
}

/// Re-derive the client-facing timeline after session timing changed:
/// keep the client beat magnitude continuous at `host_now`, anchor
/// `anchor_time` at the host time of session beat 0 (the shared quantization
/// grid origin).
pub fn update_client_timeline_from_session(
    client: &HostTimeline,
    session: &GhostTimeline,
    host_now: HostTime,
    transform: GhostTransform,
) -> HostTimeline {
    let temp = HostTimeline {
        tempo: session.tempo,
        anchor_beat: client.beats_at(host_now),
        anchor_time: host_now,
    };
    let host_beat_zero = transform.to_host(session.time_at(Beats(0)));
    HostTimeline {
        tempo: session.tempo,
        anchor_beat: temp.beats_at(host_beat_zero),
        anchor_time: host_beat_zero,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tempo_clamps_and_roundtrips() {
        assert_eq!(Tempo::from_bpm(120.0).to_wire(), 500_000);
        assert_eq!(Tempo::from_bpm(5000.0).bpm(), MAX_BPM);
        assert_eq!(Tempo::from_bpm(1.0).bpm(), MIN_BPM);
        // 999 bpm rounds to 60606 µs/beat and re-clamps on receive
        let t = Tempo::from_wire(Tempo::from_bpm(999.0).to_wire());
        assert!((t.bpm() - 999.0).abs() < 0.01);
    }

    #[test]
    fn timeline_roundtrip() {
        let tl = GhostTimeline {
            tempo: Tempo::from_bpm(128.0),
            anchor_beat: Beats(7_250_000),
            anchor_time: GhostTime(123_456_789),
        };
        for beats in [
            Beats(-5_000_000),
            Beats(0),
            Beats(1),
            Beats(999_999),
            Beats(123_456_789),
        ] {
            let t = tl.time_at(beats);
            assert!((tl.beats_at(t) - beats).0.abs() <= 1, "beats {beats:?}");
        }
    }

    #[test]
    fn phase_handles_negatives() {
        let q = Beats(4_000_000);
        assert_eq!(phase(Beats(9_000_000), q), Beats(1_000_000));
        assert_eq!(phase(Beats(-1_000_000), q), Beats(3_000_000));
        assert_eq!(phase(Beats(123), Beats(0)), Beats(0));
    }

    #[test]
    fn phase_encoding_invariants() {
        let tl = HostTimeline {
            tempo: Tempo::from_bpm(120.0),
            anchor_beat: Beats(3_141_592),
            anchor_time: HostTime(1_000_000),
        };
        let q = Beats(4_000_000);
        for micros in [-10_000_000i64, 0, 1_000_000, 5_432_100, 99_999_999] {
            let time = HostTime(micros);
            let raw = tl.beats_at(time);
            let b = to_phase_encoded_beats(&tl, time, q);
            // encoded value stays within half a quantum of the raw beats
            assert!(
                (b - raw).0.abs() <= q.0 / 2,
                "time {micros}: b={b:?} raw={raw:?}"
            );
            // its own mod-q residue encodes the true phase relative to anchor
            assert_eq!(phase(b, q), phase(raw - tl.anchor_beat, q), "time {micros}");
        }
    }

    #[test]
    fn phase_decoding_inverts() {
        let tl = HostTimeline {
            tempo: Tempo::from_bpm(100.0),
            anchor_beat: Beats(8_000_000),
            anchor_time: HostTime(500_000),
        };
        let q = Beats(4_000_000);
        for micros in [0i64, 600_000, 12_345_678, 100_000_000] {
            let b = to_phase_encoded_beats(&tl, HostTime(micros), q);
            let t2 = from_phase_encoded_beats(&tl, b, q);
            let b2 = to_phase_encoded_beats(&tl, t2, q);
            assert!((b2 - b).0.abs() <= 1, "time {micros}: b={b:?} b2={b2:?}");
        }
    }

    #[test]
    fn client_timeline_continuity() {
        let transform = GhostTransform {
            intercept: -1_000_000,
        };
        let client = HostTimeline {
            tempo: Tempo::from_bpm(120.0),
            anchor_beat: Beats(0),
            anchor_time: HostTime(1_000_000),
        };
        let session = GhostTimeline {
            tempo: Tempo::from_bpm(140.0),
            anchor_beat: Beats(9_000_000),
            anchor_time: GhostTime(2_000_000),
        };
        let host_now = HostTime(10_000_000);
        let updated = update_client_timeline_from_session(&client, &session, host_now, transform);
        // beats at `host_now` are preserved across the update
        assert!(
            (updated.beats_at(host_now) - client.beats_at(host_now))
                .0
                .abs()
                <= 1
        );
        assert_eq!(updated.tempo, session.tempo);
    }
}
