//! Native window: shows the web UI in the system web view (WebKit on macOS, WebView2 on
//! Windows). The web server keeps running as before, so a browser or tablet can still connect.
//!
//! The window owns the main thread (macOS requires that); the core runs on a second thread
//! and reports through [`Events`]. A tray icon (menu bar icon on macOS) keeps Boothmate
//! running in the background: closing the window only hides it, "Quit" in the icon's menu
//! stops Boothmate. The menu also switches the start at login on and off.

use tao::dpi::LogicalSize;
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Window, WindowBuilder};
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

/// Opens the window and the tray icon and runs `start` with a handle for the core.
/// `background` starts with the window hidden (login item). `dir` is the data folder, for
/// the login item. Never returns.
pub fn run(start: impl FnOnce(Events), background: bool, dir: std::path::PathBuf) -> ! {
    run_inner(Some(Box::new(start)), None, background, Some(dir))
}

/// Shows only an error, for problems before the core could start (e.g. a broken
/// `boothmate.toml`). Never returns.
pub fn show_error(msg: String) -> ! {
    run_inner(None, Some(msg), false, None)
}

type Start<'a> = Box<dyn FnOnce(Events) + 'a>;

fn run_inner(
    start: Option<Start>,
    error: Option<String>,
    background: bool,
    dir: Option<std::path::PathBuf>,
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
    let window = WindowBuilder::new()
        .with_title("Boothmate")
        .with_inner_size(LogicalSize::new(1280.0, 820.0))
        .with_min_inner_size(LogicalSize::new(420.0, 360.0))
        .with_visible(!background)
        .with_window_icon(icon::window())
        .build(&event_loop)
        .unwrap_or_else(|e| fatal(&format!("cannot open window: {e}")));

    // Web view cache and storage go to the temp folder, not onto the USB stick.
    let mut context = WebContext::new(Some(std::env::temp_dir().join("boothmate-webview")));
    let html = match &error {
        Some(e) => error_page(e),
        None => page("Starting ..."),
    };
    let webview = build_webview(&window, &mut context, &html)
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
    event_loop.run(move |event, target, flow| {
        *flow = ControlFlow::Wait;
        let mut action = None;
        match event {
            Event::NewEvents(StartCause::Init) => {
                #[cfg(target_os = "macos")]
                menu.init();
                // Only with the core running: the error window quits on close.
                if let Some(dir) = &dir {
                    match tray::Tray::new(dir.clone()) {
                        Ok(t) => tray = Some(t),
                        Err(e) => {
                            crate::log::warn(&format!("no tray icon: {e}"));
                            // Without the icon there is no way back to a hidden window.
                            show(&window, target);
                        }
                    }
                }
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if tray.is_some() {
                    hide(&window, target);
                } else {
                    crate::log::info("window closed, stopping");
                    *flow = ControlFlow::Exit;
                }
            }
            #[cfg(target_os = "macos")]
            Event::Reopen { .. } => show(&window, target),
            Event::UserEvent(UserEvent::Ready(u)) => {
                let _ = webview.load_url(&u);
                url = u;
            }
            Event::UserEvent(UserEvent::Failed(e)) => {
                let _ = webview.load_html(&error_page(&e));
                show(&window, target);
            }
            Event::UserEvent(UserEvent::Quit) => *flow = ControlFlow::Exit,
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
        match action {
            Some(Action::Show) => show(&window, target),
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
    })
}

/// What a menu click asks for.
enum Action {
    Show,
    #[cfg_attr(windows, allow(dead_code))]
    Reload,
    OpenBrowser,
    Autostart,
    Quit,
}

type Target = tao::event_loop::EventLoopWindowTarget<UserEvent>;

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

fn build_webview(
    window: &Window,
    context: &mut WebContext,
    html: &str,
) -> Result<WebView, wry::Error> {
    WebViewBuilder::new_with_web_context(context)
        .with_html(html)
        .with_devtools(cfg!(debug_assertions))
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
        autostart: CheckMenuItem,
        quit: MenuItem,
        dir: PathBuf,
    }

    impl Tray {
        pub fn new(dir: PathBuf) -> Result<Self, String> {
            let show = MenuItem::new("Show Boothmate", true, None);
            let browser = MenuItem::new("Open in Browser", true, None);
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
            } else if id == self.autostart.id() {
                Some(Action::Autostart)
            } else if id == self.quit.id() {
                Some(Action::Quit)
            } else {
                None
            }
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
    //! Boothmate's logo (spotlight with a beat in its beam). Sources: assets/icon/*.svg,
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
