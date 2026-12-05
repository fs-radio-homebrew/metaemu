//! Skin mode: draw a reference product photo as the window background and
//! overlay the emulated OLED framebuffer on the display area. The display
//! rectangle is expressed as fractions of the source image so it scales with
//! the window.
//!
//! A skin is loaded from its `<id>.json` metadata via `Skin::load_from_json`:
//! the `source_file` field names the background image (resolved relative to the
//! JSON's directory) and `display_region` gives the OLED rectangle.
//!
//! The display rectangle is resolved in this priority order:
//!   1. METAEMU_SKIN_RECT=x0,y0,x1,y1 environment override
//!   2. the `display_region` field of the `<id>.json` file
//!   3. DEFAULT_RECT

use sdl3::image::LoadSurface;
use sdl3::pixels::{Color, PixelFormatEnum};
use sdl3::rect::Rect;
use sdl3::render::{Canvas, FRect};
use sdl3::video::Window;

/// Default display rectangle as fractions (x0, y0, x1, y1) of the skin image.
const DEFAULT_RECT: (f32, f32, f32, f32) = (0.348, 0.177, 0.647, 0.389);

/// Owns the decoded background as RGBA8888 so it can build a texture per frame
/// without holding a borrow on the canvas.
pub struct Skin {
    rgba: Vec<u8>,
    tex_w: u32,
    tex_h: u32,
    /// Display rectangle in source-image pixel coordinates.
    rect: (i32, i32, i32, i32),
    /// LEDs defined by the skin (`leds` array in the JSON).
    pub leds: Vec<LedDef>,
    /// Clickable buttons and knobs.
    pub controls: Vec<SkinControl>,
}

impl Skin {
    /// Load a skin from its JSON metadata file.
    ///
    /// The JSON is the source of truth: its `source_file` field names the
    /// background image (resolved relative to the JSON's own directory) and its
    /// `display_region` gives the OLED rectangle. The METAEMU_SKIN_RECT env var
    /// still overrides `display_region` if set.
    pub fn load_from_json(json_path: &str) -> anyhow::Result<Self> {
        let json_dir = std::path::Path::new(json_path)
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_default();
        let text = std::fs::read_to_string(json_path)
            .map_err(|e| anyhow::anyhow!("cannot read skin metadata {json_path}: {e}"))?;
        let meta: SkinMeta = serde_json::from_str(&text)
            .map_err(|e| anyhow::anyhow!("invalid skin metadata {json_path}: {e}"))?;

        let source_file = meta.source_file.as_deref().ok_or_else(|| {
            anyhow::anyhow!("skin metadata {json_path} has no \"source_file\" field")
        })?;
        let png_path = json_dir.join(source_file);
        let png_str = png_path.to_string_lossy().into_owned();

        let rect = rect_from_meta(&meta);
        let mut skin = Self::load_png(&png_str, rect)?;
        skin.leds = meta.leds.iter().filter_map(|l| match LedDef::from_json(l) {
            Ok(d) => Some(d),
            Err(e) => { eprintln!("[skin] ignoring LED {:?}: {e}", l.id); None }
        }).collect();
        for l in &skin.leds {
            println!("[skin] LED '{}' -> addr {:#010x} mask {:#x}", l.id, l.addr, l.mask);
        }
        for b in &meta.buttons {
            let Some(shape) = b.shape.clone() else { continue };
            let ladder = b.panel.as_deref().and_then(parse_ladder).or_else(|| ladder_for_name(&b.button_id));
            skin.controls.push(SkinControl { id: b.button_id.clone(), keycode: b.keycode.clone(), ladder, encoder: None, shape });
        }
        for r in &meta.rotary_buttons {
            let l = r.label.to_ascii_lowercase();
            let encoder = r.panel_encoder.or(if l.contains("volume") { Some(1) } else { Some(0) });
            let ladder = r.panel_press.as_deref().and_then(parse_ladder).or_else(|| ladder_for_name(&r.label));
            skin.controls.push(SkinControl { id: r.label.clone(), keycode: r.press_keycode.clone().unwrap_or_default(), ladder, encoder,
                shape: LedShape::Circle { cx: r.cx, cy: r.cy, r: r.r } });
        }
        for c in &skin.controls {
            println!("[skin] control '{}' -> ladder {:?} encoder {:?}", c.id, c.ladder, c.encoder);
        }
        Ok(skin)
    }

