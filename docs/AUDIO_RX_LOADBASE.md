# FSB RX path — live load-base correction + message-ring contract

Status: session addendum to `docs/AUDIO.md`. Reproduces the 0286 audio run and
re-anchors the "0xB009…" RX addresses that `docs/AUDIO.md`/`FSB.md` were using.

## How to reproduce the decode run

The radio's normal (image B) firmware — where the USB-MP3 decode + FSB RX path
live — needs the **`run-flash`** sub-command, **not** `run-flash-rom`:

```
env METAEMU_USB_DIR=usb METAEMU_MCP_STUB=pcm \
  ./target/release/metaemu-cli run-flash -f "backup 580.bin" -m 610000000
```

`run-flash-rom` forces the **image A (DFU recovery)** boot (`create_cpu_from_flash_lle_rom`
→ image_a=true); that image spins forever in the DFU stub at `0xE0011F0C` and never
loads the core, so the DDR stays zero and the decode path is never entered.
`run-flash` (image B, `boot_image_a_from_env`) is the one that reaches the MEOS
core / MCP path. (Roughly 7 M insns/s → a 610 M run is ~90 s.)

## The 0xB009… RX addresses are a stale load base

With image B running and the code resident, the *actual* class-20/43 FSB code is
**not** at `0xB008/0xB009`. That region of DDR is either zero or sparse data
(small-integer tables), while the dense code lives at `0xB00E7000…0xB0120000`
and the channel driver in synchronous SRAM `0x8001_0000…0x8005_0000`.

Concretely (confirmed by disassembling the resident bytes):

| role | `docs/AUDIO.md` said | **real (live) address** |
|---|---|---|
| class-20 RX ISR  | `0xB009A8D8` | **`0xB00FBFE4`** (IRQ 0x23) |
| class-43 RX ISR  | `0xB009B338` | **`0xB00FCDB8`** (IRQ 0x24) |
| error RX ISR     | `0xB009A7B0` | **`0xB00FCC90`** / `0xB00FBF20` |
| port init        | —            | **`0xB00FB04C`** / `0xB00FB004` |
| frame parser     | `0x800384FC` | `0x800384FC` (real, SRAM) |
| ring dequeuer    | `0xB009A3F0` | **`0xB00FBC88`** |
| ring enqueuer    | —            | **`0xB00FBCE8`** |
| channel status   | `0x80038390` | `0x800381E0` (real, SRAM) |

The Ghidra decompile `unpack/decompile_0286/all_funcs_0286.c` is authoritative at
these addresses (FUN_b00fbfe4, FUN_b00fcdb8, FUN_800384fc, FUN_800381e0, …) because
Ghidra imported the segments at their validated load bases. Every "B009…" label in
the RX story should be read off the decompile at the real address instead of
ground-truthed from arbitrary bytes.

### The trace gate in `cpu.rs` is checking a dead address

`METAEMU_TRACE_DRAIN` gates on `pc == 0x8000_2264 || pc == 0xB009_A8D8`. The ISR
really runs at `0xB00FBFE4`, so the `0xB009A8D8` arm **never fires** — in a 610 M
run all 400 trace entries were the `0x8000_2264` slot-0x268 arm. Either change the
gate to `0xB00FBFE4` / `0xB00FCDB8`, or accept that the ISR side is invisible.
(Note: `0x8000_2264` is ROM slot 0x268 — that is real and is the word reader, below.)

## The RX message-ring contract (from the live ISR `0xB00FBFE4`)

The ISR flow, matching the decompile `FUN_b00fbfe4`:

1. `D0.6 = FUN_800381e0(ch)` ($0x800381e0, status & 0x32); stats `GgP+0x6668`.
2. If RX pending (`status & 0x02`): read the first data word from the channel
   (`ch*0x20 + 0x2001000` area), then call the **frame parser** `FUN_800384fc`
   (0x800384FC) which drains further words via **ROM slot 0x268**
   (`EXT_FUN_80002264` — this is the call the emulator intercepts at
   `pc==0x80002264`), stopping when a word equals the header (terminator).
