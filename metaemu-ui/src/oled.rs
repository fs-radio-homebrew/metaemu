use sdl3::pixels::{Color, PixelFormatEnum};
use sdl3::rect::Rect;
use sdl3::render::{Canvas, Texture, TextureCreator};
use sdl3::video::Window;
use std::sync::{Arc, Mutex};

/// OLED Display: 128x64 monochrome (1bpp)
/// Scaled by integer factor for visibility
pub const OLED_WIDTH: u32 = 128;
pub const OLED_HEIGHT: u32 = 64;
pub const _OLED_STRIDE: u32 = OLED_WIDTH / 8; // 16 bytes per row
pub const OLED_BUFFER_SIZE: usize = (OLED_WIDTH * OLED_HEIGHT / 8) as usize;

pub struct OledDisplay {
    /// 1bpp framebuffer: 128x64 = 1024 bytes
    framebuffer: Vec<u8>,
    /// Scale factor (1x, 2x, 3x, 4x)
    scale: u32,
    /// Dirty flag for optimized updates
    dirty: bool,
    /// When true, the whole framebuffer must be re-uploaded (set by
    /// framebuffer_mut/clear/set_inverted since we can't know what changed).
    full_dirty: bool,
    /// Dirty rectangle (inclusive, in OLED pixel coordinates). Only meaningful
    /// when !full_dirty; updated by the fine-grained write methods.
    dirty_x_min: u32,
    dirty_x_max: u32,
    dirty_y_min: u32,
    dirty_y_max: u32,
    /// Inverted colors (white on black vs black on white)
    inverted: bool,
    /// Pre-rendered pixel buffer for fast rendering
    pixel_buffer: Vec<Color>,
    /// Persistent SDL texture uploaded once; re-uploaded only when dirty.
    /// Leaked creator so the texture outlives individual render calls (same
    /// pattern as SkinView::bg_tex).
    texture: Option<Texture<'static>>,
}

impl OledDisplay {
    pub fn new(scale: u32) -> Self {
        let scaled_w = OLED_WIDTH * scale;
        let scaled_h = OLED_HEIGHT * scale;
        Self {
            framebuffer: vec![0u8; OLED_BUFFER_SIZE],
            scale,
            dirty: true,
            full_dirty: true,
            dirty_x_min: 0,
            dirty_x_max: OLED_WIDTH - 1,
            dirty_y_min: 0,
            dirty_y_max: OLED_HEIGHT - 1,
            inverted: false,
            pixel_buffer: vec![Color::BLACK; (scaled_w * scaled_h) as usize],
            texture: None,
        }
    }

    /// Get mutable reference to framebuffer for CPU writes.
    /// Marks the whole buffer dirty since we can't know which bytes changed.
    pub fn framebuffer_mut(&mut self) -> &mut [u8] {
        self.dirty = true;
        self.full_dirty = true;
        &mut self.framebuffer
    }

    /// Get immutable reference to framebuffer
    #[allow(dead_code)]
    pub fn framebuffer(&self) -> &[u8] {
        &self.framebuffer
    }

    /// Clear the display
    pub fn clear(&mut self) {
        self.framebuffer.fill(0);
        self.dirty = true;
        self.full_dirty = true;
    }

    /// Set a single pixel (x, y). Layout: 8 pages x 128 columns, bit0 = top (ST7565).
    #[allow(dead_code)]
    pub fn set_pixel(&mut self, x: u32, y: u32, on: bool) {
        if x >= OLED_WIDTH || y >= OLED_HEIGHT {
            return;
        }
        let byte_idx = (y / 8) as usize * OLED_WIDTH as usize + (x as usize);
        let bit = (y % 8) as usize; // ST7565 page byte: bit0 = top row
        if on {
            self.framebuffer[byte_idx] |= 1 << bit;
        } else {
            self.framebuffer[byte_idx] &= !(1 << bit);
        }
        self.mark_dirty_rect(x, y, x, y);
    }

