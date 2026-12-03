//! SPI1 master controller and shared bus FIFO/count state used for PIO and DMA serial transfers.


/// SPI1 shared state: programmed receive count (master +0x04 = count-1) and
/// the RX FIFO filled by the slave while CS is low; drained by RX DMA and by
/// PIO reads of master +0x60.
#[derive(Default)]
pub struct Spi1Bus {
    pub count: u32,
    pub rx: std::collections::VecDeque<u8>,
    pub tx: std::collections::VecDeque<u8>,
    /// End address of the last completed DMA transfer (dst buffer + len).
    /// Image B polls the SPI1 master config register (0x02043300) until it
    /// equals this value to confirm the chunk read completed.
    pub dma_end: u32,
    /// Bytes still owed by the in-flight AT45 page read. The slave clocks out a
    /// full 528-byte page per 0xE8 command; the paired RX channel drains
    /// `rx_page_len` of them and the rest is dropped so the next command starts
    /// at a page boundary (page-aligned transfers).
    pub rx_page_left: usize,
    pub rx_page_len: usize,
}

impl Spi1Bus {
    pub fn new() -> Self {
        Self::default()
    }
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
    pub fn new(base: u32, bus: Arc<Mutex<Spi1Bus>>) -> Self {
        Self { base, regs: [0; 64], bus }
    }

    fn read_fifo(&mut self) -> u32 {
        let mut bus = self.bus.lock().unwrap();
        if !bus.rx.is_empty() { bus.rx.pop_front().unwrap() as u32 } else { 0xFF }
    }
}

impl Peripheral for Spi1Master {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let o = (addr - self.base) as usize;
        if trace_mmio() { eprintln!("[SPI1] R {:#x} reg[{}]={:#x}", addr, o, self.regs.get(o).copied().unwrap_or(0)); }
        Ok(match o {
            0x00 => {
                // Config register. After a DMA transfer completes, image B polls
                // this until it equals the end-of-buffer address (dst + len).
                let end = self.bus.lock().unwrap().dma_end;
                if end != 0 { end } else { self.regs[o] }
            }
            0x04 => self.regs[o] & 0xFFF,
            0x08 => 0, // start register reads as 0 (transfer complete; bit0 self-clears)
            0x24 => self.bus.lock().unwrap().rx.len() as u32,
            0x28 => self.regs[o] | 0x4, // busy | complete
            0x60 => self.read_fifo(),
            _ => self.regs.get(o).copied().unwrap_or(0),
        })
    }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let o = (addr - self.base) as usize;
        if trace_mmio() { eprintln!("[SPI1] W {:#x} reg[{}] <- {:#x}", addr, o, val); }
        if o < self.regs.len() { self.regs[o] = val; }
        if o == 0x08 && (val & 1) != 0 {
            // start bit - kick SPI exchange
            if trace_mmio() { eprintln!("[SPI1] start exchange count={}", self.regs[0x04] + 1); }
        }
        Ok(())
    }
    fn name(&self) -> &str { "SPI1 Master" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}