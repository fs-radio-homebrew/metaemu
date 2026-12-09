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

pub struct AdcController {
    base: u32,
    /// 0x02047158: ADC enable (bit 5)
    enable: u32,
    /// 0x02047048: GPIO/ADC config
    config: u32,
    /// 0x0204704C: ADC data register (bit 0 = done, bits [10:1] = sample)
    data: u32,
    /// 0x02047154: GPIO register (bit 0 = SPI1 CS?)
    gpio_154: u32,
    /// 0x02047164: GPIO register (bits 0-1 = SPI1 CLK/MOSI?)
    gpio_164: u32,
    /// Deterministic 2-bit jitter for entropy (from AGENTS.md)
    jitter: u32,

    // --- class-4 block "analog/clock" control (same 0x02047000 window) ---
    // Driver cluster 0x8003a010..0x8003a5xx reached through dev_lookup(4,0)
    // (device table entry at core+0x2331e4 = {class 4, base 0x02047000,
    // secondary base 0x02045000}). FUN_8003a28c writes the two-bit field at
    // [4:3] plus the run bit at [8] of +0x40 and then waits for bit 0 of
    // +0x44 (FUN_b00fad4c calls it with mode 3 during board init and spins
    // there forever if the done bit never rises).
    /// 0x02047040: control (bits [4:3] mode, bit 8 = run)
    sys4_ctrl: u32,
    /// 0x02047044: status/result (bit 0 = done)
    sys4_stat: u32,
    /// 0x0204702c / 0x02047030: field registers (driver getters/setters)
    sys4_2c: u32,
    sys4_30: u32,

    // --- Audio clock / PLL block (same 0x02047000 window, SDK fs1230/clk) ---
    // Reconstructed registers (sdk/frontier-silicon/fs1230/clk):
    //   0x02047060 (off 0x060) Audio PLL / clock control
    //   0x02047150 (off 0x150) Audio clock divider
    //   0x02047160 (off 0x160) Audio clock status
    //   0x02047304 (off 0x304) PLL lock status (bit 0 = locked)
    /// 0x02047060: audio PLL control word (written once; sets the PLL)
    audio_pll: u32,
    /// 0x02047150: audio clock divider
    audio_div: u32,
    /// 0x02047160: audio clock status
    audio_stat: u32,
    /// PLL locked flag. Raised when the audio PLL is programmed so the
    /// firmware's clk_pll_wait_lock() loop on 0x02047304 bit 0 completes
    /// instead of spinning for ever (lock reads were 0 before this change).
    audio_pll_locked: bool,
}

impl AdcController {
    pub fn new(base: u32) -> Self {
        Self { base, enable: 0, config: 0, data: 0, gpio_154: 0, gpio_164: 0, jitter: 0,
               sys4_ctrl: 0, sys4_stat: 0, sys4_2c: 0, sys4_30: 0,
               audio_pll: 0, audio_div: 0, audio_stat: 0, audio_pll_locked: false }
    }

    fn start_conversion(&mut self) {
        // Simulate ADC conversion: 10-bit sample + done bit.
        // Use deterministic 2-bit jitter (sample = 0x200 + (x & 3)) per AGENTS.md.
        let sample = 0x200 + (self.jitter & 3);
        self.data = (sample << 1) | 1; // bit 0 = done, bits [10:1] = sample
        self.jitter = self.jitter.wrapping_add(1);
    }
}

impl Peripheral for AdcController {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        if trace_mmio() { eprintln!("[ADC] R {:#x} off={:#x}", addr, offset); }
        Ok(match offset {
            0x02C => self.sys4_2c,
            0x030 => self.sys4_30,
            0x040 => self.sys4_ctrl,
            0x044 => self.sys4_stat,
            0x048 => self.config,
            0x04C => self.data,
            0x154 => self.gpio_154,
            0x158 => self.enable,
            0x164 => self.gpio_164,
            // Audio clock / PLL block
            0x060 => self.audio_pll,
            0x150 => self.audio_div,
            0x160 => self.audio_stat,
            0x304 => if self.audio_pll_locked { 0x1 } else { 0x0 }, // PLL_LOCK bit 0
            _ => 0,
        })
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        if trace_mmio() { eprintln!("[ADC] W {:#x} off={:#x} <- {:#x}", addr, offset, val); }
        match offset {
            0x02C => { self.sys4_2c = val; }
            0x030 => { self.sys4_30 = val; }
            0x040 => {
                self.sys4_ctrl = val;
                // bit 8 = run: the block reports completion in +0x44 bit 0.
                if val & 0x100 != 0 {
                    self.sys4_stat |= 0x1;
                }
            }
            0x044 => { self.sys4_stat = val; }
            0x048 => { self.config = val; }
            0x04C => { self.start_conversion(); }
            0x154 => { self.gpio_154 = val; }
            0x158 => { self.enable = val; }
            0x164 => { self.gpio_164 = val; }
            // Audio clock / PLL block
            0x060 => { self.audio_pll = val; self.audio_pll_locked = true; }
            0x150 => { self.audio_div = val; }
            0x160 => { self.audio_stat = val; }
            _ => {}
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