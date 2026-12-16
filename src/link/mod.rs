//! Ableton Link: Boothmate as a peer in the Link session on the local network.
//!
//! - **Output (CDJs -> Link):** the tempo master's BPM (pitch included) and bar phase go into
//!   the session, so Ableton Live, Resolume, Traktor and other Link apps follow the CDJs. On
//!   every beat packet of the tempo master Boothmate puts beat `beat_in_bar` of its bar at that
//!   moment (`force_beat_at_time`, quantum 4), when the session is more than
//!   [`FORCE_MS`] off. The CDJs win: a tempo or phase change by another app snaps back on
//!   the next status or beat packet. Optionally start/stop follows the tempo master.
//! - **Input (Link -> grandMA3):** every Link beat goes to the tempo link (`tempo.rs`) as a
//!   [`Beat`], so speed masters and beat actions can follow Link instead of a player.
//!
//! The protocol itself is in [`proto`] (pure Rust, vendored and fixed, see there). Tested
//! against the official Link library by `scripts/link-interop.sh`.

// Vendored library: not every part of its API is used.
#[allow(dead_code, unused_imports)]
pub mod proto;

use crate::App;
use proto::{Beats, Link};
use serde::Serialize;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Beats per bar: the Link quantum Boothmate uses (one bar, like the CDJs).
pub const QUANTUM: f64 = 4.0;
/// Phase errors smaller than this (ms) are left alone: beat packets jitter by about a
/// millisecond, and every correction moves all peers.
pub const FORCE_MS: f64 = 1.5;
/// Smallest tempo change put into the session (BPM). CDJs report 0.01 BPM steps.
const BPM_STEP: f64 = 0.005;
/// The state in the web UI is refreshed at least this often while Link is on.
const STATE_EVERY: Duration = Duration::from_millis(500);

/// What the web UI shows.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct LinkState {
    pub on: bool,
    /// Other Link apps in the session.
    pub peers: usize,
    pub bpm: f64,
    /// 1-4, on the last beat.
    pub beat_in_bar: Option<u8>,
    /// Start/stop state of the session (only apps with Start/Stop Sync use it).
    pub playing: bool,
    /// The player whose tempo and beats go into the session.
    pub sending: Option<u8>,
    /// Network interfaces Link runs on (0 = no network).
    pub interfaces: usize,
}

impl LinkState {
    /// Link has a tempo worth following: other apps are in the session, or the CDJs drive it.
    pub fn has_tempo(&self) -> bool {
        self.on && self.bpm > 0.0 && (self.peers > 0 || self.sending.is_some())
    }
}

/// A beat of the Link session, for the tempo link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Beat {
    /// 1-4.
    pub beat_in_bar: u8,
    /// Bar number from Boothmate's own beat count (from 0). While Boothmate sends the CDJs'
    /// beats, it is the tempo master's bar - 1, so 8-bar phrases line up with the CDJs.
    pub bar: i64,
}

impl Beat {
    pub fn of(whole_beat: i64) -> Beat {
        Beat {
            beat_in_bar: (whole_beat.rem_euclid(4) + 1) as u8,
            bar: whole_beat.div_euclid(4),
        }
    }
    pub fn down(&self) -> bool {
        self.beat_in_bar == 1
    }
    /// First beat of a group of `bars` bars.
    pub fn starts(&self, bars: i64) -> bool {
        self.down() && self.bar.rem_euclid(bars) == 0
    }
}

/// Where a beat packet of the tempo master says the session should be: the beat value to
/// force at the packet's arrival, or None when the session is close enough.
///
/// `cur` is the session's beat at arrival, `bar` the CDJ's bar (from 1) if known. With a bar,
/// Boothmate's own beat count follows the CDJ's (that changes no other peer: Link only shares
/// the phase within the quantum).
pub fn correction(cur: f64, bpm: f64, beat_in_bar: u8, bar: Option<u32>) -> Option<f64> {
    if !(1..=4).contains(&beat_in_bar) || bpm <= 0.0 {
        return None;
    }
    let want_phase = (beat_in_bar - 1) as f64;
    // Phase error in [-2, 2) beats.
    let err = (cur - want_phase + 2.0).rem_euclid(QUANTUM) - 2.0;
    let target = match bar {
        Some(b) if b > 0 => (b as f64 - 1.0) * QUANTUM + want_phase,
        _ => cur - err,
    };
    let err_ms = err.abs() * 60_000.0 / bpm;
    if err_ms > FORCE_MS || (cur - err - target).abs() > 0.5 {
        Some(target)
    } else {
        None
    }
}

