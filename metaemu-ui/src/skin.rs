//! Skin mode: draw a reference product photo as the window background and
//! overlay the emulated OLED framebuffer on the display area. The display
//! rectangle is expressed as fractions of the source image so it scales with
//! the window.
//!
//! A skin is read from the `skin:` section of a product `config/<id>.yaml`
//! (see `metaemu_core::hw::skin`) — it used to live in a standalone
//! `skin/<id>.json`. `source_file` names the background image and is resolved
//! through the skin search dirs; `display_region` gives the OLED rectangle.
//!
//! The display rectangle is resolved in this priority order:
//!   1. METAEMU_SKIN_RECT=x0,y0,x1,y1 environment override
//!   2. the `display_region` field of the config's `skin:` section
//!   3. DEFAULT_RECT

use metaemu_core::hw::skin::{Skin, SkinShape};
use metaemu_core::hw::HwConfig;
use sdl3::image::LoadSurface;
use sdl3::pixels::{Color, PixelFormatEnum};
use sdl3::rect::Rect;
use sdl3::render::{Canvas, FRect};
use sdl3::video::Window;

/// Default display rectangle as fractions (x0, y0, x1, y1) of the skin image.
const DEFAULT_RECT: (f32, f32, f32, f32) = (0.348, 0.177, 0.647, 0.389);

/// Owns the decoded background as RGBA8888 so it can build a texture per frame
/// without holding a borrow on the canvas.
pub struct SkinView {
    rgba: Vec<u8>,
    tex_w: u32,
    tex_h: u32,
    /// Display rectangle in source-image pixel coordinates.
    rect: (i32, i32, i32, i32),
    /// LEDs defined by the skin (`leds` in the config's `skin:` section).
    pub leds: Vec<LedDef>,
    /// Entries of `skin.leds` / `skin.rotary_buttons` in the file.
    n_leds: usize,
    n_knobs: usize,
    /// Clickable buttons and knobs.
    pub controls: Vec<SkinControl>,
    /// Product config the skin was read from.
    pub path: std::path::PathBuf,
    /// Entries of `skin.buttons` in the file (with or without a shape).
    n_buttons: usize,
    /// Background texture, uploaded once on the first draw (re-uploading the
    /// whole photo every frame cost 30-50% of a host core at 60 fps).
    bg_tex: std::cell::RefCell<Option<sdl3::render::Texture<'static>>>,
}

impl SkinView {
    /// Load a skin from a product config's `skin:` section.
    ///
    /// The `source_file` background image is resolved through the skin search
    /// dirs (`METAEMU_SKIN_DIR`, `<exe>/skin`, `<cwd>/skin`). METAEMU_SKIN_RECT
    /// still overrides `display_region` if set. Returns `Ok(None)` when the
    /// product has no `skin:` section (plain UI).
    pub fn load_from_config(cfg: &HwConfig, path: &std::path::Path) -> anyhow::Result<Option<Self>> {
        let Some(sk) = &cfg.skin else { return Ok(None) };
        if sk.source_file.is_empty() {
            return Ok(None);
        }
        let png = find_skin_file(&sk.source_file)
            .ok_or_else(|| anyhow::anyhow!("skin background '{}' not found (skin search dirs)", sk.source_file))?;

        let rect = rect_from_skin(sk);
        let mut skin = Self::load_png(&png.to_string_lossy(), rect)?;
        skin.path = path.to_path_buf();

        skin.n_leds = sk.leds.len();
        skin.n_knobs = sk.rotary_buttons.len();
        for (i, l) in sk.leds.iter().enumerate() {
            match LedDef::from_core(l) {
                Ok(d) => skin.leds.push(LedDef { src: i, ..d }),
                Err(e) => eprintln!("[skin] ignoring LED {:?}: {e}", l.id),
            }
        }
        for l in &skin.leds {
            println!("[skin] LED '{}' -> addr {:#010x} mask {:#x}", l.id, l.addr, l.mask);
        }
        for (i, b) in sk.buttons.iter().enumerate() {
            let Some(shape) = b.shape.as_ref() else { continue };
            let ladder = b.panel.as_deref().and_then(parse_ladder);
            skin.controls.push(SkinControl {
                id: b.button_id.clone(),
                keycode: b.keycode.clone(),
                ladder,
                encoder: None,
                shape: ShapeEncode::from(shape),
                src: Src::Button(i),
            });
        }
        skin.n_buttons = sk.buttons.len();
        for (i, r) in sk.rotary_buttons.iter().enumerate() {
            let l = r.label.to_ascii_lowercase();
            let encoder = r.panel_encoder.or(if l.contains("volume") { Some(1) } else { Some(0) });
            let ladder = r.panel_press.as_deref().and_then(parse_ladder);
            let press = r.press_keycode.clone();
            skin.controls.push(SkinControl {
                id: r.label.clone(),
                keycode: press,
                ladder,
                encoder,
                shape: ShapeEncode::Circle { cx: r.cx, cy: r.cy, r: r.r },
                src: Src::Knob(i),
            });
        }
        for c in &skin.controls {
            println!("[skin] control '{}' -> ladder {:?} encoder {:?}", c.id, c.ladder, c.encoder);
        }
        Ok(Some(skin))
    }

