//! First-run checks for what each platform needs besides leungo, and a
//! guided install of the one piece it can fetch: Equalizer APO on Windows.

use anyhow::{Context, Result, bail, ensure};
use std::path::Path;
use std::process::Command;

/// A pinned third-party installer. The checksum is of the exact file, so a
/// changed or tampered download is refused.
pub struct Installer {
    pub name: &'static str,
    url: &'static str,
    sha256: &'static str,
    file_name: &'static str,
    /// Where to get it by hand when the download fails.
    pub page: &'static str,
}

#[cfg(all(windows, not(target_arch = "aarch64")))]
pub const INSTALLER: Installer = Installer {
    name: "Equalizer APO",
    url: "https://sourceforge.net/projects/equalizerapo/files/1.4.2/EqualizerAPO-x64-1.4.2.exe/download",
    sha256: "7403be7427bbe1936a40dded082829b6e217fc4f5990fee5cba501f0ae055afa",
    file_name: "EqualizerAPO-x64-1.4.2.exe",
    page: "https://sourceforge.net/projects/equalizerapo/files/",
};

#[cfg(all(windows, target_arch = "aarch64"))]
pub const INSTALLER: Installer = Installer {
    name: "Equalizer APO",
    url: "https://sourceforge.net/projects/equalizerapo/files/1.4.2/EqualizerAPO-ARM64-1.4.2.exe/download",
    sha256: "0dbfc64dee60f94cf77b297feb1f54d2633d49669bb474086fffb8db23e8f066",
    file_name: "EqualizerAPO-ARM64-1.4.2.exe",
    page: "https://sourceforge.net/projects/equalizerapo/files/",
};

#[cfg(not(windows))]
pub const INSTALLER: Installer = Installer {
    name: "",
    url: "",
    sha256: "",
    file_name: "",
    page: "",
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Downloading,
    InstallerOpened,
    Failed,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Downloading => "downloading",
            Phase::InstallerOpened => "opened",
            Phase::Failed => "failed",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Install {
    pub phase: Phase,
    pub detail: String,
}

impl Default for Install {
    fn default() -> Self {
        Install {
            phase: Phase::Idle,
            detail: String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocker {
    /// Linux: the EasyEffects program leungo drives is not installed.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Effects,
    /// Windows: Equalizer APO is not installed.
    #[cfg_attr(not(windows), allow(dead_code))]
    Apo,
    /// Windows: Equalizer APO is installed but not switched on for the
    /// device Windows plays to.
    #[cfg_attr(not(windows), allow(dead_code))]
    ApoDevice,
}

impl Blocker {
    pub fn as_str(self) -> &'static str {
        match self {
            Blocker::Effects => "effects",
            Blocker::Apo => "apo",
            Blocker::ApoDevice => "apo-device",
        }
    }

    /// Whether the install button fetches what is missing.
    pub fn can_install(self) -> bool {
        self == Blocker::Apo
    }
}

/// True when `command` (how leungo starts EasyEffects) can be found.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn command_in_path(command: &str, path: &std::ffi::OsStr) -> bool {
    if command.is_empty() {
        return false;
    }
    if command.contains('/') {
        return Path::new(command).is_file();
    }
    std::env::split_paths(path).any(|dir| dir.join(command).is_file())
}

#[cfg(target_os = "linux")]
pub fn effects_missing(command: &str) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    !command_in_path(command, &path)
}

/// The command that installs EasyEffects, chosen from the contents of
/// /etc/os-release (`ID` and `ID_LIKE`).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn install_hint(os_release: &str) -> String {
    let mut ids: Vec<String> = Vec::new();
    for line in os_release.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key == "ID" || key == "ID_LIKE" {
            ids.extend(
                value
                    .trim_matches('"')
                    .split_whitespace()
                    .map(|s| s.to_lowercase()),
            );
        }
    }
    let has = |names: &[&str]| ids.iter().any(|i| names.contains(&i.as_str()));
    if has(&["fedora", "rhel", "centos"]) {
        "sudo dnf install easyeffects".into()
    } else if has(&["debian", "ubuntu"]) {
        "sudo apt install easyeffects".into()
    } else if has(&["arch"]) {
        "sudo pacman -S easyeffects".into()
    } else if has(&["opensuse", "suse", "sles"]) {
        "sudo zypper install easyeffects".into()
    } else {
        "install the \"easyeffects\" package with your package manager".into()
    }
}

#[cfg(target_os = "linux")]
pub fn current_install_hint() -> String {
    install_hint(&std::fs::read_to_string("/etc/os-release").unwrap_or_default())
}

#[cfg(windows)]
pub fn blocker() -> Option<Blocker> {
    if leungo_applier_apo::install_dir().is_none() || leungo_applier_apo::config_dir().is_none() {
        return Some(Blocker::Apo);
    }
    match leungo_capture_wasapi::default_output() {
        Some((_, id)) if !leungo_applier_apo::enabled_on(&id) => Some(Blocker::ApoDevice),
        _ => None,
    }
}

#[cfg(not(windows))]
pub fn blocker() -> Option<Blocker> {
    None
}

/// The device the system plays to. On Windows, Equalizer APO has to be on
/// for it. Empty on Linux, where EasyEffects follows it.
#[cfg(windows)]
pub fn system_output() -> String {
    leungo_capture_wasapi::default_output()
        .map(|(name, _)| name)
        .unwrap_or_default()
}

