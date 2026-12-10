//! Autopilot: the lighting follows the song while nobody is at the desk.
//!
//! The rekordbox phrases of the followed player (or fixed blocks of bars without them) give an
//! energy level from 1 (calm) to 4 (peak). Looks are grandMA3 sequences whose name starts with
//! a prefix (`AP ` by default); their cues 1-4 are the energy levels, an optional cue 3.5 is
//! the pre-roll into a peak. A missing cue falls back to the next lower one.
//!
//! - Level change: `Goto` the level's cue in the running look, with the fade for up, down or
//!   into the peak. The fade time is sent with the command, so the cue times are not used.
//! - Look rotation: every n phrases (or blocks) and on track change, the running look goes off
//!   and the next look starts at the current level.
//! - Palette: an optional sequence (`AP Palette`) with one cue per colour palette; the next cue
//!   is called on every track change. Looks then carry no colour of their own.
//! - Manual input (a mapped MIDI control or an executor moved in grandMA3) pauses the
//!   autopilot; it resumes at the next phrase, after 8 bars or only by hand.
//! - A jump or loop on the player re-locks to the new position with a gentle fade.
//!
//! Commands go through the Lua plugin (`{"op":"ap_go"}`, `{"op":"ap_off"}`), which also reads
//! the look sequences (`{"op":"ap_scan"}`) and creates new ones (`{"op":"ap_create"}`).
//! Settings live in `autopilot.toml` in the data folder.

use crate::cdj::analysis::TrackData;
use crate::cdj::tracker::{CdjState, Device};
use crate::midi::msg::Addr;
use crate::App;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Cue number of the pre-roll in a look sequence.
pub const PRE_ROLL_CUE: f32 = 3.5;
/// The plugin version with the autopilot messages.
pub const PLUGIN: &str = "0.7.1";
/// A beat further away than this from the last one is a jump (status packets come about five
/// times a second, so even at 200 BPM the beat moves by one or two between them).
const JUMP_BEATS: u32 = 8;
/// How long a newly loaded track may go without track data before it counts as having none (ms).
const LOAD_WAIT_MS: u64 = 5_000;
/// Beats a "resume after 8 bars" pause waits since the last touch.
const RESUME_BEATS: u32 = 32;
/// Name of the autopilot key's LED in the per-device feedback cache.
pub const KEY_LED: &str = "\u{0}autopilot";
/// Most recent commands shown in the web UI.
const HISTORY: usize = 8;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// rekordbox phrases decide the energy level.
    #[default]
    Phrase,
    /// Fixed blocks of bars at one energy level.
    Bars,
}

/// What phrase mode does with a track that has no phrase analysis.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoAnalysis {
    /// Fixed blocks of bars, like bars mode.
    #[default]
    Bars,
    /// Keep the current look and cue.
    Hold,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Rotation {
    /// Random, never the same look twice in a row.
    #[default]
    Random,
    /// In order of the sequence numbers.
    Order,
}

/// When a pause after manual input ends.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Resume {
    /// At the start of the next phrase (or block).
    #[default]
    Phrase,
    /// After 8 bars without manual input.
    Bars,
    /// Only with the switch or the MIDI key.
    Manual,
}

/// Fade times in seconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Fades {
    /// To a higher level (not the peak).
    pub up: f32,
    pub down: f32,
    /// Into level 4 (the chorus): 0 = a hit on the downbeat.
    pub peak: f32,
    /// Next look at the same level, and re-locks after a jump or pause.
    pub rotate: f32,
    /// Track change: new look and palette.
    pub track: f32,
}

impl Default for Fades {
    fn default() -> Self {
        Fades {
            up: 1.5,
            down: 4.0,
            peak: 0.0,
            rotate: 3.0,
            track: 6.0,
        }
    }
}

/// Energy level per phrase kind, for each rekordbox mood.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Levels {
    pub high: BTreeMap<String, u8>,
    pub mid: BTreeMap<String, u8>,
    pub low: BTreeMap<String, u8>,
}

fn level_map(pairs: &[(&str, u8)]) -> BTreeMap<String, u8> {
    pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
}

impl Default for Levels {
    fn default() -> Self {
        let mid = level_map(&[
            ("intro", 1),
            ("verse", 2),
            ("bridge", 3),
            ("chorus", 4),
            ("outro", 1),
        ]);
        Levels {
            high: level_map(&[
                ("intro", 1),
                ("up", 3),
                ("down", 2),
                ("chorus", 4),
                ("outro", 1),
            ]),
            low: mid.clone(),
            mid,
        }
    }
}

impl Levels {
    /// Level of a phrase kind in a mood; unknown kinds are level 2.
    pub fn level(&self, mood: Option<&str>, kind: &str) -> u8 {
        let map = match mood {
            Some("mid") => &self.mid,
            Some("low") => &self.low,
            _ => &self.high,
        };
        map.get(kind)
            .copied()
            .or_else(|| default_level(kind))
            .unwrap_or(2)
            .clamp(1, 4)
    }
}

fn default_level(kind: &str) -> Option<u8> {
    Some(match kind {
        "intro" | "outro" => 1,
        "verse" | "down" => 2,
        "up" | "bridge" => 3,
        "chorus" => 4,
        _ => return None,
    })
}

