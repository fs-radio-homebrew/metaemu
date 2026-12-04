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

pub struct GpioBanks {
    oe: [u32; BANKS],
    out: [u32; BANKS],
    spi: Arc<Mutex<Spi1Bus>>,
    /// SPIM0 bus (KSZ8851SNL), chip select on ETH_CS.
    spim0: Option<Arc<Mutex<Spi1Bus>>>,
}

impl GpioBanks {
    pub fn new(spi: Arc<Mutex<Spi1Bus>>) -> Self { Self { oe: [0; BANKS], out: [0xFFFF; BANKS], spi, spim0: None } }
    pub fn with_spim0(mut self, b: Arc<Mutex<Spi1Bus>>) -> Self { self.spim0 = Some(b); self }
    fn level(&self, (b, p): (usize, u32)) -> bool { self.out[b] & (1 << p) != 0 }
}

impl Peripheral for GpioBanks {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let o = addr - GPIO_BANK_BASE;
        let (b, r) = ((o / 0x1000) as usize, o % 0x1000);
        let (m, v) = crate::peripherals::panel_gpio(b);
        Ok(match r { 0x00 => self.oe[b], 0x04 => self.out[b], 0x08 => (self.out[b] & !m) | v, _ => 0 })
    }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let o = addr - GPIO_BANK_BASE;
        let (b, r) = ((o / 0x1000) as usize, o % 0x1000);
        let mask = val >> 16;
        let merge = |old: u32| (old & !mask) | (val & mask & 0xFFFF);
        if trace_mmio() { eprintln!("[GPIO] W bank{} +{:#x} <- {:#x}", b, r, val); }
        match r {
            0x00 => self.oe[b] = merge(self.oe[b]),
            0x04 => {
                let flash_before = self.level(FLASH_CS);
                let eth_before = self.level(ETH_CS);
                self.out[b] = merge(self.out[b]);
                let mut spi = self.spi.lock().unwrap();
                if b == FLASH_CS.0 && flash_before != self.level(FLASH_CS) { spi.cs_edge(); }
                spi.flash_cs = !self.level(FLASH_CS);
                spi.lcd_cs = !self.level(LCD_CS);
                spi.lcd_dc = self.level(LCD_DC);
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
