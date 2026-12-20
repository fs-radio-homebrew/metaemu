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
use crate::peripherals::display::OledPanel;
use std::sync::{Arc, Mutex};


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
