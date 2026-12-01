//! Core-memory port window used to transfer words/descriptors into META core memory and poll readiness.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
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
}
impl CoreMemPort {
    pub fn new(base: u32) -> Self { Self { base, ctrl: 0, addr: 0, data: 0, ram: None, ram_base: 0, ram_size: 0, extra_rams: Vec::new() } }
    pub fn set_ram(&mut self, ram: Arc<Mutex<Vec<u8>>>) { self.ram = Some(ram); }
    pub fn add_ram(&mut self, ram: Arc<Mutex<Vec<u8>>>, base: u32, size: u32) {
        self.extra_rams.push((ram, base, size));
    }
    fn window(&self) -> u32 { 0x8000_0000 + (((self.ctrl >> 20) & 0xFF).wrapping_sub(0x10) << 16) + self.addr }
    fn fetch_data(&mut self) {
        // The core-mem port maps: phys_addr = 0x8000_0000 + (bank - 0x10) * 0x10000 + word_addr * 4
        // where bank = (ctrl >> 20) & 0xFF, word_addr = (ctrl >> 2) & 0x3FFF
        let bank = ((self.ctrl >> 20) & 0xFF) as u32;
        let word_addr = ((self.ctrl >> 2) & 0x3FFF) as u32;
        let phys_addr = 0x8000_0000 + (bank.wrapping_sub(0x10) << 16) + (word_addr << 2);
        
        // Try primary RAM
        if let Some(ram) = &self.ram {
            if self.ram_base <= phys_addr && phys_addr + 4 <= self.ram_base + self.ram_size {
                let offset = (phys_addr - self.ram_base) as usize;
                let ram = ram.lock().unwrap();
                if offset + 4 <= ram.len() {
                    self.data = u32::from_le_bytes([
                        ram[offset],
                        ram[offset + 1],
                        ram[offset + 2],
                        ram[offset + 3],
                    ]);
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
                    self.data = u32::from_le_bytes([
                        ram[offset],
                        ram[offset + 1],
                        ram[offset + 2],
                        ram[offset + 3],
                    ]);
                    return;
                }
            }
        }
        self.data = 0;
    }
}
impl Peripheral for CoreMemPort {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let o = (addr - self.base) as usize;
        // Handle both descriptor mirror (0x000-0x0FF) and core-mem port (0x300-0x3FF)
        let port_o = if o >= 0x300 && o < 0x400 { o - 0x300 } else { o };
        Ok(match port_o {
            0x08 => {
                // Data window: auto-increment address after read
                let v = self.data;
                self.addr = (self.addr + 4) & 0x3FFFC;
                // Fetch next word from RAM if ctrl points to valid memory
                self.fetch_data();
                v
            }
            0x18 => 1, // ready (always ready in our model)
            0x10 => self.ctrl,
            // Descriptor mirror at 0x000-0x07F (first 128 bytes of boot descriptor)
            0x00..=0x7F => {
                // Return zero for unimplemented descriptor fields
                0
            }
            _ => 0,
        })
    }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let o = (addr - self.base) as usize;
        let port_o = if o >= 0x300 && o < 0x400 { o - 0x300 } else { o };
        match port_o {
            0x08 => { self.data = val; self.addr = (self.addr + 4) & 0x3FFFC; }
            0x10 => {
                if trace_mmio() { eprintln!("[MMIO] coremem ctrl <- {val:08x}"); }
                self.ctrl = val;
                self.addr = val & 0x3FFFC;
                // On ctrl write (setting bank/addr), fetch the first data word
                self.fetch_data();
            }
            _ => {}
        }
        Ok(())
    }
    fn name(&self) -> &str { "core-memory port" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x1000 } // 0x04830000..0x04830FFF (descriptor mirror + port at 0x300)
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn take_bus_writes(&mut self) -> Vec<(u32, u32)> { Vec::new() }
    fn dma_complete(&mut self, _job: &DmaJob) {}
}