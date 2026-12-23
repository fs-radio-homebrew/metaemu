# metaemu — META CPU emulator for Frontier Silicon FS2026

**Status:** Experimental boot of the 0037 firmware from a flash dump. The normal image B boot now runs ROM → stage2 → imageB → stage3 (FSH1 check, LZO, core load) → core EXEC → MEOS on T0 and T2 (~61.3M instructions), and stops waiting for the SCB/I2C port 0 interrupt (`0x02045400`, IRQ 5). Display and serial output not yet reached. Details: `docs/IMAGEB_FULL_LLE.md`.
**Date:** 2026-12-04
**Directory:** `/home/eddi/Technisat DigitRadio 580/metaemu/`

---

## Goal

An emulator for testing homebrew firmware on **Frontier Silicon FS2026-0500 (Venice 6.5 / Chorus 3)** with an **Imagination META (metag)** CPU.

Initial target: **Core 0037 (Roberts iStream2)**. A complete flash dump, bootloader and RAM image are available from the reverse-engineering workspace.

---

## Architecture

```
metaemu/
├── Cargo.toml                          # Rust workspace
├── metaemu-core/                       # CPU core (no GUI dependencies)
│   ├── src/
│   │   ├── cpu.rs                      # META interpreter and hardware threads
│   │   ├── memory.rs                   # Memory map, MMIO and RAM loader
│   │   ├── peripherals.rs              # MMIO models and generic register store
│   │   ├── loader.rs                   # create_cpu_0037/0286 and load_elf
│   │   └── lib.rs
│   └── Cargo.toml
├── metaemu-ui/                         # SDL3 visual frontend
│   ├── src/
│   │   ├── main.rs                     # Application and event loop
│   │   ├── oled.rs                     # 128x64 1bpp renderer (CPU-based)
│   │   ├── input.rs                    # Keyboard/mouse to buttons/encoder
│   │   ├── debug.rs                    # Register/disassembly/memory overlay
│   │   └── lib.rs
│   └── Cargo.toml
├── metaemu-cli/                        # Headless CLI
│   ├── src/main.rs                     # run0037/run0286/runelf and breakpoints
│   └── Cargo.toml
```

---

## Interrupt controller (0037)

`SystemIrqController` at `0x04820000` implements the register layout from
Linux `arch/metag/include/asm/metag_mem.h`:

- `HWSTATEXTn` at `+0x10 + n*8`: pending external triggers, write-1-to-clear.
- `HWLEVELEXTn` at `+0x30 + n*8`: edge (0) or level (1) sense.
- `HWMASKEXTn` at `+0x50 + n*8`: source enable.
- `HWVECnEXT` at `+0x700 + irq*8`: target thread in bits 31:16, trigger
  number in bits 3:0. An IRQ n is delivered as META trigger **4+n**.

The CPU delivers enabled pending triggers every instruction. No device event
is generated automatically: the boot test still stalls in the MEOS wait loop.
The `0x02001000` MCP controller has only status/enable and zero data registers.

### IRQ identification from the 0037 image

`IRQ_ATTACH` is `0x8003BD70` on 0037 (not the 0286 address `0x8003BBC0`).
The attached IRQs and handlers are:

| IRQ | Trigger | Handler | Identification |
|-----|---------|---------|----------------|
| 5 | 9 | `0xB00994D4` | SCB/system controller; exact source unconfirmed |
| 33 (`0x21`) | 37 | `0xB009A8D8` | MCP channel; reads `0x02001000 + channel*0x20` |
| 34 (`0x22`) | 38 | `0xB009B338` | MCP channel; reads `0x02001000 + channel*0x20` |
| 60 (`0x3C`) | 64 | `0xB009D358` | Device not yet identified |
| 8 | 12 | `0xB03B431C` | SPI/DMA-related; exact source unconfirmed |
| 72 (`0x48`) | 76 | `0xB0833120` | Device not yet identified |

IRQs 37 and 81 are **not attached in this 0037 image**. IRQ 13 is also absent.
The MCP receive/transmit protocol is not yet emulated.

### Opt-in interrupt test

`METAEMU_IRQ_SELFTEST=1` pulses IRQ 33 once after enable/routing, without
device data. It does not complete boot. `METAEMU_IRQ_SELFTEST` must not be
treated as evidence of normal firmware operation.

---

## Implemented components

### metaemu-core

| Model | Details |
|-------|---------|
| **META CPU** | Hardware-thread register files D0/D1 (8 registers each) and A0/A1 (8 registers each), PC, SP (A0StP), FP (A0FrP), GbP (A1GbP), TXMASKI, TXENABLE, TXPOLL, TXRPT and unit flags |
| **Instruction decode** | Major opcode in bits 31:27. Implemented families include branches, MOVT, register MOV, immediate ADD/SUB, LIMM, GETD/SETD, GETA/SETA and register JUMP |
| **LIMM** | Detects instructions with a 32-bit immediate in the following word (PC+4) and skips 8 bytes |
| **Branch displacement** | Sign-extends bits [26:7], multiplies by 4 and applies the result relative to PC+4. CALL saves the return address in D1R7 (D1RtP) |
| **Condition codes** | EQ, NE, CS/HS, CC/LO, MI, PL, VS, VC, HI, LS, GE, LT, GT and LE |
| **Memory controller** | BTreeMap regions (base to MemRegion), a fast-path Vec for RAM (read32/write32/read8/write8/slice) and MMIO callbacks through the `Peripheral` trait |
| **RAM loader** | Loads `map.json` and `VA.bin` from `core_loadscript.py` (60 spans for 0037) and supports rx/rw/ro permissions |
| **ELF loader** | Stub. It currently returns entry 0xB040B000 |
| **Historical MMIO models** | Superseded by the 0037 model: GPIO 0x04820000, Input Status 0x04800000, FrontPanel Serial 0x02041200, Timer 0x04800800, ChipID 0x04830000, MEOS ThreadCtrl 0x04000040, Scheduler Kick 0x04000100 and MCP Host Port 0x02041000 |
| **Current initial state** | See the 2026-11-28 update: EXEC entries are loaded from the core script; hardware threads are derived from TBI segments |

### metaemu-ui

