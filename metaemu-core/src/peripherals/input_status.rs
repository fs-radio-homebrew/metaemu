//! Multi-line status/input register bank polled by firmware for hardware line/pin states.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// Status/Input Registers (0x04800000..0x04803000)
/// 4 lines × 0x1000 stride, bit 0 polled
pub struct InputStatus {
    base: u32,
    lines: [u32; 4],
}

impl InputStatus {
    pub fn new(base: u32) -> Self {
        Self {
            base,
            lines: [0; 4],
        }
    }

    pub fn set_line(&mut self, line: usize, value: u32) {
        if line < 4 {
            self.lines[line] = value;
        }
    }
}

impl Peripheral for InputStatus {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        let line = (offset >> 12) & 3;
        let reg = offset & 0xFFF;

        if reg == 0 {
            Ok(self.lines[line as usize])
        } else {
            Ok(0)
        }
    }

    fn write32(&mut self, _addr: u32, _val: u32) -> Result<(), String> {
        // Read-only
        Ok(())
    }

    fn name(&self) -> &str { "Input Status" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x3000 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}
