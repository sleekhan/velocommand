#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
APP_SRC="$ROOT_DIR/dist/VeloCommand.app"
ARCH="${1:-arm64}"
VOL_NAME="VeloCommand Installer"

case "$ARCH" in
    arm64) target=aarch64-apple-darwin ;;
    x86_64) target=x86_64-apple-darwin ;;
    *) echo "Unsupported DMG architecture: $ARCH" >&2; exit 2 ;;
esac
if [[ ! -d "$APP_SRC" ]]; then
    echo "==> Building $APP_SRC"
    "$ROOT_DIR/scripts/build-docker.sh" "$target"
fi
lipo "$APP_SRC/Contents/MacOS/velocommand" -verify_arch "$ARCH"
VERSION="${VERSION:-$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$APP_SRC/Contents/Info.plist")}"
DMG_NAME="VeloCommand-${VERSION}-${ARCH}.dmg"
DMG_OUT="$ROOT_DIR/dist/$DMG_NAME"

mkdir -p "$ROOT_DIR/dist"
WORK_DIR="$(mktemp -d "$ROOT_DIR/dist/.dmg-build.XXXXXX")"
trap 'rm -rf "$WORK_DIR"' EXIT
STAGE_DIR="$WORK_DIR/volume"
TMP_DMG="$WORK_DIR/staged.dmg"
FINAL_DMG="$WORK_DIR/$DMG_NAME"

echo "==> Preparing app bundle and Finder layout"
mkdir -p "$STAGE_DIR"
ditto "$APP_SRC" "$STAGE_DIR/VeloCommand.app"
ln -s /Applications "$STAGE_DIR/Applications"
cp "$APP_SRC/Contents/Resources/AppIcon.icns" "$STAGE_DIR/.VolumeIcon.icns"
python3 "$ROOT_DIR/scripts/make_dmg_bg.py" "$STAGE_DIR/.background/bg.png"
python3 "$ROOT_DIR/scripts/make_dmg_layout.py" "$STAGE_DIR/.DS_Store"
if command -v SetFile >/dev/null 2>&1; then
    SetFile -a C "$STAGE_DIR" 2>/dev/null || true
fi
xattr -dr com.apple.quarantine "$STAGE_DIR/VeloCommand.app" 2>/dev/null || true
codesign --verify --strict "$STAGE_DIR/VeloCommand.app"

echo "==> Creating HFS+ image and marking its root as the Finder opening folder"
hdiutil makehybrid -hfs -hfs-volume-name "$VOL_NAME" -hfs-openfolder "$STAGE_DIR" \
    -o "$TMP_DMG" "$STAGE_DIR" >/dev/null
python3 "$ROOT_DIR/scripts/make_dmg_layout.py" "$TMP_DMG" "$VOL_NAME"

echo "==> Compressing and verifying DMG"
hdiutil convert "$TMP_DMG" -format UDZO -imagekey zlib-level=9 -o "$FINAL_DMG" >/dev/null
hdiutil verify "$FINAL_DMG" >/dev/null
mv -f "$FINAL_DMG" "$DMG_OUT"
(cd "$ROOT_DIR/dist" && shasum -a 256 "$DMG_NAME" > "$DMG_NAME.sha256")

echo "==> DMG ready: $DMG_OUT"
ls -lh "$DMG_OUT" "$DMG_OUT.sha256"