| Feature | Implementation |
|---------|----------------|
| **OLED display** | 128x64 1bpp column-major, SSD1309-compatible, 1-4x scaling. Rendering is CPU-based through `Canvas::fill_rect` run-length operations (no texture lifetime issues) |
| **Input mapping** | F1-F5 = presets 1-5, M = Menu, I = Info, Backspace = Back, arrows = Up/Down/Left/Right, Enter/Space = Select, +/- = volume, PgUp/PgDn = encoder, Insert = encoder press, mouse wheel/drag = encoder |
| **Debug overlay** | F12 toggles the overlay. F1-F4 toggle registers, disassembly, memory and peripherals. PgUp/PgDn scroll. It shows PC, SP, FP, GbP, TXMASKI, TXENABLE, D0/D1/A0/A1 registers, short disassembly and hexadecimal/ASCII memory |
| **Event loop** | Approximately 60 FPS, an instruction budget per frame (target 16 MIPS), single-step (S), pause (SPACE) and reset (R) |

### metaemu-cli

```bash
# Run the 0037 core from a RAM image
cargo run --bin metaemu-cli -- run0037 --map ../unpack/ram_0037/map.json --max-instr 10000 --dump-regs --step

# Run the 0286 core
cargo run --bin metaemu-cli -- run0286 --map ../unpack/ram_0286/map.json --breakpoint 0xB040B258

# Run a homebrew ELF (loader is currently a stub)
cargo run --bin metaemu-cli -- runelf --elf my_fw.elf --max-instr 100000
```

Options: `--max-instr N`, `--step` (single-step), `--breakpoint ADDR` (multiple) and `--dump-regs`.

---

## Current testing

### 1. CLI (no SDL required)
```bash
cd "/home/eddi/Technisat DigitRadio 580/metaemu"
cargo run --bin metaemu-cli -- run0037 --map ../unpack/ram_0037/map.json --max-instr 1000 --dump-regs
```

Expected output: early CRT0 instructions followed by register/stop information.

### 2. UI (SDL3 required)
```bash
# Install SDL3 once using the package manager for your distribution.
# Build and run:
cargo run --bin metaemu-ui -- ../unpack/ram_0037/map.json 4
```

Controls are listed in the README and printed at startup.

---

## Next steps (priority)

| # | Task | Description |
|---|------|-------------|
| **1** | **System interrupt controller** | Implement `0x04820000` and route external IRQs to META triggers |
| **2** | **Identify IRQ 9/37/38/81** | Determine the peripherals and conditions that unblock MEOS tasks |
| **3** | **ROM UART and console** | Identify vectors `0x800102F8/2FC` and display serial text |
| **4** | **Complete 0037 boot** | Complete startup and display messages/OLED output |
| **5** | **GDB stub** | Add breakpoint/watchpoint support for META debugging |
| **6** | **ELF loader** | Implement META ELF loading (currently a stub) |

---

## Homebrew firmware workflow (when ready)

```bash
# 1. Write a C module (for example, a new display driver).
#    Use the reconstructed SDK headers in sdk/src-tree/ and sdk/modules/.

# 2. Compile for META.
~/metag-tc/mtc/bin/metag-unknown-linux-uclibc-gcc -Os -c my_driver.c -o my_driver.o

# 3. Link with crt0 and the SDK's libc_min.
~/metag-tc/mtc/bin/metag-unknown-linux-uclibc-ld -T sdk/image/ir4.ld \
  crt0.o my_driver.o libc_min.o libc_posix.o -o my_fw.elf

# 4. Test in the emulator.
cargo run --bin metaemu-cli -- runelf --elf my_fw.elf --max-instr 100000
# Or use the UI:
cargo run --bin metaemu-ui -- my_fw.elf 4
```

The ELF loader is not implemented yet. Its intended layout is:
- **CRT0** at 0xB040B000
- **GbP (globals)** at 0xB065DA78
- **Stack** at 0xB0AA5000
- MMIO matching the original firmware

---

## Reference files in the original project

| File | Use |
|------|-----|
| `unpack/ram_0037/map.json` and `VA.bin` | 0037 RAM image (59 spans, real VAs) |
| `unpack/ram_0286/map.json` and `VA.bin` | 0286 RAM image (60 spans) |
| `extra-tools/core_loadscript.py` | Generates a RAM image from core.bin |
| `ghidra-metag/data/languages/metag.slaspec` | SLEIGH specification for decoder reference |
| `sdk/tools/toolchain/mtc/metag-unknown-linux-uclibc-objdump` | Validated disassembler |
| `~/metag-tc/mtc/bin/metag-unknown-linux-uclibc-gcc` | Homebrew cross-compiler |
| `sdk/docs/MEMORY_MAP.md`, `HARDWARE.md`, `IRQ_MAP.md` | MMIO documentation |
| `sdk/src-tree/kernel/` | MEOS kernel reconstruction (KRN_*) |
| `sdk/modules/oled/` | fp_serial.c, fp_display.c and fp_panel.c (isolated OLED driver) |

---

## Technical notes

- **ISA**: Imagination META (metag), 32-bit little-endian, hardware threads and DSP extensions. **Not ARC**.
- **Calling convention**: arguments in D1R1, D0R2, D1R3, D0R4, D1R5 and D0R6; return value in D0R0; return address in D1R7 (D1RtP). SP is A0StP (grows upward); FP is A0FrP; GbP is A1GbP.
- **Branch encoding**: major opcodes 0x04/0x05/0x06; displacement is sign-extended bits [26:7] multiplied by 4, relative to PC+4.
- **LIMM**: the word after the instruction contains a 32-bit immediate.
- **MMIO**: physical addresses, not relocated. Access uses MOVT+ADD or GETD/SETD.
- **Scatter loading**: the flash bootloader loads the core; stage 3 decompresses LZO and the core load script installs the VA spans. There is no single linear load base.

---

## Useful commands

```bash
# Build everything.
cd "/home/eddi/Technisat DigitRadio 580/metaemu" && cargo build

# Quick CLI test.
cargo run --bin metaemu-cli -- run0037 --map ../unpack/ram_0037/map.json --max-instr 100 --dump-regs

# Disassemble the early CRT0 instructions for comparison.
~/metag-tc/mtc/bin/metag-unknown-linux-uclibc-objdump -D -b binary -m metag -EL --adjust-vma=0xB040B000 ../unpack/ram_0037/b040b000.bin | head -40

# Inspect map.json.
cat ../unpack/ram_0037/map.json | jq '.spans[] | {va: .va, size: .size, name: .name, perms: .perms}'
```

**Next step:** emulate the system interrupt controller and identify the external IRQs.

