//! Opt-in diagnostic/workaround peripheral to unblock boot-flag checks during early firmware bring-up.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// Opt-in blackbox device to unblock the 0037 boot for exploration.
///
/// This is a WORKAROUND, not a faithful model: it lets the boot proceed past
/// the pre-audio main (FUN_b0375274) by setting the flag [A1GbP+0x7974] that
/// the main reads, so the audio init path runs. It does not model any real
/// hardware. Enable with METAEMU_BLACKBOX=1.
///
/// MMIO window (write triggers the action):
///   0x0209_0000 + 0: write 1 -> set [A1GbP+0x7974] = 1 (unblock main)
///   0x0209_0000 + 4: write 1 -> set [A1GbP+0x7978] = 1
pub struct BlackboxDevice {
    base: u32,
}

impl BlackboxDevice {
    pub fn new() -> Self { Self { base: 0x0209_0000 } }
}

impl Peripheral for BlackboxDevice {
    fn read32(&mut self, _addr: u32) -> Result<u32, String> { Ok(0) }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        // The actual RAM write is done by the loader/CPU via the shared memory;
        // here we just acknowledge. The hook is in loader.rs (METAEMU_BLACKBOX).
        let _ = (addr, val);
        Ok(())
    }
    fn name(&self) -> &str { "Blackbox device (opt-in)" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}
