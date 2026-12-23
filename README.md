# MetaEmulator — META CPU Emulator for Frontier Silicon FS2026

Cross-platform emulator for the **Imagination META** (metag) CPU, targeting **Frontier Silicon FS2026-0500** (Chorus 3 / Venice 6.5).

All Markdown documentation and source-code comments in this repository must be written in English.

## Features

- **META CPU**: META threads with an experimental interrupt/TBX model; D0/D1/A0/A1 registers
- **Memory**: virtual RAM and MMIO; unmodelled accesses are logged and stored separately
- **Experimental boot**: executes the 0037 core from an AT45DB dump; stage-3 loading is implemented in Rust (HLE), not yet as emulated META bootloader code
- **SDL3 GUI**: 128x64 OLED, simulated input, debug overlay (registers, disassembly, memory, peripherals)
- **Skin map editor** (`metaemu-skinmap`; also built into the UI, see Key setup): draw display/button surfaces on a product photo and save `<nnnn>.json`
- **Headless CLI**: automated tests, single-step, breakpoints, register dumps
- **Cross-platform**: Linux and Windows (x86_64-pc-windows-gnu)


This emulator can boot flash dumps for 0037 and 0286

https://www.eevblog.com/forum/repair/roberts-istream2-internat-radio-faults/ 
https://remont-aud.net/dump/audio/technisat_digitradio_580_shassi_main_board_frontier_silicon/73-1-0-167008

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

Skin selection (flash mode): the skin is auto-detected from the firmware name
stored at flash offset `0x10800` (e.g. `ir-mmi-FS2026-0500-0037_V2.10.13...bin`
-> `skin/0037.json`). If no matching skin exists the plain UI is used.
`--skin <nnnn>` forces a skin, `--no-skin` disables it.

## GUI controls

| Key | Action |
|-----|--------|
| SPACE | Pause/resume |
| S | Single step |
| R | Reset CPU |
| K | Key setup: tie the firmware's keys to the buttons on the photo (below) |
| F12 | Toggle debug overlay |
| F1-F4 | Toggle debug panels (Regs, Disasm, Memory, Peripherals) |
| PgUp/PgDn | Scroll disassembly/memory |
| ESC | Quit |

### Key setup (K)

The list on the right is the key table of the running firmware (ladder position,
key code, name where the code tells it; `?` = probable). With the radio running:

1. Click a row: the key is held down and its function shows on the display. For
   the knobs, turn the mouse wheel over the `knob` rows.
2. Click its button on the photo. An empty spot creates a new round button.

`F2` or a double click on a photo button renames it (Enter = ok, Esc = cancel).
Right click clears a button, `A` gives the keys with a certain name to the free
buttons of the same name, `S` writes `config/<id>.yaml` (only the assignment
lines change, comments stay), `K` leaves. If a knob turns the wrong way, click its
`knob` row and press `I`: the direction changes at once and `S` stores it in
`panel.encoders`. Orange = no key yet, green = done.
`Ctrl+Z` undoes.

`Tab` switches to the drawing page, for the surfaces themselves: pick a tool
(`R` rectangular button, `C` round button, `O` knob, `D` display area, `L` LED)
and drag it on the photo. With `V` click a surface to select it, drag it to move
it, drag its white handles to resize it; arrows move it by one pixel, `T` swaps
round and rectangular, `Del` deletes it, `J` binds a keyboard key, `E` sets the
GPIO register (and mask) an LED follows. A product with a photo in
`skin/<id>.png` and no `skin:` section yet gets one on the first save.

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

## Environment Variables

The emulator supports numerous environment variables for debugging, tracing, and controlling behavior:

### Boot Control
- `METAEMU_BOOT_KEYS=dfu` (UI: `--dfu`) - Power on holding the USB-DFU key combination. imageB reads the front-panel key ladder on AUX ADC ch1/ch2 (0286: ch1 450..488 / ch2 219..257; 0037: both 219..257), stores boot mode `0x10` in sysctl `0x02000008`, pulses the reset strobe `0x02000004`, and the ROM restarts with boot flags `0x100000` -> stage2 -> image A
- `METAEMU_BOOT_IMAGE=A` (UI: `--dfu-strap`) - Force boot from image A directly via the emulator boot straps. Optional: the default is the normal image B boot
- `METAEMU_USB_HOST=1` - Enable USB host simulator (for DFU operations)
- `METAEMU_USB_FIRMWARE=<path>` - Path to firmware file for DFU download (host→device)
- `METAEMU_USB_UPLOAD=1` - Enable DFU upload mode (device→host)
- `METAEMU_USB_UPLOAD_OUTPUT=<path>` - Output path for uploaded firmware

