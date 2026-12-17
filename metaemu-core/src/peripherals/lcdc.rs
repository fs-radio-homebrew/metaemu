//! LCDC (LCD Controller) for colour TFT panels (e.g. 0041 RD93i, 0054 Numan One).
//!
//! The LCDC sits at MMIO 0x04000000 and scans a RAM framebuffer (RGB565,
//! row-major) out to the panel.  Register layout per `sdk/docs/DISPLAY.md`:
//!
//!   - 0x04000100 : data/command register
//!   - 0x04000200..0x04000238 : config block (timing, framebuffer base,
//!     enable, …)
//!
//! The firmware programmes the framebuffer base address, resolution and
//! timing, then enables the controller.  Metaemu models the register block
//! and mirrors the RAM framebuffer into the emulated controller so the UI can
//! render it.

use crate::peripherals::{trace_mmio, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

const LCDC_BASE: u32 = 0x0400_0000;

/// LCDC register offsets (all 32-bit), per DISPLAY.md.
mod reg {
    /// Data/command register (0x04000100).
    pub const DATA_CMD: u32 = 0x100;
    /// Config block base (0x04000200).
    pub const CONFIG_BASE: u32 = 0x200;
    /// Config block size (0x200..0x0238 = 56 bytes).
    pub const CONFIG_SIZE: u32 = 0x38;
    /// Known offsets within the config block (tentative, verify with Ghidra).
    pub const CFG_TIMING: u32 = 0x00;
    pub const CFG_FB_BASE_LO: u32 = 0x04;
    pub const CFG_FB_BASE_HI: u32 = 0x08;
    pub const CFG_WIDTH: u32 = 0x0C;
    pub const CFG_HEIGHT: u32 = 0x10;
    pub const CFG_ENABLE: u32 = 0x14;
}

pub struct LcdController {
    base: u32,
    /// Data/command register.
    data_cmd: u32,
    /// Config block (56 bytes).
    config: [u32; reg::CONFIG_SIZE as usize / 4],
    /// Last-scanned framebuffer (RGB565, row-major).
    framebuffer: Vec<u16>,
    /// Frame counter for VBlank generation.
    frame: u64,
    /// Interrupt line (wired to the system IRQ controller by the bus layer).
    irq: Option<Arc<Mutex<crate::peripherals::SystemIrqController>>>,
    irq_num: u32,
}

impl LcdController {
    pub fn new(base: u32) -> Self {
        Self {
            base,
            data_cmd: 0,
            config: [0; reg::CONFIG_SIZE as usize / 4],
            framebuffer: vec![0u16; 320 * 240],
            frame: 0,
            irq: None,
            irq_num: 0,
        }
    }

    /// Called once per emulated frame (approx. 60 Hz).  Asserts VBlank if the
    /// controller is enabled.
    pub fn tick(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        let enabled = self.config[reg::CFG_ENABLE as usize / 4] & 1 != 0;
        if enabled {
            if self.frame % 60 == 0 {
                self.config[reg::CFG_ENABLE as usize / 4] |= 0x01; // VBlank pending
                if self.config[reg::CFG_TIMING as usize / 4] & 1 != 0 {
                    if let Some(irq) = &self.irq {
                        irq.lock().unwrap().irq_line(self.irq_num);
                    }
                }
            }
        }
    }

    /// Replace the framebuffer contents from a slice of RGB565 values.
    /// Called by the UI loop after reading the latest framebuffer from emulated RAM.
    pub fn set_framebuffer(&mut self, data: &[u16]) {
        let n = data.len().min(self.framebuffer.len());
        self.framebuffer[..n].copy_from_slice(&data[..n]);
    }

    pub fn framebuffer(&self) -> &[u16] {
        &self.framebuffer
    }

    pub fn width(&self) -> u32 {
        self.config[reg::CFG_WIDTH as usize / 4].max(320)
    }

    pub fn height(&self) -> u32 {
        self.config[reg::CFG_HEIGHT as usize / 4].max(240)
    }

    pub fn enabled(&self) -> bool {
        self.config[reg::CFG_ENABLE as usize / 4] & 1 != 0
    }

    /// Framebuffer base address from config block.
    pub fn fb_base(&self) -> u32 {
        let lo = self.config[reg::CFG_FB_BASE_LO as usize / 4];
        let hi = self.config[reg::CFG_FB_BASE_HI as usize / 4];
        (hi << 16) | lo
    }
}

impl Peripheral for LcdController {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        if trace_mmio() {
            eprintln!("[LCDC] R {:#x} off={:#x}", addr, offset);
        }
        Ok(match offset {
            reg::DATA_CMD => self.data_cmd,
            offset if offset >= reg::CONFIG_BASE && offset < reg::CONFIG_BASE + reg::CONFIG_SIZE => {
                let idx = (offset - reg::CONFIG_BASE) / 4;
                self.config[idx as usize]
            }
            _ => 0,
        })
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        if trace_mmio() {
            eprintln!("[LCDC] W {:#x} off={:#x} <- {:#x}", addr, offset, val);
        }
        match offset {
            reg::DATA_CMD => {
                self.data_cmd = val;
                trace!("[LCDC] data_cmd <- {:#x}", val);
            }
            offset if offset >= reg::CONFIG_BASE && offset < reg::CONFIG_BASE + reg::CONFIG_SIZE => {
                let idx = (offset - reg::CONFIG_BASE) / 4;
                self.config[idx as usize] = val;
                debug!("[LCDC] config[{:#x}] <- {:#x}", offset - reg::CONFIG_BASE, val);
            }
            _ => {}
        }
        Ok(())
    }

    fn name(&self) -> &str {
        "LCDC (colour TFT controller)"
    }

    fn base_addr(&self) -> u32 {
        self.base
    }

    fn size(&self) -> u32 {
        0x1000
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn framebuffer(&self) -> Option<&[u8]> {
        let (_hdr, aligned, _tlr) = unsafe { self.framebuffer.align_to::<u8>() };
        Some(aligned)
    }

    fn framebuffer_mut(&mut self) -> Option<&mut [u8]> {
        let (_hdr, aligned, _tlr) = unsafe { self.framebuffer.align_to_mut::<u8>() };
        Some(aligned)
    }

    fn framebuffer_copy(&self) -> Option<Vec<u8>> {
        Some(
            self.framebuffer
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect(),
        )
    }
}
