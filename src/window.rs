//! Native window: shows the web UI in the system web view (WebKit on macOS, WebView2 on
//! Windows). The web server keeps running as before, so a browser or tablet can still connect.
//!
//! The window owns the main thread (macOS requires that); the core runs on a second thread
//! and reports through [`Events`]. A tray icon (menu bar icon on macOS) keeps Boothmate
//! running in the background: closing the window only hides it, "Quit" in the icon's menu
//! stops Boothmate. The menu also switches the start at login on and off.
//!
//! The live bar is a second, small window that stays on top of other windows (grandMA3 onPC):
//! the tempo master's BPM, beats, next phrase and waveform in one line. The Live tab and the
//! tray menu open and close it; the page talks to the window through `window.ipc`.

use std::cell::Cell;
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{ResizeDirection, Window, WindowBuilder, WindowId};
use wry::{WebContext, WebView, WebViewBuilder};

use tray_icon::menu::MenuEvent;
use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};

enum UserEvent {
    /// The web UI listens at this URL.
    Ready(String),
    /// The core stopped with an error.
    Failed(String),
    /// The core stopped (Ctrl+C in the terminal).
    Quit,
    /// Bring the window to the front (Boothmate was started a second time).
    Show,
    /// Click in the app menu (macOS) or the tray menu.
    Menu(MenuEvent),
    /// Click on the tray icon itself.
    Tray(TrayIconEvent),
    /// Message from a page (`window.ipc.postMessage`): `bar` is true for the live bar.
    Ipc { bar: bool, msg: String },
}

/// Handle for the core thread to talk to the window.
#[derive(Clone)]
pub struct Events(EventLoopProxy<UserEvent>);

impl Events {
    pub fn ready(&self, url: &str) {
        let _ = self.0.send_event(UserEvent::Ready(url.to_string()));
    }
    pub fn failed(&self, msg: String) {
        let _ = self.0.send_event(UserEvent::Failed(msg));
    }
    pub fn quit(&self) {
        let _ = self.0.send_event(UserEvent::Quit);
    }
    pub fn show(&self) {
        let _ = self.0.send_event(UserEvent::Show);
    }
}

/// Where the live bar was and whether it was open (`[web]` in `boothmate.toml`).
#[derive(Clone, Default)]
pub struct BarPlace {
    /// `[x, y, width]` in logical pixels; anything else = not placed yet.
    pub geometry: Vec<f64>,
    /// Open the bar when Boothmate starts.
    pub at_start: bool,
}

/// Opens the window and the tray icon and runs `start` with a handle for the core.
/// `background` starts with the window hidden (login item). `dir` is the data folder, for
/// the login item and the live bar's place. Never returns.
pub fn run(
    start: impl FnOnce(Events),
    background: bool,
    dir: std::path::PathBuf,
    bar: BarPlace,
) -> ! {
    run_inner(Some(Box::new(start)), None, background, Some(dir), bar)
}

/// Shows only an error, for problems before the core could start (e.g. a broken
/// `boothmate.toml`). Never returns.
pub fn show_error(msg: String) -> ! {
    run_inner(None, Some(msg), false, None, BarPlace::default())
}

type Start<'a> = Box<dyn FnOnce(Events) + 'a>;

