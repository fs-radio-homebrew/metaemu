//! Frontier Silicon Bus (FSB) / DMA engine handling channel setup, status flags, and SPI1/AT45 transfers.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use crate::peripherals::spi1::Spi1Bus;
use crate::peripherals::{SystemIrqController, At45Slave};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// DMA peripheral-select word for the SPI1 master (0x02043300), observed in
/// image B's AT45 read path.
const DMA_PERIPH_SPI1: u32 = 0x0101_0CD8;

/// Per-channel state for the 16-channel FSB engine.
#[derive(Default, Clone)]
pub struct FsbChannel {
    pub addr: u32,
    pub ctrl_raw: u32,
    pub config: u32,
    pub dma_done: bool,
}

/// FSB engine at 0x02001000: 16 channels × 0x20 B stride.
/// The META core programs a channel and the DSP/MCP services it.
/// Channel 1 is SPI1/AT45 (obs. image B).
pub struct FsbEngine {
    base: u32,
    pub chans: [FsbChannel; 16],
    spi1: Arc<Mutex<Spi1Bus>>,
    at45: Option<Vec<u8>>,
    irq: Arc<Mutex<SystemIrqController>>,
    /// RX-buffer writes queued after a full-duplex TX exchange, drained by the
    /// memory layer via take_bus_writes().
    pending_bus_writes: Vec<(u32, u32)>,
}

impl FsbEngine {
    pub fn new(base: u32, irq: Arc<Mutex<SystemIrqController>>) -> Self {
        Self {
            base,
            chans: Default::default(),
            spi1: Arc::new(Mutex::new(Spi1Bus::new())),
            at45: None,
            irq,
            pending_bus_writes: Vec::new(),
        }
    }

    pub fn attach_at45(&mut self, data: Vec<u8>) { self.at45 = Some(data); }
    pub fn spi1_bus(&self) -> Arc<Mutex<Spi1Bus>> { self.spi1.clone() }

    /// The first started, not yet completed channel (start = ctrl bit16).
    pub fn pending_dma(&self) -> Option<DmaJob> {
        let ch = (0..self.chans.len()).find(|&i| { let c = &self.chans[i]; c.ctrl_raw & 0x1_0000 != 0 && !c.dma_done })?;
        let c = &self.chans[ch];
        // DmaJob.ctrl_raw carries the channel's *config* (peripheral select,
        // e.g. DMA_PERIPH_SPI1) because spi_exchange()/dma_complete() dispatch on
        // the peripheral, not the raw control word. Direction/len come from the
        // control word.
        Some(DmaJob { ch: ch as u8, addr: c.addr, len: c.ctrl_raw & 0xFFFF, ctrl_raw: c.config, to_periph: c.ctrl_raw & 0x0400_0000 == 0 })
    }

    /// SPI1 + AT45. TX: the command phase; the slave answers with the
    /// programmed count (master +0x04 + 1) of bytes into the RX FIFO.
    /// RX: drain `len` bytes from the FIFO.
    pub fn spi_exchange(&self, job: &DmaJob, tx: &[u8]) -> Vec<u8> {
        if job.ctrl_raw != DMA_PERIPH_SPI1 { return if job.to_periph { Vec::new() } else { vec![0xFF; job.len as usize] }; }
        let mut bus = self.spi1.lock().unwrap();
        if job.to_periph {
            if let (Some(f), false) = (&self.at45, tx.is_empty()) {
                // The AT45 continuous read keeps clocking out bytes for as long as
                // CS stays low; the paired RX channel decides how many to keep.
                // Generate a full 528-byte page worth (the largest record) so the
                // RX drain always has enough, independent of the SPI count reg.
                let n = (bus.count as usize + 1).max(528);
                bus.rx = At45Slave::respond(f, tx, n).into();
            }
        }
        // Return RX bytes (or dummy for TX)
        if job.to_periph { Vec::new() } else {
            let take = (job.len as usize).min(bus.rx.len());
            let mut v: Vec<u8> = bus.rx.drain(..take).collect();
            v.resize(job.len as usize, 0xFF);
            v
        }
    }
}

