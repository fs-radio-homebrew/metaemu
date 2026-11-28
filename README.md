# MetaEmulator — META CPU Emulator for Frontier Silicon FS2026

Emulatore cross-platform per CPU **Imagination META** (metag), target **Frontier Silicon FS2026-0500** (Chorus 3 / Venice 6.5).

## Caratteristiche

- **CPU META**: thread META con modello di interrupt/TBX sperimentale; registri D0/D1/A0/A1
- **Memoria**: RAM virtuale + MMIO; accessi non modellati registrati e memorizzati separatamente
- **Boot sperimentale**: esecuzione del core 0037 dal dump AT45DB; caricamento stage-3 in Rust (HLE), non ancora emulazione META dell'intero bootloader
- **GUI SDL3**: OLED 128x64, input simulato, debug overlay (registri, disasm, memory, peripherals)
- **CLI headless**: Per test automatizzati, single-step, breakpoint, dump registri
- **Cross-platform**: Linux + Windows (x86_64-pc-windows-gnu)

## Build

### Linux
```bash
cd metaemu
cargo build --release -p metaemu-cli
cargo build --release -p metaemu-ui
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
# Flash boot mode (da dump AT45DB raw)
cargo run --release --bin metaemu-cli -- run-flash --flash "../dump/Roberts istream2 at45db 528 22nov24.BIN" --max-instr 1000 --dump-regs

# RAM image mode
metaemu-cli.exe run0037 --map unpack/ram_0037/map.json --max-instr 1000 --dump-regs

# Homebrew ELF
metaemu-cli.exe runelf --elf firmware.elf --max-instr 10000
```

### GUI
```bash
# Auto-detect mode:
# - Se il path finisce con .bin/.BIN → flash boot mode
# - Altrimenti → RAM image mode
metaemu-ui.exe "../dump/Roberts istream2 at45db 528 22nov24.BIN" 4

# Explicit RAM image:
metaemu-ui.exe unpack/ram_0037/map.json 4

# Explicit flash dump:
metaemu-ui.exe "../dump/flash.bin" 4
```

## Controlli GUI

| Tasto | Azione |
|-------|--------|
| SPACE | Pause/Resume |
| S | Single step |
| R | Reset CPU |
| F12 | Toggle debug overlay |
| F1-F4 | Toggle debug panels (Regs, Disasm, Memory, Peripherals) |
| PgUp/PgDn | Scroll disasm/memory |
| ESC | Quit |

### Front Panel Input Mapping
| Tasto | Funzione |
|-------|----------|
| F1-F5 | Preset 1-5 |
| M | Menu |
| I | Info |
| Backspace | Back |
| Arrows | Up/Down/Left/Right |
| Enter/Space | Select |
| +/- | Volume Up/Down |
| PgUp/PgDn | Encoder CW/CCW |
| Insert | Encoder Press |
| Mouse wheel | Encoder CW/CCW |
| Mouse drag | Encoder |

## Architettura

```
metaemu/
├── metaemu-core/          # Core emulator (CPU, memory, peripherals, flash)
│   └── src/
│       ├── cpu.rs         # META CPU (4 threads, decode, execute)
│       ├── memory.rs      # RAM + MMIO memory controller
│       ├── peripherals.rs # GPIO, Timer, FrontPanel, MEOS, MCP/DSP
│       ├── flash.rs       # AT45DB flash + boot chain parser
│       └── loader.rs      # RAM image / ELF / flash boot loaders
├── metaemu-cli/           # CLI headless
├── metaemu-ui/            # SDL3 GUI
└── xtask/                 # Build automation (decoder gen)
```

## Stato e limiti

Il boot sperimentale raggiunge MEOS e l'attesa di interrupt esterni; non è stato
verificato un avvio completo o output seriale. `runelf` è ancora uno stub.
Vedi `EMULATOR_STATUS.md` per lo stato aggiornato.

## TODO

- [ ] Emulare il controller interrupt di sistema e collegare IRQ → trigger META
- [ ] Identificare IRQ 9/37/38/81 e le periferiche che sbloccano i task
- [ ] HLE UART ROM per output seriale
- [ ] Emulazione META dei bootloader stage2/Image B/stage3
- [ ] Completare semantica e validazione delle istruzioni META
- [ ] Implementare ELF loader per firmware homebrew
- [ ] Validazione OLED e input su hardware reale
- [ ] GDB stub