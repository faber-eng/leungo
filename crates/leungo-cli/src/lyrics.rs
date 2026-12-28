//! Lyrics for the playing song, from LRCLIB (lrclib.net). Only the title,
//! artist, album and length are sent, and only while the listener has online
//! lyrics switched on.

use anyhow::Result;
use leungo_core::headphones::http_get_within;
use leungo_players::NowPlaying;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const API: &str = "https://lrclib.net/api";
/// Skipping through songs should not send every one of them.
const SETTLE: Duration = Duration::from_millis(1200);
const TIMEOUT: Duration = Duration::from_secs(15);
/// Timed lyrics of a different cut of the song would drift.
const SAME_CUT_S: f64 = 3.0;

#[derive(Clone, Debug, Default, PartialEq)]
struct Found {
    lines: Vec<(f64, String)>,
    synced: bool,
}

#[derive(Default)]
struct Inner {
    key: String,
    status: &'static str,
    found: Found,
}

#[derive(Clone, Default)]
pub struct Lyrics {
    inner: Arc<Mutex<Inner>>,
}

impl Lyrics {
    /// Starts a lookup when the song changed. Returns what the page shows.
    pub fn track(&self, np: &NowPlaying, online: bool) -> Value {
        // Windows can report the last song's length just after a change, so
        // the right length has to start a new lookup.
        let length = np
            .duration_s
            .map_or(String::new(), |d| d.round().to_string());
        let key = [np.title.as_str(), &np.artist, &np.album, &length].join("\n");
        let Ok(mut g) = self.inner.lock() else {
            return Value::Null;
        };
        if !online || np.title.is_empty() {
            *g = Inner::default();
            return json!({ "key": key, "status": if online { "missing" } else { "off" } });
        }
        if np.from_browser {
            *g = Inner::default();
            return json!({ "key": key, "status": "browser" });
        }
        if g.key != key {
            *g = Inner {
                key: key.clone(),
                status: "loading",
                found: Found::default(),
            };
            let (inner, np, key) = (self.inner.clone(), np.clone(), key.clone());
            std::thread::spawn(move || {
                let current = || inner.lock().is_ok_and(|g| g.key == key);
                std::thread::sleep(SETTLE);
                if !current() {
                    return;
                }
                let result = look_up(&np, &|url| http_get_within(url, TIMEOUT));
                if let Ok(mut g) = inner.lock()
                    && g.key == key
                {
                    match result {
                        Ok(Some(found)) => {
                            g.found = found;
                            g.status = "ok";
                        }
                        Ok(None) => g.status = "missing",
                        Err(e) => {
                            tracing::warn!("lyrics lookup failed: {e:#}");
                            g.status = "error";
                        }
                    }
                }
            });
        }
        json!({ "key": key, "status": g.status })
    }

    pub fn body(&self) -> Value {
        self.inner.lock().map_or(
            Value::Null,
            |g| json!({ "synced": g.found.synced, "lines": g.found.lines }),
        )
    }
}

fn look_up(np: &NowPlaying, get: &dyn Fn(&str) -> Result<Option<String>>) -> Result<Option<Found>> {
    if let Some(d) = np.duration_s
        && !np.album.is_empty()
    {
        let url = format!(
            "{API}/get?track_name={}&artist_name={}&album_name={}&duration={}",
            encode(&np.title),
            encode(&np.artist),
            encode(&np.album),
            d.round()
        );
        if let Some(body) = get(&url)?
            && let Some(f) = read_entry(&serde_json::from_str(&body)?, np.duration_s)
        {
            return Ok(Some(f));
        }
    }
    let url = format!(
        "{API}/search?track_name={}&artist_name={}",
        encode(plain_title(&np.title)),
        encode(&np.artist)
    );
    let Some(body) = get(&url)? else {
        return Ok(None);
    };
    let hits: Vec<Value> = serde_json::from_str(&body)?;
    let found: Vec<Found> = hits
        .iter()
        .filter_map(|h| read_entry(h, np.duration_s))
        .collect();
    Ok(found.iter().find(|f| f.synced).or(found.first()).cloned())
}

/// The title without "- Remastered 2011", "(feat. ...)" and the like.
fn plain_title(title: &str) -> &str {
    let cut = [" - ", " (", " ["]
        .iter()
        .filter_map(|m| title.find(m))
        .filter(|&i| i > 0)
        .min();
    title[..cut.unwrap_or(title.len())].trim()
}

