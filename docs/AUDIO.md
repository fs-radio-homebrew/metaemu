# Audio path — findings (0037 / 0286)

Status: **serial audio port modelled; PCM capture implemented at the DMA
layer; the host sink exists in both frontends** — SDL3 live playback in
`metaemu-ui` (`metaemu-ui/src/audio.rs`, F9 test tone / F10 mute) and a
streaming WAV file sink in the headless CLI (`--audio-wav FILE` /
`METAEMU_AUDIO_WAV` on `run-flash` and `run-flash-rom`, samples drained
from the bus every 1M instructions and the header patched at exit). Every
headless run also prints `[AUDIO] bus: pushed=… dropped=…` at exit. The
core side is `metaemu-core/src/audio.rs` (`AudioBus`) and the producer
is `Memory::capture_audio` (see `metaemu-core/src/memory.rs`).

**Verified empty on the USB-MP3 path (750M-insn run):** `pushed=0` — but
no longer because of skipped kernels. Template execution (H9 model, see
below) now runs all DSP kernels for real: in a 750M run with
`METAEMU_DSPKIP_EXCLUDE=b0090a70,b00906a4,b008f780,b008f4c0,b0088838,b008f960,b008fba4`
the decoder calls `B0088838` ×3456, `B008F4C0` ×10368, `B008F780` ×7044,
`B00906A4` ×526, `B0090A70` ×276, reads 227 SCSI READ(10) (was 135 with
kernels skipped, frozen at lba 10554) and then blocks, last kernel entry
at ~611M insns. The remaining gap is downstream of the META-side decode,
on the FSB/MCP return path — now characterised in detail:

- The Huffman granule buffer `0x820036c8` after the kernels holds
  Q31-looking stereo values (`0x3C000000`, `0xDE000000`, …). The GP
  bit-packer on T2 (`B03B2D40`, SETB bit packing with mod-8 counters)
  then packs coded data into the class-20 TX buffers — the
  near-constant `{1,2}` word pattern in `0xB02112F8` is most likely
  *legitimate packed spectral/code data for the MCP* (small quantised
  coefficients), not destroyed PCM.
- No RX lists back from the MCP and no audser MDC TX at all (the
  firmware never writes `0x02003000` in this run). The MCP return is
  expected as FSB *messages* (PIO words on the engine channel data
  register, RX ISR `0xB009A8D8` class-20 / `0xB009B338` class-43).
- **MCP stub (env-gated, default off):** `METAEMU_MCP_STUB=eoc|pcm`
  in `FsbEngine` — on each class-20/43 TX list completion it queues a
  synthetic RX message (header word `type | stream<<8 | len<<16` +
  payload words) on that channel's new `rxq`, sets raw status bit1
  (RX pending — the ISR gates on it via `fsb_chan_status`
  `0x80038390`, which extracts bits `0x32` from +0x0C; `read32 +0x0C`
  now ORs those raw low bits into the synthesized list status) and
  pulses IRQ37/38. The ISR consumes the queued words (frame header by
  direct data-reg read, payload via the drain — see next bullet), but
  decode still blocks at ~611M insns (227 READs, `pushed=0`).
