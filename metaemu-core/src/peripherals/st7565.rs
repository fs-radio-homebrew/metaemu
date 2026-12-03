//! ST7565-class 128x64 monochrome panel on the SPIM bus (imageA display_oled:
//! "ST7565-class" init sequence E2 A2 A0 C8 25 81 24 F8 00 2F AF A4 40 B0 00 10 A6).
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
}

impl Default for St7565 {
    fn default() -> Self {
        Self { fb: vec![0; LCD_W * LCD_PAGES], page: 0, col: 0, on: false, inverted: false, all_on: false, start_line: 0, expect_arg: false, frames: 0 }
    }
}

impl St7565 {
    pub fn command(&mut self, c: u8) {
        if self.expect_arg { self.expect_arg = false; return; }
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
    pub fn data(&mut self, d: u8) {
        if self.col < LCD_W { self.fb[self.page * LCD_W + self.col] = d; }
        self.col += 1;
        self.frames += 1;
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
    fn name(&self) -> &str { "LCD panel (ST7565)" }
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
