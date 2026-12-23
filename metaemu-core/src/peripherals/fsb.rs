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
    /// MDC status (+0x0C) for list mode: 0x20000 node done, 0x200000 list
    /// done, 0x100000 error. Write-1-to-clear.
    pub status: u32,
    /// List mode started (ctrl bit 18), waiting for the memory layer to walk it.
    pub list_pending: bool,
    /// MDC interrupt line (32+ch) currently asserted.
    pub irq_line: bool,
    /// MCP->META RX word queue (FSB message words for class-20/43 ports,
    /// popped by reads of the channel data register +0x00). Fed by the
    /// METAEMU_MCP_STUB model in list_exchange/list_done.
    pub rxq: std::collections::VecDeque<u32>,
    /// Accumulated TX payload bytes for the in-flight class-20/43 list.
    pub mcp_tx: Vec<u8>,
    /// Descriptor the live (audio-out) list walk is currently transferring:
    /// read back through +0x00 like the hardware's current-node register.
    pub cur_node: u32,
}

/// SPIM data register (0x02043360) as encoded in a descriptor/config word:
/// (addr & 0x1fffffc) >> 2.
pub const MDC_PERIPH_SPIM_DATA: u32 = (0x0204_3360 & 0x01ff_fffc) >> 2;
/// Same for the SPIM0 data register (0x02043560, KSZ8851 Ethernet).
pub const MDC_PERIPH_SPIM0_DATA: u32 = (0x0204_3560 & 0x01ff_fffc) >> 2;
/// System IRQ raised by MDC channel `ch` (imageA irq_register_handler(.., 0x1c+ch) -> 32+ch).
pub const fn mdc_irq(ch: u32) -> u32 { 32 + ch }
/// SPIM interrupt line (imageA irq_register_handler(.., 8, spim_isr) -> IRQ 12).
pub const SPIM_IRQ: u32 = 12;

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
    /// SPIM0 bus (0x02043500): SDK 2.5/2.6 drive the KSZ8851 by DMA.
    pub spim0: Option<Arc<Mutex<Spi1Bus>>>,
    /// The list being completed moved SPIM0 data (its done event goes there).
    spim0_done: bool,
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
            spim0: None,
            spim0_done: false,
        }
    }

    pub fn attach_at45(&mut self, data: Vec<u8>) {
        self.spi1.lock().unwrap().flash = data.clone();
        self.at45 = Some(data);
    }
    /// Current AT45 contents (including DFU/firmware writes).
    pub fn at45_data(&self) -> Option<Vec<u8>> {
        self.at45.as_ref()?;
        Some(self.spi1.lock().unwrap().flash.clone())
    }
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
            // Read from the live bus copy (spi1.flash), which also receives the
            // firmware's AT45 writes; `self.at45` is only the power-on snapshot
            // (reading it made every NVRAM write invisible to DMA reads).
            if self.at45.is_some() && !tx.is_empty() {
                // The AT45 continuous read keeps clocking out bytes for as long as
                // CS stays low. Model one full 528-byte page per command and
                // remember how many bytes the paired RX channel still has to
                // drain; the remainder is dropped on completion so the next
                // command starts at a page boundary (page-aligned transfers).
                // The master stops the clock after the programmed count
                // (+0x04 + 1, loaded in xfer_left by the start bit): image B
                // reads a tail shorter than 8 bytes by PIO only and then waits
                // for the RX FIFO to be empty (+0x28 bit 3), so a whole page
                // left there hung the boot (0058 V2.9.10c, 3-byte tail).
                let n = match bus.xfer_left as usize { 0 => 528, c => c.min(528) };
                let rx = At45Slave::respond(&bus.flash, tx, n);
                bus.rx = rx.into();
                bus.rx_page_len = job.len as usize;
                bus.rx_page_left = n;
            }
        }
        // Return RX bytes (or dummy for TX)
        if job.to_periph { Vec::new() } else {
            let take = (job.len as usize).min(bus.rx.len());
            let mut v: Vec<u8> = bus.rx.drain(..take).collect();
            v.resize(job.len as usize, 0xFF);
            bus.rx_page_left = bus.rx_page_left.saturating_sub(take);
            v
        }
    }
}

