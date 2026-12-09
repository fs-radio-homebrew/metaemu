//! S/PDIF Transmitter (FS1230 / Chorus 3).
//!
//! The FS1230 (Chorus 3) SoC integrates an S/PDIF transmitter for digital
//! audio output. On the TechniSat DigitRadio 580 (0286) this feeds the
//! optical/coaxial S/PDIF output port.
//!
//! Register map (hypothesis from DesignWare S/PDIF TX, to be confirmed):
//!   Base: 0x02050000
//!   0x00  CTRL        Control register
//!   0x04  STATUS      Status register
//!   0x08  TX_FIFO     TX data FIFO (24-bit samples, packed as 32-bit: R<<16 | L)
//!   0x0C  CH_STATUS   Channel status bits (4 x 32-bit words = 192 bits/frame)
//!   0x1C  USER_DATA   User data bits
//!   0x20  INT_MASK    Interrupt mask
//!   0x24  INT_STAT    Interrupt status
//!   0x28  SAMP_RATE   Sample rate / clock divider
//!   0x2C  VALIDITY    Validity flag control
//!
//! References:
//!   - sdk/frontier-silicon/fs1230/spdif/include/spdif.h
//!   - Firmware audio path at 0xB0452A00..

use crate::peripherals::{Peripheral, SystemIrqController};
use std::sync::{Arc, Mutex};

pub const SPDIF_BASE: u32 = 0x0205_0000;
pub const SPDIF_IRQ: u32 = 55; // hypothesis, to be confirmed

// Register offsets
const SPDIF_CTRL:       usize = 0x00;
const SPDIF_STATUS:     usize = 0x04;
const SPDIF_TX_FIFO:    usize = 0x08;
const SPDIF_CH_STATUS:  usize = 0x0C; // 4 words: 0x0C, 0x10, 0x14, 0x18
const SPDIF_USER_DATA:  usize = 0x1C;
const SPDIF_INT_MASK:   usize = 0x20;
const SPDIF_INT_STAT:   usize = 0x24;
const SPDIF_SAMP_RATE:  usize = 0x28;
const SPDIF_VALIDITY:   usize = 0x2C;

// CTRL bits
const CTRL_EN:        u32 = 1 << 0;
const CTRL_RESET:     u32 = 1 << 1;
const CTRL_FIFO_EN:   u32 = 1 << 2;
const _CTRL_I2S_MODE: u32 = 1 << 3;     // unused
const _CTRL_VALID:    u32 = 1 << 4;     // unused
const _CTRL_USER:     u32 = 1 << 5;     // unused
const _CTRL_COPY:     u32 = 1 << 6;     // unused
const _CTRL_EMPH:     u32 = 1 << 7;     // unused
const _CTRL_PRO:      u32 = 1 << 8;     // unused (used via build_ch_status0)
const _CTRL_MUTE:     u32 = 1 << 9;     // unused (used via spdif_mute)
const _CTRL_LOOPBACK: u32 = 1 << 10;    // unused

// STATUS bits
const STAT_TX_EMPTY:    u32 = 1 << 0;
const STAT_TX_FULL:     u32 = 1 << 1;
const _STAT_UNDERRUN:   u32 = 1 << 2;   // unused (used via spdif_is_underrun)
const _STAT_PARITY_ERR: u32 = 1 << 3;   // unused
const _STAT_LOCK:       u32 = 1 << 4;   // unused

// INT_MASK / INT_STAT bits
const INT_UNDERRUN:     u32 = 1 << 1;
const _INT_TX_EMPTY:    u32 = 1 << 0;   // unused
const _INT_PARITY:      u32 = 1 << 2;   // unused
const _INT_LOCK_CHG:    u32 = 1 << 3;   // unused

// Channel Status bits (IEC 60958)
const CS_PRO:       u32 = 1 << 0;
const CS_COPY:      u32 = 1 << 1;
const _CS_EMPH:     u32 = 7 << 2;     // unused, reserved for future use
const _CS_MODE:     u32 = 3 << 5;     // unused, reserved for future use
const _CS_CAT:      u32 = 0xFF << 7;   // unused, reserved for future use
const _CS_SRC_NUM:  u32 = 0xF << 15;  // unused, reserved for future use
const _CS_CH_NUM:   u32 = 0xF << 19;  // unused, reserved for future use
const _CS_SR:       u32 = 0xF << 24;   // unused, reserved for future use
const _CS_CLK_ACC:  u32 = 3 << 28;     // unused, reserved for future use

