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

/// Which release download fits this build (`Boothmate-<platform>.zip` / `.tar.gz`), for the
/// update hint in the web UI. Empty: none, the hint links to the release page.
const PLATFORM: &str = if cfg!(target_os = "macos") {
    "mac"
} else if cfg!(windows) {
    "win"
} else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    "linux-arm64"
} else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    "linux-x86_64"
} else {
    ""
};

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
            get(|| async {
                Html(
                    INDEX
                        .replace("{{version}}", env!("CARGO_PKG_VERSION"))
                        .replace("{{platform}}", PLATFORM),
                )
            }),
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
        .route("/api/midi/reconnect", post(reconnect_midi))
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
        .route("/api/network", get(get_network).post(set_network))
        .route("/api/restart", post(restart))
        .layer(axum::middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app)
}

const COOKIE: &str = "boothmate_token";

/// A new access token: 12 characters from the OS-seeded hasher (no extra dependency).
pub fn new_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    const ABC: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut out = String::new();
    for _ in 0..2 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        );
        let mut n = h.finish();
        for _ in 0..6 {
            out.push(ABC[(n % ABC.len() as u64) as usize] as char);
            n /= ABC.len() as u64;
        }
    }
    format!("{}-{}", &out[..6], &out[6..])
}

/// The token a request brings: `?token=` or the cookie.
fn request_token(req: &axum::extract::Request) -> (Option<String>, bool) {
    let query = req.uri().query().unwrap_or("").split('&').find_map(|kv| {
        kv.strip_prefix("token=").map(|v| v.replace("%2D", "-").replace("%2d", "-"))
    });
    if query.is_some() {
        return (query, true);
    }
    let cookie = req
        .headers()
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix(COOKIE)?.strip_prefix('=').map(str::to_string));
    (cookie, false)
}

/// Requests from this computer pass. Others need the access token (web.token): once as
/// `?token=` (or typed into the page this returns), then from the cookie it sets.
async fn guard(
    Ax(app): Ax<Arc<App>>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let token = &app.config.web.token;
    if peer.ip().is_loopback() || token.is_empty() {
        return next.run(req).await;
    }
    let (given, from_query) = request_token(&req);
    let ok = given.as_deref() == Some(token.as_str());
    if ok && from_query {
        // Set the cookie and drop the token from the address bar.
        return axum::response::Response::builder()
            .status(StatusCode::SEE_OTHER)
            .header(axum::http::header::LOCATION, req.uri().path())
            .header(
                axum::http::header::SET_COOKIE,
                format!("{COOKIE}={token}; Path=/; Max-Age=31536000; SameSite=Strict; HttpOnly"),
            )
            .body(axum::body::Body::empty())
            .unwrap();
    }
    if ok {
        return next.run(req).await;
    }
    if req.uri().path().starts_with("/api/") {
        return (StatusCode::UNAUTHORIZED, "access token needed").into_response();
    }
    let wrong = if from_query { "<p class=e>Wrong token.</p>" } else { "" };
    (StatusCode::UNAUTHORIZED, Html(LOGIN.replace("{{wrong}}", wrong))).into_response()
}

