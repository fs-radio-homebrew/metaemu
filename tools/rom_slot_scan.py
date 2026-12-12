#!/usr/bin/env python3
"""Two-pass VA scan: veneers (MOVT #0x8001/JUMP #slot) + calls to veneers or
directly to SRAM slot stubs 0x80010000+slot. Input: /tmp/romva/*.dis"""
import re, json, glob, collections, sys

LINE = re.compile(r'^\s*([0-9a-f]+):\s*([0-9a-f]{8})\s+(.*?)\s*$')
MOVT = re.compile(r'^MOVT\s+(\S+),#0x8001$')
JUMP = re.compile(r'^JUMP\s+(\S+),#0x([0-9a-f]+)$')
CALL = re.compile(r'^(?:CALLR|CALL)\s+\S+,0x([0-9a-f]+)$')
BRANCH = re.compile(r'^(?:B|BR)\s+0x([0-9a-f]+)$')
SWAPPC = re.compile(r'^SWAP\s+PC,(\S+)$')

def parse(path):
    insns = []
    with open(path, errors='replace') as f:
        for line in f:
            m = LINE.match(line)
            if not m: continue
            text = re.sub(r'\s+', ' ', m.group(3)).strip()
            if not text: continue
            insns.append((int(m.group(1),16), text))
    return insns

def is_stub(va):
    return 0x80010000 <= va <= 0x80010314 and (va & 3) == 0

result = {}
for tag in ('ram_0286', 'ram_0037'):
    files = sorted(glob.glob(f'/tmp/romva/{tag}_*.dis'))
    veneers = {}
    allins = []
    for p in files:
        ins = parse(p)
        allins.extend(ins)
        for i in range(len(ins)-1):
            a, t = ins[i]
            mm = MOVT.match(t)
            if not mm: continue
            a2, t2 = ins[i+1]
            if a2 != a + 4: continue
            jm = JUMP.match(t2)
            if jm and jm.group(1) == mm.group(1):
                slot = int(jm.group(2),16)
                if slot <= 0x314: veneers[a] = slot
    calls = collections.Counter()
    sites = collections.defaultdict(list)
    direct = collections.Counter()
    for a, t in allins:
        cm = CALL.match(t) or BRANCH.match(t)
        if not cm: continue
        tgt = int(cm.group(1),16)
        slot = None
        if tgt in veneers: slot = veneers[tgt]
        elif is_stub(tgt): slot = tgt - 0x80010000; direct[slot]+=1
        if slot is not None:
            calls[slot] += 1
            sites[slot].append(a)
    result[tag] = {
        'veneers': {hex(k): v for k,v in sorted(veneers.items())},
        'calls': {hex(k): v for k,v in sorted(calls.items())},
        'direct_stub_calls': {hex(k): v for k,v in sorted(direct.items())},
        'sites_sample': {hex(k): [hex(x) for x in v[:8]] for k,v in sorted(sites.items())},
        'nsites': {hex(k): len(v) for k,v in sorted(sites.items())},
    }
    print(tag, 'insns', len(allins), 'veneers', len(veneers), 'slots called', len(calls), file=sys.stderr)

json.dump(result, open('/tmp/romva_scan.json','w'), indent=1)
slots = set()
for r in result.values(): slots.update(int(k,16) for k in r['calls'])
for s in sorted(slots):
    print("0x%03x  0286=%s  0037=%s" % (s,
        result['ram_0286']['calls'].get(hex(s),'-'),
        result['ram_0037']['calls'].get(hex(s),'-')))
print("total called slots:", len(slots))
