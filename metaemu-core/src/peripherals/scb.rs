//! SCB (I2C master) port 0 at 0x02045400 — minimal model, inferred from the
//! 0037 kernel driver (handler 0x8003B0D8, see sdk/docs/IRQ_MAP.md and
//! metaemu/docs/IMAGEB_FULL_LLE.md). Logical IRQ 5.
//!
//! Register use observed in the driver (offsets from the base):
//!   +0x00 control (bit0 enable, bits 1-2 mode, 0x20/0x40 set during setup)
//!   +0x10 RX data (popped by the handler while +0x78 & 0xFF != 0)
//!   +0x14/+0x18 clock dividers, +0x38 byte count - 1, +0x3C slave address
//!   +0x2C interrupt status, +0x30 interrupt enable (16 bit)
//!   +0x44..+0x68 per-source registers read by the handler for status bits
//!                0,1,3,5,6,7,8,9,10,11 (modelled as clear-on-read)
//!   +0x6C bit0 start / flush, +0x70 bit0 busy, +0x78 RX FIFO level
//! Model: a 0->1 edge of +0x6C bit0 completes the transfer at once (slave ACK,
//! no data) and raises status bit 0x200 (handler -> 0x8003AF90 -> completion
//! callback). Writing +0x6C = 0 (end of a flush) clears the status.
//! Semantics are a hypothesis; METAEMU_TRACE_SCB=1 logs every access.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use crate::peripherals::{Peripheral, SystemIrqController};

pub const SCB0_BASE: u32 = 0x0204_5400;
/// System IRQ controller line (HW line = logical IRQ + 4; logical 5 -> line 9).
pub const SCB0_IRQ: u32 = 9;
/// SCB port 1 (0x02043000, logical IRQ 4) and port 2 (0x02043700, logical
/// IRQ 14; 0286 audio device 0xB0 sits on it, transfer via 0x80037DFC).
pub const SCB1_BASE: u32 = 0x0204_3000;
pub const SCB1_IRQ: u32 = 8;
pub const SCB2_BASE: u32 = 0x0204_3700;
pub const SCB2_IRQ: u32 = 18;

/// Status bit raised when a transfer completes. The master transfer path
/// (0x8003B784) enables 0x58 | 0x200; handler bit 0x200 -> 0x8003AF90(0x200)
/// -> completion callback ctx+12 / ctx+20 (upper layer 0xB00BDB44 posts the
/// waiting semaphore). Bit 0x80 (-> 0x8003AEF0) is a different event.
const ST_DONE: u32 = 0x200;

pub struct Scb {
    base: u32,
    regs: [u32; 0x40],
    status: u32,
    rx: VecDeque<u8>,
    irq: Arc<Mutex<SystemIrqController>>,
    irq_num: u32,
    trace: bool,
}

impl Scb {
    pub fn new(base: u32, irq: Arc<Mutex<SystemIrqController>>, irq_num: u32) -> Self {
        Self { base, regs: [0; 0x40], status: 0, rx: VecDeque::new(), irq, irq_num,
               trace: std::env::var_os("METAEMU_TRACE_SCB").is_some() }
    }
    fn update_irq(&self) {
        let active = self.status & self.regs[0x30 / 4] & 0xFFFF != 0;
        self.irq.lock().unwrap().set_level(self.irq_num, active);
    }
    /// Status bit for the per-source register at `off` (+0x44..+0x68).
    fn src_bit(off: u32) -> Option<u32> {
        Some(match off { 0x44 => 0, 0x48 => 1, 0x4C => 3, 0x50 => 5, 0x54 => 6,
                         0x58 => 7, 0x5C => 8, 0x60 => 9, 0x64 => 10, 0x68 => 11, _ => return None })
    }
}

impl Peripheral for Scb {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let off = addr - self.base;
        let v = match off {
            0x10 => self.rx.pop_front().unwrap_or(0) as u32,
            0x2C => self.status,
            0x70 => 0, // never busy
            0x78 => self.rx.len() as u32,
            o => match Self::src_bit(o) {
                Some(b) => { let s = (self.status >> b) & 1; self.status &= !(1 << b); s }
                None => self.regs.get(o as usize / 4).copied().unwrap_or(0),
            },
        };
        if self.trace { eprintln!("[SCB] R +{:#04x} -> {:#x}", off, v); }
        if off != 0x2C { self.update_irq(); }
        Ok(v)
    }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let off = addr - self.base;
        if self.trace { eprintln!("[SCB] W +{:#04x} <- {:#x}", off, val); }
        let old = self.regs.get(off as usize / 4).copied().unwrap_or(0);
        if let Some(r) = self.regs.get_mut(off as usize / 4) { *r = val; }
        match off {
            0x2C => self.status &= !val, // assume write-1-to-clear
            // The driver chains transfers without toggling +0x6C (it stays 1):
            // it programs count/address and re-enables 0x200 in the mask.
            // Treat a 0 -> 1 edge of mask bit 0x200 as the next transfer start.
            0x30 if old & ST_DONE == 0 && val & ST_DONE != 0 && self.regs[0x6C / 4] & 1 != 0 => {
                self.status |= ST_DONE;
                if self.trace {
                    eprintln!("[SCB] start (mask): count={} addr={:#x} -> done",
                        (self.regs[0x38 / 4] & 0xFF) + 1, self.regs[0x3C / 4] & 0xFF);
                }
            }
            0x6C => {
                if old & 1 == 0 && val & 1 != 0 {
                    // Start: complete immediately (ACK, no data).
                    self.status |= ST_DONE;
                    if self.trace {
                        eprintln!("[SCB] start: ctrl={:#x} count={} addr={:#x} -> done",
                            self.regs[0], (self.regs[0x38 / 4] & 0xFF) + 1, self.regs[0x3C / 4] & 0xFF);
                    }
                } else if val & 1 == 0 {
                    self.status = 0; // end of a flush
                    self.rx.clear();
                }
            }
            _ => {}
        }
        self.update_irq();
        Ok(())
    }
    fn name(&self) -> &str { "SCB (I2C)" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}