/// The MIDI key that switches the autopilot on and off.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Key {
    /// Device id (profile id or port name), as in the mappings.
    pub device: String,
    pub midi: Addr,
}

/// `autopilot.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoFile {
    pub on: bool,
    pub mode: Mode,
    /// Player to follow; absent = the tempo master.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub player: Option<u8>,
    pub no_analysis: NoAnalysis,
    /// Block length in bars for bars mode (and tracks without analysis).
    pub bars: u32,
    /// Energy level in bars mode.
    pub fixed_level: u8,
    /// Sequences whose name starts with this are looks.
    pub prefix: String,
    /// Name of the palette sequence.
    pub palette: String,
    /// Call the next palette cue on every track change.
    pub palette_on: bool,
    pub rotation: Rotation,
    /// New look every n phrases (or blocks); 0 = only on level changes and track changes.
    pub rotate_every: u32,
    /// A look runs at least this many bars before the next rotation.
    pub hold_bars: u32,
    /// Bars before a peak phrase that run the pre-roll cue; 0 = no pre-roll.
    pub pre_roll_bars: u32,
    /// A fill-in before a peak phrase starts the pre-roll too.
    pub fill_pre_roll: bool,
    /// Pause when a mapped control or an executor in grandMA3 is moved.
    pub pause_on_manual: bool,
    pub resume: Resume,
    /// Executors that never count as manual input (speed masters, ...).
    pub ignore: Vec<u32>,
    /// Re-lock at once after a jump or loop; off = wait for the next phrase.
    pub relock: bool,
    pub fade: Fades,
    pub levels: Levels,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<Key>,
}

impl Default for AutoFile {
    fn default() -> Self {
        AutoFile {
            on: false,
            mode: Mode::Phrase,
            player: None,
            no_analysis: NoAnalysis::Bars,
            bars: 32,
            fixed_level: 3,
            prefix: "AP ".into(),
            palette: "AP Palette".into(),
            palette_on: true,
            rotation: Rotation::Random,
            rotate_every: 2,
            hold_bars: 8,
            pre_roll_bars: 2,
            fill_pre_roll: true,
            pause_on_manual: true,
            resume: Resume::Phrase,
            ignore: vec![],
            relock: true,
            fade: Fades::default(),
            levels: Levels::default(),
            key: None,
        }
    }
}

/// A look sequence in grandMA3, as the plugin reads it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Look {
    pub seq: u32,
    #[serde(default)]
    pub name: String,
    /// Cue numbers (1, 2, 3, 3.5, 4, ...).
    #[serde(default)]
    pub cues: Vec<f32>,
}

impl Look {
    /// The cue for an energy level: the level's own cue, else the next lower one, else the
    /// lowest cue there is.
    pub fn cue_for(&self, level: u8) -> Option<f32> {
        let whole = |c: &&f32| c.fract() == 0.0 && **c >= 1.0;
        self.cues
            .iter()
            .filter(whole)
            .filter(|c| **c <= level as f32)
            .copied()
            .fold(None, |a: Option<f32>, c| Some(a.map_or(c, |a| a.max(c))))
            .or_else(|| {
                self.cues
                    .iter()
                    .filter(whole)
                    .copied()
                    .fold(None, |a: Option<f32>, c| Some(a.map_or(c, |a| a.min(c))))
            })
    }

    pub fn has_level(&self, level: u8) -> bool {
        self.cues.contains(&(level as f32))
    }

    pub fn has(&self, cue: f32) -> bool {
        self.cues.iter().any(|c| (c - cue).abs() < 0.001)
    }
}

/// What the autopilot sends to grandMA3.
#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    Go { seq: u32, cue: f32, fade: f32 },
    Off { seq: u32, fade: f32 },
}

impl Cmd {
    pub fn op(&self) -> serde_json::Value {
        match *self {
            Cmd::Go { seq, cue, fade } => {
                serde_json::json!({ "op": "ap_go", "seq": seq, "cue": cue, "fade": fade })
            }
            Cmd::Off { seq, fade } => {
                serde_json::json!({ "op": "ap_off", "seq": seq, "fade": fade })
            }
        }
    }

    /// As the command line shows it.
    pub fn text(&self) -> String {
        match *self {
            Cmd::Go { seq, cue, fade } => {
                format!("Goto Cue {} Sequence {seq} Fade {}", num(cue), num(fade))
            }
            Cmd::Off { seq, fade } => format!("Off Sequence {seq} Fade {}", num(fade)),
        }
    }
}

