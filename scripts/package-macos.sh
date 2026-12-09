#!/usr/bin/env bash
# Package a debug macOS build as a local .app. Not a release artifact.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BUNDLE="$ROOT/dist/Autumn.app"
ARCHIVE="$ROOT/dist/Autumn-dev-macos-arm64.zip"

cd "$ROOT"
# GPUI's debug-only accessibility assertion panics on duplicate node ids that
# a release build would silently discard. A local test build disables debug
# assertions so a duplicate a11y node cannot close the app, while the
# dev-diagnostics feature keeps crash reports and the error log available.
RUSTFLAGS="${RUSTFLAGS:-} -C debug-assertions=off" \
  direnv exec . cargo build -p autumn --features dev-diagnostics

rm -rf "$BUNDLE"
mkdir -p "$BUNDLE/Contents/MacOS" "$BUNDLE/Contents/Resources"
cp "$ROOT/target/debug/autumn" "$BUNDLE/Contents/MacOS/autumn"
cat > "$BUNDLE/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleDisplayName</key><string>Autumn</string>
  <key>CFBundleExecutable</key><string>autumn</string>
  <key>CFBundleIdentifier</key><string>dev.buildxlabs.autumn</string>
  <key>CFBundleName</key><string>Autumn</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0.1.0</string>
  <key>CFBundleVersion</key><string>0.1.0</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

# Apple silicon needs a signature, even an ad-hoc one, before Launch Services
# will open the app. The binary is already linker-signed; this signs the bundle.
codesign --force --sign - --identifier dev.buildxlabs.autumn "$BUNDLE"
ditto -c -k --sequesterRsrc --keepParent "$BUNDLE" "$ARCHIVE"

echo "Bundle:  $BUNDLE"
echo "Archive: $ARCHIVE"
