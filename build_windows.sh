#!/bin/bash
# Complete Windows cross-compilation with SDL3
# Usage: ./build_windows.sh [clean|release|debug]

set -e

PROJECT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TARGET="x86_64-pc-windows-gnu"
MODE="${1:-release}"

if [[ "$MODE" == "clean" ]]; then
    echo "Cleaning..."
    cargo clean --target "$TARGET"
    exit 0
fi

BUILD_FLAG=""
if [[ "$MODE" == "release" ]]; then
    BUILD_FLAG="--release"
fi

echo "=== metaemu Windows Cross-Compilation ($MODE) ==="
echo "Project: $PROJECT_DIR"
echo "Target:  $TARGET"
echo ""

# Install Rust target if needed
if ! rustup target list --installed | grep -q "$TARGET"; then
    echo "Installing Rust target $TARGET..."
    rustup target add "$TARGET"
fi

# Check for mingw-w64
if ! command -v x86_64-w64-mingw32-gcc &> /dev/null; then
    echo "ERROR: mingw-w64 not found."
    echo "  Ubuntu/Debian: sudo apt-get install mingw-w64"
    echo "  Fedora:        sudo dnf install mingw64-gcc"
    echo "  Arch:          sudo pacman -S mingw-w64-gcc"
    exit 1
fi

# Setup SDL3 for Windows cross-compilation
SDL3_DIR="$PROJECT_DIR/deps/sdl3-windows"
mkdir -p "$SDL3_DIR"

