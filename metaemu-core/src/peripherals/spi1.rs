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
    /// imageA SPIM transaction (one chip-select assertion): bytes shifted out
    /// so far and bytes already returned to the RX side.
    pub txn_tx: Vec<u8>,
    pub txn_rx_pos: usize,
    /// SPIM interrupt enable (+0x2C, low 7 bits) and status (+0x30).
    /// bit 0x40 = DMA transfer complete (spim_isr -> callback [ctx+32]).
    pub spim_ie: u32,
    pub spim_status: u32,
    /// System interrupt controller for the SPIM interrupt (IRQ 12).
    pub irq: Option<Arc<Mutex<crate::peripherals::SystemIrqController>>>,
    /// Interrupt line of this master (0 = SPIM_IRQ, i.e. SPIM1 0x02043300).
    pub irq_num: u32,
    /// Chip selects (true = asserted) and LCD D/C level (true = data).
    pub flash_cs: bool,
    pub lcd_cs: bool,
    pub lcd_dc: bool,
    /// Front-panel LCD slave.
    pub lcd: Arc<Mutex<crate::peripherals::st7565::St7565>>,
    /// Colour TFT on bit-banged GPIO SPI (enabled by a `tft_panel` device).
    pub tft: Arc<Mutex<crate::peripherals::tft_gpio::TftGpio>>,
    /// AT45 contents (SPIM slave).
    pub flash: Vec<u8>,
    /// Bytes left in the transfer started by +0x08 (count from +0x04 low 16).
    pub xfer_left: u32,
    /// Bytes already delivered by an RX DMA list started before +0x08.
    pub dma_rx_early: u32,
    /// KSZ8851SNL Ethernet slave (SPIM0 only); takes precedence over AT45/LCD.
    pub ksz: Option<crate::peripherals::ksz8851::Ksz8851>,
    /// AT45 SRAM buffers 1 and 2.
    pub at45_bufs: [Vec<u8>; 2],
}

/// AT45 command header length (opcode + address + dummy) before data.
pub fn at45_header_len(op: u8) -> usize {
    match op {
        0xD7 | 0x57 | 0x9F => 1,
        0xE8 | 0x68 => 8,
        0x0B => 5,
        0xD2 | 0x52 => 8,
        0x77 => 4,
        _ => 4,
    }
}