/// A number without trailing zeros: 3, 3.5, 1.25.
pub fn num(v: f32) -> String {
    let s = format!("{:.2}", v);
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Manual input seen by MIDI or OSC.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Touch {
    pub at: u64,
    pub what: String,
}

/// What the engine is doing now, for the web UI.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct View {
    /// running, paused, waiting, off.
    pub state: String,
    pub note: Option<String>,
    pub player: Option<u8>,
    /// phrase, bars, hold.
    pub source: Option<String>,
    pub mood: Option<String>,
    pub phrase: Option<String>,
    pub kind: Option<String>,
    /// Bar in the phrase or block, and its length in bars.
    pub bar: Option<u32>,
    pub bars: Option<u32>,
    pub block: Option<u32>,
    pub level: Option<u8>,
    pub pre_roll: bool,
    pub look: Option<String>,
    pub seq: Option<u32>,
    pub cue: Option<f32>,
    pub palette: Option<String>,
    pub next: Vec<Next>,
    pub pause: Option<String>,
    pub track: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Next {
    pub text: String,
    pub beats: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<u8>,
}

/// The palette sequence: cue numbers and names.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Palette {
    pub seq: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub cues: Vec<f32>,
    #[serde(default)]
    pub names: Vec<String>,
}

/// Shared with the web UI.
#[derive(Debug, Clone, Default, Serialize)]
pub struct AutopilotState {
    pub rules: AutoFile,
    pub looks: Vec<Look>,
    pub palette: Option<Palette>,
    /// Palette cue picked by hand (in grandMA3 or the web UI): kept on track changes until
    /// released.
    pub palette_lock: Option<f32>,
    /// Palette cue the autopilot called last, so its own command is not taken for a pick.
    #[serde(skip)]
    pub palette_cue: Option<f32>,
    /// Look picked by hand (in grandMA3 or the web UI): the levels go on in it, but it does
    /// not rotate until released.
    pub look_lock: Option<u32>,
    /// Look the autopilot runs, so its own commands are not taken for a pick.
    #[serde(skip)]
    pub look_cur: Option<u32>,
    /// When the running look was switched off in grandMA3 (ms): rotate to another one.
    #[serde(skip)]
    pub look_off: u64,
    /// When the plugin last read the sequences (ms), none = never.
    pub scanned: Option<u64>,
    pub view: View,
    /// Recent commands, newest last: (ms, text).
    pub history: Vec<(u64, String)>,
    /// The plugin cannot do this yet.
    pub supported: bool,
    /// Waiting for a MIDI key press to learn.
    pub learning: bool,
    pub touch: Option<Touch>,
    /// Asked by the switch or MIDI key: end a pause now.
    #[serde(skip)]
    pub resume_now: bool,
    pub error: Option<String>,
}

impl AutopilotState {
    /// Manual input: a mapped MIDI control moved executor `exec`, or grandMA3 changed it.
    pub fn touched(&mut self, exec: Option<u32>, what: String) {
        if exec.is_some_and(|e| self.rules.ignore.contains(&e)) {
            return;
        }
        self.touch = Some(Touch {
            at: crate::state::now_ms(),
            what,
        });
    }

    /// The palette sequence changed in grandMA3: a cue other than the autopilot's own is a
    /// pick and locks it, switching the sequence off releases the lock.
    pub fn palette_key(&mut self, action: &str, state: i32, text: &str) {
        let Some(p) = self.palette.as_ref() else {
            return;
        };
        if action == "Off" {
            if self.palette_lock.take().is_some() {
                crate::log::info("autopilot: palette released in grandMA3");
            }
            return;
        }
        if state == 0 || !crate::state::key_starts(action) {
            return;
        }
        let Some(cue) = palette_cue_of(text).filter(|c| p.cues.contains(c)) else {
            return;
        };
        if Some(cue) != self.palette_cue && self.palette_lock != Some(cue) {
            crate::log::info(&format!(
                "autopilot: palette cue {} picked in grandMA3",
                num(cue)
            ));
            self.palette_lock = Some(cue);
        }
    }

    /// A look sequence changed in grandMA3: starting a look other than the running one picks
    /// and keeps it, switching the running look off releases it and rotates.
    pub fn look_key(&mut self, seq: u32, action: &str, state: i32) {
        if !self.looks.iter().any(|l| l.seq == seq) {
            return;
        }
        if action == "Off" {
            if Some(seq) == self.look_cur {
                if self.look_lock.take().is_some() {
                    crate::log::info(&format!("autopilot: look {seq} released in grandMA3"));
                }
                self.look_off = crate::state::now_ms();
            } else if self.look_lock == Some(seq) {
                self.look_lock = None;
            }
            return;
        }
        if state == 0 || !crate::state::key_starts(action) {
            return;
        }
        if Some(seq) != self.look_cur && self.look_lock != Some(seq) {
            crate::log::info(&format!("autopilot: look {seq} picked in grandMA3"));
            self.look_lock = Some(seq);
        }
    }

    /// Whether `seq` is one of the autopilot's own sequences.
    pub fn owns(&self, seq: u32) -> bool {
        self.looks.iter().any(|l| l.seq == seq)
            || self.palette.as_ref().is_some_and(|p| p.seq == seq)
    }
}

/// Cue number from an OSC key text `"<seq name>;<cue no> <cue name>"`.
fn palette_cue_of(text: &str) -> Option<f32> {
    let (_, cue) = text.split_once(';')?;
    cue.split_whitespace().next()?.parse().ok()
}

/// Where the followed player is, reduced to what the autopilot needs.
#[derive(Debug, Clone, PartialEq)]
struct Pos {
    /// Segment: phrase index (-1 before the first) or block number.
    seg: i64,
    level: u8,
    pre_roll: bool,
    /// Beats left in the segment.
    left: u32,
}