### Tracing & Debugging
- `METAEMU_PROBE=1` - Report accesses to unmodelled I/O: live `[PROBE] new R/W` line on the first access to each address, plus a per-4 KiB-block summary at exit (CLI and UI). Also logs `[TXENABLE]` thread starts
- `METAEMU_DUMP_MEM=<addr>:<len>:<file>[,...]` - Dump memory to files at exit (hex addr/len), e.g. code written to core memory `0x8001xxxx` or the core in DDR
- `METAEMU_TRACE_INSN=1` - Trace every instruction with disassembly
- `METAEMU_TRACE_FROM=<n>` - Trace instructions only from instruction count n
- `METAEMU_CALLWATCH=<hex>[,<hex>...]` - Log entries (`[CALL]`) and returns (`[RET]`) of these functions with caller, arguments and return value; at exit list the calls that never returned (blocked waits). `METAEMU_CALLWATCH_QUIET=1` keeps only the final report
- `METAEMU_TRACE_SCB=1`, `METAEMU_TRACE_DW_MMC=1` - Log accesses to the SCB/I2C port 0 and DesignWare MMC models
- `METAEMU_WAKEUP_HLE=1` - Re-enable the legacy kernel-call completion shortcut on writes to 0x04000100 (off by default)
- `METAEMU_TRACE_PREEMPT=1` - Log timer preemption thread switches (`[PREEMPT]`)
- `METAEMU_TRACE_MMIO=1` - Trace all MMIO reads/writes
- `METAEMU_TRACE_PRINTF=1` - Capture and display firmware printf output (UART)
- `METAEMU_TRACE_STRINGS=1` - Log image rodata string pointers being written (`[STR]`) and printable bytes written to MMIO as serial text (`[SER]`)
- `METAEMU_TRACE_PC=<hex>` - Log writes to specific PC address
- `METAEMU_TRACE_COND=1` - Trace conditional branches
- `METAEMU_TRACE_MOV=1` - Trace MOV instructions (below 0xE0040000)
- `METAEMU_TRACE_TRIG=1` - Trace trigger events
- `METAEMU_TRACE_TXMASKI=1` - Trace TXMASKI changes
- `METAEMU_SWAP_DBG=1` - Debug SWAP instruction
- `METAEMU_KICK_TRACE=1` - Trace scheduler kicks

### Watchpoints
- `METAEMU_WATCH=<addr>[:len],...` - Watch memory writes (comma-separated)
- `METAEMU_WATCH_READ=<hex>` - Watch specific read address
- `METAEMU_WATCH_WRITE=<hex>` - Watch specific write address

### Performance & Profiling
- `METAEMU_PROFILE=1` - Enable PC profiling (printed at exit, also by `run-flash-rom`)
- `METAEMU_PROFILE_N=<n>` - Show top N hottest PCs (default 25)
- `METAEMU_CPI=<n>` - Cycles per instruction (default 1)
- `METAEMU_INSNS_PER_US=<n>` - Instructions per microsecond
- `METAEMU_TIMER_TICK=<n>` - Timer tick value
- `METAEMU_NO_IDLE_SKIP=1` - Don't skip idle cycles. A thread blocked in a TXSTATI (interrupt-level) read counts as idle even with a pending background (TXSTAT) trigger, as the read itself ignores it; before this the 0286 idle loop spun with emulated time at ~1/12 of real time and the splash screen stayed for minutes
- `METAEMU_TRACE_IDLE=1` - Every 1M non-idle steps print the thread wait/trigger state seen by the idle skip
- `METAEMU_LCD_TRACE=1` (CLI) - Log front-panel framebuffer changes (insn, emulated and wall time); `METAEMU_LCD_TRACE=<prefix>` also saves each frame as `<prefix>_<insn>.pgm`

