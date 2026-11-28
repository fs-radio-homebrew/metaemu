#!/bin/bash
# Cross-compile metaemu for Windows (x86_64-pc-windows-gnu)
# Requires: mingw-w64, rustup target add x86_64-pc-windows-gnu

set -e

PROJECT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TARGET="x86_64-pc-windows-gnu"
BUILD_DIR="$PROJECT_DIR/target/$TARGET/release"

echo "=== metaemu Windows Cross-Compilation ==="
echo "Project: $PROJECT_DIR"
echo "Target:  $TARGET"
echo ""

# Check if target is installed
if ! rustup target list --installed | grep -q "$TARGET"; then
    echo "Installing Rust target $TARGET..."
    rustup target add "$TARGET"
fi

# Check for mingw-w64
if ! command -v x86_64-w64-mingw32-gcc &> /dev/null; then
    echo "ERROR: mingw-w64 not found. Install it:"
    echo "  Ubuntu/Debian: sudo apt-get install mingw-w64"
    echo "  Fedora:        sudo dnf install mingw64-gcc"
    echo "  Arch:          sudo pacman -S mingw-w64-gcc"
    exit 1
fi

# Set linker for cross-compilation
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
export CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc
export CXX_x86_64_pc_windows_gnu=x86_64-w64-mingw32-g++
export AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar

# SDL3 for Windows - need to cross-compile or use prebuilt
# For now, we'll use the system SDL3 if available via pkg-config
export PKG_CONFIG_ALLOW_CROSS=1
export PKG_CONFIG_PATH="/usr/x86_64-w64-mingw32/lib/pkgconfig:${PKG_CONFIG_PATH}"

echo "Building metaemu-core..."
cd "$PROJECT_DIR"
cargo build --target "$TARGET" --release -p metaemu-core 2>&1 | tail -20

echo ""
echo "Building metaemu-cli..."
cargo build --target "$TARGET" --release -p metaemu-cli 2>&1 | tail -20

echo ""
echo "Building metaemu-ui..."
cargo build --target "$TARGET" --release -p metaemu-ui 2>&1 | tail -20

echo ""
echo "=== Build Complete ==="
echo "Binaries in: $BUILD_DIR"
ls -la "$BUILD_DIR"/*.exe 2>/dev/null || echo "No .exe files found (check for errors above)"

echo ""
echo "To test on Windows:"
echo "  1. Copy $BUILD_DIR/metaemu-cli.exe to Windows"
echo "  2. Copy SDL3.dll (from mingw-w64 or SDL3 release) next to exe"
echo "  3. Run: metaemu-cli.exe run0037 --map ..\\unpack\\ram_0037\\map.json --max-instr 1000"