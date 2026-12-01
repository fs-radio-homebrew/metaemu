//! Shared MMIO wrapper forwarding bus accesses to SystemIrqController across peripheral mappings.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral, SystemIrqController};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// It is also the MMIO mapping of the controller: accesses are forwarded.
struct IrqShare(Arc<Mutex<SystemIrqController>>);
impl Peripheral for IrqShare {
    fn read32(&mut self, a: u32) -> Result<u32, String> { self.0.lock().unwrap().read32(a) }
    fn write32(&mut self, a: u32, v: u32) -> Result<(), String> { self.0.lock().unwrap().write32(a, v) }
    fn name(&self) -> &str { "System interrupt controller" }
    fn base_addr(&self) -> u32 { 0x0482_0000 }
    fn size(&self) -> u32 { 0x3800 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn irq_controller(&self) -> Option<Arc<Mutex<SystemIrqController>>> { Some(self.0.clone()) }
}
