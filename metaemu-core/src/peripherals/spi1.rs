//! SPI1 master controller and shared bus FIFO/count state used for PIO and DMA serial transfers.


/// SPI1 shared state: programmed receive count (master +0x04 = count-1) and
/// the RX FIFO filled by the slave while CS is low; drained by RX DMA and by
/// PIO reads of master +0x60.
#[derive(Default)]
pub struct Spi1Bus {
    pub count: u32,
    pub rx: std::collections::VecDeque<u8>,
}

/// DMA peripheral-select word for the SPI1 master (0x02043300), observed in
/// image B's AT45 read path.
pub const DMA_PERIPH_SPI1: u32 = 0x0101_0CD8;

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// SPI1 master (0x02043300), PIO side. Image B programs it (cfg +0x00,
/// count-1 +0x04, start +0x08 bit0, timing +0x10..+0x1C, +0x4C..+0x54) and,
/// after a DMA transfer, reads the `len & 7` remaining bytes by PIO:
///   +0x24  RX FIFO level (polled until non-zero)
///   +0x60  RX data (one byte per read)
///   +0x28  status: bit2 complete, bit3/bit0 busy
pub struct Spi1Master {
    base: u32,
    regs: [u32; 64],
    bus: Arc<Mutex<Spi1Bus>>,
}
impl Spi1Master {
    pub fn new(base: u32, bus: Arc<Mutex<Spi1Bus>>) -> Self { Self { base, regs: [0; 64], bus } }
}
impl Peripheral for Spi1Master {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let o = (addr - self.base) as usize;
        Ok(match o {
            0x24 => self.bus.lock().unwrap().rx.len() as u32,
            0x60 => self.bus.lock().unwrap().rx.pop_front().map(|b| b as u32).unwrap_or(0xFF),
            // Transfer status: bit2 = complete, bit3/bit0 = busy. Transfers
            // finish instantly here. Derived from two independent drivers:
            // stage3 (0x80010338: wait bit2, then !bit3, then !bit0) and
            // image B (0xE0000B44: wait (v|1)!=1, then !bit3).
            0x28 => 0x4,
            _ => self.regs[(o / 4) & 63],
        })
    }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let o = (addr - self.base) as usize;
        self.regs[(o / 4) & 63] = val;
        if o == 0x04 { self.bus.lock().unwrap().count = val & 0xFFF; }
        Ok(())
    }
    fn name(&self) -> &str { "SPI1 master" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}
