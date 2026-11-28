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
use sdl3::pixels::PixelFormatEnum;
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
        Self::load_png(&png_str, rect)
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
        Ok(Self { rgba, tex_w, tex_h, rect })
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
    fn missing_optional_fields_are_none() {
        let meta: SkinMeta = serde_json::from_str(r#"{"id":"x"}"#).unwrap();
        assert!(meta.source_file.is_none());
        assert!(meta.display_region.is_none());
    }
}