impl Spi1Bus {
    /// SPIM interrupt status (+0x30): stored event bits (0x40 DMA done) plus
    /// the FIFO-derived bit 0x10 (RX data available).
    /// Bit 0x01 = TX FIFO empty: always true, the emulated shifter drains
    /// instantly (0286 imageA interrupt-driven PIO: the ISR refills +0x60
    /// on bit 0x01, then waits for bit 0x40 = shift complete).
    pub fn status(&self) -> u32 {
        self.spim_status | 0x01 | if self.rx.is_empty() { 0 } else { 0x10 }
    }
    /// Raise the SPIM interrupt while an enabled status bit is set (level).
    pub fn update_irq(&mut self) {
        let active = self.status() & self.spim_ie & 0x7F != 0;
        if let Some(irq) = &self.irq {
            let n = if self.irq_num != 0 { self.irq_num } else { crate::peripherals::SPIM_IRQ };
            irq.lock().unwrap().set_level(n, active);
        }
    }
    /// Account `n` bytes of the current transfer; at the end set status 0x08
    /// (transfer complete -> spim_isr callback with result 0).
    pub fn count_bytes(&mut self, n: u32) {
        if self.xfer_left == 0 { return; }
        self.xfer_left = self.xfer_left.saturating_sub(n);
        if self.xfer_left == 0 { self.spim_status |= 0x08; }
        self.update_irq();
    }
    /// Receive `len` bytes from the selected slave (continuing the current
    /// AT45 transaction's data stream).
    pub fn read_slave(&mut self, len: usize) -> Vec<u8> {
        if let Some(k) = self.ksz.as_mut() { return (0..len).map(|_| k.read()).collect(); }
        if self.lcd_cs { return vec![0xFF; len]; }
        let pos = self.txn_rx_pos;
        let resp = if self.txn_tx.is_empty() { vec![0xFF; pos + len] }
                   else { crate::peripherals::At45Slave::respond(&self.flash, &self.txn_tx, pos + len) };
        self.txn_rx_pos += len;
        resp[pos..pos + len].to_vec()
    }
    /// PIO full-duplex byte: shift `b` out and return the byte clocked in.
    pub fn pio_xfer(&mut self, b: u8) -> u8 {
        if let Some(k) = self.ksz.as_mut() { return k.xfer(b); }
        if self.lcd_cs { self.shift_out(&[b]); return 0xFF; }
        self.txn_tx.push(b);
        let i = self.txn_tx.len() - 1;
        let hdr = at45_header_len(self.txn_tx[0]);
        if i < hdr { return 0xFF; }
        let n = i - hdr + 1;
        crate::peripherals::At45Slave::respond(&self.flash, &self.txn_tx[..hdr.min(self.txn_tx.len())], n)[n - 1]
    }
    /// Bytes clocked out by the SPIM to whichever slave is selected.
    pub fn shift_out(&mut self, tx: &[u8]) {
        if let Some(k) = self.ksz.as_mut() { for &b in tx { k.xfer(b); } return; }
        if self.lcd_cs {
            if crate::env_flag!("METAEMU_TRACE_LCDCS") { eprintln!("[SPITR] shift_out lcd_cs=true dc={} {} bytes", self.lcd_dc, tx.len()); }
            // Colour panel: the boot loader bit-bangs the splash on the GPIOs,
            // the core drives the same HX8347/ST7789 (same CS and D/C pins)
            // from this master (one byte per PIO, pixels by DMA).
            {
                let mut t = self.tft.lock().unwrap();
                if t.enabled { for &b in tx { t.byte(self.lcd_dc, b); } return; }
            }
            let mut l = self.lcd.lock().unwrap();
            for &b in tx { if self.lcd_dc { l.data(b) } else { l.command(b) } }
        } else {
            self.txn_tx.extend_from_slice(tx);
        }
    }
    /// Chip-select edge (GPIO): a new AT45 command starts.
    pub fn cs_edge(&mut self) {
        // Write/erase commands take effect when CS is deasserted.
        if !self.txn_tx.is_empty() {
            let tx = std::mem::take(&mut self.txn_tx);
            if let Some(what) = crate::peripherals::At45Slave::execute(&mut self.flash, &mut self.at45_bufs, &tx) {
                if trace_mmio() || crate::env_flag!("METAEMU_TRACE_AT45") { eprintln!("[AT45] {}", what); }
            }
        }
        self.txn_tx.clear();
        self.txn_rx_pos = 0;
    }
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
    regs: [u32; 0x100], // indexed by byte offset
    bus: Arc<Mutex<Spi1Bus>>,
    /// SPIM0 only: the bus with the AT45, see `with_boot_flash`.
    boot_flash: Option<Arc<Mutex<Spi1Bus>>>,
}

impl Spi1Master {
    pub fn new(base: u32, bus: Arc<Mutex<Spi1Bus>>) -> Self {
        Self { base, regs: [0; 0x100], bus, boot_flash: None }
    }

    /// Image B can read the boot script through port 0 (this master, CS bank 0
    /// pin 1) instead of port 1, with the same DMA peripheral select
    /// (0x01010CD8): 0203, 0259, 0260, 0289. Its transfers are recognised by the
    /// DMA burst fields of +0x00 (bits 31:24), which the core driver never
    /// sets; only then the AT45 answers here. In the core the port belongs to
    /// the KSZ8851, with its own FIFO and interrupt line.
    pub fn with_boot_flash(mut self, flash: Arc<Mutex<Spi1Bus>>) -> Self { self.boot_flash = Some(flash); self }

    /// Bus addressed by the current configuration.
    fn sel(&self) -> &Arc<Mutex<Spi1Bus>> {
        match &self.boot_flash { Some(b) if self.regs[0] & 0xFF00_0000 != 0 => b, _ => &self.bus }
    }