---

## Update 2026-11-28 — real boot path (supersedes earlier "boot complete" claims)

Earlier builds reported millions of executed instructions: that was **not** firmware execution (wrong entry point taken from 0286, invented instruction encodings, unknown opcodes treated as NOP, auto-mapped memory). All of that was removed.

### Verified
- `flash::lzo1x_decompress`: byte-exact with python-lzo on the 0037 dump (3,644,684 bytes) — `tests/lzo_ref.rs`.
- Loader (`loader::create_cpu_from_flash`): does what stage 3 does (HLE): LZO core from flash 0x5D750, runs the core load script (2093 LOAD, 377 ZERO), EXEC threads: hardware T2 PC=0xB0375000 A0StP=0xB085F000, hardware T0 PC=0xB0097000 A0StP=0xB0282000.
- Decoder (`isa/`): opcode table generated from binutils-2.30 `include/opcode/metag.h` (xtask/gen.c + metag_gen.h, adds the COND_INSN flag). Template choice matches objdump on all 529,508 words of the 0037 main code — `tests/decode_oracle.rs`.

### Executing (cpu.rs, fields per binutils metag-dis.c)
B/Bcc/BR (TXRPT loop), CALLR, JUMP/CALL, ALU (ADD/SUB/AND/OR/XOR/ADDR/MOV/MOVT/NEG, S-flags, imm16/imm8-cond/reg/o2r, CPC), CMP/TST, LSL/LSR/ASR, MOV U2U, MOV CT, SWAP, GET/SET (all modes), GET/SET ext, MGET/MSET, SETcc, MIN/MAX, some bit ops and cache ops as no-ops. Unknown instructions stop with the PC, word and template name.
Facts from the tables: cond = bits 1..4; CS==LO (C is borrow after SUB); reading PC yields the next instruction (needed for SWAP PC,D1RtP calls).
`ASSUME` comments mark unverified choices (bank sizes, MUL variants, FFB/NORM, etc.).

### Boot ROM (not dumped) — HLE in hle.rs
Firmware uses ROM routines through the RAM vector table at 0x80010000 (16 distinct vectors called directly, plus the UART API at 0x800102F8/2FC per INPUT_SEARCH.md).
Implemented: memset (0x800020A4), udiv (0x80002270), umod (0x80002278) and mod (0x80002274). Others stop with their arguments.

### Current stop
Approximately 3.7k instructions: thread 1 reaches `RTH` at 0x8002286C (MEOS context switch).
The META thread interrupt/background model (PCX, TXSTATI, TXMASKI and triggers) is required.

### Next
1. META interrupt/background model (RTH/RTI, PCX and trigger state). Reference: Linux arch/metag (v4.16) TBX sources.
2. Identify the remaining ROM vectors (0x80010268..0x80010288, 0x0B0, 0x0B8, 0x0F4, 0x12C, 0x170 and 0x180) and the ROM UART write routine for serial output.
3. Timer/IRQ peripherals as the firmware starts using them.

---

## Update 2026-11-28 (2) — META thread/trigger model, MEOS kernel running

Source of truth for semantics: Linux v4.16 `arch/metag` (metag_regs.h, metag_mem.h, tbx/tbipcx.S, tbx/tbictx.S, traps.c and drivers/clocksource/metag_generic.c). The firmware's own TBI code (0x80022778..) is the same code as tbipcx.S.

### Implemented (cpu.rs)
- Flags live in TXSTATUS (CT.2): C=1, V=2, N=4 and Z=8; ISTAT (bit 16) is the interrupt level.
- PCX is the PC of the other level. RTH toggles the level and continues; RTI returns to the background at PCX and sets PCX to the instruction after RTI.
- Triggers: TXSTAT/TXSTATI use write-1-to-clear; TXPOLL/TXPOLLI return status & mask. Entry occurs on pending TXSTATI&TXMASKI (or BGNDHALT) while in the background, with IRQENC in TXDIVTIME[27:24]. Reading TXSTAT/TXSTATI blocks until a trigger is pending (the TBI wait path uses this to idle).
- SWITCH: BGNDHALT trap; the PC stays on the SWITCH.
- Kick registers T<n>KICK/KICKI (0x04800800 + n*0x1000, +8) with kick counts.
- Memory-mapped CT registers T<n>UCTREG (0x04800000 + n*0x1000 + r*8).
- TXTIMER/TXTIMERI count up by 1 per microsecond; the TIMER trigger is raised on overflow to >= 0. When all threads wait, time jumps to the next timer expiry.
- TXENABLE carries the thread number; LOCKn is a no-op; FFB sets Z; ANDM/ORM/XORM/CMPM are implemented.
- The hardware thread of each EXEC entry is derived from the image's TBI STACK segment (0037: entry 0 -> thread 2, entry 1 -> thread 0).
- `create_cpu_from_flash` loads the LZO core and executes its load script in Rust (stage-3 HLE). The bootloader stages themselves are NOT yet emulated as META code.
- Removed invented peripherals (the 0286 front panel at 0x02041200, "MCP port", "UART" at 0x02040000, GPIO and input). Unknown MMIO goes to a generic register store (last written value), logged on first access; status overrides are marked ASSUME.
- ROM HLE: added __TBICtxSave/Restore (vectors 0x284/0x288) for the no-extended-state case.

### Debug aids (environment variables)
METAEMU_WATCH=addr[:len],... logs writes; METAEMU_PROFILE=1 shows the hottest PCs; METAEMU_MMIO_ALL=1 logs every unmodelled MMIO access. RUST_LOG=metaemu_core::cpu=debug shows trigger entries. The CLI prints per-thread trigger state and the last 70 instructions of the stopped thread.

### Where it stands
Approximately 20M instructions: MEOS starts, tasks run and kicks/context switches work. Hardware threads 0/2 then idle in the TBI wait for external trigger 4+n (the system IRQ line).
The firmware enabled/routed system IRQs 9, 37 (0x25), 38 (0x26) and 81 (0x51) (0x04820030/38/40 enable, 0x0482n7xx routing). No ROM UART call has occurred yet, so there is no serial text.

### Test verification (repository-local)
- `cargo test -p metaemu-core` currently has no unconditional test cases: LZO and decoder checks skip unless `METAEMU_REF`/`METAEMU_DUMP`/`METAEMU_OD` are supplied.
- Earlier byte-exact LZO (3,644,684 bytes) and 529,508-word decoder checks used external references; they are not standalone regression tests in this commit.

