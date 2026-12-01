//! Front-panel serial/OLED/key-matrix peripheral managing display data lanes and panel button/input state.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// Front Panel Serial Engine (0x02040000 / 0x02041200)
/// Handles OLED display (3 data lanes) and key readback
pub struct FrontPanelSerial {
    base: u32,
    // Display
    framebuffer: [u8; 128 * 64 / 8], // 128x64 1bpp
    fb_dirty: bool,
    // Key readback
    key_queue: Vec<u8>,
    key_shift_reg: u32,
    key_bits_remaining: u32,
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
            framebuffer: [0; 128 * 64 / 8],
            fb_dirty: false,
            key_queue: Vec::new(),
            key_shift_reg: 0,
            key_bits_remaining: 0,
            ctrl: 0,
            status: 0,
            config: 0,
            count: 0,
            lane_data: [0; 3],
        }
    }

    pub fn framebuffer(&self) -> &[u8] {
        &self.framebuffer
    }

    pub fn framebuffer_mut(&mut self) -> &mut [u8] {
        self.fb_dirty = true;
        &mut self.framebuffer
    }

    pub fn is_dirty(&self) -> bool {
        self.fb_dirty
    }

    pub fn clear_dirty(&mut self) {
        self.fb_dirty = false;
    }

    pub fn push_key(&mut self, key: u8) {
        self.key_queue.push(key);
    }

    pub fn push_encoder(&mut self, delta: i8) {
        // Encode as two key events for CW/CCW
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
                    // Load 7-bit key code (MSB first)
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
            0x1010 | 0x101C => { // Control
                self.ctrl = val;
                trace!("FrontPanel CTRL = {:08X}", val);
            }
            0x1024 => { // Enable
                self.status = val;
                trace!("FrontPanel ENABLE = {:08X}", val);
            }
            0x1200 => { // Count
                self.count = val;
            }
            0x1204 => { self.lane_data[0] = val; }
            0x1208 => { self.lane_data[1] = val; }
            0x120C => { self.lane_data[2] = val; }
            0x1300 | 0x1340 => { // Config
                self.config = val;
            }
            0x1210 => { // Write data (display shift-out)
                // In real HW, this shifts data out to OLED
                // For emulation, we could accumulate into framebuffer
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
}
