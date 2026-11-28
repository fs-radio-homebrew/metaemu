# metaemu - META CPU Emulator for Frontier Silicon FS2026

**Stato:** Boot sperimentale del firmware 0037 dal dump flash; MEOS raggiunge l'attesa di interrupt esterni. Nessun avvio completo né output seriale verificato.
**Data:** 2026-11-28
**Directory:** `/home/eddi/Technisat DigitRadio 580/metaemu/`

---

## Obiettivo

Emulatore per testare firmware homebrew su **Frontier Silicon FS2026-0500 (Venice 6.5 / Chorus 3)** con CPU **Imagination META (metag)**.

Target iniziale: **Core 0037 (Roberts iStream2)** — abbiamo dump flash completo + bootloader + RAM image da `core_loadscript.py`.

---

## Architettura

```
metaemu/
├── Cargo.toml                          # Workspace Rust
├── metaemu-core/                       # CPU core (no dependencies GUI)
│   ├── src/
│   │   ├── cpu.rs                      # META interpreter (4 HW threads)
│   │   ├── memory.rs                   # Memory map + MMIO + RAM loader
│   │   ├── peripherals.rs              # GPIO, Timer, FrontPanel, ChipID, IRQ
│   │   ├── loader.rs                   # create_cpu_0037/0286, load_elf
│   │   └── lib.rs
│   └── Cargo.toml
├── metaemu-ui/                         # SDL3 visual frontend
│   ├── src/
│   │   ├── main.rs                     # App + event loop + render
│   │   ├── oled.rs                     # 128x64 1bpp renderer (CPU-based)
│   │   ├── input.rs                    # Keyboard/mouse → buttons/encoder
│   │   ├── debug.rs                    # Register/disasm/memory overlay
│   │   └── lib.rs
│   └── Cargo.toml
├── metaemu-cli/                        # Headless CLI
│   ├── src/main.rs                     # run0037/run0286/runelf + breakpoints
│   └── Cargo.toml
```

---

## Componenti Implementati

### ✅ metaemu-core

| Modello | Dettagli |
|---------|----------|
| **CPU META** | 4 hardware threads, register files D0/D1 (8 regs each), A0/A1 (8 regs each), PC, SP (A0StP), FP (A0FrP), GbP (A1GbP), TXMASKI, TXENABLE, TXPOLL, TXRPT, flags per unit |
| **Instruction Decode** | Major opcode = bits 31:27. Implementati: Branch family (0x04 B, 0x05 CALL/BL, 0x06 Bcc), MOVT (0x10), MOV reg-reg (0x10xxxxxx), ADD/SUB imm (0x2xxxxxxx), LIMM detection (0x0E,0x14,0x15,0x16,0x18,0x00), GETD/SETD (0x8xxxxxxx), GETA/SETA (0x82xxxxxx), JUMP reg (0x1200xxxx) |
| **LIMM** | Rileva istruzioni con immediate 32-bit nel word successivo (PC+4), salta 8 bytes |
| **Branch displacement** | sign_extend(bit[26:7]) * 4, relativo a PC+4. CALL salva ret in D1R7 (D1RtP) |
| **Condition codes** | EQ, NE, CS/HS, CC/LO, MI, PL, VS, VC, HI, LS, GE, LT, GT, LE (basati su flags D0) |
| **Memory Controller** | BTreeMap regions (base→MemRegion), fast-path Vec per RAM (read32/write32/read8/write8/slice), MMIO callbacks via `Peripheral` trait |
| **RAM Loader** | Carica `map.json` + `VA.bin` da `core_loadscript.py` (60 span per 0037). Supporta permessi rx/rw/ro |
| **ELF Loader** | Stub (API `elf` crate v0.5 diversa da v0.8) — ritorna entry 0xB040B000 |
| **Periferiche MMIO storiche (sostituite dal modello 0037)** | - **GPIO** 0x04820000 (set/clr/read 64 pin)<br>- **Input Status** 0x04800000 (4 linee × 0x1000)<br>- **FrontPanel Serial** 0x02041200 (OLED 3-lane + key readback 7-bit shift)<br>- **Timer** 0x04800800 (per krn_udelay/scheduler)<br>- **ChipID** 0x04830000 (revision 0x20103)<br>- **MEOS ThreadCtrl** 0x04000040<br>- **Scheduler Kick** 0x04000100<br>- **MCP Host Port** 0x02041000 |
| **IRQ Controller** | 64 IRQ, handler registration, pending/enabled bitmask, TXMASKI masking, `pending_interrupt()` restituisce lowest-priority |
| **Stato iniziale attuale** | Vedi Update 2026-11-28: voci EXEC caricate dallo script del core; thread hardware derivati dai segmenti TBI. |