### Next
1. System interrupt controller at 0x04820000 (HWSTAT/enable/routing to TXSTATI bit 4+n).
2. Identify the devices behind IRQ 9/37/38/81 and what the tasks are waiting for.
3. ROM UART vectors (0x800102F8/2FC) for console output when the firmware logs.
---

## Update 2026-11-28 (3) — MEOS tick running, IRQ controller mapped

The stall at `0x80022808` (all threads idle, nothing ever pending) was present
since the first commit, not a regression. Root causes:

1. **Shift flags.** `LSRS/LSLS/ASRS` did not set C to the last bit shifted out.
   `__TBITimer` at `0x80022560` uses `LSRS D1Ar5,D1Ar5,#1 ; MOVCS TXTIMERI,D0Ar2`,
   so the MEOS tick (`TXTIMERI = -1000`) was never armed.
2. **IRQENC on the wait path.** The TBI wait (`MOV D0Ar4,TXSTATI ; MOV D1Ar3,
   TXDIVTIME`) dispatches and acks the trigger named by IRQENC. IRQENC was only
   updated on interrupt entry, so a stale value (kick) acked the wrong bit and
   the timer trigger stayed pending forever. The blocking TXSTAT/TXSTATI read now
   latches IRQENC for the trigger it returns.
3. **Idle skip** ignored the normal idle state (waiting at interrupt level with
   TXSTATI == 0); it now skips whenever every thread waits with nothing pending.
   About 100 s of simulated time take about 30 s of host time.
4. **System IRQ controller** was never mapped (only a zero-sized share handle).
   It is now mapped at `0x04820000` with the layout the firmware uses:
   `HWVECnEXT = 0x04820700 + bank*0x1000 + (irq%32)*8`, value = META trigger
   number, trigger `4+t` = hardware thread `t`; per-IRQ enable at
   `0x04820030 + bank*8` (ASSUME, see peripherals.rs).

### Where it stands
MEOS runs with a 1 ms tick, timer callbacks and the watchdog refresh
(`0x02000010 = 0xABCD1234`, `0x02000014 = 0x4321DCBA`). IRQs 9, 37, 38 and 81
are attached to thread 0 trigger 4. Tasks then wait for device events: no
device model raises those IRQs yet, and no SPI/OLED or ROM UART activity occurs.

### Next
1. Identify the devices behind IRQ 9/37/38/81 from their handlers
   (0x04000000 receives the handler addresses during IRQ_ATTACH) and what the
   blocked tasks wait for.
2. Model those devices from their driver code, without synthesizing data.

### IRQ sources identified (see sdk/docs/IRQ_MAP.md, section "Core 0037")
- HW 9 (logical 5): SCB/I2C port 0 at 0x02045400.
- HW 37 / 38 (logical 33 / 34): message receive from the class-20 / class-43
  ports (0x02017000 / 0x02019000); channel status at 0x0200100C + ch*0x20,
  data at 0x02001000 + ch*0x20. FSB audio messages from the media co-processor.
- HW 81 (logical 77): error interrupt of the class-20 port (+0x88 per channel).
- Second-level enable: 0x02000070 + (irq/32)*4 (system block, class 24).
Tool: `metaemu-core/examples/tracecall.rs <flash> <max> <pc,...>` (TC_DUMP=addr:len).

### Probe result: bare IRQ pulses do not unblock boot
`examples/irqprobe.rs` (pulse each line once) and `examples/irqdrive.rs` (pulse
one line periodically) were run on the 0037 flash. Pulsing a HW line (9, 37, 38
or 81) makes its ISR run once (+130..270 new PCs, the driver path), then the
coverage plateaus with no further progress. The ISRs read the device status
register (0x0200100C + ch*0x20 for the class-20 port), find it 0, treat the
interrupt as spurious and return without posting the event the blocked task
waits for. The logical numbers (5, 33, 34, 77) do nothing: only the routed HW
lines (logical+4) are enabled.
Conclusion: the core is in the normal MEOS idle waiting for *device data*, not
for a bare interrupt. Unblocking requires modelling a device that presents real
data (e.g. a message on the class-20 port, or an SCB/I2C transaction result),
not synthetic IRQs.

### Device identified via the 0286 decompile: FSB (Frontier Streaming Bus)
The class-20/43 ports (0x02017000 / 0x02019000) are Frontier Streaming Bus
(FSB) endpoints to the audio DSP/MCP, via the message engine at 0x02001000.
The blocked boot task waits for a real FSB message, not a bare interrupt.
Full write-up (handler cross-reference, register layout, message types, next
step): see docs/FSB.md.

### Memory inspection: the FSB channels are never opened before the stall
`examples/fsbdump.rs` (dump channel regs + context RAM) and
`examples/idlepcs.rs` (dump idle PCs) were added. Findings on the 0037 flash:
- `tracecall` shows `IRQ_ATTACH` registers the FSB ISRs with contexts
  0xB00CC108 (class-20, base 0x02017000) and 0xB00CC2C4 (class-43, base
  0x02019000), but the channel factory `0x800317b8`, `0x80037fe0` (config),
  `0x800381a8` (enable) and `0x800380d4` (ack) are **never called** during the
  2M-instruction boot.
- The contexts exist but `+0x0c` (callback) and `+0x150` (channel) are still 0;
  the channel-engine registers are all 0.
So the boot stalls **before** any FSB channel is opened; the blocked task is not
yet waiting on an FSB message. The next RE step is to find which earlier driver
init blocks (the SCB/I2C port 0 at 0x02045400, IRQ 9, is the prime suspect) by
tracing the last driver call before the idle loop.

### Root-cause of the boot stall (memory + trace evidence)
- Only 5 IRQ_ATTACH calls happen (2x SCB/I2C port0 IRQ5, FSB IRQ33/34/77);
  after ~40k instructions no further driver/device activity occurs.
- Both hardware threads end in the MEOS idle: T0 in the TBI wait (0x80022808),
  T2 in the scheduler loop (0x80021E8C..0x80021EA0) polling the ready queue
  (empty). No task is runnable and no event arrives.
- Injecting FSB frames (IRQ 37/38) or the SCB IRQ (9) runs the ISR once
  (+145..270 PCs) but no task wakes; T0 returns to idle, T2 does not move.