    fn read_fifo(&mut self) -> u32 {
        let mut bus = self.sel().lock().unwrap();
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
                let end = self.sel().lock().unwrap().dma_end;
                if end != 0 { end } else { self.regs[o] }
            }
            0x04 => self.regs[o] & 0xFFF,
            0x08 => 0, // start register reads as 0 (transfer complete; bit0 self-clears)
            0x24 => self.sel().lock().unwrap().rx.len() as u32,
            // FIFO flags: 0x8 RX not empty, 0x4 complete, 0x2 TX not full.
            0x28 => (if self.sel().lock().unwrap().rx.is_empty() { 0 } else { 0x8 }) | 0x4 | 0x2,
            0x30 => self.sel().lock().unwrap().status(),
            // spim_isr reads +0x48 when handling status bit 0x40 (read-to-clear).
            // Per-event status clear registers read by spim_isr / pio_done:
            // +0x38 bit1, +0x3C bit3 (done), +0x40 bit2, +0x44 bit5, +0x48 bit6 (DMA).
            0x38 | 0x3C | 0x40 | 0x44 | 0x48 => {
                let bit = match o { 0x38 => 0x02, 0x3C => 0x08, 0x40 => 0x04, 0x44 => 0x20, _ => 0x40 };
                let mut b = self.sel().lock().unwrap(); b.spim_status &= !bit; b.update_irq(); self.regs[o]
            }
            0x60 => { let v = self.read_fifo(); self.sel().lock().unwrap().update_irq(); v }
            _ => self.regs.get(o).copied().unwrap_or(0),
        })
    }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let o = (addr - self.base) as usize;
        if trace_mmio() { eprintln!("[SPI1] W {:#x} reg[{}] <- {:#x}", addr, o, val); }
        if o < self.regs.len() { self.regs[o] = val; }
        if o == 0x2C && crate::env_flag!("METAEMU_TRACE_SPIM_IE") {
            eprintln!("[SPIM_IE] {:#x} <- {:#x} status={:#x}", self.base, val, self.sel().lock().unwrap().status());
        }
        if o == 0x2C { let mut b = self.sel().lock().unwrap(); b.spim_ie = val & 0x7F; b.update_irq(); }
        // A config write supersedes the ROM/imageB end-of-DMA poll value.
        if o == 0x00 { self.sel().lock().unwrap().dma_end = 0; }
        if o == 0x08 && val & 1 == 0 { self.sel().lock().unwrap().dma_rx_early = 0; }
        // (Re)configuring or (re)starting the master flushes the RX FIFO, so
        // bytes clocked in by earlier TX-only transfers (e.g. the LCD) do not
        // raise a stale RX-data interrupt in a later PIO transfer.
        if o == 0x00 || o == 0x08 { let mut b = self.sel().lock().unwrap(); if b.dma_end == 0 { b.rx.clear(); } b.update_irq(); }
        // +0x04 = byte count - 1 (spim_write_dma: param_4 - 1).
        // +0x04 bit16 set: open-ended transfer (no count / no done event).
        if o == 0x08 && val & 1 != 0 {
            let c = self.regs[0x04];
            self.sel().lock().unwrap().xfer_left = if c & 0x10000 != 0 { 0 } else { (c & 0xFFFF) + 1 };
        }
        // PIO data: full-duplex byte exchange with the selected slave.
        // With RX DMA requests enabled (+0x4C bit0) the received bytes are
        // delivered by the MDC RX list instead of the PIO FIFO.
        if o == 0x60 {
            let mut b = self.sel().lock().unwrap();
            if self.regs[0x00] & 0x300 == 0x200 {
                // cfg bits[9:8] = 2: receive-only. spim_write_dma writes one
                // dummy to +0x60 and the master clocks the whole count: the
                // 8-aligned part was already taken by the MDC RX list
                // (dma_rx_early), the tail goes to the PIO FIFO.
                let early = b.dma_rx_early; b.dma_rx_early = 0;
                let tail = b.xfer_left.saturating_sub(early) as usize;
                let data = b.read_slave(tail);
                b.rx.extend(data);
                // Transfers whose bulk went through the MDC complete via the
                // DMA interrupt path; only pure-PIO ones raise +0x30 bit3.
                if early == 0 { b.count_bytes(tail as u32); } else { b.xfer_left = 0; b.update_irq(); }
            } else {
                let rx = b.pio_xfer(val as u8);
                // cfg bits[9:8] = 1: transmit-only (0286 spim 0xB058FAC0). The
                // master does not capture RX data: a byte in the FIFO would be
                // drained by the ISR into the stale RX buffer of the previous
                // request ([ctx+36], length 0 -> runs past the buffer).
                if self.regs[0x00] & 0x300 != 0x100 { b.rx.push_back(rx); }
                // Interrupt-driven PIO (IE bit0 = TX empty): every byte is
                // shifted out immediately -> shift-complete event (bit 0x40,
                // cleared by reading +0x48).
                if b.spim_ie & 0x01 != 0 { b.spim_status |= 0x40; }
                b.count_bytes(1);
            }
        }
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