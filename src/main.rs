//! Boothmate: portable companion for grandMA3.

mod autopilot;
#[cfg(any(target_os = "macos", windows))]
mod autostart;
mod bundle;
mod cdj;
mod config;
mod link;
mod log;
mod ma_keys;
mod midi;
mod osc;
mod plugin;
mod plugin_update;
mod profile;
mod setup;
mod state;
mod tempo;
mod timecode;
mod web;
#[cfg(any(target_os = "macos", windows))]
mod window;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::{watch, Notify};

pub struct App {
    /// Data folder (next to the binary).
    pub dir: PathBuf,
    pub config: config::Config,
    pub profiles: Vec<profile::Profile>,
    pub profile: RwLock<profile::Profile>,
    pub state: Mutex<state::State>,
    /// Bumped on every state change; the web UI listens to it.
    pub changes: watch::Sender<u64>,
    /// Asks the plugin to send a fresh page snapshot.
    pub resync: Notify,
    /// Messages from the test controller in the web UI.
    pub midi_test: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    /// Events from the DJ Link module, for the tempo link.
    pub cdj_events: tokio::sync::broadcast::Sender<Arc<Vec<cdj::tracker::Event>>>,
    /// Beats of the Ableton Link session, for the tempo link.
    pub link_beats: tokio::sync::broadcast::Sender<link::Beat>,
    /// The Link peer while Link is switched on.
    pub link: Mutex<Option<Arc<link::proto::Link>>>,
    /// JSON lines for the Lua plugin (speed and phase).
    pub plugin_ops: tokio::sync::broadcast::Sender<String>,
    /// Capture file to replay as DJ Link traffic (`--replay`).
    pub cdj_replay: Option<PathBuf>,
    /// Socket for OSC input to grandMA3 (executor keys and faders).
    pub osc_out: std::net::UdpSocket,
    /// Which modules run; the MIDI and DJ Link tasks start and stop with it.
    pub modules: watch::Sender<state::Modules>,
    /// Track data fetched from the players (DJ Link stage 3).
    pub tracks: cdj::metadata::Store,
    /// Shows the native window, when there is one (`POST /api/show`).
    pub show_window: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>>,
}

impl App {
    /// Waits until `pred` holds for the module switches.
    pub async fn wait_modules(&self, pred: impl Fn(&state::Modules) -> bool) {
        let mut rx = self.modules.subscribe();
        let _ = rx.wait_for(|m| pred(m)).await;
    }
}

impl App {
    pub fn update(&self, f: impl FnOnce(&mut state::State)) {
        f(&mut self.state.lock().unwrap());
        self.changes.send_modify(|n| *n = n.wrapping_add(1));
    }
}

const USAGE: &str = "Usage: boothmate [--dir <data folder>] [--verbose] [--replay <capture>] [--no-window] [--background]
       boothmate --check <capture>...

--no-window runs without the Boothmate window (open the web UI in a browser instead; same as
web.window = false in boothmate.toml). With the window, Boothmate has a tray icon (menu bar
icon on macOS): closing the window keeps it running, the icon's menu shows it again, quits,
and switches start at login on or off. --background starts with the window hidden.

--replay plays a DJ Link capture (pcap/pcapng, e.g. logs/djlink-*.pcap) as if the devices were
on the network. --check prints what Boothmate understands in a capture.

Reads boothmate.toml, midi.toml, ma-profiles/, devices/ and lua/ from the data folder. The default data folder is
the folder that holds the binary (on macOS the folder that holds Boothmate.app).";

