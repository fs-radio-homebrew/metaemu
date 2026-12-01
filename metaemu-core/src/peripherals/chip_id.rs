//! Chorus 3 chip ID and revision register block read during OS/firmware hardware identification.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// Chip ID / Revision (0x04830000)
/// Read by KRN_startOS to check core revision
pub struct ChipId {
    base: u32,
    id: u32,
    revision: u32,
    /// Core-memory access port (+0x308 data, +0x310 control, +0x318 status),
    /// used by image B (0xE0000280) to load code into the META core SRAM:
    ///   ctrl bit1 = write, bits[27:20] = bank (0x10+k -> 0x80000000+k*64K),
    ///   bits[15:2] = word address; each data write stores one word and
    ///   auto-increments; status bit0 = ready.
    port_ctrl: u32,
    port_addr: u32,
    bus_writes: Vec<(u32, u32)>,
}

impl ChipId {
    pub fn new(base: u32, id: u32, revision: u32) -> Self {
        Self { base, id, revision, port_ctrl: 0, port_addr: 0, bus_writes: Vec::new() }
    }
    fn port_target(ctrl: u32) -> u32 {
        let bank = (ctrl >> 20) & 0xFF;
        0x8000_0000u32.wrapping_add(bank.wrapping_sub(0x10) << 16) | (ctrl & 0xFFFC)
    }
}

impl Peripheral for ChipId {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        match offset {
            0x00 => Ok(self.id),
            0x30 => Ok(self.revision), // 0x04830030 - clock/subsystem enable
            0x310 => Ok(self.port_ctrl),
            0x318 => Ok(1), // core-memory port ready (transfers complete immediately)
            _ => Ok(0),
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        match offset {
            0x310 => { self.port_ctrl = val; self.port_addr = Self::port_target(val); }
            0x308 if self.port_ctrl & 2 != 0 => {
                self.bus_writes.push((self.port_addr, val));
                // Auto-increment inside the 64 KiB bank window.
                self.port_addr = (self.port_addr & !0xFFFF) | (self.port_addr.wrapping_add(4) & 0xFFFF);
            }
            _ => {}
        }
        if offset == 0x30 {
            // Clock enable write
            trace!("ChipID: Clock enable write {:08X}", val);
        }
        Ok(())
    }

    fn take_bus_writes(&mut self) -> Vec<(u32, u32)> { std::mem::take(&mut self.bus_writes) }
    fn name(&self) -> &str { "Chip ID / Revision" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x300 } // 0x04830000..0x048302FF (0x300+ is the core-memory port)
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}
