//! Frontier Silicon Bus (FSB) / DMA engine handling channel setup, status flags, and SPI1/AT45 transfers.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use crate::peripherals::spi1::Spi1Bus;
use crate::peripherals::{SystemIrqController, At45Slave};
use std::collections::VecDeque;
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};


pub const FSB_CH_STAT_RX: u32 = 0x00020000;
pub const FSB_CH_STAT_100000: u32 = 0x00100000;
pub const FSB_CH_STAT_200000: u32 = 0x00200000;
pub const FSB_CH_STAT_MASK: u32 = 0x00320000;
pub const FSB_CH_STAT_ERROR: u32 = 0x00000032;
pub const FSB_CH_CTRL_READY: u32 = 0x0001_0000;
pub const FSB_CH_CTRL_RESET: u32 = 0x0008_0000;
pub const FSB_CH_CTRL_ENABLE: u32 = 0x8000_0000;
pub const FSB_RX_PENDING: u32 = FSB_CH_STAT_RX;
pub const FSB_READY: u32 = FSB_CH_CTRL_READY;

#[derive(Default, Clone)]
struct FsbChannel {
    config: u32,
    ctrl: u32,
    status: u32,
    reg10: u32,
    rx: std::collections::VecDeque<u32>,
    tx_last: u32,
    /// DMA view of the same channel: +0x00 memory address, raw +0x04 word
    /// (len[15:0], start bit16, direction bits[27:24]: 0x0 mem->periph,
    /// 0x4 periph->mem), completion latched as status 0x20000.
    addr: u32,
    ctrl_raw: u32,
    dma_done: bool,
}


pub struct FsbEngine {
    chans: Vec<FsbChannel>,
    irq: Arc<Mutex<SystemIrqController>>,
    /// SPI1 slave: AT45 DataFlash (raw 528-byte-page dump), reached by DMA.
    at45: Option<Vec<u8>>,
    /// SPI1 bus state shared with the SPI1 master registers.
    spi1: Arc<Mutex<Spi1Bus>>,
}

/// SPI1 shared state: programmed receive count (master +0x04 = count-1) and
/// the RX FIFO filled by the slave while CS is low; drained by RX DMA and by
/// PIO reads of master +0x60.
/// DMA peripheral-select word for the SPI1 master (0x02043300), observed in
/// image B's AT45 read path.
pub const DMA_PERIPH_SPI1: u32 = 0x0101_0CD8;

impl FsbEngine {
    pub fn new(irq: Arc<Mutex<SystemIrqController>>) -> Self {
        // 0x02001000..0x02001200 spans 16 channels of 0x20 bytes.
        Self { chans: vec![FsbChannel::default(); 16], irq, at45: None, spi1: Arc::new(Mutex::new(Spi1Bus::default())) }
    }

    fn index(addr: u32) -> Option<(usize, usize)> {
        if !(0x0200_1000..0x0200_1200).contains(&addr) { return None; }
        let o = (addr - 0x0200_1000) as usize;
        (o % 4 == 0).then(|| (o / 0x20, (o % 0x20) / 4))
    }

    /// Live status: the stored sticky bits plus RX-pending while the FIFO holds
    /// data. The firmware masks this to {0x20000, 0x100000, 0x200000}.
    fn status(&self, ch: usize) -> u32 {
        let c = &self.chans[ch];
        let mut s = c.status;
        if c.rx.is_empty() && !c.dma_done { s &= !FSB_CH_STAT_RX; } else { s |= FSB_CH_STAT_RX; }
        s
    }

    pub fn attach_at45(&mut self, data: Vec<u8>) { self.at45 = Some(data); }
    pub fn spi1_bus(&self) -> Arc<Mutex<Spi1Bus>> { self.spi1.clone() }

    /// The first started, not yet completed channel (start = ctrl bit16).
    fn pending_dma(&self) -> Option<DmaJob> {
        let ch = (0..self.chans.len()).find(|&i| { let c = &self.chans[i]; c.ctrl_raw & 0x1_0000 != 0 && !c.dma_done })?;
        let c = &self.chans[ch];
        Some(DmaJob { ch, addr: c.addr, len: c.ctrl_raw & 0xFFFF, to_periph: c.ctrl_raw & 0x0400_0000 == 0, periph: c.config })
    }