fn read_entry(v: &Value, duration_s: Option<f64>) -> Option<Found> {
    let same_cut = match (v["duration"].as_f64(), duration_s) {
        (Some(a), Some(b)) => (a - b).abs() <= SAME_CUT_S,
        _ => true,
    };
    if same_cut && let Some(lrc) = v["syncedLyrics"].as_str() {
        let lines = parse_lrc(lrc);
        if !lines.is_empty() {
            return Some(Found {
                lines,
                synced: true,
            });
        }
    }
    let plain = v["plainLyrics"].as_str().filter(|t| !t.trim().is_empty())?;
    Some(Found {
        lines: plain.lines().map(|l| (0.0, l.trim().into())).collect(),
        synced: false,
    })
}

/// `[mm:ss.xx] text`, with one or more stamps per line. Tags such as
/// `[ar:...]` are skipped.
fn parse_lrc(lrc: &str) -> Vec<(f64, String)> {
    let mut out = Vec::new();
    for line in lrc.lines() {
        let (mut rest, mut stamps) = (line.trim(), Vec::new());
        while let Some((tag, after)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            let Some(t) = tag.split_once(':').and_then(|(m, s)| {
                Some(m.parse::<u32>().ok()? as f64 * 60.0 + s.parse::<f64>().ok()?)
            }) else {
                break;
            };
            stamps.push(t);
            rest = after.trim_start();
        }
        out.extend(stamps.into_iter().map(|t| (t, rest.to_string())));
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song() -> NowPlaying {
        NowPlaying {
            title: "A Song - Remastered 2011".into(),
            artist: "Some & One".into(),
            album: "An Album".into(),
            duration_s: Some(200.4),
            ..Default::default()
        }
    }

    #[test]
    fn reads_timed_lines_in_order_and_skips_tags() {
        let got = parse_lrc("[ar:Someone]\n[00:10.50] two\n[00:01.00][01:02.25] one\n[00:12.00]\n");
        let want = [(1.0, "one"), (10.5, "two"), (12.0, ""), (62.25, "one")];
        assert_eq!(got, want.map(|(t, s)| (t, s.to_string())));
    }

    #[test]
    fn asks_for_the_exact_song_first_then_searches() {
        let asked = Mutex::new(Vec::new());
        let get = |url: &str| {
            asked.lock().unwrap().push(url.to_string());
            Ok(url.contains("/search").then(|| {
                r#"[{"duration":90,"syncedLyrics":"[00:01.00] other cut","plainLyrics":"other cut"},
                    {"duration":201,"syncedLyrics":"[00:01.00] right cut","plainLyrics":"x"}]"#
                    .to_string()
            }))
        };
        let found = look_up(&song(), &get).unwrap().unwrap();
        assert!(found.synced);
        assert_eq!(found.lines[0].1, "right cut");
        let asked = asked.lock().unwrap();
        assert!(
            asked[0].ends_with("artist_name=Some%20%26%20One&album_name=An%20Album&duration=200")
        );
        assert!(asked[1].contains("search?track_name=A%20Song&"));
    }

    #[test]
    fn a_different_cut_is_shown_without_timing() {
        let v = json!({ "duration": 90, "syncedLyrics": "[00:01.00] a", "plainLyrics": "a\nb" });
        let f = read_entry(&v, Some(200.0)).unwrap();
        assert!(!f.synced);
        assert_eq!(f.lines.len(), 2);
        assert_eq!(read_entry(&json!({ "instrumental": true }), None), None);
    }

    #[test]
    fn nothing_is_looked_up_while_switched_off() {
        let l = Lyrics::default();
        assert_eq!(l.track(&song(), false)["status"], "off");
        assert_eq!(l.inner.lock().unwrap().key, "");
    }

    #[test]
    fn a_corrected_length_starts_a_new_lookup() {
        let l = Lyrics::default();
        let stale = NowPlaying {
            duration_s: Some(90.0),
            ..song()
        };
        let before = l.track(&stale, true)["key"].clone();
        let after = l.track(&song(), true);
        assert_ne!(before, after["key"]);
        assert_eq!(after["status"], "loading");
        l.track(&song(), false);
    }

    #[test]
    fn a_title_from_a_browser_is_never_looked_up() {
        let l = Lyrics::default();
        let video = NowPlaying {
            from_browser: true,
            ..song()
        };
        assert_eq!(l.track(&video, true)["status"], "browser");
        assert_eq!(l.inner.lock().unwrap().key, "");
    }
}