    /// Get pixel value
    #[allow(dead_code)]
    pub fn get_pixel(&self, x: u32, y: u32) -> bool {
        if x >= OLED_WIDTH || y >= OLED_HEIGHT {
            return false;
        }
        let byte_idx = (y / 8) as usize * OLED_WIDTH as usize + (x as usize);
        let bit = (y % 8) as usize; // ST7565 page byte: bit0 = top row
        (self.framebuffer[byte_idx] >> bit) & 1 != 0
    }

    /// Write a byte to a specific page/column (SSD1309 style)
    #[allow(dead_code)]
    pub fn write_page_byte(&mut self, page: u32, column: u32, data: u8) {
        if page >= 8 || column >= OLED_WIDTH {
            return;
        }
        let byte_idx = page as usize * OLED_WIDTH as usize + column as usize;
        self.framebuffer[byte_idx] = data;
        self.mark_dirty_rect(column, page, column, page);
    }

    /// Toggle inverted mode
    #[allow(dead_code)]
    pub fn set_inverted(&mut self, inverted: bool) {
        self.inverted = inverted;
        self.dirty = true;
        self.full_dirty = true;
    }

    /// Mark a rectangle (inclusive, in OLED pixel coordinates) as dirty.
    fn mark_dirty_rect(&mut self, x0: u32, y0: u32, x1: u32, y1: u32) {
        self.dirty = true;
        self.full_dirty = false;
        self.dirty_x_min = self.dirty_x_min.min(x0);
        self.dirty_x_max = self.dirty_x_max.max(x1);
        self.dirty_y_min = self.dirty_y_min.min(y0);
        self.dirty_y_max = self.dirty_y_max.max(y1);
    }

    /// True if the framebuffer changed since the last upload/render.
    pub fn is_dirty(&self) -> bool { self.dirty }

    /// Clear the dirty state (call after the frame has been rendered).
    pub fn reset_dirty(&mut self) {
        self.dirty = false;
        self.full_dirty = false;
        self.dirty_x_min = 0;
        self.dirty_x_max = OLED_WIDTH - 1;
        self.dirty_y_min = 0;
        self.dirty_y_max = OLED_HEIGHT - 1;
    }

    /// Current dirty rectangle (inclusive). None when not dirty.
    pub fn dirty_rect(&self) -> Option<(u32, u32, u32, u32)> {
        if self.dirty {
            Some((
                self.dirty_x_min,
                self.dirty_y_min,
                self.dirty_x_max,
                self.dirty_y_max,
            ))
        } else {
            None
        }
    }

    /// Update pixel buffer from framebuffer (call when dirty). Only the dirty
    /// rectangle is re-encoded unless full_dirty is set.
    fn update_pixel_buffer(&mut self) {
        if !self.dirty {
            return;
        }

        let scaled_w = (OLED_WIDTH * self.scale) as usize;
        let color_on = if self.inverted { Color::BLACK } else { Color::WHITE };
        let color_off = if self.inverted { Color::WHITE } else { Color::BLACK };

        let (x0, y0, x1, y1) = if self.full_dirty {
            (0, 0, OLED_WIDTH - 1, OLED_HEIGHT - 1)
        } else {
            let r = self.dirty_rect().unwrap_or((0, 0, OLED_WIDTH - 1, OLED_HEIGHT - 1));
            (r.0, r.1, r.2, r.3)
        };

        for y in y0..=y1 {
            for x in x0..=x1 {
                let byte_idx = (y / 8) as usize * OLED_WIDTH as usize + (x as usize);
                let bit = (y % 8) as usize; // ST7565 page byte: bit0 = top row
                let on = (self.framebuffer[byte_idx] >> bit) & 1 != 0;
                let color = if on { color_on } else { color_off };

                // Fill scaled pixel block
                for sy in 0..self.scale {
                    for sx in 0..self.scale {
                        let px = x * self.scale + sx;
                        let py = y * self.scale + sy;
                        self.pixel_buffer[(py as usize) * scaled_w + (px as usize)] = color;
                    }
                }
            }
        }

        self.dirty = false;
    }

