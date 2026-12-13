#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
IMAGE_NAME="velocommand-builder:latest"
TARGET="${1:-aarch64-apple-darwin}"
BACKEND="${VELOCOMMAND_BUILD_BACKEND:-auto}"

case "$TARGET" in
    aarch64-apple-darwin|x86_64-apple-darwin) ;;
    *) echo "Unsupported macOS target: $TARGET" >&2; exit 2 ;;
esac

if [[ "$BACKEND" == auto ]]; then
    if command -v docker >/dev/null && docker info >/dev/null 2>&1; then
        BACKEND=docker
    elif [[ "$(uname -s)" == Darwin ]]; then
        BACKEND=native
    else
        BACKEND=docker
    fi
fi

cd "$ROOT_DIR"
VERSION="$(sed -n 's/^version = "\([^"]*\)"$/\1/p' Cargo.toml | head -n 1)"
if [[ ! "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "Expected a macOS bundle version in Cargo.toml (major.minor.patch)." >&2
    exit 2
fi
mkdir -p dist target
STAGING="$(mktemp -d "$ROOT_DIR/dist/.velocommand-build.XXXXXX")"
APP_DIR="$ROOT_DIR/dist/VeloCommand.app"
STAGED_APP="$STAGING/VeloCommand.app"
PREVIOUS_APP="$STAGING/previous.app"
cleanup() {
    if [[ -e "$PREVIOUS_APP" && ! -e "$APP_DIR" ]]; then
        mv "$PREVIOUS_APP" "$APP_DIR" || return
    fi
    rm -rf "$STAGING"
}
trap cleanup EXIT

echo "Building $TARGET with $BACKEND"
case "$BACKEND" in
    native)
        if [[ "$(uname -s)" != Darwin ]]; then
            echo "The native backend requires macOS." >&2
            exit 2
        fi
        # Replace host paths embedded in packaged binaries, including dependency panic locations.
        rust_path_config="$(python3 - "$ROOT_DIR" <<'PY'
import json
import os
from pathlib import Path
import sys

home = Path.home()
paths = [
    (home, "/build-home"),
    (Path(os.environ.get("CARGO_HOME") or home / ".cargo"), "/cargo"),
    (Path(sys.argv[1]), "/velocommand"),
]
flags = [f"--remap-path-prefix={path.resolve()}={replacement}" for path, replacement in paths]
print("build.rustflags=" + json.dumps(flags, ensure_ascii=False))
PY
)"
        MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-11.0}" \
            cargo --config "$rust_path_config" build --locked --release --target "$TARGET"
        python3 scripts/make_icon.py "$STAGING/AppIcon.icns" "$STAGING/icon_preview.png" "$STAGING/app_icon_128.png"
        ;;
    docker)
        if ! docker image inspect "$IMAGE_NAME" >/dev/null 2>&1; then
            if docker image inspect velopad-builder:latest >/dev/null 2>&1; then
                docker tag velopad-builder:latest "$IMAGE_NAME"
            else
                docker build -t "$IMAGE_NAME" -f docker/Dockerfile.macos .
            fi
        fi
        docker run --rm \
            -v "$ROOT_DIR:/workspace" \
            -v velocommand-cargo-cache:/usr/local/cargo/registry \
            -v velocommand-cargo-git:/usr/local/cargo/git \
            -w /workspace "$IMAGE_NAME" bash -ec '
                cargo build --locked --release --target "$1"
                python3 scripts/make_icon.py "$2/AppIcon.icns" "$2/icon_preview.png" "$2/app_icon_128.png"
            ' bash "$TARGET" "${STAGING#"$ROOT_DIR/"}"
        ;;
    *)
        echo "VELOCOMMAND_BUILD_BACKEND must be auto, docker, or native." >&2
        exit 2
        ;;
esac

echo "Assembling dist/VeloCommand.app"
mkdir -p "$STAGED_APP/Contents/MacOS" "$STAGED_APP/Contents/Resources"
cp "target/$TARGET/release/velocommand" "$STAGED_APP/Contents/MacOS/velocommand"
chmod +x "$STAGED_APP/Contents/MacOS/velocommand"
python3 - "$VERSION" "$STAGED_APP/Contents/Info.plist" <<'PY'
import plistlib
import sys

with open("macos/Info.plist", "rb") as source:
    info = plistlib.load(source)
info["CFBundleShortVersionString"] = sys.argv[1]
info["CFBundleVersion"] = sys.argv[1]
with open(sys.argv[2], "wb") as destination:
    plistlib.dump(info, destination)
PY
cp "$STAGING/AppIcon.icns" "$STAGED_APP/Contents/Resources/AppIcon.icns"
cp -R macos/Resources/. "$STAGED_APP/Contents/Resources/"
printf 'APPLVCMD' > "$STAGED_APP/Contents/PkgInfo"

if command -v codesign >/dev/null 2>&1; then
    codesign --force --sign - "$STAGED_APP"
    codesign --verify --strict "$STAGED_APP"
fi

if [[ -e "$APP_DIR" ]]; then
    mv "$APP_DIR" "$PREVIOUS_APP"
fi
mv "$STAGED_APP" "$APP_DIR"
echo "Build complete: $APP_DIR"
