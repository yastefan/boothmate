//! MIDI module: controllers in, executor actions out to grandMA3, feedback back to controllers.

pub mod device;
pub mod mapping;
pub mod msg;
pub mod ports;
pub mod preset;

use crate::App;
use device::{DeviceProfile, TEST_ID};
use mapping::{Fb, MappingFile};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// Port key of the test controller in the web UI.
pub const TEST_PORT: &str = "test";

/// Fader feedback waits this long after the last input on a control.
const HOLD: Duration = Duration::from_millis(400);
/// Feedback for a control goes out again this long after its last input (see `Device::resend`).
const RESEND: Duration = Duration::from_millis(150);

pub fn mappings_path(dir: &Path) -> PathBuf {
    dir.join("midi.toml")
}

pub fn load_mappings(dir: &Path) -> MappingFile {
    let path = mappings_path(dir);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return MappingFile::default();
    };
    match toml::from_str::<MappingFile>(&text) {
        Ok(f) => f,
        Err(e) => {
            crate::log::warn(&format!("MIDI: {}: {e}", path.display()));
            MappingFile::default()
        }
    }
}

fn save_mappings(dir: &Path, file: &MappingFile) {
    let text = match toml::to_string(file) {
        Ok(t) => format!("# MIDI mappings, written by Boothmate.\n\n{t}"),
        Err(e) => {
            crate::log::warn(&format!("MIDI: cannot save mappings: {e}"));
            return;
        }
    };
    let path = mappings_path(dir);
    if let Err(e) = std::fs::write(&path, text) {
        crate::log::warn(&format!("MIDI: cannot write {}: {e}", path.display()));
    }
}

/// A connected controller (or the test controller).
struct Device {
    id: String,
    profile: Option<DeviceProfile>,
    output: bool,
    touched: HashSet<String>,
    last_input: HashMap<String, Instant>,
    /// Last messages sent per control.
    sent: HashMap<String, Vec<Vec<u8>>>,
    /// Controls whose feedback goes out again at this time, even if unchanged.
    resend: HashMap<String, Instant>,
}

/// The device profile for a port, if one matches.
fn profile_for(port: &str, profiles: &[DeviceProfile]) -> Option<DeviceProfile> {
    if port == TEST_PORT {
        profiles.iter().find(|p| p.id == TEST_ID).cloned()
    } else {
        profiles
            .iter()
            .find(|p| p.id != TEST_ID && p.matches_port(port))
            .cloned()
    }
}

impl Device {
    fn new(port: &str, profiles: &[DeviceProfile]) -> Self {
        let profile = profile_for(port, profiles);
        Device {
            id: profile
                .as_ref()
                .map(|p| p.id.clone())
                .unwrap_or_else(|| port.to_string()),
            profile,
            output: port == TEST_PORT,
            touched: HashSet::new(),
            last_input: HashMap::new(),
            sent: HashMap::new(),
            resend: HashMap::new(),
        }
    }

    fn held(&self, control: &str, now: Instant) -> bool {
        self.touched.contains(control)
            || self
                .last_input
                .get(control)
                .is_some_and(|t| now.duration_since(*t) < HOLD)
    }
}

/// Runs MIDI while it is switched on. Switching it off drops the running part, which ends the
/// port thread and closes all ports. Mappings stay.
pub async fn run(app: Arc<App>, mut test_rx: mpsc::UnboundedReceiver<Vec<u8>>) {
    app.update(|st| {
        let file = load_mappings(&app.dir);
        st.midi.mappings = file.mapping;
        st.midi.colors = file.colors;
        st.midi.keys = file.keys;
        st.midi.disabled = app.config.midi.disabled.clone();
    });
    let mut first = true;
    loop {
        if !app.modules.borrow().midi {
            if first {
                crate::log::info("MIDI: off");
            }
            app.update(|st| {
                st.midi.devices.clear();
                st.midi.ports.clear();
            });
            tokio::select! {
                _ = app.wait_modules(|m| m.midi) => {}
                // Drop test controller input while off.
                _ = async { while test_rx.recv().await.is_some() {} } => return,
            }
        }
        first = false;
        tokio::select! {
            _ = run_on(app.clone(), &mut test_rx) => return,
            _ = app.wait_modules(|m| !m.midi) => {}
        }
        crate::log::info("MIDI: switched off");
        app.update(|st| {
            st.midi.devices.clear();
            st.midi.ports.clear();
            st.midi.learn = None;
            st.midi.last_input = None;
            st.midi.error = None;
        });
    }
}

