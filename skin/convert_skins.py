#!/usr/bin/env python3
"""Convert the now-obsolete skin/<id>.json skin maps into the `skin:` YAML
section appended to config/<id>.yaml.

Drops the legacy fields the emulator never read (key_mapping, encoder_*_keycode,
mute_keycode, dimensions, normalized_size, pixel_mode, type, description, ...)
and maps buttons / rotary_buttons / leds / display_region to the shared schema
in metaemu-core/src/hw/skin.rs (SkinYaml in metaemu-skinmap).

Usage: python3 convert_skins.py <id> [<id> ...]   (default: 0020 0027 0037 0286)
"""
import json, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent  # metaemu/skin
SKIN = HERE
CONFIG = HERE.parent / "config"

def shape(o):
    if not isinstance(o, dict):
        return None
    # rect or circle, keep only numbers
    out = {}
    for k in ("x","y","w","h","cx","cy","r"):
        if k in o:
            v = o[k]
            if isinstance(v,(int,float)):
                out[k] = v
    return out or None

def build(sd):
    lines = []
    lines.append(f"skin:")
    lines.append(f"  source_file: {sd['source_file']}")
    dr = sd.get("display_region")
    if isinstance(dr, dict) and all(k in dr for k in ("x0","y0","x1","y1")):
        lines.append(f"  display_region: {{ x0: {dr['x0']!r}, y0: {dr['y0']!r}, x1: {dr['x1']!r}, y1: {dr['y1']!r} }}")
    # buttons
    btns = [b for b in sd.get("buttons", []) ]
    if btns:
        lines.append("  buttons:")
        for b in btns:
            shp = shape(b.get("shape"))
            lines.append(f"    - button_id: {b.get('button_id','')}")
            lines.append(f"      keycode: {b.get('keycode','')!r}")
            if shp:
                items = ", ".join(f"{k}: {v}" for k,v in shp.items())
                lines.append(f"      shape: {{ {items} }}")
    # rotary_buttons
    rot = sd.get("rotary_buttons", [])
    if rot:
        lines.append("  rotary_buttons:")
        for r in rot:
            lines.append(f"    - label: {r.get('label','')}")
            for k in ("cx","cy","r"):
                if k in r:
                    lines.append(f"      {k}: {r[k]}")
            for k in ("cw_keycode","ccw_keycode","press_keycode"):
                if r.get(k):
                    lines.append(f"      {k}: {r[k]!r}")
            # preserve panel_encoder / panel_press that the UI reads
            for k in ("panel_encoder","panel_press"):
                if k in r and r[k] not in (None,""):
                    lines.append(f"      {k}: {r[k]!r}")
    # leds
    leds = sd.get("leds", [])
    if leds:
        lines.append("  leds:")
        for l in leds:
            shp = shape(l.get("shape"))
            if not shp:
                continue
            lines.append(f"    - id: {l.get('id') or 'LED'!r}")
            addr = l.get("address")
            lines.append(f"      address: {addr!r}")
            for k in ("mask","active_high","color","blink_hz"):
                if k in l and l[k] not in (None,""):
                    lines.append(f"      {k}: {l[k]!r}")
            items = ", ".join(f"{k}: {v}" for k,v in shp.items())
            lines.append(f"      shape: {{ {items} }}")
    return "\n".join(lines) + "\n"

def main(ids):
    for i in ids:
        jf = SKIN / f"{i}.json"
        if not jf.exists():
            print(f"[skip] {jf} not found")
            continue
        sd = json.loads(jf.read_text())
        block = build(sd)
        cf = CONFIG / f"{i}.yaml"
        if not cf.exists():
            print(f"[skip] {cf} not found")
            continue
        text = cf.read_text()
        # remove any existing top-level skin: block (defensive)
        import re
        pre = re.split(r'^skin:\s*\n', text, flags=re.MULTILINE)[0].rstrip() + "\n"
        # actually skin is at end; just take everything before a line starting with skin:
        pre = text.split("\nskin:")[0].rstrip() + "\n"
        out = pre + "\n" + block
        cf.write_text(out)
        print(f"[ok] {cf} updated with skin: section from {jf.name}")

if __name__ == "__main__":
    ids = sys.argv[1:] or ["0020","0027","0037","0286"]
    main(ids)