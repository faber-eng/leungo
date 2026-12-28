//! Track changes and now-playing information from media players.
//!
//! Each platform has its own source: MPRIS over D-Bus on Linux, AppleScript
//! polling of Spotify and Music on macOS, the system media controls on
//! Windows. All of them report a track
//! signature on a channel (used to decide when to re-analyze) and keep a
//! shared `NowPlaying` up to date for display.

use anyhow::Result;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub mod applescript;
#[cfg(target_os = "linux")]
mod mpris;
pub mod smtc;

/// A cover image held in memory, from systems that hand over the picture
/// itself instead of an address.
#[derive(Clone, Debug, PartialEq)]
pub struct Cover {
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

impl Cover {
    /// `None` unless the bytes are an image format every browser shows.
    pub fn from_bytes(bytes: Vec<u8>) -> Option<Self> {
        let mime = match bytes.as_slice() {
            [0x89, b'P', b'N', b'G', ..] => "image/png",
            [0xFF, 0xD8, 0xFF, ..] => "image/jpeg",
            [b'G', b'I', b'F', b'8', ..] => "image/gif",
            [b'B', b'M', ..] => "image/bmp",
            [
                b'R',
                b'I',
                b'F',
                b'F',
                _,
                _,
                _,
                _,
                b'W',
                b'E',
                b'B',
                b'P',
                ..,
            ] => "image/webp",
            _ => return None,
        };
        Some(Cover { mime, bytes })
    }

    /// Differs between images, so a page can tell when to reload.
    pub fn id(&self) -> String {
        let mut h = DefaultHasher::new();
        self.bytes.hash(&mut h);
        format!("{:x}", h.finish())
    }
}

/// What a player says it is playing, for display.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NowPlaying {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Address of the cover image, from players that give one (Spotify).
    pub art_url: Option<String>,
    /// The cover image itself, from Windows.
    pub cover: Option<Arc<Cover>>,
    pub duration_s: Option<f64>,
    /// Seconds into the song, and when that was read.
    pub position: Option<(f64, Instant)>,
    pub playing: bool,
    /// The title may name any web video, so it is never sent anywhere.
    pub from_browser: bool,
}

const BROWSERS: [&str; 17] = [
    "browser",
    "chrome",
    "chromium",
    "firefox",
    "mozilla",
    "msedge",
    "microsoftedge",
    "brave",
    "opera",
    "vivaldi",
    "safari",
    "librewolf",
    "waterfox",
    "floorp",
    "epiphany",
    "falkon",
    "konqueror",
];

/// Whether a Windows app id or an MPRIS bus name belongs to a web browser.
/// Firefox on Windows reports a 16-digit hash of its install path as its id.
pub fn is_browser(id: &str) -> bool {
    let id = id.to_lowercase();
    let hash = id.split(';').next().unwrap_or("");
    BROWSERS.iter().any(|b| id.contains(b))
        || (hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
}

impl NowPlaying {
    /// Where the song is now, counted on from the last reading.
    pub fn position_now(&self) -> Option<f64> {
        let (at, read) = self.position?;
        let now = at
            + if self.playing {
                read.elapsed().as_secs_f64()
            } else {
                0.0
            };
        Some(self.duration_s.map_or(now, |d| now.min(d)))
    }
}

/// Shared with the UI; the monitor keeps it current.
pub type NowPlayingHandle = Arc<Mutex<Option<NowPlaying>>>;

/// Starts the monitor for this platform. The receiver yields one signature
/// per track change (and one for the track playing at startup).
pub fn spawn_with_now_playing() -> Result<(Receiver<String>, NowPlayingHandle)> {
    #[cfg(target_os = "linux")]
    {
        mpris::spawn_with_now_playing()
    }
    #[cfg(target_os = "macos")]
    {
        applescript::spawn_with_now_playing()
    }
    #[cfg(windows)]
    {
        smtc::spawn_with_now_playing()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        anyhow::bail!("no media player integration for this platform")
    }
}

/// Like `spawn_with_now_playing` without the display handle.
pub fn spawn() -> Result<Receiver<String>> {
    spawn_with_now_playing().map(|(rx, _)| rx)
}

#[cfg(test)]
mod tests {
    use super::{Cover, is_browser};

    #[test]
    fn only_images_become_covers() {
        let png = Cover::from_bytes(b"\x89PNG\r\n\x1a\n1".to_vec()).unwrap();
        let other = Cover::from_bytes(b"\x89PNG\r\n\x1a\n2".to_vec()).unwrap();
        assert_eq!(png.mime, "image/png");
        assert_ne!(png.id(), other.id());
        assert!(Cover::from_bytes(b"<svg onload=alert(1)>".to_vec()).is_none());
        assert!(Cover::from_bytes(Vec::new()).is_none());
    }

    #[test]
    fn browsers_are_told_from_music_apps() {
        for id in [
            "chrome.exe",
            "MSEdge",
            "308046B0AF4A39CB",
            "308046B0AF4A39CB;PrivateBrowsingAUMID",
            "org.mpris.MediaPlayer2.firefox.instance_1_42",
            "org.mpris.MediaPlayer2.chromium.instance7",
            "org.mpris.MediaPlayer2.plasma-browser-integration",
        ] {
            assert!(is_browser(id), "{id}");
        }
        for id in [
            "Spotify.exe",
            "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify",
            "org.mpris.MediaPlayer2.spotify",
            "org.mpris.MediaPlayer2.vlc",
        ] {
            assert!(!is_browser(id), "{id}");
        }
    }
}