#[derive(Debug, Clone)]
struct Pause {
    reason: String,
    beat: u32,
    seg: i64,
    touch: u64,
}

/// The pure part: rules, CDJ state and looks in, commands out.
pub struct Engine {
    rng: u64,
    pub look: Option<u32>,
    pub cue: Option<f32>,
    level: Option<u8>,
    pub palette_cue: Option<f32>,
    track: Option<(u8, u32)>,
    seg: Option<i64>,
    last_beat: Option<u32>,
    /// Segments since the running look started, and the beat it started on.
    segs: u32,
    look_beat: u32,
    /// Looks started, newest last (for random without repeats).
    recent: Vec<u32>,
    pause: Option<Pause>,
    seen_touch: u64,
    seen_look_off: u64,
    /// The next commands re-send everything (after a pause, reconnect or switching on).
    dirty: bool,
    was_on: bool,
    /// When the current track was first seen (ms), to wait a moment for its data.
    track_seen: u64,
    pending_track: Option<(u8, u32)>,
    /// A jump without re-lock: hold everything until the next phrase starts.
    frozen: bool,
    pub view: View,
}

impl Default for Engine {
    fn default() -> Self {
        Engine::new(crate::state::now_ms() | 1)
    }
}

/// Source player: the fixed one, else the tempo master.
fn source(cdj: &CdjState, player: Option<u8>) -> Option<u8> {
    player.or(cdj.master)
}

impl Engine {
    pub fn new(seed: u64) -> Self {
        Engine {
            rng: seed.max(1),
            look: None,
            cue: None,
            level: None,
            palette_cue: None,
            track: None,
            seg: None,
            last_beat: None,
            segs: 0,
            look_beat: 0,
            recent: vec![],
            pause: None,
            seen_touch: 0,
            seen_look_off: 0,
            dirty: true,
            was_on: false,
            frozen: false,
            track_seen: 0,
            pending_track: None,
            view: View::default(),
        }
    }

    fn random(&mut self, n: usize) -> usize {
        // xorshift64
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        (x % n as u64) as usize
    }

    /// Send everything again with the next step (plugin reconnected, looks changed).
    pub fn resync(&mut self) {
        self.dirty = true;
    }

    /// Where the player is in phrase mode, or `None` without phrases.
    fn phrase_pos(rules: &AutoFile, data: &TrackData, beat: u32, view: &mut View) -> Option<Pos> {
        let first = data.phrases.first()?;
        let mood = data.mood.as_deref();
        let lv = |kind: &str| rules.levels.level(mood, kind);
        view.mood = data.mood.clone();
        view.source = Some("phrase".into());
        let (seg, level, next, left, fill, bar, bars, label, kind) = match data.phrase_at(beat) {
            Some((i, p)) => {
                let next = data.phrases.get(i + 1);
                (
                    i as i64,
                    lv(p.kind),
                    next,
                    p.end - beat,
                    p.fill.filter(|&f| f <= p.end),
                    (beat - p.beat) / 4 + 1,
                    (p.end - p.beat).div_ceil(4),
                    p.label.clone(),
                    p.kind,
                )
            }
            None if beat < first.beat => (
                -1,
                lv("intro"),
                Some(first),
                first.beat - beat,
                None,
                0,
                0,
                "Before the first phrase".to_string(),
                "intro",
            ),
            None => {
                let last = data.phrases.last()?;
                (
                    data.phrases.len() as i64,
                    lv(last.kind),
                    None,
                    0,
                    None,
                    0,
                    0,
                    "End".to_string(),
                    last.kind,
                )
            }
        };
        let next_level = next.map(|n| lv(n.kind));
        let mut pre_roll = false;
        let mut pre_start = None;
        if rules.pre_roll_bars > 0 && next_level == Some(4) && level < 4 {
            let mut start = (beat + left).saturating_sub(rules.pre_roll_bars * 4);
            if rules.fill_pre_roll {
                if let Some(f) = fill {
                    start = start.min(f);
                }
            }
            pre_roll = beat >= start;
            pre_start = Some(start);
        }
        view.phrase = Some(label);
        view.kind = Some(kind.to_string());
        view.bar = (bar > 0).then_some(bar);
        view.bars = (bars > 0).then_some(bars);
        if let Some(n) = next {
            view.next.push(Next {
                text: n.label.clone(),
                beats: left,
                level: next_level,
            });
        }
        if let Some(s) = pre_start.filter(|s| *s > beat) {
            view.next.push(Next {
                text: "Pre-roll".into(),
                beats: s - beat,
                level: None,
            });
        }
        Some(Pos {
            seg,
            level,
            pre_roll,
            left,
        })
    }

    fn bars_pos(rules: &AutoFile, d: &Device, view: &mut View) -> Option<Pos> {
        let bar = d.bar?;
        let len = rules.bars.max(1);
        let block = (bar - 1) / len;
        let in_block = (bar - 1) % len;
        let bb = d.beat_in_bar.unwrap_or(1).clamp(1, 4) as u32;
        let left = (len - in_block) * 4 - (bb - 1);
        view.source = Some("bars".into());
        view.block = Some(block + 1);
        view.bar = Some(in_block + 1);
        view.bars = Some(len);
        view.next.push(Next {
            text: "Next look".into(),
            beats: left,
            level: None,
        });
        Some(Pos {
            seg: block as i64,
            level: rules.fixed_level.clamp(1, 4),
            pre_roll: false,
            left,
        })
    }

