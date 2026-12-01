//! Indirect function-pointer table peripheral used by firmware to register and resolve runtime callbacks.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use std::collections::HashMap;
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// Function pointer table at 0x04000000.
/// The firmware writes the base address 0x04000000 to register 0x02047150
/// and then populates/reads function pointers at 0x04000004, 0x04000008, etc.
/// Workaround: firmware writes all entries to offset 0; auto-increment write pointer.
pub struct FunctionTable {
    base: u32,
    data: Vec<u32>,
    write_idx: usize,
}

impl FunctionTable {
    pub fn new(base: u32, size: u32) -> Self {
        Self { base, data: vec![0u32; (size / 4) as usize], write_idx: 0 }
    }
}

impl Peripheral for FunctionTable {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = (addr - self.base) / 4;
        if (offset as usize) < self.data.len() {
            let val = self.data[offset as usize];
            if offset >= 15 && offset <= 24 {
                eprintln!("[FunctionTable] Read display idx={} (addr={:#x}) = {:#x}", offset, addr, val);
            }
            Ok(val)
        } else {
            eprintln!("[FunctionTable] Read offset={} (addr={:#x}) = 0 (out of bounds)", offset, addr);
            Ok(0)
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = (addr - self.base) / 4;
        if (offset as usize) < self.data.len() {
            // Workaround: firmware writes all entries to base address (offset 0).
            // Auto-increment write index to populate sequential slots.
            let idx = if offset == 0 && self.write_idx > 0 {
                self.write_idx
            } else {
                offset as usize
            };
            if idx < self.data.len() {
                self.data[idx] = val;
                if offset == 0 {
                    self.write_idx = (self.write_idx + 1).min(self.data.len() - 1);
                }
            }
            eprintln!("[FunctionTable] Write offset={} -> idx={} (addr={:#x}) = {:#x}", offset, idx, addr, val);
        }
        Ok(())
    }

    fn name(&self) -> &str { "Function Pointer Table" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { (self.data.len() * 4) as u32 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}
