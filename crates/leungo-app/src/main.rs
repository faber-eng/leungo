//! The app that desktop shortcuts start, so no terminal is needed.
//!
//! On macOS this is `Leungo.app`: a window showing the dashboard and a menu
//! bar item, with the engine (`leungo gui`) as a child process. On Windows it
//! starts `leungo gui` with no console window, and the engine quits when the
//! dashboard window is closed. `leungo.exe` stays a console program for the
//! terminal.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(target_os = "macos")]
mod mac;

#[cfg(target_os = "macos")]
fn main() {
    mac::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    use std::path::PathBuf;
    use std::process::Command;

    let name = if cfg!(windows) {
        "leungo.exe"
    } else {
        "leungo"
    };
    let leungo = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(name)))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from(name));
    let mut cmd = Command::new(leungo);
    cmd.args(["gui", "--quit-on-close"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    if cmd.spawn().is_err() {
        std::process::exit(1);
    }
}
