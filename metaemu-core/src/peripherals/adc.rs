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
}

impl AdcController {
    pub fn new(base: u32) -> Self {
        Self { base, enable: 0, config: 0, data: 0, gpio_154: 0, gpio_164: 0, jitter: 0 }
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
            0x048 => self.config,
            0x04C => self.data,
            0x154 => self.gpio_154,
            0x158 => self.enable,
            0x164 => self.gpio_164,
            _ => 0,
        })
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        if trace_mmio() { eprintln!("[ADC] W {:#x} off={:#x} <- {:#x}", addr, offset, val); }
        match offset {
            0x048 => { self.config = val; }
            0x04C => { self.start_conversion(); }
            0x154 => { self.gpio_154 = val; }
            0x158 => { self.enable = val; }
            0x164 => { self.gpio_164 = val; }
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