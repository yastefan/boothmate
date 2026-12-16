//! MIDI ports (midir) on a thread of their own: finds controllers, pairs each input with its
//! output, reconnects after unplugging, and on macOS offers a virtual "Boothmate" port pair.
//!
//! Hot-plug: Windows and Linux report the current ports on every scan. CoreMIDI only updates a
//! program's port list while the run loop of the thread that created its first MIDI client
//! runs, so on macOS a thread of its own creates that client and runs the loop (see `macos`).

use midir::{MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use std::collections::BTreeMap;
use std::sync::mpsc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

/// Name of the virtual ports and prefix of everything Boothmate opens.
pub const CLIENT: &str = "Boothmate";
/// Key of the virtual port pair.
pub const VIRTUAL: &str = "Boothmate (virtual)";

pub enum Cmd {
    /// Send to the output paired with this input port.
    Send { port: String, bytes: Vec<u8> },
    /// Ports switched off in the UI: closed and not opened again until switched back on.
    SetDisabled(Vec<String>),
    /// Close every controller port and open them again (the "Reconnect" button).
    Reconnect,
    /// The system's MIDI setup changed (macOS): scan now instead of at the next tick.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Rescan,
}

/// An input port and whether Boothmate uses it.
#[derive(Debug, Clone, PartialEq)]
pub struct PortStatus {
    pub name: String,
    pub enabled: bool,
    /// Open and delivering messages.
    pub open: bool,
    /// Has an output: connected for used ports, found for switched-off ones.
    pub output: bool,
}

#[derive(Debug)]
pub enum Event {
    /// A message from an input port.
    Message {
        port: String,
        bytes: Vec<u8>,
    },
    /// All inputs found, used or switched off.
    Ports(Vec<PortStatus>),
    /// An output was (re)connected: send all feedback again.
    OutputConnected(String),
    Error(String),
}

pub struct Options {
    pub virtual_port: bool,
    pub ignore: Vec<String>,
    /// Port names or profile ids not to open (switched off in the UI).
    pub disabled: Vec<String>,
    /// Port name patterns from device profiles, used to pair inputs with outputs.
    pub patterns: Vec<String>,
    /// Profile ids with their port name patterns, in profile order: a switched-off profile id
    /// keeps every port of that profile closed, also one plugged in later.
    pub profiles: Vec<(String, Vec<String>)>,
}

struct Port {
    _input: Option<MidiInputConnection<()>>,
    output: Option<MidiOutputConnection>,
}

pub fn spawn(opts: Options, events: UnboundedSender<Event>) -> mpsc::Sender<Cmd> {
    let (tx, rx) = mpsc::channel();
    #[cfg(target_os = "macos")]
    macos::watch(tx.clone());
    std::thread::Builder::new()
        .name("midi".into())
        .spawn(move || run(opts, events, rx))
        .expect("spawn MIDI thread");
    tx
}

fn run(mut opts: Options, events: UnboundedSender<Event>, rx: mpsc::Receiver<Cmd>) {
    let mut ports: BTreeMap<String, Port> = BTreeMap::new();
    let mut virtual_failed = false;
    let mut last_list = Vec::new();
    loop {
        let virtual_on = opts.virtual_port && !opts.disabled.iter().any(|d| d == VIRTUAL);
        if !virtual_on && ports.remove(VIRTUAL).is_some() {
            crate::log::info("MIDI: virtual port \"Boothmate\" closed");
        }
        if virtual_on && !virtual_failed && !ports.contains_key(VIRTUAL) {
            virtual_failed = !open_virtual(&mut ports, &events);
        }
        let mut list = scan(&opts, &mut ports, &events);
        if opts.virtual_port && !virtual_failed {
            let output = ports.get(VIRTUAL).is_some_and(|p| p.output.is_some());
            list.insert(
                0,
                PortStatus {
                    name: VIRTUAL.into(),
                    enabled: virtual_on,
                    open: virtual_on,
                    output: output || !virtual_on,
                },
            );
        }
        if list != last_list {
            let _ = events.send(Event::Ports(list.clone()));
            last_list = list;
        }
        // Handle sends until the next scan.
        let until = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            let left = until.saturating_duration_since(std::time::Instant::now());
            match rx.recv_timeout(left) {
                Ok(Cmd::Send { port, bytes }) => {
                    if let Some(out) = ports.get_mut(&port).and_then(|p| p.output.as_mut()) {
                        if let Err(e) = out.send(&bytes) {
                            // Unplugged and plugged in again between two scans: the name never
                            // went away, but the connection is dead. Open it again.
                            crate::log::info(&format!(
                                "MIDI: send to {port} failed ({e}), opening it again"
                            ));
                            if port != VIRTUAL {
                                ports.remove(&port);
                                break;
                            }
                        }
                    }
                }
                Ok(Cmd::SetDisabled(list)) => {
                    opts.disabled = list;
                    // Scan now, so the switch shows at once.
                    break;
                }
                Ok(Cmd::Reconnect) => {
                    let n = ports.keys().filter(|n| *n != VIRTUAL).count();
                    ports.retain(|name, _| name == VIRTUAL);
                    crate::log::info(&format!("MIDI: reconnecting ({n} ports closed)"));
                    break;
                }
                Ok(Cmd::Rescan) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

fn own(name: &str) -> bool {
    name.starts_with(CLIENT)
}

fn ignored(opts: &Options, name: &str) -> bool {
    let l = name.to_lowercase();
    own(name) || opts.ignore.iter().any(|i| l.contains(&i.to_lowercase()))
}

/// The part of a port name that inputs and outputs share: Windows names them
/// `MIDIIN2 (APC mini mk2)` / `MIDIOUT2 (APC mini mk2)`, macOS uses the same name for both.
fn core(name: &str) -> String {
    let n = name.trim();
    let n = match (n.find('('), n.rfind(')')) {
        (Some(a), Some(b)) if b > a && n.to_uppercase().starts_with("MIDI") => &n[a + 1..b],
        _ => n,
    };
    n.to_lowercase()
}

fn pair<'a>(opts: &Options, input: &str, outputs: &'a [String]) -> Option<&'a String> {
    if let Some(o) = outputs.iter().find(|o| *o == input) {
        return Some(o);
    }
    let c = core(input);
    if let Some(o) = outputs.iter().find(|o| core(o) == c) {
        return Some(o);
    }
    let l = input.to_lowercase();
    let pat = opts
        .patterns
        .iter()
        .find(|p| l.contains(&p.to_lowercase()))?;
    let pat = pat.to_lowercase();
    outputs.iter().find(|o| o.to_lowercase().contains(&pat))
}

fn disabled(opts: &Options, name: &str) -> bool {
    if opts.disabled.iter().any(|d| d == name) {
        return true;
    }
    // The first profile that matches the port is its profile (as in `profile_for`).
    let l = name.to_lowercase();
    opts.profiles
        .iter()
        .find(|(_, pats)| pats.iter().any(|p| l.contains(&p.to_lowercase())))
        .is_some_and(|(id, _)| opts.disabled.iter().any(|d| d == id))
}

/// Opens new inputs, closes unplugged and switched-off ones, and returns every input found.
fn scan(
    opts: &Options,
    ports: &mut BTreeMap<String, Port>,
    events: &UnboundedSender<Event>,
) -> Vec<PortStatus> {
    let Ok(probe) = MidiInput::new(CLIENT) else {
        return vec![];
    };
    let inputs: Vec<String> = probe
        .ports()
        .iter()
        .filter_map(|p| probe.port_name(p).ok())
        .filter(|n| !ignored(opts, n))
        .collect();
    let outputs: Vec<String> = MidiOutput::new(CLIENT)
        .map(|o| {
            o.ports()
                .iter()
                .filter_map(|p| o.port_name(p).ok())
                .filter(|n| !own(n))
                .collect()
        })
        .unwrap_or_default();

    // Unplugged or switched off: close.
    ports.retain(|name, _| {
        if name == VIRTUAL {
            return true;
        }
        if !inputs.contains(name) {
            crate::log::info(&format!("MIDI: input {name} gone"));
            return false;
        }
        if disabled(opts, name) {
            crate::log::info(&format!("MIDI: input {name} switched off"));
            return false;
        }
        true
    });
    for name in inputs.iter().filter(|n| !disabled(opts, n)) {
        if !ports.contains_key(name) {
            match connect_input(name, events) {
                Ok(conn) => {
                    crate::log::info(&format!("MIDI: input {name}"));
                    ports.insert(
                        name.clone(),
                        Port {
                            _input: Some(conn),
                            output: None,
                        },
                    );
                }
                Err(e) => {
                    let _ = events.send(Event::Error(format!("{name}: {e}")));
                    continue;
                }
            }
        }
        let port = ports.get_mut(name).expect("inserted above");
        if port.output.is_none() {
            if let Some(out_name) = pair(opts, name, &outputs) {
                match connect_output(out_name) {
                    Ok(conn) => {
                        crate::log::info(&format!("MIDI: output {out_name} for {name}"));
                        port.output = Some(conn);
                        let _ = events.send(Event::OutputConnected(name.clone()));
                    }
                    Err(e) => crate::log::debug(&format!("midi: output {out_name}: {e}")),
                }
            }
        }
    }
    inputs
        .iter()
        .map(|name| match ports.get(name) {
            Some(p) => PortStatus {
                name: name.clone(),
                enabled: true,
                open: true,
                output: p.output.is_some(),
            },
            None => PortStatus {
                name: name.clone(),
                enabled: !disabled(opts, name),
                open: false,
                output: pair(opts, name, &outputs).is_some(),
            },
        })
        .collect()
}

fn connect_input(
    name: &str,
    events: &UnboundedSender<Event>,
) -> Result<MidiInputConnection<()>, String> {
    let input = MidiInput::new(CLIENT).map_err(|e| e.to_string())?;
    let port = input
        .ports()
        .into_iter()
        .find(|p| input.port_name(p).ok().as_deref() == Some(name))
        .ok_or("port gone")?;
    let tx = events.clone();
    let key = name.to_string();
    input
        .connect(
            &port,
            "boothmate-in",
            move |_, bytes, _| {
                let _ = tx.send(Event::Message {
                    port: key.clone(),
                    bytes: bytes.to_vec(),
                });
            },
            (),
        )
        .map_err(|e| e.to_string())
}

fn connect_output(name: &str) -> Result<MidiOutputConnection, String> {
    let output = MidiOutput::new(CLIENT).map_err(|e| e.to_string())?;
    let port = output
        .ports()
        .into_iter()
        .find(|p| output.port_name(p).ok().as_deref() == Some(name))
        .ok_or("port gone")?;
    output
        .connect(&port, "boothmate-out")
        .map_err(|e| e.to_string())
}

/// Opens the virtual port pair; false when the system cannot (reported as an error once).
#[cfg(unix)]
fn open_virtual(ports: &mut BTreeMap<String, Port>, events: &UnboundedSender<Event>) -> bool {
    use midir::os::unix::{VirtualInput, VirtualOutput};
    let tx = events.clone();
    let input = MidiInput::new(CLIENT)
        .map_err(|e| e.to_string())
        .and_then(|i| {
            i.create_virtual(
                CLIENT,
                move |_, bytes, _| {
                    let _ = tx.send(Event::Message {
                        port: VIRTUAL.into(),
                        bytes: bytes.to_vec(),
                    });
                },
                (),
            )
            .map_err(|e| e.to_string())
        });
    let output = MidiOutput::new(CLIENT)
        .ok()
        .and_then(|o| o.create_virtual(CLIENT).ok());
    match input {
        Ok(conn) => {
            crate::log::info("MIDI: virtual port \"Boothmate\" open");
            let has_out = output.is_some();
            ports.insert(
                VIRTUAL.into(),
                Port {
                    _input: Some(conn),
                    output,
                },
            );
            if has_out {
                let _ = events.send(Event::OutputConnected(VIRTUAL.into()));
            }
            true
        }
        Err(e) => {
            let _ = events.send(Event::Error(format!("virtual port: {e}")));
            false
        }
    }
}

#[cfg(not(unix))]
fn open_virtual(_: &mut BTreeMap<String, Port>, _: &UnboundedSender<Event>) -> bool {
    // Windows has no virtual MIDI ports without a driver such as loopMIDI.
    false
}

/// CoreMIDI hot-plug on macOS. The first MIDI client of the process must be created on a
/// thread whose run loop runs, or the port list stays as it was at the first scan. This
/// thread creates it before the port thread touches MIDI, runs the loop for good (also while
/// MIDI is switched off, since the first client cannot move), and asks the current port thread
/// to scan when a device comes or goes.
#[cfg(target_os = "macos")]
mod macos {
    use super::Cmd;
    use std::sync::{mpsc, Mutex, Once};
    use std::time::Duration;

    /// The port thread that gets `Cmd::Rescan` (replaced when MIDI is switched off and on).
    static SINK: Mutex<Option<mpsc::Sender<Cmd>>> = Mutex::new(None);
    static START: Once = Once::new();

    pub fn watch(tx: mpsc::Sender<Cmd>) {
        *SINK.lock().unwrap() = Some(tx);
        START.call_once(|| {
            let (ready_tx, ready_rx) = mpsc::channel();
            let spawned = std::thread::Builder::new()
                .name("coremidi".into())
                .spawn(move || run(ready_tx));
            if spawned.is_ok() {
                // Wait until the client exists, so it is the first one of the process.
                let _ = ready_rx.recv_timeout(Duration::from_secs(2));
            }
        });
    }

    fn run(ready: mpsc::Sender<()>) {
        use core_foundation::runloop::{kCFRunLoopDefaultMode, CFRunLoop};
        use coremidi::Notification;
        let client = coremidi::Client::new_with_notifications(
            &format!("{} watch", super::CLIENT),
            |n: &Notification| {
                if matches!(
                    n,
                    Notification::SetupChanged
                        | Notification::ObjectAdded(_)
                        | Notification::ObjectRemoved(_)
                ) {
                    if let Some(tx) = SINK.lock().unwrap().as_ref() {
                        let _ = tx.send(Cmd::Rescan);
                    }
                }
            },
        );
        let _ = ready.send(());
        let _client = match client {
            Ok(c) => c,
            Err(e) => {
                crate::log::warn(&format!(
                    "MIDI: no CoreMIDI notifications ({e}): new controllers need a restart"
                ));
                return;
            }
        };
        loop {
            // SAFETY: reading an immutable CoreFoundation constant.
            let mode = unsafe { kCFRunLoopDefaultMode };
            let start = std::time::Instant::now();
            CFRunLoop::run_in_mode(mode, Duration::from_secs(60), false);
            // Returns at once if the loop has nothing to run: don't spin.
            if start.elapsed() < Duration::from_millis(100) {
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_inputs_with_outputs() {
        let opts = Options {
            virtual_port: false,
            ignore: vec!["IAC".into()],
            disabled: vec!["X-Touch".into(), "apc".into()],
            patterns: vec!["APC mini mk2".into()],
            profiles: vec![
                ("apc".into(), vec!["APC mini mk2".into()]),
                ("mcu".into(), vec!["MCU".into()]),
            ],
        };
        let outs = vec![
            "MIDIOUT2 (APC mini mk2)".to_string(),
            "X-Touch".to_string(),
            "APC mini mk2 Notes".to_string(),
        ];
        assert_eq!(pair(&opts, "X-Touch", &outs).unwrap(), "X-Touch");
        assert_eq!(
            pair(&opts, "MIDIIN2 (APC mini mk2)", &outs).unwrap(),
            "MIDIOUT2 (APC mini mk2)"
        );
        assert_eq!(
            pair(&opts, "APC mini mk2 Control", &outs).unwrap(),
            "MIDIOUT2 (APC mini mk2)"
        );
        assert_eq!(pair(&opts, "Other", &outs), None);
        assert!(ignored(&opts, "IAC Driver Bus 1"));
        assert!(ignored(&opts, "Boothmate"));
        assert!(disabled(&opts, "X-Touch") && !disabled(&opts, "X-Touch Ext"));
        // A switched-off profile id covers its ports.
        assert!(disabled(&opts, "MIDIIN2 (APC mini mk2)") && !disabled(&opts, "MCU Pro"));
    }
}
