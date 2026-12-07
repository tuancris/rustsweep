#!/usr/bin/env bash
# Builds dist/rustsweep-macos-universal.dmg: a Universal (arm64 + x86_64)
# RustSweep.app, ad-hoc signed, in a drag-to-Applications disk image.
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
app="$stage/RustSweep.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" dist
lipo -create target/{aarch64,x86_64}-apple-darwin/release/rustsweep \
  -output "$app/Contents/MacOS/rustsweep"
lipo "$app/Contents/MacOS/rustsweep" -verify_arch arm64 x86_64
chmod +x "$app/Contents/MacOS/rustsweep"
cp packaging/icons/rustsweep.icns "$app/Contents/Resources/"
cp packaging/macos/Info.plist "$app/Contents/Info.plist"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $version" \
  -c "Set :CFBundleVersion $version" "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
# No Apple Developer ID: ad-hoc signature only (required to run on Apple silicon).
codesign --force --sign - "$app"
codesign --verify --strict "$app"
# Smoke test: the Universal binary runs on this runner.
"$app/Contents/MacOS/rustsweep" version

swift packaging/macos/dmg-background.swift "$stage/background.png"
dmg="$stage/rustsweep-macos-universal.dmg"
"${DMGBUILD_BIN:-dmgbuild}" -s packaging/macos/dmg-layout.py \
  -D "app=$app" -D "background=$stage/background.png" \
  -D "icon=$app/Contents/Resources/rustsweep.icns" 'RustSweep' "$dmg"
hdiutil verify -quiet "$dmg"
mv -f "$dmg" dist/rustsweep-macos-universal.dmg
echo "dist/rustsweep-macos-universal.dmg"