impl FsbEngine {
    /// First channel with a started descriptor list: (ch, first descriptor).
    pub fn take_list(&mut self) -> Option<(u8, u32)> {
        let ch = (0..self.chans.len()).find(|&i| self.chans[i].list_pending)?;
        self.chans[ch].list_pending = false;
        Some((ch as u8, self.chans[ch].addr))
    }

    /// Pop one MCP->META RX word for the firmware RX drain (0x800386AC).
    /// The drain helper (ROM slot 0x268, called at 0x800386f8) receives a
    /// ring-slot pointer (ctx+0x128+80 base + chan<<5; class-20 ring at
    /// 0xB0271560, channel 5) and must return the next word from that
    /// channel's data-register FIFO. Channel is picked by slot range
    /// (observed node rings: ch5 0xB0271560.., ch6 0xB0271620..), falling
    /// back to whichever of ch5/ch6 has queued words. Empty queue reads 0,
    /// like the hardware data register.
    pub fn mcp_pop_word(&mut self, slot: u32) -> u32 {
        let preferred = if (0xB027_1560..0xB027_1600).contains(&slot) { 5 }
            else if (0xB027_1620..0xB027_1700).contains(&slot) { 6 }
            else { 5 };
        let other = if preferred == 5 { 6 } else { 5 };
        for ch in [preferred, other] {
            if let Some(w) = self.chans[ch].rxq.pop_front() { return w; }
        }
        0
    }

    /// One descriptor's data phase against the addressed peripheral.
    /// Only the SPIM data register is modelled (AT45 slave transaction).
    pub fn list_exchange(&mut self, periph: u32, to_periph: bool, tx: &[u8], len: usize) -> Vec<u8> {
        // METAEMU_FSB_DUMP=<dir>: index line per list in <dir>/index.txt and the
        // raw mem->periph bytes appended to <dir>/p<periph>.bin (stream capture).
        {
            use std::io::Write;
            static D: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
            if let Some(d) = D.get_or_init(|| std::env::var("METAEMU_FSB_DUMP").ok()).as_ref().filter(|_| len > 0) {
                static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let head: String = tx.iter().take(32).map(|b| format!("{:02x}", b)).collect();
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(format!("{}/index.txt", d)) {
                    let _ = writeln!(f, "{} periph={:#x} to_periph={} len={} txlen={} head={}", n, periph, to_periph, len, tx.len(), head);
                }
                if to_periph {
                    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(format!("{}/p{:x}.bin", d, periph & 0x7f_ffff)) {
                        let _ = f.write_all(tx);
                    }
                }
            }
        }
        // MCP stub: remember bulk payloads sent to the class-20/43 ports
        // (periph selects 0x5c00 / 0x6400) so list_done can synthesise the
        // MCP->META return message (see list_done).
        if to_periph && matches!(periph & 0x7f_ffff, 0x5c00 | 0x6400) && crate::env_flag!("METAEMU_MCP_STUB") {
            let ch = if periph & 0x7f_ffff == 0x5c00 { 5 } else { 6 };
            self.chans[ch].mcp_tx.extend_from_slice(tx);
        }
        let bus = match periph & 0x7F_FFFF {
            MDC_PERIPH_SPIM_DATA => &self.spi1,
            MDC_PERIPH_SPIM0_DATA if self.spim0.is_some() => { self.spim0_done = true; self.spim0.as_ref().unwrap() }
            _ => return if to_periph { Vec::new() } else { vec![0xFF; len] },
        };
        let mut bus = bus.lock().unwrap();
        if to_periph {
            bus.shift_out(tx);
            bus.count_bytes(tx.len() as u32);
            return Vec::new();
        }
        if bus.xfer_left == 0 { bus.dma_rx_early += len as u32; } else { bus.count_bytes(len as u32); }
        bus.read_slave(len)
    }

