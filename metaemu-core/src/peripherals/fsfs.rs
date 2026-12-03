//! FSFS (Flash File System) controller at 0x06000000
//! Provides access to the flash filesystem stored on AT45 DataFlash.

use super::{trace_mmio, Peripheral};
use log::{debug, trace, warn};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub struct FsfsController {
    base: u32,
    regs: Vec<u32>,
    /// Reference to AT45 flash data
    flash_data: Arc<Vec<u8>>,
    /// File table: name -> (at45_addr, size)
    file_table: HashMap<String, (u32, u32)>,
    /// Current file handle
    current_file: Option<String>,
    /// Read position in current file
    read_pos: u32,
    /// Data buffer for reads
    data_buffer: Vec<u8>,
    /// Buffer read position
    buffer_pos: usize,
}

impl FsfsController {
    pub fn new(base: u32, flash_data: Arc<Vec<u8>>) -> Self {
        let mut ctrl = Self {
            base,
            regs: vec![0; 0x100], // 256 registers (1KB)
            flash_data,
            file_table: HashMap::new(),
            current_file: None,
            read_pos: 0,
            data_buffer: Vec::new(),
            buffer_pos: 0,
        };
        ctrl.scan_filesystem();
        ctrl
    }

    fn at45_to_offset(&self, at45_addr: u32) -> usize {
        // 1024-byte logical pages, 528-byte physical pages
        let page = (at45_addr >> 10) as usize;
        let byte = (at45_addr & 0x3FF) as usize;
        page * 528 + byte
    }

    fn scan_filesystem(&mut self) {
        // The FSFS filesystem appears to be at AT45 address ~0x2D1113 (file offset 0x173D53)
        // For now, hardcode known files based on string analysis
        // In a real implementation, this would parse the FSFS directory structure
        
        // s3init decompressor and kernel locations (to be determined)
        // These are guesses based on typical FSFS layout
        self.file_table.insert("s3init".to_string(), (0x300000, 0x10000));  // 64KB at AT45 0x300000
        self.file_table.insert("kernel".to_string(), (0x400000, 0x80000));  // 512KB at AT45 0x400000
        self.file_table.insert("core".to_string(), (0x500000, 0x100000));   // 1MB at AT45 0x500000
        
        if trace_mmio() {
            eprintln!("[FSFS] Scanned filesystem, found {} files", self.file_table.len());
            for (name, (addr, size)) in &self.file_table {
                eprintln!("[FSFS]   {} at AT45 0x{:08x} size 0x{:x}", name, addr, size);
            }
        }
    }

    fn read_flash(&self, at45_addr: u32, buf: &mut [u8]) {
        let offset = self.at45_to_offset(at45_addr);
        let end = (offset + buf.len()).min(self.flash_data.len());
        if offset < self.flash_data.len() {
            buf.copy_from_slice(&self.flash_data[offset..end]);
        } else {
            buf.fill(0xFF);
        }
    }
}

impl Peripheral for FsfsController {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = (addr - self.base) as usize;
        if offset < self.regs.len() {
            let val = self.regs[offset];
            if trace_mmio() { eprintln!("[FSFS] R {:#x} -> {:#x}", addr, val); }
            Ok(val)
        } else {
            Ok(0)
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = (addr - self.base) as usize;
        if trace_mmio() { eprintln!("[FSFS] W {:#x} <- {:#x}", addr, val); }
        
        if offset < self.regs.len() {
            self.regs[offset] = val;
            
            // Handle register writes based on offset
            match offset {
                0x00 => { /* Control/Command register */ }
                0x04 => { /* File handle / operation */ }
                0x08 => { /* Address / offset */ }
                0x0C => { /* Length / size */ }
                0x10 => { /* Status */ }
                0x14 => { /* Data port */ }
                _ => {}
            }
        }
        Ok(())
    }

    fn name(&self) -> &str { "FSFS Flash Controller" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x1000 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn take_bus_writes(&mut self) -> Vec<(u32, u32)> { Vec::new() }
    fn dma_complete(&mut self, _job: &super::DmaJob) {}
}