if [[ ! -f "$SDL3_DIR/lib/SDL3.dll" ]]; then
    echo "Downloading SDL3 for Windows..."
    SDL3_URL="https://github.com/libsdl-org/SDL/releases/download/release-3.2.4/SDL3-devel-3.2.4-mingw.zip"
    TMP_ZIP="/tmp/sdl3-mingw.zip"
    wget -q -O "$TMP_ZIP" "$SDL3_URL" || {
        echo "Failed to download SDL3. Trying alternative..."
        SDL3_URL="https://www.libsdl.org/release/SDL3-devel-3.2.4-mingw.zip"
        wget -q -O "$TMP_ZIP" "$SDL3_URL" || {
            echo "ERROR: Could not download SDL3. Please download manually from https://github.com/libsdl-org/SDL/releases"
            exit 1
        }
    }
    unzip -q -o "$TMP_ZIP" -d "$SDL3_DIR"
    # Find the extracted directory (could be SDL3-3.2.4 or SDL3-3.2.4-x86_64-w64-mingw32)
    EXTRACTED_DIR=$(find "$SDL3_DIR" -maxdepth 1 -type d -name "SDL3-*" | head -1)
    if [[ -n "$EXTRACTED_DIR" && "$EXTRACTED_DIR" != "$SDL3_DIR" ]]; then
        # Copy x86_64 contents up if they exist (cp -r handles existing dirs)
        if [[ -d "$EXTRACTED_DIR/x86_64-w64-mingw32" ]]; then
            cp -r "$EXTRACTED_DIR/x86_64-w64-mingw32"/* "$SDL3_DIR"/
        else
            cp -r "$EXTRACTED_DIR"/* "$SDL3_DIR"/
        fi
        rm -rf "$EXTRACTED_DIR"
    fi
    # Create import library symlink
    if [[ -f "$SDL3_DIR/lib/libSDL3.dll.a" && ! -e "$SDL3_DIR/lib/libSDL3.a" ]]; then
        ln -sf "libSDL3.dll.a" "$SDL3_DIR/lib/libSDL3.a"
    fi
    rm -f "$TMP_ZIP"
    echo "SDL3 downloaded to $SDL3_DIR"
fi

# --- SDL3_image (matching SDL3 3.2.4) ---
SDL3_IMAGE_DIR="$PROJECT_DIR/deps/sdl3-image-windows"
mkdir -p "$SDL3_IMAGE_DIR"

if [[ ! -f "$SDL3_IMAGE_DIR/lib/libSDL3_image.dll.a" ]]; then
    echo "Downloading SDL3_image for Windows..."
    SDL3_IMAGE_URL="https://github.com/libsdl-org/SDL_image/releases/download/release-3.2.4/SDL3_image-devel-3.2.4-mingw.zip"
    TMP_IMG_ZIP="/tmp/sdl3-image-mingw.zip"
    wget -q -O "$TMP_IMG_ZIP" "$SDL3_IMAGE_URL" || {
        echo "ERROR: Could not download SDL3_image"
        exit 1
    }
    unzip -q -o "$TMP_IMG_ZIP" -d "$SDL3_IMAGE_DIR"
    # Find the extracted directory (x86_64)
    EXTRACTED_IMG=$(find "$SDL3_IMAGE_DIR" -maxdepth 1 -type d -name "SDL3_image*" | head -1)
    if [[ -n "$EXTRACTED_IMG" && "$EXTRACTED_IMG" != "$SDL3_IMAGE_DIR" ]]; then
        # Copy x86_64 contents up (cp -r handles existing dirs)
        if [[ -d "$EXTRACTED_IMG/x86_64-w64-mingw32" ]]; then
            cp -r "$EXTRACTED_IMG/x86_64-w64-mingw32"/* "$SDL3_IMAGE_DIR"/
        fi
        rm -rf "$EXTRACTED_IMG"
    fi
    rm -f "$TMP_IMG_ZIP"
    echo "SDL3_image downloaded to $SDL3_IMAGE_DIR"
fi

# Create import library symlinks for both SDL3 and SDL3_image
for _lib in SDL3 SDL3_image; do
    _dir="$SDL3_DIR"
    [[ "$_lib" == "SDL3_image" ]] && _dir="$SDL3_IMAGE_DIR"
    if [[ -f "$_dir/lib/lib${_lib}.dll.a" && ! -e "$_dir/lib/lib${_lib}.a" ]]; then
        ln -sf "lib${_lib}.dll.a" "$_dir/lib/lib${_lib}.a"
    fi
done

# Set up environment for cross-compilation
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
export CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc
export CXX_x86_64_pc_windows_gnu=x86_64-w64-mingw32-g++
export AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar
export PKG_CONFIG_ALLOW_CROSS=1
export PKG_CONFIG_PATH="$SDL3_IMAGE_DIR/lib/pkgconfig:$SDL3_DIR/lib/pkgconfig:${PKG_CONFIG_PATH}"
export LIBRARY_PATH="$SDL3_IMAGE_DIR/lib:$SDL3_DIR/lib:${LIBRARY_PATH}"
export CPATH="$SDL3_IMAGE_DIR/include:$SDL3_DIR/include:${CPATH}"

# The bundled SDL3 import libraries are named libSDL3.dll.a / libSDL3_image.dll.a,
# but the linker looks for -lSDL3 / -lSDL3_image (libSDL3.a / libSDL3_image.a).
# Create the expected symlinks so crates that enable the sdl3 "image" feature
# (e.g. metaemu-skinmap) can link during cross-compilation.
for _lib in SDL3 SDL3_image; do
    if [[ -f "$SDL3_DIR/lib/lib${_lib}.dll.a" && ! -e "$SDL3_DIR/lib/lib${_lib}.a" ]]; then
        ln -sf "lib${_lib}.dll.a" "$SDL3_DIR/lib/lib${_lib}.a"
    fi
done
# Make the linker search the SDL3 lib dir explicitly (build scripts use pkg-config,
# which does not always propagate -L to the final link step). Use cargo config
# rustflags (space-safe) instead of RUSTFLAGS, which breaks on paths with spaces.

# Create .cargo/config.toml if not exists
CARGO_CONFIG="$PROJECT_DIR/.cargo/config.toml"
mkdir -p "$(dirname "$CARGO_CONFIG")"
cat > "$CARGO_CONFIG" << EOF
[target.x86_64-pc-windows-gnu]
linker = "x86_64-w64-mingw32-gcc"
ar = "x86_64-w64-mingw32-ar"
runner = "wine"
rustflags = ["-L", "$SDL3_IMAGE_DIR/lib", "-L", "$SDL3_DIR/lib"]

[env]
PKG_CONFIG_ALLOW_CROSS = "1"
PKG_CONFIG_PATH = "$SDL3_DIR/lib/pkgconfig"
CC_x86_64_pc_windows_gnu = "x86_64-w64-mingw32-gcc"
CXX_x86_64_pc_windows_gnu = "x86_64-w64-mingw32-g++"
AR_x86_64_pc_windows_gnu = "x86_64-w64-mingw32-ar"
CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = "x86_64-w64-mingw32-gcc"
EOF

echo "Building metaemu-core..."
cd "$PROJECT_DIR"
cargo build --target "$TARGET" $BUILD_FLAG -p metaemu-core 2>&1 | tail -30

echo ""
echo "Building metaemu-cli..."
cargo build --target "$TARGET" $BUILD_FLAG -p metaemu-cli 2>&1 | tail -30

echo ""
echo "Building metaemu-ui..."
cargo build --target "$TARGET" $BUILD_FLAG -p metaemu-ui 2>&1 | tail -30

echo ""
echo "Building metaemu-skinmap..."
cargo build --target "$TARGET" $BUILD_FLAG -p metaemu-skinmap 2>&1 | tail -30

echo ""
echo "Building metaemu-isutool (metaemu-isu-to-flash, metaemu-isu-to-sap,)..."
cargo build --target "$TARGET" $BUILD_FLAG -p metaemu-isutool 2>&1 | tail -30

BUILD_DIR="$PROJECT_DIR/target/$TARGET"
if [[ "$MODE" == "release" ]]; then
    BUILD_DIR="$BUILD_DIR/release"
else
    BUILD_DIR="$BUILD_DIR/debug"
fi

echo ""
echo "=== Build Complete ==="
echo "Binaries in: $BUILD_DIR"
ls -la "$BUILD_DIR"/*.exe 2>/dev/null || echo "No .exe files found"

# Copy SDL3.dll next to executables for easy distribution
if [[ -f "$SDL3_DIR/lib/SDL3.dll" ]]; then
    cp "$SDL3_DIR/lib/SDL3.dll" "$BUILD_DIR"/
    echo "Copied SDL3.dll to $BUILD_DIR/"
fi

# Create distribution package
DIST_DIR="$PROJECT_DIR/dist/windows-$MODE"
mkdir -p "$DIST_DIR"
cp "$BUILD_DIR"/metaemu-cli.exe "$DIST_DIR"/ 2>/dev/null || true
cp "$BUILD_DIR"/metaemu-ui.exe "$DIST_DIR"/ 2>/dev/null || true
cp "$BUILD_DIR"/metaemu-skinmap.exe "$DIST_DIR"/ 2>/dev/null || true
for _t in metaemu-isu-to-flash metaemu-isu-to-sap; do
    cp "$BUILD_DIR/$_t.exe" "$DIST_DIR"/ 2>/dev/null || true
done
cp "$SDL3_DIR/lib/SDL3.dll" "$DIST_DIR"/ 2>/dev/null || true
# Copy SDL3_image.dll if exists
cp "$SDL3_IMAGE_DIR/bin/SDL3_image.dll" "$DIST_DIR"/ 2>/dev/null || true

# Copy normalized skins into $DIST_DIR/skin
if [[ -d "$PROJECT_DIR/skin" ]]; then
    mkdir -p "$DIST_DIR/skin"
    cp -r "$PROJECT_DIR/skin/"* "$DIST_DIR/skin/" 2>/dev/null || true
fi

# Copy config files
if [[ -d "$PROJECT_DIR/config" ]]; then
    mkdir -p "$DIST_DIR/config"
    cp -r "$PROJECT_DIR/config/"* "$DIST_DIR/config/" 2>/dev/null || true
fi


echo ""
echo "Distribution package: $DIST_DIR"
ls -la "$DIST_DIR"

echo ""
echo "=== Testing with Wine (if available) ==="
if command -v wine &> /dev/null; then
    echo "Testing metaemu-cli.exe with Wine..."
    cd "$BUILD_DIR"
    wine metaemu-cli.exe --help 2>&1 | head -20
else
    echo "Wine not installed. Install with: sudo apt-get install wine64"
    echo "To test on Linux: wine $BUILD_DIR/metaemu-cli.exe run0037 --map ..\\..\\unpack\\ram_0037\\map.json --max-instr 100"
fi