fn run_inner(
    start: Option<Start>,
    error: Option<String>,
    background: bool,
    dir: Option<std::path::PathBuf>,
    mut place: BarPlace,
) -> ! {
    #[cfg(windows)]
    detach_console();

    #[allow(unused_mut)]
    let mut event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    // Started in the background: no Dock icon until the window shows.
    #[cfg(target_os = "macos")]
    if background {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        event_loop.set_activation_policy(ActivationPolicy::Accessory);
    }
    #[cfg(target_os = "macos")]
    icon::set_dock_icon();
    let builder = WindowBuilder::new()
        .with_title("Boothmate")
        .with_inner_size(LogicalSize::new(1280.0, 820.0))
        .with_min_inner_size(LogicalSize::new(420.0, 360.0))
        .with_visible(!background)
        .with_window_icon(icon::window());
    let window = frame(builder)
        .build(&event_loop)
        .unwrap_or_else(|e| fatal(&format!("cannot open window: {e}")));

    // Web view cache and storage go to the temp folder, not onto the USB stick.
    let mut context = WebContext::new(Some(std::env::temp_dir().join("boothmate-webview")));
    let html = match &error {
        Some(e) => error_page(e),
        None => page("Starting ..."),
    };
    let webview = build_webview(
        &window,
        &mut context,
        Content::Html(&html),
        ipc(&event_loop, false),
        false,
        Some(APP_SCRIPT),
    )
    .unwrap_or_else(|e| fatal(&format!("cannot open web view: {e}")));

    let proxy = event_loop.create_proxy();
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e| {
        let _ = proxy.send_event(UserEvent::Menu(e));
    })));
    let proxy = event_loop.create_proxy();
    TrayIconEvent::set_event_handler(Some(move |e| {
        let _ = proxy.send_event(UserEvent::Tray(e));
    }));

    #[cfg(target_os = "macos")]
    let menu = mac::Menu::new();

    if let Some(start) = start {
        start(Events(event_loop.create_proxy()));
    }

    // Created once the event loop runs (macOS needs the app to be up).
    let mut tray: Option<tray::Tray> = None;
    let mut url = String::new();
    let mut bar: Option<LiveBar> = None;
    let ipc_proxy = event_loop.create_proxy();
    event_loop.run(move |event, target, flow| {
        *flow = ControlFlow::Wait;
        let mut action = None;
        match event {
            Event::NewEvents(StartCause::Init) => {
                #[cfg(target_os = "macos")]
                menu.init();
                // Only with the core running: the error window quits on close.
                if let Some(dir) = &dir {
                    match tray::Tray::new(dir.clone(), place.at_start) {
                        Ok(t) => tray = Some(t),
                        Err(e) => {
                            crate::log::warn(&format!("no tray icon: {e}"));
                            // Without the icon there is no way back to a hidden window.
                            show(&window, target);
                        }
                    }
                }
            }
            // Alt+F4 on the live bar closes only the bar.
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                window_id,
                ..
            } if bar.as_ref().is_some_and(|b| b.id() == window_id) => {
                action = Some(Action::CloseBar)
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => action = Some(Action::Close),
            // The page draws the window's frame: amber while the window has the keyboard.
            Event::WindowEvent {
                event: WindowEvent::Focused(on),
                window_id,
                ..
            } if window_id == window.id() => {
                let _ = webview.evaluate_script(&format!(
                    "document.documentElement.classList.toggle('blur', {})",
                    !on
                ));
            }
            #[cfg(target_os = "macos")]
            Event::Reopen { .. } => show(&window, target),
            Event::UserEvent(UserEvent::Ready(u)) => {
                let _ = webview.load_url(&u);
                url = u;
                // "Open Live Bar at Start" in the tray menu.
                if place.at_start && bar.is_none() {
                    action = Some(Action::OpenBar);
                }
            }
            Event::UserEvent(UserEvent::Failed(e)) => {
                let _ = webview.load_html(&error_page(&e));
                show(&window, target);
            }
            Event::UserEvent(UserEvent::Quit) => *flow = ControlFlow::Exit,
            Event::UserEvent(UserEvent::Ipc { bar: from_bar, msg }) => {
                action = match (from_bar, msg.as_str()) {
                    (false, "bar") => Some(Action::ToggleBar),
                    (false, "close") => Some(Action::Close),
                    (false, m) => {
                        title_bar(&window, m);
                        None
                    }
                    (true, "close") => Some(Action::CloseBar),
                    (true, "show") => Some(Action::Show),
                    (true, m) => {
                        if let Some(b) = &bar {
                            b.handle(m);
                        }
                        None
                    }
                };
            }
            // Boothmate stops: remember the live bar for the next start.
            Event::LoopDestroyed => {
                if let (Some(b), Some(dir)) = (&bar, &dir) {
                    b.save(dir);
                }
            }
            Event::UserEvent(UserEvent::Show) => action = Some(Action::Show),
            Event::UserEvent(UserEvent::Menu(e)) => {
                #[cfg(target_os = "macos")]
                {
                    action = menu.action(&e);
                }
                if action.is_none() {
                    action = tray.as_ref().and_then(|t| t.action(&e));
                }
            }
            // Windows: left click on the icon shows the window, right click opens the menu.
            Event::UserEvent(UserEvent::Tray(TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            })) if cfg!(windows) => action = Some(Action::Show),
            _ => {}
        }
        if matches!(action, Some(Action::ToggleBar)) {
            action = Some(if bar.is_some() {
                Action::CloseBar
            } else {
                Action::OpenBar
            });
        }
        match action {
            Some(Action::OpenBar) if bar.is_none() && !url.is_empty() => {
                match LiveBar::open(target, &mut context, &url, &place, &ipc_proxy) {
                    Ok(b) => bar = Some(b),
                    Err(e) => crate::log::warn(&format!("cannot open the live bar: {e}")),
                }
            }
            Some(Action::CloseBar) => {
                if let Some(b) = bar.take() {
                    place.geometry = b.geometry();
                    if let Some(dir) = &dir {
                        b.save(dir);
                    }
                }
            }
            Some(Action::BarAtStart) => {
                if let (Some(t), Some(dir)) = (&tray, &dir) {
                    place.at_start = t.bar_at_start();
                    let on = place.at_start.to_string();
                    if let Err(e) = crate::config::save_value(dir, "web", "live_bar_at_start", &on)
                    {
                        crate::log::warn(&format!("live bar: {e}"));
                    }
                }
            }
            Some(Action::Show) => show(&window, target),
            Some(Action::Close) => {
                if tray.is_some() {
                    hide(&window, target);
                } else {
                    crate::log::info("window closed, stopping");
                    *flow = ControlFlow::Exit;
                }
            }
            Some(Action::Reload) if !url.is_empty() => {
                let _ = webview.load_url(&url);
            }
            Some(Action::OpenBrowser) if !url.is_empty() => open_browser(&url),
            Some(Action::Autostart) => {
                if let Some(t) = &tray {
                    t.toggle_autostart();
                }
            }
            Some(Action::Quit) => {
                crate::log::info("quit from the menu, stopping");
                *flow = ControlFlow::Exit;
            }
            _ => {}
        }
        if action.is_some() {
            if let Some(t) = &tray {
                t.set_bar(bar.is_some());
            }
        }
    })
}

