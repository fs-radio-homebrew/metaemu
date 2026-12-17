//! LCDC (LCD Controller) for colour TFT panels (e.g. 0041 RD93i, 0054 Numan One).
//!
//! The LCDC sits at MMIO 0x04000000 and scans a RAM framebuffer (RGB565,
//! row-major) out to the panel.  The firmware programmes the framebuffer base
//! address, resolution and timing registers, then enables the controller.
//!
//! Model:
//!   * readback of the framebuffer from emulated RAM on every frame
//!   * register model matching the FS2026-0500 LCDC (inferred from the 0041
//!     core disassembly; verify against the real datasheet)
//!   * VBlank interrupt generation

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

const LCDC_BASE: u32 = 0x0400_0000;

/// LCDC register offsets (all 32-bit).
mod reg {
    pub const CONTROL: u32 = 0x00;   // bit0: enable, bit1: format (0=RGB565, 1=RGB888)
    pub const STATUS: u32 = 0x04;    // bit0: vblank, bit1: busy
    pub const FB_BASE: u32 = 0x08;   // RAM address of the framebuffer
    pub const FB_WIDTH: u32 = 0x0C;  // pixels
    pub const FB_HEIGHT: u32 = 0x10; // pixels
    pub const H_TIMING: u32 = 0x14;  // pixel clock / hsync / hblank
    pub const V_TIMING: u32 = 0x18;  // vsync / vblank
    pub const INT_EN: u32 = 0x1C;    // interrupt enable
    pub const INT_STAT: u32 = 0x20;  // interrupt status (write-1-clear)
}

pub struct LcdController {
    base: u32,
    /// Registers.
    control: u32,
    status: u32,
    fb_base: u32,
    fb_width: u32,
    fb_height: u32,
    h_timing: u32,
    v_timing: u32,
    int_en: u32,
    int_stat: u32,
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
            control: 0,
            status: 0,
            fb_base: 0,
            fb_width: 320,
            fb_height: 240,
            h_timing: 0,
            v_timing: 0,
            int_en: 0,
            int_stat: 0,
            framebuffer: vec![0u16; 320 * 240],
            frame: 0,
            irq: None,
            irq_num: 0,
        }
    }

    /// Called once per emulated frame (approx. 60 Hz).  Reads the framebuffer
    /// from emulated RAM via the memory system.  The memory system is not
    /// available here (this is a peripheral), so the caller must provide the
    /// latest framebuffer through `set_framebuffer()`.
    pub fn tick(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        if self.control & 1 != 0 {
            // Controller enabled: assert VBlank every ~16 ms (60 Hz).
            if self.frame % 60 == 0 {
                self.status |= 0x01; // VBlank pending
                self.int_stat |= 0x01;
                if self.int_en & 1 != 0 {
                    if let Some(irq) = &self.irq {
                        irq.lock().unwrap().irq_line(self.irq_num);
                    }
                }
            }
            self.status |= 0x02; // busy
        } else {
            self.status &= !0x02;
        }
    }

    /// Replace the framebuffer contents from a slice of RGB565 values.
    pub fn set_framebuffer(&mut self, data: &[u16]) {
        let n = data.len().min(self.framebuffer.len());
        self.framebuffer[..n].copy_from_slice(&data[..n]);
    }

    pub fn framebuffer(&self) -> &[u16] {
        &self.framebuffer
    }

    pub fn width(&self) -> u32 {
        self.fb_width
    }

    pub fn height(&self) -> u32 {
        self.fb_height
    }

    pub fn enabled(&self) -> bool {
        self.control & 1 != 0
    }
}

impl Peripheral for LcdController {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        if trace_mmio() {
            eprintln!("[LCDC] R {:#x} off={:#x}", addr, offset);
        }
        Ok(match offset {
            reg::CONTROL => self.control,
            reg::STATUS => self.status,
            reg::FB_BASE => self.fb_base,
            reg::FB_WIDTH => self.fb_width,
            reg::FB_HEIGHT => self.fb_height,
            reg::H_TIMING => self.h_timing,
            reg::V_TIMING => self.v_timing,
            reg::INT_EN => self.int_en,
            reg::INT_STAT => self.int_stat,
            _ => 0,
        })
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        if trace_mmio() {
            eprintln!("[LCDC] W {:#x} off={:#x} <- {:#x}", addr, offset, val);
        }
        match offset {
            reg::CONTROL => {
                self.control = val;
                if val & 1 != 0 {
                    debug!("[LCDC] enabled, fb_base={:#010x} {}x{}", self.fb_base, self.fb_width, self.fb_height);
                }
            }
            reg::STATUS => {
                // Write-1-clear.
                self.status &= !val;
            }
            reg::FB_BASE => {
                self.fb_base = val;
            }
            reg::FB_WIDTH => {
                self.fb_width = val;
                // Resize framebuffer if needed.
                let new_len = (val as usize) * self.fb_height as usize;
                if new_len != self.framebuffer.len() {
                    self.framebuffer.resize(new_len, 0);
                }
            }
            reg::FB_HEIGHT => {
                self.fb_height = val;
                let new_len = self.fb_width as usize * (val as usize);
                if new_len != self.framebuffer.len() {
                    self.framebuffer.resize(new_len, 0);
                }
            }
            reg::H_TIMING => self.h_timing = val,
            reg::V_TIMING => self.v_timing = val,
            reg::INT_EN => self.int_en = val,
            reg::INT_STAT => {
                // Write-1-clear.
                self.int_stat &= !val;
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
        // Return the RGB565 framebuffer as raw little-endian bytes.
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


