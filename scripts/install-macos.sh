#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
SRC_APP="$ROOT_DIR/dist/VeloCommand.app"
DEST_APP="/Applications/VeloCommand.app"

if [ ! -d "$SRC_APP" ]; then
    echo "Error: $SRC_APP not found. Run ./scripts/build-docker.sh first."
    exit 1
fi

echo "==> Installing VeloCommand.app to $DEST_APP..."
rm -rf "$DEST_APP"
cp -R "$SRC_APP" "$DEST_APP"

echo "==> Signing VeloCommand.app (ad-hoc)..."
codesign --force --deep --sign - "$DEST_APP"
xattr -dr com.apple.quarantine "$DEST_APP" 2>/dev/null || true
touch "$DEST_APP"

echo "==> Registering VeloCommand.app with macOS LaunchServices..."
LSREGISTER="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"
if [ -x "$LSREGISTER" ]; then
    "$LSREGISTER" -f "$DEST_APP"
fi

/System/Library/CoreServices/pbs -flush 2>/dev/null || true
/System/Library/CoreServices/pbs -update 2>/dev/null || true

echo "==> Installed successfully!"
echo "    - Finder: Right-click any folder -> Services -> 'Open in VeloCommand'"
echo "    - CLI: open -a VeloCommand [folder]"