    /// Render to canvas directly (no texture needed)
    #[allow(dead_code)]
    pub fn render(&mut self, canvas: &mut Canvas<Window>, x: i32, y: i32) -> anyhow::Result<()> {
        self.update_pixel_buffer();

        let scaled_w = (OLED_WIDTH * self.scale) as i32;
        let scaled_h = (OLED_HEIGHT * self.scale) as i32;

        // Draw each row as a horizontal line for efficiency
        for row in 0..scaled_h {
            let row_idx = (row as usize) * scaled_w as usize;
            let row_colors = &self.pixel_buffer[row_idx..row_idx + scaled_w as usize];

            // Find runs of same color to batch draw calls
            let mut run_start = 0;
            let mut current_color = row_colors[0];

            for (i, &color) in row_colors.iter().enumerate() {
                if color != current_color || i == scaled_w as usize - 1 {
                    let run_end = if i == scaled_w as usize - 1 && color == current_color {
                        i + 1
                    } else {
                        i
                    };

                    if run_end > run_start {
                        canvas.set_draw_color(current_color);
                        let rect = Rect::new(
                            x + run_start as i32,
                            y + row as i32,
                            (run_end - run_start) as u32,
                            1,
                        );
                        canvas.fill_rect(rect)?;
                    }

                    if i < scaled_w as usize - 1 {
                        run_start = i;
                        current_color = color;
                    }
                }
            }
        }

        Ok(())
    }

    /// Render the 128x64 framebuffer scaled into an arbitrary destination
    /// rectangle (nearest-neighbour). Used by the skin mode to place the OLED
    /// over the reference photo of the radio.
    ///
    /// Uses a persistent SDL texture: on the first call it is created once, and
    /// subsequent calls only re-upload the dirty rectangle via `update_texture`.
    pub fn render_into(&mut self, canvas: &mut Canvas<Window>, dst: Rect) -> anyhow::Result<()> {
        if !self.dirty && self.texture.is_some() {
            // Nothing changed: reuse the existing texture.
            self.draw_texture(canvas, dst, None)?;
            return Ok(());
        }

        self.update_pixel_buffer();

        // Determine the dirty rectangle *before* borrowing the texture mutably.
        let (x0, y0, x1, y1) = if self.full_dirty {
            (0, 0, OLED_WIDTH - 1, OLED_HEIGHT - 1)
        } else {
            self.dirty_rect().unwrap_or((0, 0, OLED_WIDTH - 1, OLED_HEIGHT - 1))
        };
        let rect_w = (x1 - x0 + 1) as u32;
        let rect_h = (y1 - y0 + 1) as u32;
        let pitch = rect_w * 4;

        let creator: &'static _ = Box::leak(Box::new(canvas.texture_creator()));
        if self.texture.is_none() {
            let raw_fmt = sdl3::pixels::PixelFormatEnum::RGBA8888.to_ll();
            let format = unsafe { sdl3::pixels::PixelFormat::from_ll(raw_fmt) };
            let tex = creator.create_texture(
                format,
                sdl3::render::TextureAccess::Streaming,
                OLED_WIDTH,
                OLED_HEIGHT,
            )?;
            self.texture = Some(tex);
        }
        let tex = self.texture.as_mut().unwrap();

        // Build an RGBA slice for just the dirty rect.
        let color_on = if self.inverted { (0u8, 0u8, 0u8, 255) } else { (255u8, 255u8, 255u8, 255) };
        let color_off = if self.inverted { (255u8, 255u8, 255u8, 255) } else { (0u8, 255u8, 255u8, 255) };
        let mut rgba = vec![0u8; (rect_w * rect_h * 4) as usize];
        for y in y0..=y1 {
            for x in x0..=x1 {
                let byte_idx = (y / 8) as usize * OLED_WIDTH as usize + (x as usize);
                let bit = (y % 8) as usize;
                let on = (self.framebuffer[byte_idx] >> bit) & 1 != 0;
                let c = if on { color_on } else { color_off };
                let oy = (y - y0) as usize;
                let ox = (x - x0) as usize;
                let o = ((oy * rect_w as usize + ox) * 4) as usize;
                rgba[o] = c.0; rgba[o + 1] = c.1; rgba[o + 2] = c.2; rgba[o + 3] = c.3;
            }
        }

        let src_rect = Some(Rect::new(x0 as i32, y0 as i32, rect_w, rect_h));
        tex.update(src_rect, &rgba, pitch as usize)?;

        self.draw_texture(canvas, dst, src_rect)?;
        self.dirty = false;
        Ok(())
    }

