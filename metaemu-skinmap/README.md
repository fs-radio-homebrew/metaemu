# metaemu-skinmap

Small SDL3 tool to map front-panel button functions to button surfaces on a
product photo and save the `skin:` section into a product's `config/<id>.yaml`.

## Build & run

```bash
cd metaemu
# existing config, load skin from its skin: section, edit, save back
cargo run -p metaemu-skinmap -- skin/0286.png --map config/0286.yaml

# positional: image + config file (overrides default config/<stem>.yaml)
cargo run -p metaemu-skinmap -- skin/0037.png config/0037.yaml

# defaults to config/<id>.yaml from the image stem
cargo run -p metaemu-skinmap -- skin/0286.png
```

The tool loads the `skin:` section from the config YAML (if present), lets you
edit the display rectangle, button shapes, rotaries and LEDs on the product
photo, then splices an updated `skin:` block back into the same file while
preserving all other content and comments.

## Controls

| Input | Action |
|-------|--------|
| Palette (click) | Select / Rectangle / Circle / Display / Rotary / LED tool |
| V / R / C / D / O / L | Same tools via keyboard |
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
| Ctrl+S | Save `config/<id>.yaml` (splices skin: section, preserves rest) |
| Esc | Quit |

The side panel has a **tool palette** with drawn **icons** (cursor / rectangle /
circle / monitor / knob / lamp) + labels at the top, an **Assign function**
button, and a clickable surface list. **Hovering** a palette button shows a
tooltip describing the tool. Text is rendered with a built-in 5x7 bitmap font
(no font library). The tool loads an existing `skin:` section on start so
mapping can be refined incrementally. A **help block** at the bottom of the
panel always shows the key bindings
(F = function, K = keycode, Del = delete, Ctrl+S = save, press+drag = resize).

## Config schema

The skin data is the `skin:` section of `config/<id>.yaml`, following the
shared schema in `metaemu-core/src/hw/skin.rs`:

```yaml
skin:
  source_file: 0286.png                # background photo (resolved in skin dirs)
  display_region: { x0: 0.348, y0: 0.177, x1: 0.647, y1: 0.389 }  # OLED rect (0..1)
  buttons:
    - button_id: Power
      keycode: escape
    - button_id: mode
      keycode: ""
      shape: { cx: 250, cy: 372, r: 22 }
      panel: "ladder:1:0"               # optional explicit panel action
  rotary_buttons:
    - label: select-snooze
      cx: 665
      cy: 376
      r: 52
      cw_keycode: pageup
      ccw_keycode: pagedown
      press_keycode: insert
      panel_press: "ladder:1:1"
      panel_encoder: 0
  leds:
    - id: LED
      address: "0x02000004"
      mask: 1
      active_high: true
      color: "#ff2020"
      blink_hz: 2.0
      shape: { cx: 309, cy: 559, r: 6 }
```

`display_region` is normalized (0..1); button/rotary/led shapes are source-image
pixels (rect `{x,y,w,h}` or circle `{cx,cy,r}`). Existing config fields outside
`skin:` and any unmanaged fields inside `buttons[i].extra` / `rotary_buttons[i].extra`
/ `leds[i]` are preserved on save.