- **TBI dispatch actually works; the drain was the block.** Correction
  of the earlier TBI-wakeup theory: thread0's GbP is `0xB00CD838`
  (not T2's `0xB05B76A8`), so the ISR stats block is at
  `0xB00E1BA8` — and it is nonzero: the MEOS TBI wait
  (`80022808: MOV D0Ar4,TXSTATI`) returns on the routed trigger, the
  generic dispatcher (`8003BB64`, HWSTAT bitmap scan) calls the
  class-20 ISR `0xB009A8D8` with ctx `0xB00CC108` (channel field
  `ctx+336 = 5`, handler table at `ctx+440 = 0x820087c8` DSPRAM
  channel blocks, callback `ctx+12 = 0xB009F2E4`). The real block was
  the RX drain `0x800386AC`: it calls ROM slot `0x268`
  (`0x80002264`, via stub `0x80010268`) with arg1 = ring slot pointer
  (`ctx+0x128+80` base `0xB0271560` + `chan<<5`, 4 slots of 32 B,
  `+88`=4 slots, `+92`=cur, `+104`=4 words max per call) and compares
  the return value against the frame header word (terminator). Our
  identity `_rom_bus_addr` returned the slot *address*, which never
  equals the header, so the drain always exhausted its 4 words and
  returned 0 (stats[+32]) without dispatching. A pure deref
  (`return *p`) crashed the boot and a windowed deref broke channel
  init — other slot-0x268 callers (poll `0x80038628`, table store
  `0xB0376A14`) need the address. **Fix landed:** scoped HLE in
  `cpu.rs` at the drain call site only (`pc==0x80002264 &&
  D1RtP==0x800386fc`): pop one word from the MCP RX queue
  (`FsbEngine::mcp_pop_word`, channel by slot range), store it at
  `*slot`, return it in `D0Re0`. With the stub frame
  `[hdr, payload…, hdr]` the drain now terminates (count=4>3),
  posts the DSPRAM channel counter (`0x8003513C`) and reaches the
  dispatch dequeue loop (`0xB009A3F0` on the `ctx+0x1a0` queue:
  head/tail/count/cap=4/base `0xB02715E0`, 16-byte entries whose
  word0 is a message-struct pointer consumed by handler
  `0xB009F2E4`). ISR stats at 560M with stub: `[+12]`=3 entries,
  `[+24]`=`[+28]`=3 dispatched, `[+32]`/`[+36]`=0. Decode still
  blocks at ~611M insns (227 READs, `pushed=0`): the handler/queue
  consumer semantics (what wakes the decode thread, and the MCP
  IMDCT that turns the packed spectral payloads into PCM) are the
  remaining gap. The granule buffer `0x820036c8` holds saturated
  spectral coefficients (slope ratio ~1.3, repeated `0x80000000`),
  so a direct host-side PCM tap on it is not viable without an IMDCT.
  `METAEMU_TRACE_DRAIN=1` (from `METAEMU_TRACE_DRAIN_FROM`, default
  545M) dumps ISR/drain ABI regs at `0xB009A8D8`/`0x80002264`.
- `METAEMU_TRACE_MDC=1` prints every list node with its periph
  select; `METAEMU_TRACE_DSPKIP=1` now also dumps `d0[8..15]`,
  `d1[8..15]` and `tmpl[0..6]` at kernel entry;
  `METAEMU_TRACE_TRIG=1` logs trigger vectoring/preemption.

### DSP template execution (H9) — what landed

- 64-bit accumulators (`acc` is `i64`); `tmpl_read`/`tmpl_write` resolve
  codes 0..15 to GP regs of the unit and ≥16 to DSPRAM buffer operands.
- `exec_dlt` executes template-usage forms (`DLT/DLZT/DLPT/DT`, bits
  25+1 set, not major 9): fields are `[f0, src1, src2, dst]`; a load-form
  memory operand replaces src2; ACC2 forms take src1 from the
  accumulator (part = instruction dest field & 3); **results never go
  to GP registers** — load forms write the accumulator `dst&3` (DACC
  forms use the instruction part with zero/add/sub modes from bits
  2+7), or DSPRAM when `dst ≥ 16`; store forms write the memory
  operand. GP-destination mappings were tried first and made F4C0
  priming clobber `D0.10`/`D0Ar6` (TXLCOUNT sources), hanging its
  hardware loops for ~103M iterations (TXLDBG-proven); H9 fixed that.
  F780's `T0=[0,9,18,8]` under H9 accumulates `AC0.0 += D?.9 * mem`,
  matching the printed `DLZT MUL AC0.0` form.
- Dual-unit execution (bit 4) in `exec_dlt`, `exec_alu` (incl. XACC
  cross-unit accumulator ops and DACC dest / ACC2 src), `exec_shift`
  and `exec_bitop`; `Enc::MovPort` (`MOVL/MOVB/W/D dest[,pair],RD`)
  pops the read pipeline (MOVLNV's `NV` is the no-valid variant, not a
  condition — exempted from the cond skip); major-9 `MOV` register
  form reads its source from bits 14–18 and executes dual-unit when
  bit 2 is set.
- Template-usage detection excludes major 9 (in `print_dalu` major 9 is
  its own group; bit 1 there is the immediate flag, not template use).

## `audio:` — wiring the board to the host sink

Which device sits between the die's PCM and the speaker is a **board fact**, so
it is a tag in `config/<id>.yaml` (never hard-coded in the emulator):

```yaml
audio:
  output: [pt2314, sta333]   # signal order: PCM -> PT2314 -> STA333 -> speaker
```

| `audio.output` | meaning |
|---|---|
| `audser` (default) | nothing modelled in between: the serialiser feeds the host sink (an external DAC/amplifier) |
| `pt2314` | the PCM passes through the PT2314 model, so its volume / speaker-attenuation / input-gain registers act on the host audio |
| `sta333` | same through the STA333 DDX amplifier model (register file carries no documented volume, so it forwards at unity gain) |
| `[a, b, …]` | the real chain, in order; each stage is applied to the samples in turn |
| `none` | the product has no modelled audio path: captured PCM is discarded |

The resolved path is `crate::audio::AudioPath` — `Bus` (direct),
`Stages(Vec<AudioStage>)` (chip chain) or `Off` — built in `hw::build` and
handed to `Memory::with_audio_path`, so the capture site does not need to know
which chip the board uses. Each `AudioStage` is **shared** between the I2C chip
model (which sets gain/mute from the registers it is written) and the memory
controller (which pushes the captured PCM); `--dump-hw` prints the chain
(`audio   : pt2314 -> sta333`) and boot logs `[HW] audio path: …`.

Per product: **0037** declares `audser` (the iStream2 plays through the I2S
serialiser, the DAC/amplifier is outside the emulator), **0286** declares
`[pt2314, sta333]` (its volume control is in the I2C processor chain).

## Hardware (module datasheets in repo root)
Venice module = Chorus 3 + external **on-board audio DAC** (stereo line out),
plus I2S and S/PDIF pins. So PCM leaves the SoC on an **I2S/S/PDIF serialiser**
fed by **MDC DMA** (`0x02001000`, 16 ch x 0x20, periph select
`(reg & 0x1fffffc) >> 2`). DAC control probably over SCB/I2C.

## The serial audio port (class 38, 0x02003000)
Modelled by `metaemu-core/src/peripherals/audser.rs`, mirroring
`sdk/frontier-silicon/fs1230/audser/src/audser.c`:

| register | meaning |
|---|---|
| `+0x00` CTRL | `0x80` = reset pulse (config), bit0 = enable (start) |
| `+0x08` | CTRL mirror (the driver does `[+8] = [+0]`) |
| `+0x0C` | low byte programmed by config (observed `0x78`) |
| `+0x10` | low nibble programmed by config (observed `5`) |
| `+0x14` | CFG = `cfg_a | cfg_b` (config loops while it is non-zero) |

Logical IRQ 60 (`0x3C`), device class 38. The block is declared once in
`config/fs1230.yaml` (die layer, `{ kind: audser, base: 0x02003000, irq: 60 }`)
because it is silicon; products only use it.

**No data register is modelled.** The samples never go through MMIO: the
firmware hands RAM buffers to two MDC channels of the FSB engine (ctx `+0x170`
TX / `+0x174` RX) and the serialiser consumes them. Which audser register
address the DMA's periph-select word encodes is not observable from the class-38
driver, so `is_audser_select()` accepts **any** select word that decodes into
the audser window `0x02003000..0x02003FFF` (the select encoding drops the top
address bits, so the reverse map restores the `0x02xxxxxx` segment).

## Capture path
`Memory::run_dma` / `run_dma_list` intercept TX (mem→periph) transfers whose
periph-select decodes into the audser window, then:

1. read the buffer from RAM (already done for the transfer),
2. reinterpret the bytes as little-endian interleaved `i16`,
3. `AudioBus::push()` — the SDL sink drains it.

The audio bus lives in `Memory.audio` (`Arc<AudioBus>`) and is the *same*
instance the `audser` peripheral and the IRQ controller hold
(`hw::Ctx::new` creates it, `SystemIrqController::audio()` hands it to the
loader), so no consumer has a stale second bus.

## Software evidence
- Strings: `i2sSendAudio(): [stream-ID = discardStreamId] => dropping buffer`,
  `I2SRecvData(): FSB_TYPE_DATA_PCM stream %u, type %u, channel %u, len %u`,
  `FSDEBUG_COMP_I2S`, `FSDEBUG_COMP_SPDIF`, `SPDIF output: ENABLED/DISABLED`,
  `I2SDmiss`, `pcmFormat.nSamplesPerSec`. 0286 file offsets: 0x315dd4, 0x315e18,
  0x284dbc, 0x2ca2cc.
- Decoded PCM travels as **FSB messages** (`FSB_TYPE_DATA_PCM/LPCM/WPCM/ADPCM`)
  through the "I2S" layer → decoding `FSB_TYPE_DATA_PCM` payloads remains a
  fallback if a core turns out to bypass the MDC TX path.

## Device table 0037 (`0xB05B6AE0`, `{class, inst, desc*}`)
| class | base | notes |
|---|---|---|
| 20 | 0x02017000 | 4 ch, ctl +0x88/+0xA8/+0xC8/+0xE8, IRQ 33 RX / 77 err — FSB/"I2S" port |
| 43 | 0x02019000 | twin of class 20, IRQ 34 |
| 38 | 0x02003000 | **modelled** (see above); two MDC channels, dev IRQ 0x3C |
| 30 | 0x02045000 | unidentified |
| 34 | 0x02047300 | unidentified |
| 4/6 | 0x02047000/0x02047100 | pad/pinmux (0x02047150/0x02047160 OR'd in GPIO setup) |

## 0286 USB-MP3 status (2026-12-18)

Reproduce headless: `METAEMU_PANEL` script (Back from the network wizard,
Menu -> Glowne menu -> Archiwum muzyki -> Odtwarzacz USB -> first file;
keys: Select `ladder:1:1`, Menu `ladder:1:4`, Back `ladder:2:4`, scroll
`v-`/`v+`), `METAEMU_FWLOG=1` for the firmware log (pmsPlay, LocalNextRecv
FSB_TYPE_DATA_MP3, ID3 parse).

- **Fixed: MDRD.** It was a no-op since 7924d34; stale RD entries made the
  Huffman walk `0xB00F11D8..0xB00F1278` (T0) read an old value, run off the
  table and spin forever at 100% ("Trwa ladowanie..." for ever). MDRD #n now
  drains n entries (bits 7..8 + 1). With it the track plays: the time counter
  advances and the live S/PDIF lists run (ch8, periph 0x5c00, 4 buffers of
  2304 words at 0xB0275BD8 + n*0x2400).
- **Open: the PCM is digital silence.** The framer `0xB0101810` only ORs the
  flag bytes; the samples are written by the filter at `0xB012D0AC`
  (templates T0..T5 defined at `0xB012CF98`, `TXMODE=0x1E`: 32H + frac +
  saturate). Its inputs are non-zero but small (`0xFFFF03CE`, 16-bit range)
  against Q31-sized coefficients (`0xFFDA6FA8`), so every 32H product
  `((a*b)<<1)>>32` is ~0x50 and the output rounds to 0. Either the stage
  before it should hand Q31 samples (check the decoder output scaling) or
  the 32H/MUL semantics differ for this form. `METAEMU_TRACE_SPDIF_CAPTURE=1`
  shows raw words / OR mask / [LIVE] descriptors.

## Per-product reality
- **0037** (Roberts iStream2): DAB/FM radio with real speakers — this is the
  board that should actually produce sound through the serialiser.
- **0286** (DigitRadio 580): the board's audible path is **PT2314 -> STA333**
  on SCB/I2C (no I2S DAC on the board), declared as `audio.output:
  [pt2314, sta333]`. The audser port is never started by this firmware, so no
  audio DMA exists → the capture path stays silent; declaring the block is
  still correct because it is on the die.

## Next steps
1. Chase the handler/queue consumer path: the ISR dispatch now runs
   (stats `0xB00E1BA8`: `[+24]`/`[+28]` grow under `METAEMU_MCP_STUB=pcm`),
   dequeuing 16-byte entries from the `ctx+0x1a0` queue (base
   `0xB02715E0`) into handler `0xB009F2E4`, which treats entry word0 as a
   message-struct pointer (reads `[msg+24]`, `[msg+36]`, calls
   `0xB009C158`) and does stream byte accounting on the object at
   `[GbP+0x1491c]`. Work out (a) who enqueues message structs (the drain
   slots at `0xB0271560` are 32-byte TX descriptor nodes — are they also
   the RX message structs, and what should slot word0 contain beyond our
   stub payload?), (b) what event the decode thread waits on to resume
   USB refills (byte counter `[obj+148]` threshold? flag bytes
   `[obj+120]`/`[obj+152]`?), and (c) whether `i2sSendAudio`/audser TX
   starts once the handler accepts frames. The `{1,2}` class-20 payloads
   are most likely legitimate packed coded data (GP bit-packer
   `B03B2D40`), so H9 details are probably *not* the blocker any more.
2. Boot 0037 far enough to see the class-38 start (`CTRL |= 0x01`) and the
   first MDC TX start with a non-SPI1 periph select; run with
   `METAEMU_TRACE_MDC=1` and watch for `[AUDSER] PCM … samples, peak …`.
   (Avoid `METAEMU_TRACE_MMIO=1` for long runs: the ADC polling floods
   the log — it filled /tmp once and panicked the CLI on ENOSPC.)
3. Confirm the sample format from the observed buffer length / rate: the bus
   currently assumes 48 kHz stereo, interleaved `i16` (MP3 USB playback
   is expected at 44.1 kHz — `set_format` must be driven by the audser
   config / FSB PCM header when capture first fires).
4. If a core raises the audser completion IRQ, un-stub `Audser`'s `irq`/`irq_num`
   (kept wired for exactly that).
5. S/PDIF (class 43 at 0x02019000) is still only declared: its window shares
   the GPIO chip-select space at 0x02050000.
6. Find the STA333 volume field (the firmware writes 61 registers); until then
   the stage forwards at unity gain and only the PT2314 volume is applied.