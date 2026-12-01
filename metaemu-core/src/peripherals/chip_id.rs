//! Chorus 3 chip ID / boot-descriptor register block (0x04830000).
//!
//! The on-chip ROM boot descriptor (0x100 bytes at 0xE00F0000) is copied by
//! image B to 0x04830000 (0xE000048C). The block is RAM-backed: image B and
//! stage3 read/write descriptor fields (e.g. +0x38 clock/PLL status, +0x60
//! flash type, +0x88 boot-script address, +0xC8 SPI config) and poll them for
//! hardware-ready handshakes. The core-memory copy port lives separately at
//! 0x04830300 (see coremem_port.rs).

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

pub struct ChipId {
    base: u32,
    id: u32,
    revision: u32,
    /// RAM backing for the 0x300-byte descriptor region (0x00..0x2FF).
    regs: Vec<u8>,
}

impl ChipId {
    pub fn new(base: u32, id: u32, revision: u32) -> Self {
        let mut regs = vec![0u8; 0x300];
        // Default id/revision; image B overwrites with the real descriptor.
        regs[0x00..0x04].copy_from_slice(&id.to_le_bytes());
        regs[0x30..0x34].copy_from_slice(&revision.to_le_bytes());
        Self { base, id, revision, regs }
    }
}

impl Peripheral for ChipId {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = (addr - self.base) as usize;
        // +0x38 is a hardware status register (mirror of the core-memory port
        // ready/busy line): stage3 polls it for != 0 (transfer complete). The
        // core-memory port (0x04830300, +0x318) is always ready in this model,
        // so report ready here too rather than the (zero) descriptor byte.
        if offset == 0x38 { return Ok(1); }
        if trace_mmio() { eprintln!("[CHIPID] R {:#x} = {:#x}", addr, self.regs.get(offset).copied().unwrap_or(0)); }
        if offset + 4 <= self.regs.len() {
            Ok(u32::from_le_bytes([self.regs[offset], self.regs[offset+1], self.regs[offset+2], self.regs[offset+3]]))
        } else {
            Ok(0)
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = (addr - self.base) as usize;
        if trace_mmio() { eprintln!("[CHIPID] W {:#x} <- {:#x}", addr, val); }
        if offset + 4 <= self.regs.len() {
            self.regs[offset..offset+4].copy_from_slice(&val.to_le_bytes());
        }
        if offset == 0x30 {
            trace!("ChipID: clock/subsystem enable write {:08X}", val);
        }
        Ok(())
    }

    fn name(&self) -> &str { "Chip ID / Revision" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x300 } // 0x04830000..0x048302FF (core-memory port is 0x04830300+)
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn take_bus_writes(&mut self) -> Vec<(u32, u32)> { Vec::new() }
    fn dma_complete(&mut self, _job: &DmaJob) {}
}