    /// Start a skin for a product that has a photo (`skin/<id>.png`) but no
    /// `skin:` section yet. Returns it with the photo's file name.
    pub fn from_photo(path: &std::path::Path) -> Option<(Self, String)> {
        let id = path.file_stem()?.to_string_lossy().split('_').next()?.to_string();
        let name = format!("{id}.png");
        let mut s = Self::load_png(&find_skin_file(&name)?.to_string_lossy(), DEFAULT_RECT).ok()?;
        s.path = path.to_path_buf();
        Some((s, name))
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
        Ok(Self { path: Default::default(), n_buttons: 0, n_leds: 0, n_knobs: 0, rgba, tex_w, tex_h, rect, leds: Vec::new(), controls: Vec::new(), bg_tex: Default::default() })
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

        let mut cache = self.bg_tex.borrow_mut();
        if cache.is_none() {
            let mut data = self.rgba.clone();
            let surface = sdl3::surface::Surface::from_data(
                &mut data, self.tex_w, self.tex_h, self.tex_w * 4, PixelFormatEnum::RGBA8888.into())?;
            // One creator for the life of the window: leaked so the cached
            // texture can outlive this call.
            let creator: &'static _ = Box::leak(Box::new(canvas.texture_creator()));
            *cache = Some(creator.create_texture_from_surface(&surface)?);
        }
        canvas.copy(cache.as_ref().unwrap(), None, Some(FRect::new(dx as f32, dy as f32, dw as f32, dh as f32)))?;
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
        self.control_index(bg, x, y).map(|i| &self.controls[i])
    }

    /// Index in `controls` of the control under a window point.
    pub fn control_index(&self, bg: Rect, x: f32, y: f32) -> Option<usize> {
        let (px, py) = self.to_image(bg, x, y)?;
        self.controls.iter().position(|c| c.shape.contains(px, py))
    }

    /// Window point -> photo pixel, if it is on the photo.
    pub fn to_image(&self, bg: Rect, x: f32, y: f32) -> Option<(f32, f32)> {
        if bg.width() == 0 || bg.height() == 0 { return None; }
        let px = (x - bg.x() as f32) * self.tex_w as f32 / bg.width() as f32;
        let py = (y - bg.y() as f32) * self.tex_h as f32 / bg.height() as f32;
        (px >= 0.0 && py >= 0.0 && px < self.tex_w as f32 && py < self.tex_h as f32).then_some((px, py))
    }

    /// Bounding box of a control in window coordinates.
    pub fn control_rect(&self, bg: Rect, c: &SkinControl) -> FRect {
        self.window_rect(bg, c.shape)
    }

    /// Bounding box of a shape in window coordinates.
    pub fn window_rect(&self, bg: Rect, s: ShapeEncode) -> FRect {
        let (sx, sy) = (bg.width() as f32 / self.tex_w as f32, bg.height() as f32 / self.tex_h as f32);
        let (x, y, w, h) = s.bounds();
        FRect::new(bg.x() as f32 + x * sx, bg.y() as f32 + y * sy, w * sx, h * sy)
    }

    pub fn size(&self) -> (f32, f32) { (self.tex_w as f32, self.tex_h as f32) }

    /// Copy of everything the drawing page can change, for undo.
    pub fn layout(&self) -> Layout {
        Layout { rect: self.rect, leds: self.leds.clone(), controls: self.controls.clone(), n: (self.n_buttons, self.n_knobs, self.n_leds) }
    }
    pub fn set_layout(&mut self, l: Layout) {
        (self.rect, self.leds, self.controls) = (l.rect, l.leds, l.controls);
        (self.n_buttons, self.n_knobs, self.n_leds) = l.n;
    }

    pub fn shape(&self, o: Obj) -> Option<ShapeEncode> {
        match o {
            Obj::Control(i) => self.controls.get(i).map(|c| c.shape),
            Obj::Led(i) => self.leds.get(i).map(|l| if l.round { ShapeEncode::Circle { cx: l.cx, cy: l.cy, r: l.rx } }
                else { ShapeEncode::Rect { x: l.cx - l.rx, y: l.cy - l.ry, w: 2.0 * l.rx, h: 2.0 * l.ry } }),
            Obj::Display => { let (x, y, w, h) = self.rect; Some(ShapeEncode::Rect { x: x as f32, y: y as f32, w: w as f32, h: h as f32 }) }
        }
    }

