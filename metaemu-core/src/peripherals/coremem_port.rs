//! Core-memory port window used to transfer words/descriptors into META core memory and poll readiness.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// On-chip core-memory access port (0x04830300, mirrored from the boot
/// descriptor at 0xE00F0000/0x04830000). Image B's copy loop (0xE0000280)
/// programs it to move `D0Ar2` words:
///   +0x00..+0x07  descriptor (mirror of the ROM boot descriptor)
///   +0x08  data window, auto-incrementing (read/write)
///   +0x10  control: bit1 = write, bits[27:20] = bank, bits[15:2] = word addr
///   +0x18  status: bit0 = ready (the loop waits for it before each access)
/// Note: no descriptor is synthesized by this model - the loader places it.
pub struct CoreMemPort {
    base: u32,
    ctrl: u32,
    addr: u32,
    data: u32,
}
impl CoreMemPort {
    pub fn new(base: u32) -> Self { Self { base, ctrl: 0, addr: 0, data: 0 } }
    fn window(&self) -> u32 { 0x8000_0000 + (((self.ctrl >> 20) & 0xFF).wrapping_sub(0x10) << 16) + self.addr }
}
impl Peripheral for CoreMemPort {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let o = (addr - self.base) as usize;
        Ok(match o {
            0x08 => { let v = self.data; self.addr = (self.addr + 4) & 0x3FFFC; self.data = 0; v }
            0x18 => 1, // ready
            0x10 => self.ctrl,
            _ => 0,
        })
    }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let o = (addr - self.base) as usize;
        match o {
            0x08 => { self.data = val; self.addr = (self.addr + 4) & 0x3FFFC; }
            0x10 => { if trace_mmio() { eprintln!("[MMIO] coremem ctrl <- {val:08x}"); } self.ctrl = val; self.addr = val & 0x3FFFC; }
            _ => {}
        }
        Ok(())
    }
    fn name(&self) -> &str { "core-memory port" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 } // 0x04830000..0x048300FF only: +0x100.. is RAM
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn take_bus_writes(&mut self) -> Vec<(u32, u32)> { Vec::new() }
    fn dma_complete(&mut self, _job: &DmaJob) {}
}