    fn pick_look(&mut self, rules: &AutoFile, looks: &[Look], level: u8) -> Option<u32> {
        if looks.is_empty() {
            return None;
        }
        let with: Vec<&Look> = looks.iter().filter(|l| l.has_level(level)).collect();
        let pool: Vec<&Look> = if with.is_empty() {
            looks.iter().collect()
        } else {
            with
        };
        let current = self.look;
        match rules.rotation {
            Rotation::Order => {
                // The next look after the current one (by sequence number) that has the level.
                let mut sorted = pool.clone();
                sorted.sort_by_key(|l| l.seq);
                let after = current.unwrap_or(0);
                sorted
                    .iter()
                    .find(|l| l.seq > after)
                    .or(sorted.first())
                    .map(|l| l.seq)
            }
            Rotation::Random => {
                let fresh: Vec<&&Look> = pool
                    .iter()
                    .filter(|l| Some(l.seq) != current && !self.recent.ends_with(&[l.seq]))
                    .collect();
                if fresh.is_empty() {
                    return pool.first().map(|l| l.seq);
                }
                let i = self.random(fresh.len());
                Some(fresh[i].seq)
            }
        }
    }

    fn pick_palette(&mut self, rules: &AutoFile, p: &Palette) -> Option<f32> {
        if p.cues.is_empty() {
            return None;
        }
        match rules.rotation {
            Rotation::Order => {
                let cur = self.palette_cue.unwrap_or(f32::MIN);
                p.cues
                    .iter()
                    .copied()
                    .filter(|c| *c > cur)
                    .fold(None, |a: Option<f32>, c| Some(a.map_or(c, |a| a.min(c))))
                    .or(p.cues.first().copied())
            }
            Rotation::Random => {
                let rest: Vec<f32> = p
                    .cues
                    .iter()
                    .copied()
                    .filter(|c| Some(*c) != self.palette_cue)
                    .collect();
                if rest.is_empty() {
                    return p.cues.first().copied();
                }
                let i = self.random(rest.len());
                Some(rest[i])
            }
        }
    }