### ✅ metaemu-ui

| Feature | Implementazione |
|---------|-----------------|
| **OLED Display** | 128×64 1bpp column-major (SSD1309-compatible), scaling 1-4x, rendering CPU-based via `Canvas::fill_rect` per run-length (no texture, evita lifetime issues) |
| **Input Mapping** | F1-F5=Preset1-5, M=Menu, I=Info, Backspace=Back, Arrows=Up/Down/Left/Right, Enter/Space=Select, +/-=VolUp/Down, PgUp/PgDn=Encoder CW/CCW, Insert=EncoderPress, Mouse wheel=Encoder, Mouse drag=Encoder |
| **Debug Overlay** | Toggle F12, pannelli F1=Regs, F2=Disasm, F3=Memory, F4=Peripherals. PgUp/PgDn scroll. Mostra: PC, SP, FP, GbP, TXMASKI, TXENABLE, D0/D1/A0/A1 registers, disassembly breve, memory hex+ASCII |
| **Event Loop** | ~60 FPS, instruction budget per frame (target 16 MIPS = 1/10 real-time), single-step (S), pause (SPACE), reset (R) |

### ✅ metaemu-cli

```bash
# Run 0037 core da RAM image
cargo run --bin metaemu-cli -- run0037 --map ../unpack/ram_0037/map.json --max-instr 10000 --dump-regs --step

# Run 0286 core
cargo run --bin metaemu-cli -- run0286 --map ../unpack/ram_0286/map.json --breakpoint 0xB040B258

# Run homebrew ELF
cargo run --bin metaemu-cli -- runelf --elf mio_fw.elf --max-instr 100000
```

Opzioni: `--max-instr N`, `--step` (single-step), `--breakpoint ADDR` (multiplo), `--dump-regs`.

---

## Come Testare Ora

### 1. CLI (funziona subito, no SDL)
```bash
cd /home/eddi/Technisat\ DigitRadio\ 580/metaemu
cargo run --bin metaemu-cli -- run0037 --map ../unpack/ram_0037/map.json --max-instr 1000 --dump-regs
```

Output atteso: esegue prime istruzioni CRT0, stampa registri a ogni step/break.

### 2. UI (richiede SDL3 installato)
```bash
# Installa SDL3 (una volta)
sudo apt-get install libsdl3-dev libsdl3-image-dev  # Ubuntu/Debian
# sudo dnf install SDL3-devel SDL3_image-devel      # Fedora
# sudo pacman -S sdl3 sdl3_image                    # Arch

# Esegui
cargo run --bin metaemu-ui -- ../unpack/ram_0037/map.json 4
```

Controlli: vedi sezione "Controls" stampata all'avvio.

---

## Prossimi Step (Priorità)

| # | Task | Descrizione |
|---|------|-------------|
| **1** | **Controller interrupt di sistema** | Implementare `0x04820000` e instradare gli IRQ esterni ai trigger META. |
| **2** | **Identificare IRQ 9/37/38/81** | Determinare le periferiche e le condizioni che sbloccano i task MEOS. |
| **3** | **UART ROM e console** | Identificare i vettori `0x800102F8/2FC` e visualizzare il testo seriale. |
| **4** | **Boot 0037 end-to-end** | Obiettivo: completare l'avvio e visualizzare messaggi/OLED. |
| **5** | **GDB stub** | Supporto breakpoint/watchpoint per debug META. |
| **6** | **ELF loader** | Implementare il caricamento ELF META (attualmente stub). |

---

## Workflow Firmware Homebrew (Quando Pronto)

```bash
# 1. Scrivi modulo C (es. nuovo driver display)
#    Usa header SDK ricomposto: sdk/src-tree/, sdk/modules/

# 2. Compila per META
~/metag-tc/mtc/bin/metag-unknown-linux-uclibc-gcc -Os -c mio_driver.c -o mio_driver.o

# 3. Linka con crt0 + libc_min del SDK
~/metag-tc/mtc/bin/metag-unknown-linux-uclibc-ld -T sdk/image/ir4.ld \
  crt0.o mio_driver.o libc_min.o libc_posix.o -o mio_fw.elf

# 4. Test in emulatore (stessa mappa memoria, stessi MMIO)
cargo run --bin metaemu-cli -- runelf --elf mio_fw.elf --max-instr 100000
# o con UI:
cargo run --bin metaemu-ui -- mio_fw.elf 4
```

L'emulatore carica il tuo ELF a:
- **CRT0** → 0xB040B000
- **GbP (globals)** → 0xB065DA78
- **Stack** → 0xB0AA5000
- **MMIO identiche** al firmware originale

---

## File Chiave del Progetto Originale (Riferimento)

