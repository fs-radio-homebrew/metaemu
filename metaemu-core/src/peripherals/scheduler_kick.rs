//! Scheduler kick/notification MMIO sink triggered on task/context transitions.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// Scheduler Kick (0x04000100)
/// Written at every context switch
pub struct SchedulerKick {
    base: u32,
}

impl SchedulerKick {
    pub fn new(base: u32) -> Self {
        Self { base }
    }
}

impl Peripheral for SchedulerKick {
    fn read32(&mut self, _addr: u32) -> Result<u32, String> {
        Ok(0)
    }

    fn write32(&mut self, _addr: u32, _val: u32) -> Result<(), String> {
        // Scheduler kick - no-op in emulation
        trace!("Scheduler kick");
        Ok(())
    }

    fn name(&self) -> &str { "Scheduler Kick" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}
