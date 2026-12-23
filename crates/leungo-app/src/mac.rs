//! The macOS app: one window with the dashboard, a menu bar item, and the
//! engine as a child process. The engine is not run in this process because
//! macOS may run a launched app at background priority, audio threads
//! included; a child keeps normal and realtime priorities.

use leungo_core::paths;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tao::dpi::LogicalSize;
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::macos::WindowBuilderExtMacOS;
use tao::window::{Theme, WindowBuilder};
use tray_icon::menu::accelerator::{Accelerator, Code, Modifiers};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIconBuilder};
use wry::{NewWindowResponse, WebViewBuilder};

const TRAY_PNG: &[u8] = include_bytes!("../../../assets/brand/tray/leungo-tray-32.png");
/// How long the engine gets to put the sound output back before it is killed.
const QUIT_GRACE: Duration = Duration::from_secs(5);

const OPEN: &str = "open";
const SOUND: &str = "sound";
const QUIT: &str = "quit";

enum AppEvent {
    Menu(String),
    /// The dashboard answers; load it.
    Ready,
    /// The engine exited on its own with an error.
    Failed,
}

/// The engine sits next to this program: `leungo-bin` inside the bundle,
/// `leungo` in a cargo build directory. The bundle's own executable is
/// `Leungo`, which is the same file as `leungo` on a case-insensitive disk,
/// so that name is never tried from there.
fn engine_path(app: &std::path::Path) -> PathBuf {
    let bundled = app.with_file_name("leungo-bin");
    let is_bundle = app.file_name().is_some_and(|n| n == "Leungo");
    if is_bundle || bundled.is_file() {
        bundled
    } else {
        app.with_file_name("leungo")
    }
}

fn log_path() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    home.unwrap_or_else(std::env::temp_dir)
        .join("Library/Logs/Leungo/leungo.log")
}

fn open_log() -> Option<File> {
    let path = log_path();
    std::fs::create_dir_all(path.parent()?).ok()?;
    // one run per file, so it cannot grow without bound
    OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
        .ok()
}

fn spawn_engine(exe: &std::path::Path, port: u16) -> std::io::Result<Child> {
    let mut cmd = Command::new(exe);
    cmd.args(["gui", "--no-open", "--quit-with-parent", "--port"])
        .arg(port.to_string())
        .stdin(Stdio::piped());
    if let Some(log) = open_log() {
        if let Ok(copy) = log.try_clone() {
            cmd.stdout(copy);
        }
        cmd.stderr(log);
    }
    cmd.spawn()
}

/// True when a Leungo dashboard, not some other program, answers on `port`.
fn dashboard_answers(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(1)));
    let request = b"GET /api/state HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
    if s.write_all(request).is_err() {
        return false;
    }
    let mut body = String::new();
    let _ = s.read_to_string(&mut body);
    body.starts_with("HTTP/1.1 200") && body.contains("\"bandFreqs\"")
}

fn post(port: u16, path: &str) {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    if let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) {
        let _ = s.set_read_timeout(Some(Duration::from_secs(1)));
        let _ = write!(
            s,
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let _ = s.read_to_end(&mut Vec::new());
    }
}

/// Reports when the dashboard comes up, and if the engine dies.
fn watch(child: Arc<Mutex<Option<Child>>>, port: u16, proxy: EventLoopProxy<AppEvent>) {
    std::thread::spawn(move || {
        let mut ready = false;
        loop {
            let status = match child.lock() {
                Ok(mut c) => match c.as_mut() {
                    Some(c) => c.try_wait().ok().flatten(),
                    None => return,
                },
                Err(_) => return,
            };
            if !ready && dashboard_answers(port) {
                ready = true;
                let _ = proxy.send_event(AppEvent::Ready);
            }
            if let Some(status) = status {
                // a clean exit with a dashboard up means another Leungo
                // already had the port; its dashboard is the one shown
                if !status.success() || !ready {
                    let _ = proxy.send_event(AppEvent::Failed);
                }
                return;
            }
            std::thread::sleep(Duration::from_millis(if ready { 1000 } else { 200 }));
        }
    });
}

