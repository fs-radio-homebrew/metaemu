#!/usr/bin/env python3
"""Write the firmware front-panel ladder table into config/<id>.yaml.

Source: the static {bit, keycode, t_long, t_rep} table that precedes the doubled
ladder-threshold table in every core.bin (see sdk/docs/KEYMAP.md §5b).
  ladder:<ch>:<idx>  with  bit = idx + L*(ch-1)  (L = threshold count)

Only key codes whose meaning is established across products are applied:
  0x00 Menu, 0x01 Select, 0x03 Back           (0037 + 0286 verified, all tables)
  0x02 Standby (knob press)                   (inferred: 15:2/16:1 pairs on
                                               two-knob radios, 0286 bit 2)
  0x0d Alarm, 0x0f Mode                       (0037 verified; applied only when
                                               the core has the code)
Everything else is listed in the comment block above `skin:` for later
confirmation. Existing `panel:` values are kept unless --force.
"""
import sys, os, re, glob, subprocess
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from fpkeys import find_thr, fp_table

ROOT = os.path.abspath(os.path.join(HERE, '..', '..', '..'))
CFG = os.path.join(ROOT, 'metaemu', 'config')
NAMES = {0x00: 'Menu', 0x01: 'Select', 0x02: 'Standby', 0x03: 'Back', 0x0d: 'Alarm', 0x0f: 'Mode'}
BTN = {  # skin button_id (lower) -> code
    'menu': 0x00, 'back': 0x03, 'alarm': 0x0d, 'mode': 0x0f, 'select': 0x01, 'power': 0x02,
}

FAM_0286 = {0x34,1,2,0x26,0,0x12,0xd,0x10,0x3c,0x2b,0x29,0x2a,3,0x16,0xb}

def vkey(p):
    return [int(x) if x.isdigit() else x for x in re.split(r'(\d+)', p)]

def latest_core(cid):
    c = sorted(glob.glob(os.path.join(ROOT, 'unpack', 'core', cid + '_*', 'core.bin')), key=vkey)
    return c[-1] if c else None

def table(cid):
    cs = sorted(glob.glob(os.path.join(ROOT, 'unpack', 'core', cid + '_*', 'core.bin')), key=vkey)
    for f in reversed(cs):
        d = open(f, 'rb').read()
        n, hits = find_thr(d)
        if hits: break
    else:
        return None
    off, thr = hits[0]
    ents, _ = fp_table(d, off, 2 * n)
    return dict(ver=os.path.basename(os.path.dirname(f)), L=n, thr=thr, off=off,
                keys=[(b, c) for b, c, *_ in ents])

def lad(b, L):
    return 'ladder:%d:%d' % (b // L + 1, b % L)

def process(cid, force=False):
    path = os.path.join(CFG, cid + '.yaml')
    t = table(cid)
    if t is None:
        print(cid, 'no table'); return
    lines = open(path).read().split('\n')
    try: si = lines.index('skin:')
    except ValueError:
        print(cid, 'no skin'); return
    L = t['L']
    btn = dict(BTN)
    names = dict(NAMES)
    if {c for _, c in t['keys']} == FAM_0286:
        # TechniSat 0286 enum (0286/0309/0802): Preset/Mode tested on 0286 in metaemu
        btn.update(preset=0x26, mode=0x3c); names.update({0x26: 'Preset (0286)', 0x3c: 'Mode (0286)'})
    code2bit = {}
    for b, c in t['keys']:
        code2bit.setdefault(c, b)
    # comment block
    cm = ['# --- front-panel ladder table (firmware %s, file 0x%X) ---' % (t['ver'], t['off'] - 16 - 8 * len(t['keys'])),
          '# thresholds: %s; ladder:<ch>:<idx>, bit = idx + %d*(ch-1)' % (','.join(map(str, t['thr'])), L)]
    if not t['keys']:
        cm.append('# (no ladder keys in this core: panel keys are not on the AUX ADC)')
    for b, c in t['keys']:
        nm = names.get(c, '?')
        cm.append('#   bit %2d  %-12s code 0x%02X  %s' % (b, lad(b, L), c, nm))
    if L != 9 or t['thr'][0] != 77:
        cm.append('# NOTE: non-standard ladder; metaemu ladder_value() assumes 77,188,..967.')
    # drop old generated / placeholder comments directly above skin:
    j = si
    while j > 0 and lines[j - 1].startswith('#') and (
            'ladder' in lines[j - 1] or lines[j - 1].startswith('#   bit') or 'thresholds:' in lines[j - 1]
            or lines[j - 1].startswith('# NOTE: non-standard') or lines[j - 1].startswith('# (no ladder')):
        j -= 1
    lines[j:si] = cm
    si = j + len(cm)
    # patch buttons / rotaries
    out = lines[:si + 1]
    i = si + 1
    sect = None
    applied = []
    while i < len(lines):
        ln = lines[i]
        if re.match(r'^  (buttons|rotary_buttons|leds):', ln):
            sect = ln.strip()[:-1]
        if sect in ('buttons', 'rotary_buttons') and re.match(r'^    - ', ln):
            k = i + 1
            while k < len(lines) and (re.match(r'^      \S', lines[k]) or re.match(r'^\s{6,}#', lines[k])):
                k += 1
            blk = lines[i:k]
            txt = '\n'.join(blk)
            if sect == 'buttons':
                m = re.search(r'button_id:\s*(\S+)', txt)
                bid = m.group(1).strip('\'"').lower() if m else ''
                has_shape = 'shape:' in txt
                code = btn.get(bid)
                key = 'panel'
                ok = has_shape or bid in ('menu', 'back', 'select')
            else:
                m = re.search(r'label:\s*(\S+)', txt)
                lab = m.group(1).lower() if m else ''
                code = 0x01 if 'select' in lab else (0x02 if 'standby' in lab else None)
                key = 'panel_press'
                ok = True
            if ok and code is not None and code in code2bit:
                val = lad(code2bit[code], L)
                pi = [n for n, l in enumerate(blk) if re.match(r'^      %s:' % key, l)]
                if pi and not force:
                    pass
                elif pi:
                    blk[pi[0]] = '      %s: "%s"' % (key, val)
                else:
                    blk.append('      %s: "%s"' % (key, val))
                applied.append('%s=%s' % (key, val))
            out += blk
            i = k
            continue
        out.append(ln)
        i += 1
    open(path, 'w').write('\n'.join(out))
    print(cid, t['ver'], 'L=%d keys=%d' % (L, len(t['keys'])), ' '.join(applied))

if __name__ == '__main__':
    force = '--force' in sys.argv
    ids = [a for a in sys.argv[1:] if not a.startswith('--')]
    for cid in ids:
        process(cid, force)
