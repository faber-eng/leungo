# Changelog

Each release lists what got better. Builds are unsigned (macOS, Windows) and audio
has not been verified on all hardware; please report problems.

## Unreleased

- On macOS 14.2 and later, Leungo no longer needs the BlackHole driver or
  changes your Mac's sound output. It asks to record system audio instead,
  and if it ever crashes, your apps simply play directly again. Older macOS
  versions keep using BlackHole.
- On macOS, Leungo asks to be moved to Applications when opened from its disk
  image. Ejecting the image used to leave a stuck engine behind, and the next
  start failed with "Address already in use". A stuck engine is now cleared.
- On macOS, the sound no longer runs late for minutes after a short stall.
- The `.sha256` file of the Mac download can be checked with `shasum -c`.

## v0.4.2

- Lyrics follow the song on Windows too, for players that tell Windows how far
  into the song they are, such as Spotify.

## v0.4.1

- Album covers show on Windows too, in the middle of the sphere and behind the
  page. They come from the Windows media controls, so nothing is downloaded.

## v0.4.0

- A redesigned dashboard that fits one screen: a large now-playing title, a
  sphere showing the live spectrum and what each EQ band is doing, and the
  settings in Sound, Headphones and Output tabs.
- Lyrics in the dashboard, following the song on macOS, with the chart one click
  away. They come from LRCLIB, which is sent each song's title, artist, album
  and length; titles from web browsers are not sent. Spotify album covers show
  in the middle of the sphere and faded behind the whole page. Both can be
  switched off in the Output tab.
- The accent color is now the saffron of the logo. The theme button at the top
  right offers four others: violet, sky, mint and rose. The glass follows it.

## v0.3.0

- Leungo is a real Mac app. It has its own window, so Chrome or a browser tab
  is no longer needed, plus a menu bar item to reopen it, switch Better sound
  and quit. Closing the window now keeps your music processed; Quit Leungo
  puts the sound output back.

## v0.2.4

- Bluetooth headphones start reliably. A Bluetooth headset shows up as both a
  microphone and an output, and the output only reports its audio once it is
  the system default. Leungo now picks the output side by name and makes your
  chosen device the default before it starts, so it no longer opens the
  wrong one or one that has not woken up.

## v0.2.3

- A Linux AppImage. `Leungo-<version>-x86_64.AppImage` runs on any x86_64
  distribution without a package manager, including Arch and its relatives.
  It opens the dashboard when started, takes the same CLI commands as the
  package build, and ships with a `.sha256` like the other downloads.

## v0.2.2

- A Windows installer. `Leungo-<version>-windows-x64-setup.exe` installs
  Leungo for your user with a Start menu shortcut, and if Equalizer APO is
  missing it downloads it, checks it and opens its installer, then restarts
  into Leungo.
- On Windows, Leungo opens without a console window, and closing its window
  quits it. Quitting switches its equalizer off instead of leaving the last
  curve applied, and uninstalling puts Equalizer APO back the way it was.

## v0.2.1

- No more crackling and short pauses on macOS. Opened from Finder, Leungo
  ran at the lowest background priority, so its audio arrived late and
  broke up. The app now runs its audio engine at normal priority.
- No burst of distortion when Leungo starts at a low volume on macOS.
  The volume makeup now waits for the quieter audio to arrive before
  boosting it, and a soft limiter keeps every sample below full scale.
- Smoother EQ fades on macOS. Each step of a fade now glides into the
  next instead of jumping in a few milliseconds and holding, so a new
  curve sweeps in continuously.
- The macOS app has its icon.

## v0.2.0

- Windows support. Leungo listens to every app except itself and applies
  its EQ through Equalizer APO. If Equalizer APO is missing, the dashboard
  downloads the official installer, checks it against a pinned checksum and
  opens it, with a link to get it by hand; if it isn't on for the current
  output, the dashboard opens its Device Selector. Track names come from the
  Windows media controls.

## v0.1.11

- Opening Leungo while it's already running now brings up its window.
  Before, the second launch quit silently, so the app seemed not to open.
- Much lower CPU use on Linux. The fade from v0.1.10 reloaded the
  EasyEffects preset five times a second, which cost up to about a quarter
  of a CPU core with Bold tuning. It now steps twice a second and skips
  steps too small to hear.