- The FSB channels are never opened (factory 0x800317b8 never called), so the
  stall is *before* the audio/FSB subsystem starts, not a missing FSB message.
- Idle-PC distribution: kernel 0x800xxxxx, drivers 0xB00xxxxx, app 0xB03xxxxx;
  **no code in the audio region 0xB04xxxxx-0xB05xxxxx runs**. Per the 0286
  BOOT_MAIN.md order (MEOS -> audioSyncInit -> spotifyInit -> audioInitialise ->
  USB -> device registry), the 0037 boot stops before audio subsystem init.
Conclusion: the missing piece is whatever gates the transition from the
device/driver init (done) to application/audio init (not started). Next: trace
the 0037 main (0xB040B258-equivalent) and the boot_flag/device-registry calls to
find the blocking condition.

### Main/thread trace (0037)
- The 0037 main runs on T2 (entry 0xB0375000; `KRN_startTimerTask` returns into
  0xB00975B8, the main driver-init). Driver init (SCB + FSB attach) completes;
  "System started"/"Chorus 3 chip id" are already logged (strings present in
  RAM).
- `thread_create` (0x800335CC) is called **0 times**: no application/audio task
  is created, so `audioInitialise` (0286 0xB041508C, which opens the FSB channel
  at 0x02051000 and creates the audio task) is never reached.
- The 0037 main's post-attach code gates the audio branch on global flags
  (e.g. [A1GbP+0x14154]/[A1GbP+0x14150]); with the current memory those flags
  are 0, so the audio/device init is skipped and the system idles.
Next: identify which flag/device the 0037 main tests before audioInitialise
(dump [A1GbP+0x14150..] and the boot_flag/query(0x20) result) and provide the
missing device/flag so the audio branch runs.

### Gate confirmed (breakpoints + globals)
- `bp` example: `audioInitialise` (0xB041508C) is **never hit** in 4M insns;
  the T0 flag setter 0xB0099E90 runs at insn 8198 (early boot).
- `gbdump`: T0 A1GbP=0xB00CD838 -> [+0x14150]=0 (audio branch flag),
  [+0x14154]=0xB0099E90; T2 A1GbP=0xB05B76A8 -> flags 0.
- The 0037 main's audio gate reads [A1GbP+0x14150] (and +0x14154/+0x14158);
  with 0 the audio/device init is skipped and the system idles.
Next: trace T2 after the last FSB attach (0xB00998xx) to find the exact
post-init branch, and identify which device (boot_flag/query(0x20), or a
device-registry entry) must be provided to take the audio branch.

### T2 main flow (breakpoint grid)
- T2 (the 0037 main) runs 0xB0375008 (insn 74) -> 0xB0375318 (insn 151604)
  and then stops: 0xB0375340+ (the next init chain) is never reached.
- 0xB0375318 is `CALLR 0xfffffe98` -> 0xB03751B4, which makes three calls to
  0xB0379xxx (via 0x420a4) and returns to 0xB0375220 (a loop seen at insn
  147892 in an earlier pass). The loop repeats but never advances past
  0xB0375318.
- 0xB0375440/0x0375448/0x0375470 (the post-0x0375318 chain incl. the
  TST/BNE at 0x037544c) are never executed.
So the 0037 main is stuck in a pre-audio init loop around 0xB0375220..0x0375318;
audioInitialise (0xB041508C) is never reached. Next: identify the device/service
the 0xB03751B4 calls (0xB0379xxx) wait on, i.e. which init before audio blocks.

### T2 is not halted; it loops in the pre-audio main
- `t2trace` (unique T2 PCs): T2 executes ~1.39M unique PCs (kernel 0x800,
  app 0xB03B5x, drivers) and ends in the kernel region 0x800329xx; it is
  **running**, not halted.
- Even with 10M instructions, T2 never reaches 0xB0375340 (the post-0x0375318
  audio/device init chain) nor audioInitialise (0xB041508C).
- So the 0037 main (T2) loops in 0xB0375220..0xB0375318 (calling 0xB03751B4 ->
  0xB03B7258 three times, then returning) and never advances to the audio init.
  The loop is a wait/poll in the pre-audio main; the condition to exit it is the
  missing piece. Next: identify what 0xB03751B4 / 0xB03B7258 poll (a device
  ready bit, a queue, or a flag) so the main can proceed.

### Root cause: 0037 main loops in pre-audio init, flag never set
- The 0037 main (T2) loops in 0xB0375220..0xB0375318: it reads [A1GbP+0x7974]
  (0), calls 0xB0379xxx (via 0xc3a5c -> 0xB0438CA8, a queue/timer init that
  itself loops on `CMP D0.6,#0; BNE`), stores the result to [A1GbP+0x7974],
  then branches to 0xB0375254 and continues. The flag [A1GbP+0x7974] stays 0.
- T2 never reaches 0xB0375340 (audio/device init) or audioInitialise
  (0xB041508C) even at 10M insns. The main is waiting for a condition that
  never becomes true (the pre-audio init/queue/timer does not complete).
- This is the true boot blocker: not a missing FSB message, but a pre-audio
  init (queue/timer at 0xB0438CA8 / flag [A1GbP+0x7974]) that never completes
  in the emulator. Next: model whatever 0xB0438CA8 waits on (likely a timer
  tick or a device-ready event) so [A1GbP+0x7974] is set and the main proceeds
  to audioInitialise.

### Final: T2 never reaches audio init even at 50M insns
- 0xB0375340 (audio/device init) and audioInitialise (0xB041508C) are never
  hit even at 50M instructions; thread_create/KRN_initTask are never called.
- T2's last PCs are in the kernel code/queue/timer region (0x800329xx); T2 is
  running the MEOS kernel (scheduler/timer), not halted.
- The 0037 main (T2) completes the driver init, then T2 goes into the kernel
  loop and never returns to the application main to run the audio init. The
  0037 firmware's main flow differs from 0286 (main 0xB040B258 / boot_mode_init
  / audioInitialise are never executed).
- This is the boot blocker: the 0037 application main is not reached after the
  driver init; the kernel runs but no application/audio task is created. Next:
  find the 0037 application entry (the T2 main after driver init) and why it
  does not proceed to audio init — likely a missing device/event that the
  pre-audio init waits on, or a different main entry for 0037.

