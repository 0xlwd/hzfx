#!/bin/sh
# Builds "HzFX.app" from the release binary, then the zip for the release.
set -eu
APP="target/HzFX.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/hzfx "$APP/Contents/MacOS/hzfx"
cp packaging/macos/Info.plist "$APP/Contents/Info.plist"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
plutil -replace CFBundleShortVersionString -string "$VERSION" "$APP/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$VERSION" "$APP/Contents/Info.plist"

# Icon: every size macOS expects, made from the 1024 px version.
ICONSET=target/AppIcon.iconset
rm -rf "$ICONSET" && mkdir -p "$ICONSET"
for s in 16 32 128 256 512; do
  sips -z $s $s assets/icon-1024.png --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
  d=$((s * 2))
  sips -z $d $d assets/icon-1024.png --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/AppIcon.icns"

# Ad hoc signature: required on Apple Silicon Macs, no developer account needed.
codesign --force --deep --sign - "$APP"
ditto -c -k --keepParent "$APP" target/HzFX-macos.zip