    /// Decode `png_path` into RGBA8888 and compute the pixel-space display rect.
    fn load_png(png_path: &str, (x0, y0, x1, y1): (f32, f32, f32, f32)) -> anyhow::Result<Self> {
        let surface = sdl3::surface::Surface::from_file(png_path)?;
        let tex_w = surface.width();
        let tex_h = surface.height();
        let surface = surface.convert_format(PixelFormatEnum::RGBA8888.into())?;
        let rgba = unsafe { surface.without_lock() }.map(|b| b.to_vec()).unwrap_or_default();
        let rect = (
            (x0 * tex_w as f32) as i32,
            (y0 * tex_h as f32) as i32,
            ((x1 - x0) * tex_w as f32) as i32,
            ((y1 - y0) * tex_h as f32) as i32,
        );
        Ok(Self { rgba, tex_w, tex_h, rect, leds: Vec::new(), controls: Vec::new() })
    }

    /// Draw the background letterboxed into the canvas, preserving aspect ratio.
    /// Returns the destination rectangle the image was drawn into.
    pub fn draw_background(&self, canvas: &mut Canvas<Window>, win_w: u32, win_h: u32) -> anyhow::Result<Rect> {
        let scale = (win_w as f32 / self.tex_w as f32).min(win_h as f32 / self.tex_h as f32);
        let dw = (self.tex_w as f32 * scale) as u32;
        let dh = (self.tex_h as f32 * scale) as u32;
        let dx = (win_w.saturating_sub(dw) / 2) as i32;
        let dy = (win_h.saturating_sub(dh) / 2) as i32;
        let dst = Rect::new(dx, dy, dw, dh);

        let mut data = self.rgba.clone();
        let surface = sdl3::surface::Surface::from_data(
            &mut data, self.tex_w, self.tex_h, self.tex_w * 4, PixelFormatEnum::RGBA8888.into())?;
        let creator = canvas.texture_creator();
        let texture = creator.create_texture_from_surface(&surface)?;
        canvas.copy(&texture, None, Some(FRect::new(dx as f32, dy as f32, dw as f32, dh as f32)))?;
        Ok(dst)
    }

    /// Draw every LED that is currently lit. `lit[i]` is the state of `self.leds[i]`.
    /// LED shapes are in source-image pixels and are mapped into `bg`.
    pub fn draw_leds(&self, canvas: &mut Canvas<Window>, bg: Rect, lit: &[bool]) -> anyhow::Result<()> {
        let sx = bg.width() as f32 / self.tex_w as f32;
        let sy = bg.height() as f32 / self.tex_h as f32;
        canvas.set_blend_mode(sdl3::render::BlendMode::Blend);
        for (led, &on) in self.leds.iter().zip(lit) {
            if !on {
                continue;
            }
            let (r, g, b) = led.color;
            let cx = bg.x() as f32 + led.cx * sx;
            let cy = bg.y() as f32 + led.cy * sy;
            let rx = (led.rx * sx).max(1.0);
            let ry = (led.ry * sy).max(1.0);
            // Soft halo, then the solid lamp.
            fill_ellipse(canvas, cx, cy, rx * 2.0, ry * 2.0, Color::RGBA(r, g, b, 60))?;
            fill_ellipse(canvas, cx, cy, rx * 1.4, ry * 1.4, Color::RGBA(r, g, b, 110))?;
            fill_ellipse(canvas, cx, cy, rx, ry, Color::RGBA(r, g, b, 255))?;
            let hi = |c: u8| c.saturating_add(120);
            fill_ellipse(canvas, cx, cy, rx * 0.45, ry * 0.45, Color::RGBA(hi(r), hi(g), hi(b), 255))?;
        }
        canvas.set_blend_mode(sdl3::render::BlendMode::None);
        Ok(())
    }

