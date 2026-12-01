//! Basic interrupt controller tracking registered handlers, pending bits, and enabled interrupt masks.

use std::collections::HashMap;
use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// Interrupt controller
pub struct IrqController {
    handlers: HashMap<u32, u32>, // irq -> handler address
    pending: u64,                // bitmask of pending IRQs (up to 64)
    enabled: u64,                // bitmask of enabled IRQs
}

impl IrqController {
    pub fn new() -> Self {
        Self {
            handlers: HashMap::new(),
            pending: 0,
            enabled: 0,
        }
    }

    pub fn register_handler(&mut self, irq: u32, handler_addr: u32) {
        self.handlers.insert(irq, handler_addr);
        debug!("IRQ {} handler registered at {:08X}", irq, handler_addr);
    }

    pub fn get_handler(&self, irq: u32) -> u32 {
        self.handlers.get(&irq).copied().unwrap_or(0)
    }

    pub fn trigger(&mut self, irq: u32) {
        if irq < 64 {
            self.pending |= 1u64 << irq;
            trace!("IRQ {} triggered (pending={:016X})", irq, self.pending);
        }
    }

    pub fn acknowledge(&mut self, irq: u32) {
        if irq < 64 {
            self.pending &= !(1u64 << irq);
        }
    }

    pub fn enable(&mut self, irq: u32) {
        if irq < 64 {
            self.enabled |= 1u64 << irq;
        }
    }

    pub fn disable(&mut self, irq: u32) {
        if irq < 64 {
            self.enabled &= !(1u64 << irq);
        }
    }

    pub fn pending_interrupt(&self, txmaski: u32) -> Option<u32> {
        let masked = self.pending & self.enabled & !(txmaski as u64);
        if masked != 0 {
            // Return lowest priority pending interrupt
            Some(masked.trailing_zeros())
        } else {
            None
        }
    }
}

impl Default for IrqController {
    fn default() -> Self {
        Self::new()
    }
}