/// Closes the engine's stdin and waits for it to restore the sound output.
fn stop_engine(child: &Mutex<Option<Child>>, exe: &std::path::Path) {
    let Some(mut child) = child.lock().ok().and_then(|mut c| c.take()) else {
        return;
    };
    drop(child.stdin.take());
    let started = Instant::now();
    while started.elapsed() < QUIT_GRACE {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    let _ = Command::new(exe).arg("restore").status();
}

fn page(title: &str, body: &str) -> String {
    let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;");
    format!(
        "<!doctype html><meta charset=utf-8><body style=\"font:14px -apple-system;\
         background:#141614;color:#F6F7F2;padding:40px\"><h2>{}</h2>\
         <pre style=\"white-space:pre-wrap\">{}</pre>",
        escape(title),
        escape(body)
    )
}

fn failure_page() -> String {
    let log = std::fs::read_to_string(log_path()).unwrap_or_default();
    let lines: Vec<&str> = log.lines().collect();
    let tail = lines[lines.len().saturating_sub(20)..].join("\n");
    page(
        "Leungo could not start",
        &format!("{tail}\n\nFull log: {}", log_path().display()),
    )
}

fn tray_image() -> Option<Icon> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(TRAY_PNG));
    decoder.set_transformations(
        png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
    );
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::GrayscaleAlpha => buf
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        _ => return None,
    };
    Icon::from_rgba(rgba, info.width, info.height).ok()
}

/// The menu bar at the top of the screen. Without an Edit menu, copy and
/// paste shortcuts do nothing in the dashboard's text fields.
fn app_menu() -> tray_icon::menu::Result<Menu> {
    let quit = MenuItem::with_id(
        QUIT,
        "Quit Leungo",
        true,
        Some(Accelerator::new(Modifiers::META, Code::KeyQ)),
    );
    let app = Submenu::with_items(
        "Leungo",
        true,
        &[
            &PredefinedMenuItem::about(None, None),
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::hide(None),
            &PredefinedMenuItem::hide_others(None),
            &PredefinedMenuItem::separator(),
            &quit,
        ],
    )?;
    let edit = Submenu::with_items(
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
    )?;
    let window = Submenu::with_items(
        "Window",
        true,
        &[
            &PredefinedMenuItem::minimize(None),
            &PredefinedMenuItem::close_window(None),
        ],
    )?;
    Menu::with_items(&[&app, &edit, &window])
}

fn open_externally(url: &str) {
    if url.starts_with("https://") || url.starts_with("http://") {
        let _ = Command::new("open").arg(url).status();
    }
}

fn fail(message: &str) -> ! {
    eprintln!("error: {message}");
    std::process::exit(1);
}

