# FSB — Frontier Streaming Bus (class-20/43 message ports)

The MEOS boot on the 0037 core settles into the normal idle waiting for
**device data**, not a bare interrupt (see `irqprobe`/`irqdrive` in
`metaemu-core/examples/`). The device the blocked task waits for is the
**audio DSP / media co-processor (MCP)**, reached over the **Frontier Streaming
Bus (FSB)** through the on-chip channel/message engine at `0x02001000`.

This file consolidates the identification; the same content lives in
`sdk/docs/FSB.md`.

## How it was identified

The 0037 interrupt handlers are optimised and unnamed. Cross-referencing the
0286 decompile (`unpack/decompile_0286/all_funcs_0286.c`) matches them 1:1 to
functions with intact structure. Context offsets (`+0x150`, `+0x84` = channel
number) are identical, confirming the same driver.

| 0037 (flash) | 0286 (decompile) | role |
|---|---|---|
| `0x80038390` | `FUN_800381e0` | channel status read (`0x0200100C + ch*0x20`) |
| — | `FUN_80037fe0` | channel config (packed fields) |
| `0x800386AC` | RX word reader | reads a data word from `0x02001000 + ch*0x20` |
| — | `FUN_800384fc` | frame parser (accumulates words into a frame) |
| `0xB009A8D8` | 0286 RX ISR | parse frame, dispatch each message to `(*ctx+0xc)` |
| `0xB009B338` | 0286 RX ISR (twin) | same, channel field at `ctx+0x64` |
| `0xB009A7B0` | 0286 error ISR | overflow/error handling |
| — | `FUN_80031a60` | FSB message type -> name (`PTR_s_FSB_TYPE_INVALID_b065d2c0`) |

The message type names (`FSB_TYPE_INVALID`, `FSB_TYPE_DATA_PCM`,
`FSB_TYPE_DATA_MP4`, `FSB_TYPE_CMD_END`, `FSB_TYPE_CMD_FLUSH`,
`FSB_TYPE_CMD_STREAM`, ...) are the same strings seen in RAM
(`I2SRecvData(): FSB_TYPE_DATA_PCM stream %u ...`).

## Channel / message engine (`0x02001000`)

Per-channel block, stride `0x20`, `ch = 0..3` for a port:

| offset | meaning |
|---|---|
| `+0x00` | data word (RX read / TX write) |
| `+0x04` | config / control; status bit `0x10000` (busy/ready) |
| `+0x08` | extra control (width / packing) |
| `+0x0C` | status: `0x20000` = RX data pending, `0x100000`, `0x200000`; value `0x32` = error |

- `FUN_80037fe0` builds the `+0x04`/`+0x00`/`+0x08` config from a descriptor:
  byte width, endianness, stereo/sample fields.
- RX ISR: read `+0x0C` status; if not error, read `+0x00` data word, parse a
  frame with `FUN_800384fc`; for `len >= 4`, process `len-3` messages, each
  dispatched via `(*ctx+0xc)(queue_item)`; then ack by writing `0x20000` (and
  `0x100000`) back through the status path.

## Ports (device table `0xB05B6AE0`, `{class, instance, descriptor*}`)

| class | base | role |
|---|---|---|
| 20 | `0x02017000` | FSB endpoint (META <-> audio DSP/MCP) |
| 43 | `0x02019000` | FSB endpoint (second link; `0x02018000` is the third descriptor) |
| 24 | `0x02000000` | system block: watchdog (`+0x10`=`0xABCD1234`, `+0x14`=`0x4321DCBA`), 2nd-level IRQ enables (`+0x70 + (irq/32)*4`) |
| 11 | `0x02045400 / 0x02043000 / 0x02043700` | SCB (I2C) ports 0/1/2 |
| 44 | `0x02043300` | SPI |
| 23 | `0x02050000` | GPIO |

## Interrupts (IRQ_ATTACH `0x8003BD70`; HW line = logical + 4, routed to thread 0)

| logical | HW line | handler | role |
|---|---|---|---|
| 5 | 9 | `0x8003B0D8` | SCB/I2C port 0 |
| 33 (0x21) | 37 | `0xB009A8D8` | FSB RX, class-20 port (channel at `ctx+0x150`) |
| 34 (0x22) | 38 | `0xB009B338` | FSB RX, class-43 port (channel at `ctx+0x64`) |
| 77 (0x4D) | 81 | `0xB009A7B0` | FSB error/overflow (clears `+0x88/+0xA8/+0xC8/+0xE8`) |

## Why boot is blocked, and the next step

`irqprobe`/`irqdrive` show that pulsing IRQ 9/37/38/81 runs the ISR once and
then plateaus: the status register reads 0, so the ISR treats the interrupt as
spurious and returns without posting the task event. The blocked task is
waiting for a **real FSB message from the audio DSP**.

To unblock faithfully, a device model must push a real FSB frame: write a data
word (and continuation words) to `0x02001000 + ch*0x20`, set RX status
`0x20000` at `+0x0C`, and raise IRQ 37 (or 38). The RX ISR then parses the
frame and dispatches it to the waiting task. Do not synthesise arbitrary data;
build a minimal valid FSB frame (type from the `FSB_TYPE_*` table, length and
payload per `FUN_800384fc`).

## Implementation status (metaemu)

`metaemu-core/src/peripherals.rs` now models the FSB engine:

- `FsbEngine` maps 0x02001000 (16 channels x 0x20). Per channel: data FIFO
  (+0x00 read pops / write captured), config (+0x04, read returns `0x10000`
  ready), ctrl (+0x08), status (+0x0C: `0x20000` RX-pending tracks the FIFO,
  `0x100000/0x200000` sticky, write-1-to-clear), +0x10.
- `FsbEngine::inject(ch, irq, &words)` queues a frame, sets RX-pending and
  raises the external IRQ through the shared `SystemIrqController`.
- The engine is shared via `MetaCpu::fsb`; tools inject frames with
  `metaemu-core/examples/fsbinject.rs`.
- Unit test `fsb_inject_sets_pending_and_raises_irq` in
  `metaemu-core/tests/irq_routing.rs`.

Observed: injecting a frame on a channel runs the RX ISR down its "data" path
(the data word is read, the FIFO drains), but boot does not yet advance — the
specific channel and frame layout a blocked task consumes are not yet known.
Next RE step: determine, from the 0286 frame parser `FUN_800384fc` and the
per-channel stream-descriptor table (ctx+0x50/+0x58/+0x5c/+0x68), the exact
frame a waiting task accepts, and which channel each class-20/43 port opens.

## SPI1 (AT45) via MDC: coda PIO dopo la DMA (2026-12-04)

Per le letture AT45 di imageB il master SPI1 (`0x02043300`) è programmato con il
numero totale di byte (`+0x04` = count−1, es. `0x20D` per un record di 526 B), ma
il canale RX MDC (ch1) trasferisce solo la parte allineata a 8 byte
(ctrl len `0x208` = 520). I byte restanti (6) rimangono nella FIFO RX e il firmware
li legge via PIO (`+0x24` = livello FIFO, `+0x60` = dato). `fsb.rs::dma_complete`
ora conserva `xfer_left − len` byte nella FIFO invece di svuotarla; prima ogni
record perdeva l'ultima word e stage3 veniva caricato corrotto.
