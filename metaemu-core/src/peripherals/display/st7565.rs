//! ST7565-class / SSD1309 128x64 monochrome panel on the SPIM bus.
//! 0037 (Roberts) imageA drives an ST7565-class controller; 0286 (TechniSat
//! DigitRadio 580) an SSD1309 with the same wiring and page/column commands.
//! The SSD1309 dialect is detected from its first SSD-only command (FD/D5/
//! A8/D3/DA/D9/DB/8D) and adds multi-byte commands (args) and memory
//! addressing modes (20 mode, 21 col range, 22 page range). 0286 init:
//! FD 12 AE D5 A0 A8 3F D3 00 40 D8 04 20 02 A0 C0 DA 12 81 FF D9 82 DB 34
//! A4 A6 21 00 7F A1 C8 21 00 7F AF.
//! 0037 imageA display_oled
//! ST7565 init: E2 A2 A0 C8 25 81 24 F8 00 2F AF A4 40 B0 00 10 A6.
//! Wiring observed in imageA:
//!   CS  = GPIO bank1 pin7 (0x02051004, active low)
//!   D/C = GPIO bank8 pin10 (0x02058004): 0 = command, 1 = data
//! Framebuffer layout: 8 pages x 128 columns, byte = 8 vertical pixels,
//! bit0 = top row of the page; index = page*128 + column.
//! The panel is exposed to the UI through `LcdPanel` (emulator-private window
//! 0x03FFE000) via `Peripheral::framebuffer_copy`.

use crate::peripherals::Peripheral;
use std::sync::{Arc, Mutex};

pub const LCD_W: usize = 128;
pub const LCD_PAGES: usize = 8;
pub const LCD_PANEL_BASE: u32 = 0x03FF_E000;

pub struct St7565 {
    pub fb: Vec<u8>,
    page: usize,
    col: usize,
    pub on: bool,
    pub inverted: bool,
    pub all_on: bool,
    pub start_line: u8,
    expect_arg: bool, // next command byte is an argument (0x81 contrast, 0xF8 booster)
    pub frames: u64,
    /// SSD1309 command dialect detected.
    pub ssd: bool,
    /// Controller fixed by the board config (`flags: [st7565]`, `[ssd1309]`, ...):
    /// no detection from the command stream.
    pub fixed: bool,
    /// SSD1309: pending command and its remaining argument bytes.
    ssd_cmd: u8,
    ssd_args: u8,
    ssd_arg0: u8,
    /// SSD1309 addressing: 0 horizontal, 1 vertical, 2 page (default).
    addr_mode: u8,
    col_range: (usize, usize),
    page_range: (usize, usize),
    /// First RAM column shown on the glass: 0 for 128-column controllers,
    /// 2 for the SSD1305 (132-column RAM) of 0052, whose driver writes pages
    /// starting at column 2.
    pub col_offset: usize,
}

impl Default for St7565 {
    fn default() -> Self {
        Self { fb: vec![0; LCD_W * LCD_PAGES], page: 0, col: 0, on: false, inverted: false, all_on: false, start_line: 0, expect_arg: false, frames: 0, ssd: false, fixed: false, ssd_cmd: 0, ssd_args: 0, ssd_arg0: 0, addr_mode: 2, col_range: (0, LCD_W - 1), page_range: (0, LCD_PAGES - 1), col_offset: 0 }
    }
}

