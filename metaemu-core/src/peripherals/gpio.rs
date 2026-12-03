//! 64-pin GPIO controller providing bit-set, clear, and read registers across two 32-bit pin banks.
//! Also handles interrupt configuration (level/edge) and status.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// GPIO Controller (0x04820000)
/// Registers:
///   0x10/0x18/0x20 - Set/Clear/Read bits 0-31
///   0x30/0x38/0x40 - Set/Clear/Read bits 32-63
///   0x18/0x20 - Interrupt level/edge config for low 32
///   0x38/0x40 - Interrupt level/edge config for high 32
///   0x1C/0x3C - Interrupt enable
///   0x24/0x44 - Interrupt status/pending
/// All RMW under TXMASKI critical section
pub struct GpioController {
    base: u32,
    pins: u64,           // 64 GPIO pins state
    irq_level: u64,      // Interrupt level (1=high/edge, 0=low/level)
    irq_edge: u64,       // Interrupt edge (1=edge, 0=level)
    irq_enable: u64,     // Interrupt enable mask
    irq_pending: u64,    // Interrupt pending status
    /// Boot mode pin (pin 0 of bank 0 at offset 0x04800000 input status)
    boot_mode_pin: bool,
}

impl GpioController {
    pub fn new(base: u32) -> Self {
        Self {
            base,
            pins: 0,
            irq_level: 0,
            irq_edge: 0,
            irq_enable: 0,
            irq_pending: 0,
            boot_mode_pin: false,
        }
    }

