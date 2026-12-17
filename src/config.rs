//! `boothmate.toml`: global settings, read from the data folder next to the binary.

use serde::Deserialize;
use std::path::Path;

/// Written to the data folder on first start when no config exists.
pub const DEFAULT_CONFIG: &str = r#"# Boothmate settings. Restart Boothmate after a change.

[osc]
# Where grandMA3 sends its OSC output (OSC line with Send = Yes).
listen = "127.0.0.1:9001"
# Where Boothmate sends executor keys and faders: a second OSC line with Receive = Yes.
send = "127.0.0.1:8000"
# The OSC lines' Prefix in grandMA3, without slashes (empty = none).
prefix = ""

[plugin]
# The Boothmate Lua plugin inside grandMA3. On a separate machine, set the console IP here
# and start the plugin with  Plugin "boothmate" "bind=0.0.0.0 token=<secret>".
host = "127.0.0.1"
port = 9002
token = ""

[ma]
# grandMA3 profile from ma-profiles/. "auto" picks it from the version the plugin reports.
profile = "auto"
# grandMA3 keys on controller executors: press Store (Edit, ...) in grandMA3, the mapped executor
# buttons blink, and the next button press picks that executor. Needs plugin 0.6.0. Also
# switchable in the web UI.
keys = false
# The grandMA3 keywords that make the buttons blink (empty = Store, Edit, Assign, Delete, Label,
# Update, Off, Goto, Select).
keywords = []
# Per controller (MIDI tab, saved in midi.toml): take part or not, blink or a fixed LED value.

[midi]
# MIDI controllers. Off = no MIDI thread and no port scanning. Also switchable in the web UI.
enabled = true
# The virtual controller in the web UI (MIDI tab), for trying mappings without hardware.
virtual_controller = false
# macOS: offer a virtual MIDI port "Boothmate" for software controllers.
virtual_port = true
# MIDI ports to leave alone (parts of the name), e.g. ["IAC", "Network"]. Hidden in the web UI.
ignore = []
# Controllers switched off in the web UI (full port names, or profile ids from devices/). They stay
# listed there, also while they are not plugged in.
disabled = []

[cdj]
# Pioneer Pro DJ Link, read-only: finds CDJs and mixers on the network and reads tempo and beats.
# Off (the default) = no sockets and no timers. Switch it on in the web UI (CDJs tab): the
# choice is saved here.
enabled = false
# Network interface for DJ Link, by name ("en5", "Ethernet 2") or IP. Empty = the one the first
# CDJ or mixer is seen on.
interface = ""
# Announce Boothmate as a silent virtual player, so players also send play state, track and beat
# number. It never controls a player.
status = true
# Device number of that virtual player, 7-15: outside the player numbers, so it never takes a
# CDJ's place.
player = 7

[timecode]
# Experimental: the CDJ playhead as Art-Net timecode (ArtTimeCode) for grandMA3 timecode shows.
# Stream 0 = tempo master, stream n = player n. Can also be switched on in the web UI.
enabled = false
# Where to send: grandMA3's Art-Net interface (IP:6454) or a broadcast address.
target = "127.0.0.1:6454"
# 24, 25 or 30.
fps = 30

[link]
# Ableton Link: Boothmate joins the Link session of Ableton Live, Resolume, Traktor and other Link
# apps on the local network. Off (the default) = no sockets and no timers. Also switchable in the
# web UI (CDJs & Link tab).
enabled = false
# CDJs -> Link: the tempo master's tempo and bar phase go into the session (the CDJs win). Off =
# Boothmate only listens, e.g. for speed masters that follow Link.
output = true
# The session starts and stops with the tempo master (for apps with Start/Stop Sync on).
start_stop = false

[web]
# "0.0.0.0:8088" = reachable from other devices (tablet, laptop), e.g. when Boothmate runs on a
# Raspberry Pi. They then need the access token below; this computer itself never does.
listen = "127.0.0.1:8088"
# Access token for other devices. Created on the first start with a network address.
token = ""
# Open the Boothmate window (macOS, Windows). Off = only the web UI; open it in a browser.
# The web UI is always there too, also with the window.
window = true
# The live bar (Live tab or tray menu): where it was, and whether it opens with Boothmate
# (tray menu "Open Live Bar at Start"), e.g. in a club where nobody touches the computer.
live_bar = []
live_bar_at_start = false