/// Runs Link while it is switched on (module `link`). Off = no sockets, threads or timers.
pub async fn run(app: Arc<App>) {
    let mut first = true;
    loop {
        if !app.modules.borrow().link {
            if !first {
                crate::log::info("Ableton Link: off");
            }
            app.wait_modules(|m| m.link).await;
        }
        first = false;
        let link = Arc::new(Link::new(120.0));
        link.enable();
        crate::log::info("Ableton Link: on");
        *app.link.lock().unwrap() = Some(link.clone());
        app.update(|st| {
            st.link = LinkState {
                on: true,
                bpm: link.tempo(),
                ..Default::default()
            }
        });
        tokio::select! {
            _ = app.wait_modules(|m| !m.link) => {}
            _ = clock(app.clone(), link.clone()) => {}
            _ = output(app.clone(), link.clone()) => {}
        }
        link.disable();
        *app.link.lock().unwrap() = None;
        app.update(|st| st.link = LinkState::default());
    }
}

/// Follows the session's beats: sends a [`Beat`] on every whole beat (woken right at it) and
/// keeps the web UI state fresh.
async fn clock(app: Arc<App>, link: Arc<Link>) {
    let q = Beats::from_f64(QUANTUM);
    let mut last: Option<i64> = None;
    let mut shown = Instant::now() - STATE_EVERY;
    let mut peers = 0;
    loop {
        let now = link.now();
        let s = link.capture_session_state();
        let beat = s.beat_at_time(now, q).to_f64();
        let whole = beat.floor() as i64;
        let mut fresh = None;
        match last {
            None => last = Some(whole),
            Some(l) if whole > l => {
                fresh = Some(Beat::of(whole));
                last = Some(whole);
            }
            // A big jump back (a new beat count); a small one is a correction around the
            // beat that was just sent: wait for the next beat instead of sending it twice.
            Some(l) if whole < l - 1 => last = Some(whole),
            _ => {}
        }
        if let Some(b) = fresh {
            let _ = app.link_beats.send(b);
        }
        let n = link.num_peers();
        if n != peers {
            crate::log::info(&format!(
                "Ableton Link: {n} other app{} in the session",
                if n == 1 { "" } else { "s" }
            ));
            peers = n;
        }
        if fresh.is_some() || shown.elapsed() >= STATE_EVERY {
            shown = Instant::now();
            let interfaces = link.debug_snapshot().gateways.len();
            let (bpm, playing) = (s.tempo(), s.is_playing());
            app.update(|st| {
                let l = &mut st.link;
                l.peers = n;
                l.bpm = bpm;
                l.playing = playing;
                l.interfaces = interfaces;
                if let Some(b) = fresh {
                    l.beat_in_bar = Some(b.beat_in_bar);
                }
            });
        }
        // Sleep until just after the next beat, at most 100 ms (tempo changes move it).
        let next = s.time_at_beat(Beats::from_f64((whole + 1) as f64), q);
        let at = proto::instant_at(next) + Duration::from_micros(200);
        let cap = Instant::now() + Duration::from_millis(100);
        tokio::time::sleep_until(at.min(cap).into()).await;
    }
}

