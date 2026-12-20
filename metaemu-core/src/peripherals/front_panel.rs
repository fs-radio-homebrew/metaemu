//! Front-panel serial/OLED/key-matrix peripheral managing display data lanes and panel button/input state.
//!
//! The Front Panel Serial Engine (0x02040000 / 0x02041200) shifts data out
//! on 3 parallel data lanes to an OLED panel. The engine itself only handles
//! register access and lane shifting; the [`OledPanel`] it contains interprets
//! the serial stream as SSD1309-like commands/display data and maintains the
//! 128x64 1bpp framebuffer.
//!
//! Hardware model (0015 Pinell Supersound II):
//!   - 3-lane front-panel engine at 0x02040000, lanes at 0x1204/0x1208/0x120C
//!   - Data port at 0x1210 (write = display shift-out, read = key readback)
//!   - Control register at 0x1010: writes are forwarded as panel commands
//!   - OLED panel: 128x64 1bpp, SSD1309-like command set
//!
//! The panel controller protocol for 0015 has not been recovered from the
//! firmware; this is a faithful structural model (engine → panel → framebuffer)
//! rather than a memory shortcut.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{trace};
use std::sync::{Arc, Mutex};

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

// ---------------------------------------------------------------------------
// FrontPanelSerial: 3-lane serial engine (0x02040000 / 0x02041200)
// ---------------------------------------------------------------------------

/// Front Panel Serial Engine (0x02040000 / 0x02041200).
///
/// Shifts data out on 3 parallel data lanes to an OLED panel. The engine
/// owns an [`OledPanel`] and forwards bytes to it:
///   - Writes to control (0x1010) / config (0x1300) → panel commands
///   - Writes to lane data (0x1204/0x1208/0x120C) / data port (0x1210) → panel data
pub struct FrontPanelSerial {
    base: u32,
    panel: OledPanel,
    // Key readback
    key_queue: Vec<u8>,
    key_shift_reg: u32,
    key_bits_remaining: u32,
    /// ASCII text capture (bytes shifted out on the data lanes).
    text_buf: Vec<u8>,
    // Registers
    ctrl: u32,
    status: u32,
    config: u32,
    count: u32,
    lane_data: [u32; 3], // 0x1204, 0x1208, 0x120C
}

impl FrontPanelSerial {
    pub fn new(base: u32) -> Self {
        Self {
            base,
            panel: OledPanel::new(),
            key_queue: Vec::new(),
            key_shift_reg: 0,
            key_bits_remaining: 0,
            text_buf: Vec::new(),
            ctrl: 0,
            status: 0,
            config: 0,
            count: 0,
            lane_data: [0; 3],
        }
    }

    /// Accumulate one shifted-out byte and emit complete printable lines.
    fn push_tx_byte(&mut self, b: u8) {
        if b == b'\n' {
            if !self.text_buf.is_empty() {
                eprintln!("[PANEL] {}", String::from_utf8_lossy(&self.text_buf));
                self.text_buf.clear();
            }
        } else if b.is_ascii_graphic() || b == b' ' {
            self.text_buf.push(b);
            if self.text_buf.len() >= 160 {
                eprintln!("[PANEL] {}", String::from_utf8_lossy(&self.text_buf));
                self.text_buf.clear();
            }
        } else if !self.text_buf.is_empty() {
            eprintln!("[PANEL] {}", String::from_utf8_lossy(&self.text_buf));
            self.text_buf.clear();
        }
    }

    pub fn push_key(&mut self, key: u8) {
        self.key_queue.push(key);
    }

    pub fn push_encoder(&mut self, delta: i8) {
        if delta > 0 {
            self.key_queue.push(0x80); // Encoder CW
        } else {
            self.key_queue.push(0x81); // Encoder CCW
        }
    }

    pub fn push_volume(&mut self, delta: i8) {
        if delta > 0 {
            self.key_queue.push(0x82); // Volume up
        } else {
            self.key_queue.push(0x83); // Volume down
        }
    }
}

impl Peripheral for FrontPanelSerial {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        match offset {
            0x1010 => Ok(self.ctrl),      // Control
            0x101C => Ok(self.ctrl),      // Control alias
            0x1024 => Ok(self.status),    // Enable/status
            0x1200 => Ok(self.count),     // Count
            0x1204 => Ok(self.lane_data[0]), // Lane 0 data
            0x1208 => Ok(self.lane_data[1]), // Lane 1 data
            0x120C => Ok(self.lane_data[2]), // Lane 2 data
            0x1210 => { // Read data (key readback)
                if self.key_bits_remaining > 0 {
                    let bit = (self.key_shift_reg >> 31) & 1;
                    self.key_shift_reg <<= 1;
                    self.key_bits_remaining -= 1;
                    Ok(bit)
                } else if let Some(key) = self.key_queue.pop() {
                    self.key_shift_reg = (key as u32) << 25; // 7 bits at top
                    self.key_bits_remaining = 7;
                    let bit = (self.key_shift_reg >> 31) & 1;
                    self.key_shift_reg <<= 1;
                    self.key_bits_remaining -= 1;
                    Ok(bit)
                } else {
                    Ok(0) // No key pending
                }
            }
            0x1214 => Ok(self.status),    // Read status
            0x1300 => Ok(self.config),    // Config
            0x1340 => Ok(self.config),    // Config alias
            0x1344 => Ok(0x01),           // Wait/status - bit 0 = ready
            _ => {
                trace!("FrontPanel read unmapped offset {:04X}", offset);
                Ok(0)
            }
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        match offset {
            0x1010 | 0x101C => { // Control: forwarded as a panel command byte
                self.ctrl = val;
                self.panel.command(val as u8);
                trace!("FrontPanel CTRL = {:08X} (panel cmd {:02X})", val, val as u8);
            }
            0x1024 => { // Enable
                self.status = val;
                trace!("FrontPanel ENABLE = {:08X}", val);
            }
            0x1200 => { // Count
                self.count = val;
            }
            0x1204 => { self.lane_data[0] = val; self.panel.data(val as u8); self.push_tx_byte(val as u8); }
            0x1208 => { self.lane_data[1] = val; self.panel.data(val as u8); self.push_tx_byte(val as u8); }
            0x120C => { self.lane_data[2] = val; self.panel.data(val as u8); self.push_tx_byte(val as u8); }
            0x1300 | 0x1340 => { // Config: forwarded as a panel command byte
                self.config = val;
                self.panel.command(val as u8);
                trace!("FrontPanel CONFIG = {:08X} (panel cmd {:02X})", val, val as u8);
            }
            0x1210 => { // Write data (display shift-out) → panel data byte
                self.panel.data(val as u8);
                self.push_tx_byte(val as u8);
                trace!("FrontPanel TX data: {:08X}", val);
            }
            _ => {
                trace!("FrontPanel write unmapped offset {:04X} = {:08X}", offset, val);
            }
        }
        Ok(())
    }

    fn name(&self) -> &str { "Front Panel Serial Engine" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x10000 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn framebuffer_copy(&self) -> Option<Vec<u8>> { self.panel.framebuffer_copy() }
}