    pub fn set_shape(&mut self, o: Obj, s: ShapeEncode) {
        let (x, y, w, h) = s.bounds();
        match o {
            Obj::Control(i) => if let Some(c) = self.controls.get_mut(i) { c.shape = s; },
            Obj::Led(i) => if let Some(l) = self.leds.get_mut(i) {
                (l.cx, l.cy, l.rx, l.ry) = (x + w / 2.0, y + h / 2.0, w / 2.0, h / 2.0);
                l.round = matches!(s, ShapeEncode::Circle { .. });
            },
            Obj::Display => self.rect = (x.round() as i32, y.round() as i32, w.round() as i32, h.round() as i32),
        }
    }

    /// Topmost surface at a photo pixel: LEDs, controls, then the display.
    pub fn object_at(&self, px: f32, py: f32) -> Option<Obj> {
        (0..self.leds.len()).map(Obj::Led).chain((0..self.controls.len()).map(Obj::Control)).chain([Obj::Display])
            .find(|&o| self.shape(o).map_or(false, |s| s.contains(px, py)))
    }

    pub fn add_control(&mut self, id: &str, shape: ShapeEncode, knob: bool, ladder: Option<(usize, i32)>) -> Obj {
        let n = if knob { &mut self.n_knobs } else { &mut self.n_buttons };
        let src = if knob { Src::Knob(*n) } else { Src::Button(*n) };
        *n += 1;
        self.controls.push(SkinControl { id: id.into(), keycode: String::new(), ladder, encoder: None, shape, src });
        Obj::Control(self.controls.len() - 1)
    }

    pub fn add_led(&mut self, id: &str, addr: u32, shape: ShapeEncode) -> Obj {
        self.leds.push(LedDef { id: id.into(), addr, mask: 1, active_high: true, color: (255, 32, 32), blink_hz: 2.0, cx: 0.0, cy: 0.0, rx: 1.0, ry: 1.0, round: true, src: self.n_leds });
        self.n_leds += 1;
        let o = Obj::Led(self.leds.len() - 1);
        self.set_shape(o, shape);
        o
    }

    /// Remove a button, knob or LED; the entries after it move up in the file.
    pub fn delete(&mut self, o: Obj) {
        match o {
            Obj::Control(i) if i < self.controls.len() => match self.controls.remove(i).src {
                Src::Button(n) => { self.n_buttons -= 1; for c in &mut self.controls { if let Src::Button(k) = &mut c.src { if *k > n { *k -= 1; } } } }
                Src::Knob(n) => { self.n_knobs -= 1; for c in &mut self.controls { if let Src::Knob(k) = &mut c.src { if *k > n { *k -= 1; } } } }
            },
            Obj::Led(i) if i < self.leds.len() => {
                let n = self.leds.remove(i).src;
                self.n_leds -= 1;
                for l in &mut self.leds { if l.src > n { l.src -= 1; } }
            }
            _ => {}
        }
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

/// A surface of the skin, for the drawing page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Obj {
    /// `controls[i]`
    Control(usize),
    /// `leds[i]`
    Led(usize),
    Display,
}

/// See [`SkinView::layout`].
#[derive(Clone)]
pub struct Layout {
    rect: (i32, i32, i32, i32),
    leds: Vec<LedDef>,
    controls: Vec<SkinControl>,
    n: (usize, usize, usize),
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
    /// Circle or rect in source-image pixels.
    shape: ShapeEncode,
    /// Entry of the config this control comes from.
    pub src: Src,
}

/// Position of a control in the config's `skin:` section.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Src {
    /// `skin.buttons[i]`
    Button(usize),
    /// `skin.rotary_buttons[i]`
    Knob(usize),
}

/// Parse "ladder:<ch>:<index>".
fn parse_ladder(s: &str) -> Option<(usize, i32)> {
    let p: Vec<&str> = s.split(':').collect();
    if p.len() == 3 && p[0] == "ladder" { Some((p[1].parse().ok()?, p[2].parse().ok()?)) } else { None }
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
    /// Written as a circle in the config.
    pub round: bool,
    /// Index in `skin.leds`.
    pub src: usize,
}

impl LedDef {
    fn from_core(j: &metaemu_core::hw::skin::SkinLed) -> anyhow::Result<Self> {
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
            SkinShape::Circle { cx, cy, r } => (cx, cy, r, r),
            SkinShape::Rect { x, y, w, h } => (x + w / 2.0, y + h / 2.0, w / 2.0, h / 2.0),
        };
        Ok(Self {
            id: j.id.clone().unwrap_or_else(|| "LED".into()),
            addr,
            mask,
            active_high: j.active_high.unwrap_or(true),
            color,
            blink_hz: j.blink_hz.unwrap_or(2.0).max(0.1),
            cx, cy, rx, ry,
            round: matches!(j.shape, SkinShape::Circle { .. }),
            src: 0,
        })
    }
}

