#!/bin/bash
# Quick test script to verify Windows cross-compilation setup

set -e

echo "=== Windows Cross-Compilation Setup Test ==="
echo ""

# Check Rust
echo "1. Checking Rust installation..."
rustc --version
cargo --version
echo ""

# Check target
echo "2. Checking Windows target..."
if rustup target list --installed | grep -q "x86_64-pc-windows-gnu"; then
    echo "   ✓ x86_64-pc-windows-gnu installed"
else
    echo "   ✗ x86_64-pc-windows-gnu NOT installed"
    echo "   Run: rustup target add x86_64-pc-windows-gnu"
    exit 1
fi
echo ""

# Check mingw-w64
echo "3. Checking mingw-w64..."
if command -v x86_64-w64-mingw32-gcc &> /dev/null; then
    echo "   ✓ x86_64-w64-mingw32-gcc found"
    x86_64-w64-mingw32-gcc --version | head -1
else
    echo "   ✗ mingw-w64 NOT found"
    echo "   Install: sudo apt-get install mingw-w64"
    exit 1
fi
echo ""

# Check SDL3
echo "4. Checking SDL3 for Windows..."
SDL3_DIR="deps/sdl3-windows"
if [[ -f "$SDL3_DIR/lib/SDL3.dll" ]]; then
    echo "   ✓ SDL3.dll found at $SDL3_DIR/lib/SDL3.dll"
else
    echo "   ⚠ SDL3.dll not found at $SDL3_DIR/lib/SDL3.dll"
    echo "   Run ./build_windows_full.sh to download automatically"
fi
echo ""

# Test compile a simple program
echo "5. Testing cross-compilation with a simple program..."
cat > /tmp/test_cross.c << 'EOF'
#include <stdio.h>
#include <SDL3/SDL.h>

int main() {
    if (SDL_Init(SDL_INIT_VIDEO) != 0) {
        printf("SDL_Init failed: %s\n", SDL_GetError());
        return 1;
    }
    printf("SDL3 initialized successfully!\n")
    printf("SDL version: %d.%d.%d\n",
           SDL_VERSIONNUM_MAJOR(SDL_GetVersion()),
           SDL_VERSIONNUM_MINOR(SDL_GetVersion()),
           SDL_VERSIONNUM_MICRO(SDL_GetVersion()));
    SDL_Quit();
    return 0;
}
EOF

if [[ -f "deps/sdl3-windows/lib/SDL3.dll" ]]; then
    x86_64-w64-mingw32-gcc -Ideps/sdl3-windows/include -Ldeps/sdl3-windows/lib \
        /tmp/test_cross.c -o /tmp/test_cross.exe -lSDL3 2>&1 && {
        echo "   ✓ Cross-compilation with SDL3 works!"
        if command -v wine &> /dev/null; then
            echo "   Testing with Wine..."
            wine /tmp/test_cross.exe 2>&1 | head -5
        fi
    } || {
        echo "   ✗ Cross-compilation failed"
        exit 1
    }
else
    echo "   ⚠ Skipping compile test (SDL3 not downloaded)"
fi
echo ""

# Test Rust cross-compilation
echo "6. Testing Rust cross-compilation (metaemu-core)..."
cargo build --target x86_64-pc-windows-gnu -p metaemu-core 2>&1 | tail -10
if [[ -f "target/x86_64-pc-windows-gnu/debug/libmetaemu_core.rlib" ]]; then
    echo "   ✓ metaemu-core cross-compiled successfully!"
else
    echo "   ✗ metaemu-core cross-compilation failed"
    exit 1
fi
echo ""

echo "=== All Checks Passed ==="
echo ""
echo "Ready to build full project with:"
echo "  ./build_windows_full.sh release"
echo ""
echo "Or use GitHub Actions for automated builds."