impl St7565 {
    pub fn command(&mut self, c: u8) {
        if crate::env_flag!("METAEMU_TRACE_LCD") { eprintln!("[LCD] cmd {:02x}", c); }
        if self.expect_arg { self.expect_arg = false; return; }
        if self.ssd_args > 0 { self.ssd_arg(c); return; }
        if !self.ssd && !self.fixed && matches!(c, 0xFD | 0xD5 | 0xA8 | 0xD3 | 0xDA | 0xD9 | 0xDB | 0x8D) { self.ssd = true; }
        if self.ssd {
            // Commands with arguments (SSD1309 datasheet).
            // SSD1305 adds 0x91 (look-up table, 4 args), 0x82 (colour-bank
            // contrast) and 0xAD (master configuration).
            let n = match c { 0x91 => 4, 0x21 | 0x22 => 2, 0x20 | 0x81 | 0x82 | 0x8D | 0xA8 | 0xAD | 0xD3 | 0xD5 | 0xD8 | 0xD9 | 0xDA | 0xDB | 0xFD => 1, _ => 0 };
            if n > 0 { self.ssd_cmd = c; self.ssd_args = n; return; }
            // 0x26..0x2F scroll/0xE3 NOP: no visible state here.
            if matches!(c, 0x23..=0x3F) || c == 0xE3 { return; }
        }
        match c {
            0xAE => self.on = false,
            0xAF => self.on = true,
            0xA6 => self.inverted = false,
            0xA7 => self.inverted = true,
            0xA4 => self.all_on = false,
            0xA5 => self.all_on = true,
            0x40..=0x7F => self.start_line = c & 0x3F,
            0xB0..=0xBF => self.page = (c & 0x0F) as usize % LCD_PAGES,
            0x10..=0x1F => self.col = (self.col & 0x0F) | (((c & 0x0F) as usize) << 4),
            0x00..=0x0F => self.col = (self.col & 0xF0) | (c & 0x0F) as usize,
            0x81 | 0xF8 => self.expect_arg = true,
            0xE2 => { self.page = 0; self.col = 0; self.start_line = 0; }
            _ => {} // bias/ADC/COM dir/power/regulator: no visible state
        }
    }
    fn ssd_arg(&mut self, a: u8) {
        self.ssd_args -= 1;
        let last = self.ssd_args == 0;
        match (self.ssd_cmd, last) {
            (0x20, _) => self.addr_mode = a & 3,
            (0x21, false) | (0x22, false) => self.ssd_arg0 = a,
            (0x21, true) => {
                self.col_range = (self.ssd_arg0 as usize, a as usize);
                self.col = self.col_range.0;
            }
            (0x22, true) => {
                self.page_range = ((self.ssd_arg0 as usize) % LCD_PAGES, (a as usize) % LCD_PAGES);
                self.page = self.page_range.0;
            }
            _ => {} // contrast, mux ratio, offsets, clocks, precharge, VCOMH...
        }
    }
    pub fn data(&mut self, d: u8) {
        let x = self.col.wrapping_sub(self.col_offset);
        if x < LCD_W { self.fb[self.page * LCD_W + x] = d; }
        self.frames += 1;
        if crate::env_flag!("METAEMU_TRACE_LCD_DATA") { eprintln!("[LCD] data p{} c{} {:02x}", self.page, self.col, d); }
        if !self.ssd { self.col += 1; return; }
        match self.addr_mode {
            // Horizontal: column wraps inside the range and advances the page.
            0 => {
                if self.col >= self.col_range.1 {
                    self.col = self.col_range.0;
                    self.page = if self.page >= self.page_range.1 { self.page_range.0 } else { self.page + 1 };
                } else { self.col += 1; }
            }
            // Vertical: page advances first.
            1 => {
                if self.page >= self.page_range.1 {
                    self.page = self.page_range.0;
                    self.col = if self.col >= self.col_range.1 { self.col_range.0 } else { self.col + 1 };
                } else { self.page += 1; }
            }
            // Page mode: column increments, wraps to the range start.
            _ => { self.col = if self.col >= self.col_range.1 { self.col_range.0 } else { self.col + 1 }; }
        }
    }
}

/// UI-facing window for the panel framebuffer.
pub struct LcdPanel(pub Arc<Mutex<St7565>>);

impl Peripheral for LcdPanel {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let l = self.0.lock().unwrap();
        Ok(match addr - LCD_PANEL_BASE { 0 => l.on as u32 | (l.inverted as u32) << 1, 4 => l.frames as u32, _ => 0 })
    }
    fn write32(&mut self, _addr: u32, _val: u32) -> Result<(), String> { Ok(()) }
    fn name(&self) -> &str { "LCD panel (ST7565/SSD1309)" }
    fn base_addr(&self) -> u32 { LCD_PANEL_BASE }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn framebuffer_copy(&self) -> Option<Vec<u8>> {
        let l = self.0.lock().unwrap();
        if !l.on { return Some(vec![0; l.fb.len()]); }
        Some(l.fb.iter().map(|b| if l.all_on { 0xFF } else if l.inverted { !b } else { *b }).collect())
    }
}
