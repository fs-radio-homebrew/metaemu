#!/usr/bin/env python3
import re, glob, sys
LINE = re.compile(r'^\s*([0-9a-f]+):\s*([0-9a-f]{8})\s+(.*?)\s*$')
def load_tag(tag):
    d = {}
    for p in sorted(glob.glob(f'/tmp/romva/{tag}_*.dis')):
        with open(p, errors='replace') as f:
            for line in f:
                m = LINE.match(line)
                if m: d[int(m.group(1),16)] = re.sub(r'\s+',' ',m.group(3)).strip()
    return d
tag = sys.argv[1]; lo = int(sys.argv[2],16); hi = int(sys.argv[3],16)
d = load_tag(tag)
for a in range(lo, hi, 4):
    print(f"{a:#010x}: {d.get(a,'?')}")