### T2 is the only application thread; it enters the kernel loop after driver init
- Only T2 executes the 0037 entry (0xB0375008 at insn 74); T0/T1/T3 do not.
- T2: 0xB037504C -> 0x8001A8D8 (libc start) -> kernel init -> driver init
  (SCB+FSB attach) -> then T2 stays in the kernel loop (0x800329xx) and never
  returns to an application main. thread_create is never called, so no audio
  task exists; audioInitialise (0xB041508C) and main 0xB040B258 are never run.
- The 0037 application main is not reached after driver init: T2 is effectively
  the kernel thread, and the 0037 firmware does not create the application/audio
  task in this path. This is the boot blocker.
- Next: determine the 0037 application entry (the task the kernel should create
  after driver init) and what it waits on; likely the kernel is waiting for a
  device/event before creating the application task, or the 0037 main entry
  differs from 0286 and must be located in the 0037 image.

### __libc_start runs on T0; main 0037 (0xB0375070) never reached
- 0x8001A8D8 (__libc_start) runs on T0 (insn 27), then init thunk 0x8003D2E8
  (T0 insn 447) / 0x8003D2E0 (T0 insn 58). After the init thunks, T0 does not
  return to the 0037 main (0xB0375070, the return address) — it enters the
  kernel. T2 likewise enters the kernel after its init.
- The 0037 main (0xB0375070) and 0286-style main (0xB040B258) are never
  executed; no application/audio task is created (thread_create never called).
- So the 0037 boot reaches the kernel after __libc_start/init thunks but never
  runs the application main. The kernel is not creating the application task.
  Next: find where the 0037 kernel should create the application task (the
  main 0xB0375070) — likely a kernel init that is stuck or a missing device
  event before the task is spawned.

### 0037 main located: FUN_b0375274 (from unpack/ram_0037/functions.tsv)
- The 0037 application main is FUN_b0375274 (636 bytes, in 0xB0375xxx), not the
  0286 main 0xB040B258. It does the pre-audio init (code/timer at 0xB07CCE18,
  name 0xB06C0D7) and then reads [A1GbP+0x7974]; the flag stays 0, so it loops
  in 0xB0375220..0xB0375318 and never reaches the audio init.
- The flag [A1GbP+0x7974] is set by 0xB0379xxx (via 0xc3a5c -> 0xB0438CA8, a
  queue/timer init that does not complete in the emulator).
- The 0037 image has no 0xB040Bxxx/0xB0415xxx functions (the 0286 audio/main
  region does not exist at those addresses); the 0037 layout differs. Use
  unpack/ram_0037/functions.tsv + vs0286.tsv for 0037 function identification.
- Next: model what 0xB0438CA8 (the queue/timer init) waits on so [A1GbP+0x7974]
  is set and FUN_b0375274 proceeds to the audio init.

### Deadlock: [A1GbP+0x7974] never set; 0xB0438CA8 never executed
- 0xB0438CA8 (the queue/timer init that would set [A1GbP+0x7974]) is **never
  executed** in the 0037 boot (0 hits at 5M insns).
- FUN_b0375274 (0037 main) reads [A1GbP+0x7974]; if 0 it branches to 0xB0375254
  and skips the call to 0xB0438CA8 (at 0xB037524c). 0xB0438CA8 is only called
  when [0x7974]!=0 (and [0x7978]!=0). So the flag is never set because the only
  code that sets it is gated on the flag itself: a self-referential deadlock.
- The 0037 boot is stuck because [A1GbP+0x7974] is never set; the init that
  sets it (0xB0438CA8) is never reached. This is the true blocker, not a device
  IRQ. Next: find what should set [0x7974] (another init path, a device event,
  or a different branch in FUN_b0375274) — likely a missing device model that
  would make [0x7974] non-zero via an IRQ/timer.

### T2 blocked in a wait loop inside the 0037 main (0xB03B73D0..0xB03B73E0)
- T2 executes the 0037 main (FUN_b0375274) through 0xB0375318 -> 0xB03751B4 ->
  0xB03B7370 -> ... -> 0xB03B73D0 (insn 151791) -> 0xB03B73E0 (insn 151799),
  then stops; 0xB03B7400+ is never reached even at 8M insns.
- 0xB03B73D0 does `MOV D1Ar1,#-1 ; CALLR 0x817c4` then `CALLR 0x81664` — a
  queue/semaphore wait with timeout -1 (wait forever). T2 is blocked waiting for
  an event that never arrives.
- So the 0037 boot blocker is a wait (0x817c4/0x81664) inside the 0037 main; the
  event/queue it waits on is never posted. This is a device/event model gap, not
  a CPU bug. Next: identify what 0x817c4/0x81664 wait on (queue id at
  [A1GbP+0xA99C] / [A1GbP+0xA9B8]) and which device should post to it.

### T2 completes main 0037 up to 0xB03B73E0, then enters kernel loop
- T2 executes the 0037 main (FUN_b0375274) through 0xB03751B4 -> 0xB03B7370 ->
  ... -> 0xB03B73E0 (insn 151799), then enters the kernel loop (0x800329xx) and
  never returns to the application main; 0xB03B7400+ is never reached.
- The wait functions (0x817c4/0x81664) are veneers to 0x800313D4 (a return
  wrapper), so 0xB03B73D0 does not block; T2 simply returns to the kernel after
  finishing the 0037 main's pre-audio init.
- The 0037 main (FUN_b0375274) does its pre-audio init and returns; the audio
  init (0xB041508C-equivalent) is never called from this path. T2 then idles in
  the kernel. The boot blocker is that the 0037 main returns before the audio
  init; the audio init must be invoked elsewhere (a task the kernel should
  create, or a different main path). Next: find what should call the 0037 audio
  init after FUN_b0375274 returns (thread_create / a timer task / an IRQ).

### Audio init 0037 never called; T2 does not return to 0xB0375070
- Candidate 0037 audio-init functions (0xB0411E7C, 0xB0415F84, 0xB040C594,
  0xB0417A98, 0xB048C304 — score 1.00/0.93 vs 0286 audioInitialise) are never
  executed in the 0037 boot (0 hits at 3M insns).
- FUN_b0375274 (0037 main) completes its pre-audio init and returns, but T2 does
  not return to the return address 0xB0375070 (0 hits); T2 enters the kernel
  loop (0x800329xx) instead.
- So the 0037 audio init is never invoked: the main returns before it, and no
  task/IRQ/timer calls it. The boot blocker is that the 0037 application main
  returns without starting the audio subsystem, and the kernel does not spawn
  the audio task. Next: find the 0037 kernel path that should create/spawn the
  audio task after the main returns (or the missing device event that triggers
  it).

