#!/usr/bin/env bash
# Build Cascade.app (macOS, Apple silicon) and a DMG installer.
#
#   ./scripts/bundle_macos.sh
#
# Outputs:
#   dist/Cascade.app                     self-contained application bundle
#   dist/Cascade-<version>-macos-arm64.dmg
#   dist/SHA256SUMS.txt
#
# The bundle is ad-hoc signed, not notarized: on another Mac, right-click →
# Open the first time (or `xattr -dr com.apple.quarantine Cascade.app`).
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
PROFILE=release
BIN=target/$PROFILE/cascade
APP=dist/Cascade.app
DMG=dist/Cascade-${VERSION}-macos-arm64.dmg

if [[ "$(uname -m)" != "arm64" ]]; then
  echo "warning: building on $(uname -m); the release DMG targets arm64" >&2
fi

echo "==> cargo build --profile $PROFILE"
cargo build --profile "$PROFILE" -p cascade-app

echo "==> assembling $APP"
rm -rf "$APP" dist/dmg
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/Cascade"
cp assets/Cascade.icns "$APP/Contents/Resources/Cascade.icns"
sed "s/__VERSION__/${VERSION}/g" packaging/Info.plist > "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"

echo "==> ad-hoc signing"
codesign --force --deep --sign - "$APP" >/dev/null
codesign --verify --deep --strict "$APP"
echo "    signed: $(codesign -dv "$APP" 2>&1 | sed -n 's/^Authority=//p' | head -1 || echo ad-hoc)"

echo "==> packaging $DMG"
mkdir -p dist/dmg
cp -R "$APP" dist/dmg/
ln -s /Applications dist/dmg/Applications
hdiutil create -volname "Cascade" -srcfolder dist/dmg -ov -format UDZO "$DMG" >/dev/null
rm -rf dist/dmg

( cd dist && shasum -a 256 "$(basename "$DMG")" > SHA256SUMS.txt )

echo
echo "done:"
echo "  $APP"
echo "  $DMG"
echo "  dist/SHA256SUMS.txt"
