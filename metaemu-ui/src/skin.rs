//! Skin mode: draw the reference product photo of the Roberts iStream2 as the
//! window background and overlay the emulated OLED framebuffer on the display
//! area. The display rectangle is expressed as fractions of the source image so
//! it scales with the window. Values were estimated from the reference photo
//! `doc/roberts_istream2/radio0037_ref.png` (the colour LCD content occupies
//! roughly x 0.21..0.83, y 0.40..0.72 of the image).
//!
//! All four fractions can be overridden with METAEMU_SKIN_RECT=x0,y0,x1,y1.

use sdl3::image::LoadSurface;
use sdl3::pixels::PixelFormatEnum;
use sdl3::rect::Rect;
use sdl3::render::{Canvas, FRect};
use sdl3::video::Window;

/// Default display rectangle as fractions (x0, y0, x1, y1) of the skin image.
const DEFAULT_RECT: (f32, f32, f32, f32) = (0.21, 0.40, 0.83, 0.72);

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
    /// Load the skin image and compute the display rectangle.
    pub fn load(path: &str) -> anyhow::Result<Self> {
        let surface = sdl3::surface::Surface::from_file(path)?;
        let tex_w = surface.width();
        let tex_h = surface.height();
        let surface = surface.convert_format(PixelFormatEnum::RGBA8888.into())?;
        let rgba = unsafe { surface.without_lock() }.map(|b| b.to_vec()).unwrap_or_default();
        let (x0, y0, x1, y1) = read_rect();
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

fn read_rect() -> (f32, f32, f32, f32) {
    if let Ok(s) = std::env::var("METAEMU_SKIN_RECT") {
        let v: Vec<f32> = s.split(',').filter_map(|t| t.trim().parse().ok()).collect();
        if v.len() == 4 {
            return (v[0], v[1], v[2], v[3]);
        }
    }
    DEFAULT_RECT
}