    /// SPI1 + AT45. TX: the command phase; the slave answers with the
    /// programmed count (master +0x04 + 1) of bytes into the RX FIFO.
    /// RX: drain `len` bytes from the FIFO.
    fn spi_exchange(&self, job: &DmaJob, tx: &[u8]) -> Vec<u8> {
        if job.periph != DMA_PERIPH_SPI1 { return if job.to_periph { Vec::new() } else { vec![0xFF; job.len as usize] }; }
        let mut bus = self.spi1.lock().unwrap();
        if job.to_periph {
            if let (Some(f), false) = (&self.at45, tx.is_empty()) {
                let n = bus.count as usize + 1;
                bus.rx = At45Slave::respond(f, tx, n).into();
            }
            Vec::new()
        } else {
            (0..job.len).map(|_| bus.rx.pop_front().unwrap_or(0xFF)).collect()
        }
    }

    pub fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let Some((ch, reg)) = Self::index(addr) else { return Err(format!("invalid FSB register {:#x}", addr)); };
        Ok(match reg {
            0 => self.chans[ch].rx.pop_front().unwrap_or(self.chans[ch].addr), // RX data word / DMA address (+0x00)
            1 => if self.chans[ch].ctrl_raw != 0 { self.chans[ch].ctrl_raw } else { self.chans[ch].ctrl }, // ctrl (+0x04)
            2 => self.chans[ch].config,                      // cfg/width (+0x08)
            3 => self.status(ch) & FSB_CH_STAT_MASK,         // status (+0x0C)
            4 => self.chans[ch].reg10,                       // aux (+0x10)
            _ => 0,
        })
    }

    pub fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let Some((ch, reg)) = Self::index(addr) else { return Err(format!("invalid FSB register {:#x}", addr)); };
        let c = &mut self.chans[ch];
        match reg {
            0 => { c.tx_last = val; c.addr = val; } // TX data word / DMA memory address
            // +0x04 config/control; 0x80000 resets the channel.
            1 if val & FSB_CH_CTRL_RESET != 0 => { c.ctrl = 0; c.config = 0; c.status = 0; c.reg10 = 0; c.rx.clear(); c.ctrl_raw = 0; c.dma_done = false; }
            1 => {
                c.ctrl = (c.ctrl & 0x8000_0000) | (val & 0xFFFF) | (val & FSB_CH_CTRL_ENABLE);
                // Re-programming the length (start bit clear) re-arms the channel.
                if val & 0x1_0000 == 0 { c.dma_done = false; }
                c.ctrl_raw = val;
            }
            2 => c.config = val,
            // +0x0C status: write clears the latched completion; RX/FSB bits are W1C.
            3 => { c.status &= !(val & FSB_CH_STAT_MASK); c.dma_done = false; }
            4 => c.reg10 = val,
            _ => {}
        }
        Ok(())
    }

    /// Push an FSB frame (`words`) onto channel `ch`, mark RX data pending and
    /// raise external IRQ `irq`. Returns the number of words queued.
    pub fn inject(&mut self, ch: usize, irq: u32, words: &[u32]) -> usize {
        if ch >= self.chans.len() { return 0; }
        let c = &mut self.chans[ch];
        c.rx.extend(words.iter().copied());
        c.status |= FSB_CH_STAT_RX;
        self.irq.lock().unwrap().trigger(irq);
        debug!("FSB inject ch{} irq{} ({} words)", ch, irq, words.len());
        words.len()
    }

    /// Channels with data still queued (for diagnostics/tests).
    pub fn pending(&self) -> Vec<usize> {
        (0..self.chans.len()).filter(|&c| !self.chans[c].rx.is_empty()).collect()
    }
}

