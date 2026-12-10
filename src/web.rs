//! Small web UI: one page that shows the live state, fed by server-sent events.

use crate::midi::device::{Kind, Relative};
use crate::midi::mapping::{self, Learn};
use crate::App;
use axum::extract::{Path, State as Ax};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;
use tokio_stream::wrappers::WatchStream;
use tokio_stream::{Stream, StreamExt};

const INDEX: &str = include_str!("web/index.html");

/// The addresses a browser can open for `listen`, and whether only this computer can reach
/// it. An unspecified address (`0.0.0.0`) lists the computer's network addresses.
pub fn urls(listen: &str) -> (Vec<String>, bool) {
    let Ok(addr) = listen.parse::<std::net::SocketAddr>() else {
        return (vec![format!("http://{listen}/")], false);
    };
    let port = addr.port();
    if !addr.ip().is_unspecified() {
        return (vec![format!("http://{addr}/")], addr.ip().is_loopback());
    }
    let mut urls: Vec<String> = netdev::get_interfaces()
        .iter()
        .filter(|i| i.is_up() && !i.is_loopback())
        .flat_map(|i| i.ipv4.iter().map(|n| n.addr()))
        .filter(|ip| !ip.is_link_local())
        .map(|ip| format!("http://{ip}:{port}/"))
        .collect();
    urls.sort();
    urls.dedup();
    if urls.is_empty() {
        urls.push(format!("http://127.0.0.1:{port}/"));
    }
    (urls, false)
}

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route(
            "/",
            get(|| async { Html(INDEX.replace("{{version}}", env!("CARGO_PKG_VERSION"))) }),
        )
        .route("/api/state", get(state))
        .route("/api/events", get(events))
        .route("/api/resync", post(resync))
        .route("/api/show", post(show_window))
        .route("/api/midi/learn", post(learn))
        .route("/api/midi/assign", post(assign))
        .route("/api/midi/mapping", post(edit_mapping))
        .route("/api/midi/test", post(test_midi))
        .route("/api/midi/port", post(set_port))
        .route("/api/midi/colors", post(set_colors))
        .route("/api/midi/keys", post(set_keys))
        .route("/api/midi/presets", get(list_presets))
        .route("/api/midi/preset/save", post(save_preset))
        .route("/api/midi/preset/load", post(load_preset))
        .route("/api/midi/preset/delete", post(delete_preset))
        .route("/api/midi/preset/export/{*file}", get(export_preset))
        .route("/api/midi/preset/import", post(import_preset))
        .route("/api/cdj/simulate", post(simulate_cdj))
        .route("/api/cdj/record", post(record_cdj))
        .route("/api/cdj/track/{key}", get(cdj_track))
        .route("/api/tempo", post(set_tempo))
        .route("/api/autopilot", post(set_autopilot))
        .route("/api/autopilot/switch", post(switch_autopilot))
        .route("/api/autopilot/scan", post(scan_autopilot))
        .route("/api/autopilot/learn", post(learn_autopilot))
        .route("/api/autopilot/create", post(create_autopilot))
        .route("/api/autopilot/palette", post(palette_autopilot))
        .route("/api/autopilot/look", post(look_autopilot))
        .route("/api/timecode", post(set_timecode))
        .route("/api/log", post(recent_log))
        .route("/api/modules", post(set_modules))
        .route("/api/plugin", get(plugin_info))
        .route("/api/plugin/install", post(install_plugin))
        .route("/api/plugin/update", post(update_plugin))
        .route("/api/ma3/setup", post(ma3_setup))
        .with_state(app)
}

async fn state(Ax(app): Ax<Arc<App>>) -> impl IntoResponse {
    Json(app.state.lock().unwrap().clone())
}

async fn resync(Ax(app): Ax<Arc<App>>) -> impl IntoResponse {
    app.resync.notify_waiters();
    "ok"
}

/// Brings the Boothmate window to the front. A second start of Boothmate calls this and
/// quits, so starting it again while it runs in the tray shows the running one.
async fn show_window(Ax(app): Ax<Arc<App>>) -> impl IntoResponse {
    match app.show_window.get() {
        Some(show) => {
            show();
            (axum::http::StatusCode::OK, "ok")
        }
        None => (axum::http::StatusCode::NOT_FOUND, "no window"),
    }
}

#[derive(Deserialize)]
struct LearnReq {
    /// false stops learning.
    on: bool,
    #[serde(default = "yes")]
    follow: bool,
}