/// What a menu click or a page asks for.
enum Action {
    Show,
    /// The window's close button: hide it (tray) or stop.
    Close,
    /// Live bar: open, close, or the other one of the two.
    OpenBar,
    CloseBar,
    ToggleBar,
    /// The tray's "Open Live Bar at Start" was clicked.
    BarAtStart,
    #[cfg_attr(windows, allow(dead_code))]
    Reload,
    OpenBrowser,
    Autostart,
    Quit,
}

type Target = tao::event_loop::EventLoopWindowTarget<UserEvent>;

/// Tells the page that it runs in the window and on which system, so it draws its own title bar
/// (tabs and window buttons in one row), the frame and the status bar. A browser or tablet gets
/// the plain page.
const APP_SCRIPT: &str = if cfg!(target_os = "macos") {
    "window.BOOTHMATE_APP = 'mac';"
} else {
    "window.BOOTHMATE_APP = 'win';"
};

/// Height of the page's title bar (the tab row, logical pixels): the macOS traffic lights sit
/// in its middle.
#[cfg(target_os = "macos")]
const TITLE_BAR: f64 = 52.0;

/// No system title bar: the page's tab row is the title bar. macOS keeps its traffic lights
/// (moved into the tab row), Windows gets the page's own buttons and keeps the system shadow
/// and resize borders.
fn frame(builder: WindowBuilder) -> WindowBuilder {
    #[cfg(target_os = "macos")]
    let builder = {
        use tao::platform::macos::WindowBuilderExtMacOS;
        builder
            .with_titlebar_transparent(true)
            .with_title_hidden(true)
            .with_fullsize_content_view(true)
            // AppKit keeps the buttons about 7 px above the bottom of their (now taller) area,
            // so this y puts the 14 px buttons in the middle of the tab row.
            .with_traffic_light_inset(LogicalPosition::new(16.0, TITLE_BAR / 2.0))
    };
    #[cfg(windows)]
    let builder = {
        use tao::platform::windows::WindowBuilderExtWindows;
        builder
            .with_decorations(false)
            .with_undecorated_shadow(true)
    };
    builder
}