impl Peripheral for FsbEngine {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let o = (addr - self.base) as usize;
        let ch = o / 0x20;
        let off = o % 0x20;
        if ch >= self.chans.len() { return Ok(0); }
        let c = &mut self.chans[ch];
        Ok(match off {
            0x00 => {
                // Data register - TX push / RX pop depending on dir bit
                if c.ctrl_raw & 0x0400_0000 != 0 {
                    // Peripheral -> memory (RX): pop from bus RX FIFO
                    let mut bus = self.spi1.lock().unwrap();
                    if !bus.rx.is_empty() {
                        bus.rx.pop_front().unwrap() as u32
                    } else { 0 }
                } else {
                    // Memory -> peripheral (TX): return 0 (sink)
                    0
                }
            }
            0x04 => c.ctrl_raw,
            0x08 => c.config,
            0x0C => {
                // Status register. The firmware (imageB 0x9EC) polls channel 1
                // status bit 17 (0x20000) = DMA transfer complete, and bit 16
                // (0x10000) = channel ready. Set bit 17 once the DMA has been
                // serviced (dma_done) so the poll loop at 0x9F8 exits.
                let mut s = 0x10000;
                if c.dma_done { s |= 0x20000; }
                if (c.ctrl_raw & 0x0400_0000) != 0 {
                    // RX direction
                    let bus = self.spi1.lock().unwrap();
                    if !bus.rx.is_empty() { s |= 0x20000; }
                }
                s
            }
            0x10 => 0, // Cleared at init
            _ => 0,
        })
    }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let o = (addr - self.base) as usize;
        let ch = o / 0x20;
        let off = o % 0x20;
        if ch >= self.chans.len() { return Ok(()); }
        let c = &mut self.chans[ch];
        if trace_mmio() { eprintln!("[FSB] ch={} off={:#x} <- {:#x}", ch, off, val); }
        match off {
            0x00 => {
                // DMA buffer address (src for mem->periph, dst for periph->mem).
                // imageB writes the command/RX buffer pointer here (e.g.
                // 0xE0001B74) before starting the channel. Earlier this was
                // mis-modelled as a TX data FIFO, which left c.addr = 0 and made
                // the DMA read from 0x00000000 (all zeros).
                c.addr = val;
            }
            0x1C => {
                // Transfer length (bytes), programmed alongside addr on some
                // paths. Keep the low 16 bits; the ctrl word also carries len.
                c.ctrl_raw = (c.ctrl_raw & !0xFFFF) | (val & 0xFFFF);
            }
            0x04 => {
                // Ctrl: bit16 = start, bit26 = dir (0=mem->periph, 1=periph->mem)
                let was_started = c.ctrl_raw & 0x1_0000 != 0;
                c.ctrl_raw = val;
                if !was_started && (val & 0x1_0000) != 0 {
                    // Channel start. A new transfer clears the completion flag;
                    // the memory layer then calls take_dma()/dma_complete() to
                    // service it (which re-sets dma_done). The firmware polls
                    // status bit 17 (0x20000) for completion.
                    c.dma_done = false;
                    if ch == 1 {
                        if trace_mmio() { eprintln!("[FSB] ch1 START addr={:#x} len={} dir={}", c.addr, c.ctrl_raw & 0xFFFF, if val & 0x0400_0000 != 0 { "RX" } else { "TX" }); }
                    }
                }
            }
            0x08 => c.config = val,
            _ => {}
        }
        Ok(())
    }
    fn name(&self) -> &str { "FSB Engine" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x200 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn fsb(&self) -> Option<Arc<Mutex<FsbEngine>>> { None } // overridden by FsbShare
    fn take_dma(&mut self) -> Option<DmaJob> { self.pending_dma() }
    fn dma_exchange(&mut self, job: &DmaJob, tx: &[u8]) -> Vec<u8> { self.spi_exchange(job, tx) }
    fn take_bus_writes(&mut self) -> Vec<(u32, u32)> { std::mem::take(&mut self.pending_bus_writes) }
    fn dma_complete(&mut self, job: &DmaJob) {
        let ch = job.ch as usize;
        if ch < self.chans.len() {
            self.chans[ch].ctrl_raw &= !0x1_0000;
            self.chans[ch].dma_done = true;
        }
        // When the SPI1/AT45 TX channel (the one that issued the command) just
        // completed, the AT45 response is now sitting in the SPI1 RX FIFO. The
        // paired RX channel's buffer must receive it. Find a configured, not-yet
        // started RX channel (dir bit26=1, SPI1 periph) and copy the response
        // into its buffer as word-aligned bus writes.
        if job.to_periph && job.ctrl_raw == DMA_PERIPH_SPI1 {
            // Locate the RX channel: SPI1 periph select, RX direction (bit26).
            let rx_ch = (0..self.chans.len()).find(|&i| {
                let c = &self.chans[i];
                c.config == DMA_PERIPH_SPI1 && (c.ctrl_raw & 0x0400_0000) != 0 && c.addr != 0
            });

            if let Some(ci) = rx_ch {
                let (addr, len) = { let c = &self.chans[ci]; (c.addr, (c.ctrl_raw & 0xFFFF) as usize) };
                let bytes: Vec<u8> = {
                    let mut bus = self.spi1.lock().unwrap();
                    let take = len.min(bus.rx.len());
                    bus.rx.drain(..take).collect()
                };
                // Pad to len with 0xFF (AT45 drives MISO high past the data).
                let mut buf = bytes;
                buf.resize(len, 0xFF);
                if trace_mmio() { eprintln!("[FSB] RX ch{} -> {:#x}+{} {:02x?}", ci, addr, len, &buf[..buf.len().min(16)]); }
                // Queue word writes to the RX buffer.
                for (i, chunk) in buf.chunks(4).enumerate() {
                    let mut w = [0u8; 4];
                    w[..chunk.len()].copy_from_slice(chunk);
                    let v = u32::from_le_bytes(w);
                    self.pending_bus_writes.push((addr.wrapping_add((i * 4) as u32), v));
                }
                // Mark the RX channel complete too.
                self.chans[ci].dma_done = true;
            }
        }
    }
}