    /// Control under window point (x, y), given the letterboxed background rect.
    pub fn control_at(&self, bg: Rect, x: f32, y: f32) -> Option<&SkinControl> {
        if bg.width() == 0 || bg.height() == 0 { return None; }
        let px = (x - bg.x() as f32) * self.tex_w as f32 / bg.width() as f32;
        let py = (y - bg.y() as f32) * self.tex_h as f32 / bg.height() as f32;
        self.controls.iter().find(|c| match c.shape {
            LedShape::Circle { cx, cy, r } => (px - cx).powi(2) + (py - cy).powi(2) <= r * r,
            LedShape::Rect { x, y, w, h } => px >= x && px < x + w && py >= y && py < y + h,
        })
    }

    /// Map the source-image display rectangle into the letterboxed destination.
    pub fn display_rect(&self, bg: Rect) -> Rect {
        let sx = bg.width() as f32 / self.tex_w as f32;
        let sy = bg.height() as f32 / self.tex_h as f32;
        let (rx, ry, rw, rh) = self.rect;
        Rect::new(
            bg.x() + (rx as f32 * sx) as i32,
            bg.y() + (ry as f32 * sy) as i32,
            (rw as f32 * sx) as u32,
            (rh as f32 * sy) as u32,
        )
    }
}

/// Skin metadata loaded from the sibling `<id>.json` file.
///
/// Only the fields consumed by the UI are declared; everything else in the
/// JSON (buttons, key_mapping, rotary_buttons, ...) is ignored for now and can
/// be added here as the emulator starts using it.
#[derive(Debug, serde::Deserialize)]
struct SkinMeta {
    /// Background image file name, resolved relative to the JSON's directory.
    #[serde(default)]
    source_file: Option<String>,
    #[serde(default)]
    display_region: Option<DisplayRegion>,
    /// Optional LEDs driven by GPIO writes.
    #[serde(default)]
    leds: Vec<LedJson>,
    /// Clickable button surfaces (`shape` in source-image pixels).
    #[serde(default)]
    buttons: Vec<ButtonJson>,
    /// Rotary knobs (circle in source-image pixels).
    #[serde(default)]
    rotary_buttons: Vec<RotaryJson>,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct ButtonJson {
    #[serde(default)]
    button_id: String,
    #[serde(default)]
    keycode: String,
    #[serde(default)]
    shape: Option<LedShape>,
    /// Optional explicit panel action ("ladder:<ch>:<index>").
    #[serde(default)]
    panel: Option<String>,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct RotaryJson {
    cx: f32,
    cy: f32,
    r: f32,
    #[serde(default)]
    label: String,
    /// Optional explicit encoder number (0 tuning, 1 volume).
    #[serde(default)]
    panel_encoder: Option<usize>,
    /// Optional explicit press action ("ladder:<ch>:<index>").
    #[serde(default)]
    panel_press: Option<String>,
    /// Keyboard key that presses the knob (written by metaemu-skinmap).
    #[serde(default)]
    press_keycode: Option<String>,
}

/// Something the user can click on the skin.
#[derive(Debug, Clone)]
pub struct SkinControl {
    pub id: String,
    pub keycode: String,
    /// Ladder key (channel 1/2, index) pressed while the control is held.
    pub ladder: Option<(usize, i32)>,
    /// Encoder turned by the mouse wheel over the control.
    pub encoder: Option<usize>,
    /// Circle (cx, cy, r) or rect (x, y, w, h) in source-image pixels.
    shape: LedShape,
}

/// Panel action for a known button name (0037 Roberts, verified by hand; see
/// sdk/docs/INPUT_SEARCH.md). Unknown names return None until mapped.
pub fn ladder_for_name(name: &str) -> Option<(usize, i32)> {
    let n = name.to_ascii_lowercase();
    let n = n.as_str();
    if n.contains("mode") { return Some((1, 0)); }
    if n.contains("menu") { return Some((1, 1)); }
    if n.contains("select") { return Some((1, 3)); }
    if n.contains("alarm") { return Some((2, 3)); }
    None
}

/// Parse "ladder:<ch>:<index>".
fn parse_ladder(s: &str) -> Option<(usize, i32)> {
    let p: Vec<&str> = s.split(':').collect();
    if p.len() == 3 && p[0] == "ladder" { Some((p[1].parse().ok()?, p[2].parse().ok()?)) } else { None }
}

/// LED entry in the skin JSON:
/// ```json
/// "leds": [{ "id": "Status", "address": "0x02000004", "mask": 1,
///            "active_high": true, "color": "#ff2020", "blink_hz": 2.0,
///            "shape": { "cx": 120, "cy": 300, "r": 6 } }]
/// ```
/// `address`/`mask` accept numbers or "0x.." strings; `shape` uses source-image
/// pixels (circle `{cx,cy,r}` or rect `{x,y,w,h}`, same as buttons).
#[derive(Debug, Clone, serde::Deserialize)]
pub struct LedJson {
    #[serde(default)]
    pub id: Option<String>,
    pub address: serde_json::Value,
    #[serde(default)]
    pub mask: Option<serde_json::Value>,
    #[serde(default)]
    pub active_high: Option<bool>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub blink_hz: Option<f32>,
    pub shape: LedShape,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(untagged)]
pub enum LedShape {
    Circle { cx: f32, cy: f32, r: f32 },
    Rect { x: f32, y: f32, w: f32, h: f32 },
}

/// Resolved LED definition.
#[derive(Debug, Clone)]
pub struct LedDef {
    pub id: String,
    pub addr: u32,
    pub mask: u32,
    pub active_high: bool,
    pub color: (u8, u8, u8),
    /// Visible blink rate used when the firmware toggles faster than the frame rate.
    pub blink_hz: f32,
    /// Center and radii in source-image pixels.
    pub cx: f32,
    pub cy: f32,
    pub rx: f32,
    pub ry: f32,
}

impl LedDef {
    fn from_json(j: &LedJson) -> anyhow::Result<Self> {
        let addr = parse_u32(&j.address).ok_or_else(|| anyhow::anyhow!("bad address {}", j.address))?;
        let mask = match &j.mask {
            Some(v) => parse_u32(v).ok_or_else(|| anyhow::anyhow!("bad mask {v}"))?,
            None => 1,
        };
        let color = match &j.color {
            Some(c) => parse_color(c).ok_or_else(|| anyhow::anyhow!("bad color {c}"))?,
            None => (255, 32, 32),
        };
        let (cx, cy, rx, ry) = match j.shape {
            LedShape::Circle { cx, cy, r } => (cx, cy, r, r),
            LedShape::Rect { x, y, w, h } => (x + w / 2.0, y + h / 2.0, w / 2.0, h / 2.0),
        };
        Ok(Self {
            id: j.id.clone().unwrap_or_else(|| "LED".into()),
            addr,
            mask,
            active_high: j.active_high.unwrap_or(true),
            color,
            blink_hz: j.blink_hz.unwrap_or(2.0).max(0.1),
            cx, cy, rx, ry,
        })
    }
}

fn parse_u32(v: &serde_json::Value) -> Option<u32> {
    match v {
        serde_json::Value::Number(n) => n.as_u64().map(|x| x as u32),
        serde_json::Value::String(s) => {
            let s = s.trim().replace('_', "");
            match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                Some(h) => u32::from_str_radix(h, 16).ok(),
                None => s.parse().ok(),
            }
        }
        _ => None,
    }
}

fn parse_color(s: &str) -> Option<(u8, u8, u8)> {
    let h = s.trim().trim_start_matches('#');
    if h.len() != 6 { return None; }
    let v = u32::from_str_radix(h, 16).ok()?;
    Some(((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

/// Filled ellipse via horizontal spans.
fn fill_ellipse(canvas: &mut Canvas<Window>, cx: f32, cy: f32, rx: f32, ry: f32, c: Color) -> anyhow::Result<()> {
    canvas.set_draw_color(c);
    let y0 = (cy - ry).floor() as i32;
    let y1 = (cy + ry).ceil() as i32;
    for y in y0..=y1 {
        let dy = (y as f32 + 0.5 - cy) / ry;
        if dy.abs() > 1.0 { continue; }
        let half = rx * (1.0 - dy * dy).sqrt();
        canvas.fill_rect(FRect::new(cx - half, y as f32, 2.0 * half, 1.0))?;
    }
    Ok(())
}

/// Resolve the display rectangle from already-parsed metadata.
///
/// Priority: METAEMU_SKIN_RECT env override, then `display_region`, then DEFAULT_RECT.
fn rect_from_meta(meta: &SkinMeta) -> (f32, f32, f32, f32) {
    if let Some(r) = rect_from_env() {
        return r;
    }
    if let Some(r) = &meta.display_region {
        return (r.x0, r.y0, r.x1, r.y1);
    }
    DEFAULT_RECT
}

/// Parse METAEMU_SKIN_RECT=x0,y0,x1,y1 if present and well-formed.
fn rect_from_env() -> Option<(f32, f32, f32, f32)> {
    let s = std::env::var("METAEMU_SKIN_RECT").ok()?;
    let v: Vec<f32> = s.split(',').filter_map(|t| t.trim().parse().ok()).collect();
    if v.len() == 4 {
        Some((v[0], v[1], v[2], v[3]))
    } else {
        None
    }
}

/// Display rectangle as fractions (0..1) of the skin image.
#[derive(Debug, serde::Deserialize)]
struct DisplayRegion {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_source_file_and_display_region_from_json() {
        let json = r#"{
            "id": "0286",
            "source_file": "DV049_ppic_0000+4977_010100_001_800x514.webp",
            "buttons": [{"button_id": "Power", "keycode": "escape"}],
            "display_region": { "x0": 0.348, "y0": 0.177, "x1": 0.647, "y1": 0.389 }
        }"#;
        let meta: SkinMeta = serde_json::from_str(json).unwrap();
        assert_eq!(
            meta.source_file.as_deref(),
            Some("DV049_ppic_0000+4977_010100_001_800x514.webp")
        );
        let r = meta.display_region.as_ref().expect("display_region present");
        assert_eq!((r.x0, r.y0, r.x1, r.y1), (0.348, 0.177, 0.647, 0.389));
    }

    #[test]
    fn parses_leds() {
        let json = r##"{"id":"x","leds":[
            {"id":"Panic","address":"0x02000004","color":"#00ff00","shape":{"cx":10,"cy":20,"r":3}},
            {"address":33554436,"mask":"0x2","active_high":false,"shape":{"x":0,"y":0,"w":4,"h":2}}]}"##;
        let meta: SkinMeta = serde_json::from_str(json).unwrap();
        let a = LedDef::from_json(&meta.leds[0]).unwrap();
        assert_eq!((a.addr, a.mask, a.color, a.active_high), (0x0200_0004, 1, (0, 255, 0), true));
        assert_eq!((a.cx, a.cy, a.rx), (10.0, 20.0, 3.0));
        let b = LedDef::from_json(&meta.leds[1]).unwrap();
        assert_eq!((b.addr, b.mask, b.active_high, b.cx, b.ry), (0x0200_0004, 2, false, 2.0, 1.0));
    }

    #[test]
    fn missing_optional_fields_are_none() {
        let meta: SkinMeta = serde_json::from_str(r#"{"id":"x"}"#).unwrap();
        assert!(meta.source_file.is_none());
        assert!(meta.display_region.is_none());
    }
}