/// Title bar actions from the page: `drag` (mouse down on the tab row), `zoom` (double click
/// or the maximise button), `min`, and `resize:<edge>` (Windows: the page's thin edges, because
/// the web view covers the window's own top border).
fn title_bar(window: &Window, msg: &str) {
    match msg {
        "drag" => {
            let _ = window.drag_window();
        }
        "zoom" => window.set_maximized(!window.is_maximized()),
        "min" => window.set_minimized(true),
        _ => {
            let dir = match msg.strip_prefix("resize:") {
                Some("n") => ResizeDirection::North,
                Some("s") => ResizeDirection::South,
                Some("e") => ResizeDirection::East,
                Some("w") => ResizeDirection::West,
                Some("ne") => ResizeDirection::NorthEast,
                Some("nw") => ResizeDirection::NorthWest,
                Some("se") => ResizeDirection::SouthEast,
                Some("sw") => ResizeDirection::SouthWest,
                _ => return,
            };
            if !window.is_maximized() {
                let _ = window.drag_resize_window(dir);
            }
        }
    }
}

fn show(window: &Window, _target: &Target) {
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopWindowTargetExtMacOS};
        _target.set_activation_policy_at_runtime(ActivationPolicy::Regular);
    }
    window.set_visible(true);
    window.set_minimized(false);
    window.set_focus();
}

/// Hides the window; Boothmate keeps running in the tray (no Dock icon on macOS).
fn hide(window: &Window, _target: &Target) {
    window.set_visible(false);
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopWindowTargetExtMacOS};
        _target.set_activation_policy_at_runtime(ActivationPolicy::Accessory);
    }
    crate::log::info("window hidden, Boothmate keeps running in the tray");
}

/// Height of the bar before the page reports its own (logical pixels).
const BAR_HEIGHT: f64 = 52.0;
const BAR_WIDTH: f64 = 900.0;
const BAR_MIN_WIDTH: f64 = 420.0;
const BAR_MAX_WIDTH: f64 = 8000.0;

/// The live bar: a borderless window that stays on top, showing `<web UI>?bar`. The page moves
/// it (`drag`), makes it wider (`resize`) and sets its fixed height (`height:<px>`). Without the
/// waveform the page fixes the width to its content (`fit:<px>`, back with `fit:none`).
struct LiveBar {
    // The web view must go before its window.
    _webview: WebView,
    window: Window,
    height: Cell<f64>,
    /// Width set by the page while it fits its content.
    fit: Cell<Option<f64>>,
    /// The user's width, restored after `fit:none` and saved.
    wide: Cell<f64>,
}

impl LiveBar {
    fn open(
        target: &Target,
        context: &mut WebContext,
        url: &str,
        place: &BarPlace,
        proxy: &EventLoopProxy<UserEvent>,
    ) -> Result<Self, String> {
        let width = match place.geometry[..] {
            [_, _, w] if w.is_finite() => w.max(BAR_MIN_WIDTH),
            _ => BAR_WIDTH,
        };
        let builder = WindowBuilder::new()
            .with_title("Boothmate Live")
            .with_inner_size(LogicalSize::new(width, BAR_HEIGHT))
            .with_min_inner_size(LogicalSize::new(BAR_MIN_WIDTH, BAR_HEIGHT))
            .with_max_inner_size(LogicalSize::new(BAR_MAX_WIDTH, BAR_HEIGHT))
            .with_decorations(false)
            .with_always_on_top(true)
            // Opening it must not take the keyboard from grandMA3.
            .with_focused(false)
            // Also on other desktops and next to full-screen apps (macOS spaces).
            .with_visible_on_all_workspaces(true)
            .with_window_icon(icon::window());
        #[cfg(windows)]
        let builder = {
            use tao::platform::windows::WindowBuilderExtWindows;
            builder.with_skip_taskbar(true)
        };
        let builder = match place.geometry[..] {
            [x, y, _] if x.is_finite() && y.is_finite() && on_screen(target, x, y) => {
                builder.with_position(LogicalPosition::new(x, y))
            }
            // First time: top middle of the main screen, just under the menu bar.
            _ => match target.primary_monitor() {
                Some(m) => {
                    let s = m.scale_factor();
                    let p = m.position().to_logical::<f64>(s);
                    let size = m.size().to_logical::<f64>(s);
                    builder.with_position(LogicalPosition::new(
                        p.x + ((size.width - width) / 2.0).max(0.0),
                        p.y + 40.0,
                    ))
                }
                None => builder,
            },
        };
        let window = builder.build(target).map_err(|e| e.to_string())?;
        let page = format!("{}?bar", url.split(['?', '#']).next().unwrap_or(url));
        let webview = build_webview(
            &window,
            context,
            Content::Url(&page),
            ipc(proxy, true),
            true,
            None,
        )
        .map_err(|e| e.to_string())?;
        crate::log::info("live bar opened");
        Ok(Self {
            _webview: webview,
            window,
            height: Cell::new(BAR_HEIGHT),
            fit: Cell::new(None),
            wide: Cell::new(width),
        })
    }