fn yes() -> bool {
    true
}

async fn learn(Ax(app): Ax<Arc<App>>, Json(r): Json<LearnReq>) -> impl IntoResponse {
    app.update(|st| {
        st.midi.learn = r.on.then(|| Learn {
            follow: r.follow,
            ..Default::default()
        })
    });
    "ok"
}

#[derive(Deserialize)]
struct AssignReq {
    exec: u32,
}

async fn assign(Ax(app): Ax<Arc<App>>, Json(r): Json<AssignReq>) -> impl IntoResponse {
    let mut result = Ok(());
    app.update(|st| result = mapping::assign(st, r.exec));
    match result {
        Ok(()) => (StatusCode::OK, "ok".to_string()),
        Err(e) => (StatusCode::CONFLICT, e),
    }
}

#[derive(Deserialize)]
struct MappingReq {
    /// One mapping, or several with `indices` (the same change for all of them).
    #[serde(default)]
    index: Option<usize>,
    #[serde(default)]
    indices: Vec<usize>,
    #[serde(default)]
    delete: bool,
    /// true: follow the current page.
    follow: Option<bool>,
    /// A fixed page.
    page: Option<u32>,
    kind: Option<Kind>,
    relative: Option<Relative>,
    /// Replaces the LED values (empty object = device defaults).
    led: Option<mapping::LedValues>,
    /// Sets single LED values and keeps the others (several mappings at once).
    led_set: Option<mapping::LedValues>,
    /// Faders pick up the grandMA3 value.
    pickup: Option<bool>,
    /// Buttons take LED values from the controller's colour table.
    color_led: Option<bool>,
    /// Buttons: momentary, latch or trigger.
    mode: Option<mapping::ButtonMode>,
    /// Replaces the feedback address (empty object = the input address).
    feedback: Option<mapping::FeedbackAddr>,
}

#[derive(Deserialize)]
struct ColorsReq {
    device: String,
    colors: Vec<mapping::ColorLed>,
}

/// Replaces a controller's colour table (LED values by executor colour).
#[derive(Deserialize)]
struct KeysReq {
    device: String,
    #[serde(flatten)]
    keys: mapping::DeviceKeys,
}

/// grandMA3 keys on one controller: takes part or not, blink or a fixed LED value.
async fn set_keys(Ax(app): Ax<Arc<App>>, Json(r): Json<KeysReq>) -> impl IntoResponse {
    if r.device.is_empty() {
        return (StatusCode::BAD_REQUEST, "pick a controller");
    }
    if r.keys.led.is_some_and(|v| v > 127) {
        return (StatusCode::BAD_REQUEST, "LED values are 0-127");
    }
    app.update(|st| {
        if r.keys.is_default() {
            st.midi.keys.remove(&r.device);
        } else {
            st.midi.keys.insert(r.device.clone(), r.keys);
        }
        st.midi.rev += 1;
    });
    (StatusCode::OK, "ok")
}

async fn set_colors(Ax(app): Ax<Arc<App>>, Json(r): Json<ColorsReq>) -> impl IntoResponse {
    if r.device.is_empty() {
        return (StatusCode::BAD_REQUEST, "pick a controller");
    }
    if r.colors.iter().any(|c| {
        c.color != mapping::NO_COLOR && crate::midi::device::parse_color(&c.color).is_none()
    }) {
        return (
            StatusCode::BAD_REQUEST,
            "colours must be #rrggbb or \"none\"",
        );
    }
    app.update(|st| {
        if r.colors.is_empty() {
            st.midi.colors.remove(&r.device);
        } else {
            st.midi.colors.insert(r.device.clone(), r.colors.clone());
        }
        st.midi.rev += 1;
    });
    (StatusCode::OK, "ok")
}

async fn edit_mapping(Ax(app): Ax<Arc<App>>, Json(r): Json<MappingReq>) -> impl IntoResponse {
    let mut indices = r.indices.clone();
    indices.extend(r.index);
    indices.sort_unstable();
    indices.dedup();
    let mut found = false;
    app.update(|st| {
        let n = st.midi.mappings.len();
        if indices.is_empty() || indices.iter().any(|i| *i >= n) {
            return;
        }
        found = true;
        if r.delete {
            for i in indices.iter().rev() {
                st.midi.mappings.remove(*i);
            }
        } else {
            for i in &indices {
                edit_one(&mut st.midi.mappings[*i], &r);
            }
        }
        let mappings = &st.midi.mappings;
        st.midi.pickup_wait.retain(|w| {
            mappings
                .iter()
                .any(|m| m.pickup && m.device == w.device && m.control == w.control)
        });
        st.midi.rev += 1;
    });
    if found {
        (StatusCode::OK, "ok")
    } else {
        (StatusCode::NOT_FOUND, "no such mapping")
    }
}

