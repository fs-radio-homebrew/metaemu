//! Stub peripheral for interrupt self-test register probes during hardware/IRQ bring-up.

pub struct IrqSelfTest;

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

impl IrqSelfTest { pub fn new() -> Self { Self } }
impl Peripheral for IrqSelfTest {
    fn read32(&mut self, _: u32) -> Result<u32, String> { Ok(0) }
    fn write32(&mut self, _: u32, _: u32) -> Result<(), String> { Ok(()) }
    fn name(&self) -> &str { "IRQ self-test" }
    fn base_addr(&self) -> u32 { 0 }
    fn size(&self) -> u32 { 0 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}