    fn id(&self) -> WindowId {
        self.window.id()
    }

    fn handle(&self, msg: &str) {
        let num = |p: &str| msg.strip_prefix(p).and_then(|v| v.parse::<f64>().ok());
        if msg == "drag" {
            let _ = self.window.drag_window();
        } else if msg == "resize" {
            if self.fit.get().is_none() {
                let _ = self.window.drag_resize_window(ResizeDirection::East);
            }
        } else if let Some(h) = num("height:") {
            // The page decides the height; the user only changes the width.
            self.height.set(h.clamp(24.0, 400.0));
            self.apply(self.width());
        } else if msg == "fit:none" {
            if self.fit.take().is_some() {
                self.apply(self.wide.get());
            }
        } else if let Some(w) = num("fit:") {
            let w = w.clamp(200.0, BAR_MAX_WIDTH);
            if self.fit.get().is_none() {
                self.wide.set(self.width());
            }
            self.fit.set(Some(w));
            self.apply(w);
        }
    }

    fn width(&self) -> f64 {
        let s = self.window.scale_factor();
        self.window.inner_size().to_logical::<f64>(s).width
    }

    /// Sets the size and the limits: height always fixed, width fixed while fitted.
    fn apply(&self, w: f64) {
        let h = self.height.get();
        let (min, max) = match self.fit.get() {
            Some(f) => (f, f),
            None => (BAR_MIN_WIDTH, BAR_MAX_WIDTH),
        };
        self.window
            .set_min_inner_size(Some(LogicalSize::new(min, h)));
        self.window
            .set_max_inner_size(Some(LogicalSize::new(max, h)));
        self.window.set_inner_size(LogicalSize::new(w, h));
    }

    /// `[x, y, width]` in logical pixels; the width is the user's, also while fitted.
    fn geometry(&self) -> Vec<f64> {
        let s = self.window.scale_factor();
        let w = match self.fit.get() {
            Some(_) => self.wide.get(),
            None => self.width(),
        };
        match self.window.outer_position() {
            Ok(p) => {
                let p = p.to_logical::<f64>(s);
                vec![p.x.round(), p.y.round(), w.round()]
            }
            Err(_) => vec![],
        }
    }

    /// Saves where the bar is.
    fn save(&self, dir: &std::path::Path) {
        let list = self
            .geometry()
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        if let Err(e) = crate::config::save_value(dir, "web", "live_bar", &format!("[{list}]")) {
            crate::log::warn(&format!("live bar: {e}"));
        }
    }
}

/// True if (x, y) lies on a connected screen, so a bar saved on a second screen that is gone
/// now does not open out of sight.
fn on_screen(target: &Target, x: f64, y: f64) -> bool {
    target.available_monitors().any(|m| {
        let s = m.scale_factor();
        let p = m.position().to_logical::<f64>(s);
        let size = m.size().to_logical::<f64>(s);
        x >= p.x - 50.0
            && x < p.x + size.width - 50.0
            && y >= p.y - 10.0
            && y < p.y + size.height - 30.0
    })
}

/// What a web view starts with.
enum Content<'a> {
    Html(&'a str),
    Url(&'a str),
}

/// Forwards `window.ipc.postMessage(...)` from a page to the event loop.
fn ipc(proxy: &impl CreateProxy, bar: bool) -> impl Fn(wry::http::Request<String>) + 'static {
    let proxy = proxy.proxy();
    move |req| {
        let _ = proxy.send_event(UserEvent::Ipc {
            bar,
            msg: req.into_body(),
        });
    }
}