fn edit_one(m: &mut mapping::Mapping, r: &MappingReq) {
    if r.follow == Some(true) {
        m.page = None;
    }
    if let Some(p) = r.page {
        m.page = Some(p);
    }
    if let Some(k) = r.kind {
        m.kind = k;
    }
    if let Some(rel) = r.relative {
        m.relative = rel;
    }
    if let Some(led) = r.led {
        m.led = led;
    }
    if let Some(set) = r.led_set {
        m.led.on = set.on.or(m.led.on);
        m.led.dim = set.dim.or(m.led.dim);
        m.led.off = set.off.or(m.led.off);
    }
    if let Some(p) = r.pickup {
        m.pickup = p;
    }
    if let Some(c) = r.color_led {
        m.color_led = c;
    }
    if let Some(mode) = r.mode {
        m.mode = mode;
    }
    if let Some(f) = r.feedback {
        m.feedback = f;
    }
}

#[derive(Deserialize)]
struct PortReq {
    port: String,
    enabled: bool,
}

/// Uses a MIDI controller (port) or switches it off, and saves the list to boothmate.toml.
async fn set_port(Ax(app): Ax<Arc<App>>, Json(r): Json<PortReq>) -> impl IntoResponse {
    let mut list = vec![];
    app.update(|st| {
        st.midi.disabled.retain(|p| p != &r.port);
        if !r.enabled {
            st.midi.disabled.push(r.port.clone());
        }
        if let Some(p) = st.midi.ports.iter_mut().find(|p| p.port == r.port) {
            p.enabled = r.enabled;
        }
        list = st.midi.disabled.clone();
    });
    let value = toml::Value::Array(list.into_iter().map(toml::Value::String).collect());
    match crate::config::save_value(&app.dir, "midi", "disabled", &value.to_string()) {
        Ok(()) => (StatusCode::OK, "ok".to_string()),
        Err(e) => {
            crate::log::warn(&format!("settings: {e}"));
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Switched, but not saved: {e}"),
            )
        }
    }
}

async fn list_presets(Ax(app): Ax<Arc<App>>) -> impl IntoResponse {
    Json(crate::midi::preset::list(&app.dir))
}

#[derive(Deserialize)]
struct PresetReq {
    #[serde(default)]
    name: String,
    #[serde(default)]
    file: String,
    /// Device id (profile id or port name) to save from or load onto.
    #[serde(default)]
    device: String,
    #[serde(default)]
    replace: bool,
}

/// Saves the mappings of one controller as a preset in presets/.
async fn save_preset(Ax(app): Ax<Arc<App>>, Json(r): Json<PresetReq>) -> impl IntoResponse {
    let (all, colors, keys) = {
        let st = app.state.lock().unwrap();
        let colors = st.midi.colors.get(&r.device).cloned().unwrap_or_default();
        let keys = st.midi.keys.get(&r.device).copied();
        (st.midi.mappings.clone(), colors, keys)
    };
    match crate::midi::preset::save(&app.dir, &r.name, &r.device, &all, &colors, keys) {
        Ok(file) => {
            crate::log::info(&format!("MIDI: saved preset {file}"));
            (StatusCode::OK, file)
        }
        Err(e) => (StatusCode::BAD_REQUEST, e),
    }
}

/// Loads a preset onto a controller (adds, or replaces its mappings).
async fn load_preset(Ax(app): Ax<Arc<App>>, Json(r): Json<PresetReq>) -> impl IntoResponse {
    if r.device.is_empty() {
        return (StatusCode::BAD_REQUEST, "pick a controller".to_string());
    }
    let preset = match crate::midi::preset::read(&app.dir, &r.file) {
        Ok(p) => p,
        Err(e) => return (StatusCode::BAD_REQUEST, e),
    };
    let mut n = 0;
    app.update(|st| {
        n = crate::midi::preset::apply(&preset, &r.device, r.replace, &mut st.midi.mappings);
        if !preset.colors.is_empty() {
            st.midi
                .colors
                .insert(r.device.clone(), preset.colors.clone());
        }
        if let Some(k) = preset.keys {
            st.midi.keys.insert(r.device.clone(), k);
        }
        st.midi.rev += 1;
    });
    crate::log::info(&format!(
        "MIDI: loaded preset {} onto {} ({n} mappings)",
        preset.name, r.device
    ));
    (StatusCode::OK, format!("{n} mappings loaded"))
}