| File | Uso |
|------|-----|
| `unpack/ram_0037/map.json` + `VA.bin` | RAM image 0037 (59 span, VA reali) |
| `unpack/ram_0286/map.json` + `VA.bin` | RAM image 0286 (60 span) |
| `extra-tools/core_loadscript.py` | Genera RAM image da core.bin |
| `ghidra-metag/data/languages/metag.slaspec` | SLEIGH spec → source of truth per decoder |
| `sdk/tools/toolchain/mtc/metag-unknown-linux-uclibc-objdump` | Disassembler validato |
| `~/metag-tc/mtc/bin/metag-unknown-linux-uclibc-gcc` | Cross-compiler per homebrew |
| `sdk/docs/MEMORY_MAP.md`, `HARDWARE.md`, `IRQ_MAP.md` | MMIO map documentata |
| `sdk/src-tree/kernel/` | MEOS kernel reconstruction (KRN_*) |
| `sdk/modules/oled/` | fp_serial.c, fp_display.c, fp_panel.c (driver OLED isolato) |

---

## Note Tecniche

- **ISA**: Imagination META (metag), 32-bit LE, 4 HW threads, DSP extensions. **NON ARC**.
- **Calling Convention**: Args in D1R1, D0R2, D1R3, D0R4, D1R5, D0R6. Ret in D0R0. Ret addr in D1R7 (D1RtP). SP=A0StP (grows up). FP=A0FrP. GbP=A1GbP.
- **Branch encoding**: Major 0x04/0x05/0x06, disp = sign_ext(bit[26:7])*4, PC-rel to PC+4.
- **LIMM**: Word successivo all'istruzione = immediate 32-bit (implicito in molti opcode).
- **MMIO**: Indirizzi fisici (non rilocati). Accesso via MOVT+ADD o GETD/SETD.
- **Scatter-load**: Core caricato da bootloader flash → stage3 decompress LZO → core load script (60 VA spans). Niente base lineare.

---

## Comandi Utili

```bash
# Build tutto
cd /home/eddi/Technisat\ DigitRadio\ 580/metaemu && cargo build

# Test CLI veloce
cargo run --bin metaemu-cli -- run0037 --map ../unpack/ram_0037/map.json --max-instr 100 --dump-regs

# Disassembla prime istruzioni CRT0 per confronto
~/metag-tc/mtc/bin/metag-unknown-linux-uclibc-objdump -D -b binary -m metag -EL --adjust-vma=0xB040B000 ../unpack/ram_0037/b040b000.bin | head -40

# Vedi map.json
cat ../unpack/ram_0037/map.json | jq '.spans[] | {va: .va, size: .size, name: .name, perms: .perms}'
```

---

**Prossimo step:** emulare il controller interrupt di sistema e identificare gli IRQ esterni.

---

## Update 2026-11-28 — real boot path (supersedes the earlier "boot complete" claims)

Earlier builds reported millions of executed instructions: that was **not** firmware
execution (wrong entry point taken from 0286, invented instruction encodings,
unknown opcodes treated as NOP, auto-mapped memory). All of that was removed.

### Verified
- `flash::lzo1x_decompress`: byte-exact with python-lzo on the 0037 dump
  (3,644,684 bytes) — `tests/lzo_ref.rs`.
- Loader (`loader::create_cpu_from_flash`): does what stage 3 does (HLE): LZO core
  from flash 0x5D750, runs the core load script (2093 LOAD, 377 ZERO), EXEC threads:
  T0 PC=0xB0375000 A0StP=0xB085F000, T1 PC=0xB0097000 A0StP=0xB0282000.
- Decoder (`isa/`): opcode table generated from binutils-2.30 `include/opcode/metag.h`
  (xtask/gen.c + metag_gen.h, adds the COND_INSN flag). Template choice matches
  objdump on all 529,508 words of the 0037 main code — `tests/decode_oracle.rs`.

### Executing (cpu.rs, fields per binutils metag-dis.c)
B/Bcc/BR (TXRPT loop), CALLR, JUMP/CALL, ALU (ADD/SUB/AND/OR/XOR/ADDR/MOV/MOVT/NEG,
S-flags, imm16/imm8-cond/reg/o2r, CPC), CMP/TST, LSL/LSR/ASR, MOV U2U, MOV CT,
SWAP, GET/SET (all modes), GET/SET ext, MGET/MSET, SETcc, MIN/MAX, some bit ops,
cache ops as no-op. Unknown -> stop with PC, word and template name.
Facts from the tables: cond = bits 1..4; CS==LO (C is borrow after SUB);
reading PC yields next instruction (needed for SWAP PC,D1RtP calls).
`ASSUME` comments mark unverified choices (bank sizes, MUL variants, FFB/NORM, etc.).