/// The event loop before it runs and its proxy both hand out proxies.
trait CreateProxy {
    fn proxy(&self) -> EventLoopProxy<UserEvent>;
}
impl CreateProxy for tao::event_loop::EventLoop<UserEvent> {
    fn proxy(&self) -> EventLoopProxy<UserEvent> {
        self.create_proxy()
    }
}
impl CreateProxy for EventLoopProxy<UserEvent> {
    fn proxy(&self) -> EventLoopProxy<UserEvent> {
        self.clone()
    }
}

fn build_webview(
    window: &Window,
    context: &mut WebContext,
    content: Content,
    ipc: impl Fn(wry::http::Request<String>) + 'static,
    first_mouse: bool,
    init: Option<&str>,
) -> Result<WebView, wry::Error> {
    let mut builder = WebViewBuilder::new_with_web_context(context);
    if let Some(js) = init {
        builder = builder.with_initialization_script(js);
    }
    // Windows: no browser keys (F5 / Ctrl+R reload, Ctrl+F find, Ctrl+P print); copy and paste
    // keep working.
    #[cfg(windows)]
    let builder = {
        use wry::WebViewBuilderExtWindows;
        builder.with_browser_accelerator_keys(false)
    };
    let builder = match content {
        Content::Html(h) => builder.with_html(h),
        Content::Url(u) => builder.with_url(u),
    };
    builder
        .with_devtools(cfg!(debug_assertions))
        // macOS: the first click on a window in the back already acts (moves the live bar).
        .with_accept_first_mouse(first_mouse)
        .with_ipc_handler(ipc)
        .with_navigation_handler(|url| {
            if is_local(&url) {
                true
            } else {
                // Links to the web (footer: source, Freud & Light) open in the default browser,
                // so the window keeps showing Boothmate.
                open_browser(&url);
                false
            }
        })
        .build(window)
}

/// True for pages the window may show itself: Boothmate's own web UI (always an IP address or
/// localhost, see `web_url`) and the built-in pages. Links to named hosts go to the browser.
fn is_local(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
    else {
        return true;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let name = host.rsplit_once(':').map_or(host, |(h, _)| h);
    name == "localhost" || name.starts_with('[') || !name.chars().any(|c| c.is_ascii_alphabetic())
}

/// Opens `url` in the default browser.
fn open_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
}

fn fatal(msg: &str) -> ! {
    crate::log::warn(msg);
    eprintln!("error: {msg}");
    std::process::exit(1);
}

fn page(body: &str) -> String {
    format!(
        "<!doctype html><meta charset=utf-8><style>body{{font:15px system-ui,sans-serif;\
         background:#16181c;color:#e6e6e6;margin:0;display:grid;place-items:center;\
         height:100vh}}div{{max-width:640px;padding:24px}}h1{{font-size:18px;color:#ff6b5e}}\
         pre{{white-space:pre-wrap;background:#22252b;padding:12px;border-radius:6px}}\
         </style><div>{body}</div>"
    )
}

fn error_page(msg: &str) -> String {
    let esc = msg
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    page(&format!(
        "<h1>Boothmate could not start</h1><pre>{esc}</pre>\
         <p>Details are in logs/boothmate.log next to Boothmate. Close this window and start \
         Boothmate again once the problem is fixed.</p>"
    ))
}