/// The data folder: `--dir`, else next to the binary (next to Boothmate.app on macOS). During development (`cargo run`) the
/// binary sits in target/, so fall back to the current folder when it has `ma-profiles/`.
fn data_dir(arg: Option<PathBuf>) -> PathBuf {
    if let Some(d) = arg {
        return d;
    }
    let exe_dir = bundle::exe_dir();
    if let Some(d) = &exe_dir {
        if d.join("ma-profiles").is_dir() {
            return d.clone();
        }
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    if cwd.join("ma-profiles").is_dir() {
        return cwd;
    }
    exe_dir.unwrap_or(cwd)
}

fn main() {
    let mut dir = None;
    let mut verbose = false;
    let mut replay = None;
    let mut no_window = false;
    let mut background = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--dir" => dir = args.next().map(PathBuf::from),
            "-v" | "--verbose" => verbose = true,
            "--replay" => replay = args.next().map(PathBuf::from),
            "--no-window" => no_window = true,
            "--background" => background = true,
            "--check" => {
                let mut failed = false;
                for f in args.by_ref() {
                    match std::fs::read(&f)
                        .map_err(|e| format!("{f}: {e}"))
                        .and_then(|d| cdj::check::report(&f, &d))
                    {
                        Ok((r, problems)) => {
                            println!("{r}");
                            failed |= problems > 0;
                        }
                        Err(e) => {
                            eprintln!("error: {e}");
                            failed = true;
                        }
                    }
                }
                std::process::exit(failed as i32);
            }
            "-V" | "--version" => {
                println!("boothmate {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            _ => {
                println!("{USAGE}");
                return;
            }
        }
    }
    let dir = data_dir(dir);
    let window = !no_window && cfg!(any(target_os = "macos", windows));
    let (app, midi_test_rx) = match prepare(dir, verbose, replay) {
        Ok(v) => v,
        Err(e) => fail(e, window),
    };
    #[cfg(any(target_os = "macos", windows))]
    if window && app.config.web.window {
        // Already running (e.g. started at login): bring that one to the front instead.
        if show_running(&app.config.web.listen, background) {
            log::info("Boothmate is already running, showed its window");
            return;
        }
        let data = app.dir.clone();
        let bar = window::BarPlace {
            geometry: app.config.web.live_bar.clone(),
            at_start: app.config.web.live_bar_at_start,
        };
        window::run(
            move |events| {
                let ev = events.clone();
                let _ = app.show_window.set(Box::new(move || ev.show()));
                std::thread::spawn(move || {
                    match serve(app, midi_test_rx, |url| events.ready(url)) {
                        Ok(()) => events.quit(),
                        Err(e) => {
                            log::warn(&e);
                            events.failed(e);
                        }
                    }
                });
            },
            background,
            data,
            bar,
        );
    }
    let _ = background;
    let banner = |url: &str| {
        println!("\n  Boothmate is running. Open {url} in your browser. Ctrl+C to quit.\n")
    };
    if let Err(e) = serve(app, midi_test_rx, banner) {
        fail(e, false);
    }
}

/// Reports a startup error and exits: in a window, or on the terminal.
fn fail(e: String, window: bool) -> ! {
    eprintln!("error: {e}");
    #[cfg(any(target_os = "macos", windows))]
    if window {
        window::show_error(e);
    }
    let _ = window;
    // Keep the window open when started by double-click on Windows.
    if cfg!(windows) {
        eprintln!("Press Enter to close.");
        let _ = std::io::stdin().read_line(&mut String::new());
    }
    std::process::exit(1);
}

type MidiTestRx = tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>;

