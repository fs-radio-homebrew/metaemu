//! ADC / GPIO entropy controller at 0x02047000 (Chorus 3).
//!
//! The firmware (imageB main C at 0xE30) initializes the ADC for the boot
//! entropy gatherer:
//!   0x02047158 bit 5  = ADC enable (write 1)
//!   0x02047048        = GPIO/ADC config (write 0xc00a/0xc04a/0xc00b)
//!   0x0204704C        = ADC data register:
//!                       read: bit 0 = done (1), bits [10:1] = 10-bit sample
//!                       write: start conversion (value ignored)
//!
//! The firmware polls 0x0204704C bit 0 until done, then extracts the sample.
//! Without this model, the poll loop at 0x1978-0x1984 never exits, and the
//! firmware falls back to the AT45 bit-bang loop (0xE0000264) forever.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use std::sync::Mutex;

/// Sample presented on reads of +0x4C: bit 0 = done, bits [10:1] = 10-bit value.
///
/// This is the *board* half of the ADC: which voltage each AUX channel sits at
/// depends on the straps (key ladder, DFU combination, panel ladder), and the
/// firmware turns those counts into keys / boot modes. Two callers need it, so
/// it lives here:
///
///   * [`AdcController`], when the class-4 block is mapped (every product),
///   * the CPU's unmapped-MMIO fallback (`cpu::mmio_read`), for a board whose
///     config does not declare an ADC.
///
/// Keeping one implementation is what makes a mapped and an unmapped ADC
/// behave the same: a board does not lose its DFU combination just because a
/// `kind: adc` line was added to its config.
///
pub fn sample(ch: usize, tick: u64) -> u32 {
    // Injected level wins: METAEMU_KEYS, the held DFU combination, the panel
    // ladder. `tick` supplies 1 LSB of noise so the boot entropy gatherer
    // (von Neumann extractor over the sample LSB) always makes progress.
    if let Some(k) = crate::peripherals::adc_key(ch).or_else(|| crate::peripherals::panel_adc(ch)) {
        let j = (tick as u32) & 1;
        return (((k as u32 + j) & 0x3FF) << 1) | 1;
    }
    let mut x = tick ^ 0x9E37_79B9_7F4A_7C15;
    x ^= x >> 33; x = x.wrapping_mul(0xff51_afd7_ed55_8ccd); x ^= x >> 33;
    // Key ladders (ch1, ch2): no key pressed = near full scale. The kernel key
    // scanner maps 0..966 to keys 0..8 per channel and >= 967 to "none"; a
    // mid-scale reading looks like two keys held forever. Other channels
    // (thermistor, signal level) sit mid-scale.
    let s = if ch == 1 || ch == 2 { 0x3FC + (x as u32 & 3) } else { 0x200 + (x as u32 & 3) };
    (s << 1) | 1
}

pub struct AdcController {
    base: u32,
    /// Register file for the whole 0x02047000 window.
    ///
    /// Every offset is write-through: what the firmware writes it can read
    /// back, exactly like the unmapped-MMIO fallback in `cpu::mmio_read`
    /// (which returns the last written value). That matters because the boot
    /// code sets up GPIO/pinmux/clock registers in this window and reads them
    /// back; answering 0 to those reads sends it down a different path and it
    /// never reaches the panel driver. Only the registers below with real
    /// semantics override the stored value.
    regs: std::collections::BTreeMap<u32, u32>,
    /// 0x0204704C: last converted sample (reads re-sample; see `data`)
    data: u32,
    /// Deterministic 2-bit jitter for entropy (from AGENTS.md)
    jitter: u32,
    /// PLL locked flag. Raised when the audio PLL is programmed so the
    /// firmware's clk_pll_wait_lock() loop on 0x02047304 bit 0 completes
    /// instead of spinning for ever (lock reads were 0 before this change).
    audio_pll_locked: bool,
}

impl AdcController {
    pub fn new(base: u32) -> Self {
        Self { base, regs: Default::default(), data: 0, jitter: 0, audio_pll_locked: false }
    }

    fn start_conversion(&mut self) {
        // A write to +0x4C starts a conversion; it completes at once, so the
        // next read of the register re-samples (see `sample`).
        self.jitter = self.jitter.wrapping_add(1);
        let ch = ((self.reg(0x048) >> 3) & 7) as usize;
        self.data = sample(ch, self.jitter as u64);
    }

    /// Last sample the block converted (dumps/debug); reads of +0x4C take a
    /// fresh one.
    pub fn last_sample(&self) -> u32 { self.data }

    fn reg(&self, off: u32) -> u32 { self.regs.get(&off).copied().unwrap_or(0) }
    fn set(&mut self, off: u32, val: u32) { self.regs.insert(off, val); }
}

impl Peripheral for AdcController {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        if trace_mmio() { eprintln!("[ADC] R {:#x} off={:#x}", addr, offset); }
        Ok(match offset {
            // Done bit: the driver cluster (FUN_8003a28c) polls bit 0 here
            // after starting the block and spins for ever if it never rises.
            0x044 => self.reg(0x044) | 1,
            // Channel selected by the last 0x02047048 write ((ch<<3)|
            // 0xC002). Conversion is instantaneous: each read returns a
            // fresh sample, which is what lets the boot entropy gatherer
            // collect bits instead of hanging on a constant word.
            0x04C => {
                self.jitter = self.jitter.wrapping_add(1);
                let ch = ((self.reg(0x048) >> 3) & 7) as usize;
                sample(ch, self.jitter as u64)
            }
            0x304 => if self.audio_pll_locked { 0x1 } else { 0x0 }, // PLL_LOCK bit 0
            _ => self.reg(offset),
        })
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        if trace_mmio() { eprintln!("[ADC] W {:#x} off={:#x} <- {:#x}", addr, offset, val); }
        match offset {
            0x040 => {
                // bit 8 = run: the block reports completion in +0x44 bit 0.
                self.set(0x040, val);
                if val & 0x100 != 0 { let s = self.reg(0x044) | 0x1; self.set(0x044, s); }
            }
            0x04C => self.start_conversion(),
            0x060 => { self.set(0x060, val); self.audio_pll_locked = true; }
            _ => self.set(offset, val),
        }
        Ok(())
    }

    fn name(&self) -> &str { "ADC/GPIO Controller" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x1000 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn dma_complete(&mut self, _job: &DmaJob) {}
}