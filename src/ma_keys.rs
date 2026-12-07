//! grandMA3 keys on controller executors: press Store (Edit, Assign, ...) in grandMA3, the
//! mapped executor buttons on the controller blink, and the next button press picks that
//! executor, as if its key had been pressed on the console.
//!
//! An executor key sent over OSC does not complete grandMA3's command line (it runs the key
//! function), so the plugin (0.6.0+) does the work: it watches the command line and reports the
//! keyword (`{"ev":"modifier"}`), and on a pick (`{"op":"modifier_exec"}`) it clears the line
//! with Esc and runs `<command line> Page x.y` itself. grandMA3 still asks its own questions
//! (Store: Merge, Overwrite, Create second cue ...). Esc in grandMA3 ends the blinking.

use crate::state::State;
use crate::App;
use serde::Serialize;
use serde_json::json;

/// First plugin version that watches the command line.
pub const PLUGIN: &str = "0.6.0";

/// Keywords used when `ma.keywords` is not set.
pub const DEFAULT_KEYWORDS: &[&str] = &[
    "Store", "Edit", "Assign", "Delete", "Label", "Update", "Off", "Goto", "Select",
];

/// Which executors a keyword can act on: only their buttons light up and pick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Every mapped button, empty executors too (Store creates, Edit and Assign open the
    /// assign menu on an empty executor).
    All,
    /// Executors with an object.
    Assigned,
    /// Running sequences (and groups or masters above 0).
    Running,
}

/// Keyword -> target. Keywords not listed act on every mapped button.
pub const TARGETS: &[(&str, Target)] = &[
    ("Store", Target::All),
    ("Assign", Target::All),
    ("Edit", Target::All),
    ("Label", Target::Assigned),
    ("Delete", Target::Assigned),
    ("Goto", Target::Assigned),
    ("Select", Target::Assigned),
    ("Off", Target::Running),
    // Update needs an active cue (grandMA3 manual, Update Cues).
    ("Update", Target::Running),
];

pub fn target(keyword: &str) -> Target {
    TARGETS
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(keyword))
        .map_or(Target::All, |(_, t)| *t)
}

impl Target {
    /// Whether an executor showing `level` (see `mapping::feedback`) is a target.
    pub fn matches(self, level: crate::midi::mapping::Level) -> bool {
        use crate::midi::mapping::Level;
        match self {
            Target::All => true,
            Target::Assigned => level != Level::Off,
            Target::Running => level == Level::On,
        }
    }
}

/// Half a blink period: the LEDs are on for this long, then off for this long.
pub const BLINK_MS: u64 = 250;

#[derive(Debug, Clone, Default, Serialize)]
pub struct MaKeys {
    /// The connected plugin can do it.
    pub supported: bool,
    /// The keyword waiting on grandMA3's command line (only while the option is on).
    pub keyword: Option<String>,
    /// The whole command line, e.g. `Store /Merge `.
    pub text: Option<String>,
    /// Executor picked by a button press, for the MIDI runtime to send.
    #[serde(skip)]
    pub pick: Option<(u32, u32)>,
    /// Controls (device, control) whose next release belongs to a pick and must not reach
    /// grandMA3 as a key release.
    #[serde(skip)]
    pub swallow: Vec<(String, String)>,
}

impl MaKeys {
    pub fn armed(&self) -> bool {
        self.keyword.is_some()
    }
}

/// Whether blinking LEDs are lit at `now_ms`.
pub fn blink_on(now_ms: u64) -> bool {
    (now_ms / BLINK_MS).is_multiple_of(2)
}

/// The keywords from the config, or the defaults.
pub fn keywords(config: &crate::config::Config) -> Vec<String> {
    if config.ma.keywords.is_empty() {
        DEFAULT_KEYWORDS.iter().map(|k| k.to_string()).collect()
    } else {
        config.ma.keywords.clone()
    }
}

/// Tells the plugin whether to watch the command line, if it can.
pub fn send_setting(app: &App) {
    let st = app.state.lock().unwrap();
    if !st.connections.plugin_connected || !st.ma_keys.supported {
        return;
    }
    let on = st.modules.ma_keys;
    drop(st);
    let op = json!({ "op": "modifier", "enabled": on, "keywords": keywords(&app.config) });
    let _ = app.plugin_ops.send(op.to_string());
}

/// A `{"ev":"modifier"}` from the plugin.
pub fn on_event(st: &mut State, keyword: Option<String>, text: Option<String>) {
    let keyword = keyword.filter(|_| st.modules.ma_keys);
    st.ma_keys.text = text.filter(|_| keyword.is_some());
    st.ma_keys.keyword = keyword;
}

/// Sends a picked executor to the plugin. Stops the blinking at once: the plugin clears the
/// command line, and a second press until then would find nothing to complete.
pub fn send_pick(app: &App, page: u32, exec: u32) {
    let kw = app.state.lock().unwrap().ma_keys.keyword.clone();
    crate::log::info(&format!(
        "grandMA3 keys: {} Page {page}.{exec}",
        kw.as_deref().unwrap_or("?")
    ));
    app.update(|st| {
        st.ma_keys.keyword = None;
        st.ma_keys.text = None;
    });
    let op = json!({ "op": "modifier_exec", "page": page, "exec": exec });
    let _ = app.plugin_ops.send(op.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blinks_in_half_periods() {
        assert!(blink_on(0));
        assert!(blink_on(BLINK_MS - 1));
        assert!(!blink_on(BLINK_MS));
        assert!(blink_on(2 * BLINK_MS));
    }

    #[test]
    fn targets_by_keyword() {
        use crate::midi::mapping::Level;
        assert_eq!(target("Store"), Target::All);
        assert_eq!(target("edit"), Target::All);
        assert_eq!(target("Label"), Target::Assigned);
        assert_eq!(target("Off"), Target::Running);
        assert_eq!(target("Unknown"), Target::All);
        assert!(Target::Assigned.matches(Level::Dim) && !Target::Assigned.matches(Level::Off));
        assert!(Target::Running.matches(Level::On) && !Target::Running.matches(Level::Dim));
    }

    #[test]
    fn keyword_only_counts_while_the_option_is_on() {
        let mut st = State::default();
        on_event(&mut st, Some("Store".into()), Some("Store ".into()));
        assert!(!st.ma_keys.armed());
        st.modules.ma_keys = true;
        on_event(&mut st, Some("Store".into()), Some("Store ".into()));
        assert_eq!(st.ma_keys.keyword.as_deref(), Some("Store"));
        assert_eq!(st.ma_keys.text.as_deref(), Some("Store "));
        on_event(&mut st, None, None);
        assert!(!st.ma_keys.armed());
        assert_eq!(st.ma_keys.text, None);
    }

    #[test]
    fn default_keywords_when_none_configured() {
        let c = crate::config::Config::default();
        assert_eq!(keywords(&c)[0], "Store");
        assert_eq!(keywords(&c).len(), DEFAULT_KEYWORDS.len());
    }
}
