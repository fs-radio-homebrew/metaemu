//! System control words at 0x02000000 (first 0x100 bytes), reconstructed from
//! ROM/imageB/imageA accesses (see sdk/docs/IMAGEB_0037.md):
//!   +0x04 reset / LED strobe (imageB panic_blink_loop toggles it)
//!   +0x08 boot-mode scratch (0x10/0x30/0x40)
//!   +0x48/+0x4C SPI pin-mux, +0x70..+0x78 clock/pad control (imageA main)
//! Modelled as plain read/write storage; the USB controller is at 0x0200C000.
//!
//! +0x08 bits[5:4] also read back a hardware run-mode input when the stored
//! value leaves them clear. The 0286 core clears the scratch low byte at the
//! start of main (0x8003EDD8) and later tests `(scratch & 0x30) == 0x20`
//! (0x8003EE04 via 0xB0417E78). 0x20 = software-update boot: main skips
//! audioSyncInit and the UI starts with ISU runMode 3 ("Starting software
//! update..."). Default 0 (normal boot); METAEMU_SYSCTL_MODE=20 selects it.

use crate::peripherals::{trace_mmio, Peripheral};

pub struct SysCtrl { base: u32, regs: [u32; 0x40], run_mode: u32 }

impl SysCtrl {
    pub fn new(base: u32) -> Self {
        let run_mode = std::env::var("METAEMU_SYSCTL_MODE").ok()
            .and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok())
            .unwrap_or(0) & 0x30;
        Self { base, regs: [0; 0x40], run_mode }
    }
}

impl Peripheral for SysCtrl {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let idx = ((addr - self.base) / 4) as usize & 0x3F;
        let v = self.regs[idx];
        Ok(if idx == 2 && v & 0x30 == 0 { v | self.run_mode } else { v })
    }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        if trace_mmio() { eprintln!("[SYSCTL] W {:#x} <- {:#x}", addr, val); }
        let idx = ((addr - self.base) / 4) as usize & 0x3F;
        // +0x04 bit0 = SoC reset strobe. imageB's abort/reset loop (0x264)
        // pulses it after storing the boot mode in +0x08 (0x10 = USB DFU).
        // With no boot mode set the loop is the panic blink: no reset.
        if idx == 1 && val & 1 != 0 && self.regs[2] != 0 {
            let flags = self.regs[2] << 16;
            eprintln!("[SYSCTL] soft reset requested, boot mode {:#x} -> flags {:#x}", self.regs[2], flags);
            self.regs[2] = 0;
            crate::peripherals::request_soft_reset(flags);
        }
        self.regs[idx] = val;
        Ok(())
    }
    fn name(&self) -> &str { "System control" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}
