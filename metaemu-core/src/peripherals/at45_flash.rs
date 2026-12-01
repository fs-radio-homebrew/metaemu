//! AT45 DataFlash controller (528-byte page mode, AT45DB521/528) for flash storage reads and status polling.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// AT45 DataFlash peripheral (528-byte page mode, AT45DB521/528)
/// MMIO at 0x0200_0000 (BSP window) - SPI DataFlash controller
/// BSP register map (from stage2_loader observation):
///   0x00  Command register (write: 0xE8=continuous read, 0x03=read, 0x02=write, etc.)
///   0x04  Address register (page<<10 | byte)
///   0x08  Control register
///   0x0C  Data register (read/write with auto-increment)
///   0x10  Status register (alt)
///   0x48  Status register (polled by stage2_loader)
pub struct At45Flash {
    base: u32,
    /// Raw flash dump data (8192 pages x 528 bytes)
    data: Vec<u8>,
    /// Current command state
    cmd_state: u8,
    /// Current address being read/written (page<<10 | byte)
    addr: u32,
    /// Buffer for page reads
    page_buffer: [u8; 528],
    /// BSP state machine
    bsp_cmd: u8,
    bsp_busy_cycles: u32,
}

impl At45Flash {
    pub fn new(base: u32, data: Vec<u8>) -> Self {
        Self {
            base,
            data,
            cmd_state: 0,
            addr: 0,
            page_buffer: [0u8; 528],
            bsp_cmd: 0,
            bsp_busy_cycles: 0,
        }
    }

    fn at45_addr_to_offset(&self, addr: u32) -> usize {
        // AT45 address = page<<10 | byte
        // dump offset = page*528 + byte
        let page = addr >> 10;
        let byte = addr & 0x3FF;
        (page as usize) * 528 + (byte as usize)
    }

    /// Advance BSP state machine: command execution takes a few cycles
    fn bsp_tick(&mut self) {
        if self.bsp_busy_cycles > 0 {
            self.bsp_busy_cycles -= 1;
        }
    }

    fn bsp_is_ready(&self) -> bool {
        self.bsp_busy_cycles == 0
    }

    fn bsp_execute_command(&mut self) {
        match self.bsp_cmd {
            0xE8 | 0x0B | 0x03 | 0x1B | 0x68 | 0xD2 | 0x52 => {
                // Read commands: continuous read (0xE8), fast read (0x0B/0x03), etc.
                // Load page into buffer, set busy for a few cycles
                let offset = self.at45_addr_to_offset(self.addr);
                let page = self.addr >> 10;
                let byte = self.addr & 0x3FF;
                let page_start = (page as usize) * 528;
                let end = (page_start + 528).min(self.data.len());
                let len = end - page_start;
                self.page_buffer[..len].copy_from_slice(&self.data[page_start..end]);
                if len < 528 {
                    self.page_buffer[len..].fill(0xFF);
                }
                // Point to first requested byte within page
                self.addr = (page << 10) | byte;
                self.bsp_busy_cycles = 4; // Simulate command latency
            }
            0x02 | 0x82 => {
                // Write commands (page program, buffer write)
                self.bsp_busy_cycles = 10;
            }
            _ => {
                self.bsp_busy_cycles = 1;
            }
        }
    }
}

impl Peripheral for At45Flash {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        self.bsp_tick();
        let offset = addr - self.base;
        match offset {
            0x00 => Ok(0x01), // Status register - ready (legacy)
            0x04 => {
                // Data register (byte-wide in real HW, but stage2_loader reads 32-bit)
                // Return 4 bytes from current address with auto-increment
                let flash_offset = self.at45_addr_to_offset(self.addr);
                if flash_offset + 4 <= self.data.len() {
                    let val = u32::from_le_bytes([
                        self.data[flash_offset],
                        self.data[flash_offset + 1],
                        self.data[flash_offset + 2],
                        self.data[flash_offset + 3],
                    ]);
                    self.addr = self.addr.wrapping_add(4);
                    eprintln!("[AT45] read32 data addr={:#x} at45_addr={:#x} offset={:#x} val={:#010x}", addr, self.addr - 4, flash_offset, val);
                    Ok(val)
                } else {
                    eprintln!("[AT45] read32 data OUT OF BOUNDS at45_addr={:#x}", self.addr);
                    Ok(0)
                }
            }
            0x08 => Ok(0), // Control (read returns 0)
            0x0C => {
                // Data register (32-bit read with auto-increment) - used by stage2_loader memcpy
                let flash_offset = self.at45_addr_to_offset(self.addr);
                if flash_offset + 4 <= self.data.len() {
                    let val = u32::from_le_bytes([
                        self.data[flash_offset],
                        self.data[flash_offset + 1],
                        self.data[flash_offset + 2],
                        self.data[flash_offset + 3],
                    ]);
                    self.addr = self.addr.wrapping_add(4);
                    Ok(val)
                } else {
                    Ok(0)
                }
            }
            0x10 => Ok(if self.bsp_is_ready() { 0x01 } else { 0x00 }), // Status alt
            0x48 => Ok(if self.bsp_is_ready() { 0x01 } else { 0x00 }), // Status (polled by stage2_loader)
            _ => {
                eprintln!("[AT45] read32 addr={:#x} offset={:#x} UNKNOWN", addr, offset);
                Ok(0)
            },
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        match offset {
            0x00 => {
                // Command register
                self.bsp_cmd = val as u8;
                self.bsp_execute_command();
                eprintln!("[AT45] write32 cmd={:#04x} addr={:#x}", val, self.addr);
            }
            0x04 => {
                // Address register (page<<10 | byte)
                self.addr = val;
                eprintln!("[AT45] write32 addr_reg={:#x}", val);
            }
            0x08 => {
                // Control register
                eprintln!("[AT45] write32 ctrl={:#x}", val);
            }
            0x0C => {
                // Data write (for page program)
                let flash_offset = self.at45_addr_to_offset(self.addr);
                if flash_offset + 4 <= self.data.len() {
                    let bytes = val.to_le_bytes();
                    self.data[flash_offset] = bytes[0];
                    self.data[flash_offset + 1] = bytes[1];
                    self.data[flash_offset + 2] = bytes[2];
                    self.data[flash_offset + 3] = bytes[3];
                    self.addr = self.addr.wrapping_add(4);
                }
            }
            _ => {
                eprintln!("[AT45] write32 addr={:#x} offset={:#x} val={:#x} UNKNOWN", addr, offset, val);
            }
        }
        Ok(())
    }

    fn name(&self) -> &str { "AT45 DataFlash" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x1000 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}