async fn delete_preset(Ax(app): Ax<Arc<App>>, Json(r): Json<PresetReq>) -> impl IntoResponse {
    match crate::midi::preset::delete(&app.dir, &r.file) {
        Ok(()) => (StatusCode::OK, "ok".to_string()),
        Err(e) => (StatusCode::BAD_REQUEST, e),
    }
}

/// A preset file as a download.
async fn export_preset(Ax(app): Ax<Arc<App>>, Path(file): Path<String>) -> impl IntoResponse {
    match crate::midi::preset::text(&app.dir, &file) {
        Ok(text) => {
            let name: String = file
                .trim_start_matches(crate::midi::preset::BUILTIN)
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
                .collect();
            (
                StatusCode::OK,
                [
                    (
                        axum::http::header::CONTENT_TYPE,
                        "application/toml; charset=utf-8".to_string(),
                    ),
                    (
                        axum::http::header::CONTENT_DISPOSITION,
                        format!("attachment; filename=\"{name}\""),
                    ),
                ],
                text,
            )
                .into_response()
        }
        Err(e) => (StatusCode::NOT_FOUND, e).into_response(),
    }
}

#[derive(Deserialize)]
struct ImportReq {
    /// File name it came from (used when the preset has no name).
    #[serde(default)]
    name: String,
    text: String,
}

async fn import_preset(Ax(app): Ax<Arc<App>>, Json(r): Json<ImportReq>) -> impl IntoResponse {
    match crate::midi::preset::import(&app.dir, &r.name, &r.text) {
        Ok(file) => {
            crate::log::info(&format!("MIDI: imported preset {file}"));
            (StatusCode::OK, file)
        }
        Err(e) => (StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize)]
struct TestReq {
    bytes: Vec<u8>,
}

/// A message from the test controller in the web UI.
async fn test_midi(Ax(app): Ax<Arc<App>>, Json(r): Json<TestReq>) -> impl IntoResponse {
    let _ = app.midi_test.send(r.bytes);
    "ok"
}

#[derive(Deserialize)]
struct SimReq {
    on: bool,
}

/// Switches the DJ Link simulator (two fake players and a mixer) on or off.
async fn simulate_cdj(Ax(app): Ax<Arc<App>>, Json(r): Json<SimReq>) -> impl IntoResponse {
    app.update(|st| st.cdj.simulator = r.on);
    "ok"
}

/// Starts or stops recording DJ Link packets to logs/.
async fn record_cdj(Ax(app): Ax<Arc<App>>, Json(r): Json<SimReq>) -> impl IntoResponse {
    app.update(|st| st.cdj.record = r.on);
    "ok"
}

/// The bundled plugin version and the grandMA3 libraries it can be copied to.
/// Track data (waveform, beat grid, cues, phrases) by the key in the player's `meta`.
async fn cdj_track(Ax(app): Ax<Arc<App>>, Path(key): Path<String>) -> impl IntoResponse {
    match app.tracks.get(&key) {
        Some(t) => (
            [(axum::http::header::CACHE_CONTROL, "max-age=3600")],
            Json(serde_json::to_value(&*t).unwrap_or_default()),
        )
            .into_response(),
        None => (StatusCode::NOT_FOUND, "no such track").into_response(),
    }
}

async fn plugin_info(Ax(app): Ax<Arc<App>>) -> impl IntoResponse {
    Json(crate::setup::plugin_info(&app.dir))
}

#[derive(Deserialize)]
struct SetupReq {
    #[serde(default)]
    apply: bool,
}

/// Reads the OSC and Art-Net setup in grandMA3 again, or fixes it (through the plugin).
async fn ma3_setup(Ax(app): Ax<Arc<App>>, Json(r): Json<SetupReq>) -> impl IntoResponse {
    match crate::plugin::request_setup(&app, r.apply) {
        Ok(()) => (StatusCode::OK, "ok".to_string()),
        Err(e) => (StatusCode::CONFLICT, e),
    }
}

#[derive(Deserialize)]
struct InstallReq {
    library: String,
}

/// Copies the plugin into a grandMA3 library.
async fn install_plugin(Ax(app): Ax<Arc<App>>, Json(r): Json<InstallReq>) -> impl IntoResponse {
    match crate::setup::install(&app.dir, &r.library) {
        Ok(m) => (StatusCode::OK, m),
        Err(e) => (StatusCode::BAD_REQUEST, e),
    }
}

/// Asks the running plugin to replace itself with the bundled one (plugin 0.4.0+).
async fn update_plugin(Ax(app): Ax<Arc<App>>) -> impl IntoResponse {
    match crate::plugin_update::request(&app) {
        Ok(m) => (StatusCode::OK, m),
        Err(e) => (StatusCode::CONFLICT, e),
    }
}

#[derive(Deserialize)]
struct ModulesReq {
    midi: Option<bool>,
    cdj: Option<bool>,
    virtual_controller: Option<bool>,
    ma_keys: Option<bool>,
}

/// Switches MIDI, DJ Link, the virtual controller or grandMA3 keys on or off and saves it to boothmate.toml.
async fn set_modules(Ax(app): Ax<Arc<App>>, Json(r): Json<ModulesReq>) -> impl IntoResponse {
    let mut saves = vec![];
    app.modules.send_modify(|m| {
        if let Some(v) = r.midi {
            m.midi = v;
            saves.push(("midi", "enabled", v));
        }
        if let Some(v) = r.cdj {
            m.cdj = v;
            saves.push(("cdj", "enabled", v));
        }
        if let Some(v) = r.virtual_controller {
            m.virtual_controller = v;
            saves.push(("midi", "virtual_controller", v));
        }
        if let Some(v) = r.ma_keys {
            m.ma_keys = v;
            saves.push(("ma", "keys", v));
        }
    });
    let m = *app.modules.borrow();
    app.update(|st| {
        st.modules = m;
        if !m.ma_keys {
            st.ma_keys.keyword = None;
            st.ma_keys.text = None;
        }
    });
    if r.ma_keys.is_some() {
        crate::ma_keys::send_setting(&app);
    }
    for (section, key, v) in saves {
        if let Err(e) =
            crate::config::save_value(&app.dir, section, key, if v { "true" } else { "false" })
        {
            crate::log::warn(&format!("settings: {e}"));
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Switched, but not saved: {e}"),
            );
        }
    }
    (StatusCode::OK, "ok".to_string())
}