/// Loads settings and profiles and builds the shared state.
fn prepare(
    dir: PathBuf,
    verbose: bool,
    cdj_replay: Option<PathBuf>,
) -> Result<(Arc<App>, MidiTestRx), String> {
    log::init(&dir, verbose);
    log::info(&format!(
        "Boothmate {} - data folder {}",
        env!("CARGO_PKG_VERSION"),
        dir.display()
    ));
    let mut config = config::Config::load_or_create(&dir)?;
    // Reachable from the network: never without a token.
    if config.web.token.is_empty() && !web::urls(&config.web.listen).1 {
        config.web.token = web::new_token();
        config::save_value(&dir, "web", "token", &format!("\"{}\"", config.web.token))?;
        log::info("web UI: created an access token for other devices (web.token)");
    }
    let profiles = profile::load_all(&dir.join("ma-profiles"))?;
    let (start, _) = profile::select(&profiles, &config.ma.profile, None);
    let start = start.clone();

    let mut st = state::State::default();
    st.connections.osc_listen = config.osc.listen.clone();
    st.connections.osc_send = config.osc.send.clone();
    st.connections.plugin_addr = format!("{}:{}", config.plugin.host, config.plugin.port);
    (st.connections.web_urls, st.connections.web_local_only) = web::urls(&config.web.listen);
    st.connections.web_token = !st.connections.web_local_only && !config.web.token.is_empty();
    st.connections.profile = start.id.clone();
    let mut modules = state::Modules::from_config(&config);
    // A replay needs DJ Link, whatever boothmate.toml says (not saved).
    modules.cdj |= cdj_replay.is_some();
    st.modules = modules;

    let osc_out = std::net::UdpSocket::bind("0.0.0.0:0")
        .map_err(|e| format!("cannot open OSC output socket: {e}"))?;
    let (midi_test, midi_test_rx) = tokio::sync::mpsc::unbounded_channel();
    let app = Arc::new(App {
        dir: dir.clone(),
        config,
        profiles,
        profile: RwLock::new(start),
        state: Mutex::new(st),
        changes: watch::channel(0).0,
        resync: Notify::new(),
        midi_test,
        cdj_replay,
        cdj_events: tokio::sync::broadcast::channel(256).0,
        link_beats: tokio::sync::broadcast::channel(64).0,
        link: Mutex::new(None),
        plugin_ops: tokio::sync::broadcast::channel(64).0,
        osc_out,
        modules: watch::channel(modules).0,
        tracks: Default::default(),
        show_window: Default::default(),
    });
    Ok((app, midi_test_rx))
}

/// Runs the core until Ctrl+C or an error. `ready` gets the web UI URL once it listens.
fn serve(app: Arc<App>, midi_test_rx: MidiTestRx, ready: impl FnOnce(&str)) -> Result<(), String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async move {
        let web = tokio::net::TcpListener::bind(&app.config.web.listen)
            .await
            .map_err(|e| format!("cannot start web UI on {}: {e}", app.config.web.listen))?;
        let url = web_url(&app.config.web.listen);
        log::info(&format!("Web UI: {url}"));
        let (urls, local) = web::urls(&app.config.web.listen);
        if !local {
            log::info(&format!(
                "Web UI from other devices: {} (access token {})",
                urls.join(" or "),
                app.config.web.token
            ));
        }
        ready(&url);

        tokio::spawn(osc::run(app.clone()));
        tokio::spawn(plugin::run(app.clone()));
        tokio::spawn(midi::run(app.clone(), midi_test_rx));
        tokio::spawn(cdj::run(app.clone()));
        tokio::spawn(link::run(app.clone()));
        tokio::spawn(tempo::run(app.clone()));
        tokio::spawn(autopilot::run(app.clone()));
        tokio::spawn(timecode::run(app.clone()));
        let server = axum::serve(
            web,
            web::router(app.clone())
                .into_make_service_with_connect_info::<std::net::SocketAddr>(),
        );
        tokio::select! {
            r = server => r.map_err(|e| format!("web UI: {e}")),
            _ = tokio::signal::ctrl_c() => {
                log::info("stopped");
                Ok(())
            }
        }
    })
}

/// Asks a running Boothmate on `listen` to show its window (or, for a start in the
/// background, only checks that it runs). True when one answered.
#[cfg(any(target_os = "macos", windows))]
fn show_running(listen: &str, background: bool) -> bool {
    use std::io::{Read, Write};
    use std::net::{TcpStream, ToSocketAddrs};
    use std::time::Duration;
    let local = listen.replace("0.0.0.0", "127.0.0.1");
    let Some(addr) = local.to_socket_addrs().ok().and_then(|mut a| a.next()) else {
        return false;
    };
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    let what = if background {
        "GET /api/state"
    } else {
        "POST /api/show"
    };
    let req = format!(
        "{what} HTTP/1.1\r\nHost: {local}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    if s.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut head = [0u8; 12];
    s.read_exact(&mut head).is_ok() && head.ends_with(b" 200")
}

fn web_url(listen: &str) -> String {
    let local = listen.replace("0.0.0.0", "127.0.0.1");
    format!("http://{local}/")
}
