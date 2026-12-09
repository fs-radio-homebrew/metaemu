#!/bin/bash
# Native Linux release build of metaemu (core, cli, ui, skinmap, isutool).
# Usage: ./build_linux.sh [clean|release|debug]

set -e

PROJECT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
MODE="${1:-release}"

if [[ "$MODE" == "clean" ]]; then
    echo "Cleaning..."
    cargo clean
    exit 0
fi

BUILD_FLAG=""
if [[ "$MODE" == "release" ]]; then
    BUILD_FLAG="--release"
fi

echo "=== metaemu Linux build ($MODE) ==="
echo "Project: $PROJECT_DIR"
echo ""

# --- dependencies -----------------------------------------------------------
# metaemu-ui / metaemu-skinmap link SDL3 (and SDL3_image via the sdl3 "image"
# feature). Install on Debian/Ubuntu with:
#   sudo apt-get install build-essential pkg-config libsdl3-dev libsdl3-image-dev
missing=()
command -v pkg-config >/dev/null 2>&1 || missing+=("pkg-config")
pkg-config --exists sdl3 2>/dev/null || missing+=("libsdl3-dev")

if [[ ${#missing[@]} -gt 0 ]]; then
    echo "ERROR: missing dependencies: ${missing[*]}"
    echo "  Debian/Ubuntu: sudo apt-get install build-essential pkg-config libsdl3-dev"
    echo "  Fedora:        sudo dnf install gcc make pkgconf-pkg-config SDL3-devel"
    echo "  Arch:          sudo pacman -S base-devel pkgconf sdl3"
    exit 1
fi

# Optional: SDL3_image (only needed if the sdl3 "image" feature is actually
# linked; the current metaemu-ui builds without it). The pkg-config module is
# named "sdl3-image" on Debian/Ubuntu.
if ! pkg-config --exists sdl3-image 2>/dev/null; then
    echo "NOTE: SDL3_image not found (optional). Install libsdl3-image-dev if a link error occurs."
fi

# --- build ------------------------------------------------------------------
cd "$PROJECT_DIR"
for pkg in metaemu-core metaemu-cli metaemu-ui metaemu-skinmap metaemu-isutool; do
    echo ""
    echo "Building $pkg..."
    cargo build $BUILD_FLAG -p "$pkg" 2>&1 | tail -20
done

# --- package ----------------------------------------------------------------
if [[ "$MODE" == "release" ]]; then
    BUILD_DIR="$PROJECT_DIR/target/release"
else
    BUILD_DIR="$PROJECT_DIR/target/debug"
fi

DIST_DIR="$PROJECT_DIR/dist/linux-$MODE"
mkdir -p "$DIST_DIR"
for bin in metaemu-cli metaemu-ui metaemu-skinmap metaemu-isu-to-flash metaemu-isu-to-sap; do
    cp "$BUILD_DIR/$bin" "$DIST_DIR"/ 2>/dev/null || true
done

if [[ -d "$PROJECT_DIR/skin" ]]; then
    mkdir -p "$DIST_DIR/skin"
    cp -r "$PROJECT_DIR/skin/"* "$DIST_DIR/skin/" 2>/dev/null || true
fi

if [[ -d "$PROJECT_DIR/config" ]]; then
    mkdir -p "$DIST_DIR/config"
    cp -r "$PROJECT_DIR/config/"* "$DIST_DIR/config/" 2>/dev/null || true
fi

echo ""
echo "=== Build complete ==="
echo "Binaries:   $BUILD_DIR"
echo "Distribution: $DIST_DIR"
ls -la "$DIST_DIR"