async fn run_on(app: Arc<App>, test_rx: &mut mpsc::UnboundedReceiver<Vec<u8>>) {
    let profiles = device::load_all(&app.dir.join("devices"));
    crate::log::info(&format!(
        "MIDI: device profiles: {}",
        profiles
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    ));
    let (mut saved_rev, mut sent_disabled, mut reconnect) = {
        let st = app.state.lock().unwrap();
        (st.midi.rev, st.midi.disabled.clone(), st.midi.reconnect)
    };

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let cmd = ports::spawn(
        ports::Options {
            virtual_port: app.config.midi.virtual_port,
            ignore: app.config.midi.ignore.clone(),
            disabled: sent_disabled.clone(),
            patterns: profiles.iter().flat_map(|p| p.ports.clone()).collect(),
            profiles: profiles
                .iter()
                .filter(|p| p.id != TEST_ID)
                .map(|p| (p.id.clone(), p.ports.clone()))
                .collect(),
        },
        ev_tx,
    );

    let mut devices: BTreeMap<String, Device> = BTreeMap::new();
    devices.insert(TEST_PORT.into(), Device::new(TEST_PORT, &profiles));
    publish_devices(&app, &devices);

    let mut changes = app.changes.subscribe();
    let mut modules = app.modules.subscribe();
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    // Faster while buttons blink for a grandMA3 keyword (see `ma_keys`).
    let mut blink = tokio::time::interval(Duration::from_millis(50));
    blink.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let blinking = app.state.lock().unwrap().ma_keys.armed();
        tokio::select! {
            Some(ev) = ev_rx.recv() => match ev {
                ports::Event::Message { port, bytes } => {
                    if let Some(d) = devices.get_mut(&port) {
                        handle_input(&app, d, &bytes);
                    }
                }
                ports::Event::Ports(list) => {
                    devices.retain(|k, _| k == TEST_PORT || list.iter().any(|p| p.open && &p.name == k));
                    for p in list.iter().filter(|p| p.open) {
                        let d = devices.entry(p.name.clone()).or_insert_with(|| Device::new(&p.name, &profiles));
                        d.output = p.output;
                    }
                    publish_devices(&app, &devices);
                    publish_ports(&app, &list, &profiles);
                }
                ports::Event::OutputConnected(port) => {
                    if let Some(d) = devices.get_mut(&port) {
                        d.output = true;
                        d.sent.clear();
                    }
                    publish_devices(&app, &devices);
                }
                ports::Event::Error(e) => {
                    crate::log::warn(&format!("MIDI: {e}"));
                    app.update(|st| st.midi.error = Some(e));
                }
            },
            Some(bytes) = test_rx.recv() => {
                if !app.modules.borrow().virtual_controller {
                    continue;
                }
                if let Some(d) = devices.get_mut(TEST_PORT) {
                    handle_input(&app, d, &bytes);
                }
            }
            r = changes.changed() => if r.is_err() { return },
            r = modules.changed() => if r.is_err() { return } else { publish_devices(&app, &devices) },
            _ = tick.tick() => {}
            _ = blink.tick(), if blinking => {}
        }
        let (rev, disabled, want_reconnect) = {
            let st = app.state.lock().unwrap();
            (st.midi.rev, st.midi.disabled.clone(), st.midi.reconnect)
        };
        if want_reconnect != reconnect {
            reconnect = want_reconnect;
            let _ = cmd.send(ports::Cmd::Reconnect);
            // Reopened outputs send everything again anyway; this also covers the virtual port
            // and the test controller.
            for d in devices.values_mut() {
                d.sent.clear();
            }
            app.update(|st| st.midi.error = None);
        }
        if disabled != sent_disabled {
            let _ = cmd.send(ports::Cmd::SetDisabled(disabled.clone()));
            sent_disabled = disabled;
        }
        if rev != saved_rev {
            let file = {
                let st = app.state.lock().unwrap();
                MappingFile {
                    mapping: st.midi.mappings.clone(),
                    colors: st.midi.colors.clone(),
                    keys: st.midi.keys.clone(),
                }
            };
            save_mappings(&app.dir, &file);
            saved_rev = rev;
        }
        send_feedback(&app, &mut devices, &cmd);
    }
}