#[derive(Deserialize)]
struct LogReq {
    #[serde(default)]
    after: u64,
}

/// Recent log lines (info and warnings) after a sequence number.
async fn recent_log(Json(r): Json<LogReq>) -> impl IntoResponse {
    Json(crate::log::recent(r.after))
}

/// Switches Art-Net timecode on or off (until restart; the default is in boothmate.toml).
async fn set_timecode(Ax(app): Ax<Arc<App>>, Json(r): Json<SimReq>) -> impl IntoResponse {
    app.update(|st| st.timecode.on = r.on);
    "ok"
}

/// Replaces the tempo rules and saves them to tempo.toml.
async fn set_tempo(
    Ax(app): Ax<Arc<App>>,
    Json(rules): Json<crate::tempo::TempoFile>,
) -> impl IntoResponse {
    if let Err(e) = crate::tempo::save(&app.dir, &rules) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("cannot save tempo.toml: {e}"),
        );
    }
    app.update(|st| {
        st.tempo.rules = rules;
        st.tempo.sent.clear();
    });
    (StatusCode::OK, "ok".to_string())
}

/// Replaces the autopilot settings and saves them to autopilot.toml. The look prefix or palette
/// name may have changed, so the sequences are read again.
async fn set_autopilot(
    Ax(app): Ax<Arc<App>>,
    Json(mut rules): Json<crate::autopilot::AutoFile>,
) -> impl IntoResponse {
    rules.fixed_level = rules.fixed_level.clamp(1, 4);
    rules.bars = rules.bars.clamp(1, 256);
    if let Err(e) = crate::autopilot::save(&app.dir, &rules) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("cannot save autopilot.toml: {e}"),
        );
    }
    let rescan = {
        let st = app.state.lock().unwrap();
        let old = &st.autopilot.rules;
        old.prefix != rules.prefix || old.palette != rules.palette
    };
    app.update(|st| st.autopilot.rules = rules);
    if rescan {
        crate::autopilot::request_scan(&app);
    }
    (StatusCode::OK, "ok".to_string())
}

#[derive(Deserialize)]
struct ApSwitch {
    /// on, off, toggle (like the MIDI key), resume.
    to: String,
}

