#!/usr/bin/env bash
# Build the single-file macOS app bundle and ship it as a DMG:
#   dist/Cascade.app  +  dist/Cascade-<version>-macos-arm64.dmg
#
#   scripts/build_macos.sh
#
# Requires macOS on Apple silicon (the spec targets arm64) and uv.
set -euo pipefail

cd "$(dirname "$0")/.."

VERSION=$(uv run --frozen python -c \
  "import pathlib, tomllib; print(tomllib.loads(pathlib.Path('pyproject.toml').read_text())['project']['version'])")

echo "==> Cascade ${VERSION} · $(uname -m)"
rm -rf build dist

echo "==> Installing build dependencies"
uv sync --frozen --group build

echo "==> Regenerating the icon (assets/Cascade.icns)"
uv run --frozen python scripts/make_icon.py

echo "==> Running PyInstaller (onefile)"
uv run --frozen pyinstaller --noconfirm --clean --log-level WARN Cascade.spec

[ -x dist/Cascade ] || { echo "build failed: dist/Cascade missing" >&2; exit 1; }

# PyInstaller's BUNDLE target is deprecated for onefile builds, so the bundle is
# assembled here around the single binary.
echo "==> Assembling Cascade.app"
APP="dist/Cascade.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp dist/Cascade "$APP/Contents/MacOS/Cascade"
cp assets/Cascade.icns "$APP/Contents/Resources/Cascade.icns"
sed "s/__VERSION__/${VERSION}/g" packaging/Info.plist > "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"
plutil -lint "$APP/Contents/Info.plist" > /dev/null

# Ad-hoc signature: an unsigned bundle is refused on Apple silicon, an ad-hoc
# one at least runs once Gatekeeper's quarantine flag is cleared.
echo "==> Ad-hoc signing"
codesign --force --deep --sign - "$APP"
codesign --verify --deep --strict "$APP"

# DMG: the app plus the usual drag-to-Applications shortcut.
echo "==> Building the DMG"
STAGE="build/dmg"
DMG="dist/Cascade-${VERSION}-macos-arm64.dmg"
mkdir -p "$STAGE"
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
hdiutil create \
  -volname "Cascade" \
  -srcfolder "$STAGE" \
  -fs HFS+ \
  -format UDZO \
  -ov -quiet \
  "$DMG"
hdiutil verify -quiet "$DMG"

echo
echo "bundle : $(pwd)/$APP"
echo "binary : $(pwd)/$APP/Contents/MacOS/Cascade  ($(du -h "$APP/Contents/MacOS/Cascade" | cut -f1), single file)"
echo "dmg    : $(pwd)/$DMG  ($(du -h "$DMG" | cut -f1))"
