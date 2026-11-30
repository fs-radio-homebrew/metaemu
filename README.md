# MetaEmulator — META CPU Emulator for Frontier Silicon FS2026

Cross-platform emulator for the **Imagination META** (metag) CPU, targeting **Frontier Silicon FS2026-0500** (Chorus 3 / Venice 6.5).

All Markdown documentation and source-code comments in this repository must be written in English.

## Features

- **META CPU**: META threads with an experimental interrupt/TBX model; D0/D1/A0/A1 registers
- **Memory**: virtual RAM and MMIO; unmodelled accesses are logged and stored separately
- **Experimental boot**: executes the 0037 core from an AT45DB dump; stage-3 loading is implemented in Rust (HLE), not yet as emulated META bootloader code
- **SDL3 GUI**: 128x64 OLED, simulated input, debug overlay (registers, disassembly, memory, peripherals)
- **Skin map editor** (`metaemu-skinmap`): draw display/button surfaces on a product photo and save `<nnnn>.json`
- **Headless CLI**: automated tests, single-step, breakpoints, register dumps
- **Cross-platform**: Linux and Windows (x86_64-pc-windows-gnu)

## Build

### Linux
```bash
cd metaemu
cargo build --release -p metaemu-cli
cargo build --release -p metaemu-ui
cargo build --release -p metaemu-skinmap
```

### Windows (cross-compile)
```bash
cd metaemu
./build_windows_full.sh release
# Output: dist/windows-release/
```

## Usage

### CLI
```bash
# Flash boot mode (raw AT45DB dump)
cargo run --release --bin metaemu-cli -- run-flash --flash "../dump/Roberts istream2 at45db 528 22nov24.BIN" --max-instr 1000 --dump-regs

# RAM image mode
cargo run --release --bin metaemu-cli -- run0037 --map ../unpack/ram_0037/map.json --max-instr 1000 --dump-regs

# Homebrew ELF (loader is currently a stub)
cargo run --release --bin metaemu-cli -- runelf --elf firmware.elf --max-instr 10000
```

### GUI
```bash
# Auto-detect mode:
# - A path ending in .bin/.BIN selects flash boot mode
# - Otherwise RAM image mode is selected
metaemu-ui.exe "../dump/Roberts istream2 at45db 528 22nov24.BIN" 4

# Explicit RAM image:
metaemu-ui.exe ../unpack/ram_0037/map.json 4

# Explicit flash dump:
metaemu-ui.exe "../dump/flash.bin" 4
```

## GUI controls

| Key | Action |
|-----|--------|
| SPACE | Pause/resume |
| S | Single step |
| R | Reset CPU |
| F12 | Toggle debug overlay |
| F1-F4 | Toggle debug panels (Regs, Disasm, Memory, Peripherals) |
| PgUp/PgDn | Scroll disassembly/memory |
| ESC | Quit |

### Front-panel input mapping
| Key | Function |
|-----|----------|
| F1-F5 | Preset 1-5 |
| M | Menu |
| I | Info |
| Backspace | Back |
| Arrow keys | Up/Down/Left/Right |
| Enter/Space | Select |
| +/- | Volume up/down |
| PgUp/PgDn | Encoder clockwise/counter-clockwise |
| Insert | Encoder press |
| Mouse wheel | Encoder clockwise/counter-clockwise |
| Mouse drag | Encoder |

## Architecture

```
metaemu/
├── metaemu-core/          # Emulator core (CPU, memory, peripherals, flash)
│   └── src/
│       ├── cpu.rs         # META CPU (threads, decode, execute)
│       ├── memory.rs      # RAM and MMIO memory controller
│       ├── peripherals.rs # MMIO models and generic register store
│       ├── flash.rs       # AT45DB flash and boot-chain parser
│       └── loader.rs      # RAM-image, ELF and flash-boot loaders
├── metaemu-cli/           # Headless CLI
├── metaemu-skinmap/       # Skin map editor (PNG -> <nnnn>.json)
├── metaemu-ui/            # SDL3 GUI
└── xtask/                 # Build automation (decoder generation)
```

## Status and limitations

The experimental boot reaches MEOS and waits for external interrupts. A complete boot or serial output has not been verified. `runelf` is still a stub.
See `EMULATOR_STATUS.md` for the current status.

## TODO

- [ ] Emulate the system interrupt controller and connect IRQs to META triggers
- [ ] Identify IRQ 9/37/38/81 and the peripherals that unblock tasks
- [ ] Implement ROM UART HLE for serial output
- [ ] Emulate the stage2/Image B/stage3 bootloaders as META code
- [ ] Complete instruction semantics and validation for META
- [ ] Implement an ELF loader for homebrew firmware
- [ ] Validate OLED and input behavior on real hardware
- [ ] Add a GDB stub