## v0.1.10

- Smooth transitions. A new song's curve, and every adjustment within a
  song, now fades in over about 3 seconds instead of switching at once.
  Sound slider moves glide in under a second.
- The dashboard shows the fade: the EQ curve moves along with the sound, a
  dashed line marks where it's heading, and the status reads "Adjusting…"
  until it gets there.

## v0.1.9

- Richer, clearer sound out of the box. Headphone corrections now aim at
  Harman in-ear 2019 plus 4 dB of deep bass below about 120 Hz: sub-bass
  and kick keep their body, the 100-400 Hz range where bass turns boomy or
  cloudy gets cleaned up, and treble peaks are smoothed.
- Device correction now defaults to 100%. The new target is meant to be
  used in full, so nothing needs adjusting.
- A headphone you already picked is refit automatically from its saved
  measurements the next time Leungo starts, and its correction is set to
  100% once.
- More accurate fits: the fitter no longer gives up when one filter doesn't
  help, it moves on to the next problem spot.

## v0.1.8

- New "Your headphones" card in the dashboard: search for your earphones,
  click one, and Leungo downloads its lab measurements (AutoEq on GitHub),
  works out the correction and applies it right away. No files or terminal
  needed. Earphones you've used before are listed for one-click switching,
  and "Turn off" goes back to no correction.
- In-ear measurements are corrected toward the Harman in-ear 2019 target.
  Models that only have crinacle's EQ files use AutoEq's own target.
- A headphone picked in the dashboard takes priority over one set with
  `leungo device`.

## v0.1.7

- Drum attack is now on by default and has a clearer description in the
  dashboard: it keeps the hit of kicks and snares while boomy bass lines
  and muddy low mids still get cleaned up. Turn it off for the plain
  correction.
- If your `config.toml` already says `per_band_punch = false` (for example
  after running `leungo device`), it stays off. Switch it on once in the
  dashboard's Sound card.

## v0.1.6

### Song analysis

- The 31.5, 40 and 80 Hz bands are now measured on their own. Before,
  they were skipped, so kick and bass around 80 Hz were only guessed from
  the neighbouring bands, and bass corrections really started at 50 Hz.

### Drum attack (test)

- New switch in the dashboard's Sound card. It keeps kick and snare hits
  from being trimmed while boomy bass lines and low mids still are, so
  you get the attack without a cloudy low end.
- It only acts on clear drum hits in the kick (40-125 Hz) and click/snare
  (2-5 kHz) ranges; 150-500 Hz is never spared.
- Flips live on the current song, so you can compare. Off by default.

## v0.1.5

### Headphone correction

- `leungo device` now takes AutoEq measurement CSVs (`frequency,raw`) and
  fits a correction toward Harman IE 2019 (or any target via `--target`).
  Several measurements of the same model are combined by median, and the
  correction backs off where they disagree.
- The headphone correction runs as its own stage with free frequency, Q and
  shelf filters instead of being squeezed into the 8 song bands. On a KZ EDX
  Pro: 0.36 dB rms error vs 1.12 dB before.
- Treble correction fades out from 8 to 12 kHz (fit and insertion depth
  matter more there than the measurement), boosts are capped at +6 dB and
  narrow dips are never filled.
- A preamp keeps the combined curve from ever going above 0 dB.
- Old ParametricEQ profiles still work.

### Song analysis

- Bass is measured on a separate fine-resolution path (2.9 Hz instead of
  23 Hz bins), so 63, 80 and 100 Hz no longer blur together.
- Fixed two measurement errors: band edges caused fake bumps of up to
  1.4 dB around 300-600 Hz, and the low bass bands read about 1.4 dB low.
  Pink noise now reads flat within 0.25 dB from 31.5 Hz to 16 kHz.
- Bass corrections now reach down to 40 Hz (was 50 Hz).
- Lossy streams: the codec's cutoff is detected and treble corrections stop
  below it.
- New, off by default: `eq.per_band_punch = true` judges drums per band, so
  a kick's punch is kept while a boomy bass line is still trimmed.

### Other

- `leungo analyze` is about 40x faster on long files.
- The track log records each track's band shape when it ends, for upcoming
  per-library tuning. It stays on your machine.