    pub fn step(&mut self, st: &AutopilotState, cdj: &CdjState, now: u64) -> Vec<Cmd> {
        let rules = &st.rules;
        let mut view = View::default();
        let out = self.step_inner(st, cdj, now, &mut view);
        view.look = self
            .look
            .and_then(|s| st.looks.iter().find(|l| l.seq == s))
            .map(|l| l.name.clone());
        view.seq = self.look;
        view.cue = self.cue;
        view.palette = st.palette.as_ref().and_then(|p| {
            let c = self.palette_cue?;
            let i = p.cues.iter().position(|x| *x == c)?;
            Some(
                p.names
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| format!("Cue {}", num(c))),
            )
        });
        view.pause = self.pause.as_ref().map(|p| p.reason.clone());
        if !rules.on {
            view.state = "off".into();
        } else if self.pause.is_some() {
            view.state = "paused".into();
        } else if view.state.is_empty() {
            view.state = "running".into();
        }
        self.view = view;
        out
    }

    fn step_inner(
        &mut self,
        st: &AutopilotState,
        cdj: &CdjState,
        now: u64,
        view: &mut View,
    ) -> Vec<Cmd> {
        let rules = &st.rules;
        // A palette picked by hand is already running in grandMA3.
        if let Some(c) = st.palette_lock {
            if st.palette.as_ref().is_some_and(|p| p.cues.contains(&c)) {
                self.palette_cue = Some(c);
            }
        }
        if !rules.on {
            // Off: grandMA3 keeps what runs; switching on again sends everything.
            self.was_on = false;
            self.pause = None;
            return vec![];
        }
        if !self.was_on {
            self.was_on = true;
            self.dirty = true;
            self.seg = None;
            // Manual input from before switching on does not count.
            self.seen_touch = st.touch.as_ref().map_or(now, |t| t.at.max(now));
        }
        let Some(src) = source(cdj, rules.player) else {
            view.state = "waiting".into();
            view.note = Some("No tempo master on DJ Link.".into());
            return vec![];
        };
        view.player = Some(src);
        let Some(d) = cdj.devices.get(&src) else {
            view.state = "waiting".into();
            view.note = Some(format!("Player {src} is not on the network."));
            return vec![];
        };
        view.track = d.meta.as_ref().and_then(|m| {
            m.title.clone().map(|t| match &m.artist {
                Some(a) => format!("{t} · {a}"),
                None => t,
            })
        });
        let Some(beat) = d.beat else {
            view.state = "waiting".into();
            view.note = Some(format!("Player {src} sends no beat position."));
            return vec![];
        };
        let track = d.track.as_ref().map(|t| (src, t.id));
        if track.is_some() && track != self.track && self.pending_track != track {
            self.pending_track = track;
            self.track_seen = now;
        }

        // Where are we: phrases, blocks of bars, or hold.
        // A loaded track whose data has not come yet: wait for it rather than start with
        // fixed bars and jump to the phrases a moment later.
        let loading = match &d.meta {
            Some(m) => m.state == "loading",
            None => {
                d.track.is_some()
                    && d.data.is_none()
                    && now.saturating_sub(self.track_seen) < LOAD_WAIT_MS
            }
        };
        let pos = match rules.mode {
            Mode::Bars => Self::bars_pos(rules, d, view),
            Mode::Phrase => match d.data.as_ref().filter(|t| !t.phrases.is_empty()) {
                Some(data) => Self::phrase_pos(rules, data, beat, view),
                None if loading => {
                    view.source = Some("hold".into());
                    view.note = Some("Loading the track's phrases…".into());
                    None
                }
                None => match rules.no_analysis {
                    NoAnalysis::Bars => {
                        let p = Self::bars_pos(rules, d, view);
                        view.note = Some("No phrase analysis: fixed bars.".into());
                        p
                    }
                    NoAnalysis::Hold => {
                        view.source = Some("hold".into());
                        view.note = Some("No phrase analysis: holding the look.".into());
                        None
                    }
                },
            },
        };
        let Some(pos) = pos else {
            self.last_beat = Some(beat);
            return vec![];
        };
        view.level = Some(pos.level);
        view.pre_roll = pos.pre_roll;

        // Jumps and loops.
        let jumped = self
            .last_beat
            .is_some_and(|b| beat < b || beat > b + JUMP_BEATS);
        self.last_beat = Some(beat);
        let track_change = track.is_some() && track != self.track;
        if track_change {
            self.track = track;
        }
        let new_seg = self.seg != Some(pos.seg);
        let natural = new_seg && !jumped && self.seg.is_some();
        if jumped && !rules.relock && !track_change && !self.dirty {
            // Wait for the next phrase: remember where we are, change nothing.
            self.seg = Some(pos.seg);
            self.frozen = true;
            return vec![];
        }
        if self.frozen {
            if !natural {
                return vec![];
            }
            self.frozen = false;
        }
        if new_seg {
            self.seg = Some(pos.seg);
            if natural {
                self.segs += 1;
            }
        }

        // Manual input pauses.
        if let Some(t) = &st.touch {
            if t.at > self.seen_touch {
                self.seen_touch = t.at;
                if rules.pause_on_manual {
                    self.pause = Some(Pause {
                        reason: format!("Manual input: {}", t.what),
                        beat,
                        seg: pos.seg,
                        touch: t.at,
                    });
                }
            }
        }
        if let Some(p) = &self.pause {
            let over = st.resume_now
                || match rules.resume {
                    Resume::Phrase => pos.seg != p.seg,
                    Resume::Bars => beat >= p.beat + RESUME_BEATS || beat < p.beat,
                    Resume::Manual => false,
                };
            let _ = p.touch;
            if over {
                self.pause = None;
                self.dirty = true;
            } else {
                return vec![];
            }
        }

        if st.looks.is_empty() {
            view.note = Some(format!(
                "No look sequences: name sequences \"{}…\" in grandMA3 or create one below.",
                rules.prefix
            ));
            return vec![];
        }
        let dirty = std::mem::take(&mut self.dirty);
        let look_gone = self
            .look
            .is_some_and(|s| !st.looks.iter().any(|l| l.seq == s));
        let level_change = self.level.is_some_and(|l| l != pos.level);
        let held =
            beat.saturating_sub(self.look_beat) >= rules.hold_bars * 4 || beat < self.look_beat;
        let locked = st
            .look_lock
            .filter(|s| st.looks.iter().any(|l| l.seq == *s));
        let off_in_ma = st.look_off > self.seen_look_off;
        self.seen_look_off = st.look_off;
        let picked = locked.is_some_and(|s| self.look != Some(s));
        let rotate = track_change
            || self.look.is_none()
            || look_gone
            || off_in_ma
            || (natural
                && held
                && if rules.rotate_every == 0 {
                    level_change
                } else {
                    self.segs >= rules.rotate_every
                });

        let mut out = vec![];
        let old_look = self.look;
        let old_level = self.level;
        if let Some(s) = locked {
            self.look = Some(s);
        } else if rotate {
            if let Some(next) = self.pick_look(rules, &st.looks, pos.level) {
                self.look = Some(next);
            }
        }
        let Some(look) = self.look.and_then(|s| st.looks.iter().find(|l| l.seq == s)) else {
            return out;
        };
        let level_cue = look.cue_for(pos.level);
        let cue = if pos.pre_roll && look.has(PRE_ROLL_CUE) {
            Some(PRE_ROLL_CUE)
        } else {
            level_cue
        };
        let Some(cue) = cue else {
            view.note = Some(format!("Sequence {} has no cues.", look.seq));
            return out;
        };
        let bpm = d.bpm.filter(|b| *b > 0.0).unwrap_or(120.0);
        let f = &rules.fade;
        let fade = if track_change {
            f.track
        } else if jumped || look_gone || picked || off_in_ma {
            f.rotate
        } else if cue == PRE_ROLL_CUE && self.cue != Some(PRE_ROLL_CUE) {
            // The pre-roll builds up over the beats left before the peak.
            ((pos.left as f32) * 60.0 / bpm * 100.0).round() / 100.0
        } else if pos.level == 4 && old_level != Some(4) {
            f.peak
        } else if old_level.is_some_and(|l| pos.level > l) {
            f.up
        } else if old_level.is_some_and(|l| pos.level < l) {
            f.down
        } else {
            // Same level: next look, or sent again after a pause.
            f.rotate
        };
        let look_changed = Some(look.seq) != old_look;
        if look_changed {
            if let Some(o) = old_look {
                out.push(Cmd::Off { seq: o, fade });
            }
            self.segs = 0;
            self.look_beat = beat;
            self.recent.push(look.seq);
            if self.recent.len() > 4 {
                self.recent.remove(0);
            }
        }
        if look_changed || dirty || self.cue != Some(cue) {
            out.push(Cmd::Go {
                seq: look.seq,
                cue,
                fade,
            });
        }
        self.cue = Some(cue);
        self.level = Some(pos.level);

        // Palette on track change.
        if rules.palette_on {
            if let Some(p) = st.palette.as_ref().filter(|p| !p.cues.is_empty()) {
                let locked = st.palette_lock.is_some_and(|c| p.cues.contains(&c));
                if !locked && (track_change || self.palette_cue.is_none()) {
                    if let Some(c) = self.pick_palette(rules, p) {
                        self.palette_cue = Some(c);
                        out.push(Cmd::Go {
                            seq: p.seq,
                            cue: c,
                            fade: f.track,
                        });
                    }
                } else if dirty {
                    if let Some(c) = self.palette_cue {
                        out.push(Cmd::Go {
                            seq: p.seq,
                            cue: c,
                            fade: f.rotate,
                        });
                    }
                }
            }
        }
        out
    }
}