### Boot ROM (not dumped) — HLE in hle.rs
Firmware uses ROM routines through the RAM vector table 0x80010000 (16 distinct
vectors called directly, + UART API 0x800102F8/2FC per INPUT_SEARCH.md).
Implemented: memset (0x800020A4), udiv (0x80002270), umod (0x80002278),
mod (0x80002274). Others stop with their arguments.

### Current stop
~3.7k instructions: thread 1 reaches `RTH` at 0x8002286C (MEOS context switch).
Needs the META thread interrupt/background model (PCX, TXSTATI, TXMASKI, triggers).

### Next
1. META interrupt/background model (RTH/RTI, PCX, trigger state) — reference:
   Linux arch/metag (v4.16) TBX sources describe the semantics.
2. Identify remaining ROM vectors (0x80010268..0x80010288, 0x0B0, 0x0B8, 0x0F4,
   0x12C, 0x170, 0x180) and the ROM UART write -> serial output on the console.
3. Timer/IRQ peripherals as the firmware starts using them.

---

## Update 2026-11-28 (2) — META thread/trigger model, MEOS kernel running

Source of truth for semantics: Linux v4.16 `arch/metag` (metag_regs.h,
metag_mem.h, tbx/tbipcx.S, tbx/tbictx.S, traps.c, drivers/clocksource/metag_generic.c).
The firmware's own TBI code (0x80022778..) is the same code as tbipcx.S.

### Implemented (cpu.rs)
- Flags live in TXSTATUS (CT.2): C=1 V=2 N=4 Z=8; ISTAT (bit 16) = interrupt level.
- PCX = PC of the other level. RTH toggles level and continues; RTI returns to
  background at PCX and sets PCX to the instruction after RTI.
- Triggers: TXSTAT/TXSTATI write-1-to-clear, TXPOLL/TXPOLLI = status & mask;
  entry on pending TXSTATI&TXMASKI (or BGNDHALT) while in background, IRQENC in
  TXDIVTIME[27:24]. Reading TXSTAT/TXSTATI blocks until a trigger is pending
  (that is how the TBI wait path idles).
- SWITCH: BGNDHALT trap, PC stays on the SWITCH.
- Kick registers T<n>KICK/KICKI (0x04800800 + n*0x1000, +8) with kick counts.
- Memory-mapped CT registers T<n>UCTREG (0x04800000 + n*0x1000 + r*8).
- TXTIMER/TXTIMERI count up 1/us, TIMER trigger on overflow to >= 0; when all
  threads wait, time jumps to the next timer expiry.
- TXENABLE carries the thread number; LOCKn no-op; FFB sets Z; ANDM/ORM/XORM/CMPM.
- Hardware thread of each EXEC entry derived from the image's TBI STACK
  segment (0037: entry 0 -> thread 2, entry 1 -> thread 0).
- `create_cpu_from_flash` loads the LZO core and executes its load script in Rust
  (stage-3 HLE). The bootloader stages themselves are NOT yet emulated as META code.
- Removed invented peripherals (0286 front panel at 0x02041200, "MCP port",
  "UART" at 0x02040000, GPIO, input). Unknown MMIO goes to a generic register
  store (last written value), logged on first access; status overrides marked ASSUME.
- ROM HLE: + __TBICtxSave/Restore (vec 0x284/0x288) for the no-extended-state case.

### Debug aids (env vars)
METAEMU_WATCH=addr[:len],...  log writes; METAEMU_PROFILE=1 hottest PCs;
METAEMU_MMIO_ALL=1 log every unmodelled MMIO access; RUST_LOG=metaemu_core::cpu=debug
shows trigger entries. CLI prints per-thread trigger state and the last 70
instructions of the stopped thread.

### Where it stands
~20M instructions: MEOS starts, tasks run, kicks/context switches work; then
hardware threads 0/2 idle in the TBI wait for external trigger 4+n (system IRQ line).
Firmware enabled/routed system IRQs 9, 37 (0x25), 38 (0x26), 81 (0x51)
(0x04820030/38/40 enable, 0x0482n7xx routing). No ROM UART call yet -> no serial text.

### Test verification (repository-local)
- `cargo test -p metaemu-core` currently has no unconditional test cases: LZO and
  decoder checks skip unless `METAEMU_REF`/`METAEMU_DUMP`/`METAEMU_OD` are supplied.
- Earlier byte-exact LZO (3,644,684 bytes) and 529,508-word decoder checks used
  external references; they are not standalone regression tests in this commit.

### Next
1. System interrupt controller at 0x04820000 (HWSTAT/enable/routing -> TXSTATI bit 4+n).
2. Identify the devices behind IRQ 9/37/38/81 and what the tasks are waiting for.
3. ROM UART vectors (0x800102F8/2FC) -> console output when the firmware logs.
