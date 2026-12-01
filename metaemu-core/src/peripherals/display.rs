//! Front-panel OLED display controller (128x64 1bpp framebuffer) handling command sequences and pixel state.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// Front-panel OLED display controller at 0x02062000 (Chorus 3).
/// The firmware initializes it by writing a sequence of commands to registers
/// and then writes a vector of function pointers (interrupt handlers) to
/// 0x04000000. We model a minimal state machine that accepts the init sequence.
/// Includes a 128x64 1bpp framebuffer for rendering.
pub struct DisplayController {
    base: u32,
    /// 1bpp framebuffer: 128x64 = 1024 bytes
    framebuffer: Vec<u8>,
    /// Command register
    cmd_reg: u32,
    /// Data register
    data_reg: u32,
    /// Status register
    status_reg: u32,
}

impl DisplayController {
    pub fn new(base: u32) -> Self {
        Self {
            base,
            framebuffer: vec![0u8; 1024], // 128x64/8
            cmd_reg: 0,
            data_reg: 0,
            status_reg: 0x01, // Ready
        }
    }
}

impl Peripheral for DisplayController {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        match offset {
            0x00 => Ok(self.status_reg),
            0x04 => Ok(self.cmd_reg),
            0x08 => Ok(self.data_reg),
            0x0C => Ok(self.framebuffer.len() as u32),
            _ => Ok(0),
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        match offset {
            0x00 => { self.status_reg = val; }
            0x04 => {
                self.cmd_reg = val;
                // Simple command handling (SSD1309-like)
                match val {
                    0xAE => { self.status_reg &= !0x01; } // Display off
                    0xAF => { self.status_reg |= 0x01; }  // Display on
                    0x20 => { } // Memory mode
                    0xA0..=0xA1 => { } // Segment remap
                    0xC0..=0xC8 => { } // COM scan direction
                    0xDA => { } // COM pins
                    0x81 => { } // Contrast
                    0xD5 => { } // Clock divide
                    0xD9 => { } // Pre-charge
                    0xDB => { } // VCOM detect
                    0x2E => { } // Stop scroll
                    0x2F => { } // Start scroll
                    _ => { }
                }
            }
            0x08 => { self.data_reg = val; }
            _ => {}
        }
        Ok(())
    }

    fn name(&self) -> &str { "Display Controller (NE8251 OLED)" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn framebuffer(&self) -> Option<&[u8]> { Some(&self.framebuffer) }
    fn framebuffer_mut(&mut self) -> Option<&mut [u8]> { Some(&mut self.framebuffer) }
}