pub fn path(dir: &Path) -> PathBuf {
    dir.join("autopilot.toml")
}

pub fn load(dir: &Path) -> AutoFile {
    let p = path(dir);
    let Ok(text) = std::fs::read_to_string(&p) else {
        return AutoFile::default();
    };
    toml::from_str(&text).unwrap_or_else(|e| {
        crate::log::warn(&format!("autopilot: {}: {e}", p.display()));
        AutoFile::default()
    })
}

pub fn save(dir: &Path, rules: &AutoFile) -> Result<(), String> {
    let text = toml::to_string(rules).map_err(|e| e.to_string())?;
    let text = format!(
        "# Autopilot, written by Boothmate. Looks are sequences named \"<prefix>…\" with cues\n\
         # 1-4 = energy levels (Calm, Groove, Build, Peak) and an optional cue 3.5 = pre-roll.\n\
         # Fade times in seconds. [levels.<mood>]: energy level per rekordbox phrase kind.\n\n{text}"
    );
    std::fs::write(path(dir), text).map_err(|e| e.to_string())
}

/// Asks the plugin to read the look and palette sequences.
pub fn request_scan(app: &App) {
    let st = app.state.lock().unwrap();
    if !st.autopilot.supported {
        return;
    }
    let op = serde_json::json!({
        "op": "ap_scan",
        "prefix": st.autopilot.rules.prefix,
        "palette": st.autopilot.rules.palette,
    });
    drop(st);
    let _ = app.plugin_ops.send(op.to_string());
}

/// The plugin's answer to `ap_scan`.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct Scan {
    #[serde(default)]
    pub looks: Vec<Look>,
    #[serde(default)]
    pub palette: Option<Palette>,
}

pub fn on_scan(st: &mut crate::state::State, mut scan: Scan) {
    scan.looks.sort_by_key(|l| l.seq);
    for l in &mut scan.looks {
        l.cues.sort_by(|a, b| a.total_cmp(b));
    }
    st.autopilot.looks = scan.looks;
    st.autopilot.palette = scan.palette.filter(|p| p.seq > 0);
    let ap = &mut st.autopilot;
    if let Some(s) = ap.look_lock {
        if !ap.looks.iter().any(|l| l.seq == s) {
            ap.look_lock = None;
        }
    }
    if let Some(c) = ap.palette_lock {
        if !ap.palette.as_ref().is_some_and(|p| p.cues.contains(&c)) {
            ap.palette_lock = None;
        }
    }
    st.autopilot.scanned = Some(crate::state::now_ms());
}

