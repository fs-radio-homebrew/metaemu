//! 64-pin GPIO controller providing bit-set, clear, and read registers across two 32-bit pin banks.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// GPIO Controller (0x04820000)
/// Registers:
///   0x10/0x18/0x20 - Set/Clear/Read bits 0-31
///   0x30/0x38/0x40 - Set/Clear/Read bits 32-63
/// All RMW under TXMASKI critical section
pub struct GpioController {
    base: u32,
    pins: u64,        // 64 GPIO pins
    irq_mask: u64,    // which pins can generate interrupts
}

impl GpioController {
    pub fn new(base: u32) -> Self {
        Self {
            base,
            pins: 0,
            irq_mask: 0,
        }
    }

    pub fn set_pin(&mut self, pin: u32, value: bool) {
        if pin < 64 {
            if value {
                self.pins |= 1u64 << pin;
            } else {
                self.pins &= !(1u64 << pin);
            }
        }
    }

    pub fn get_pin(&self, pin: u32) -> bool {
        if pin < 64 {
            (self.pins >> pin) & 1 != 0
        } else {
            false
        }
    }
}

impl Peripheral for GpioController {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        match offset {
            0x00..=0x0F => Ok(0), // Config registers (not modeled yet)
            0x10 => Ok(self.pins as u32),      // Read low 32
            0x18 => Ok(self.pins as u32),      // Read low 32 (alias)
            0x20 => Ok(self.pins as u32),      // Read low 32 (alias)
            0x30 => Ok((self.pins >> 32) as u32), // Read high 32
            0x38 => Ok((self.pins >> 32) as u32), // Read high 32 (alias)
            0x40 => Ok((self.pins >> 32) as u32), // Read high 32 (alias)
            _ => {
                warn!("GPIO read from unmapped offset {:04X}", offset);
                Ok(0)
            }
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        match offset {
            0x10 => { // Set low 32
                self.pins |= val as u64;
                trace!("GPIO SET low: {:08X} -> pins={:016X}", val, self.pins);
            }
            0x18 => { // Clear low 32
                self.pins &= !(val as u64);
                trace!("GPIO CLR low: {:08X} -> pins={:016X}", val, self.pins);
            }
            0x30 => { // Set high 32
                self.pins |= (val as u64) << 32;
                trace!("GPIO SET high: {:08X} -> pins={:016X}", val, self.pins);
            }
            0x38 => { // Clear high 32
                self.pins &= !((val as u64) << 32);
                trace!("GPIO CLR high: {:08X} -> pins={:016X}", val, self.pins);
            }
            _ => {
                warn!("GPIO write to unmapped offset {:04X} = {:08X}", offset, val);
            }
        }
        Ok(())
    }

    fn name(&self) -> &str { "GPIO Controller" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x1000 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}