3. For each message (`count = nwords − 2` when `nwords ≥ 4`):
   - `FUN_800382e8(ctx+0x5c)` (ack/ready),
   - **dequeue** via `0xB00FBC88` → returns `node = [ring+16] + head*16`
     (16-byte ring node; queue head/count at `[ring]`, `[ring+8]`, base at
     `[ring+16]`),
   - `EXT_SLOT(node[1], node[2]<<2)` (0x80002268),
   - `if (ctx->cb) ctx->cb(node[0])` — **the handler receives `node[0]`**.

So each **16-byte ring node**: `word0` = message-struct pointer (handed to the
handler), `word1`/`word2` → ROM slot 0x268, `word3` unused by the ISR. The
enqueuer is `0xB00FBCE8` (called from `0xB00FC4B4`/`0xB00FD4B8`, the TX/streaming
writer): it stores `node[0..3]` = `(D0Ar2,D1Ar3,D0Ar4,D1Ar5)`.

### Answer to AUDIO.md next-step (a)

The drain slots at `0xB0271560` are the 32-byte channel-descriptor ring, **not**
the RX message ring. The RX message ring the ISR dequeues from is at
`ctx+0xd4 → +16` base `0xB02715E0` and holds **16-byte** nodes. `word0` must be a
pointer to a valid FSB message struct, not the raw frame word:

- the handler dereferences `node[0]` (a struct whose byte `+24`/`+36` carry
  length/type/payload info),
- so the current `METAEMU_MCP_STUB` synthetic frame (which leaves `word0` = a
  small header value like `0x14…`) makes the handler read a near-null/garbage
  pointer, which is exactly why dispatch runs but decode stays blocked and
  `pushed=0`.

To unblock, the stub should allocate a message struct in RAM and set
`node[0]` to it — i.e. mimic the TX writer (`0xB00FB4C4` enqueue). The
`fsb_msg_hdr_t` layout in `sdk/frontier-silicon/fs1230/fsb/include/fsb.h`
(+0x14 data, +0x23 stream, +0x24 len, +0x26 type, +0x28 refcnt) is the field
guide: byte +36 = 0x24 = payload length (what the handler's `[msg+36]` read is),
byte +37 = type. Decode is gated on the byte accounting at `[obj+148]` /
flags `[obj+120]`/`[obj+152]` — those only advance once the handler accepts a
real DATA_PCM/stream message and returns progress > 0.

## Live slot-0x268 per-site profile (image B, MCP_STUB=pcm)

A partitioned `METAEMU_TRACE_DRAIN` (in `cpu.rs`, site counters) shows what the
slot-0x268 calls really are at runtime. From `METAEMU_TRACE_DRAIN_FROM=400M` to
610M in a `run-flash` run:

| site (rtP / pc) | kind | count @ 4096 hits |
|---|---|---|
| 0x800384c4 | descriptor/table-store (wants ADDR — identity correct) | 3192 |
| 0x80038694 | `FUN_8003865c` TX word writer (value → channel data reg) | 446 |
| 0x80038744 + misc | other word/addr callers | 459 |
| 0x8003854c | frame-parser `FUN_800384fc` word reader | **0** |
| 0x800386fc | the drain site the old stub intercepted | **0** |
| 0xB00FBFE4 / 0xB00FCDB8 | class-20/43 RX ISRs | **0** |

So in a reproducible image-B run the RX ISRs **never fire** — the frame parser
never runs and the decode/USB path is never entered (no SCSI READs, `pushed=0`).
Until the ISR + frame parser actually dispatch, there is nothing for a
message-struct stub to feed. The blocker for validating any `node[0]`-pointer
stub change is therefore *reproducing decode start* (USB playback engaged), not
the ring layout.

## Stub / next-step recommendation (validating it still needs a live dispatch)

The cleanest correct shape for `METAEMU_MCP_STUB` once the RX path fires:

1. Serve the **frame-parser word read** — slot 0x268 at `rtP == 0x8003854c`
   (inside `FUN_800384fc`) — from the MCP `rxq` (pure value return, no slot
   store), so the parser sees our `[hdr, payload…, hdr]` frame and terminates
   with a real count. Extend `mcp_pop_word` to pick the channel from the frame
   buffer context (`ctx+0x50`) rather than the ring-slot range.
2. Have the stub *allocate* a real message struct in RAM and make the ring
   dequeued `node[0]` point to it (mimic the enqueuer `0xB00FBCE8` / its callers
   `0xB00FC4B4`, `0xB00FD4B8`). The handler dereferences `node[0]` and reads byte
   +24/+36 (per `fsb_msg_hdr_t`: 0x24 = payload length, 0x26 = type).
3. Only then does the handler's byte accounting (`[obj+148]`, flags
   `[obj+120]`/`[obj+152]`) advance and let the decode thread resume USB refills.

