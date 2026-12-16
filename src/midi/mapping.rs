//! Mappings from controls to executors, MIDI learn, and the feedback each control should show.
//! Pure logic on [`State`]; the MIDI runtime in `mod.rs` does the I/O.

use super::device::{Control, DeviceProfile, Feedback, Kind, Relative};
use super::msg::{Addr, Input, MsgType};
use crate::state::{OscEvent, Playback, State};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// grandMA3 keys (see `ma_keys`) on one controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceKeys {
    /// Its buttons blink and pick executors while a keyword waits.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// A MIDI value sent to the buttons instead of blinking (on RGB pads: the palette colour).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub led: Option<u16>,
}

fn yes() -> bool {
    true
}

impl Default for DeviceKeys {
    fn default() -> Self {
        DeviceKeys {
            enabled: true,
            led: None,
        }
    }
}

impl DeviceKeys {
    pub fn is_default(&self) -> bool {
        *self == DeviceKeys::default()
    }
}

/// Colour table entry for executors without an appearance colour.
pub const NO_COLOR: &str = "none";

/// One control mapped to one executor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mapping {
    /// Device profile id, or the MIDI port name for devices without a profile.
    pub device: String,
    pub control: String,
    pub kind: Kind,
    pub midi: Addr,
    #[serde(default, skip_serializing_if = "is_default")]
    pub relative: Relative,
    pub exec: u32,
    /// Fixed page; none = follow the current page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
    /// LED values set by hand (buttons); unset values keep the device's own.
    #[serde(default, skip_serializing_if = "LedValues::is_empty")]
    pub led: LedValues,
    /// Faders: pick up the grandMA3 value instead of jumping to the controller's position. The
    /// fader only takes over once it reaches or crosses the value grandMA3 has.
    #[serde(default, skip_serializing_if = "is_false")]
    pub pickup: bool,
    /// Buttons: LED on/dim values from the controller's colour table (by executor colour).
    #[serde(default, skip_serializing_if = "is_false")]
    pub color_led: bool,
    /// Buttons: how presses become executor key presses.
    #[serde(default, skip_serializing_if = "ButtonMode::is_default")]
    pub mode: ButtonMode,
    /// Feedback to another address than the input (only the parts that differ).
    #[serde(default, skip_serializing_if = "FeedbackAddr::is_empty")]
    pub feedback: FeedbackAddr,
}

/// How a button's messages become key presses in grandMA3.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ButtonMode {
    /// Press and release as the controller sends them (on = pressed, off = released).
    #[default]
    Momentary,
    /// Hardware toggle (latching button): every message, on or off, is one full key press.
    Latch,
    /// Only "on" counts and becomes one full key press; "off" is ignored.
    Trigger,
}

impl ButtonMode {
    pub fn is_default(&self) -> bool {
        *self == ButtonMode::default()
    }
}

/// Where feedback goes when the controller expects it somewhere else than the input. Unset
/// parts keep the control's own address.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackAddr {
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub ty: Option<MsgType>,
    /// 1-16.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
    /// Note or controller number, 0-127.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u8>,
}

impl FeedbackAddr {
    pub fn is_empty(&self) -> bool {
        *self == FeedbackAddr::default()
    }

    fn merge(&self, base: Addr) -> Addr {
        Addr {
            ty: self.ty.unwrap_or(base.ty),
            channel: self.channel.map_or(base.channel, |c| c.clamp(1, 16)),
            number: self.number.map_or(base.number, |n| n.min(127)),
        }
    }

    /// The control with its feedback sent here. An encoder's LED ring moves; an encoder without
    /// one gets a 0-127 value ring at this address.
    pub fn apply(&self, c: &mut Control) {
        if self.is_empty() {
            return;
        }
        match &mut c.feedback {
            Feedback::Ring { addr, .. } => *addr = self.merge(*addr),
            Feedback::None if c.kind == Kind::Encoder => {
                if let Some(a) = c.addr {
                    c.feedback = Feedback::Ring {
                        addr: self.merge(a),
                        min: 0,
                        max: 127,
                    };
                }
            }
            _ => c.out = c.out_addr().map(|a| self.merge(a)),
        }
    }
}

/// One entry of a controller's colour table: the MIDI values that show this colour.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorLed {
    /// `#rrggbb`, or [`NO_COLOR`] for executors without an appearance colour.
    pub color: String,
    pub on: u16,
    /// Value while the executor is not running; unset = the mapping's dim value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dim: Option<u16>,
}

/// LED values for a button with `color_led`: the table entry nearest to the executor colour.
/// Without a colour or table entry the control keeps its values.
pub fn apply_color_led(table: &[ColorLed], fb: &Fb, c: &mut Control) {
    if c.addr.is_none() || c.kind != Kind::Button {
        return;
    }
    let entry = match fb.color.as_deref().and_then(super::device::parse_color) {
        Some(rgb) => {
            let entries = table
                .iter()
                .filter_map(|e| super::device::parse_color(&e.color).map(|c| (e, c)));
            super::device::nearest_color(entries, |(_, c)| *c, rgb).map(|(e, _)| e)
        }
        // No appearance colour (or none grandMA3 could tell): the table's default, if any.
        None => table.iter().find(|e| e.color == NO_COLOR),
    };
    let Some(e) = entry else {
        return;
    };
    let (dim, off) = match c.feedback {
        Feedback::Led { dim, off, .. } => (dim, off),
        _ => (0, 0),
    };
    c.feedback = Feedback::Led {
        on: e.on.min(127),
        dim: e.dim.unwrap_or(dim).min(127),
        off,
    };
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// How close (percent) a pick-up fader must come to the grandMA3 value to take over.
pub const PICKUP_TOLERANCE: f32 = 2.0;

/// Pick-up state of one fader mapping (see [`Mapping::pickup`]).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pickup {
    /// The controller position seen last (percent).
    pub input: Option<f32>,
    /// The value sent to grandMA3 last. While grandMA3 still has it, the fader is attached.
    pub sent: Option<f32>,
}

impl Pickup {
    /// Whether a move to `value` goes to grandMA3, which has `current` (unknown = always).
    pub fn take(&mut self, value: f32, current: Option<f32>) -> bool {
        let before = self.input.replace(value);
        let Some(c) = current else {
            self.sent = Some(value);
            return true;
        };
        let near = |v: f32| (v - c).abs() <= PICKUP_TOLERANCE;
        let attached = self.sent.is_some_and(near);
        let crossed = before.is_some_and(|b| (b - c) * (value - c) <= 0.0);
        if attached || near(value) || crossed {
            self.sent = Some(value);
            true
        } else {
            self.sent = None;
            false
        }
    }
}

/// A pick-up fader that is not attached yet: the controller is at `value`, grandMA3 elsewhere.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PickupWait {
    pub device: String,
    pub control: String,
    pub value: f32,
}

/// MIDI values (0-127) a button LED gets: on = executor running, dim = assigned but not
/// running, off = nothing assigned.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedValues {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dim: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off: Option<u16>,
}

impl LedValues {
    pub fn is_empty(&self) -> bool {
        *self == LedValues::default()
    }

    /// The control with these LED values: plain note/CC values on its own address. Values not
    /// set come from the control's single-colour LED, else 127 / 0 / 0.
    pub fn apply(&self, c: &mut Control) {
        if self.is_empty() || c.addr.is_none() || c.kind != Kind::Button {
            return;
        }
        let (on, dim, off) = match c.feedback {
            Feedback::Led { on, dim, off } => (on, dim, off),
            _ => (127, 0, 0),
        };
        c.feedback = Feedback::Led {
            on: self.on.unwrap_or(on).min(127),
            dim: self.dim.unwrap_or(dim).min(127),
            off: self.off.unwrap_or(off).min(127),
        };
    }
}