#### HLE of hot leaf routines (`metaemu-core/src/hle.rs`, on by default)
The 0286 core generates a 2048-bit RSA key at boot (`fsRsaGenerateKeyTask`).
Profiling showed that the key generation is almost entirely software arithmetic
in these routines, so the emulator runs them natively:
the clean-room ROM `__divsi3/__udivsi3/__modsi3/__umodsi3`, libgcc `__muldi3/__umoddi3`,
the OpenSSL `bn_asm.c` word routines (`bn_mul_add_words`, `bn_mul_words`, `bn_sqr_words`,
`bn_add_words`, `bn_sub_words`, `bn_mul_comba8`, `bn_sqr_comba8`, `bn_sqr_comba4`) and
the TXTIMER `udelay()` busy-wait. Firmware routines are found by scanning RAM for their
prologue code words (`[HLE] <name> at <addr>`), so other firmware simply keeps emulating them.
Key generation needs ~35x fewer instructions than before (about 2 M instead of 79 M per prime candidate).
- HLE (native replacements of firmware routines) is OFF by default; `METAEMU_HLE=1` enables it (`METAEMU_HLE_UDELAY=1` for udelay; `METAEMU_NO_DIV_HLE`, `METAEMU_NO_BN_HLE` disable one group). The ROM division slots are always native.
- `METAEMU_HLE_VERIFY=1` - Don't short-circuit: compute the result at entry, run the guest code and compare registers and memory at return (`[HLE-VERIFY] ... MISMATCH`)
- `METAEMU_HLE_QUIET=1` - Don't log the located routines
- Audio DSP kernels (0286): functions using META DSP instructions (template loops, accumulators) are not emulated. The PCM gain kernel is computed natively (`DspGain`, reconstructed arithmetic); the others return at once (`DspSkip`, audio not processed; `METAEMU_NO_DSP_SKIP=1` lets them run and stop on the first DSP instruction). Before this, selecting a new source (Mode -> CD) stopped the CPU
- ROM API UART slots 0x2F8/0x2FC (open / write + completion callback) are serviced (`METAEMU_NO_ROM_UART=1` disables, `METAEMU_TRACE_UART=1` logs the TX bytes). The 0286 uses them for the CD-drive MCU link; a minimal CD-MCU model (`metaemu-core/src/cdmcu.rs`) parses the host frames `FF FF 55 cmd len data`, acknowledges cmd 0x03 with a cmd 0x12 frame and feeds RX bytes to the firmware's `rx_put` callback (cfg+4). `METAEMU_CDMCU_STATUS=90:80,92:08,...` (hex) sends 2-byte status events after the first ack. The CD source still stays on its loading screen ("Trwa ładowanie..."): no single status bit 0x90/0x92 changes it, so what it waits for is still open. Event codes, CD states and host commands are decoded in `sdk/docs/INPUT_SEARCH.md` ("CD MCU: status events, CD states and host commands")

### Front panel / display
- `METAEMU_PANEL_PBM=<file>` (CLI) - At exit write the panel framebuffer: mono `lcd_panel`/`front_panel` as PBM, colour `tft_panel` as PPM (P6, 320x240); also prints the panel state
- `METAEMU_PANEL_PBM_AT=<insn>[,<insn>...]` (CLI, with `METAEMU_PANEL_PBM`) - Also dump the panel at those instruction counts, to `<file>.<insn>`
- `METAEMU_PANEL=<insn>:<action>[|action][,...]` (CLI) - Inject front-panel events: `ladder:<ch>:<idx>`, `rel` (release both ladders), `e+`/`e-`/`v+`/`v-` encoder detents
- `METAEMU_TRACE_LCD=1` / `METAEMU_TRACE_LCD_DATA=1` - Log mono panel commands / every data byte (page, column)
- `METAEMU_TRACE_TFT=1` - Log colour TFT register writes and parameters
- Board config device kinds: `lcd_panel` (mono mirror at 0x03FFE000, fed by SPI1 / I2C SSD1305 / bit-bang) with optional `flags: [st7565]` or `[ssd1309]`, `[ssd1305]`, `[ssd1306]`, `[sh1106]`, `[ssd1322]` to fix the command set (autodetect writes it); `tft_panel` (colour mirror at 0x03FFD000, bit-banged GPIO SPI: SCK bank1 pin3, MOSI bank1 pin4, D/C bank8 pin10) with `flags: [hx8347]` or `[st7789]`. Without a flag the dialect is detected from the stream. `front_panel` (0x02040000 3-lane engine) is kept but no product drives it
- UI: TFT mode is enabled when `config/<id>.yaml` declares a `tft_panel` (or `METAEMU_TFT=WxH`)

