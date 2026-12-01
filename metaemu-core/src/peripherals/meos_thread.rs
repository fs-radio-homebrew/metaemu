//! MEOS thread return-address/context helper registers observed during critical-section and thread handling.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// MEOS Thread Control (0x04000040)
/// SETD [0x400040], D1RtP seen in critical sections
pub struct MeosThreadControl {
    base: u32,
    rtps: [u32; 4], // Return address per thread
}

impl MeosThreadControl {
    pub fn new(base: u32) -> Self {
        Self {
            base,
            rtps: [0; 4],
        }
    }
}

impl Peripheral for MeosThreadControl {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        if offset == 0x40 {
            // Return current thread's RTP (simplified)
            Ok(0)
        } else {
            Ok(0)
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        if offset == 0x40 {
            // SETD [0x400040], D1RtP - save return address for current thread
            trace!("MEOS Thread Control: SETD [0x400040] = {:08X}", val);
        }
        Ok(())
    }

    fn name(&self) -> &str { "MEOS Thread Control" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}
