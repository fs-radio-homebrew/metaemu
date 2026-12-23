//! Colour TFT driven by bit-banged SPI on the GPIO banks (0041 Roberts Stream 93i).
//!
//! Recovered from a 250M-instruction MMIO trace of 0041 V2.10.13c (EX67611):
//! the panel is not on the LCDC (0x04000000 only sees cache operations) but
//! on write-masked GPIO lines (`reg = mask << 16 | level`):
//!   - SCK  = bank 1 pin 3 (0x02051004 bit 3), data sampled on the rising edge
//!   - MOSI = bank 1 pin 4, MSB first, 8-bit words
//!   - D/C  = bank 8 pin 10 (0x02058004 bit 10): low = register index, high = data
//! The register map is a Himax HX8347 one: 8-bit register index, one 8-bit
//! value each (0xE2..0xEB oscillator/power, 0x40..0x5D gamma, 0x16 MADCTL,
//! 0x17 COLMOD, 0x28 display control), window in 0x02..0x09 (column start
//! hi/lo, column end hi/lo, row start hi/lo, row end hi/lo), then register
//! 0x22 (SRAM write) receives RGB565 pixels, big-endian (high byte first),
//! filling the window row by row. The window is 240 columns x 320 rows with
//! MADCTL = 0x08 (BGR, no row/column exchange): the module is a portrait
//! panel mounted landscape and the firmware draws rotated, so the picture
//! shown to the user is the panel RAM transposed (rows become columns), with
//! red and blue swapped.
//!
//! Only the boot loader (splash) bit-bangs the bus: once the core runs, it
//! drives the same controller from the SPI1 master (0x02043300, CS bank 1
//! pin 7, same D/C pin), see `Spi1Bus::shift_out`.

use crate::peripherals::Peripheral;
use std::sync::{Arc, Mutex};

pub const TFT_PANEL_BASE: u32 = 0x03FF_D000;
/// Image as shown to the user: the module is a 240x320 portrait panel
/// mounted landscape, so its RAM is rotated into a 320x240 picture.
pub const TFT_W: usize = 320;
pub const TFT_H: usize = 240;
/// Panel RAM geometry: 240 columns x 320 rows (window 0..0xEF x 0..0x13F).
const RAM_W: usize = 240;
const RAM_H: usize = 320;

const SCK: (usize, u32) = (1, 3);
const MOSI: (usize, u32) = (1, 4);
const DC: (usize, u32) = (8, 10);
/// HX8347: register that receives the pixel stream.
const MEM_WRITE: u8 = 0x22;
/// ST7789 (MIPI DCS): column/row address set, memory write, MADCTL.
const ST_CASET: u8 = 0x2A;
const ST_RASET: u8 = 0x2B;
const ST_RAMWR: u8 = 0x2C;
const ST_MADCTL: u8 = 0x36;

pub struct TftGpio {
    /// Set when the board declares a `tft_panel`; otherwise pin traffic is ignored.
    pub enabled: bool,
    levels: [u32; 16],
    shift: u8,
    nbits: u8,
    cmd: u8,
    /// Last value written to each register (index-only protocol: one byte).
    pub regs: [u8; 256],
    fb: Vec<u16>,
    /// Current write position (x, y) inside the window.
    x: usize,
    y: usize,
    hi: Option<u8>,
    /// ST7789 dialect (multi-byte DCS commands) detected from the stream.
    pub st7789: bool,
    /// Controller fixed by the board config (`flags: [hx8347]` / `[st7789]`):
    /// no detection from the stream.
    pub fixed: bool,
    /// Parameter index since the last command (ST7789).
    narg: usize,
    caset: [u8; 4],
    raset: [u8; 4],
    madctl: u8,
    /// Pixel bytes received (all frames).
    pub pixel_bytes: u64,
}

impl Default for TftGpio {
    fn default() -> Self {
        Self { enabled: false, levels: [0; 16], shift: 0, nbits: 0, cmd: 0, regs: [0; 256],
               fb: vec![0; RAM_W * RAM_H], x: 0, y: 0, hi: None, st7789: false, fixed: false, narg: 0,
               caset: [0, 0, 0, (RAM_W - 1) as u8], raset: [0, 0, ((RAM_H - 1) >> 8) as u8, (RAM_H - 1) as u8], madctl: 0, pixel_bytes: 0 }
    }
}

impl TftGpio {
    fn level(&self, (b, p): (usize, u32)) -> bool { self.levels[b] & (1 << p) != 0 }

    /// New output levels of GPIO bank `b` (after the masked write).
    pub fn bank_write(&mut self, b: usize, out: u32) {
        if !self.enabled || b >= self.levels.len() { return; }
        let (sck_before, dc_before) = (self.level(SCK), self.level(DC));
        self.levels[b] = out;
        // Every byte has its own D/C phase: resynchronise the bit counter on
        // each D/C edge so a missed clock cannot shift the rest of the stream.
        if self.level(DC) != dc_before { self.nbits = 0; self.shift = 0; }
        if b == SCK.0 && !sck_before && self.level(SCK) {
            self.shift = self.shift << 1 | self.level(MOSI) as u8;
            self.nbits += 1;
            if self.nbits == 8 {
                let (x, dc) = (self.shift, self.level(DC));
                self.nbits = 0;
                self.byte(dc, x);
            }
        }
    }

