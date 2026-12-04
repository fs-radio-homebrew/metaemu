//! Core-memory port window used to transfer words/descriptors into META core memory and poll readiness.

use super::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// On-chip core-memory access port (0x04830300, mirrored from the boot
/// descriptor at 0xE00F0000/0x04830000). Image B's copy loop (0xE0000280)
/// programs it to move `D0Ar2` words:
///   +0x00..+0x07  descriptor (mirror of the ROM boot descriptor)
///   +0x08  data window, auto-incrementing (read/write)
///   +0x10  control: bit1 = write, bits[27:20] = bank, bits[15:2] = word addr
///   +0x18  status: bit0 = ready (the loop waits for it before each access)
/// Note: no descriptor is synthesized by this model - the loader places it.
pub struct CoreMemPort {
    base: u32,
    ctrl: u32,
    addr: u32,
    data: u32,
    /// Reference to main RAM for fetching data on ctrl write
    ram: Option<Arc<Mutex<Vec<u8>>>>,
    ram_base: u32,
    ram_size: u32,
    /// Additional RAM banks
    extra_rams: Vec<(Arc<Mutex<Vec<u8>>>, u32, u32)>, // (data, base, size)
    /// Callback per lettura indirizzi fisici arbitrari (fallback per bank non mappati)
    read_phys: Option<Arc<dyn Fn(u32) -> u32 + Send + Sync>>,
    /// Word writes queued by the data port (drained by the memory layer via
    /// take_bus_writes, exactly like the FSB engine). Image B programs this
    /// port (ctrl +0x10 bit1 = write, bank, word addr) and pushes payload words
    /// through +0x08 to copy a LOAD record into core memory (e.g. 0x80010000).
    pending_bus_writes: Vec<(u32, u32)>,
}

impl CoreMemPort {
    pub fn new(base: u32) -> Self { Self { base, ctrl: 0, addr: 0, data: 0, ram: None, ram_base: 0, ram_size: 0, extra_rams: Vec::new(), read_phys: None, pending_bus_writes: Vec::new() } }
    pub fn set_ram(&mut self, ram: Arc<Mutex<Vec<u8>>>) { self.ram = Some(ram); }
    pub fn add_ram(&mut self, ram: Arc<Mutex<Vec<u8>>>, base: u32, size: u32) { self.extra_rams.push((ram, base, size)); }
    pub fn set_read_phys(&mut self, f: Arc<dyn Fn(u32) -> u32 + Send + Sync>) { self.read_phys = Some(f); }

    fn window(&self) -> u32 { 0x8000_0000 + (((self.ctrl >> 20) & 0xFF).wrapping_sub(0x10) << 16) + self.addr }

    /// Traduzione bank/word_addr -> phys_addr (replica hardwired del controller).
    /// Derivata da osservazione firmware: bank=0x11 -> SRAM 0x8001_0000.
    fn translate_addr(&self, bank: u32, word_addr: u32) -> Option<u32> {
        match bank {
            0x11 => Some(0x8001_0000 + (word_addr << 2)),           // SRAM bank 1
            0x10 => Some(0x8000_0000 + (word_addr << 2)),           // SRAM bank 0 (se usato)
            0x04 => Some(0x0400_0000 + (word_addr << 2)),           // Coremem region (0x0400_0000 / 0xE000_0000)
            0x12..=0x14 => Some(0x8000_0000 + ((bank - 0x10) << 16) + (word_addr << 2)), // SRAM 0x80020000..0x8004FFFF (0067 loads code up to 0x80041324)
            0xB0..=0xBF => Some(0xB000_0000 + ((bank - 0xB0) << 16) + (word_addr << 2)), // DDR banks
            _ => {
                // Fallback: formula generica 0x8000_0000 + (bank-0x10)*64KB
                let base = 0x8000_0000u32.wrapping_add((bank.wrapping_sub(0x10) << 16));
                Some(base.wrapping_add(word_addr << 2))
            }
        }
    }

