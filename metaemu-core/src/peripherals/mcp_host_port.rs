//! MCP/DSP host port providing indirect register/memory access between the META core and DSP/MCP.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// MCP/DSP Host Port (0x02041000)
/// Indirect memory access to DSP/MCP
pub struct McpHostPort {
    base: u32,
    addr_reg: u32,
    data_reg: u32,
    config: u32,
}

impl McpHostPort {
    pub fn new(base: u32) -> Self {
        Self {
            base,
            addr_reg: 0,
            data_reg: 0,
            config: 0,
        }
    }
}

impl Peripheral for McpHostPort {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        match offset {
            0x00 => Ok(self.addr_reg),
            0x04 => Ok(self.data_reg),
            0x10 => Ok(self.config),
            0x1300 => Ok(self.config),
            0x1344 => Ok(0x01), // Status ready
            _ => Ok(0),
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        match offset {
            0x00 => self.addr_reg = val,
            0x04 => self.data_reg = val,
            0x10 | 0x1300 => self.config = val,
            _ => {}
        }
        Ok(())
    }

    fn name(&self) -> &str { "MCP/DSP Host Port" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x10000 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}