pub fn run() {
    let port = paths::load_or_create_config()
        .map(|c| c.gui.port)
        .unwrap_or(8431);
    let exe = match std::env::current_exe() {
        Ok(app) => engine_path(&app),
        Err(e) => fail(&format!("cannot find the app's own path: {e}")),
    };

    let event_loop = EventLoopBuilder::<AppEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
        let _ = proxy.send_event(AppEvent::Menu(e.id.0));
    })));

    let window = WindowBuilder::new()
        .with_title("Leungo")
        .with_inner_size(LogicalSize::new(1160.0, 760.0))
        // the title bar takes the page's background, so the two read as one
        .with_theme(Some(Theme::Dark))
        .with_background_color((13, 11, 22, 255))
        .with_titlebar_transparent(true)
        .with_title_hidden(true)
        .with_min_inner_size(LogicalSize::new(420.0, 480.0))
        .build(&event_loop)
        .unwrap_or_else(|e| fail(&format!("cannot open a window: {e}")));

    // the window shows the local dashboard only; other links go to the browser
    let home = format!("http://127.0.0.1:{port}");
    let local = format!("{home}/");
    let webview = WebViewBuilder::new()
        .with_html(page("Starting Leungo", ""))
        .with_navigation_handler(move |url| {
            let stays = !url.starts_with("http") || url.starts_with(&local);
            if !stays {
                open_externally(&url);
            }
            stays
        })
        .with_new_window_req_handler(|url, _| {
            open_externally(&url);
            NewWindowResponse::Deny
        })
        .build(&window)
        .unwrap_or_else(|e| fail(&format!("cannot show the dashboard: {e}")));

    let child = Arc::new(Mutex::new(match spawn_engine(&exe, port) {
        Ok(c) => Some(c),
        Err(e) => {
            let _ = webview.load_html(&page(
                "Leungo could not start",
                &format!("{}: {e}", exe.display()),
            ));
            None
        }
    }));
    watch(child.clone(), port, event_loop.create_proxy());

    let better_sound = CheckMenuItem::with_id(SOUND, "Better sound", true, true, None);
    let mut tray = None;
    let mut menu = None;

    event_loop.run(move |event, _, control_flow| {
        // wake once a second to keep the check mark in step with the dashboard
        *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_secs(1));
        let show = || {
            window.set_visible(true);
            window.set_focus();
        };
        match event {
            // menus have to be made once the application is running
            Event::NewEvents(StartCause::Init) => {
                match app_menu() {
                    Ok(m) => {
                        m.init_for_nsapp();
                        menu = Some(m);
                    }
                    Err(e) => eprintln!("no app menu: {e}"),
                }
                let items = Menu::with_items(&[
                    &MenuItem::with_id(OPEN, "Open Leungo", true, None),
                    &better_sound,
                    &PredefinedMenuItem::separator(),
                    &MenuItem::with_id(QUIT, "Quit Leungo", true, None),
                ]);
                let mut builder = TrayIconBuilder::new().with_tooltip("Leungo");
                if let Ok(items) = items {
                    builder = builder.with_menu(Box::new(items));
                }
                builder = match tray_image() {
                    Some(icon) => builder.with_icon_templated(icon),
                    None => builder.with_title("Leungo"),
                };
                match builder.build() {
                    Ok(t) => tray = Some(t),
                    Err(e) => eprintln!("no menu bar item: {e}"),
                }
            }
            Event::NewEvents(StartCause::ResumeTimeReached { .. }) => {
                better_sound.set_checked(!paths::bypass_flag_path().exists());
            }
            Event::UserEvent(AppEvent::Ready) => {
                let _ = webview.load_url(&home);
            }
            Event::UserEvent(AppEvent::Failed) => {
                let _ = webview.load_html(&failure_page());
                show();
            }
            Event::UserEvent(AppEvent::Menu(id)) => match id.as_str() {
                OPEN => show(),
                // the item has already flipped its own check mark
                SOUND => {
                    let state = if better_sound.is_checked() {
                        "off"
                    } else {
                        "on"
                    };
                    post(port, &format!("/api/bypass/{state}"));
                }
                QUIT => {
                    window.set_visible(false);
                    tray = None;
                    *control_flow = ControlFlow::Exit;
                }
                _ => {}
            },
            // closing the window keeps the music processed; quit is in the menus
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => window.set_visible(false),
            // the Dock icon, or opening the app again
            Event::Reopen { .. } => show(),
            // every way out ends here, including Quit from the Dock and logout
            Event::LoopDestroyed => stop_engine(&child, &exe),
            _ => {}
        }
        let _ = (&tray, &menu);
    });
}

#[cfg(test)]
mod tests {
    use super::engine_path;
    use std::path::Path;

    #[test]
    fn the_bundled_app_never_starts_itself() {
        let app = Path::new("/nowhere/Leungo.app/Contents/MacOS/Leungo");
        assert_eq!(engine_path(app), app.with_file_name("leungo-bin"));
    }

    #[test]
    fn a_cargo_build_uses_the_cli_next_to_it() {
        let app = Path::new("/nowhere/target/release/leungo-app");
        assert_eq!(engine_path(app), app.with_file_name("leungo"));
    }
}
