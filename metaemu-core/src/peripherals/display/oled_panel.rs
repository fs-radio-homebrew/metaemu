//! 128x64 1bpp OLED panel with an SSD1309-like command set.
//!
//! Display-side model fed by a transport peripheral (e.g. the 0015 Front
//! Panel Serial Engine in `front_panel.rs`): the transport forwards command
//! and data bytes, the panel keeps the framebuffer.
// ---------------------------------------------------------------------------
// OledPanel: 128x64 1bpp OLED display panel (SSD1309-like)
// ---------------------------------------------------------------------------

/// 128x64 1bpp OLED panel driven by the 3-lane front-panel serial engine.
///
/// The panel receives bytes shifted out by the engine and interprets them
/// as SSD1309-like commands and display data:
///   - `command(byte)` — configures addressing, display on/off, contrast, etc.
///   - `data(byte)` — writes a pixel byte to the framebuffer at the current
///                     page/column address, then advances the address.
///
/// Framebuffer layout: 8 pages x 128 columns, byte = 8 vertical pixels,
/// bit0 = top row of the page; index = page*128 + column.
pub struct OledPanel {
    fb: [u8; 128 * 64 / 8], // 1024 bytes
    page: usize,
    col: usize,
    pub on: bool,
    pub inverted: bool,
    /// Addressing mode: 0 = horizontal, 1 = vertical, 2 = page (default).
    addr_mode: u8,
    col_range: (usize, usize),
    page_range: (usize, usize),
    /// Multi-byte command state: pending command and remaining arg count.
    ssd_cmd: u8,
    ssd_args: u8,
    ssd_arg0: u8,
}

impl OledPanel {
    pub fn new() -> Self {
        Self {
            fb: [0; 128 * 64 / 8],
            page: 0,
            col: 0,
            on: false,
            inverted: false,
            addr_mode: 2, // page mode (SSD1309 power-on default)
            col_range: (0, 127),
            page_range: (0, 7),
            ssd_cmd: 0,
            ssd_args: 0,
            ssd_arg0: 0,
        }
    }

    /// Send a command byte to the panel controller.
    pub fn command(&mut self, c: u8) {
        if self.ssd_args > 0 {
            self.ssd_arg(c);
            return;
        }

        // SSD1309 commands that take one argument byte.
        let n = match c {
            0x20 | 0x21 | 0x22 | 0x81 | 0xA8 | 0xD3 | 0xD5 | 0xD8 | 0xD9 | 0xDA | 0xDB | 0xFD => 1,
            _ => 0,
        };
        if n > 0 {
            self.ssd_cmd = c;
            self.ssd_args = n;
            return;
        }

        match c {
            0xAE => self.on = false, // Display off
            0xAF => self.on = true,  // Display on
            0xA6 => self.inverted = false,
            0xA7 => self.inverted = true,
            0xA4 => {} // Normal display (not all-on)
            0xA5 => {} // All on
            0x40..=0x7F => {} // Set start line (no visible state)
            0xB0..=0xBF => self.page = (c & 0x0F) as usize % 8,
            0x10..=0x1F => self.col = (self.col & 0x0F) | (((c & 0x0F) as usize) << 4),
            0x00..=0x0F => self.col = (self.col & 0xF0) | (c & 0x0F) as usize,
            0x20 => self.addr_mode = 0, // Horizontal addressing
            0x21 => {} // Column range (args follow)
            0x22 => {} // Page range (args follow)
            _ => {} // Bias/ADC/COM dir/power/regulator: no visible state
        }
    }

    fn ssd_arg(&mut self, a: u8) {
        self.ssd_args -= 1;
        let last = self.ssd_args == 0;
        match (self.ssd_cmd, last) {
            (0x20, _) => self.addr_mode = a & 3,
            (0x21, false) => self.ssd_arg0 = a,
            (0x21, true) => {
                self.col_range = (self.ssd_arg0 as usize, a as usize);
                self.col = self.col_range.0;
            }
            (0x22, false) => self.ssd_arg0 = a,
            (0x22, true) => {
                self.page_range = ((self.ssd_arg0 as usize) % 8, (a as usize) % 8);
                self.page = self.page_range.0;
            }
            _ => {} // Contrast, mux ratio, offsets, clocks, precharge, VCOMH...
        }
    }

    /// Send a display data byte to the panel. Written to the framebuffer at
    /// the current page/column, then the address advances per the addressing
    /// mode.
    pub fn data(&mut self, d: u8) {
        if self.col < 128 {
            self.fb[self.page * 128 + self.col] = d;
        }
        match self.addr_mode {
            0 => {
                // Horizontal: column wraps inside the range, advances page.
                if self.col >= self.col_range.1 {
                    self.col = self.col_range.0;
                    self.page = if self.page >= self.page_range.1 {
                        self.page_range.0
                    } else {
                        self.page + 1
                    };
                } else {
                    self.col += 1;
                }
            }
            1 => {
                // Vertical: page wraps first, then advances column.
                if self.page >= self.page_range.1 {
                    self.page = self.page_range.0;
                    self.col = if self.col >= self.col_range.1 {
                        self.col_range.0
                    } else {
                        self.col + 1
                    };
                } else {
                    self.page += 1;
                }
            }
            _ => {
                // Page: column increments, wraps to range start.
                self.col = if self.col >= self.col_range.1 {
                    self.col_range.0
                } else {
                    self.col + 1
                };
            }
        }
    }

    /// Return a copy of the framebuffer (all zeros if the display is off).
    pub fn framebuffer_copy(&self) -> Option<Vec<u8>> {
        if !self.on {
            return Some(vec![0; self.fb.len()]);
        }
        Some(
            self.fb
                .iter()
                .map(|b| if self.inverted { !b } else { *b })
                .collect(),
        )
    }
}