[updates]
# Look up the newest release on GitHub and show a hint with a download link when there is one.
# The web UI asks GitHub directly, at most every 6 hours; offline it only says so. Also
# switchable in the web UI (Status tab).
check = true
"#;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub osc: Osc,
    pub plugin: Plugin,
    pub ma: Ma,
    pub midi: Midi,
    pub cdj: Cdj,
    pub timecode: Timecode,
    pub link: LinkConfig,
    pub web: Web,
    pub updates: Updates,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Updates {
    pub check: bool,
}

impl Default for Updates {
    fn default() -> Self {
        Self { check: true }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Timecode {
    pub enabled: bool,
    pub target: String,
    pub fps: u8,
}

impl Default for Timecode {
    fn default() -> Self {
        Self {
            enabled: false,
            target: "127.0.0.1:6454".into(),
            fps: 30,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct LinkConfig {
    pub enabled: bool,
    pub output: bool,
    pub start_stop: bool,
}

impl Default for LinkConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            output: true,
            start_stop: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Cdj {
    pub enabled: bool,
    pub interface: String,
    pub status: bool,
    pub player: u8,
}

impl Default for Cdj {
    fn default() -> Self {
        Self {
            enabled: false,
            interface: String::new(),
            status: true,
            player: 7,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Midi {
    pub enabled: bool,
    pub virtual_controller: bool,
    pub virtual_port: bool,
    pub ignore: Vec<String>,
    pub disabled: Vec<String>,
}

impl Default for Midi {
    fn default() -> Self {
        Self {
            enabled: true,
            virtual_controller: false,
            virtual_port: true,
            ignore: vec![],
            disabled: vec![],
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Osc {
    pub listen: String,
    pub send: String,
    pub prefix: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Plugin {
    pub host: String,
    pub port: u16,
    pub token: String,
    /// "Set up in grandMA3" also makes the show start the plugin when it is loaded.
    pub autostart: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Ma {
    pub profile: String,
    /// grandMA3 keys on controller executors (see `ma_keys`).
    pub keys: bool,
    pub keywords: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Web {
    pub listen: String,
    /// Asked from browsers on other devices; requests from this computer never need it.
    pub token: String,
    /// Show the web UI in a native window (macOS, Windows).
    pub window: bool,
    /// Live bar (small always-on-top window): `[x, y, width]` in logical pixels, empty = not
    /// placed yet. Saved by the window when the bar closes or Boothmate quits.
    pub live_bar: Vec<f64>,
    /// Open the live bar when Boothmate starts (tray menu).
    pub live_bar_at_start: bool,
}

impl Default for Osc {
    fn default() -> Self {
        Self {
            listen: "127.0.0.1:9001".into(),
            send: "127.0.0.1:8000".into(),
            prefix: String::new(),
        }
    }
}

impl Default for Plugin {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".into(),
            port: 9002,
            token: String::new(),
            autostart: true,
        }
    }
}

impl Default for Ma {
    fn default() -> Self {
        Self {
            profile: "auto".into(),
            keys: false,
            keywords: vec![],
        }
    }
}

impl Default for Web {
    fn default() -> Self {
        Self {
            listen: "127.0.0.1:8088".into(),
            token: String::new(),
            window: true,
            live_bar: vec![],
            live_bar_at_start: false,
        }
    }
}

impl Config {
    /// Loads `boothmate.toml` from `dir`, creating it with defaults if it does not exist.
    pub fn load_or_create(dir: &Path) -> Result<Self, String> {
        let path = dir.join("boothmate.toml");
        if !path.exists() {
            // Linux has no window: the web UI is the way in, usually from another device (a
            // Raspberry Pi next to the console). Protected by the access token.
            let text = if cfg!(target_os = "linux") {
                DEFAULT_CONFIG.replace(
                    "listen = \"127.0.0.1:8088\"",
                    "listen = \"0.0.0.0:8088\"",
                )
            } else {
                DEFAULT_CONFIG.to_string()
            };
            std::fs::write(&path, text)
                .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_parses() {
        let c: Config = toml::from_str(DEFAULT_CONFIG).unwrap();
        assert_eq!(c.osc.listen, "127.0.0.1:9001");
        assert_eq!(c.plugin.port, 9002);
        assert_eq!(c.ma.profile, "auto");
        assert_eq!(c.osc.send, "127.0.0.1:8000");
        assert!(c.midi.virtual_port);
        assert!(!c.cdj.enabled && c.cdj.status);
        assert_eq!(c.cdj.player, 7);
        assert!(c.updates.check);
    }

    #[test]
    fn partial_config_uses_defaults() {
        let c: Config = toml::from_str("[web]\nlisten = \"0.0.0.0:80\"").unwrap();
        assert_eq!(c.web.listen, "0.0.0.0:80");
        assert!(c.web.window && c.updates.check);
        assert_eq!(c.osc.listen, "127.0.0.1:9001");
    }

    #[test]
    fn live_bar_place() {
        let c: Config = toml::from_str("[web]\nlive_bar = [40, 30.5, 900]\nlive_bar_at_start = true").unwrap();
        assert_eq!(c.web.live_bar, vec![40.0, 30.5, 900.0]);
        assert!(c.web.live_bar_at_start);
        let c: Config = toml::from_str("").unwrap();
        assert!(c.web.live_bar.is_empty() && !c.web.live_bar_at_start);
    }
}

/// Sets `key = value` in `[section]` of the TOML text, keeping comments and everything else.
/// Adds the key (after the section header) or the section (at the end) when missing.
pub fn set_value(text: &str, section: &str, key: &str, value: &str) -> String {
    let header = format!("[{section}]");
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let Some(start) = lines.iter().position(|l| l.trim() == header) else {
        let mut out = text.trim_end().to_string();
        out.push_str(&format!("\n\n{header}\n{key} = {value}\n"));
        return out;
    };
    let end = lines[start + 1..]
        .iter()
        .position(|l| l.trim_start().starts_with('['))
        .map_or(lines.len(), |i| start + 1 + i);
    let is_key = |l: &str| {
        let t = l.trim_start();
        t.strip_prefix(key)
            .is_some_and(|r| r.trim_start().starts_with('='))
    };
    match (start + 1..end).find(|&i| is_key(&lines[i])) {
        Some(i) => lines[i] = format!("{key} = {value}"),
        None => lines.insert(start + 1, format!("{key} = {value}")),
    }
    let mut out = lines.join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Saves one setting to `boothmate.toml` in the data folder.
pub fn save_value(dir: &Path, section: &str, key: &str, value: &str) -> Result<(), String> {
    let path = dir.join("boothmate.toml");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    std::fs::write(&path, set_value(&text, section, key, value))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

#[cfg(test)]
mod edit_tests {
    use super::*;

    #[test]
    fn set_value_keeps_comments() {
        let t =
            "# top\n[midi]\n# on or off\nenabled = true\nignore = []\n\n[cdj]\nenabled = true\n";
        let out = set_value(t, "cdj", "enabled", "false");
        assert_eq!(
            out,
            "# top\n[midi]\n# on or off\nenabled = true\nignore = []\n\n[cdj]\nenabled = false\n"
        );
        let out = set_value(&out, "midi", "virtual_controller", "true");
        assert!(out.contains("[midi]\nvirtual_controller = true\n# on or off"));
        let out = set_value(&out, "timecode", "enabled", "true");
        assert!(out.ends_with("[timecode]\nenabled = true\n"));
        let c: Config = toml::from_str(&out).unwrap();
        assert!(!c.cdj.enabled && c.midi.virtual_controller && c.timecode.enabled);
    }

    #[test]
    fn default_config_parses() {
        let c: Config = toml::from_str(DEFAULT_CONFIG).unwrap();
        assert!(c.midi.enabled && !c.midi.virtual_controller && !c.cdj.enabled);
        assert!(c.midi.disabled.is_empty());
    }

    #[test]
    fn set_value_writes_disabled_ports() {
        let list = vec![
            "APC mini mk2 \"A\"".to_string(),
            "Boothmate (virtual)".to_string(),
        ];
        let value = toml::Value::Array(list.iter().cloned().map(toml::Value::String).collect());
        let out = set_value(DEFAULT_CONFIG, "midi", "disabled", &value.to_string());
        let c: Config = toml::from_str(&out).unwrap();
        assert_eq!(c.midi.disabled, list);
    }
}