const LOGIN: &str = r#"<!doctype html><html><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1"><title>Boothmate</title>
<style>body{background:#121114;color:#e9e5dc;font:15px system-ui,sans-serif;display:grid;place-items:center;min-height:90vh;margin:0}
form{background:#18161a;border:1px solid #2d2932;border-left:3px solid #93713d;border-radius:12px;padding:20px 22px;max-width:340px}
h1{font-size:18px;margin:0 0 8px}p{color:#a39e96;margin:0 0 14px}.e{color:#f08a7a}
input{font:inherit;padding:6px 8px;border-radius:6px;border:1px solid #3c3841;background:#242228;color:inherit;width:11em}
button{font:inherit;padding:6px 12px;border-radius:6px;border:0;background:#e0a84a;color:#1b1407;margin-left:6px}</style></head>
<body><form method="get" action="/"><h1>Boothmate</h1>
<p>Enter the access token. It is in the grandMA3 tab on the computer that runs Boothmate, and in <code>boothmate.toml</code> (<code>web.token</code>).</p>
{{wrong}}<input name="token" autofocus autocomplete="off" placeholder="xxxxxx-xxxxxx"><button>Open</button></form></body></html>"#;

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
    /// Moves the mappings like Move in grandMA3: the lowest executor lands here.
    move_to: Option<u32>,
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
    let mut err = None;
    app.update(|st| {
        let n = st.midi.mappings.len();
        if indices.is_empty() || indices.iter().any(|i| *i >= n) {
            return;
        }
        found = true;
        if let Some(start) = r.move_to {
            let picked = st
                .midi
                .mappings
                .iter_mut()
                .enumerate()
                .filter(|(i, _)| indices.binary_search(i).is_ok())
                .map(|(_, m)| m);
            if let Err(e) = mapping::move_to(picked, start) {
                err = Some(e);
                return;
            }
        }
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
    if let Some(e) = err {
        (StatusCode::BAD_REQUEST, e)
    } else if found {
        (StatusCode::OK, "ok".to_string())
    } else {
        (StatusCode::NOT_FOUND, "no such mapping".to_string())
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

/// Closes and reopens every MIDI controller and sends all LEDs, faders and rings again.
async fn reconnect_midi(Ax(app): Ax<Arc<App>>) -> impl IntoResponse {
    app.update(|st| st.midi.reconnect += 1);
    (StatusCode::OK, "ok".to_string())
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
    /// Load: move the preset so its lowest executor lands here.
    #[serde(default)]
    start: Option<u32>,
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
    let mut res = Ok(0);
    app.update(|st| {
        res = crate::midi::preset::apply(
            &preset,
            &r.device,
            r.replace,
            r.start,
            &mut st.midi.mappings,
        );
        if res.is_err() {
            return;
        }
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
    let n = match res {
        Ok(n) => n,
        Err(e) => return (StatusCode::BAD_REQUEST, e),
    };
    let first = preset.mapping.iter().map(|m| m.exec).min();
    let moved = match (first, r.start) {
        (Some(f), Some(s)) if f != s => format!(", moved from {f} to {s}"),
        _ => String::new(),
    };
    crate::log::info(&format!(
        "MIDI: loaded preset {} onto {} ({n} mappings{moved})",
        preset.name, r.device
    ));
    (StatusCode::OK, format!("{n} mappings loaded{moved}"))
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
    update_check: Option<bool>,
    link: Option<bool>,
    link_output: Option<bool>,
    link_start_stop: Option<bool>,
}

/// Switches MIDI, DJ Link, Ableton Link (and its options), the virtual controller, grandMA3 keys or the update check on or off and saves it to boothmate.toml.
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
        if let Some(v) = r.update_check {
            m.update_check = v;
            saves.push(("updates", "check", v));
        }
        if let Some(v) = r.link {
            m.link = v;
            saves.push(("link", "enabled", v));
        }
        if let Some(v) = r.link_output {
            m.link_output = v;
            saves.push(("link", "output", v));
        }
        if let Some(v) = r.link_start_stop {
            m.link_start_stop = v;
            saves.push(("link", "start_stop", v));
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

/// Network settings as the Network card shows them.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
struct Network {
    /// The web UI is reachable from other devices.
    web_network: bool,
    /// grandMA3's computer; empty = this computer.
    ma_host: String,
    token: String,
}

fn host_of(addr: &str) -> &str {
    addr.rsplit_once(':').map_or(addr, |(h, _)| h)
}

fn port_of(addr: &str, default: u16) -> u16 {
    addr.rsplit_once(':').and_then(|(_, p)| p.parse().ok()).unwrap_or(default)
}

fn is_local(host: &str) -> bool {
    host.is_empty() || host == "localhost" || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

impl Network {
    fn of(c: &crate::config::Config) -> Self {
        Self {
            web_network: !is_local(host_of(&c.web.listen)),
            ma_host: if is_local(&c.plugin.host) { String::new() } else { c.plugin.host.clone() },
            token: c.web.token.clone(),
        }
    }

    /// What to type in grandMA3 to start the plugin for these settings.
    fn plugin_command(&self, port: u16) -> String {
        let mut args = vec![];
        if !self.ma_host.is_empty() {
            args.push("bind=0.0.0.0".to_string());
        }
        if port != 9002 {
            args.push(format!("port={port}"));
        }
        if !self.ma_host.is_empty() {
            args.push(format!("token={}", self.token));
        }
        if args.is_empty() {
            r#"Plugin "boothmate""#.into()
        } else {
            format!(r#"Plugin "boothmate" "{}""#, args.join(" "))
        }
    }
}

/// Boothmate can restart itself: Unix without the native window (a Pi, a server).
fn can_restart(app: &App) -> bool {
    cfg!(unix) && app.show_window.get().is_none()
}

async fn get_network(Ax(app): Ax<Arc<App>>) -> impl IntoResponse {
    let saved = match crate::config::Config::load_or_create(&app.dir) {
        Ok(c) => c,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    };
    let running = Network::of(&app.config);
    let next = Network::of(&saved);
    Json(serde_json::json!({
        "plugin_command": next.plugin_command(saved.plugin.port),
        "restart_needed": running != next || saved.osc.listen != app.config.osc.listen || saved.osc.send != app.config.osc.send,
        "can_restart": can_restart(&app),
        "running": running,
        "saved": next,
        "ports": {
            "web": port_of(&saved.web.listen, 8088),
            "osc_in": port_of(&saved.osc.listen, 9001),
            "osc_out": port_of(&saved.osc.send, 8000),
            "plugin": saved.plugin.port,
        },
    }))
    .into_response()
}

#[derive(Deserialize)]
struct NetworkReq {
    web_network: bool,
    /// Empty = grandMA3 runs on this computer.
    #[serde(default)]
    ma_host: String,
    #[serde(default)]
    new_token: bool,
}

/// The boothmate.toml values for the Network card's choices: (section, key, TOML value).
fn network_values(
    c: &crate::config::Config,
    r: &NetworkReq,
    token: &str,
) -> Vec<(&'static str, &'static str, String)> {
    let remote = !is_local(&r.ma_host);
    let q = |s: String| format!("\"{s}\"");
    let web_host = if r.web_network { "0.0.0.0" } else { "127.0.0.1" };
    let ma = if remote { r.ma_host.as_str() } else { "127.0.0.1" };
    let osc_host = if remote { "0.0.0.0" } else { "127.0.0.1" };
    vec![
        ("web", "listen", q(format!("{web_host}:{}", port_of(&c.web.listen, 8088)))),
        ("web", "token", q(token.into())),
        ("plugin", "host", q(ma.into())),
        ("plugin", "token", q(if remote { token.into() } else { String::new() })),
        ("osc", "listen", q(format!("{osc_host}:{}", port_of(&c.osc.listen, 9001)))),
        ("osc", "send", q(format!("{ma}:{}", port_of(&c.osc.send, 8000)))),
    ]
}

/// Saves the Network card's settings to boothmate.toml. They apply after a restart.
async fn set_network(Ax(app): Ax<Arc<App>>, Json(mut r): Json<NetworkReq>) -> impl IntoResponse {
    r.ma_host = r.ma_host.trim().to_string();
    if !r.ma_host.chars().all(|c| c.is_ascii_alphanumeric() || ".-".contains(c)) {
        return (StatusCode::BAD_REQUEST, "Not an IP address or host name.".to_string());
    }
    let saved = match crate::config::Config::load_or_create(&app.dir) {
        Ok(c) => c,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let needs_token = r.web_network || !is_local(&r.ma_host);
    let token = if r.new_token || (needs_token && saved.web.token.is_empty()) {
        new_token()
    } else {
        saved.web.token.clone()
    };
    for (section, key, value) in network_values(&saved, &r, &token) {
        if let Err(e) = crate::config::save_value(&app.dir, section, key, &value) {
            return (StatusCode::INTERNAL_SERVER_ERROR, e);
        }
    }
    crate::log::info("settings: network settings saved, they apply after a restart");
    (StatusCode::OK, "ok".into())
}

/// Restarts Boothmate in place (same binary and arguments), so new network settings apply.
async fn restart(Ax(app): Ax<Arc<App>>) -> impl IntoResponse {
    if !can_restart(&app) {
        return (StatusCode::CONFLICT, "Restart Boothmate by hand.");
    }
    crate::log::info("restarting for new settings");
    tokio::spawn(async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            let exe = crate::bundle::exe().unwrap_or_else(|_| "boothmate".into());
            let e = std::process::Command::new(exe).args(std::env::args_os().skip(1)).exec();
            crate::log::warn(&format!("restart failed: {e}"));
        }
    });
    (StatusCode::OK, "restarting")
}

#[cfg(test)]
mod network_tests {
    use super::*;

    #[test]
    fn network_values_for_remote_console() {
        let c = crate::config::Config::default();
        let r = NetworkReq { web_network: true, ma_host: "192.168.1.20".into(), new_token: false };
        let v = network_values(&c, &r, "abc");
        let get = |s: &str, k: &str| v.iter().find(|x| x.0 == s && x.1 == k).unwrap().2.clone();
        assert_eq!(get("web", "listen"), "\"0.0.0.0:8088\"");
        assert_eq!(get("plugin", "host"), "\"192.168.1.20\"");
        assert_eq!(get("plugin", "token"), "\"abc\"");
        assert_eq!(get("osc", "listen"), "\"0.0.0.0:9001\"");
        assert_eq!(get("osc", "send"), "\"192.168.1.20:8000\"");
        let n = Network { web_network: true, ma_host: "192.168.1.20".into(), token: "abc".into() };
        assert_eq!(n.plugin_command(9002), r#"Plugin "boothmate" "bind=0.0.0.0 token=abc""#);
    }

    #[test]
    fn network_values_for_local_console() {
        let c = crate::config::Config::default();
        let r = NetworkReq { web_network: false, ma_host: String::new(), new_token: false };
        let v = network_values(&c, &r, "");
        assert!(v.contains(&("osc", "send", "\"127.0.0.1:8000\"".into())));
        assert!(v.contains(&("plugin", "token", "\"\"".into())));
        assert_eq!(Network::of(&c).plugin_command(9002), r#"Plugin "boothmate""#);
    }

    #[test]
    fn tokens_differ() {
        let (a, b) = (new_token(), new_token());
        assert_eq!(a.len(), 13);
        assert_ne!(a, b);
    }
}