fn is_default(r: &Relative) -> bool {
    *r == Relative::default()
}

impl Mapping {
    pub fn control(&self) -> Control {
        Control::generic(self.control.clone(), self.kind, self.midi, self.relative)
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct MappingFile {
    #[serde(default)]
    pub mapping: Vec<Mapping>,
    /// Colour tables per device id (see [`Mapping::color_led`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub colors: BTreeMap<String, Vec<ColorLed>>,
    /// grandMA3 keys per device id; a device not listed takes part and blinks.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub keys: BTreeMap<String, DeviceKeys>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Nothing assigned (or no connection).
    #[default]
    Off,
    /// Assigned, not running.
    Dim,
    /// Running.
    On,
}

/// What a control should show, independent of how the device shows it.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Fb {
    pub level: Level,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// A MIDI value that replaces the LED's on/dim/off value (grandMA3 keys, see `ma_keys`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub led: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LearnedControl {
    pub device: String,
    pub control: String,
    pub kind: Kind,
    pub midi: Addr,
    pub relative: Relative,
    /// Whether the kind was guessed (device without profile).
    pub guessed: bool,
    #[serde(skip)]
    values: Vec<u16>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Learn {
    /// New mappings follow the current page (else they stay on the page shown now).
    pub follow: bool,
    /// The control moved last, waiting for an executor.
    pub control: Option<LearnedControl>,
    /// The mapping made last, for the UI.
    pub done: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct DeviceInfo {
    pub id: String,
    pub port: String,
    pub name: String,
    pub profile: Option<String>,
    pub output: bool,
}

/// A MIDI input port Boothmate sees, used or not.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct PortInfo {
    pub port: String,
    /// Profile name, or the port name.
    pub name: String,
    pub profile: Option<String>,
    /// Used by Boothmate (not switched off in the UI or `midi.disabled`).
    pub enabled: bool,
    /// Has an output for feedback (for switched-off ports: one could be paired).
    pub output: bool,
}

impl MidiState {
    /// Uses a controller or switches it off. `port` is a port name, or the device id (profile id
    /// or port name) of a controller that is not plugged in. A port with a profile is saved by
    /// its profile id, so it stays off when it comes back under another port name.
    pub fn switch_port(&mut self, port: &str, enabled: bool) {
        let id = self
            .ports
            .iter()
            .find(|p| p.port == port)
            .and_then(|p| p.profile.clone())
            .unwrap_or_else(|| port.to_string());
        self.disabled.retain(|d| d != port && d != &id);
        if !enabled {
            self.disabled.push(id.clone());
        }
        for p in self.ports.iter_mut() {
            if p.port == port || p.profile.as_deref() == Some(id.as_str()) {
                p.enabled = enabled;
            }
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct LastInput {
    pub device: String,
    pub control: Option<String>,
    pub msg: String,
    pub value: u16,
    /// Counts inputs, so the web UI sees a repeated value (relative encoders) as new.
    pub n: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct MidiState {
    /// Controllers in use (and the test controller while it is on).
    pub devices: Vec<DeviceInfo>,
    /// Every MIDI input port found, also the switched-off ones.
    pub ports: Vec<PortInfo>,
    /// Port names switched off (saved as `midi.disabled`).
    pub disabled: Vec<String>,
    pub mappings: Vec<Mapping>,
    /// Colour tables per device id, saved with the mappings.
    pub colors: BTreeMap<String, Vec<ColorLed>>,
    /// grandMA3 keys per device id, saved with the mappings.
    pub keys: BTreeMap<String, DeviceKeys>,
    pub learn: Option<Learn>,
    /// Feedback per device id and control name.
    pub feedback: BTreeMap<String, BTreeMap<String, Fb>>,
    pub last_input: Option<LastInput>,
    /// Pick-up faders waiting to reach the grandMA3 value.
    pub pickup_wait: Vec<PickupWait>,
    /// Pick-up state per device and control.
    #[serde(skip)]
    pub pickup: BTreeMap<(String, String), Pickup>,
    /// Bumped when the mappings change (they are saved then).
    pub rev: u64,
    /// Bumped by the "Reconnect" button: reopen all ports and send all feedback again.
    #[serde(skip)]
    pub reconnect: u64,
    pub error: Option<String>,
}

/// What a control does in grandMA3.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Key {
        page: u32,
        exec: u32,
        pressed: bool,
    },
    /// A full key press: press, then release shortly after.
    Tap {
        page: u32,
        exec: u32,
    },
    Fader {
        page: u32,
        exec: u32,
        value: f32,
    },
    Encoder {
        page: u32,
        exec: u32,
        delta: f32,
    },
}

/// Moves mappings like Move in grandMA3: the lowest executor lands on `start`, the others keep
/// their distance to it (201-205 to 301 gives 301-305). Nothing changes on an error.
pub fn move_to<'a>(
    ms: impl IntoIterator<Item = &'a mut Mapping>,
    start: u32,
) -> Result<(), String> {
    let mut ms: Vec<&mut Mapping> = ms.into_iter().collect();
    let Some(first) = ms.iter().map(|m| m.exec).min() else {
        return Err("no mappings to move".into());
    };
    if start == 0 {
        return Err("executor numbers start at 1".into());
    }
    let last = ms.iter().map(|m| m.exec).max().unwrap_or(first);
    if u64::from(last - first) + u64::from(start) > u64::from(u32::MAX) {
        return Err(format!("executor {start} is too high"));
    }
    for m in ms.iter_mut() {
        m.exec = m.exec - first + start;
    }
    Ok(())
}

/// The executor an action goes to.
pub fn action_exec(a: &Action) -> u32 {
    match *a {
        Action::Key { exec, .. }
        | Action::Tap { exec, .. }
        | Action::Fader { exec, .. }
        | Action::Encoder { exec, .. } => exec,
    }
}

/// The control an input belongs to: from the profile, an existing mapping, or a new generic one.
pub fn resolve(st: &State, device: &str, profile: Option<&DeviceProfile>, addr: &Addr) -> Control {
    if let Some(c) = profile.and_then(|p| p.controls.iter().find(|c| c.addr.as_ref() == Some(addr)))
    {
        return c.clone();
    }
    if let Some(m) = st
        .midi
        .mappings
        .iter()
        .find(|m| m.device == device && m.midi == *addr)
    {
        return m.control();
    }
    let kind = match addr.ty {
        MsgType::Note => Kind::Button,
        _ => Kind::Fader,
    };
    Control::generic(addr.to_string(), kind, *addr, Relative::default())
}

/// Handles one input on a control. Returns what to send to grandMA3.
pub fn on_input(
    st: &mut State,
    device: &str,
    control: &Control,
    generic: bool,
    input: Input,
    encoder_step: f32,
) -> Vec<Action> {
    let n = st.midi.last_input.as_ref().map_or(0, |l| l.n.wrapping_add(1));
    st.midi.last_input = Some(LastInput {
        device: device.into(),
        control: Some(control.name.clone()),
        msg: input.addr.to_string(),
        value: input.value,
        n,
    });
    if let Some(learn) = &mut st.midi.learn {
        learn_control(learn, device, control, generic, input);
        return vec![];
    }
    let current = st.page.unwrap_or(1);
    let mappings: Vec<Mapping> = st
        .midi
        .mappings
        .iter()
        .filter(|m| m.device == device && m.control == control.name)
        .cloned()
        .collect();
    mappings
        .iter()
        .filter_map(|m| {
            let page = m.page.unwrap_or(current);
            let max = input.addr.max_value();
            Some(match m.kind {
                Kind::Button => {
                    let pressed = match input.addr.ty {
                        MsgType::Note => input.value > 0,
                        _ => input.value * 2 > max,
                    };
                    let key = (device.to_string(), control.name.clone());
                    if !pressed && m.mode == ButtonMode::Momentary {
                        if let Some(i) = st.ma_keys.swallow.iter().position(|k| *k == key) {
                            // The release of a press that picked an executor.
                            st.ma_keys.swallow.remove(i);
                            return None;
                        }
                    }
                    let takes_part = st.midi.keys.get(device).is_none_or(|k| k.enabled);
                    if st.ma_keys.armed() && st.modules.ma_keys && takes_part {
                        // A grandMA3 keyword is waiting: the press picks the executor, if the
                        // keyword can act on it. Other buttons do nothing meanwhile.
                        let picks = pressed || m.mode == ButtonMode::Latch;
                        if picks && st.ma_keys.pick.is_none() {
                            let target = st.ma_keys.keyword.as_deref().map(crate::ma_keys::target);
                            if target.is_some_and(|t| t.matches(feedback(st, m).level)) {
                                st.ma_keys.pick = Some((page, m.exec));
                            }
                        }
                        if pressed && m.mode == ButtonMode::Momentary {
                            st.ma_keys.swallow.push(key);
                        }
                        return None;
                    }
                    match m.mode {
                        ButtonMode::Momentary => Action::Key {
                            page,
                            exec: m.exec,
                            pressed,
                        },
                        ButtonMode::Latch => Action::Tap { page, exec: m.exec },
                        ButtonMode::Trigger if pressed => Action::Tap { page, exec: m.exec },
                        ButtonMode::Trigger => return None,
                    }
                }
                Kind::Fader => {
                    let value = input.value as f32 * 100.0 / max as f32;
                    if m.pickup && !pick_up(st, m, value) {
                        return None;
                    }
                    Action::Fader {
                        page,
                        exec: m.exec,
                        value,
                    }
                }
                Kind::Encoder => {
                    let delta = m.relative.delta(input.value);
                    if delta == 0 {
                        return None;
                    }
                    Action::Encoder {
                        page,
                        exec: m.exec,
                        delta: delta as f32 * encoder_step,
                    }
                }
                Kind::Display => return None,
            })
        })
        .collect()
}

/// Pick-up check for one fader move; keeps the list of waiting faders for the UI.
fn pick_up(st: &mut State, m: &Mapping, value: f32) -> bool {
    let key = (m.device.clone(), m.control.clone());
    let p = st.midi.pickup.entry(key).or_default();
    // A sequence that is off puts out nothing, whatever its fader says: pick it up at 0, so
    // that moving up from the bottom starts it without a jump. While attached, the fader
    // value counts (the sequence starts only after the first move).
    let current = if p.sent.is_none() && sequence_off(st, m) {
        Some(0.0)
    } else {
        feedback(st, m).value
    };
    let take = st
        .midi
        .pickup
        .get_mut(&(m.device.clone(), m.control.clone()))
        .expect("inserted above")
        .take(value, current);
    st.midi
        .pickup_wait
        .retain(|w| !(w.device == m.device && w.control == m.control));
    if !take {
        st.midi.pickup_wait.push(PickupWait {
            device: m.device.clone(),
            control: m.control.clone(),
            value,
        });
    }
    take
}

/// Whether the mapped executor holds a sequence that is known to be off.
fn sequence_off(st: &State, m: &Mapping) -> bool {
    if m.page.is_some() && m.page != st.page {
        return false;
    }
    st.executors
        .iter()
        .find(|e| e.no == m.exec && e.class == "Sequence")
        .and_then(|e| e.obj)
        .and_then(|o| st.sequences.get(&o))
        .is_some_and(|s| s.playback == Playback::Off)
}

fn learn_control(learn: &mut Learn, device: &str, control: &Control, generic: bool, input: Input) {
    let Some(addr) = control.addr else { return };
    let same = learn
        .control
        .as_ref()
        .is_some_and(|c| c.device == device && c.midi == addr);
    if !same {
        learn.control = Some(LearnedControl {
            device: device.into(),
            control: control.name.clone(),
            kind: control.kind,
            midi: addr,
            relative: control.relative,
            guessed: generic,
            values: vec![],
        });
    }
    let c = learn.control.as_mut().expect("set above");
    if c.values.len() < 16 {
        c.values.push(input.value);
    }
    if c.guessed && addr.ty == MsgType::Cc {
        (c.kind, c.relative) = guess_cc(&c.values);
    }
}

/// Guesses what a CC control is from the values it sent while being moved.
fn guess_cc(values: &[u16]) -> (Kind, Relative) {
    if values.len() < 2 {
        return (Kind::Fader, Relative::default());
    }
    if values.iter().all(|v| *v == 0 || *v == 127) && values.contains(&0) {
        return (Kind::Button, Relative::default());
    }
    let near = |v: u16| matches!(v, 1..=15 | 49..=63 | 65..=79 | 113..=127);
    let repeats = values.windows(2).any(|w| w[0] == w[1]);
    if repeats && values.iter().all(|v| near(*v)) {
        let rel = if values.iter().any(|v| *v >= 113) {
            Relative::TwosComplement
        } else if values.iter().any(|v| (49..=63).contains(v)) {
            Relative::Offset64
        } else {
            Relative::SignedBit
        };
        return (Kind::Encoder, rel);
    }
    (Kind::Fader, Relative::default())
}

/// Finishes learning: maps the learned control to executor `exec`.
pub fn assign(st: &mut State, exec: u32) -> Result<(), String> {
    let page = st.page;
    let learn = st.midi.learn.as_mut().ok_or("learn is not active")?;
    let c = learn
        .control
        .take()
        .ok_or("move a control on the MIDI controller first")?;
    let follow = learn.follow;
    // Learning the same control again keeps its LED values and pick-up setting.
    let (led, pickup, color_led, mode, feedback) = st
        .midi
        .mappings
        .iter()
        .find(|m| m.device == c.device && m.control == c.control)
        .map(|m| (m.led, m.pickup, m.color_led, m.mode, m.feedback))
        .unwrap_or_default();
    let mapping = Mapping {
        device: c.device,
        control: c.control,
        kind: c.kind,
        midi: c.midi,
        relative: c.relative,
        exec,
        page: if follow {
            None
        } else {
            Some(page.unwrap_or(1))
        },
        led,
        pickup,
        color_led,
        mode,
        feedback,
    };
    if let Some(learn) = st.midi.learn.as_mut() {
        learn.done = Some(format!("{} -> {}", mapping.control, target_name(&mapping)));
    }
    st.midi
        .mappings
        .retain(|m| !(m.device == mapping.device && m.control == mapping.control));
    st.midi.mappings.push(mapping);
    st.midi.rev += 1;
    Ok(())
}

/// grandMA3 does not echo values it receives over OSC input. Apply fader moves locally so that
/// feedback (motor faders, LED rings, the web UI) keeps the new value. Returns true when a
/// sequence fader moved away from or to 0, which may switch the sequence on or off.
pub fn apply_local(st: &mut State, action: &Action) -> bool {
    let (page, exec, set): (u32, u32, Box<dyn Fn(f32) -> f32>) = match *action {
        Action::Fader { page, exec, value } => (page, exec, Box::new(move |_| value)),
        Action::Encoder { page, exec, delta } => (
            page,
            exec,
            Box::new(move |v: f32| (v + delta).clamp(0.0, 100.0)),
        ),
        Action::Key { .. } | Action::Tap { .. } => return false,
    };
    if st.page != Some(page) {
        return false;
    }
    let Some(e) = st.executors.iter_mut().find(|e| e.no == exec) else {
        return false;
    };
    let now = crate::state::now_ms();
    if e.class == "Sequence" {
        if let Some(s) = e.obj.and_then(|o| st.sequences.get_mut(&o)) {
            let v = s
                .faders
                .get("FaderMaster")
                .copied()
                .or(e.fader)
                .unwrap_or(0.0);
            let new = set(v);
            s.faders.insert("FaderMaster".into(), new);
            s.updated = now;
            s.local_until = now + crate::state::LOCAL_FADER_MS;
            // A move of an off sequence's fader may start it, also away from a value > 0.
            let off = s.playback == Playback::Off && new > 0.0;
            return off || (v <= 0.0) != (new <= 0.0);
        }
    }
    if let Some(m) = e.addr.as_ref().and_then(|a| st.masters.get_mut(a)) {
        let v = m
            .values
            .get("FaderMaster")
            .copied()
            .or(e.fader)
            .unwrap_or(0.0);
        m.values.insert("FaderMaster".into(), set(v));
        m.updated = now;
        m.local_until = now + crate::state::LOCAL_FADER_MS;
        return false;
    }
    e.fader = Some(set(e.fader.unwrap_or(0.0)));
    false
}

pub fn target_name(m: &Mapping) -> String {
    match m.page {
        Some(p) => format!("Exec {p}.{}", m.exec),
        None => format!("Exec {} (page follow)", m.exec),
    }
}

/// While learning: a key press or fader move in grandMA3 picks the executor.
pub fn learn_from_osc(st: &mut State, ev: &OscEvent) {
    let waiting = st.midi.learn.as_ref().is_some_and(|l| l.control.is_some());
    if !waiting {
        return;
    }
    let exec = match ev {
        OscEvent::SequenceKey { seq, state: 1, .. } | OscEvent::SequenceFader { seq, .. } => st
            .executors
            .iter()
            .find(|e| e.class == "Sequence" && e.obj == Some(*seq)),
        OscEvent::Master { key, .. } => st
            .executors
            .iter()
            .find(|e| e.addr.as_deref() == Some(key.as_str())),
        _ => None,
    };
    if let Some(no) = exec.map(|e| e.no) {
        let _ = assign(st, no);
    }
}

/// What a mapped executor should show.
pub fn feedback(st: &State, m: &Mapping) -> Fb {
    if !st.connections.plugin_connected || st.page.is_none() {
        return Fb::default();
    }
    if m.page.is_some() && m.page != st.page {
        // Only the current page is known; other pages stay dark.
        return Fb::default();
    }
    let Some(e) = st.executors.iter().find(|e| e.no == m.exec) else {
        return Fb::default();
    };
    let seq = (e.class == "Sequence")
        .then(|| e.obj.and_then(|o| st.sequences.get(&o)))
        .flatten();
    let master = e.addr.as_ref().and_then(|a| st.masters.get(a));
    let value = seq
        .and_then(|s| s.faders.get("FaderMaster").copied())
        .or_else(|| master.and_then(|m| m.values.get("FaderMaster").copied()))
        .or(e.fader);
    let active = match seq {
        Some(s) if s.playback != Playback::Unknown => s.playback == Playback::On,
        // A group or master (playback, speed, grand ...) is "on" while its value is above 0.
        None if is_master(&e.class) && value.is_some() => value.is_some_and(|v| v > 0.0),
        _ => e.active.unwrap_or(false),
    };
    let name = seq
        .map(|s| s.name.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| e.name.clone());
    Fb {
        level: if active { Level::On } else { Level::Dim },
        color: e.color.clone(),
        value,
        text: Some(name),
        led: None,
    }
}

/// A button while a grandMA3 keyword waits for an executor: lit and dark in turns (the
/// executor colour while lit, also on empty executors).
pub fn blinking(mut fb: Fb, on: bool) -> Fb {
    fb.level = if on { Level::On } else { Level::Off };
    fb
}

/// Executor objects whose key shows their fader value: groups and masters.
pub fn is_master(class: &str) -> bool {
    class == "Group" || class.starts_with("Master")
}

/// Feedback for every control of a device: its profile controls plus generic mapped controls.
pub fn device_feedback(
    st: &State,
    device: &str,
    profile: Option<&DeviceProfile>,
) -> Vec<(Control, Fb)> {
    let mapped = |name: &str| {
        st.midi
            .mappings
            .iter()
            .find(|m| m.device == device && m.control == name)
    };
    let table = st.midi.colors.get(device).map(Vec::as_slice).unwrap_or(&[]);
    let keys = st.midi.keys.get(device).copied().unwrap_or_default();
    let waiting = st.ma_keys.armed() && st.modules.ma_keys && keys.enabled;
    let blink =
        (waiting && keys.led.is_none()).then(|| crate::ma_keys::blink_on(crate::state::now_ms()));
    let fixed = keys.led.filter(|_| waiting);
    let target = st.ma_keys.keyword.as_deref().map(crate::ma_keys::target);
    let shown = |m: &Mapping| {
        let fb = feedback(st, m);
        if m.kind != Kind::Button || !waiting {
            return fb;
        }
        if !target.is_some_and(|t| t.matches(fb.level)) {
            // Not something the keyword can act on: dark, so the targets stand out.
            return Fb {
                level: Level::Off,
                ..fb
            };
        }
        match (blink, fixed) {
            (Some(on), _) => blinking(fb, on),
            (_, Some(v)) => Fb {
                level: Level::On,
                led: Some(v),
                ..fb
            },
            _ => fb,
        }
    };
    let mut out = Vec::new();
    if let Some(p) = profile {
        for c in &p.controls {
            let source = c.shows.as_deref().unwrap_or(&c.name);
            let m = mapped(source);
            let fb = m.map(shown).unwrap_or_default();
            let mut c = c.clone();
            if let Some(m) = m {
                m.feedback.apply(&mut c);
                m.led.apply(&mut c);
                if m.color_led {
                    apply_color_led(table, &fb, &mut c);
                }
            }
            out.push((c, fb));
        }
    }
    for m in st.midi.mappings.iter().filter(|m| m.device == device) {
        if out.iter().any(|(c, _)| c.name == m.control) {
            continue;
        }
        let mut c = m.control();
        m.feedback.apply(&mut c);
        m.led.apply(&mut c);
        let fb = shown(m);
        if m.color_led {
            apply_color_led(table, &fb, &mut c);
        }
        out.push((c, fb));
    }
    out
}

/// MIDI messages that show `fb` on a control. Empty when the control has no feedback or the
/// value is unknown.
pub fn encode(profile: Option<&DeviceProfile>, c: &Control, fb: &Fb) -> Vec<Vec<u8>> {
    let scale = |v: f32, min: u16, max: u16| {
        let v = (v.clamp(0.0, 100.0) / 100.0) * (max - min) as f32;
        min + v.round() as u16
    };
    if let (Some(v), Some(a)) = (fb.led, c.out_addr()) {
        match c.feedback {
            Feedback::Led { .. } => return vec![a.encode(v)],
            Feedback::Rgb { bright, .. } => return vec![a.encode_on_channel(bright, v)],
            _ => {}
        }
    }
    match (&c.feedback, c.out_addr()) {
        (Feedback::Led { on, dim, off }, Some(a)) => {
            let v = match fb.level {
                Level::On => *on,
                Level::Dim => *dim,
                Level::Off => *off,
            };
            vec![a.encode(v)]
        }
        (Feedback::Rgb { bright, dim }, Some(a)) => {
            if fb.level == Level::Off {
                return vec![a.encode_on_channel(*bright, 0)];
            }
            let rgb = fb
                .color
                .as_deref()
                .and_then(super::device::parse_color)
                .unwrap_or([255, 255, 255]);
            let idx = profile.map(|p| p.nearest(rgb)).unwrap_or(127);
            let ch = if fb.level == Level::On { *bright } else { *dim };
            vec![a.encode_on_channel(ch, idx as u16)]
        }
        (Feedback::Value, Some(a)) => match fb.value {
            Some(v) => vec![a.encode(scale(v, 0, a.max_value()))],
            None => vec![],
        },
        (Feedback::Ring { addr, min, max }, _) => match fb.value {
            Some(v) => vec![addr.encode(scale(v, *min, *max))],
            None => vec![],
        },
        (Feedback::Display { template, pos, len }, _) => {
            let text = fb.text.as_deref().unwrap_or("");
            super::device::display_sysex(template, *pos, *len, text)
                .map(|m| vec![m])
                .unwrap_or_default()
        }
        _ => vec![],
    }
}

/// Whether feedback for this control moves something the user may be holding.
pub fn is_motorised(c: &Control) -> bool {
    matches!(c.feedback, Feedback::Value | Feedback::Ring { .. })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Executor;

    #[test]
    fn switches_ports_by_profile_id() {
        let mut m = MidiState {
            ports: vec![PortInfo {
                port: "MIDIIN2 (APC mini mk2)".into(),
                name: "APC mini mk2".into(),
                profile: Some("akai-apc-mini-mk2".into()),
                enabled: true,
                output: true,
            }],
            disabled: vec!["MIDIIN2 (APC mini mk2)".into()],
            ..Default::default()
        };
        m.switch_port("MIDIIN2 (APC mini mk2)", false);
        assert_eq!(m.disabled, ["akai-apc-mini-mk2"]);
        assert!(!m.ports[0].enabled);
        // Not plugged in: switched by its device id.
        m.ports.clear();
        m.switch_port("akai-apc-mini-mk2", true);
        m.switch_port("MIDICRAFT MIX", false);
        assert_eq!(m.disabled, ["MIDICRAFT MIX"]);
    }

    fn note(n: u8) -> Addr {
        Addr {
            ty: MsgType::Note,
            channel: 1,
            number: n,
        }
    }

    fn cc(n: u8) -> Addr {
        Addr {
            ty: MsgType::Cc,
            channel: 1,
            number: n,
        }
    }

    fn state() -> State {
        let mut st = State::default();
        st.connections.plugin_connected = true;
        let ex = |no, obj, color: &str| Executor {
            no,
            class: "Sequence".into(),
            obj: Some(obj),
            name: format!("Seq {obj}"),
            addr: Some(format!("14.14.1.7.{obj}")),
            color: Some(color.into()),
            active: Some(false),
            fader: Some(100.0),
            cue: None,
        };
        st.apply_page(Some(1), vec![ex(201, 1, "#ff0000"), ex(202, 2, "#0000ff")]);
        st
    }

    #[test]
    fn learn_by_ui_and_by_grandma3() {
        let mut st = state();
        let p = DeviceProfile::test();
        st.midi.learn = Some(Learn {
            follow: true,
            ..Default::default()
        });
        // Move "Button 1", pick executor 202 in the UI.
        let c = resolve(&st, "test", Some(&p), &note(0));
        assert_eq!(c.name, "Button 1");
        let acts = on_input(
            &mut st,
            "test",
            &c,
            false,
            Input {
                addr: note(0),
                value: 127,
            },
            1.0,
        );
        assert!(acts.is_empty());
        assign(&mut st, 202).unwrap();
        assert_eq!(st.midi.mappings[0].exec, 202);
        assert_eq!(st.midi.mappings[0].page, None);
        assert!(assign(&mut st, 203).is_err());

        // Move "Fader 1", press sequence 1 in grandMA3 -> executor 201.
        let c = resolve(&st, "test", Some(&p), &cc(0));
        on_input(
            &mut st,
            "test",
            &c,
            false,
            Input {
                addr: cc(0),
                value: 64,
            },
            1.0,
        );
        learn_from_osc(
            &mut st,
            &OscEvent::SequenceKey {
                seq: 1,
                action: "Go+".into(),
                state: 1,
                text: String::new(),
            },
        );
        assert_eq!(st.midi.mappings.len(), 2);
        assert_eq!(st.midi.mappings[1].exec, 201);
        assert_eq!(st.midi.mappings[1].kind, Kind::Fader);
        assert_eq!(st.midi.rev, 2);

        // Relearning a control replaces its mapping.
        on_input(
            &mut st,
            "test",
            &c,
            false,
            Input {
                addr: cc(0),
                value: 1,
            },
            1.0,
        );
        assign(&mut st, 202).unwrap();
        assert_eq!(st.midi.mappings.len(), 2);

        // Play: button presses executor 202 on the current page.
        st.midi.learn = None;
        st.page = Some(3);
        let c = resolve(&st, "test", Some(&p), &note(0));
        let acts = on_input(
            &mut st,
            "test",
            &c,
            false,
            Input {
                addr: note(0),
                value: 127,
            },
            1.0,
        );
        assert_eq!(
            acts,
            vec![Action::Key {
                page: 3,
                exec: 202,
                pressed: true
            }]
        );
        let acts = on_input(
            &mut st,
            "test",
            &c,
            false,
            Input {
                addr: note(0),
                value: 0,
            },
            1.0,
        );
        assert_eq!(
            acts,
            vec![Action::Key {
                page: 3,
                exec: 202,
                pressed: false
            }]
        );
    }

    #[test]
    fn guesses_generic_cc_controls() {
        assert_eq!(guess_cc(&[10, 12, 15, 20]).0, Kind::Fader);
        assert_eq!(guess_cc(&[127, 0, 127]).0, Kind::Button);
        assert_eq!(guess_cc(&[1, 1, 2]), (Kind::Encoder, Relative::SignedBit));
        assert_eq!(
            guess_cc(&[127, 127]),
            (Kind::Encoder, Relative::TwosComplement)
        );
        assert_eq!(guess_cc(&[63, 63, 62]), (Kind::Encoder, Relative::Offset64));
        assert_eq!(guess_cc(&[127]).0, Kind::Fader);
    }

    #[test]
    fn generic_device_learn_and_play() {
        let mut st = state();
        st.midi.learn = Some(Learn::default());
        let c = resolve(&st, "Some Port", None, &cc(20));
        for v in [1, 1, 1] {
            on_input(
                &mut st,
                "Some Port",
                &c,
                true,
                Input {
                    addr: cc(20),
                    value: v,
                },
                1.0,
            );
        }
        assign(&mut st, 201).unwrap();
        let m = &st.midi.mappings[0];
        assert_eq!((m.kind, m.page), (Kind::Encoder, Some(1)));
        st.midi.learn = None;
        let c = resolve(&st, "Some Port", None, &cc(20));
        assert_eq!(c.kind, Kind::Encoder);
        let acts = on_input(
            &mut st,
            "Some Port",
            &c,
            true,
            Input {
                addr: cc(20),
                value: 66,
            },
            2.0,
        );
        assert_eq!(
            acts,
            vec![Action::Encoder {
                page: 1,
                exec: 201,
                delta: -4.0
            }]
        );
    }

    #[test]
    fn led_values_override_feedback() {
        let st = state();
        let mut m = Mapping {
            device: "Some Pad".into(),
            control: "Note 8".into(),
            kind: Kind::Button,
            midi: note(8),
            relative: Relative::default(),
            exec: 201,
            page: None,
            led: LedValues::default(),
            pickup: false,
            color_led: false,
            mode: ButtonMode::default(),
            feedback: FeedbackAddr::default(),
        };
        let mut st = st;
        st.midi.mappings.push(m.clone());
        let msgs = |st: &State| {
            let (c, fb) = device_feedback(st, "Some Pad", None).remove(0);
            encode(None, &c, &fb)
        };
        // Generic button, executor assigned but not running: dim = 0.
        assert_eq!(msgs(&st), vec![vec![0x90, 8, 0]]);
        m.led = LedValues {
            on: Some(5),
            dim: Some(3),
            off: None,
        };
        st.midi.mappings[0] = m;
        assert_eq!(msgs(&st), vec![vec![0x90, 8, 3]]);
        // Values above 127 are capped.
        st.midi.mappings[0].led.dim = Some(300);
        assert_eq!(msgs(&st), vec![vec![0x90, 8, 127]]);
    }

    #[test]
    fn color_table_sets_led_values() {
        let mut st = state();
        st.midi.mappings.push(Mapping {
            device: "Some Pad".into(),
            control: "Note 8".into(),
            kind: Kind::Button,
            midi: note(8),
            relative: Relative::default(),
            exec: 201,
            page: None,
            led: LedValues {
                dim: Some(1),
                ..Default::default()
            },
            pickup: false,
            color_led: true,
            mode: ButtonMode::default(),
            feedback: FeedbackAddr::default(),
        });
        let msgs = |st: &State| {
            let (c, fb) = device_feedback(st, "Some Pad", None).remove(0);
            encode(None, &c, &fb)
        };
        // No table yet: the mapping's own values.
        assert_eq!(msgs(&st), vec![vec![0x90, 8, 1]]);
        let e = |color: &str, on, dim| ColorLed {
            color: color.into(),
            on,
            dim,
        };
        st.midi.colors.insert(
            "Some Pad".into(),
            vec![e("#00ff00", 20, Some(21)), e("#ff0000", 10, None)],
        );
        // 201 is red, not running: no dim in the table, so the mapping's dim.
        assert_eq!(msgs(&st), vec![vec![0x90, 8, 1]]);
        st.apply_osc(OscEvent::SequenceKey {
            seq: 1,
            action: "Go+".into(),
            state: 1,
            text: "Seq 1;1 Cue".into(),
        });
        assert_eq!(msgs(&st), vec![vec![0x90, 8, 10]]);
        // Dark red is still red. Blue 202 (not running) gets the blue entry's dim.
        st.executors[0].color = Some("#400000".into());
        assert_eq!(msgs(&st), vec![vec![0x90, 8, 10]]);
        st.midi.mappings[0].exec = 202;
        st.midi.colors.get_mut("Some Pad").unwrap()[0].color = "#0000ff".into();
        assert_eq!(msgs(&st), vec![vec![0x90, 8, 21]]);
        // Same hue in two brightnesses: each colour finds its own entry.
        st.midi.colors.insert(
            "Some Pad".into(),
            vec![e("#0061ff", 25, Some(9)), e("#0042aa", 26, Some(10))],
        );
        st.executors[1].color = Some("#0042aa".into());
        assert_eq!(msgs(&st), vec![vec![0x90, 8, 10]]);
        st.executors[1].color = Some("#0061ff".into());
        assert_eq!(msgs(&st), vec![vec![0x90, 8, 9]]);
        // No appearance: the mapping's own values, or the table's "none" entry.
        st.executors[1].color = None;
        assert_eq!(msgs(&st), vec![vec![0x90, 8, 1]]);
        st.midi
            .colors
            .get_mut("Some Pad")
            .unwrap()
            .push(e(NO_COLOR, 30, Some(31)));
        assert_eq!(msgs(&st), vec![vec![0x90, 8, 31]]);
    }

    #[test]
    fn feedback_follows_state() {
        let mut st = state();
        let m = Mapping {
            device: "test".into(),
            control: "Button 1".into(),
            kind: Kind::Button,
            midi: note(0),
            relative: Relative::default(),
            exec: 201,
            page: None,
            led: LedValues::default(),
            pickup: false,
            color_led: false,
            mode: ButtonMode::default(),
            feedback: FeedbackAddr::default(),
        };
        let fb = feedback(&st, &m);
        assert_eq!(fb.level, Level::Dim);
        assert_eq!(fb.color.as_deref(), Some("#ff0000"));
        assert_eq!(fb.value, Some(100.0));
        st.apply_osc(OscEvent::SequenceKey {
            seq: 1,
            action: "Go+".into(),
            state: 1,
            text: "Seq 1;1 Cue".into(),
        });
        st.apply_osc(OscEvent::SequenceFader {
            seq: 1,
            token: "FaderMaster".into(),
            value: 40.0,
            name: None,
        });
        let fb = feedback(&st, &m);
        assert_eq!((fb.level, fb.value), (Level::On, Some(40.0)));

        // Own fader moves stick (grandMA3 does not echo OSC input).
        assert!(!apply_local(
            &mut st,
            &Action::Fader {
                page: 1,
                exec: 201,
                value: 70.0,
            },
        ));
        assert_eq!(feedback(&st, &m).value, Some(70.0));
        let fader = |value| Action::Fader {
            page: 1,
            exec: 201,
            value,
        };
        assert!(apply_local(&mut st, &fader(0.0)), "to 0: may switch off");
        assert!(
            apply_local(&mut st, &fader(5.0)),
            "away from 0: may switch on"
        );
        assert!(!apply_local(&mut st, &fader(70.0)));
        apply_local(
            &mut st,
            &Action::Encoder {
                page: 1,
                exec: 201,
                delta: 40.0,
            },
        );
        assert_eq!(feedback(&st, &m).value, Some(100.0));
        apply_local(
            &mut st,
            &Action::Fader {
                page: 2,
                exec: 201,
                value: 10.0,
            },
        );
        assert_eq!(feedback(&st, &m).value, Some(100.0));
        apply_local(
            &mut st,
            &Action::Fader {
                page: 1,
                exec: 201,
                value: 40.0,
            },
        );

        // Fixed page 2 is not shown: dark.
        let fixed = Mapping {
            page: Some(2),
            ..m.clone()
        };
        assert_eq!(feedback(&st, &fixed), Fb::default());
        // Empty executor: dark.
        let empty = Mapping {
            exec: 299,
            ..m.clone()
        };
        assert_eq!(feedback(&st, &empty).level, Level::Off);
        st.connections.plugin_connected = false;
        assert_eq!(feedback(&st, &m), Fb::default());
    }

    #[test]
    fn pickup_waits_for_the_grandma3_value() {
        let mut p = Pickup::default();
        // grandMA3 at 50, controller at 0: no jump.
        assert!(!p.take(0.0, Some(50.0)));
        assert!(!p.take(30.0, Some(50.0)));
        // Crossing 50 in one move takes over, then the fader stays attached.
        assert!(p.take(60.0, Some(50.0)));
        assert!(p.take(90.0, Some(60.0)));
        assert!(p.take(10.0, Some(90.0)));
        // grandMA3 moved it elsewhere (console, other page): wait again.
        assert!(!p.take(15.0, Some(70.0)));
        // Coming close is enough, also from above.
        assert!(p.take(69.0, Some(70.0)));
        // Unknown value: always sent.
        let mut p = Pickup::default();
        assert!(p.take(0.0, None));
        // First move from above, ending below the value: crossed.
        let mut p = Pickup::default();
        assert!(!p.take(80.0, Some(50.0)));
        assert!(p.take(40.0, Some(50.0)));
    }

    #[test]
    fn pickup_mapping_in_play() {
        let mut st = state();
        st.apply_osc(OscEvent::SequenceKey {
            seq: 1,
            action: "Go+".into(),
            state: 1,
            text: "Seq 1;1 Cue".into(),
        });
        st.apply_osc(OscEvent::SequenceFader {
            seq: 1,
            token: "FaderMaster".into(),
            value: 50.0,
            name: None,
        });
        st.midi.mappings.push(Mapping {
            device: "test".into(),
            control: "Fader 1".into(),
            kind: Kind::Fader,
            midi: cc(0),
            relative: Relative::default(),
            exec: 201,
            page: None,
            led: LedValues::default(),
            pickup: true,
            color_led: false,
            mode: ButtonMode::default(),
            feedback: FeedbackAddr::default(),
        });
        let p = DeviceProfile::test();
        let c = resolve(&st, "test", Some(&p), &cc(0));
        let mv = |st: &mut State, value| {
            let acts = on_input(st, "test", &c, false, Input { addr: cc(0), value }, 1.0);
            for a in &acts {
                apply_local(st, a);
            }
            acts
        };
        assert!(mv(&mut st, 0).is_empty());
        assert_eq!(st.midi.pickup_wait.len(), 1);
        assert!(mv(&mut st, 40).is_empty());
        assert_eq!(mv(&mut st, 70).len(), 1, "crossed 50");
        assert!(st.midi.pickup_wait.is_empty());
        assert_eq!(mv(&mut st, 10).len(), 1, "attached");

        // Sequence switched off with its fader at 80, the controller fader at 30: pull it
        // down to 0 (nothing is lit), then moving up starts it without a jump.
        st.apply_osc(OscEvent::SequenceKey {
            seq: 1,
            action: "Off".into(),
            state: 1,
            text: "Seq 1".into(),
        });
        st.apply_page(Some(1), {
            let mut ex = st.executors.clone();
            ex[0].fader = Some(80.0);
            ex[0].active = Some(false);
            ex
        });
        st.sequences.get_mut(&1).unwrap().local_until = 0;
        st.apply_osc(OscEvent::SequenceFader {
            seq: 1,
            token: "FaderMaster".into(),
            value: 80.0,
            name: None,
        });
        assert!(
            mv(&mut st, 38).is_empty(),
            "off = 0, controller at 30: wait"
        );
        assert_eq!(mv(&mut st, 1).len(), 1, "near 0");
        assert_eq!(mv(&mut st, 13).len(), 1, "attached while it starts");
        assert_eq!(mv(&mut st, 25).len(), 1);
    }

    #[test]
    fn masters_light_while_above_zero() {
        let mut st = state();
        st.apply_page(
            Some(1),
            vec![
                Executor {
                    no: 101,
                    class: "Group".into(),
                    obj: Some(1),
                    name: "Spots".into(),
                    addr: Some("14.14.1.6.1".into()),
                    color: Some("#00ff00".into()),
                    active: Some(false),
                    fader: Some(0.0),
                    cue: None,
                },
                Executor {
                    no: 102,
                    class: "Master".into(),
                    obj: Some(1),
                    name: "Playback 1".into(),
                    addr: Some("14.13.4.1".into()),
                    color: None,
                    active: None,
                    fader: Some(80.0),
                    cue: None,
                },
            ],
        );
        let m = |exec| Mapping {
            device: "test".into(),
            control: "Button 1".into(),
            kind: Kind::Button,
            midi: note(0),
            relative: Relative::default(),
            exec,
            page: None,
            led: LedValues::default(),
            pickup: false,
            color_led: false,
            mode: ButtonMode::default(),
            feedback: FeedbackAddr::default(),
        };
        assert_eq!(feedback(&st, &m(101)).level, Level::Dim);
        assert_eq!(
            feedback(&st, &m(102)).level,
            Level::On,
            "value from the plugin"
        );
        st.apply_osc(OscEvent::Master {
            key: "14.14.1.6.1".into(),
            label: "Group 1".into(),
            token: "FaderMaster".into(),
            value: Some(30.0),
            text: None,
        });
        assert_eq!(feedback(&st, &m(101)).level, Level::On);
        st.apply_osc(OscEvent::Master {
            key: "14.13.4.1".into(),
            label: "Master 4.1".into(),
            token: "FaderMaster".into(),
            value: Some(0.0),
            text: None,
        });
        assert_eq!(feedback(&st, &m(102)).level, Level::Dim);
    }

    #[test]
    fn encodes_feedback() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("devices");
        let ps = super::super::device::load_all(&dir);
        let apc = ps.iter().find(|p| p.id == "akai-apc-mini-mk2").unwrap();
        let pad = apc.control("Pad 1").unwrap();
        let fb = |level, color: &str, value| Fb {
            level,
            color: Some(color.into()),
            value,
            text: Some("Wash".into()),
            led: None,
        };
        // grandMA3 keys with a fixed LED value: that palette colour, at full brightness.
        let fixed = Fb {
            led: Some(9),
            ..fb(Level::On, "#ff0000", None)
        };
        assert_eq!(encode(Some(apc), pad, &fixed), vec![vec![0x96, 0, 9]]);
        assert_eq!(
            encode(Some(apc), pad, &fb(Level::On, "#ff0000", None)),
            vec![vec![0x96, 0, 5]]
        );
        assert_eq!(
            encode(Some(apc), pad, &fb(Level::Dim, "#0000ff", None)),
            vec![vec![0x91, 0, 45]]
        );
        assert_eq!(
            encode(Some(apc), pad, &fb(Level::Off, "#0000ff", None)),
            vec![vec![0x96, 0, 0]]
        );
        let track = apc.control("Track 1").unwrap();
        assert_eq!(
            encode(Some(apc), track, &fb(Level::On, "#fff", None)),
            vec![vec![0x90, 100, 1]]
        );
        // APC faders have no motor.
        assert!(encode(
            Some(apc),
            apc.control("Fader 1").unwrap(),
            &fb(Level::On, "", Some(50.0))
        )
        .is_empty());

        let mcu = ps.iter().find(|p| p.id == "mackie-control").unwrap();
        let f = mcu.control("Fader 2").unwrap();
        assert_eq!(
            encode(Some(mcu), f, &fb(Level::On, "", Some(100.0))),
            vec![vec![0xe1, 0x7f, 0x7f]]
        );
        assert!(encode(Some(mcu), f, &Fb::default()).is_empty());
        let ring = mcu.control("Encoder 1").unwrap();
        assert_eq!(
            encode(Some(mcu), ring, &fb(Level::On, "", Some(50.0))),
            vec![vec![0xb0, 48, 38]]
        );
        assert!(is_motorised(f) && is_motorised(ring));
    }
    fn button(midi: Addr, mode: ButtonMode, feedback: FeedbackAddr) -> Mapping {
        Mapping {
            device: "Some Pad".into(),
            control: midi.to_string(),
            kind: Kind::Button,
            midi,
            relative: Relative::default(),
            exec: 201,
            page: None,
            led: LedValues::default(),
            pickup: false,
            color_led: false,
            mode,
            feedback,
        }
    }

    fn press(st: &mut State, m: &Mapping, value: u16) -> Vec<Action> {
        let c = resolve(st, &m.device, None, &m.midi);
        on_input(
            st,
            &m.device,
            &c,
            true,
            Input {
                addr: m.midi,
                value,
            },
            1.0,
        )
    }

    #[test]
    fn button_modes() {
        let tap = vec![Action::Tap { page: 1, exec: 201 }];
        let mut st = state();
        let m = button(note(8), ButtonMode::Latch, FeedbackAddr::default());
        st.midi.mappings.push(m.clone());
        // A hardware toggle sends on, then off: both are full presses.
        assert_eq!(press(&mut st, &m, 127), tap);
        assert_eq!(press(&mut st, &m, 0), tap);

        st.midi.mappings[0].mode = ButtonMode::Trigger;
        assert_eq!(press(&mut st, &m, 127), tap);
        assert!(press(&mut st, &m, 0).is_empty());

        st.midi.mappings[0].mode = ButtonMode::Momentary;
        assert_eq!(
            press(&mut st, &m, 0),
            vec![Action::Key {
                page: 1,
                exec: 201,
                pressed: false
            }]
        );
    }

    #[test]
    fn grandma3_keyword_makes_buttons_pick_an_executor() {
        let mut st = state();
        st.modules.ma_keys = true;
        let m = button(note(8), ButtonMode::Momentary, FeedbackAddr::default());
        st.midi.mappings.push(m.clone());
        let fader = Mapping {
            control: "F1".into(),
            kind: Kind::Fader,
            midi: cc(1),
            exec: 202,
            ..m.clone()
        };
        st.midi.mappings.push(fader);
        crate::ma_keys::on_event(&mut st, Some("Store".into()), Some("Store ".into()));

        // Buttons blink, lit or dark in turns; faders keep their feedback.
        let fb = device_feedback(&st, "Some Pad", None);
        let level = |name: &str| fb.iter().find(|(c, _)| c.name == name).unwrap().1.level;
        assert!(matches!(level(&m.control), Level::On | Level::Off));
        assert_eq!(blinking(feedback(&st, &m), false).level, Level::Off);
        assert_eq!(blinking(feedback(&st, &m), true).level, Level::On);
        assert_eq!(level("F1"), Level::Dim);

        // A fixed LED value instead of blinking.
        let keys = |enabled, led| DeviceKeys { enabled, led };
        st.midi.keys.insert("Some Pad".into(), keys(true, Some(21)));
        let fb = device_feedback(&st, "Some Pad", None);
        let led = |name: &str| fb.iter().find(|(c, _)| c.name == name).unwrap().1.led;
        assert_eq!(led(&m.control), Some(21));
        assert_eq!(led("F1"), None);
        // A controller that does not take part: normal feedback, normal keys.
        st.midi.keys.insert("Some Pad".into(), keys(false, None));
        let fb = device_feedback(&st, "Some Pad", None);
        let level = |name: &str| fb.iter().find(|(c, _)| c.name == name).unwrap().1.level;
        assert_eq!(level(&m.control), Level::Dim);
        assert_eq!(press(&mut st, &m, 127).len(), 1);
        assert_eq!(press(&mut st, &m, 0).len(), 1);
        assert_eq!(st.ma_keys.pick, None);
        st.midi.keys.clear();

        // The press picks the executor instead of pressing its key; the release is dropped.
        assert!(press(&mut st, &m, 127).is_empty());
        assert_eq!(st.ma_keys.pick.take(), Some((1, 201)));
        st.ma_keys.keyword = None; // the plugin cleared the command line
        assert!(press(&mut st, &m, 0).is_empty());
        // Afterwards the button is an executor key again.
        assert_eq!(
            press(&mut st, &m, 127),
            vec![Action::Key {
                page: 1,
                exec: 201,
                pressed: true
            }]
        );

        // Off only acts on running sequences: 201 is off, so it stays dark and does nothing.
        crate::ma_keys::on_event(&mut st, Some("Off".into()), Some("Off ".into()));
        let lit = |st: &State| {
            device_feedback(st, "Some Pad", None)
                .into_iter()
                .find(|(c, _)| c.name == m.control)
                .unwrap()
                .1
                .level
        };
        assert_eq!(lit(&st), Level::Off);
        assert!(press(&mut st, &m, 127).is_empty());
        assert!(press(&mut st, &m, 0).is_empty());
        assert_eq!(st.ma_keys.pick, None);
        st.apply_osc(OscEvent::SequenceKey {
            seq: 1,
            action: "Go+".into(),
            state: 1,
            text: "Seq 1;1 Cue".into(),
        });
        assert!(press(&mut st, &m, 127).is_empty());
        assert_eq!(st.ma_keys.pick.take(), Some((1, 201)));
        st.ma_keys.keyword = None;
        assert!(press(&mut st, &m, 0).is_empty());

        // Switched off: a keyword on the command line changes nothing.
        st.modules.ma_keys = false;
        crate::ma_keys::on_event(&mut st, Some("Store".into()), Some("Store ".into()));
        assert!(!st.ma_keys.armed());
        st.ma_keys.keyword = Some("Store".into());
        assert_eq!(press(&mut st, &m, 0).len(), 1);
        assert_eq!(st.ma_keys.pick, None);
    }

    #[test]
    fn mode_and_feedback_parse_and_stay_out_of_plain_mappings() {
        let m = button(note(8), ButtonMode::default(), FeedbackAddr::default());
        let text = toml::to_string(&m).unwrap();
        assert!(
            !text.contains("mode") && !text.contains("feedback"),
            "{text}"
        );
        let m: Mapping = toml::from_str(
            r#"
            device = "X"
            control = "Note 8 ch 11"
            kind = "button"
            exec = 201
            mode = "latch"
            midi = { type = "note", channel = 11, number = 8 }
            feedback = { channel = 1, number = 0 }
            "#,
        )
        .unwrap();
        assert_eq!(m.mode, ButtonMode::Latch);
        assert_eq!(
            m.feedback,
            FeedbackAddr {
                ty: None,
                channel: Some(1),
                number: Some(0)
            }
        );
    }

    #[test]
    fn feedback_goes_to_another_address() {
        let mut st = state();
        let fb = FeedbackAddr {
            ty: Some(MsgType::Cc),
            channel: Some(2),
            number: None,
        };
        let mut m = button(note(8), ButtonMode::Latch, fb);
        m.led = LedValues {
            on: Some(1),
            dim: Some(0),
            off: Some(0),
        };
        st.midi.mappings.push(m);
        let (c, f) = device_feedback(&st, "Some Pad", None).remove(0);
        // Input stays on note 8 ch 1; feedback is CC 8 on channel 2.
        assert_eq!(c.addr, Some(note(8)));
        assert_eq!(encode(None, &c, &f), vec![vec![0xb1, 8, 0]]);
        st.sequences.get_mut(&1).unwrap().playback = Playback::On;
        let (c, f) = device_feedback(&st, "Some Pad", None).remove(0);
        assert_eq!(encode(None, &c, &f), vec![vec![0xb1, 8, 1]]);
    }

    #[test]
    fn encoder_feedback_address_adds_a_ring() {
        let mut st = state();
        st.midi.mappings.push(Mapping {
            kind: Kind::Encoder,
            ..button(
                cc(20),
                ButtonMode::default(),
                FeedbackAddr {
                    ty: None,
                    channel: Some(5),
                    number: None,
                },
            )
        });
        let (c, f) = device_feedback(&st, "Some Pad", None).remove(0);
        assert!(is_motorised(&c));
        // Executor 201 has fader 100 %.
        assert_eq!(encode(None, &c, &f), vec![vec![0xb4, 20, 127]]);
    }

    #[test]
    fn move_keeps_distances() {
        let mk = |exec| Mapping {
            device: "d".into(),
            control: format!("c{exec}"),
            kind: Kind::Button,
            midi: Addr {
                ty: MsgType::Note,
                channel: 1,
                number: 1,
            },
            relative: Relative::default(),
            exec,
            page: None,
            led: LedValues::default(),
            pickup: false,
            color_led: false,
            mode: Default::default(),
            feedback: Default::default(),
        };
        let mut ms = [mk(203), mk(201), mk(205)];
        move_to(ms.iter_mut(), 301).unwrap();
        assert_eq!(
            ms.iter().map(|m| m.exec).collect::<Vec<_>>(),
            [303, 301, 305]
        );
        move_to(ms.iter_mut(), 1).unwrap();
        assert_eq!(ms.iter().map(|m| m.exec).collect::<Vec<_>>(), [3, 1, 5]);
        assert!(move_to(ms.iter_mut(), 0).is_err());
        assert!(move_to(std::iter::empty(), 101).is_err());
        assert_eq!(ms[1].exec, 1);
    }
}