    /// Draw the (already uploaded) texture into `dst`. If `src_rect` is Some,
    /// only that source rectangle is copied, scaled into `dst`.
    fn draw_texture(
        &mut self,
        canvas: &mut Canvas<Window>,
        dst: Rect,
        src_rect: Option<Rect>,
    ) -> anyhow::Result<()> {
        let tex = self.texture.as_mut().unwrap();
        if dst.width() >= 3 * OLED_WIDTH {
            tex.set_scale_mode(sdl3::render::ScaleMode::Nearest);
        }
        // Scale the source rect into the destination when only part of the
        // texture is dirty.
        let dst_rect = match src_rect {
            Some(r) => {
                let sx = dst.width() as f32 / OLED_WIDTH as f32;
                let sy = dst.height() as f32 / OLED_HEIGHT as f32;
                Some(sdl3::render::FRect::new(
                    dst.x() as f32 + r.x() as f32 * sx,
                    dst.y() as f32 + r.y() as f32 * sy,
                    r.width() as f32 * sx,
                    r.height() as f32 * sy,
                ))
            }
            None => None,
        };
        let src_frect: Option<sdl3::render::FRect> = src_rect.map(|r| r.into());
        canvas.copy(tex, src_frect, dst_rect)?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn scale(&self) -> u32 { self.scale }
    #[allow(dead_code)]
    pub fn width(&self) -> u32 { OLED_WIDTH * self.scale }
    #[allow(dead_code)]
    pub fn height(&self) -> u32 { OLED_HEIGHT * self.scale }
}

/// Shared OLED state for CPU peripheral access
#[derive(Clone)]
pub struct SharedOled {
    inner: Arc<Mutex<OledState>>,
}

struct OledState {
    framebuffer: Vec<u8>,
    dirty: bool,
}

impl Default for OledState {
    fn default() -> Self {
        Self {
            framebuffer: vec![0u8; OLED_BUFFER_SIZE],
            dirty: false,
        }
    }
}

impl SharedOled {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(OledState::default())),
        }
    }

    /// Execute a closure with mutable access to the framebuffer
    #[allow(dead_code)]
    pub fn with_framebuffer_mut<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        let mut guard = self.inner.lock().unwrap();
        guard.dirty = true;
        f(&mut guard.framebuffer)
    }

    /// Execute a closure with immutable access to the framebuffer
    pub fn with_framebuffer<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&[u8]) -> R,
    {
        let guard = self.inner.lock().unwrap();
        f(&guard.framebuffer)
    }

    pub fn is_dirty(&self) -> bool {
        self.inner.lock().unwrap().dirty
    }

    pub fn clear_dirty(&self) {
        self.inner.lock().unwrap().dirty = false;
    }

    pub fn copy_to_display(&self, display: &mut OledDisplay) {
        self.with_framebuffer(|src| {
            display.framebuffer_mut().copy_from_slice(src);
        });
    }
}