#[cfg(target_os = "macos")]
pub fn system_output() -> String {
    leungo_standalone::route::default_output()
        .map(|o| o.name)
        .unwrap_or_default()
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn system_output() -> String {
    String::new()
}

/// Opens Equalizer APO's Device Selector, where the user ticks the devices
/// it runs on. It asks for administrator rights itself.
#[cfg(windows)]
pub fn open_device_selector() -> Result<()> {
    let dir = leungo_applier_apo::install_dir().context("Equalizer APO is not installed")?;
    crate::win::shell_open(dir.join("DeviceSelector.exe").as_os_str(), "runas")
}

#[cfg(not(windows))]
pub fn open_device_selector() -> Result<()> {
    bail!("the Device Selector is part of Equalizer APO on Windows")
}

/// What the engine's capture depends on: the system output and, on macOS, its
/// sample rate, which the audio tap takes over. Empty when it cannot be read.
#[cfg(target_os = "macos")]
pub fn capture_basis() -> String {
    use leungo_standalone::route;
    route::default_output()
        .and_then(|o| Some(format!("{} at {} Hz", o.name, route::sample_rate(o.id)?)))
        .unwrap_or_default()
}

#[cfg(not(target_os = "macos"))]
pub fn capture_basis() -> String {
    system_output()
}

/// True when the capture basis is no longer the one the engine started with.
pub fn default_moved(started_on: &str) -> bool {
    let now = capture_basis();
    !now.is_empty() && now != started_on
}

/// True when something the running engine depends on has gone away.
#[cfg(target_os = "macos")]
pub fn device_lost(active: &str) -> bool {
    leungo_standalone::route::find(active).is_none()
}

#[cfg(not(target_os = "macos"))]
pub fn device_lost(_active: &str) -> bool {
    blocker().is_some()
}

/// Outputs the dashboard offers; only macOS lets Leungo choose one.
#[cfg(target_os = "macos")]
pub fn outputs() -> Vec<String> {
    leungo_standalone::route::real_outputs()
        .into_iter()
        .map(|o| o.name)
        .collect()
}

#[cfg(not(target_os = "macos"))]
pub fn outputs() -> Vec<String> {
    Vec::new()
}

fn sha256_of(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    Ok(Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

#[cfg(windows)]
fn open_installer(path: &Path) -> Result<()> {
    crate::win::shell_open(path.as_os_str(), "open").context("could not open the installer")
}

#[cfg(not(windows))]
fn open_installer(_path: &Path) -> Result<()> {
    bail!("nothing to install on this platform")
}

const AFTER_INSTALL: &str =
    "In the installer, tick the device you listen on, then restart Windows.";

/// Downloads the pinned installer, checks its SHA-256 and opens it. The
/// installer asks for administrator rights itself.
pub fn install(progress: &dyn Fn(Phase, &str)) -> Result<()> {
    let installer = &INSTALLER;
    ensure!(
        !installer.url.is_empty(),
        "nothing to install on this platform"
    );
    let dir = std::env::temp_dir().join(format!("leungo-setup-{}", std::process::id()));
    std::fs::create_dir_all(&dir).context("create download directory")?;
    let file = dir.join(installer.file_name);

    progress(
        Phase::Downloading,
        &format!("Downloading {}", installer.name),
    );
    let status = Command::new("curl")
        .args([
            "--fail",
            "--location",
            "--silent",
            "--show-error",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--output",
        ])
        .arg(&file)
        .arg(installer.url)
        .status()
        .context("run curl")?;
    if !status.success() {
        bail!(
            "download failed; get {} from {}",
            installer.name,
            installer.page
        );
    }

    let sum = sha256_of(&file)?;
    if sum != installer.sha256 {
        let _ = std::fs::remove_file(&file);
        bail!(
            "the download did not match the expected checksum, so it was discarded; get {} from {}",
            installer.name,
            installer.page
        );
    }

    open_installer(&file)?;
    progress(Phase::InstallerOpened, AFTER_INSTALL);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Blocker, command_in_path, install_hint, sha256_of};

    #[cfg(all(windows, not(target_arch = "aarch64")))]
    #[test]
    fn the_windows_installer_fetches_the_same_equalizer_apo() {
        let iss = include_str!("../../../packaging/windows/leungo.iss");
        let installer = &super::INSTALLER;
        assert!(iss.contains(&format!("#define ApoUrl \"{}\"", installer.url)));
        assert!(iss.contains(&format!("#define ApoSha256 \"{}\"", installer.sha256)));
    }

    #[test]
    fn hashes_a_file_as_lowercase_hex() {
        let path = std::env::temp_dir().join(format!("leungo-sha-{}", std::process::id()));
        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(
            sha256_of(&path).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn offers_an_install_only_for_what_it_can_fetch() {
        assert!(Blocker::Apo.can_install());
        assert!(!Blocker::ApoDevice.can_install());
        assert!(!Blocker::Effects.can_install());
    }

    #[test]
    fn finds_a_command_on_the_path_only_when_the_file_exists() {
        let dir = std::env::temp_dir().join(format!("leungo-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("easyeffects"), b"").unwrap();
        let path = std::env::join_paths([&dir]).unwrap();
        assert!(command_in_path("easyeffects", &path));
        assert!(!command_in_path("not-installed", &path));
        assert!(!command_in_path("", &path));
        assert!(command_in_path(
            dir.join("easyeffects").to_str().unwrap(),
            &path
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn picks_the_install_command_for_the_distribution() {
        assert_eq!(
            install_hint("NAME=Fedora\nID=fedora\nVERSION_ID=44\n"),
            "sudo dnf install easyeffects"
        );
        assert_eq!(
            install_hint("ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n"),
            "sudo apt install easyeffects"
        );
        assert_eq!(
            install_hint("ID=endeavouros\nID_LIKE=arch\n"),
            "sudo pacman -S easyeffects"
        );
        assert!(install_hint("ID=plan9\n").contains("package manager"));
        assert!(install_hint("").contains("package manager"));
    }
}