/// A palette picked in the web UI: calls it now (rotate fade) and keeps it on track changes.
/// `None` releases the lock; the next track change picks again.
pub fn pick_palette(app: &App, cue: Option<f32>) -> Result<(), String> {
    let mut op = None;
    app.update(|st| {
        let plugin = st.connections.plugin_connected;
        let ap = &mut st.autopilot;
        let Some(c) = cue else {
            ap.palette_lock = None;
            return;
        };
        let Some(p) = ap.palette.as_ref().filter(|p| p.cues.contains(&c)) else {
            ap.error = Some(format!("The palette has no cue {}.", num(c)));
            return;
        };
        if !plugin || !ap.supported {
            ap.error = Some(format!("Needs the grandMA3 plugin {PLUGIN} or later."));
            return;
        }
        let cmd = Cmd::Go {
            seq: p.seq,
            cue: c,
            fade: ap.rules.fade.rotate,
        };
        ap.error = None;
        ap.palette_lock = Some(c);
        // Its own command, not a pick in grandMA3.
        ap.palette_cue = Some(c);
        ap.history.push((crate::state::now_ms(), cmd.text()));
        let n = ap.history.len();
        if n > HISTORY {
            ap.history.drain(..n - HISTORY);
        }
        op = Some(cmd.op());
    });
    let err = app.state.lock().unwrap().autopilot.error.clone();
    match op {
        Some(op) => {
            let _ = app.plugin_ops.send(op.to_string());
            Ok(())
        }
        None if cue.is_none() => Ok(()),
        None => Err(err.unwrap_or_default()),
    }
}

/// A look picked in the web UI: the autopilot switches to it at the current level (rotate
/// fade) and keeps it. `None` releases it: the next rotation picks again.
pub fn pick_look(app: &App, seq: Option<u32>) -> Result<(), String> {
    let mut err = None;
    app.update(|st| {
        let ap = &mut st.autopilot;
        match seq {
            None => ap.look_lock = None,
            Some(s) if ap.looks.iter().any(|l| l.seq == s) => {
                ap.look_lock = Some(s);
                // A pick is an order: end a pause for manual input.
                ap.resume_now = true;
            }
            Some(s) => err = Some(format!("Sequence {s} is not a look.")),
        }
    });
    err.map_or(Ok(()), Err)
}

/// A MIDI input: the autopilot key, or a key to learn. True if it was used up.
pub fn on_midi(
    st: &mut crate::state::State,
    device: &str,
    input: &crate::midi::msg::Input,
) -> bool {
    let ap = &mut st.autopilot;
    if ap.learning {
        if input.value == 0 {
            return true;
        }
        ap.learning = false;
        ap.rules.key = Some(Key {
            device: device.to_string(),
            midi: input.addr,
        });
        return true;
    }
    let Some(k) = &ap.rules.key else {
        return false;
    };
    if k.device != device || k.midi != input.addr {
        return false;
    }
    if input.value > 0 {
        toggle(ap);
    }
    true
}

/// The switch and the MIDI key: off → on, paused → running, running → off.
pub fn toggle(ap: &mut AutopilotState) {
    if !ap.rules.on {
        ap.rules.on = true;
    } else if ap.view.state == "paused" {
        ap.resume_now = true;
    } else {
        ap.rules.on = false;
    }
}

pub async fn run(app: Arc<App>) {
    let rules = load(&app.dir);
    app.update(|st| st.autopilot.rules = rules);
    let mut rx = app.cdj_events.subscribe();
    let mut ticker = tokio::time::interval(std::time::Duration::from_millis(250));
    let mut engine = Engine::default();
    let mut connected = false;
    let mut saved = app.state.lock().unwrap().autopilot.rules.clone();
    loop {
        tokio::select! {
            r = rx.recv() => match r {
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return,
            },
            _ = ticker.tick() => {}
        }
        let now = crate::state::now_ms();
        let (outs, ok, view, rules) = {
            let mut st = app.state.lock().unwrap();
            let c = &st.connections;
            let ok = c.plugin_connected && !c.profile_fallback && st.autopilot.supported;
            if ok && !connected {
                engine.resync();
            }
            connected = ok;
            let outs = if ok {
                engine.step(&st.autopilot, &st.cdj, now)
            } else {
                vec![]
            };
            st.autopilot.palette_cue = engine.palette_cue;
            st.autopilot.look_cur = engine.look;
            st.autopilot.resume_now = false;
            (outs, ok, engine.view.clone(), st.autopilot.rules.clone())
        };
        if rules != saved {
            // Switched by the MIDI key, or a learned key: keep it.
            if let Err(e) = save(&app.dir, &rules) {
                crate::log::warn(&format!("autopilot: cannot save: {e}"));
            }
            saved = rules.clone();
        }
        let mut texts = vec![];
        for o in &outs {
            let _ = app.plugin_ops.send(o.op().to_string());
            crate::log::debug(&format!("autopilot: {}", o.text()));
            texts.push(o.text());
        }
        let view = {
            let st = app.state.lock().unwrap();
            if !ok && rules.on {
                let mut v = view;
                v.state = "waiting".into();
                v.note = Some(
                    if !st.autopilot.supported && st.connections.plugin_connected {
                        format!(
                        "Needs plugin {PLUGIN} or later: copy the new plugin in the grandMA3 tab and import it again."
                    )
                    } else {
                        "Waiting for the grandMA3 plugin: nothing is sent.".into()
                    },
                );
                v
            } else {
                view
            }
        };
        if texts.is_empty() && app.state.lock().unwrap().autopilot.view == view {
            continue;
        }
        app.update(|st| {
            let ap = &mut st.autopilot;
            ap.view = view;
            for t in texts {
                ap.history.push((now, t));
            }
            let n = ap.history.len();
            if n > HISTORY {
                ap.history.drain(..n - HISTORY);
            }
        });
    }
}

#[cfg(test)]
mod tests;
