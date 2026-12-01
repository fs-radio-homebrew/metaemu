//! AT45 DataFlash controller (528-byte page mode, AT45DB521/528) for flash storage reads and status polling.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// AT45 DataFlash peripheral (528-byte page mode, AT45DB521/528)
/// MMIO at 0x0200_0000 (BSP window) - SPI DataFlash controller
pub struct At45Flash {
    base: u32,
    /// Raw flash dump data (8192 pages x 528 bytes)
    data: Vec<u8>,
    /// Current command state
    cmd_state: u8,
    /// Current address being read/written
    addr: u32,
    /// Buffer for page reads
    page_buffer: [u8; 528],
}

impl At45Flash {
    pub fn new(base: u32, data: Vec<u8>) -> Self {
        Self {
            base,
            data,
            cmd_state: 0,
            addr: 0,
            page_buffer: [0u8; 528],
        }
    }

    fn at45_addr_to_offset(&self, addr: u32) -> usize {
        // AT45 address = page<<10 | byte
        // dump offset = page*528 + byte
        let page = addr >> 10;
        let byte = addr & 0x3FF;
        (page as usize) * 528 + (byte as usize)
    }
}

impl Peripheral for At45Flash {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        match offset {
            0x00 => Ok(0x01), // Status register - ready
            0x04 => {
                // Data register - return byte at current address
                let offset = self.at45_addr_to_offset(self.addr);
                if offset < self.data.len() {
                    let val = self.data[offset] as u32;
                    self.addr = self.addr.wrapping_add(1);
                    eprintln!("[AT45] read32 addr={:#x} at45_addr={:#x} offset={:#x} val={:#04x}", addr, self.addr, offset, val);
                    Ok(val)
                } else {
                    eprintln!("[AT45] read32 addr={:#x} at45_addr={:#x} offset={:#x} OUT OF BOUNDS", addr, self.addr, offset);
                    Ok(0)
                }
            }
            0x08 => Ok(0), // Status
            _ => {
                eprintln!("[AT45] read32 addr={:#x} offset={:#x} UNKNOWN", addr, offset);
                Ok(0)
            },
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        match offset {
            0x00 => { /* Command register */ }
            0x04 => { self.addr = val; } // Address register
            0x08 => { } // Control
            _ => {}
        }
        Ok(())
    }

    fn name(&self) -> &str { "AT45 DataFlash" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x1000 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}