### ROM & Interrupts
- ROM API soft-float double slots (SDK <= 2.6 cores) are serviced natively: 0x004 adddf3, 0x018 divdf3, 0x024/0x030 compare, 0x058 fixdfsi, 0x07c floatunsidf, 0x084 muldf3, 0x094 subdf3, 0x0a4 memmove (`METAEMU_NO_ROM_DF=1` disables); see `docs/ROM_API_SLOTS.md`
- `METAEMU_ROM_UNIMPL_RET0=1` - An unimplemented ROM API slot returns 0 and is logged once per caller (`[ROMAPI] unimplemented slot ...`)
- `METAEMU_ROM_TRACE=1` - Trace ROM calls
- `METAEMU_STOP_ROM=<vec>` - Stop at ROM vector (hex)
- `METAEMU_IRQ_SELFTEST=1` - Run IRQ self-test
- `METAEMU_ISR_BANK_D=1` - ISR bank D mode
- `METAEMU_MMIO_ALL=1` - Log all MMIO accesses

## USB DFU (Device Firmware Upgrade)

Entering DFU like on the real radio: `metaemu-ui --dfu <dump>` (or
`METAEMU_BOOT_KEYS=dfu`). Works for 0037 (Roberts) and 0286 (DigitRadio 580);
the 0286 front panel is an SSD1309 OLED (same CS/D-C wiring as 0037's ST7565),
modelled in `peripherals/st7565.rs`. See `metaemu-ui --help` for all options
and environment variables.

The emulator supports USB DFU (Device Firmware Upgrade) for firmware download/upload between the emulator and a host PC.

### DFU Download (Host → Device)
Download firmware from the host PC to the emulated device:

```bash
# Enable USB host simulator and specify firmware file
METAEMU_USB_HOST=1 METAEMU_USB_FIRMWARE=./firmware.dfu \
  ./target/release/metaemu-cli run-flash --flash "../dump/Roberts istream2 at45db 528 22nov24.BIN" -m 500000000
```

The emulator will:
1. Simulate USB bus reset and enumeration
2. Perform DFU download (DNLOAD) of the firmware file
3. Transfer 1115 blocks (2048 bytes each + final partial block)
4. Save firmware to `/tmp/metaemu_usb_dfu/firmware.dfu`
5. Stop gracefully after completion

### DFU Upload (Device → Host)
Upload firmware from the emulated device to the host PC:

```bash
# Enable USB host simulator in upload mode
METAEMU_USB_HOST=1 METAEMU_USB_UPLOAD=1 \
  ./target/release/metaemu-cli run-flash --flash "../dump/Roberts istream2 at45db 528 22nov24.BIN" -m 500000000
```

The emulator will:
1. Simulate USB bus reset and enumeration
2. Expose the emulated device's flash (the `--flash` image) as the DFU storage,
   de-paged from the 528-byte AT45 records (120 data bytes + 8-byte trailer)
3. Perform DFU upload (UPLOAD), reading that flash content back over DFU
4. Save the result to the path in `METAEMU_USB_UPLOAD_OUTPUT`
5. Stop cleanly

The uploaded image is the flat firmware as imageA would expose it. If the output
file name ends in `sap.bin`, the ISU -> SAP transform is applied (strip the
0x7C-byte ISU header, append the stored MD5) — the same output as
`metaemu-isu-to-sap`. Use a plain `.bin` name for the raw de-paged image.

### DFU Protocol Note
**Important**: the DFU naming is counterintuitive — it is from the host's
point of view, per the USB DFU specification:
- **Download** = Host → Device (writing firmware TO the radio)
- **Upload** = Device → Host (reading firmware FROM the radio)

### Implementation Details
- USB Device Controller emulated at `0x0200_0000`
- Supports standard USB requests (GET_DESCRIPTOR, SET_ADDRESS, SET_CONFIGURATION)
- Implements DFU class requests (DNLOAD, UPLOAD, GETSTATUS, CLRSTATUS, GETSTATE, ABORT, DETACH)
- File-based storage at `/tmp/metaemu_usb_dfu/`
- 2048-byte transfer blocks (wTransferSize in the DFU Functional descriptor)
- The emulator stops cleanly once the transfer completes: the imageA recovery
  firmware is not a full USB stack and would fault if run past the manifest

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