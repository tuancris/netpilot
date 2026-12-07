#!/usr/bin/env bash
# Builds dist/netpilot-macos-universal.dmg: a Universal (arm64 + x86_64)
# NetPilot.app, ad-hoc signed, in a drag-to-Applications disk image.
# Requires macOS with Xcode command line tools and dmgbuild
# (pip install dmgbuild, or set DMGBUILD_BIN).
set -euo pipefail
cd "$(dirname "$0")/../.."
export MACOSX_DEPLOYMENT_TARGET=11.0
rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo build --release --locked --target aarch64-apple-darwin
cargo build --release --locked --target x86_64-apple-darwin

stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
app="$stage/NetPilot.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" dist
lipo -create target/{aarch64,x86_64}-apple-darwin/release/netpilot \
  -output "$app/Contents/MacOS/netpilot"
lipo "$app/Contents/MacOS/netpilot" -verify_arch arm64 x86_64
chmod +x "$app/Contents/MacOS/netpilot"
cp packaging/icons/netpilot.icns "$app/Contents/Resources/"
cp packaging/macos/Info.plist "$app/Contents/Info.plist"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $version" \
  -c "Set :CFBundleVersion $version" "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
# No Apple Developer ID: ad-hoc signature only (required to run on Apple silicon).
codesign --force --sign - "$app"
codesign --verify --strict "$app"
# Verify that the linked Universal binary runs on this runner.
"$app/Contents/MacOS/netpilot" version

swift packaging/macos/dmg-background.swift "$stage/background.png"
dmg="$stage/netpilot-macos-universal.dmg"
"${DMGBUILD_BIN:-dmgbuild}" -s packaging/macos/dmg-layout.py \
  -D "app=$app" -D "background=$stage/background.png" \
  -D "icon=$app/Contents/Resources/netpilot.icns" 'NetPilot' "$dmg"
hdiutil verify -quiet "$dmg"
mv -f "$dmg" dist/netpilot-macos-universal.dmg
echo "dist/netpilot-macos-universal.dmg"
