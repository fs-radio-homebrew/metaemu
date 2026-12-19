#!/usr/bin/env python3
"""
flash528_to_bin.py — convert a raw AT45DB "528" flash dump into a plain .bin.

The dump (e.g. "Roberts istream2 at45db 528 22nov24.BIN") is a raw
AT45DB-family NAND/DataFlash image made of 528-byte pages:

    total = num_pages * 528  (+ optional trailing bytes)
    8192 * 528 = 4_325_376   (this dump has 128 extra trailing bytes)

Two facts verified against this specific dump:
  * The 528 bytes of each page are ALL usable data (binary-page mode).
    There is NO 512+16 spare split — the 16 "tail" bytes continue the
    same little-endian 32-bit data as the rest of the page.
  * The only per-record "CRC blocks" are the firmware's own 128-byte
    block-chain records used by the stage-2 loader:

        [0..120]   120-byte payload
        [120..124] u32 next-record AT45 address (0 = end of chain)
        [124..126] u16 flag  (0x0080)
        [126..128] u16 crc16

Modes
-----
  flat   (default) Concatenate the 528-byte page data into a linear image.
                    This is the plain "raw -> bin" (drops trailing bytes).
  chain  Follow the block-chain from --start and emit only the 120-byte
         payloads concatenated, i.e. WITHOUT the 8-byte next/flag/crc
         headers (the "flash CRC blocks").
  lzo    Same as chain, then LZO1X-decompress the result (needs python-lzo).

AT45 addressing used by the firmware (matches metaemu-core/src/flash.rs):
    file_offset = (at45_addr >> 10) * 528 + (at45_addr & 0x3FF)

Usage
-----
  ./flash528_to_bin.py IN.BIN OUT.bin                 # flat (4 MiB)
  ./flash528_to_bin.py IN.BIN out_chain.bin --mode chain --start 0x60000
  ./flash528_to_bin.py IN.BIN out_lzo.bin   --mode lzo  --start 0x60000
  ./flash528_to_bin.py IN.BIN --list                       # chain summary only
"""

import argparse
import sys

PAGE = 528
FLAG_OK = 0x0080


def at45_to_offset(at45_addr: int) -> int:
    return (at45_addr >> 10) * PAGE + (at45_addr & 0x3FF)


def read_at45(data: bytes, at45_addr: int) -> int:
    o = at45_to_offset(at45_addr)
    return data[o] if o < len(data) else 0xFF


def read_at45_u32(data: bytes, at45_addr: int) -> int:
    return (read_at45(data, at45_addr)
            | read_at45(data, at45_addr + 1) << 8
            | read_at45(data, at45_addr + 2) << 16
            | read_at45(data, at45_addr + 3) << 24)


def mode_flat(data: bytes) -> bytes:
    n = len(data) // PAGE
    out = bytearray(n * PAGE)
    for p in range(n):
        out[p * PAGE:(p + 1) * PAGE] = data[p * PAGE:(p + 1) * PAGE]
    return bytes(out)


def follow_chain(data: bytes, start: int, verbose: bool = False):
    """Yield (payload, next_addr, flag, crc) per 128-byte record."""
    addr = start
    seen = set()
    for _ in range(100000):
        if addr in seen:
            if verbose:
                print(f"  chain loop detected at {addr:#x}, stop", file=sys.stderr)
            break
        seen.add(addr)
        o = at45_to_offset(addr)
        if o + 128 > len(data):
            if verbose:
                print(f"  out of bounds at {addr:#x}", file=sys.stderr)
            break
        payload = data[o:o + 120]
        nxt = int.from_bytes(data[o + 120:o + 124], "little")
        flag = int.from_bytes(data[o + 124:o + 126], "little")
        crc = int.from_bytes(data[o + 126:o + 128], "little")
        yield payload, nxt, flag, crc
        if flag != FLAG_OK and verbose:
            print(f"  warn: flag {flag:#06x} != 0x0080 at {addr:#x}", file=sys.stderr)
        if nxt == 0:
            break
        addr = nxt


def mode_chain(data: bytes, start: int, verbose: bool = False) -> bytes:
    out = bytearray()
    n = 0
    for payload, nxt, flag, crc in follow_chain(data, start, verbose):
        out += payload
        n += 1
        if verbose and (n <= 3 or nxt == 0):
            print(f"  blk {n}: flag={flag:#06x} crc={crc:#06x} next={nxt:#x}")
    if verbose:
        print(f"  {n} blocks, {len(out)} payload bytes", file=sys.stderr)
    return bytes(out)


def main() -> int:
    ap = argparse.ArgumentParser(description="Convert raw AT45DB 528 flash dump to .bin")
    ap.add_argument("input", help="raw 528-byte-page flash dump")
    ap.add_argument("output", nargs="?", help="output .bin (omit with --list)")
    ap.add_argument("--mode", choices=["flat", "chain", "lzo"], default="flat",
                    help="flat=linear image (default), chain=strip block headers, lzo=chain+decompress")
    ap.add_argument("--start", default="0x60000",
                    help="chain/lzo start AT45 address (default 0x60000 = page 384)")
    ap.add_argument("--list", action="store_true", help="print chain summary, write nothing")
    ap.add_argument("-v", "--verbose", action="store_true")
    args = ap.parse_args()

    with open(args.input, "rb") as fh:
        data = fh.read()

    n_pages = len(data) // PAGE
    rem = len(data) % PAGE
    print(f"{args.input}: {len(data)} bytes = {n_pages} pages x {PAGE} (+{rem} trailing)",
          file=sys.stderr)

    start = int(args.start, 0)

    if args.list:
        i = 0
        total = 0
        for i, (p, nxt, flag, crc) in enumerate(follow_chain(data, start, True), 1):
            total += len(p)
            if nxt == 0:
                break
        print(f"chain from {start:#x}: {i} blocks, {total} payload bytes", file=sys.stderr)
        return 0

    if args.mode == "flat":
        out = mode_flat(data)
    else:
        out = mode_chain(data, start, args.verbose)
        if args.mode == "lzo":
            try:
                import lzo
            except ImportError:
                print("error: --mode lzo needs python-lzo (pip install python-lzo)", file=sys.stderr)
                return 2
            # Frontier uses raw LZO1X; try new-style header first, then raw.
            try:
                out = lzo.decompress(out)
            except Exception:
                try:
                    out = lzo.decompress(out, False)
                except Exception as e:
                    print(f"error: LZO decompress failed: {e}", file=sys.stderr)
                    return 3

    if not args.output:
        print(f"({len(out)} bytes produced; pass an output path to write)", file=sys.stderr)
        return 0

    with open(args.output, "wb") as fh:
        fh.write(out)
    print(f"wrote {args.output} ({len(out)} bytes)", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())