### Final: kernel 0037 never spawns a task; audio init never called
- The kernel loop (0x80032900) is the code/timer handler (GETD/CMP/BEQ, LSR,
  OR); T2 runs it but never calls thread_create (0x800335CC) or KRN_initTask
  (0x8003365C) even at 10M insns. No task is ever created.
- The 0037 main (FUN_b0375274) returns without starting the audio subsystem;
  no task/IRQ/timer invokes the 0037 audio init (0xB0411E7C/0xB0415F84/etc.).
- The 0037 boot is blocked because the application main returns before the audio
  init and the kernel does not spawn the audio task. This is the root cause.
- Next: determine how the 0037 firmware is supposed to start the audio task
  (a different main entry, a kernel init that is missing, or a device event
  that triggers the spawn). The 0037 image's main/audio path differs from 0286
  and must be traced from the 0037 entry (0xB0375000) through the kernel.

### Blackbox device (opt-in, METAEMU_BLACKBOX=1) — insufficient alone
- Added BlackboxDevice (MMIO 0x0209_0000) + MetaCpu::blackbox_unblock() that
  sets [A1GbP+0x7974]/[A1GbP+0x7978] after a 2M settle; wired into run_flash.
- Test (bpblack): with blackbox, 0xB03753D8 (the [0x7974] read in FUN_b0375274)
  and the 0037 audio init candidates (0xB0411E7C/0xB0415F84) are still never
  reached. The main 0037 stops at 0xB03B73E0 (kernel) before reading [0x7974],
  so setting the flag does not help.
- The blackbox must instead inject an event that makes the kernel spawn the audio
  task (or directly invoke the 0037 audio init). Next: extend the blackbox to
  post an event/IRQ or call the audio init entry directly.

### Blackbox direct call (opt-in) — explores audio init, not a full unblock
- Added MetaCpu::blackbox_call(thread, addr): saves T2 context, sets PC=addr with
  return to 0x80020000, runs. Example bbcall/bbcall2.
- Calling 0xB0411E7C -> +465 PCs; 0xB0415F84 -> +2560 PCs (the 0037 audio init
  candidate). T2 returns to the scheduler loop (0x80021ea0) afterwards.
- The audio init alone does not advance the boot to display/UI: total coverage
  stays ~8094 PCs and T2 idles. So the blackbox call is a exploration tool, not
  a full unblock. A real unblock needs the full 0037 audio/app task chain (the
  kernel must spawn the audio task and the display/UI init must run).
- The blackbox (flag set + direct call) is committed as opt-in tooling
  (METAEMU_BLACKBOX=1, bbcall examples); it does not alter normal boot.

## Update 2025-12-10 — 0286 display: wrong transport in the product config (fixed)

The 0286 / TechniSat DigitRadio 580 panel did not appear because the product
layer declared the wrong transport, not because the firmware was stuck.

Evidence (all measured, `run-flash` on `dump/backup 580.bin`):

| Probe | Result |
|-------|--------|
| `METAEMU_WATCH=0x02040000:0x2000` (300M insns) | 0 accesses to `0x02041200`…`0x02041FFF` → the 3-lane front-panel engine is never used |
| writes at `0x02051004` / `0x02058004` | PHP GPIO: flash CS + LCD CS, LCD D/C on bank8 pin10 |
| `METAEMU_TRACE_MMIO` around the display init | the SSD1309 sequence `fd 12 ae d5 a0 a8 3f d3 00 40 d8 04 20 02 a0 c0 da 12 81 ff d9 82 db 34 a4 a6 af` is shifted out through the **SPI1 master `0x02043300`** |

So the firmware programs the panel over SPI1 (GPIO chip select + D/C) and the
`OLED_FP_242` byte signature (`" "…`, `"\x20\x90\x00\x02"` ×3) is a false positive
on this build — it also fires on 0513, which is an SPI SSD1309 board as well.
`hwdetect::display_transport` already preferred the SPI verdict; `hw/autodetect`
did not, and `config/0286.yaml` hard-coded `front_panel 0x02040000`.

Changes:

- `metaemu-core/src/hwdetect.rs`: `PanelTransport` enum + `transport()`, so the
  decision (controller init sequence + SPI ⇒ SPI panel, else `OLED_FP_242` ⇒
  3-lane) exists once; `display_transport()` now formats it.
- `metaemu-core/src/hw/autodetect.rs`: branch on `transport()`. 0286 and 0513
  now autodetect `lcd_panel 0x03FFE000`, 0037/0052 keep `front_panel 0x02040000`.
- `config/0286.yaml`: `front_panel` → `lcd_panel { base: 0x03FFE000 }`.
- `metaemu-cli`: `run-flash`'s loop now calls `lcd_trace()` (it only did so in
  `run-flash-rom`, so `METAEMU_LCD_TRACE` silently produced nothing), and the
  duplicated `executed += 1` in `run-flash-rom` was removed (it doubled the
  instruction counter and skipped every 1M checkpoint).

Result (`run-flash -m 600000000`, `METAEMU_LCD_TRACE=/tmp/frag`):

```text
[LCD] change at insn=1000000  lit_px=0
[LCD] change at insn=80000000 lit_px=83     boot splash (big font)
[LCD] change at insn=81000000 lit_px=450
[LCD] change at insn=82000000 lit_px=732
[LCD] change at insn=282000000 lit_px=1071  first full screen
[LCD] change at insn=284000000 lit_px=649   "Ustawienia internetu" / separator /
                                            "Proszę czekać" / "Trwa łączenie..."
[LCD] change … every 1M insns, 649 ↔ 645    blinking prompt: the UI is alive
```

The framebuffer is plain 1bpp page-major (bit0 = topmost row of the page) and is
**not** rotated or mirrored: the text is upright and left-to-right, drawn with the
proportional GFX font (glyphs 5..7 px wide, 7 rows tall, first text line at y=2).
`METAEMU_LCD_DUMP=out.pgm` writes it as PGM; `lit_px=649` is that screen.

## Update 2025-12-10 (2) — qHD endpoint/max-packet decode (USB stick regression)

`ae7cc0d` moved the EHCI queue-head decoding to a layout that turned out to be
wrong: endpoint number bits 10:7 of dword1 and the packet size in dword2 bits
30:16. With it, the virtual mass-storage stick attached but every Bulk-Only
transfer stalled and the radio reported no USB device:

