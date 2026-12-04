# Audio path — findings (0037 / 0286)

Status: **audio output hardware not yet identified with certainty**. The host
side is ready (`metaemu-core/src/audio.rs` `AudioBus` + SDL3 `metaemu-ui/src/audio.rs`);
a peripheral only has to call `memory.audio.push(&pcm)`.

## Hardware (module datasheets in repo root)
Venice module = Chorus 3 + external **on-board audio DAC** (stereo line out),
plus I2S and S/PDIF pins. So PCM leaves the SoC on an **I2S/S/PDIF serialiser**
fed by **MDC DMA** (`0x02001000`, 16 ch x 0x20, periph select
`(reg & 0x1fffffc) >> 2`). DAC control probably over SCB/I2C.

## Software evidence
- Strings: `i2sSendAudio(): [stream-ID = discardStreamId] => dropping buffer`,
  `I2SRecvData(): FSB_TYPE_DATA_PCM stream %u, type %u, channel %u, len %u`,
  `FSDEBUG_COMP_I2S`, `FSDEBUG_COMP_SPDIF`, `SPDIF output: ENABLED/DISABLED`,
  `I2SDmiss`, `pcmFormat.nSamplesPerSec`. 0286 file offsets: 0x315dd4, 0x315e18,
  0x284dbc, 0x2ca2cc.
- Decoded PCM travels as **FSB messages** (`FSB_TYPE_DATA_PCM/LPCM/WPCM/ADPCM`)
  through the "I2S" layer → emulating at FSB-message level (decode
  `FSB_TYPE_DATA_PCM` payloads) is an alternative to a register-exact I2S model.

## Device table 0037 (`0xB05B6AE0`, `{class, inst, desc*}`)
| class | base | notes |
|---|---|---|
| 20 | 0x02017000 | 4 ch, ctl +0x88/+0xA8/+0xC8/+0xE8, IRQ 33 RX / 77 err — FSB/"I2S" port |
| 43 | 0x02019000 | twin of class 20, IRQ 34 |
| 38 | 0x02003000 | driver 0xB009CC58: ctrl +0x00 (bit 0x80 reset, bit0 enable), +0x0C low byte, +0x10 low nibble, +0x14 cfg; **two MDC channels** (ctx+0x170 TX / +0x174 RX, flags ctx+4 bit 0x100/0x200), dev IRQ 0x3C. Serial port: I2S or SPI — undecided |
| 30 | 0x02045000 | unidentified |
| 34 | 0x02047300 | unidentified |
| 4/6 | 0x02047000/0x02047100 | pad/pinmux (0x02047150/0x02047160 OR'd in GPIO setup) |

## Dynamic check
`METAEMU_TRACE_MMIO=1` over the 61.4M-instruction image-B boot
(`examples/rundump.rs`): **no access** to 0x02003xxx, 0x02017xxx–0x02019xxx,
0x02045xxx. Audio init happens after the current stall (SCB/I2C port 0, IRQ 5).

## Next steps
1. Unblock boot past SCB/I2C (needed anyway), then rerun the MMIO trace and
   catch the first writes to the blocks above + MDC channel periph-select words.
2. Breakpoint on the class-20/43 TX path and on MDC starts whose periph select
   is not SPI1 (`0x01010CD8`) — that channel is the audio DMA.
3. Implement the peripheral: on MDC TX completion to that select, read the
   buffer from RAM and `memory.audio.push()`; sample rate from the clock/ctrl
   register (or from FSB `pcmFormat`).
