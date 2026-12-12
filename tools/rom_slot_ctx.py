#!/usr/bin/env python3
import re, json, glob, sys
LINE = re.compile(r'^\s*([0-9a-f]+):\s*([0-9a-f]{8})\s+(.*?)\s*$')
def load_tag(tag):
    d = {}
    for p in sorted(glob.glob(f'/tmp/romva/{tag}_*.dis')):
        with open(p, errors='replace') as f:
            for line in f:
                m = LINE.match(line)
                if m: d[int(m.group(1),16)] = re.sub(r'\s+',' ',m.group(3)).strip()
    return d
scan = json.load(open('/tmp/romva_scan.json'))
tags = {t: None for t in ('ram_0286','ram_0037')}
slots = [int(x,16) for x in sys.argv[1:]]
for slot in slots:
    print(f"\n######## SLOT 0x{slot:03x} ########")
    shown = 0
    for tag in ('ram_0286','ram_0037'):
        sites = scan[tag]['sites_sample'].get(hex(slot), [])
        ns = scan[tag]['nsites'].get(hex(slot), 0)
        if not sites: continue
        print(f"-- {tag} nsites={ns}")
        if tags[tag] is None: tags[tag] = load_tag(tag)
        d = tags[tag]
        for s in sites[:2]:
            site = int(s,16)
            print(f"  @{site:#010x}:")
            for a in range(site-0x28, site+0x18, 4):
                t = d.get(a,'?')
                mark = ' <==' if a==site else ''
                print(f"    {a:#010x}: {t}{mark}")
            shown += 1
