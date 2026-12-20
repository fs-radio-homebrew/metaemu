//! GPIO banks at 0x02050000 + n*0x1000 (16 pins each), as used by imageA:
//!   +0x00 write (mask << 16) | value : output enable / pad select
//!   +0x04 write (mask << 16) | value : output level
//!   +0x08 read                       : pin level (= output level here)
//! Board wiring (imageA spim_transfer / display_spi_write):
//!   bank1 pin6  AT45 flash CS (active low) -> new AT45 transaction on change
//!   bank1 pin7  LCD CS (active low)
//!   bank8 pin10 LCD D/C (0 = command, 1 = data)

use crate::peripherals::{trace_mmio, Peripheral};
use crate::peripherals::spi1::Spi1Bus;
use std::sync::{Arc, Mutex};

pub const GPIO_BANK_BASE: u32 = 0x0205_0000;
const BANKS: usize = 16;
const FLASH_CS: (usize, u32) = (1, 6);
const LCD_CS: (usize, u32) = (1, 7);
const LCD_DC: (usize, u32) = (8, 10);
/// 0286 KSZ8851SNL Ethernet on SPIM0: CS = bank0 pin1 (active low).
const ETH_CS: (usize, u32) = (0, 1);

/// Per-bank interrupt logic (0286 MEOS GPIO driver, handler 0x80037874):
///   +0x10 polarity, +0x24 / +0x2C trigger type (mask<<16 | value writes)
///   +0x14 interrupt enable (mask<<16 | value)
///   +0x18 status; written with the complement of the bits to clear
/// Bank -> logical IRQ (table at GbP-0x228): 0 -> 0x54, 3 -> 0x57,
/// 4 -> 0x58, 9 -> 0x4A; the system controller line is logical + 4.
/// External sources drive `set_input` with their asserted state (polarity
/// already applied); sources are level-sensitive and re-latch while asserted.
pub struct GpioIrq {
    pol: [u32; BANKS],
    en: [u32; BANKS],
    status: [u32; BANKS],
    t24: [u32; BANKS],
    t2c: [u32; BANKS],
    input: [u32; BANKS],
    irq: Option<Arc<Mutex<crate::peripherals::SystemIrqController>>>,
}

impl GpioIrq {
    pub fn new(irq: Option<Arc<Mutex<crate::peripherals::SystemIrqController>>>) -> Self {
        Self { pol: [0; BANKS], en: [0; BANKS], status: [0; BANKS], t24: [0; BANKS], t2c: [0; BANKS], input: [0; BANKS], irq }
    }
    fn line(bank: usize) -> Option<u32> {
        match bank { 0 => Some(0x54 + 4), 3 => Some(0x57 + 4), 4 => Some(0x58 + 4), 9 => Some(0x4A + 4), _ => None }
    }
    /// Drive an interrupt source on (`bank`, `pin`).
    pub fn set_input(&mut self, bank: usize, pin: u32, asserted: bool) {
        let m = 1u32 << pin;
        self.input[bank] = if asserted { self.input[bank] | m } else { self.input[bank] & !m };
        self.update(bank);
    }
    fn update(&mut self, bank: usize) {
        self.status[bank] |= self.input[bank];
        let active = self.status[bank] & self.en[bank] & 0xFFFF != 0;
        if let (Some(irq), Some(n)) = (&self.irq, Self::line(bank)) { irq.lock().unwrap().set_level(n, active); }
    }
    fn read(&self, b: usize, r: u32) -> Option<u32> {
        Some(match r { 0x10 => self.pol[b], 0x14 => self.en[b], 0x18 => self.status[b], 0x24 => self.t24[b], 0x2C => self.t2c[b], _ => return None })
    }
    fn write(&mut self, b: usize, r: u32, val: u32) -> bool {
        let mask = val >> 16;
        let merge = |old: u32| (old & !mask) | (val & mask & 0xFFFF);
        match r {
            0x10 => self.pol[b] = merge(self.pol[b]),
            0x14 => self.en[b] = merge(self.en[b]),
            0x18 => self.status[b] &= val,
            0x24 => self.t24[b] = merge(self.t24[b]),
            0x2C => self.t2c[b] = merge(self.t2c[b]),
            _ => return false,
        }
        self.update(b);
        true
    }
}