// Sample rate codes
const SR_44K1:  u32 = 0x0;
const SR_48K:   u32 = 0x2;
const SR_32K:   u32 = 0x3;
const SR_88K2:  u32 = 0x8;
const SR_96K:   u32 = 0xA;
const SR_176K4: u32 = 0xC;
const SR_192K:  u32 = 0xE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpdifSampleRate {
    Hz32000  = 32000,
    Hz44100  = 44100,
    Hz48000  = 48000,
    Hz88200  = 88200,
    Hz96000  = 96000,
    Hz176400 = 176400,
    Hz192000 = 192000,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpdifFormat {
    Pcm16 = 0,
    Pcm24 = 1,
    Compressed = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpdifConfig {
    pub sample_rate: SpdifSampleRate,
    pub format: SpdifFormat,
    pub channels: u8,
    pub professional: bool,
    pub copyright: bool,
    pub emphasis: u8, // 0=none, 1=50/15us, 2=CCITT J.17
}

impl Default for SpdifConfig {
    fn default() -> Self {
        Self {
            sample_rate: SpdifSampleRate::Hz48000,
            format: SpdifFormat::Pcm16,
            channels: 2,
            professional: false,
            copyright: false,
            emphasis: 0,
        }
    }
}

pub struct SpdifTx {
    base: u32,
    regs: [u32; 0x40], // covers up to 0x3C
    irq: Arc<Mutex<SystemIrqController>>,
    irq_num: u32,
    trace: bool,
    initialized: bool,
    config: SpdifConfig,
    tx_fifo: Vec<u32>,
    fifo_size: usize,
    underrun: bool,
}

impl SpdifTx {
    pub fn new(base: u32, irq: Arc<Mutex<SystemIrqController>>, irq_num: u32) -> Self {
        Self {
            base,
            regs: [0; 0x40],
            irq,
            irq_num,
            trace: std::env::var_os("METAEMU_TRACE_SPDIF").is_some(),
            initialized: false,
            config: SpdifConfig::default(),
            tx_fifo: Vec::new(),
            fifo_size: 64, // typical FIFO depth
            underrun: false,
        }
    }

    fn sample_rate_to_reg(sr: SpdifSampleRate) -> u32 {
        match sr {
            SpdifSampleRate::Hz32000  => SR_32K,
            SpdifSampleRate::Hz44100  => SR_44K1,
            SpdifSampleRate::Hz48000  => SR_48K,
            SpdifSampleRate::Hz88200  => SR_88K2,
            SpdifSampleRate::Hz96000  => SR_96K,
            SpdifSampleRate::Hz176400 => SR_176K4,
            SpdifSampleRate::Hz192000 => SR_192K,
        }
    }

    fn build_ch_status0(&self) -> u32 {
        let mut val = 0u32;
        if self.config.professional { val |= CS_PRO; }
        if self.config.copyright { val |= CS_COPY; }
        val |= ((self.config.emphasis & 7) as u32) << 2;
        val |= if self.config.channels == 2 { 0 } else { 1 } << 5; // mode
        val |= 0x00 << 7; // category: general
        val
    }

    fn build_ch_status3(&self) -> u32 {
        Self::sample_rate_to_reg(self.config.sample_rate) << 24
    }

    fn update_irq(&mut self) {
        let active = (self.regs[SPDIF_INT_MASK / 4] & self.regs[SPDIF_INT_STAT / 4]) != 0;
        self.irq.lock().unwrap().set_level(self.irq_num, active);
    }

    /// Initialize with config (like spdif_init)
    pub fn init(&mut self, cfg: &SpdifConfig) {
        if self.initialized { return; }
        self.config = cfg.clone();

        // Soft reset
        self.regs[SPDIF_CTRL / 4] = CTRL_RESET;
        // Wait loop
        for _ in 0..1000 {}
        self.regs[SPDIF_CTRL / 4] = 0;

        // Sample rate
        self.regs[SPDIF_SAMP_RATE / 4] = Self::sample_rate_to_reg(cfg.sample_rate);

        // Channel status
        let cs0 = self.build_ch_status0();
        let cs3 = self.build_ch_status3();
        self.regs[SPDIF_CH_STATUS / 4] = cs0;
        self.regs[SPDIF_CH_STATUS / 4 + 1] = 0; // word 1
        self.regs[SPDIF_CH_STATUS / 4 + 2] = 0; // word 2
        self.regs[SPDIF_CH_STATUS / 4 + 3] = cs3;

        // Enable transmitter, FIFO, clear mute
        self.regs[SPDIF_CTRL / 4] = CTRL_EN | CTRL_FIFO_EN;
        self.regs[SPDIF_STATUS / 4] = STAT_TX_EMPTY; // FIFO empty initially
        self.regs[SPDIF_INT_MASK / 4] = INT_UNDERRUN; // mask underrun by default
        self.regs[SPDIF_INT_STAT / 4] = 0;

        self.initialized = true;
        self.tx_fifo.clear();
    }

    /// Start transmitter
    pub fn start(&mut self) {
        if !self.initialized { return; }
        self.regs[SPDIF_CTRL / 4] |= CTRL_EN;
    }

    /// Stop transmitter
    pub fn stop(&mut self) {
        self.regs[SPDIF_CTRL / 4] &= !CTRL_EN;
    }

    /// Write PCM samples (interleaved L/R) to TX FIFO
    /// Returns number of frames written
    pub fn write_samples(&mut self, samples: &[i16]) -> usize {
        if !self.initialized { return 0; }
        let mut written = 0;
        for chunk in samples.chunks(2) {
            if self.tx_fifo.len() >= self.fifo_size { break; }
            let l = chunk.get(0).copied().unwrap_or(0) as u16;
            let r = chunk.get(1).copied().unwrap_or(0) as u16;
            let word = ((r as u32) << 16) | (l as u32);
            self.tx_fifo.push(word);
            written += 1;
        }
        // Update status
        if self.tx_fifo.len() >= self.fifo_size {
            self.regs[SPDIF_STATUS / 4] &= !STAT_TX_EMPTY;
            self.regs[SPDIF_STATUS / 4] |= STAT_TX_FULL;
        } else {
            self.regs[SPDIF_STATUS / 4] |= STAT_TX_EMPTY;
            self.regs[SPDIF_STATUS / 4] &= !STAT_TX_FULL;
        }
        written
    }

    /// Simulate FIFO drain (called from step loop or audio thread)
    pub fn drain_fifo(&mut self, frames: usize) {
        if self.tx_fifo.is_empty() {
            self.underrun = true;
            self.regs[SPDIF_INT_STAT / 4] |= INT_UNDERRUN;
            self.update_irq();
            return;
        }
        let drain = frames.min(self.tx_fifo.len());
        self.tx_fifo.drain(0..drain);
        if self.tx_fifo.is_empty() {
            self.regs[SPDIF_STATUS / 4] |= STAT_TX_EMPTY;
            self.regs[SPDIF_STATUS / 4] &= !STAT_TX_FULL;
        }
    }

    fn read_reg(&mut self, off: usize) -> u32 {
        match off {
            SPDIF_CTRL => self.regs[SPDIF_CTRL / 4],
            SPDIF_STATUS => self.regs[SPDIF_STATUS / 4],
            SPDIF_TX_FIFO => 0, // write-only
            o if o >= SPDIF_CH_STATUS && o <= SPDIF_CH_STATUS + 12 && (o - SPDIF_CH_STATUS) % 4 == 0 => {
                self.regs[o / 4]
            }
            SPDIF_USER_DATA => self.regs[SPDIF_USER_DATA / 4],
            SPDIF_INT_MASK => self.regs[SPDIF_INT_MASK / 4],
            SPDIF_INT_STAT => self.regs[SPDIF_INT_STAT / 4],
            SPDIF_SAMP_RATE => self.regs[SPDIF_SAMP_RATE / 4],
            SPDIF_VALIDITY => self.regs[SPDIF_VALIDITY / 4],
            _ => 0,
        }
    }

    fn write_reg(&mut self, off: usize, val: u32) {
        match off {
            SPDIF_CTRL => {
                let old = self.regs[SPDIF_CTRL / 4];
                self.regs[SPDIF_CTRL / 4] = val;
                if (old & CTRL_RESET) == 0 && (val & CTRL_RESET) != 0 {
                    // Soft reset triggered
                    self.tx_fifo.clear();
                    self.regs[SPDIF_STATUS / 4] = STAT_TX_EMPTY;
                    self.underrun = false;
                    self.regs[SPDIF_INT_STAT / 4] = 0;
                }
            }
            SPDIF_TX_FIFO => {
                // TX FIFO write: val is packed R<<16 | L (16-bit each)
                if self.tx_fifo.len() < self.fifo_size {
                    self.tx_fifo.push(val);
                    self.regs[SPDIF_STATUS / 4] &= !STAT_TX_EMPTY;
                    if self.tx_fifo.len() >= self.fifo_size {
                        self.regs[SPDIF_STATUS / 4] |= STAT_TX_FULL;
                    }
                } else {
                    // Overflow - could set error status
                    self.regs[SPDIF_INT_STAT / 4] |= INT_UNDERRUN;
                    self.update_irq();
                }
            }
            o if o >= SPDIF_CH_STATUS && o <= SPDIF_CH_STATUS + 12 && (o - SPDIF_CH_STATUS) % 4 == 0 => {
                self.regs[o / 4] = val;
            }
            SPDIF_USER_DATA => self.regs[SPDIF_USER_DATA / 4] = val,
            SPDIF_INT_MASK => {
                self.regs[SPDIF_INT_MASK / 4] = val;
                self.update_irq();
            }
            SPDIF_INT_STAT => {
                // Write-1-to-clear
                self.regs[SPDIF_INT_STAT / 4] &= !val;
                self.update_irq();
            }
            SPDIF_SAMP_RATE => {
                self.regs[SPDIF_SAMP_RATE / 4] = val;
            }
            SPDIF_VALIDITY => {
                self.regs[SPDIF_VALIDITY / 4] = val;
            }
            _ => {}
        }
    }
}

impl Peripheral for SpdifTx {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let off = (addr - self.base) as usize;
        let v = self.read_reg(off);
        if self.trace { eprintln!("[SPDIF] R +{:#04x} -> {:#x}", off, v); }
        Ok(v)
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let off = (addr - self.base) as usize;
        if self.trace { eprintln!("[SPDIF] W +{:#04x} <- {:#x}", off, val); }
        self.write_reg(off, val);
        Ok(())
    }

    fn name(&self) -> &str { "S/PDIF Transmitter" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn irq_line(&mut self, _irq: u32) { self.update_irq(); }
}