/// Started by double-click, Windows gives the program its own console window. The native
/// window replaces it, so let it go. Started from a terminal, the console stays and shows the
/// log as before.
#[cfg(windows)]
fn detach_console() {
    use windows_sys::Win32::System::Console::{
        FreeConsole, GetConsoleProcessList, SetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE,
        STD_OUTPUT_HANDLE,
    };
    let mut pids = [0u32; 2];
    // SAFETY: plain Win32 calls with a valid buffer.
    unsafe {
        if GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32) == 1 {
            FreeConsole();
            // Null handles make Rust's stdout/stderr silently drop output.
            for h in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                SetStdHandle(h, std::ptr::null_mut());
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    //! macOS menu bar. Without an Edit menu, copy and paste do not work in the web view.

    use super::Action;
    use tray_icon::menu::{
        self as muda, AboutMetadata, MenuEvent, MenuItem, PredefinedMenuItem, Submenu,
    };

    pub struct Menu {
        bar: muda::Menu,
        reload: MenuItem,
        browser: MenuItem,
    }

    impl Menu {
        pub fn new() -> Self {
            let reload = MenuItem::new("Reload", true, Some("CmdOrCtrl+R".parse().unwrap()));
            let browser = MenuItem::new("Open in Browser", true, None);
            let bar = muda::Menu::new();
            let about = AboutMetadata {
                name: Some("Boothmate".into()),
                version: Some(env!("CARGO_PKG_VERSION").into()),
                ..Default::default()
            };
            let items: [&dyn muda::IsMenuItem; 4] = [
                &Submenu::with_items(
                    "Boothmate",
                    true,
                    &[
                        &PredefinedMenuItem::about(None, Some(about)),
                        &PredefinedMenuItem::separator(),
                        &PredefinedMenuItem::hide(None),
                        &PredefinedMenuItem::hide_others(None),
                        &PredefinedMenuItem::show_all(None),
                        &PredefinedMenuItem::separator(),
                        &PredefinedMenuItem::quit(None),
                    ],
                )
                .unwrap(),
                &Submenu::with_items(
                    "Edit",
                    true,
                    &[
                        &PredefinedMenuItem::undo(None),
                        &PredefinedMenuItem::redo(None),
                        &PredefinedMenuItem::separator(),
                        &PredefinedMenuItem::cut(None),
                        &PredefinedMenuItem::copy(None),
                        &PredefinedMenuItem::paste(None),
                        &PredefinedMenuItem::select_all(None),
                    ],
                )
                .unwrap(),
                &Submenu::with_items(
                    "View",
                    true,
                    &[
                        &reload,
                        &browser,
                        &PredefinedMenuItem::separator(),
                        &PredefinedMenuItem::fullscreen(None),
                    ],
                )
                .unwrap(),
                &Submenu::with_items(
                    "Window",
                    true,
                    &[
                        &PredefinedMenuItem::minimize(None),
                        &PredefinedMenuItem::maximize(None),
                    ],
                )
                .unwrap(),
            ];
            bar.append_items(&items).unwrap();
            Self {
                bar,
                reload,
                browser,
            }
        }

        /// Must run once the app has started.
        pub fn init(&self) {
            self.bar.init_for_nsapp();
        }

        pub fn action(&self, e: &MenuEvent) -> Option<Action> {
            if e.id == *self.reload.id() {
                Some(Action::Reload)
            } else if e.id == *self.browser.id() {
                Some(Action::OpenBrowser)
            } else {
                None
            }
        }
    }
}

mod tray {
    //! Tray icon (Windows) or menu bar icon (macOS) with Boothmate's background menu.

    use super::Action;
    use crate::autostart;
    use std::path::PathBuf;
    use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

    pub struct Tray {
        _icon: TrayIcon,
        show: MenuItem,
        browser: MenuItem,
        bar: CheckMenuItem,
        bar_start: CheckMenuItem,
        autostart: CheckMenuItem,
        quit: MenuItem,
        dir: PathBuf,
    }

    impl Tray {
        pub fn new(dir: PathBuf, bar_at_start: bool) -> Result<Self, String> {
            let show = MenuItem::new("Show Boothmate", true, None);
            let browser = MenuItem::new("Open in Browser", true, None);
            let bar = CheckMenuItem::new("Live Bar (Always on Top)", true, false, None);
            let bar_start = CheckMenuItem::new("Open Live Bar at Start", true, bar_at_start, None);
            let label = if cfg!(windows) {
                "Start with Windows"
            } else {
                "Start at Login"
            };
            let autostart = CheckMenuItem::new(label, true, autostart::is_enabled(&dir), None);
            let quit = MenuItem::new("Quit Boothmate", true, None);
            let menu = Menu::with_items(&[
                &show,
                &browser,
                &PredefinedMenuItem::separator(),
                &bar,
                &bar_start,
                &PredefinedMenuItem::separator(),
                &autostart,
                &PredefinedMenuItem::separator(),
                &quit,
            ])
            .map_err(|e| e.to_string())?;
            let builder = TrayIconBuilder::new().with_tooltip("Boothmate");
            #[cfg(target_os = "macos")]
            let builder = builder.with_icon_templated(icon()?);
            #[cfg(windows)]
            let builder = builder.with_icon(icon()?);
            let icon = builder
                .with_menu(Box::new(menu))
                // Windows: left click shows the window, right click the menu.
                .with_menu_on_left_click(!cfg!(windows))
                .build()
                .map_err(|e| e.to_string())?;
            Ok(Self {
                _icon: icon,
                show,
                browser,
                bar,
                bar_start,
                autostart,
                quit,
                dir,
            })
        }

        pub fn action(&self, e: &MenuEvent) -> Option<Action> {
            let id = &e.id;
            if id == self.show.id() {
                Some(Action::Show)
            } else if id == self.browser.id() {
                Some(Action::OpenBrowser)
            } else if id == self.bar.id() {
                Some(Action::ToggleBar)
            } else if id == self.bar_start.id() {
                Some(Action::BarAtStart)
            } else if id == self.autostart.id() {
                Some(Action::Autostart)
            } else if id == self.quit.id() {
                Some(Action::Quit)
            } else {
                None
            }
        }

        /// Check mark of the live bar entry: shows whether the bar is open.
        pub fn set_bar(&self, open: bool) {
            self.bar.set_checked(open);
        }

        /// "Open Live Bar at Start": the check mark has already flipped with the click.
        pub fn bar_at_start(&self) -> bool {
            self.bar_start.is_checked()
        }

        /// The check mark has already flipped with the click; apply it.
        pub fn toggle_autostart(&self) {
            let on = self.autostart.is_checked();
            match autostart::set(&self.dir, on) {
                Ok(()) => crate::log::info(if on {
                    "start at login: on"
                } else {
                    "start at login: off"
                }),
                Err(e) => crate::log::warn(&format!("start at login: {e}")),
            }
            // Show what is really set, also after an error.
            self.autostart.set_checked(autostart::is_enabled(&self.dir));
        }
    }

    /// The spotlight logo. macOS: black template image (the system colors it for light and
    /// dark menu bars). Windows: the small colored app icon, readable on any task bar.
    fn icon() -> Result<Icon, String> {
        #[cfg(target_os = "macos")]
        let png = super::icon::TRAY_TEMPLATE;
        #[cfg(windows)]
        let png = super::icon::APP_SMALL;
        let (rgba, w, h) = super::icon::decode(png)?;
        Icon::from_rgba(rgba, w, h).map_err(|e| e.to_string())
    }
}

mod icon {
    //! Boothmate's logo (a cat peeking over a fader desk). Sources: assets/icon/*.svg,
    //! the PNGs and the .ico are rendered from them.

    /// App icon, 512 px: window icon on Windows, Dock icon on macOS.
    pub const APP: &[u8] = include_bytes!("../assets/icon/boothmate-512.png");
    /// App icon, 32 px: Windows tray.
    #[cfg(windows)]
    pub const APP_SMALL: &[u8] = include_bytes!("../assets/icon/boothmate-32.png");
    /// Black glyph on transparent, 44 px (22 pt menu bar at 2x): macOS template image.
    #[cfg(target_os = "macos")]
    pub const TRAY_TEMPLATE: &[u8] = include_bytes!("../assets/icon/boothmate-tray-44.png");

    /// PNG to RGBA pixels, width, height.
    pub fn decode(data: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(data));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
        let mut buf = vec![0; reader.output_buffer_size().ok_or("icon too large")?];
        let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
        buf.truncate(info.buffer_size());
        let rgba = match info.color_type {
            png::ColorType::Rgba => buf,
            png::ColorType::Rgb => buf
                .chunks(3)
                .flat_map(|p| [p[0], p[1], p[2], 255])
                .collect(),
            other => return Err(format!("unsupported icon format {other:?}")),
        };
        Ok((rgba, info.width, info.height))
    }

    /// Window icon (title bar and task bar on Windows; macOS ignores it).
    pub fn window() -> Option<tao::window::Icon> {
        let (rgba, w, h) = decode(APP).ok()?;
        tao::window::Icon::from_rgba(rgba, w, h).ok()
    }

    /// Dock and app switcher icon. Without an .app bundle macOS would show a generic one.
    #[cfg(target_os = "macos")]
    pub fn set_dock_icon() {
        use objc2::{AllocAnyThread, MainThreadMarker};
        use objc2_app_kit::{NSApplication, NSImage};
        use objc2_foundation::NSData;

        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let data = NSData::with_bytes(APP);
        if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
            // Safety: called on the main thread with a valid image.
            unsafe { NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&image)) };
        }
    }
}