    /// Set the boot mode pin (pin 0 of bank 0) based on DFU mode
    pub fn set_boot_mode(&mut self, dfu_mode: bool) {
        self.boot_mode_pin = dfu_mode;
        // Pin 0 is at offset 0x00 in the input status register (0x04800000)
        if dfu_mode {
            self.pins |= 1; // Pin 0 high = DFU mode
        } else {
            self.pins &= !1; // Pin 0 low = normal boot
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

    pub fn set_irq_level(&mut self, pin: u32, level: bool) {
        if pin < 64 {
            if level {
                self.irq_level |= 1u64 << pin;
            } else {
                self.irq_level &= !(1u64 << pin);
            }
        }
    }

    pub fn set_irq_edge(&mut self, pin: u32, edge: bool) {
        if pin < 64 {
            if edge {
                self.irq_edge |= 1u64 << pin;
            } else {
                self.irq_edge &= !(1u64 << pin);
            }
        }
    }

    pub fn set_irq_enable(&mut self, pin: u32, enable: bool) {
        if pin < 64 {
            if enable {
                self.irq_enable |= 1u64 << pin;
            } else {
                self.irq_enable &= !(1u64 << pin);
            }
        }
    }

    pub fn get_irq_pending(&self, pin: u32) -> bool {
        if pin < 64 {
            (self.irq_pending >> pin) & 1 != 0
        } else {
            false
        }
    }

    pub fn trigger_irq(&mut self, pin: u32) {
        if pin < 64 && (self.irq_enable >> pin) & 1 != 0 {
            self.irq_pending |= 1u64 << pin;
        }
    }

    pub fn clear_irq(&mut self, pin: u32) {
        if pin < 64 {
            self.irq_pending &= !(1u64 << pin);
        }
    }

    pub fn get_irq_status(&self) -> u64 {
        self.irq_pending & self.irq_enable
    }
}

/// GPIO Input Status at 0x04800000 (16 KB, 0x1000 stride = 4 lines)
/// Pin 0 at offset 0x0000 (boot mode pin)
pub struct GpioInputStatus {
    base: u32,
    boot_mode_pin: bool,
}

impl GpioInputStatus {
    pub fn new(base: u32) -> Self {
        Self {
            base,
            boot_mode_pin: false,
        }
    }

    pub fn set_boot_mode(&mut self, dfu_mode: bool) {
        self.boot_mode_pin = dfu_mode;
    }
}

impl Peripheral for GpioInputStatus {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        match offset {
            0x0000 => Ok(if self.boot_mode_pin { 1 } else { 0 }), // Pin 0 at offset 0
            _ => Ok(0),
        }
    }

    fn write32(&mut self, addr: u32, _val: u32) -> Result<(), String> {
        // Input status is read-only
        Ok(())
    }

    fn name(&self) -> &str { "GPIO Input Status" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x10000 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}

impl Peripheral for GpioController {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        match offset {
            0x00..=0x0F => Ok(0), // Config registers (not modeled yet)
            0x10 => Ok(self.pins as u32),           // Read low 32
            0x18 => Ok(self.irq_level as u32),      // IRQ level low 32
            0x1C => Ok(self.irq_enable as u32),     // IRQ enable low 32
            0x20 => Ok(self.pins as u32),           // Read low 32 (alias)
            0x24 => Ok(self.irq_pending as u32),    // IRQ pending low 32
            0x30 => Ok((self.pins >> 32) as u32),   // Read high 32
            0x38 => Ok((self.irq_level >> 32) as u32), // IRQ level high 32
            0x3C => Ok((self.irq_enable >> 32) as u32), // IRQ enable high 32
            0x40 => Ok((self.pins >> 32) as u32),   // Read high 32 (alias)
            0x44 => Ok((self.irq_pending >> 32) as u32), // IRQ pending high 32
            // GPIO input status at 0x04800000 (mirrored at GPIO controller base + 0x100000?)
            // For the boot mode pin at 0x04800000 (pin 0 of bank 0)
            0x100000 => Ok(if self.boot_mode_pin { 1 } else { 0 }), // 0x04800000 - 0x04820000 = 0xE0000... wait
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
            0x14 => { // Clear low 32 (alias for 0x18 in some docs)
                self.pins &= !(val as u64);
                trace!("GPIO CLR low: {:08X} -> pins={:016X}", val, self.pins);
            }
            0x18 => { // IRQ level low 32 (1=high/edge, 0=low/level)
                self.irq_level = (self.irq_level & 0xFFFFFFFF00000000) | val as u64;
                trace!("GPIO IRQ LEVEL low: {:08X} -> irq_level={:016X}", val, self.irq_level);
            }
            0x1C => { // IRQ enable low 32
                self.irq_enable = (self.irq_enable & 0xFFFFFFFF00000000) | val as u64;
                trace!("GPIO IRQ ENABLE low: {:08X} -> irq_enable={:016X}", val, self.irq_enable);
            }
            0x20 => { // Read low 32 (alias) - writes typically ignored or mirror set
                self.pins |= val as u64;
                trace!("GPIO SET low (alias): {:08X} -> pins={:016X}", val, self.pins);
            }
            0x24 => { // IRQ pending low 32 (write clears)
                self.irq_pending &= !(val as u64);
                trace!("GPIO IRQ CLEAR low: {:08X} -> irq_pending={:016X}", val, self.irq_pending);
            }
            0x30 => { // Set high 32
                self.pins |= (val as u64) << 32;
                trace!("GPIO SET high: {:08X} -> pins={:016X}", val, self.pins);
            }
            0x34 => { // Clear high 32
                self.pins &= !((val as u64) << 32);
                trace!("GPIO CLR high: {:08X} -> pins={:016X}", val, self.pins);
            }
            0x38 => { // IRQ level high 32
                self.irq_level = (self.irq_level & 0x00000000FFFFFFFF) | ((val as u64) << 32);
                trace!("GPIO IRQ LEVEL high: {:08X} -> irq_level={:016X}", val, self.irq_level);
            }
            0x3C => { // IRQ enable high 32
                self.irq_enable = (self.irq_enable & 0x00000000FFFFFFFF) | ((val as u64) << 32);
                trace!("GPIO IRQ ENABLE high: {:08X} -> irq_enable={:016X}", val, self.irq_enable);
            }
            0x40 => { // Read high 32 (alias)
                self.pins |= (val as u64) << 32;
                trace!("GPIO SET high (alias): {:08X} -> pins={:016X}", val, self.pins);
            }
            0x44 => { // IRQ pending high 32 (write clears)
                self.irq_pending &= !((val as u64) << 32);
                trace!("GPIO IRQ CLEAR high: {:08X} -> irq_pending={:016X}", val, self.irq_pending);
            }
            _ => {
                if trace_mmio() {
                    eprintln!("[GPIO] write to unmapped offset {:04X} = {:08X}", offset, val);
                }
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
