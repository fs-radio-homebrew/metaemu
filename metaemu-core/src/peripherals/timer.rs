//! Hardware timer peripheral providing counter/reload/control registers for delays and periodic ticks.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// Timer peripheral (for krn_udelay and scheduler tick)
pub struct Timer {
    base: u32,
    counter: u32,
    reload: u32,
    control: u32,
    irq: u32,
}

impl Timer {
    pub fn new(base: u32, irq: u32) -> Self {
        Self {
            base,
            counter: 0,
            reload: 0,
            control: 0,
            irq,
        }
    }

    pub fn tick(&mut self, cycles: u32) -> bool {
        if self.control & 1 != 0 { // enabled
            if self.counter >= cycles {
                self.counter -= cycles;
            } else {
                self.counter = self.reload;
                return true; // Interrupt
            }
        }
        false
    }
}

impl Peripheral for Timer {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        match offset {
            0x00 => Ok(self.counter),
            0x04 => Ok(self.reload),
            0x08 => Ok(self.control),
            _ => Ok(0),
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        match offset {
            0x00 => self.counter = val,
            0x04 => self.reload = val,
            0x08 => self.control = val,
            _ => {}
        }
        Ok(())
    }

    fn name(&self) -> &str { "Timer" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn irq_line(&mut self, _irq: u32) { }
    // Timer provides its IRQ line via as_any downcast
}