pub fn parse_u32(v: &serde_json::Value) -> Option<u32> {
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

/// Resolve the display rectangle from the config's skin section.
///
/// Priority: METAEMU_SKIN_RECT env override, then skin.display_region, then DEFAULT_RECT.
fn rect_from_skin(sk: &Skin) -> (f32, f32, f32, f32) {
    if let Some(r) = rect_from_env() {
        return r;
    }
    if let Some(r) = &sk.display_region {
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

/// Resolve a background image file name through the skin search dirs.
fn find_skin_file(name: &str) -> Option<std::path::PathBuf> {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(dir) = std::env::var("METAEMU_SKIN_DIR") {
        dirs.push(std::path::PathBuf::from(dir));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            dirs.push(parent.join("skin"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd.join("skin"));
    }
    for d in &dirs {
        let p = d.join(name);
        if p.exists() {
            return Some(p);
        }
    }
    None
}

/// Compact boxed shape used by the control struct.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ShapeEncode {
    Circle { cx: f32, cy: f32, r: f32 },
    Rect { x: f32, y: f32, w: f32, h: f32 },
}

impl From<&SkinShape> for ShapeEncode {
    fn from(s: &SkinShape) -> Self {
        match s {
            SkinShape::Rect { x, y, w, h } => ShapeEncode::Rect { x: *x, y: *y, w: *w, h: *h },
            SkinShape::Circle { cx, cy, r } => ShapeEncode::Circle { cx: *cx, cy: *cy, r: *r },
        }
    }
}

impl From<ShapeEncode> for SkinShape {
    fn from(s: ShapeEncode) -> Self {
        match s {
            ShapeEncode::Rect { x, y, w, h } => SkinShape::Rect { x, y, w, h },
            ShapeEncode::Circle { cx, cy, r } => SkinShape::Circle { cx, cy, r },
        }
    }
}

impl ShapeEncode {
    /// (left, top, width, height)
    pub fn bounds(&self) -> (f32, f32, f32, f32) {
        match *self {
            ShapeEncode::Circle { cx, cy, r } => (cx - r, cy - r, 2.0 * r, 2.0 * r),
            ShapeEncode::Rect { x, y, w, h } => (x, y, w, h),
        }
    }
    pub fn moved(&self, dx: f32, dy: f32) -> Self {
        match *self {
            ShapeEncode::Circle { cx, cy, r } => ShapeEncode::Circle { cx: cx + dx, cy: cy + dy, r },
            ShapeEncode::Rect { x, y, w, h } => ShapeEncode::Rect { x: x + dx, y: y + dy, w, h },
        }
    }
    pub fn contains(&self, px: f32, py: f32) -> bool {
        match self {
            ShapeEncode::Circle { cx, cy, r } => (px - cx).powi(2) + (py - cy).powi(2) <= r * r,
            ShapeEncode::Rect { x, y, w, h } => px >= *x && px < x + w && py >= *y && py < y + h,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skin_from(yaml_skin: &str) -> Skin {
        serde_yaml_ng::from_str(yaml_skin).expect("skin parses")
    }

    #[test]
    fn parses_source_file_and_display_region_from_config_skin() {
        let sk = skin_from(
            "source_file: 0037.png\ndisplay_region: { x0: 0.405, y0: 0.52, x1: 0.61, y1: 0.70 }\n",
        );
        assert_eq!(sk.source_file, "0037.png");
        let r = sk.display_region.expect("display_region present");
        assert_eq!((r.x0, r.y0, r.x1, r.y1), (0.405, 0.52, 0.61, 0.70));
    }

    #[test]
    fn parses_leds() {
        let sk = skin_from(
            r##"leds:
  - id: Panic
    address: "0x02000004"
    color: "#00ff00"
    shape: { cx: 10, cy: 20, r: 3 }
  - address: 33554436
    mask: "0x2"
    active_high: false
    shape: { x: 0, y: 0, w: 4, h: 2 }"##,
        );
        assert_eq!(sk.leds.len(), 2);
        let a = LedDef::from_core(&sk.leds[0]).unwrap();
        assert_eq!((a.addr, a.mask, a.color, a.active_high), (0x0200_0004, 1, (0, 255, 0), true));
        assert_eq!((a.cx, a.cy, a.rx), (10.0, 20.0, 3.0));
        let b = LedDef::from_core(&sk.leds[1]).unwrap();
        assert_eq!((b.addr, b.mask, b.active_high, b.cx, b.ry), (0x0200_0004, 2, false, 2.0, 1.0));
    }
}