fn publish_devices(app: &App, devices: &BTreeMap<String, Device>) {
    let virtual_on = app.modules.borrow().virtual_controller;
    let list = devices
        .iter()
        .filter(|(port, _)| virtual_on || port.as_str() != TEST_PORT)
        .map(|(port, d)| mapping::DeviceInfo {
            id: d.id.clone(),
            port: port.clone(),
            name: d
                .profile
                .as_ref()
                .map(|p| p.name.clone())
                .unwrap_or_else(|| port.clone()),
            profile: d.profile.as_ref().map(|p| p.id.clone()),
            output: d.output,
        })
        .collect();
    app.update(|st| st.midi.devices = list);
}

fn publish_ports(app: &App, list: &[ports::PortStatus], profiles: &[DeviceProfile]) {
    let ports = list
        .iter()
        .map(|p| {
            let profile = profile_for(&p.name, profiles);
            mapping::PortInfo {
                port: p.name.clone(),
                name: profile
                    .as_ref()
                    .map(|x| x.name.clone())
                    .unwrap_or_else(|| p.name.clone()),
                profile: profile.map(|x| x.id),
                enabled: p.enabled,
                output: p.output,
            }
        })
        .collect();
    app.update(|st| st.midi.ports = ports);
}

fn handle_input(app: &Arc<App>, d: &mut Device, bytes: &[u8]) {
    let Some(input) = msg::parse(bytes) else {
        return;
    };
    let now = Instant::now();
    if let Some(c) = d.profile.as_ref().and_then(|p| p.touched(&input.addr)) {
        if input.value > 0 {
            d.touched.insert(c.name.clone());
        } else {
            d.touched.remove(&c.name);
            d.last_input.insert(c.name.clone(), now);
        }
        return;
    }
    let step = d.profile.as_ref().map(|p| p.encoder_step).unwrap_or(1.0);
    let mut actions = vec![];
    let mut pick = None;
    let mut read_only = false;
    let mut through_zero = false;
    let mut name = String::new();
    let mut autopilot_key = false;
    app.update(|st| {
        if crate::autopilot::on_midi(st, &d.id, &input) {
            autopilot_key = true;
            return;
        }
        let control = mapping::resolve(st, &d.id, d.profile.as_ref(), &input.addr);
        let generic = d
            .profile
            .as_ref()
            .and_then(|p| p.control(&control.name))
            .is_none();
        name = control.name.clone();
        actions = mapping::on_input(st, &d.id, &control, generic, input, step);
        pick = st.ma_keys.pick.take();
        read_only = st.connections.profile_fallback;
        if let Some(a) = actions.first() {
            let exec = mapping::action_exec(a);
            st.autopilot
                .touched(Some(exec), format!("{} on executor {exec}", control.name));
        }
        if !read_only {
            for a in &actions {
                through_zero |= mapping::apply_local(st, a);
            }
        }
        if read_only && (!actions.is_empty() || pick.is_some()) {
            st.midi.error =
                Some("grandMA3 version without verified profile: MIDI is read-only".into());
        }
    });
    if autopilot_key {
        d.sent.remove(crate::autopilot::KEY_LED);
        return;
    }
    // Many controllers light their own LED on press or release (and hardware toggles keep their
    // own state), so the LED may no longer show what Boothmate sent last. Send the feedback
    // again now and once more after the controller is done with the press.
    d.sent.remove(&name);
    d.resend.insert(name.clone(), now + RESEND);
    d.last_input.insert(name, now);
    crate::log::debug(&format!("midi: {} {:?} -> {actions:?}", d.id, input));
    if let Some((page, exec)) = pick.filter(|_| !read_only) {
        crate::ma_keys::send_pick(app, page, exec);
    }
    if !read_only {
        let delay = match actions.first() {
            Some(mapping::Action::Key { .. } | mapping::Action::Tap { .. }) => {
                Some(crate::plugin::KEY_REFRESH)
            }
            Some(_) => Some(crate::plugin::FADER_REFRESH),
            None => None,
        };
        for a in actions {
            crate::osc::send_action(app, &a);
        }
        if through_zero {
            // Moved away from or to 0: the sequence may have switched on or off just now.
            crate::plugin::refresh_soon(app);
        }
        if let Some(delay) = delay {
            // grandMA3 does not report what OSC input did (a key toggling a sequence, a fader
            // at 0 switching it off), so ask the plugin to read the page again afterwards.
            crate::plugin::refresh_after(app, delay);
        }
    }
}