/// FSB wire type codes (0x00..0x26 DATA, 0x80..0x89 CMD), verbatim from the
/// 0286 table at 0xB065D2C0 (FUN_80031a60). Source: sdk modules/fsb/include/fsb.h.
pub fn fsb_type_name(wire: u8) -> &'static str {
    match wire {
        0x00 => "FSB_TYPE_INVALID",
        0x01 => "FSB_TYPE_DATA_DD", 0x02 => "FSB_TYPE_DATA_FIC", 0x03 => "FSB_TYPE_DATA_DLS",
        0x04 => "FSB_TYPE_DATA_RDS", 0x05 => "FSB_TYPE_DATA_MCI", 0x06 => "FSB_TYPE_DATA_PAD",
        0x07 => "FSB_TYPE_DATA_SSIS", 0x08 => "FSB_TYPE_DATA_ASF_CMD", 0x09 => "FSB_TYPE_DATA_PADDING",
        0x0A => "FSB_TYPE_DATA_FMSTAT", 0x0B => "FSB_TYPE_DATA_TS", 0x0C => "FSB_TYPE_DATA_DAB_PACKET",
        0x0D => "FSB_TYPE_DATA_DAB_DG", 0x0E => "FSB_TYPE_DATA_DAB_FIG", 0x0F => "FSB_TYPE_DATA_DAB_FIG_0_13",
        0x10 => "FSB_TYPE_DATA_XPAD", 0x11 => "FSB_TYPE_DATA_AST", 0x12 => "FSB_TYPE_DATA_DABMP2",
        0x13 => "FSB_TYPE_DATA_MP3", 0x14 => "FSB_TYPE_DATA_PCM", 0x15 => "FSB_TYPE_DATA_ADPCM",
        0x16 => "FSB_TYPE_DATA_LPCM", 0x17 => "FSB_TYPE_DATA_WPCM", 0x18 => "FSB_TYPE_DATA_WMA",
        0x19 => "FSB_TYPE_DATA_REAL", 0x1A => "FSB_TYPE_DATA_WAVE", 0x1B => "FSB_TYPE_DATA_ASF",
        0x1C => "FSB_TYPE_DATA_RM", 0x1D => "FSB_TYPE_DATA_RAD", 0x1E => "FSB_TYPE_DATA_EA",
        0x1F => "FSB_TYPE_DATA_AACSUP", 0x20 => "FSB_TYPE_DATA_AAC", 0x21 => "FSB_TYPE_DATA_MP4",
        0x22 => "FSB_TYPE_DATA_AAC_ADTS", 0x23 => "FSB_TYPE_DATA_FLAC", 0x24 => "FSB_TYPE_DATA_ICY",
        0x25 => "FSB_TYPE_DATA_ALAC", 0x26 => "FSB_TYPE_DATA_SILENCE",
        0x80 => "FSB_TYPE_CMD_EOC", 0x81 => "FSB_TYPE_CMD_DABPHY_RESTART", 0x82 => "FSB_TYPE_CMD_FLUSH",
        0x83 => "FSB_TYPE_CMD_DRAIN", 0x84 => "FSB_TYPE_CMD_END", 0x85 => "FSB_TYPE_CMD_MSG",
        0x86 => "FSB_TYPE_CMD_STREAM_PARAMS", 0x87 => "FSB_TYPE_CMD_FLUSH_AU",
        0x88 => "FSB_TYPE_CMD_DISCONTINUITY", 0x89 => "FSB_TYPE_CMD_CLOSED",
        _ => "FSB_TYPE_UNKNOWN",
    }
}

/// A decoded FSB message from a frame header word (see fsb_fw.c fsb_hw_rx_isr):
/// type = low byte, stream = next byte, len = high 16 bits; payload follows in
/// the next 3 words.
#[derive(Debug, Clone, PartialEq)]
pub struct FsbMsg {
    pub wire_type: u8,
    pub stream: u8,
    pub len: u16,
    pub payload: [u8; 12],
}

impl FsbMsg {
    pub fn name(&self) -> &'static str { fsb_type_name(self.wire_type) }
    /// Decode one message from its header word plus three payload words.
    pub fn decode(hdr: u32, w1: u32, w2: u32, w3: u32) -> Self {
        let len = ((hdr >> 16) & 0xFFFF) as u16;
        let mut payload = [0u8; 12];
        payload[0..4].copy_from_slice(&w1.to_le_bytes());
        payload[4..8].copy_from_slice(&w2.to_le_bytes());
        payload[8..12].copy_from_slice(&w3.to_le_bytes());
        Self { wire_type: (hdr & 0xFF) as u8, stream: ((hdr >> 8) & 0xFF) as u8, len, payload }
    }
}

/// MMIO mapping of the FSB engine at 0x02001000; forwards to the shared engine.
struct FsbShare(Arc<Mutex<crate::peripherals::FsbEngine>>);
impl Peripheral for FsbShare {
    fn read32(&mut self, a: u32) -> Result<u32, String> { self.0.lock().unwrap().read32(a) }
    fn write32(&mut self, a: u32, v: u32) -> Result<(), String> { self.0.lock().unwrap().write32(a, v) }
    fn name(&self) -> &str { "FSB channel engine" }
    fn base_addr(&self) -> u32 { 0x0200_1000 }
    fn size(&self) -> u32 { 0x200 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn fsb(&self) -> Option<Arc<Mutex<crate::peripherals::FsbEngine>>> { Some(self.0.clone()) }
    fn take_dma(&mut self) -> Option<DmaJob> { self.0.lock().unwrap().pending_dma() }
    fn dma_exchange(&mut self, job: &DmaJob, tx: &[u8]) -> Vec<u8> { self.0.lock().unwrap().spi_exchange(job, tx) }
    fn dma_complete(&mut self, job: &DmaJob) {
        let mut e = self.0.lock().unwrap();
        let c = &mut e.chans[job.ch];
        c.ctrl_raw &= !0x1_0000;
        c.dma_done = true;
    }
}
