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

**Verified empty on the USB-MP3 path (750M-insn run):** `pushed=0`. The
0037 firmware never writes the audser window `0x02003000` in the whole
run, and after decode starts (~540M insns) it issues no MMIO/DMA kick at
all — the META DSP transform kernels are still skipped via `DspSkip`
(`METAEMU_TRACE_DSPKIP=1` shows the exact pattern: `B0090A70` ×1,
`B00906A4` ×2, `B008F780` ×30 with output stride 0x90, `B008F4C0` ×33,
`B0088838` ×12, last hit at insn 540443401, then the Huffman walk spins
without ever completing a frame). So the host routing is complete but
starved: real PCM appears only once the DSP template/buffer kernels
execute (or are HLE-reconstructed). The capture tap itself already
covers both audser MDC TX DMA and, when the class-20 FSB port path is
modelled, the FSB PCM messages.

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

## Per-product reality
- **0037** (Roberts iStream2): DAB/FM radio with real speakers — this is the
  board that should actually produce sound through the serialiser.
- **0286** (DigitRadio 580): the board's audible path is **PT2314 -> STA333**
  on SCB/I2C (no I2S DAC on the board), declared as `audio.output:
  [pt2314, sta333]`. The audser port is never started by this firmware, so no
  audio DMA exists → the capture path stays silent; declaring the block is
  still correct because it is on the die.

## Next steps
1. Implement the skipped DSP transform kernels (template/DLT execution
   or per-kernel HLE): `B0090A70` (IMDCT-class, args
   `[buf, 0x240, 0, 0x1E]`), `B008F780` (DSP-RAM FIR/polyphase, output
   stride 0x90, coeff struct at args[2]), `B00906A4`, `B008F4C0`
   (DSP-buffer copy), `B0088838`. Until a frame completes, the bus stays
   at `pushed=0` (see Status above).
2. Boot 0037 far enough to see the class-38 start (`CTRL |= 0x01`) and the
   first MDC TX start with a non-SPI1 periph select; run with
   `METAEMU_TRACE_MMIO=1` and watch for `[AUDSER] PCM … samples, peak …`.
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