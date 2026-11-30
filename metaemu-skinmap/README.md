# metaemu-skinmap

Small SDL3 tool to map front-panel button functions to button surfaces on a
product photo and save the `<nnnn>.json` skin metadata used by
`metaemu-ui --skin <id>`.

## Build & run

```bash
cd metaemu
cargo run -p metaemu-skinmap -- skin/0286.png --map skin/0286.json  # existing map
cargo run -p metaemu-skinmap -- skin/0037.png out.json               # positional map
cargo run -p metaemu-skinmap -- skin/0286.png                        # default <png>.json
```

## Controls

| Input | Action |
|-------|--------|
| Palette (click) | Select / Rectangle / Circle / Display tool |
| V / R / C / D | Same tools via keyboard |
| Left click (Select) | Select surface under cursor (image or list) |
| Right click | Delete surface under cursor |
| Del / Backspace | Delete selected surface |
| Assign button / F | Assign function name to selected surface (Enter confirms) |
| K | Edit keycode name of selected surface (Enter confirms) |
| Press selected + drag | Move the selected surface (cursor changes to move) |
| Shift + drag | Resize the selected surface (rect corner / circle radius) |
| T | Toggle selected surface shape (rectangle ↔ circle) |
| O | Rotary tool: drag a knob (adds a `rotary_buttons` entry) |
| K / W / E (rotary) | Edit press (standby) / CW / CCW keycode |
| Mouse wheel | Scroll the surface list (vertical scrollbar) |
| Ctrl+S | Save `<nnnn>.json` |
| Esc | Quit |

The side panel has a **tool palette** with drawn **icons** (cursor / rectangle /
circle / monitor) + labels at the top, an **Assign function** button, and a
clickable surface list. **Hovering** a palette button shows a tooltip describing
the tool. Text is rendered with a built-in 5x7 bitmap font (no font library).
The tool loads an existing `<nnnn>.json` on start so mapping can be refined.
A **help block** at the bottom of the panel always shows the key bindings
(F = function, K = keycode, Del = delete, Ctrl+S = save, press+drag = resize).

## JSON format

```json
{
  "id": "0286",
  "source_file": "0286.png",
  "display_region": { "x0": 0.348, "y0": 0.177, "x1": 0.647, "y1": 0.389 },
  "buttons": [
    { "button_id": "Power", "keycode": "escape", "shape": { "x": 100, "y": 400, "w": 60, "h": 40 } },
    { "button_id": "EncoderCw", "keycode": "pageup", "shape": { "cx": 650, "cy": 300, "r": 45 } }
  ]
}
```

`display_region` is normalized (0..1); button shapes are image pixels.
Existing files are loaded on start so mapping can be refined incrementally.
**All preexisting data is preserved on save**: buttons without a `shape` (kept
verbatim, not shown on the canvas since they have no position), the original
`display_region` (unless you redraw it), and any other top-level fields such as
`key_mapping` / `rotary_buttons` / `*_keycode`.