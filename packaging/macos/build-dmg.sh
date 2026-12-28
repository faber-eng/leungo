#!/usr/bin/env bash
# Builds Leungo and packages it as a .dmg. Run on macOS.
# Usage: packaging/macos/build-dmg.sh [version] [output-dir]
# The version defaults to the one in Cargo.toml, the output directory to dist.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
VERSION="${1:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)}"
OUT="${2:-dist}"
TARGET="${CARGO_TARGET_DIR:-$ROOT/target}"
cargo build --release --locked --manifest-path "$ROOT/Cargo.toml" -p leungo-cli -p leungo-app

STAGE="$(mktemp -d)"
APP="$STAGE/Leungo.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" "$OUT"

# The app is the window and menu bar item; it starts the engine next to it.
# The engine cannot be called "leungo": that is the same file name as
# "Leungo" on a case-insensitive disk.
cp "$TARGET/release/leungo-app" "$APP/Contents/MacOS/Leungo"
cp "$TARGET/release/leungo" "$APP/Contents/MacOS/leungo-bin"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Leungo</string>
  <key>CFBundleDisplayName</key><string>Leungo</string>
  <key>CFBundleIdentifier</key><string>dev.leungo.app</string>
  <key>CFBundleExecutable</key><string>Leungo</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleIconFile</key><string>leungo</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSAudioCaptureUsageDescription</key>
  <string>Leungo analyses and equalises the sound your other apps play. It is processed on this Mac and never recorded or sent.</string>
  <key>NSMicrophoneUsageDescription</key>
  <string>On macOS before 14.2, Leungo listens to the BlackHole loopback device to analyse and equalise your music.</string>
  <key>NSAppleEventsUsageDescription</key>
  <string>Leungo asks Spotify and Music which track is playing so it can re-analyse on song changes.</string>
</dict>
</plist>
PLIST

cp "$ROOT/assets/brand/app/leungo.icns" "$APP/Contents/Resources/"

cmp -s "$APP/Contents/MacOS/Leungo" "$APP/Contents/MacOS/leungo-bin" &&
  { echo "the app and the engine are the same file" >&2; exit 1; }

# Ad-hoc signature (no Developer ID): Apple silicon refuses to run unsigned code.
codesign --force --deep --sign - "$APP"
codesign --verify --deep --strict "$APP"

cp "$ROOT/LICENSE" "$STAGE/LICENSE.txt"
cat > "$STAGE/READ ME FIRST.txt" <<'TXT'
Leungo is not signed with an Apple Developer ID, so macOS blocks the first launch.

1. Drag Leungo.app to Applications.
2. Open it. When macOS refuses, go to System Settings, Privacy & Security,
   scroll down and click Open Anyway. On macOS 14 or earlier, right-click
   Leungo.app and choose Open instead.
   (If it says the app is damaged, run in Terminal:
    xattr -dr com.apple.quarantine /Applications/Leungo.app )
3. Allow Leungo to record system audio, and Automation for track names,
   when macOS asks. Then play some music.
   (Before macOS 14.2, Leungo asks for the BlackHole audio driver instead:
    click Install BlackHole 2ch and allow the Microphone prompt.)

Closing the window leaves Leungo running in the menu bar. After Quit Leungo,
your apps play directly again.

Full guide: https://github.com/rizqyep/leungo#macos
TXT
ln -s /Applications "$STAGE/Applications"

DMG="$OUT/Leungo-${VERSION}-macos-arm64.dmg"
rm -f "$DMG"
hdiutil create -volname "Leungo" -srcfolder "$STAGE" -ov -format UDZO "$DMG"
# the bare file name, so the check works wherever the files are downloaded
(cd "$OUT" && shasum -a 256 "$(basename "$DMG")" | tee "$(basename "$DMG").sha256")
rm -rf "$STAGE"