/// CDJs -> Link: tempo and bar phase of the tempo master into the session.
async fn output(app: Arc<App>, link: Arc<Link>) {
    let q = Beats::from_f64(QUANTUM);
    let mut rx = app.cdj_events.subscribe();
    let mut modules = app.modules.subscribe();
    let mut playing: Option<bool> = None;
    let mut sending: Option<u8> = None;
    let none = Arc::new(vec![]);
    loop {
        // Module switches count too: DJ Link or the output switched off stops sending.
        let events = tokio::select! {
            r = rx.recv() => match r {
                Ok(e) => e,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => return,
            },
            r = modules.changed() => match r {
                Ok(()) => none.clone(),
                Err(_) => return,
            },
        };
        // Taken first: the beat packet arrived just now.
        let now = link.now();
        let m = *app.modules.borrow();
        let src = if m.link_output && m.cdj {
            let st = app.state.lock().unwrap();
            st.cdj
                .master
                .and_then(|n| st.cdj.devices.get(&n).map(|d| (n, d.bpm, d.playing, d.bar)))
        } else {
            None
        };
        let to = src.filter(|s| s.2 != Some(false)).map(|s| s.0);
        if to != sending {
            sending = to;
            crate::log::info(&match to {
                Some(n) => format!("Ableton Link: sending tempo and beats of player {n}"),
                None => "Ableton Link: not sending (no playing tempo master)".into(),
            });
            app.update(|st| st.link.sending = to);
        }
        let Some((number, bpm, play, bar)) = src else {
            playing = None;
            continue;
        };
        let mut s = link.capture_session_state();
        let mut dirty = false;
        if m.link_start_stop && play.is_some() && play != playing {
            let p = play == Some(true);
            if s.is_playing() != p {
                s.set_is_playing(p, now);
                dirty = true;
            }
        }
        playing = play;
        if play != Some(false) {
            if let Some(bpm) = bpm.map(f64::from).filter(|b| *b > 0.0) {
                if (s.tempo() - bpm).abs() >= BPM_STEP {
                    s.set_tempo(bpm, now);
                    dirty = true;
                }
                for e in events.iter() {
                    if let crate::cdj::tracker::Event::Beat {
                        number: n,
                        beat_in_bar,
                        ..
                    } = e
                    {
                        if *n != number {
                            continue;
                        }
                        let cur = s.beat_at_time(now, q).to_f64();
                        if let Some(target) = correction(cur, bpm, *beat_in_bar, bar) {
                            let off = (cur - target + 2.0).rem_euclid(QUANTUM) - 2.0;
                            crate::log::debug(&format!(
                                "Ableton Link: beat {beat_in_bar} of player {number}, session was {:.2} ms off",
                                off * 60_000.0 / bpm
                            ));
                            s.force_beat_at_time(Beats::from_f64(target), now, q);
                            dirty = true;
                        }
                    }
                }
            }
        }
        if dirty {
            link.commit_session_state(s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beats_and_bars() {
        assert_eq!(
            Beat::of(0),
            Beat {
                beat_in_bar: 1,
                bar: 0
            }
        );
        assert_eq!(
            Beat::of(7),
            Beat {
                beat_in_bar: 4,
                bar: 1
            }
        );
        assert_eq!(
            Beat::of(-1),
            Beat {
                beat_in_bar: 4,
                bar: -1
            }
        );
        assert!(Beat::of(32).starts(8) && !Beat::of(16).starts(8) && Beat::of(16).starts(4));
    }

    #[test]
    fn correction_only_when_off() {
        // 120 BPM: 1 ms = 0.002 beats.
        assert_eq!(correction(4.001, 120.0, 1, None), None);
        assert_eq!(correction(5.0, 120.0, 1, None), Some(4.0));
        // Phase from beat in bar, magnitude kept without a bar.
        assert_eq!(correction(10.0, 120.0, 4, None), Some(11.0));
        assert_eq!(correction(9.5, 120.0, 2, None), Some(9.0));
        // With the CDJ bar: beat count follows the CDJ, even when the phase is right.
        assert_eq!(correction(4.0, 120.0, 1, Some(9)), Some(32.0));
        assert_eq!(correction(32.001, 120.0, 1, Some(9)), None);
        assert_eq!(correction(34.0, 120.0, 3, Some(9)), None);
        assert_eq!(correction(1.0, 0.0, 1, None), None);
        assert_eq!(correction(1.0, 120.0, 0, None), None);
    }

    /// Boothmate against the official Ableton Link library, through a reference peer built by
    /// `scripts/link-interop.sh` (path in LINK_PROBE). Needs UDP multicast.
    #[test]
    #[ignore = "needs the reference peer: scripts/link-interop.sh"]
    fn interop() {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        let probe = std::env::var("LINK_PROBE").expect("LINK_PROBE");
        // BOOTHMATE_LINK_IP=v6: only IPv6 link-local gateways (the way Link 3.1+ falls back
        // when IPv4 multicast does not get through).
        let only = std::env::var("BOOTHMATE_LINK_IP").unwrap_or_default();
        let gws = proto::gateway::usable_addrs();
        eprintln!(
            "Link gateways ({}): {gws:?}",
            if only.is_empty() { "all" } else { &only }
        );
        assert!(!gws.is_empty(), "no network interface for Link");
        #[allow(clippy::unnecessary_cast)] // not i64 on every platform
        let mono_us = || {
            let mut ts = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
            ts.tv_sec as i64 * 1_000_000 + ts.tv_nsec as i64 / 1000
        };
        let q = Beats::from_f64(QUANTUM);
        let link = Link::new(110.0);
        link.enable();
        // The probe joins at 100 BPM and sets 133 BPM after 3 s; from 6 s on Boothmate leads.
        let mut child = Command::new(probe)
            .args(["12", "3:133"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("probe");
        let out = child.stdout.take().unwrap();
        let lines = std::thread::spawn(move || {
            BufReader::new(out)
                .lines()
                .map_while(Result::ok)
                .filter_map(|l| {
                    let p: Vec<&str> = l.split_whitespace().collect();
                    (p.len() == 5 && p[0] == "ref").then(|| {
                        (
                            p[1].parse::<i64>().unwrap(),
                            p[2].parse::<f64>().unwrap(),
                            p[3].parse::<f64>().unwrap(),
                            p[4].parse::<usize>().unwrap(),
                        )
                    })
                })
                .collect::<Vec<_>>()
        });
        let start = Instant::now();
        // Ours: (monotonic us, bpm, phase) every 20 ms, and the times we forced a beat.
        let mut ours = vec![];
        let mut forced = vec![];
        let mut next_beat: Option<(i64, i64)> = None; // (monotonic us, beat number)
        while start.elapsed() < Duration::from_secs(11) {
            let (m0, now, m1) = (mono_us(), link.now(), mono_us());
            let mono = (m0 + m1) / 2;
            let el = start.elapsed().as_secs_f64();
            if el > 6.0 {
                // Lead like the CDJ output: 124 BPM, a beat every 60/124 s from 6 s on.
                let period = (60e6 / 124.0) as i64;
                let (t, n) = *next_beat.get_or_insert((mono, 0));
                if mono >= t {
                    let at = now - (mono - t);
                    let mut s = link.capture_session_state();
                    s.set_tempo(124.0, at);
                    s.force_beat_at_time(Beats::from_f64(n as f64), at, q);
                    link.commit_session_state(s);
                    forced.push((t, n));
                    next_beat = Some((t + period, n + 1));
                }
            }
            let s = link.capture_session_state();
            ours.push((
                mono,
                s.tempo(),
                s.phase_at_time(now, q).to_f64(),
                link.num_peers(),
            ));
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = child.wait();
        let theirs = lines.join().unwrap();
        assert!(theirs.len() > 100, "probe printed {} lines", theirs.len());
        // Their phase at a monotonic time, interpolated (no tempo or phase change in between).
        let phase_at = |t: i64| -> Option<(f64, f64)> {
            let i = theirs.iter().position(|r| r.0 > t)?;
            let (a, b) = (theirs.get(i.checked_sub(1)?)?, theirs[i]);
            let mut d = b.2 - a.2;
            if d < 0.0 {
                d += QUANTUM;
            }
            let p = a.2 + d * (t - a.0) as f64 / (b.0 - a.0) as f64;
            Some((p.rem_euclid(QUANTUM), a.1))
        };
        let wrap = |d: f64| (d + 2.0).rem_euclid(QUANTUM) - 2.0;
        // 1. Found each other.
        assert!(ours.iter().any(|r| r.3 >= 1), "Boothmate saw no peer");
        assert!(theirs.iter().any(|r| r.3 >= 1), "the probe saw no peer");
        // 2. Their tempo change reached us (between 4 and 6 s).
        let t4 = ours[0].0 + 4_000_000;
        let t6 = ours[0].0 + 5_900_000;
        let follow: Vec<_> = ours.iter().filter(|r| r.0 > t4 && r.0 < t6).collect();
        assert!(!follow.is_empty() && follow.iter().all(|r| (r.1 - 133.0).abs() < 0.01));
        // ... with the same phase.
        let mut worst: f64 = 0.0;
        for r in &follow {
            if let Some((p, bpm)) = phase_at(r.0) {
                worst = worst.max(wrap(r.2 - p).abs() * 60_000.0 / bpm);
            }
        }
        eprintln!("following: worst phase difference {worst:.3} ms");
        assert!(worst < 1.0, "phase differs by {worst} ms while following");
        // 3. Our forced beats reached them: at each forced beat (after the first two, while
        //    the change travels), their phase is the beat in the bar.
        let mut worst: f64 = 0.0;
        let mut n_checked = 0;
        for &(t, n) in forced.iter().skip(2) {
            if let Some((p, bpm)) = phase_at(t) {
                worst = worst.max(wrap(p - (n as f64).rem_euclid(QUANTUM)).abs() * 60_000.0 / bpm);
                n_checked += 1;
            }
        }
        eprintln!("leading: {n_checked} beats checked, worst {worst:.3} ms");
        assert!(n_checked >= 5, "only {n_checked} forced beats checked");
        assert!(worst < 1.0, "phase differs by {worst} ms while leading");
    }
}