    /// Descriptor list finished: set MDC status, signal the SPIM (DMA complete,
    /// status 0x40) and raise the interrupts the firmware enabled.
    /// Intermediate descriptor completion of a running audio-out list:
    /// transfer-complete (bit17) + interrupt, without the end-of-list bit21,
    /// so the firmware ISR retires one buffer per descriptor like on hardware.
    pub fn desc_done(&mut self, ch: u8) {
        let n = mdc_irq(ch as u32);
        let c = &mut self.chans[ch as usize];
        c.status |= 0x2_0000;
        c.irq_line = true;
        if (ch == 5 || ch == 6) && crate::env_flag!("METAEMU_TRACE_FSB56") {
            eprintln!("[FSB56] ch{} DESC DONE status={:#x}", ch, c.status);
        }
        self.irq.lock().unwrap().set_level(n, true);
    }

    pub fn list_done(&mut self, ch: u8, desc_irq: bool) {
        let c = &mut self.chans[ch as usize];
        c.status |= 0x2_0000 | 0x20_0000;
        c.ctrl_raw &= !0x4_0000;
        // MCP stub: after a class-20/43 bulk TX list, the (unmodelled) audio
        // coprocessor answers with an FSB message on the same channel:
        // header word (type | stream<<8 | len<<16) + payload words, then
        // RX-pending status + IRQ so the firmware RX ISR (0xB009A8D8 class
        // 20) runs and can signal the parked decode thread. Message type
        // from METAEMU_MCP_STUB: "eoc" (default, len 0) or "pcm" (payload =
        // the TX bytes just sent, header len = byte count capped).
        if crate::env_flag!("METAEMU_MCP_STUB") && (ch == 5 || ch == 6) {
            let payload = std::mem::take(&mut c.mcp_tx);
            let mode = std::env::var("METAEMU_MCP_STUB").unwrap_or_default();
            let (wtype, body): (u32, Vec<u8>) = if mode == "pcm" { (0x14, payload[..payload.len().min(12)].to_vec()) } else { (0x80, Vec::new()) };
            let hdr = wtype | (0 << 8) | (((body.len() as u32) & 0xffff) << 16);
            let mut words: Vec<u32> = Vec::new();
            words.push(hdr);
            for chunk in body.chunks(4) {
                let mut b = [0u8; 4];
                b[..chunk.len()].copy_from_slice(chunk);
                words.push(u32::from_le_bytes(b));
            }
            // Frame format (decoded from 0x800386AC): the RX drain reads
            // words until one equals the first word (header repeated as
            // terminator); the ISR then requires count > 3 to dispatch.
            while words.len() < 4 { words.push(0); }
            words.push(hdr);
            if trace_mmio() { eprintln!("[MCP-STUB] ch{} return type={:#x} len={} words={}", ch, wtype, body.len(), words.len()); }
            c.rxq.extend(words);
            c.status |= 0x2_0000 | 0x2; // RX pending (list bit17 + message bit1: the class-20 ISR at 0xB009A8D8 gates on raw status bit1 via fsb_chan_status 0x80038390)
            self.irq.lock().unwrap().pulse(mdc_irq(ch as u32));
            c.irq_line = true;
        }
        let chan_irq = c.ctrl_raw & 0x8000_0000 != 0;
        let spim_irq = {
            let spim0 = std::mem::take(&mut self.spim0_done);
            let bus = match &self.spim0 { Some(b) if spim0 => b, _ => &self.spi1 };
            let mut bus = bus.lock().unwrap();
            bus.spim_status |= 0x40;
            bus.update_irq();
            bus.spim_ie & 0x40 != 0
        };
        let mut irq = self.irq.lock().unwrap();
        let n = mdc_irq(ch as u32);
        if (ch == 5 || ch == 6) && crate::env_flag!("METAEMU_TRACE_FSB56") {
            eprintln!("[FSB56] ch{} LIST DONE chan_irq={} desc_irq={} enabled={} status={:#x}", ch, chan_irq, desc_irq, irq.is_enabled(n), self.chans[ch as usize].status);
        }
        if chan_irq || desc_irq {
            // Line stays asserted until the firmware clears the MDC status
            // (dma_chan_clear_irq W1C on +0x0C); edge-configured lines latch.
            // Assert regardless of the enable mask: the controller masks at
            // delivery and latches edges, like the hardware status bit. Our
            // lists complete synchronously inside the MMIO write that starts
            // them, so a line enabled just after the start (or masked in a
            // critical section) used to lose the completion forever: the 0037
            // S/PDIF pump (MDC ch5/ch6) then stalled the decode thread after
            // ~35 lists. METAEMU_MDC_IRQ_GATE restores the old gating.
            if !crate::env_flag!("METAEMU_MDC_IRQ_GATE") || irq.is_enabled(n) {
                self.chans[ch as usize].irq_line = true;
                irq.set_level(n, true);
            }
        }
        if trace_mmio() { eprintln!("[MDC] ch{} LIST done (irq ch={} spim={})", ch, chan_irq || desc_irq, spim_irq); }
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
                if !c.rxq.is_empty() {
                    // MCP->META FSB message word queue (class-20/43 stub).
                    let w = c.rxq.pop_front().unwrap();
                    if crate::env_flag!("METAEMU_MCP_STUB") {
                        static POPN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                        let n = POPN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if n < 8 || n % 10000 == 0 { eprintln!("[MCP-STUB] pop#{n} ch{} word={:08x} left={}", ch, w, c.rxq.len()); }
                    }
                    w
                } else if c.cur_node != 0 && !crate::env_flag!("METAEMU_NO_DMA_CURNODE") {
                    // List mode: the MDC returns the descriptor being transferred.
                    // The audio ISRs (0286 FUN_b00fbfe4 / FUN_b00fcdb8) read it and
                    // locate it in their descriptor ring (FUN_800384fc) to count
                    // the consumed buffers; 0 meant "none consumed", so the S/PDIF
                    // framer refilled buffers the DMA was not playing (silence).
                    c.cur_node
                } else if c.ctrl_raw & 0x0400_0000 != 0 {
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
            0x0C if c.status != 0 || c.list_pending => c.status,
            0x0C => {
                // Channel status. imageB (0x974) polls this and waits for the
                // value to become exactly 0x20000: bit17 (0x20000) = transfer
                // COMPLETE, bit16 (0x10000) = channel BUSY/active. While a DMA is
                // in flight the channel is busy (0x10000); once serviced
                // (dma_done) it is complete and no longer busy -> 0x20000.
                // Low raw status bits (error 0x32 / RX-pending bit1) are ORed
                // in: fsb_chan_status (0x80038390) extracts exactly those
                // bits from +0x0C for the class-20/43 message ISRs, while
                // list polling waits for the synthesized 0x20000.
                let low = c.status & 0x32;
                if c.dma_done {
                    0x20000 | low
                } else if c.ctrl_raw & 0x1_0000 != 0 {
                    0x10000 | low // started, not yet serviced
                } else {
                    low
                }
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
            0x0C => {
                c.status &= !val; // write-1-to-clear (dma_chan_clear_irq)
                if (ch == 5 || ch == 6) && crate::env_flag!("METAEMU_TRACE_FSB56") {
                    eprintln!("[FSB56] ch{} W1C {:#x} -> status={:#x} line={}", ch, val, c.status, c.irq_line);
                }
                if c.irq_line && (c.status & 0x30_0000 == 0 || (c.status & 0x2 == 0 && c.rxq.is_empty())) {
                    c.irq_line = false;
                    self.irq.lock().unwrap().set_level(mdc_irq(ch as u32), false);
                }
            }
            _ => {}
        }
        if off == 0x04 {
            let c = &mut self.chans[ch];
            if val & 0x8_0000 != 0 { c.status = 0; c.list_pending = false; } // reset
            if (ch == 5 || ch == 6) && val & 0x4_0000 != 0 && crate::env_flag!("METAEMU_TRACE_FSB56") {
                eprintln!("[FSB56] ch{} list-start req ctrl={:#x} status={:#x} pending={} -> {}", ch, val, c.status, c.list_pending, if !c.list_pending && c.status & 0x20_0000 == 0 { "START" } else { "IGNORED" });
            }
            if val & 0x4_0000 != 0 && !c.list_pending && c.status & 0x20_0000 == 0 {
                c.status = 0;
                c.list_pending = true;
                if trace_mmio() { eprintln!("[MDC] ch{} LIST start desc={:#x}", ch, c.addr); }
            }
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
    fn take_dma_list(&mut self) -> Option<(u8, u32)> { self.take_list() }
    fn dma_list_exchange(&mut self, periph: u32, to_periph: bool, tx: &[u8], len: usize) -> Vec<u8> { self.list_exchange(periph, to_periph, tx, len) }
    fn dma_list_done(&mut self, ch: u8, irq: bool) { self.list_done(ch, irq) }
    fn dma_desc_done(&mut self, ch: u8) { self.desc_done(ch) }
    fn dma_desc_current(&mut self, ch: u8, node: u32) { if let Some(c) = self.chans.get_mut(ch as usize) { c.cur_node = node; } }
    fn dma_exchange(&mut self, job: &DmaJob, tx: &[u8]) -> Vec<u8> { self.spi_exchange(job, tx) }
    fn take_bus_writes(&mut self) -> Vec<(u32, u32)> { std::mem::take(&mut self.pending_bus_writes) }
    fn dma_complete(&mut self, job: &DmaJob) {
        let ch = job.ch as usize;
        if ch < self.chans.len() {
            self.chans[ch].ctrl_raw &= !0x1_0000;
            self.chans[ch].dma_done = true;
        }
        // For the SPI1/AT45 RX channel, record the end-of-buffer address
        // (dst + len) so image B's poll on the SPI1 master config register
        // (0x02043300) sees the transfer as complete.
        if !job.to_periph && job.ctrl_raw == DMA_PERIPH_SPI1 {
            let end = job.addr.wrapping_add(job.len);
            let mut bus = self.spi1.lock().unwrap();
            bus.dma_end = end;
            // The AT45 slave clocks out a full page (528 B) per command while the
            // paired RX channel only drains `len` bytes. Drop the leftovers so the
            // next command's response starts at a page boundary instead of being
            // offset by the previous transfer's tail.
            // Exception: the RX DMA only moves the 8-byte-aligned part of the
            // programmed SPI count (master +0x04 + 1); the firmware drains the
            // remaining tail bytes from the FIFO by PIO (+0x24 level, +0x60 data).
            // E.g. image B record read: count 526, DMA len 520, 6 bytes by PIO.
            let tail = (bus.xfer_left as usize).saturating_sub(job.len as usize);
            bus.rx.truncate(tail);
            bus.rx_page_left = 0;
        }
        // The AT45 continuous read is a two-channel transfer: the firmware first
        // starts the TX channel (which issues the 0xE8 command and, in
        // spi_exchange(), fills the SPI1 RX FIFO from the flash), then starts the
        // RX channel, whose own run_dma()/dma_exchange() drains the FIFO into the
        // destination buffer. We must NOT also copy the FIFO here on TX
        // completion: doing so wrote the response twice and left the RX channel
        // draining an empty/mis-aligned FIFO, corrupting the second record.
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