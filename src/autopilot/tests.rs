use super::*;
use crate::cdj::analysis::{Phrase, TrackData};
use crate::cdj::tracker::{Device, Track};

const BPM: f32 = 128.0;

/// Phrases as (kind, label, bars) from beat 1, like the simulator's tracks.
fn data(mood: &str, phrases: &[(&'static str, u32)], fill_last_bar: bool) -> Arc<TrackData> {
    let mut beat = 1;
    let mut out = vec![];
    for &(kind, bars) in phrases {
        let end = beat + bars * 4;
        out.push(Phrase {
            beat,
            end,
            label: kind.to_string(),
            kind,
            fill: fill_last_bar.then_some(end - 4),
        });
        beat = end;
    }
    Arc::new(TrackData {
        key: "t".into(),
        phrases: out,
        mood: Some(mood.into()),
        ..Default::default()
    })
}

/// The simulator's "Warehouse Lights": Intro, Up, Chorus, Down, Up, Chorus, Down, Chorus, Outro.
fn warehouse() -> Arc<TrackData> {
    data(
        "high",
        &[
            ("intro", 16),
            ("up", 16),
            ("chorus", 32),
            ("down", 16),
            ("up", 16),
            ("chorus", 32),
            ("down", 8),
            ("chorus", 24),
            ("outro", 16),
        ],
        false,
    )
}

struct Rig {
    st: AutopilotState,
    cdj: CdjState,
    e: Engine,
}

impl Rig {
    fn new(rules: AutoFile) -> Self {
        let mut cdj = CdjState {
            master: Some(1),
            ..Default::default()
        };
        cdj.devices.insert(
            1,
            Device {
                number: 1,
                playing: Some(true),
                bpm: Some(BPM),
                ..Default::default()
            },
        );
        Rig {
            st: AutopilotState {
                rules,
                looks: vec![
                    Look {
                        seq: 211,
                        name: "AP Sweep".into(),
                        cues: vec![1.0, 2.0, 3.0, 3.5, 4.0],
                    },
                    Look {
                        seq: 212,
                        name: "AP Ballyhoo".into(),
                        cues: vec![1.0, 2.0, 3.0, 4.0],
                    },
                    Look {
                        seq: 213,
                        name: "AP Haze".into(),
                        cues: vec![1.0, 2.0],
                    },
                ],
                palette: Some(Palette {
                    seq: 300,
                    name: "AP Palette".into(),
                    cues: vec![1.0, 2.0, 3.0],
                    names: vec!["Amber".into(), "Blue".into(), "Red".into()],
                }),
                supported: true,
                ..Default::default()
            },
            cdj,
            e: Engine::new(42),
        }
    }

    fn load(&mut self, id: u32, d: Option<Arc<TrackData>>) {
        let dev = self.cdj.devices.get_mut(&1).unwrap();
        dev.track = Some(Track {
            player: 1,
            slot: "usb".into(),
            slot_id: 3,
            id,
            kind: "rekordbox".into(),
            type_id: 1,
        });
        dev.data = d;
    }

    fn at(&mut self, beat: u32) -> Vec<Cmd> {
        let dev = self.cdj.devices.get_mut(&1).unwrap();
        dev.beat = Some(beat);
        dev.bar = Some((beat - 1) / 4 + 1);
        dev.beat_in_bar = Some(((beat - 1) % 4 + 1) as u8);
        self.e.step(&self.st, &self.cdj, beat as u64 * 469)
    }

    /// Plays beats `from..=to` and returns the commands with their beat.
    fn play(&mut self, from: u32, to: u32) -> Vec<(u32, Cmd)> {
        let mut out = vec![];
        for b in from..=to {
            for c in self.at(b) {
                out.push((b, c));
            }
        }
        out
    }
}

fn rules() -> AutoFile {
    AutoFile {
        on: true,
        rotation: Rotation::Order,
        ..Default::default()
    }
}

fn go(seq: u32, cue: f32, fade: f32) -> Cmd {
    Cmd::Go { seq, cue, fade }
}

#[test]
fn off_sends_nothing() {
    let mut r = Rig::new(AutoFile::default());
    r.load(101, Some(warehouse()));
    assert!(r.play(1, 200).is_empty());
    assert_eq!(r.e.view.state, "off");
}

#[test]
fn phrases_drive_levels_pre_roll_and_rotation() {
    let mut r = Rig::new(rules());
    r.load(101, Some(warehouse()));
    let f = Fades::default();
    let out = r.play(1, 400);
    // Start: first look at the intro level, first palette, both with the track fade.
    assert_eq!(out[0], (1, go(211, 1.0, f.track)));
    assert_eq!(out[1], (1, go(300, 1.0, f.track)));
    // Up (beat 65): level 3 in the same look (one phrase since the start).
    assert_eq!(out[2], (65, go(211, 3.0, f.up)));
    // Pre-roll 2 bars before the chorus (beat 129): cue 3.5, fading over the 8 beats.
    assert_eq!(out[3], (121, go(211, 3.5, 3.75)));
    // Chorus: second phrase of this look, so the next look starts, at the peak, as a hit.
    assert_eq!(
        out[4],
        (
            129,
            Cmd::Off {
                seq: 211,
                fade: 0.0
            }
        )
    );
    assert_eq!(out[5], (129, go(212, 4.0, 0.0)));
    // Down (beat 257): level 2 with the down fade, same look (one phrase).
    assert_eq!(out[6], (257, go(212, 2.0, f.down)));
    // Up (beat 321): rotation (2 phrases) to the next look that has level 3: 211.
    assert_eq!(
        out[7],
        (
            321,
            Cmd::Off {
                seq: 212,
                fade: f.up
            }
        )
    );
    assert_eq!(out[8], (321, go(211, 3.0, f.up)));
    // 212 has no pre-roll cue, 211 has: pre-roll before the second chorus (beat 385).
    assert_eq!(out[9], (377, go(211, 3.5, 3.75)));
    assert_eq!(out[10], (385, go(211, 4.0, 0.0)));
    assert_eq!(out.len(), 11);
    assert_eq!(r.e.view.look.as_deref(), Some("AP Sweep"));
    assert_eq!(r.e.view.palette.as_deref(), Some("Amber"));
    assert_eq!(r.e.view.level, Some(4));
    assert_eq!(r.e.view.state, "running");
}

#[test]
fn view_shows_phrase_and_next() {
    let mut r = Rig::new(rules());
    r.load(101, Some(warehouse()));
    r.play(1, 100);
    let v = &r.e.view;
    assert_eq!(v.phrase.as_deref(), Some("up"));
    assert_eq!(v.mood.as_deref(), Some("high"));
    assert_eq!(v.bar, Some(9));
    assert_eq!(v.bars, Some(16));
    assert_eq!(v.next[0].text, "chorus");
    assert_eq!(v.next[0].beats, 29);
    assert_eq!(v.next[0].level, Some(4));
    assert_eq!(v.next[1].text, "Pre-roll");
    assert_eq!(v.next[1].beats, 21);
}

#[test]
fn fill_in_starts_the_pre_roll_early() {
    let mut rules = rules();
    rules.pre_roll_bars = 1;
    let mut r = Rig::new(rules);
    // Every phrase has a fill-in on its last bar: with a 1-bar pre-roll nothing changes; make
    // the fill longer by hand.
    let mut d = (*warehouse()).clone();
    d.phrases[1].fill = Some(113); // 4 bars before the chorus at 129
    r.load(101, Some(Arc::new(d)));
    let out = r.play(1, 130);
    assert!(out.contains(&(113, go(211, 3.5, 7.5))), "{out:?}");
}

#[test]
fn missing_cues_fall_back_to_the_next_lower() {
    let l = Look {
        seq: 1,
        name: String::new(),
        cues: vec![1.0, 2.0, 3.5],
    };
    assert_eq!(l.cue_for(4), Some(2.0));
    assert_eq!(l.cue_for(1), Some(1.0));
    let l = Look {
        seq: 1,
        name: String::new(),
        cues: vec![3.0, 4.0],
    };
    assert_eq!(l.cue_for(1), Some(3.0), "nothing lower: the lowest cue");
    assert_eq!(
        Look {
            seq: 1,
            name: String::new(),
            cues: vec![]
        }
        .cue_for(2),
        None
    );
}

#[test]
fn only_looks_with_the_level_are_picked() {
    // 213 has no level 3 or 4: never started for an up or a chorus.
    let mut rules = rules();
    rules.rotate_every = 1;
    rules.hold_bars = 0;
    let mut r = Rig::new(rules);
    r.load(101, Some(warehouse()));
    for (b, c) in r.play(1, 1200) {
        if let Cmd::Go { seq: 213, cue, .. } = c {
            assert!(cue <= 2.0, "beat {b}: {c:?}");
        }
    }
}

#[test]
fn manual_input_pauses_until_the_next_phrase() {
    let mut r = Rig::new(rules());
    r.load(101, Some(warehouse()));
    r.play(1, 70);
    r.st.touch = Some(Touch {
        at: 70 * 469 + 1,
        what: "Fader 1 on executor 201".into(),
    });
    assert!(r.at(71).is_empty());
    assert_eq!(r.e.view.state, "paused");
    assert_eq!(
        r.e.view.pause.as_deref(),
        Some("Manual input: Fader 1 on executor 201")
    );
    // The pre-roll at 121 is skipped, the chorus at 129 resumes like it would have run.
    let out = r.play(72, 129);
    assert_eq!(out.first().map(|o| o.0), Some(129), "{out:?}");
    assert!(
        out.contains(&(
            129,
            Cmd::Off {
                seq: 211,
                fade: 0.0
            }
        )),
        "{out:?}"
    );
    assert!(out.contains(&(129, go(212, 4.0, 0.0))), "{out:?}");
    // Palette is sent again after the pause.
    assert!(out.contains(&(129, go(300, 1.0, 3.0))), "{out:?}");
    assert_eq!(r.e.view.state, "running");
}

#[test]
fn resume_after_8_bars_and_by_hand() {
    let mut rules = rules();
    rules.resume = Resume::Bars;
    let mut r = Rig::new(rules);
    r.load(101, Some(warehouse()));
    r.play(1, 10);
    r.st.touch = Some(Touch {
        at: 1,
        what: "x".into(),
    });
    // Older than what the engine saw at switch-on: ignored.
    assert!(r.at(11).is_empty());
    assert_eq!(r.e.view.state, "running");
    r.st.touch = Some(Touch {
        at: 11 * 469 + 5,
        what: "x".into(),
    });
    r.at(12);
    assert_eq!(r.e.view.state, "paused");
    assert!(r.play(13, 43).is_empty());
    assert_eq!(r.at(44), vec![go(211, 1.0, 3.0), go(300, 1.0, 3.0)]);

    r.st.rules.resume = Resume::Manual;
    r.st.touch = Some(Touch {
        at: 50 * 469,
        what: "x".into(),
    });
    assert!(r.play(45, 300).is_empty());
    assert_eq!(r.e.view.state, "paused");
    r.st.resume_now = true;
    assert!(!r.at(301).is_empty());
    assert_eq!(r.e.view.state, "running");
}

#[test]
fn jumps_relock_with_a_gentle_fade() {
    let mut r = Rig::new(rules());
    r.load(101, Some(warehouse()));
    r.play(1, 140); // in the first chorus, look 212 at cue 4
                    // The DJ jumps back into the intro.
    assert_eq!(r.at(20), vec![go(212, 1.0, 3.0)]);
    // A loop inside the intro: nothing new.
    assert!(r.at(10).is_empty());
    assert!(r.play(11, 20).is_empty());
}

#[test]
fn without_relock_a_jump_waits_for_the_next_phrase() {
    let mut rules = rules();
    rules.relock = false;
    let mut r = Rig::new(rules);
    r.load(101, Some(warehouse()));
    r.play(1, 140);
    assert!(r.play(20, 64).is_empty());
    // From the chorus (4) down to the up (3).
    assert_eq!(r.at(65), vec![go(212, 3.0, 4.0)]);
}

#[test]
fn track_change_brings_a_new_look_and_palette() {
    let mut r = Rig::new(rules());
    r.load(101, Some(warehouse()));
    r.play(1, 100);
    r.load(202, Some(warehouse()));
    let out = r.at(1);
    let t = Fades::default().track;
    assert_eq!(
        out,
        vec![
            Cmd::Off { seq: 211, fade: t },
            go(212, 1.0, t),
            go(300, 2.0, t)
        ]
    );
}

#[test]
fn bars_mode_rotates_every_block() {
    let mut rules = rules();
    rules.mode = Mode::Bars;
    rules.rotate_every = 1;
    rules.fixed_level = 3;
    rules.bars = 16;
    let mut r = Rig::new(rules);
    r.load(101, Some(warehouse()));
    let out = r.play(1, 200);
    let starts: Vec<(u32, u32)> = out
        .iter()
        .filter_map(|(b, c)| match c {
            Cmd::Go { seq, cue, .. } if *seq != 300 => {
                assert_eq!(*cue, 3.0);
                Some((*b, *seq))
            }
            _ => None,
        })
        .collect();
    // Haze (213) has no level 3: only 211 and 212 take turns, every 16 bars (64 beats).
    assert_eq!(starts, [(1, 211), (65, 212), (129, 211), (193, 212)]);
    assert_eq!(r.e.view.source.as_deref(), Some("bars"));
    assert_eq!(r.e.view.block, Some(4));
}

#[test]
fn hold_bars_delay_rotation() {
    let mut rules = rules();
    rules.mode = Mode::Bars;
    rules.rotate_every = 1;
    rules.bars = 4;
    rules.hold_bars = 8;
    let mut r = Rig::new(rules);
    r.load(101, None);
    r.cdj.devices.get_mut(&1).unwrap().meta = Some(crate::cdj::tracker::TrackMeta {
        state: "failed".into(),
        ..Default::default()
    });
    let starts: Vec<u32> = r
        .play(1, 100)
        .iter()
        .filter(|(_, c)| matches!(c, Cmd::Off { .. }))
        .map(|(b, _)| *b)
        .collect();
    assert_eq!(starts, [33, 65, 97], "every 8 bars, not every 4");
}

#[test]
fn tracks_without_analysis_use_bars_or_hold() {
    let no_data = |r: &mut Rig| {
        r.load(101, None);
        r.cdj.devices.get_mut(&1).unwrap().meta = Some(crate::cdj::tracker::TrackMeta {
            state: "none".into(),
            ..Default::default()
        });
    };
    let mut r = Rig::new(rules());
    no_data(&mut r);
    let out = r.play(1, 10);
    assert_eq!(out[0], (1, go(211, 3.0, 6.0)), "fixed level 3");
    assert_eq!(r.e.view.source.as_deref(), Some("bars"));
    assert!(r.e.view.note.is_some());

    let mut rules = rules();
    rules.no_analysis = NoAnalysis::Hold;
    let mut r = Rig::new(rules);
    no_data(&mut r);
    assert!(r.play(1, 200).is_empty());
    assert_eq!(r.e.view.source.as_deref(), Some("hold"));
}

#[test]
fn random_rotation_never_repeats() {
    let mut rules = rules();
    rules.rotation = Rotation::Random;
    rules.rotate_every = 1;
    rules.hold_bars = 0;
    let mut r = Rig::new(rules);
    let mut last = None;
    let mut seen = std::collections::BTreeSet::new();
    for id in 0..40 {
        r.load(1000 + id, Some(warehouse()));
        for (_, c) in r.play(1, 3) {
            if let Cmd::Go { seq, .. } = c {
                if seq != 300 {
                    assert_ne!(Some(seq), last);
                    last = Some(seq);
                    seen.insert(seq);
                }
            }
        }
    }
    assert_eq!(seen.len(), 3);
}

#[test]
fn no_looks_or_no_master_waits() {
    let mut r = Rig::new(rules());
    r.st.looks.clear();
    r.load(101, Some(warehouse()));
    assert!(r.play(1, 10).is_empty());
    assert!(r.e.view.note.as_deref().unwrap().contains("AP "));
    let mut r = Rig::new(rules());
    r.cdj.master = None;
    assert!(r.at(1).is_empty());
    assert_eq!(r.e.view.state, "waiting");
}

#[test]
fn levels_follow_the_mood() {
    let l = Levels::default();
    assert_eq!(l.level(Some("high"), "up"), 3);
    assert_eq!(l.level(Some("high"), "down"), 2);
    assert_eq!(l.level(Some("mid"), "verse"), 2);
    assert_eq!(l.level(Some("low"), "bridge"), 3);
    assert_eq!(l.level(Some("mid"), "chorus"), 4);
    assert_eq!(l.level(Some("mid"), "outro"), 1);
    let mut l = Levels::default();
    l.mid.insert("verse".into(), 3);
    assert_eq!(l.level(Some("mid"), "verse"), 3);
    assert_eq!(l.level(Some("low"), "verse"), 2);
}

#[test]
fn midi_key_learns_and_toggles() {
    use crate::midi::msg::{Input, MsgType};
    let mut st = crate::state::State::default();
    let input = |v| Input {
        addr: Addr {
            ty: MsgType::Note,
            channel: 1,
            number: 36,
        },
        value: v,
    };
    assert!(!on_midi(&mut st, "dev", &input(127)), "no key yet");
    st.autopilot.learning = true;
    assert!(on_midi(&mut st, "dev", &input(127)));
    assert!(!st.autopilot.learning);
    assert_eq!(st.autopilot.rules.key.as_ref().unwrap().midi.number, 36);
    assert!(on_midi(&mut st, "dev", &input(0)), "release is used up");
    assert!(!st.autopilot.rules.on);
    assert!(on_midi(&mut st, "dev", &input(127)));
    assert!(st.autopilot.rules.on);
    st.autopilot.view.state = "paused".into();
    assert!(on_midi(&mut st, "dev", &input(127)));
    assert!(st.autopilot.rules.on && st.autopilot.resume_now);
    st.autopilot.view.state = "running".into();
    assert!(on_midi(&mut st, "dev", &input(127)));
    assert!(!st.autopilot.rules.on);
    assert!(!on_midi(&mut st, "other", &input(127)));
}

#[test]
fn touches_on_ignored_executors_do_not_count() {
    let mut ap = AutopilotState::default();
    ap.rules.ignore = vec![201];
    ap.touched(Some(201), "x".into());
    assert!(ap.touch.is_none());
    ap.touched(Some(202), "y".into());
    assert_eq!(ap.touch.as_ref().unwrap().what, "y");
}

#[test]
fn scan_from_the_plugin() {
    let ev: crate::plugin::Event = serde_json::from_str(
        r#"{"ev":"ap_scan","looks":[{"seq":212,"name":"AP B","cues":[4,1,3.5]},{"seq":211,"name":"AP A","cues":[1]}],
            "palette":{"seq":300,"name":"AP Palette","cues":[1,2],"names":["Amber","Blue"]}}"#,
    )
    .unwrap();
    let crate::plugin::Event::ApScan(scan) = ev else {
        panic!()
    };
    let mut st = crate::state::State::default();
    on_scan(&mut st, scan);
    assert_eq!(st.autopilot.looks[0].seq, 211);
    assert_eq!(st.autopilot.looks[1].cues, vec![1.0, 3.5, 4.0]);
    assert!(st.autopilot.owns(300) && st.autopilot.owns(212) && !st.autopilot.owns(5));
    // An empty list comes as an object from Lua's json, or is left out.
    let ev: crate::plugin::Event = serde_json::from_str(r#"{"ev":"ap_scan"}"#).unwrap();
    assert_eq!(ev, crate::plugin::Event::ApScan(Scan::default()));
}

#[test]
fn commands_and_file() {
    assert_eq!(go(211, 3.5, 2.0).text(), "Goto Cue 3.5 Sequence 211 Fade 2");
    assert_eq!(
        Cmd::Off { seq: 9, fade: 0.25 }.text(),
        "Off Sequence 9 Fade 0.25"
    );
    assert_eq!(
        go(1, 4.0, 0.0).op(),
        serde_json::json!({"op":"ap_go","seq":1,"cue":4.0,"fade":0.0})
    );
    let f = AutoFile {
        key: Some(Key {
            device: "MIDICRAFT".into(),
            midi: Addr {
                ty: crate::midi::msg::MsgType::Note,
                channel: 1,
                number: 36,
            },
        }),
        ignore: vec![201],
        ..Default::default()
    };
    let text = toml::to_string(&f).unwrap();
    assert_eq!(toml::from_str::<AutoFile>(&text).unwrap(), f);
    // Missing keys take the defaults.
    let f: AutoFile = toml::from_str("on = true\n[fade]\nup = 2.0").unwrap();
    assert!(f.on);
    assert_eq!(f.fade.up, 2.0);
    assert_eq!(f.fade.down, 4.0);
    assert_eq!(f.levels.high["chorus"], 4);
}

#[test]
fn waits_for_track_data_before_falling_back() {
    let mut r = Rig::new(rules());
    r.load(101, None);
    // Track loaded, no metadata yet: wait rather than start in fixed bars.
    assert!(r.at(1).is_empty());
    assert_eq!(r.e.view.source.as_deref(), Some("hold"));
    r.cdj.devices.get_mut(&1).unwrap().data = Some(warehouse());
    assert_eq!(r.at(2)[0], go(211, 1.0, 6.0));
    // Data never comes: fixed bars after a few seconds (469 ms per beat in the rig).
    let mut r = Rig::new(rules());
    r.load(101, None);
    assert!(r.at(1).is_empty());
    assert!(r.play(2, 10).is_empty());
    assert_eq!(r.at(12)[0], go(211, 3.0, 6.0));
}

#[test]
fn a_picked_palette_stays_over_track_changes() {
    let mut r = Rig::new(rules());
    r.load(101, Some(warehouse()));
    r.play(1, 100);
    // The autopilot's own palette cue (1) coming back over OSC is not a pick.
    r.st.palette_cue = r.e.palette_cue;
    r.st.palette_key("Goto", 1, "AP Palette;1 Amber");
    assert_eq!(r.st.palette_lock, None);
    // Cue 3 called in grandMA3: locked, nothing re-sent.
    r.st.palette_key("Goto", 1, "AP Palette;3 Red");
    assert_eq!(r.st.palette_lock, Some(3.0));
    assert!(r
        .at(101)
        .iter()
        .all(|c| !matches!(c, Cmd::Go { seq: 300, .. })));
    assert_eq!(r.e.view.palette.as_deref(), Some("Red"));
    r.load(202, Some(warehouse()));
    let out = r.at(1);
    assert!(out.iter().any(|c| matches!(c, Cmd::Go { seq: 212, .. })));
    assert!(out.iter().all(|c| !matches!(c, Cmd::Go { seq: 300, .. })));
    // Releases and pressed keys without a cue change nothing else.
    r.st.palette_key("Go+", 0, "AP Palette;2 Blue");
    assert_eq!(r.st.palette_lock, Some(3.0));
    r.st.palette_key("Off", 1, "AP Palette");
    assert_eq!(r.st.palette_lock, None);
    r.load(303, Some(warehouse()));
    let out = r.at(1);
    assert!(out.iter().any(|c| matches!(c, Cmd::Go { seq: 300, .. })));
}

#[test]
fn palette_cue_from_osc_text() {
    assert_eq!(palette_cue_of("AP Palette;2 Blue"), Some(2.0));
    assert_eq!(palette_cue_of("AP Palette;3.5"), Some(3.5));
    assert_eq!(palette_cue_of("AP Palette"), None);
    assert_eq!(palette_cue_of("AP Palette;Blue"), None);
}

#[test]
fn a_picked_look_stays_until_released() {
    let mut r = Rig::new(rules());
    r.load(101, Some(warehouse()));
    r.play(1, 40);
    let first = r.e.look.unwrap();
    let other = [211, 212].into_iter().find(|s| *s != first).unwrap();
    let rot = Fades::default().rotate;
    // Picked in the web UI: the old look goes, the new one starts at the current level.
    r.st.look_lock = Some(other);
    let out = r.at(41);
    let cue = r.e.cue.unwrap();
    assert_eq!(
        out,
        vec![
            Cmd::Off {
                seq: first,
                fade: rot
            },
            go(other, cue, rot)
        ]
    );
    // No rotation over many phrases, and a track change keeps it.
    let out = r.play(42, 600);
    assert!(out
        .iter()
        .all(|(_, c)| matches!(c, Cmd::Go { seq, .. } if *seq == other || *seq == 300)));
    r.load(202, Some(warehouse()));
    let out = r.at(1);
    assert!(out.iter().all(|c| !matches!(c, Cmd::Off { .. })));
    assert!(out
        .iter()
        .any(|c| matches!(c, Cmd::Go { seq, .. } if *seq == other)));

    // grandMA3: the running look echoed back is no pick, another look is.
    r.st.look_cur = r.e.look;
    r.st.look_key(other, "Goto", 1);
    assert_eq!(r.st.look_lock, Some(other));
    r.st.look_key(213, "Go+", 1);
    assert_eq!(r.st.look_lock, Some(213));
    r.at(2);
    assert_eq!(r.e.look, Some(213));

    // Switched off in grandMA3: released, and the autopilot moves on to another look.
    r.st.look_cur = r.e.look;
    r.st.look_key(213, "Off", 1);
    assert_eq!(r.st.look_lock, None);
    let out = r.at(3);
    assert!(out.iter().any(
        |c| matches!(c, Cmd::Go { seq, fade, .. } if *seq != 213 && *seq != 300 && *fade == rot)
    ));
    assert_ne!(r.e.look, Some(213));
}

#[test]
fn look_off_releases_only_the_picked_look() {
    let mut r = Rig::new(rules());
    r.st.look_lock = Some(212);
    r.st.look_cur = Some(212);
    // The autopilot's own Off of the old look keeps the pick.
    r.st.look_key(211, "Off", 1);
    assert_eq!(r.st.look_lock, Some(212));
    assert_eq!(r.st.look_off, 0);
    r.st.look_key(212, "Off", 1);
    assert_eq!(r.st.look_lock, None);
    assert!(r.st.look_off > 0);
    // Autopilot off (nothing runs): Off of the picked look still releases it.
    r.st.look_lock = Some(213);
    r.st.look_key(213, "Off", 1);
    assert_eq!(r.st.look_lock, None);
    // Unknown sequences are ignored.
    r.st.look_key(999, "Go+", 1);
    assert_eq!(r.st.look_lock, None);
}
