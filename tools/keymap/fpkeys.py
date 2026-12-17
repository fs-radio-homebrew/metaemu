#!/usr/bin/env python3
"""Extract the front-panel key table {bit, keycode, t_long, t_rep} from a core.bin.
The table sits 16 bytes before the doubled ladder-threshold table."""
import struct, sys, glob, os, re, json

def find_thr(d):
    res = []
    for n in (9, 8, 10, 7, 6, 5, 4, 3):
        L = 2 * n
        pat_hits = []
        for off in range(0, len(d) - 4 * n, 2):
            a = d[off:off + L]
            if a != d[off + L:off + 2 * L]: continue
            v = struct.unpack('<%dH' % n, a)
            if v[0] < 20 or v[-1] > 1023: continue
            if all(v[i] < v[i + 1] for i in range(n - 1)) and v[1] - v[0] > 40:
                pat_hits.append((off, v))
        if pat_hits: return n, pat_hits
    return None, []

def fp_table(d, thr_off, nbits):
    end = thr_off - 16
    ents = []
    p = end - 8
    last = 1 << 30
    while p >= 0:
        b, c, t1, t2 = struct.unpack('<4H', d[p:p + 8])
        if b >= last or b >= nbits: break
        ents.append((b, c, t1, t2)); last = b; p -= 8
    ents.reverse()
    # IR table: walk further back over 8-byte entries with same t1 range
    ir = []
    while p >= 0:
        b, c, t1, t2 = struct.unpack('<4H', d[p:p + 8])
        if b > 0xff or c > 0xff or not (100 <= t2 <= 5000) or not (100 <= t1 <= 10000): break
        ir.append((b, c)); p -= 8
    ir.reverse()
    return ents, ir

def latest(cid):
    c = sorted(glob.glob(os.path.expanduser('~/Technisat DigitRadio 580/unpack/core/%s_*/core.bin' % cid)))
    return c

if __name__ == '__main__':
    out = {}
    for cid in sys.argv[1:]:
        for f in latest(cid):
            d = open(f, 'rb').read()
            n, hits = find_thr(d)
            if not hits:
                print(cid, os.path.basename(os.path.dirname(f)), 'NO LADDER'); continue
            off, v = hits[0]
            ents, ir = fp_table(d, off, 2 * n)
            ver = os.path.basename(os.path.dirname(f))
            out.setdefault(cid, []).append(dict(ver=ver, levels=n, thr=v, off=off, keys=[e[:2] for e in ents], ir=ir, nhits=len(hits)))
            print(cid, ver, 'L=%d off=%#x hits=%d' % (n, off, len(hits)), ' '.join('%d:%#x' % (b, c) for b, c, *_ in ents), '| IR', len(ir))
    json.dump(out, open('/tmp/fpkeys.json', 'w'), indent=1)