pub struct GpioBanks {
    /// Interrupt logic shared with interrupt sources (KSZ8851 INTRN).
    pub irq: Arc<Mutex<GpioIrq>>,
    oe: [u32; BANKS],
    out: [u32; BANKS],
    spi: Arc<Mutex<Spi1Bus>>,
    /// SPIM0 bus (KSZ8851SNL), chip select on ETH_CS.
    spim0: Option<Arc<Mutex<Spi1Bus>>>,
}

impl GpioBanks {
    pub fn new(spi: Arc<Mutex<Spi1Bus>>) -> Self { Self { irq: Arc::new(Mutex::new(GpioIrq::new(None))), oe: [0; BANKS], out: [0xFFFF; BANKS], spi, spim0: None } }
    pub fn with_irq(mut self, irq: Arc<Mutex<GpioIrq>>) -> Self { self.irq = irq; self }
    /// SPIM0 bus carrying the KSZ8851 (for attaching a network backend).
    pub fn spim0(&self) -> Option<Arc<Mutex<Spi1Bus>>> { self.spim0.clone() }
    pub fn with_spim0(mut self, b: Arc<Mutex<Spi1Bus>>) -> Self { self.spim0 = Some(b); self }
    fn level(&self, (b, p): (usize, u32)) -> bool { self.out[b] & (1 << p) != 0 }
}

impl Peripheral for GpioBanks {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let o = addr - GPIO_BANK_BASE;
        let (b, r) = ((o / 0x1000) as usize, o % 0x1000);
        if let Some(v) = self.irq.lock().unwrap().read(b, r) { return Ok(v); }
        let (m, v) = crate::peripherals::panel_gpio(b);
        Ok(match r { 0x00 => self.oe[b], 0x04 => self.out[b], 0x08 => (self.out[b] & !m) | v, _ => 0 })
    }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let o = addr - GPIO_BANK_BASE;
        let (b, r) = ((o / 0x1000) as usize, o % 0x1000);
        let mask = val >> 16;
        let merge = |old: u32| (old & !mask) | (val & mask & 0xFFFF);
        if trace_mmio() { eprintln!("[GPIO] W bank{} +{:#x} <- {:#x}", b, r, val); }
        if self.irq.lock().unwrap().write(b, r, val) { return Ok(()); }
        match r {
            0x00 => self.oe[b] = merge(self.oe[b]),
            0x04 => {
                let flash_before = self.level(FLASH_CS);
                let eth_before = self.level(ETH_CS);
                self.out[b] = merge(self.out[b]);
                let mut spi = self.spi.lock().unwrap();
                if b == FLASH_CS.0 && flash_before != self.level(FLASH_CS) { spi.cs_edge(); }
                spi.flash_cs = !self.level(FLASH_CS);
                if crate::env_flag!("METAEMU_TRACE_LCDCS") { eprintln!("[GPIOTR] b{} +{:#x} <- {:#x} lcd_cs={} dc={}", b, r, val, !self.level(LCD_CS), self.level(LCD_DC)); }
                spi.lcd_cs = !self.level(LCD_CS);
                spi.lcd_dc = self.level(LCD_DC);
                spi.tft.lock().unwrap().bank_write(b, self.out[b]);
                drop(spi);
                if b == ETH_CS.0 && eth_before != self.level(ETH_CS) {
                    if let Some(s0) = &self.spim0 {
                        if let Some(k) = s0.lock().unwrap().ksz.as_mut() { k.cs(!self.level(ETH_CS)); }
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
    fn name(&self) -> &str { "GPIO banks" }
    fn base_addr(&self) -> u32 { GPIO_BANK_BASE }
    fn size(&self) -> u32 { 0x1000 * BANKS as u32 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}