```text
[EHCI] qh 0xb0075e00 dev2 ep4 OUT len=31 -> STALL   (the 31-byte CBW)
```

The firmware's own qHD for the MSC bulk-out pipe is dword1 `0x80404202`,
dword2 `0x40810800`, i.e. **addr 2 (bits 6:0), endpoint 2 (bits 11:8), full
speed (13:12), DTC, MaxPacketLength 64 (bits 26:16)** and a dword2 that only
carries S/C-mask + hub/port — exactly what Linux' HCD builds
(`info1 |= epnum << 8; info1 |= devaddr; info1 |= maxp << 16`) and what the
spec's §3.6.1 table says. Decoded at bit 7 the endpoint became 4, no model
endpoint matched and `UsbDevice::transfer` answered Stall.

Fixed in `peripherals/usb_ci.rs` (`qh_ep` = bits 11:8, `qh_maxpkt` = dword1
bits 26:16, unit test pinned to `0x80404202`), and the reconstructed driver in
`sdk/frontier-silicon/fs1230/ehci` now writes the same layout (it is what
misled the earlier commit). `METAEMU_TRACE_EHCI` also dumps the first four QH
words when a transfer stalls.

Result on 0037 with `METAEMU_USB_DIR=<dir>`:

```text
[USB-MSC] FAT32 volume: 1 dirs, 1 files, 65600 clusters (2 used), 527906 sectors
[USB-MSC] SCSI 12 / 00 / 1A / 25          INQUIRY, TUR, MODE SENSE, READ CAPACITY
[EHCI] qh 0xb0075e00 dev2 ep2 OUT len=31 -> ok 31    CBW
[EHCI] qh 0xb0075da0 dev2 ep1 IN  len=13 -> ok 13    CSW (status good)
```

The firmware then polls TEST UNIT READY and never issues READ(10): the known
"USB playback stays on Loading" issue from `9c353af`, unrelated to this fix.

## Update 2026-12-20/21 — displays, SDK <= 2.6 boot, 0286 keys

- **Mono panels:** the 0x02041200 3-lane engine is never driven at runtime
  (0286, 0015, 0036, ...); panels go over SPI1. `hwdetect::init_tables()` also
  recognises init sequences kept as rodata tables (ST7565-style on
  0015/0036/...), and `lcd_panel` takes `flags: [st7565|ssd1309|ssd1305|...]`.
  Configs converted: 0015, 0036, 0077, 0100, 0152, 0154, 0328, 0379, 0588,
  0650, 0653 (all but 0328 verified with `METAEMU_PANEL_PBM`). Open: 0092/0097
  (HD44780-like command set, not modelled), 0142/0328 (stop in the ROM stage).
- **Colour TFT:** not on the LCDC. Bit-banged GPIO SPI to an HX8347 (51
  products) or ST7789 (7 products), modelled by
  `peripherals/display/tft_gpio.rs` and the `tft_panel` device; 58 configs
  converted from `display_ctrl`, every one draws a full 320x240 frame.
- **Display code layout:** `peripherals/display/` holds `display_controller`,
  `lcdc`, `st7565`, `oled_panel` and `tft_gpio`.
- **SDK <= 2.6 boot:** soft-float ROM slots serviced (see
  `docs/ROM_API_SLOTS.md`); 0015 V2.6.17 shows the Pinell splash, 0036 its
  "Welcome to Internet Radio" splash.
- **0286 keys:** all 15 ladder keys identified (`sdk/docs/KEYMAP.md`): Play/Pause
  1:0, Stop 2:1, Prev 2:2, Next 2:3, Mode 2:0, Bluetooth 1:5, Info 1:2 (to
  confirm); Eject is on the CD mechanism MCU. USB DFU = Menu + Prev at
  power-on. CD MCU protocol details: `sdk/docs/INPUT_SEARCH.md`.

## Update 2026-12-23 — firmwares stuck on the splash screen

Five independent causes, all in the emulator or in the board configs:

- **Inter-thread channels (`itc_layout`):** the GbP-relative slots of the
  kernel's channel globals move with every kernel build and SDK <= 2.6 cores use
  0x4000_0000 pointers. They are now decoded from the kernel routine that
  allocates a receive handle (0037: 0x80023C74; found in all 144 extracted
  cores). Before, the open reply was dropped and T2 blocked in its first RPC.
- **Colour TFT:** only the boot loader bit-bangs the panel (splash). The core
  drives the same HX8347/ST7789 from the SPI1 master (`Spi1Bus::shift_out`).
  The ST7789 picture is no longer mirrored (MADCTL MY compensates the mounting).
- **AT45 read tail:** image B reads a core tail shorter than 8 bytes by PIO and
  waits for an empty RX FIFO; the slave now returns only the programmed count
  (0058 V2.9.10c).
- **KSZ8851 by DMA:** SDK 2.5/2.6 drivers access SPIM0 (0x02043500) through the
  MDC (peripheral select 0x10D58). The driver probes the chip at boot (first
  command: write GRR, `70 90`) and hangs or jumps to 0 when it is missing, so
  the products that do this are now `fs2026-5-WEF`: 0036 0054 0077 0092 0097
  0099 0106 0115 0125 0142 0150 0152 0154 0284.
- **RSA key generation:** the native bignum routines are also registered at the
  0x4000_0000 alias of the DDR (`METAEMU_HLE_VERIFY=1` on 0015: no mismatch).

`METAEMU_FWLOG=<log_enabled>:<log>` (hex) prints the firmware log of other cores
(0041 V2.10.13c: `8003e9b0:8003f080`).

### Boot flash on SPI port 0 (0203, 0259, 0260, 0289)

Image B reads the boot script of these products through SPIM0 (0x02043500, CS
bank 0 pin 1). The PIO tail of every record came from an empty FIFO (0xFF) and
corrupted the code (`A3011CFF`). `Spi1Master::with_boot_flash` lets the AT45
answer there only while +0x00 holds the boot loader's DMA burst fields (bits
31:24); in the core the port belongs to the KSZ8851 with its own interrupt line,
so no `at45` entry is needed in the board config (sharing the bus made the
SPIM1 interrupt storm on 0203). 0203/0259/0260 now run the core, but their
display transport is still unknown. 0289 still stops with a T2 stack overflow
(0xB2000018).