    fn fetch_data(&mut self) {
        let bank = ((self.ctrl >> 20) & 0xFF) as u32;
        let word_addr = ((self.ctrl >> 2) & 0x3FFF) as u32;

        if trace_mmio() {
            eprintln!("[COREMEM] fetch: ctrl={:#010x} bank={:#04x} word_addr={:#06x}", self.ctrl, bank, word_addr);
        }

        if let Some(phys_addr) = self.translate_addr(bank, word_addr) {
            // Try primary RAM
            if let Some(ram) = &self.ram {
                if self.ram_base <= phys_addr && phys_addr + 4 <= self.ram_base + self.ram_size {
                    let offset = (phys_addr - self.ram_base) as usize;
                    let ram = ram.lock().unwrap();
                    if offset + 4 <= ram.len() {
                        self.data = u32::from_le_bytes([ram[offset], ram[offset+1], ram[offset+2], ram[offset+3]]);
                        if trace_mmio() { eprintln!("[COREMEM] hit primary: phys={:#010x} val={:#010x}", phys_addr, self.data); }
                        return;
                    }
                }
            }
            // Try extra RAM banks
            for (ram, base, size) in &self.extra_rams {
                if *base <= phys_addr && phys_addr + 4 <= *base + *size {
                    let offset = (phys_addr - *base) as usize;
                    let ram = ram.lock().unwrap();
                    if offset + 4 <= ram.len() {
                        self.data = u32::from_le_bytes([ram[offset], ram[offset+1], ram[offset+2], ram[offset+3]]);
                        if trace_mmio() { eprintln!("[COREMEM] hit extra: phys={:#010x} val={:#010x}", phys_addr, self.data); }
                        return;
                    }
                }
            }
            // Fallback: direct memory read callback
            if let Some(read_fn) = &self.read_phys {
                self.data = read_fn(phys_addr);
                if trace_mmio() { eprintln!("[COREMEM] hit callback: phys={:#010x} val={:#010x}", phys_addr, self.data); }
                return;
            }
        }
        self.data = 0;
        if trace_mmio() { eprintln!("[COREMEM] miss: bank={:#04x} word_addr={:#06x}", bank, word_addr); }
    }
}

impl Peripheral for CoreMemPort {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let o = (addr - self.base) as usize;
        Ok(match o {
            0x08 => {
                let v = self.data;
                self.addr = (self.addr + 4) & 0x3FFFC;
                self.fetch_data();
                v
            }
            0x18 => 1, // ready
            0x10 => self.ctrl,
            _ => 0,
        })
    }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let o = (addr - self.base) as usize;
        match o {
            0x08 => {
                self.data = val;
                let bank = ((self.ctrl >> 20) & 0xFF) as u32;
                // ctrl bit1 = write: push the word to the translated physical
                // address via the bus-write queue (drained by the memory layer).
                // The data port auto-increments self.addr, so use it (not the
                // fixed ctrl word_addr) as the destination for each word.
                if self.ctrl & 0x2 != 0 {
                    let word_addr = (self.addr >> 2) & 0x3FFF;
                    if let Some(phys) = self.translate_addr(bank, word_addr) {
                        self.pending_bus_writes.push((phys, val));
                    }
                }
                self.addr = (self.addr + 4) & 0x3FFFC;
            }
            0x10 => {
                if trace_mmio() { eprintln!("[MMIO] coremem ctrl <- {val:08x}"); }
                self.ctrl = val;
                // Data-port byte address = word_addr (ctrl bits[17:2]) << 2.
                let word_addr = (val >> 2) & 0x3FFF;
                self.addr = (word_addr << 2) & 0x3FFFC;
                self.fetch_data();
            }
            _ => {}
        }
        Ok(())
    }
    fn name(&self) -> &str { "core-memory port" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn take_bus_writes(&mut self) -> Vec<(u32, u32)> { std::mem::take(&mut self.pending_bus_writes) }
    fn dma_complete(&mut self, _job: &DmaJob) {}
}