    /// One byte received by the controller (`data` = D/C level), from the
    /// bit-banged GPIO stream or from the SPI1 master.
    pub fn byte(&mut self, data: bool, x: u8) {
        let trace = crate::env_flag!("METAEMU_TRACE_TFT");
        if !data {
            self.cmd = x;
            self.narg = 0;
            // Commands an HX8347 never receives: the panel speaks MIPI DCS (ST7789).
            if !self.fixed && matches!(x, ST_CASET | ST_RASET | ST_RAMWR | 0x3A | 0xB2) { self.st7789 = true; }
            let mem = if self.st7789 { ST_RAMWR } else { MEM_WRITE };
            if x == mem { let (xs, _, ys, _) = self.window(); self.x = xs; self.y = ys; self.hi = None; }
            if trace { eprintln!("[TFT] reg {:02x}", x); }
            return;
        }
        let mem = if self.st7789 { ST_RAMWR } else { MEM_WRITE };
        if self.cmd != mem {
            self.regs[self.cmd as usize] = x;
            if self.st7789 {
                match self.cmd {
                    ST_CASET if self.narg < 4 => self.caset[self.narg] = x,
                    ST_RASET if self.narg < 4 => self.raset[self.narg] = x,
                    ST_MADCTL => self.madctl = x,
                    _ => {}
                }
                self.narg += 1;
            }
            if trace { eprintln!("[TFT] reg {:02x} = {:02x}", self.cmd, x); }
            return;
        }
        self.pixel_bytes += 1;
        match self.hi.take() {
            None => self.hi = Some(x),
            Some(h) => {
                // The ST7789 products all set MADCTL = 0x80 (MY) because their
                // glass is mounted with the opposite row order: the logical
                // row is already the one the user sees (undoing MY mirrored
                // the splash and the UI text of 0445/0612/0659/0748/0770/
                // 0783/0789).
                let row = self.y;
                if self.x < RAM_W && row < RAM_H { self.fb[row * RAM_W + self.x] = (h as u16) << 8 | x as u16; }
                let (xs, xe, ys, ye) = self.window();
                if self.x >= xe { self.x = xs; self.y = if self.y >= ye { ys } else { self.y + 1 }; } else { self.x += 1; }
            }
        }
    }

    /// Window (x start, x end, y start, y end): HX8347 registers 0x02..0x09,
    /// ST7789 CASET/RASET parameters.
    fn window(&self) -> (usize, usize, usize, usize) {
        if self.st7789 {
            let w = |a: &[u8; 4], i: usize| (a[i] as usize) << 8 | a[i + 1] as usize;
            return (w(&self.caset, 0), w(&self.caset, 2), w(&self.raset, 0), w(&self.raset, 2));
        }
        let r = |a: usize| (self.regs[a] as usize) << 8 | self.regs[a + 1] as usize;
        (r(2), r(4), r(6), r(8))
    }

    /// Picture as seen on the radio (TFT_W x TFT_H, RGB565), transposed from
    /// the panel RAM. MADCTL (0x16) bit 3 = BGR: the glass swaps red and blue.
    pub fn picture(&self) -> Vec<u16> {
        let bgr = if self.st7789 { self.madctl & 0x08 != 0 } else { self.regs[0x16] & 0x08 != 0 };
        let mut out = vec![0u16; TFT_W * TFT_H];
        for y in 0..TFT_H {
            for x in 0..TFT_W {
                // Transposed: picture column x = panel row x, picture row y =
                // panel column y (checked on the 0041 splash: text reads left to
                // right, its reflection below).
                let v = self.fb[x * RAM_W + y];
                out[y * TFT_W + x] = if bgr { (v & 0x07E0) | (v >> 11) | (v << 11) } else { v };
            }
        }
        out
    }
}

/// `tft_panel` mirror: exposes the panel RAM (RGB565, little-endian bytes)
/// to the UI and the CLI. +0 = enabled, +4 = pixel bytes received.
pub struct TftPanel(pub Arc<Mutex<TftGpio>>);

impl Peripheral for TftPanel {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let t = self.0.lock().unwrap();
        Ok(match addr - TFT_PANEL_BASE { 0 => t.enabled as u32, 4 => t.pixel_bytes as u32, _ => 0 })
    }
    fn write32(&mut self, _addr: u32, _val: u32) -> Result<(), String> { Ok(()) }
    fn name(&self) -> &str { "TFT panel mirror (GPIO bit-bang SPI)" }
    fn base_addr(&self) -> u32 { TFT_PANEL_BASE }
    fn size(&self) -> u32 { 0x1000 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn framebuffer_copy(&self) -> Option<Vec<u8>> {
        Some(self.0.lock().unwrap().picture().iter().flat_map(|v| v.to_le_bytes()).collect())
    }
}