## 0037 / Roberts — USB MP3 playback repro (readback, no sound) + ROM slot 0x160

On the **0037** (Roberts iStream2) you can get real MP3 playback engaged via the
front panel: boot image B (`run-flash`), attach `METAEMU_USB_DIR=usb`, and inject
a menu navigation (encoder ch100 step -1 + select = ladder ch1 index 3 on 0037):

```
METAEMU_KEYS="110000000:100:-1,...,115000000:11:3,..." \
  metaemu-cli run-flash -f "Roberts istream2 at45db 528 22nov24.BIN"
```

This mounts the stick (USB-MSC INQUIRY/TEST-READY/READ-CAP) and starts reading
the MP3: **17 × SCSI READ(28)** (512–2048 B) issuing right after the keys, then
it **stalls**. `pushed=0`, audser (0x02003000) stays all-zero, and the class-20/43
RX ISRs (0xB00FBFE4/0xB00FCDB8) + the frame parser word-read never run — exactly
the readback/no-sound state you see in the UI.

**Root cause found: ROM slot 0x160.** With `METAEMU_ROM_UNIMPL_RET0=1` the only
unhandled slot is **0x160** (entry `0x8000215C`), called from T0 at **0xB00A1170**
(the USB-MP3 pipeline, right after the SCSI reads, insn ≈ 131M). The caller
`0xB00A1034` invokes it in a loop (via thunk `0xB00CADC8`) to push decoded chunks:

```
D1Ar1 = [sp-8] ; D0Ar2 = [sp-32] ; D1Ar3 = D0.5 (even count)
D0Ar4 = [sp-24]; D1Ar5 = A0StP-0x28 ; D1.7 = D0.5<<3
   call slot 0x160
# caller then: remaining -= D1.7 ; buf += D1.7 ; ... loop
```

So it is a **6-argument audio/decoder transfer** (≈`8·count` bytes per chunk),
**not** memcpy — a `memcpy(dst,src,n)` fit made `METAEMU_ROM_UNIMPL_RET0` crash to
PC=0 (wrong copy), confirming the real signature is richer. This is the actual
blocker between "file read" and "PCM out" on the shipped-audio board.

To implement it the exact contract must be recovered (probably from the Frontier
SDK audio/mcp output-drain code, or a matching 0286 call pattern — the ROM
function itself is not present in any core dump). Once slot 0x160 works, the
remaining MCP return / audser start (the 0286 story above) is the same class of
gap.

## Still open

- Recording a live dispatch (ISR b00fbfe4 + frame parser) to validate the stub
  against — needs the decode/USB playback to start in the repro.
- The exact message-struct allocation site + pool (what the handler feeds the
  byte counter with) — next step is the ring *enqueue callers*
  `0xB00FC4B4` / `0xB00FD4B8`, which build the message structs from channel
  descriptor nodes.
- The MCP-side IMDCT remains strictly downstream of a valid RX acceptance.