fn send_feedback(
    app: &App,
    devices: &mut BTreeMap<String, Device>,
    cmd: &std::sync::mpsc::Sender<ports::Cmd>,
) {
    let now = Instant::now();
    let st = app.state.lock().unwrap().clone();
    let mut shown: BTreeMap<String, BTreeMap<String, Fb>> = BTreeMap::new();
    for (port, d) in devices.iter_mut() {
        let due: Vec<String> = d
            .resend
            .iter()
            .filter(|(_, t)| **t <= now)
            .map(|(k, _)| k.clone())
            .collect();
        for k in due {
            d.resend.remove(&k);
            d.sent.remove(&k);
        }
        let list = mapping::device_feedback(&st, &d.id, d.profile.as_ref());
        let entry = shown.entry(d.id.clone()).or_default();
        for (c, fb) in list {
            // The hold only keeps motor commands away from a fader under the user's hand. The
            // shown value follows the state, which keeps Boothmate's own fader values (see
            // `State::local_until`); freezing it showed the value from before the move.
            let held = mapping::is_motorised(&c) && d.held(&c.name, now);
            if fb != Fb::default() {
                entry.insert(c.name.clone(), fb.clone());
            }
            if !d.output || port == TEST_PORT || held {
                continue;
            }
            let msgs = mapping::encode(d.profile.as_ref(), &c, &fb);
            if msgs.is_empty() || d.sent.get(&c.name) == Some(&msgs) {
                continue;
            }
            for bytes in &msgs {
                let _ = cmd.send(ports::Cmd::Send {
                    port: port.clone(),
                    bytes: bytes.clone(),
                });
            }
            d.sent.insert(c.name.clone(), msgs);
        }
    }
    // The autopilot key: lit while running, dim (if the device has no dim, off) while paused.
    if let Some(k) = &st.autopilot.rules.key {
        let value = match (st.autopilot.rules.on, st.autopilot.view.state.as_str()) {
            (false, _) => 0,
            (true, "paused") => 32,
            _ => 127,
        };
        for (port, d) in devices.iter_mut() {
            if d.id != k.device || !d.output || port == TEST_PORT {
                continue;
            }
            let msgs = vec![k.midi.encode(value)];
            if d.sent.get(crate::autopilot::KEY_LED) == Some(&msgs) {
                continue;
            }
            for bytes in &msgs {
                let _ = cmd.send(ports::Cmd::Send {
                    port: port.clone(),
                    bytes: bytes.clone(),
                });
            }
            d.sent.insert(crate::autopilot::KEY_LED.to_string(), msgs);
        }
    }
    shown.retain(|_, m| !m.is_empty());
    if shown != st.midi.feedback {
        app.update(|st| st.midi.feedback = shown);
    }
}
