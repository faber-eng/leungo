//! Windows: polls the system media controls (the panel behind the volume
//! flyout), which Spotify, browsers, Media Player and most other players
//! report to.

use crate::NowPlaying;

/// The track signature and display info for what `app` reports. Returns
/// `None` when the session has no title yet.
pub fn track(app: &str, title: &str, artist: &str, album: &str) -> Option<(String, NowPlaying)> {
    if title.is_empty() {
        return None;
    }
    let app = app.strip_suffix(".exe").unwrap_or(app).to_lowercase();
    Some((
        format!("{app}:{title}|{artist}|{album}"),
        NowPlaying {
            title: title.to_string(),
            artist: artist.to_string(),
            album: album.to_string(),
            from_browser: crate::is_browser(&app),
            ..Default::default()
        },
    ))
}

/// Seconds into the song and its length, from a position that was right
/// `age_s` ago. `None` when the player reports no timeline.
pub fn timeline(position_s: f64, end_s: f64, age_s: f64, playing: bool) -> Option<(f64, f64)> {
    if end_s <= 0.0 {
        return None;
    }
    let moved = if playing { age_s.max(0.0) } else { 0.0 };
    Some(((position_s + moved).clamp(0.0, end_s), end_s))
}

#[cfg(windows)]
pub use imp::spawn_with_now_playing;

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::{Cover, NowPlayingHandle};
    use anyhow::{Context, Result};
    use std::sync::mpsc::{Receiver, channel};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionMediaProperties as MediaProperties,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
    };
    use windows::Storage::Streams::DataReader;

    /// Players send the title first; until the new cover arrives, Windows
    /// has none or still gives the last song's.
    const COVER_POLLS: u32 = 10;
    const MAX_COVER_BYTES: u64 = 8 * 1024 * 1024;

    const TICKS_PER_S: f64 = 1e7;
    /// Windows counts from 1601.
    const UNIX_EPOCH_S: f64 = 11_644_473_600.0;

    fn read_timeline(session: &Session, playing: bool) -> Option<(f64, f64)> {
        let t = session.GetTimelineProperties().ok()?;
        let updated = t.LastUpdatedTime().ok()?.UniversalTime as f64 / TICKS_PER_S - UNIX_EPOCH_S;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        timeline(
            t.Position().ok()?.Duration as f64 / TICKS_PER_S,
            t.EndTime().ok()?.Duration as f64 / TICKS_PER_S,
            now.as_secs_f64() - updated,
            playing,
        )
    }

    fn read_cover(props: &MediaProperties) -> Option<Cover> {
        let stream = props.Thumbnail().ok()?.OpenReadAsync().ok()?.join().ok()?;
        let size = stream.Size().ok()?;
        if size > MAX_COVER_BYTES {
            return None;
        }
        let reader = DataReader::CreateDataReader(&stream).ok()?;
        let loaded = reader.LoadAsync(size as u32).ok()?.join().ok()?;
        let mut bytes = vec![0; loaded as usize];
        reader.ReadBytes(&mut bytes).ok()?;
        Cover::from_bytes(bytes)
    }

    fn query(manager: &Manager) -> Option<(String, NowPlaying, MediaProperties)> {
        let session = manager.GetCurrentSession().ok()?;
        let status = session.GetPlaybackInfo().ok()?.PlaybackStatus().ok()?;
        let playing = status == PlaybackStatus::Playing;
        if !playing && status != PlaybackStatus::Paused {
            return None;
        }
        let props = session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
        let text = |v: windows::core::Result<windows::core::HSTRING>| {
            v.map(|s| s.to_string()).unwrap_or_default()
        };
        let (sig, mut info) = track(
            &text(session.SourceAppUserModelId()),
            &text(props.Title()),
            &text(props.Artist()),
            &text(props.AlbumTitle()),
        )?;
        info.playing = playing;
        if let Some((position, length)) = read_timeline(&session, playing) {
            info.position = Some((position, Instant::now()));
            info.duration_s = Some(length);
        }
        Some((sig, info, props))
    }

    pub fn spawn_with_now_playing() -> Result<(Receiver<String>, NowPlayingHandle)> {
        let manager = Manager::RequestAsync()
            .and_then(|op| op.join())
            .context("open the system media controls")?;
        let (tx, rx) = channel::<String>();
        let handle: NowPlayingHandle = Arc::new(Mutex::new(None));
        let shared = handle.clone();
        std::thread::Builder::new()
            .name("leungo-smtc".into())
            .spawn(move || {
                let mut last: Option<String> = None;
                let mut cover_polls = 0;
                loop {
                    if let Some((sig, mut info, props)) = query(&manager) {
                        let changed = last.as_deref() != Some(sig.as_str());
                        if let Ok(mut n) = shared.lock() {
                            if !changed {
                                info.cover = n.take().and_then(|n| n.cover);
                            }
                            *n = Some(info);
                        }
                        if changed {
                            last = Some(sig.clone());
                            cover_polls = COVER_POLLS;
                            if tx.send(sig).is_err() {
                                break;
                            }
                        }
                        if cover_polls > 0 {
                            cover_polls -= 1;
                            if let Some(cover) = read_cover(&props)
                                && let Ok(mut n) = shared.lock()
                                && let Some(n) = n.as_mut()
                                && n.cover.as_deref() != Some(&cover)
                            {
                                n.cover = Some(Arc::new(cover));
                            }
                        }
                    } else if let Ok(mut n) = shared.lock()
                        && let Some(n) = n.as_mut()
                    {
                        // the player quit: the last song stays, but stands still
                        n.position = n.position_now().map(|p| (p, Instant::now()));
                        n.playing = false;
                    }
                    std::thread::sleep(Duration::from_millis(1000));
                }
            })
            .context("spawn media controls poller")?;
        Ok((rx, handle))
    }
}

#[cfg(test)]
mod tests {
    use super::{timeline, track};

    #[test]
    fn the_position_moves_on_since_the_last_report_only_while_playing() {
        assert_eq!(timeline(60.0, 200.0, 5.0, true), Some((65.0, 200.0)));
        assert_eq!(timeline(60.0, 200.0, 5.0, false), Some((60.0, 200.0)));
        assert_eq!(timeline(198.0, 200.0, 5.0, true), Some((200.0, 200.0)));
        assert_eq!(timeline(60.0, 200.0, -1.0, true), Some((60.0, 200.0)));
        assert_eq!(timeline(0.0, 0.0, 5.0, true), None);
    }

    #[test]
    fn signs_a_track_by_app_title_artist_and_album() {
        let (sig, np) = track("Spotify.exe", "Not Like Us", "Kendrick Lamar", "GNX").unwrap();
        assert_eq!(sig, "spotify:Not Like Us|Kendrick Lamar|GNX");
        assert_eq!(np.artist, "Kendrick Lamar");
        assert!(!np.from_browser);
        assert!(
            track("chrome.exe", "A video", "", "")
                .unwrap()
                .1
                .from_browser
        );
    }

    #[test]
    fn a_session_without_a_title_is_nothing() {
        assert!(track("chrome", "", "", "").is_none());
    }
}