async fn switch_autopilot(Ax(app): Ax<Arc<App>>, Json(r): Json<ApSwitch>) -> impl IntoResponse {
    app.update(|st| {
        let ap = &mut st.autopilot;
        match r.to.as_str() {
            "on" => ap.rules.on = true,
            "off" => ap.rules.on = false,
            "resume" => ap.resume_now = true,
            _ => crate::autopilot::toggle(ap),
        }
    });
    "ok"
}

async fn scan_autopilot(Ax(app): Ax<Arc<App>>) -> impl IntoResponse {
    if !app.state.lock().unwrap().autopilot.supported {
        return (
            StatusCode::CONFLICT,
            format!(
                "Needs plugin {} or later in grandMA3.",
                crate::autopilot::PLUGIN
            ),
        );
    }
    crate::autopilot::request_scan(&app);
    (StatusCode::OK, "ok".to_string())
}

#[derive(Deserialize)]
struct ApPalette {
    /// Palette cue to call and keep, none = back to one per track.
    cue: Option<f32>,
}

async fn palette_autopilot(Ax(app): Ax<Arc<App>>, Json(r): Json<ApPalette>) -> impl IntoResponse {
    match crate::autopilot::pick_palette(&app, r.cue) {
        Ok(()) => (StatusCode::OK, "ok".to_string()),
        Err(e) => (StatusCode::CONFLICT, e),
    }
}

#[derive(Deserialize)]
struct ApLook {
    /// Look sequence to switch to and keep, none = rotate again.
    seq: Option<u32>,
}

async fn look_autopilot(Ax(app): Ax<Arc<App>>, Json(r): Json<ApLook>) -> impl IntoResponse {
    match crate::autopilot::pick_look(&app, r.seq) {
        Ok(()) => (StatusCode::OK, "ok".to_string()),
        Err(e) => (StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize)]
struct ApLearn {
    on: bool,
    /// Forget the learned key.
    #[serde(default)]
    clear: bool,
}

async fn learn_autopilot(Ax(app): Ax<Arc<App>>, Json(r): Json<ApLearn>) -> impl IntoResponse {
    app.update(|st| {
        st.autopilot.learning = r.on;
        if r.clear {
            st.autopilot.rules.key = None;
        }
    });
    "ok"
}

#[derive(Deserialize)]
struct ApCreate {
    /// Name without the prefix.
    name: String,
    /// The palette sequence instead of a look.
    #[serde(default)]
    palette: bool,
}

/// Asks the plugin to create a look sequence (cues 1-4 and 3.5) or the palette sequence.
async fn create_autopilot(Ax(app): Ax<Arc<App>>, Json(r): Json<ApCreate>) -> impl IntoResponse {
    let st = app.state.lock().unwrap();
    if !st.connections.plugin_connected || !st.autopilot.supported {
        return (
            StatusCode::CONFLICT,
            format!(
                "Needs the grandMA3 plugin {} or later.",
                crate::autopilot::PLUGIN
            ),
        );
    }
    let rules = &st.autopilot.rules;
    let name = if r.palette {
        rules.palette.clone()
    } else {
        let n = r.name.trim();
        if n.is_empty() || n.contains('"') {
            return (StatusCode::BAD_REQUEST, "Give the look a name.".to_string());
        }
        format!("{}{n}", rules.prefix)
    };
    let op = serde_json::json!({ "op": "ap_create", "name": name, "palette": r.palette });
    drop(st);
    let _ = app.plugin_ops.send(op.to_string());
    (StatusCode::OK, "ok".to_string())
}

/// Sends the whole state on every change, at most 30 times a second.
async fn events(Ax(app): Ax<Arc<App>>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let stream = WatchStream::new(app.changes.subscribe())
        .throttle(Duration::from_millis(33))
        .map(move |_| {
            let json = serde_json::to_string(&*app.state.lock().unwrap()).unwrap_or_default();
            Ok(Event::default().data(json))
        });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

#[cfg(test)]
mod tests {
    use super::urls;

    #[test]
    fn web_urls() {
        assert_eq!(
            urls("127.0.0.1:8088"),
            (vec!["http://127.0.0.1:8088/".to_string()], true)
        );
        assert_eq!(
            urls("192.168.1.20:80"),
            (vec!["http://192.168.1.20:80/".to_string()], false)
        );
        let (all, local) = urls("0.0.0.0:8088");
        assert!(!local && !all.is_empty());
        assert!(all.iter().all(|u| u.ends_with(":8088/")));
    }
}