/// FSB wire type codes (0x00..0x26 DATA, 0x80..0x89 CMD), verbatim from the
/// 0286 table at 0xB065D2C0 (FUN_80031a60). Source: sdk modules/fsb/include/fsb.h.
pub fn fsb_type_name(wire: u8) -> &'static str {
    match wire {
        0x00 => "DATA0", 0x01 => "DATA1", 0x02 => "DATA2", 0x03 => "DATA3",
        0x04 => "DATA4", 0x05 => "DATA5", 0x06 => "DATA6", 0x07 => "DATA7",
        0x08 => "DATA8", 0x09 => "DATA9", 0x0a => "DATA10", 0x0b => "DATA11",
        0x0c => "DATA12", 0x0d => "DATA13", 0x0e => "DATA14", 0x0f => "DATA15",
        0x10 => "DATA16", 0x11 => "DATA17", 0x12 => "DATA18", 0x13 => "DATA19",
        0x14 => "DATA20", 0x15 => "DATA21", 0x16 => "DATA22", 0x17 => "DATA23",
        0x18 => "DATA24", 0x19 => "DATA25", 0x1a => "DATA26", 0x1b => "DATA27",
        0x1c => "DATA28", 0x1d => "DATA29", 0x1e => "DATA30", 0x1f => "DATA31",
        0x20 => "DATA32", 0x21 => "DATA33", 0x22 => "DATA34", 0x23 => "DATA35",
        0x24 => "DATA36", 0x25 => "DATA37", 0x26 => "DATA38",
        0x80 => "CMD0", 0x81 => "CMD1", 0x82 => "CMD2", 0x83 => "CMD3",
        0x84 => "CMD4", 0x85 => "CMD5", 0x86 => "CMD6", 0x87 => "CMD7",
        0x88 => "CMD8", 0x89 => "CMD9",
        _ => "UNKNOWN",
    }
}