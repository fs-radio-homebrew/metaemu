//! FSFS (Flash File System) controller at 0x06000000
//! Provides access to the flash filesystem stored on AT45 DataFlash.

use super::{trace_mmio, Peripheral};
use log::{debug, trace, warn};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
pub struct Fsh1File {
    pub name: String,
    pub offset: u32,      // Physical flash offset of file data
    pub size: u32,        // Compressed size
    pub decomp_size: u32, // Decompressed size
}

pub struct FsfsController {
    base: u32,
    regs: [u32; 0x100],   // 256 registers (1KB)
    /// Reference to AT45 flash data
    flash_data: Arc<Vec<u8>>,
    /// Parsed FSH1 filesystem
    files: HashMap<String, Fsh1File>,
    /// Current file handle
    current_file: Option<String>,
    /// Read position in current file
    read_pos: u32,
    /// FSH1 data section info
    fsh1_data_start: u32,  // Physical flash offset of FSH1 data
    fsh1_data_size: u32,
    /// State machine
    state: FsfsState,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum FsfsState {
    Idle,
    FileOpen,
    FileRead,
}

impl FsfsController {
    pub fn new(base: u32, flash_data: Arc<Vec<u8>>) -> Self {
        let mut ctrl = Self {
            base,
            regs: [0; 0x100],
            flash_data,
            files: HashMap::new(),
            current_file: None,
            read_pos: 0,
            fsh1_data_start: 0x6325A,  // Physical offset of first FSH1 data
            fsh1_data_size: 0x1D28BB,  // Size of compressed kernel data
            state: FsfsState::Idle,
        };
        ctrl.parse_fsh1();
        ctrl
    }

    fn parse_fsh1(&mut self) {
        // The FSH1 filesystem follows the core on the next 0x4000-aligned flash
        // offset (0x234000 on the 0037 dump, 0x230000 for its .isu): take the
        // last aligned "FSH1" so synthesized flashes (metaemu-isu-to-flash) work too.
        let fsh1_phys = (0x60000..self.flash_data.len().saturating_sub(4)).step_by(0x4000)
            .filter(|&o| &self.flash_data[o..o + 4] == b"FSH1").last().unwrap_or(0x234000);
        let data = &self.flash_data[fsh1_phys.min(self.flash_data.len())..];
        
        if data.len() < 14 || &data[0..4] != b"FSH1" {
            if trace_mmio() { eprintln!("[FSFS] No FSH1 at 0x{:x}", fsh1_phys); }
            return;
        }
        
        let size = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
        let index_size = u32::from_le_bytes([data[10], data[11], data[12], data[13]]);
        
        if trace_mmio() { 
            eprintln!("[FSFS] Found FSH1 at phys 0x{:x}: size=0x{:x}, index_size=0x{:x}", fsh1_phys, size, index_size); 
        }
        
        // Parse index
        let index_start = 14;
        let mut i = 0;
        while i < index_size as usize && i + 2 <= data.len() {
            let entry_type = data[index_start + i];
            let name_len = data[index_start + i + 1] as usize;
            if i + 2 + name_len > data.len() { break; }
            
            let name = String::from_utf8_lossy(&data[index_start + i + 2..index_start + i + 2 + name_len]).to_string();
            i += 2 + name_len;
            
            if entry_type == 0 { // File
                if i + 12 > data.len() { break; }
                let file_size = u32::from_le_bytes([
                    data[index_start + i], data[index_start + i + 1],
                    data[index_start + i + 2], data[index_start + i + 3]
                ]);
                let offset = u32::from_le_bytes([
                    data[index_start + i + 4], data[index_start + i + 5],
                    data[index_start + i + 6], data[index_start + i + 7]
                ]);
                let comp_size = u32::from_le_bytes([
                    data[index_start + i + 8], data[index_start + i + 9],
                    data[index_start + i + 10], data[index_start + i + 11]
                ]);
                i += 12;
                
                // Compute absolute flash offset of file data
                let data_start = fsh1_phys + 14 + index_size as usize;
                let file_phys = data_start + offset as usize;
                
                self.files.insert(name.clone(), Fsh1File {
                    name: name.clone(),
                    offset: file_phys as u32,
                    size: comp_size,
                    decomp_size: file_size,
                });
                
                if trace_mmio() { 
                    eprintln!("[FSFS]   File: {} offset=0x{:x} size=0x{:x} comp_size=0x{:x}", name, file_phys, file_size, comp_size); 
                }
            } else if entry_type == 1 { // Directory
                if i >= data.len() { break; }
                let entry_count = data[index_start + i];
                i += 1;
                if trace_mmio() { eprintln!("[FSFS]   Dir: {} entries={}", name, entry_count); }
            } else {
                break;
            }
        }
        
        // Also add the raw kernel data from first FSH1 as a special file
        self.files.insert("kernel.lzo".to_string(), Fsh1File {
            name: "kernel.lzo".to_string(),
            offset: 0x6325A,
            size: 0x1D28BB,
            decomp_size: 0x379D0C,
        });
        
        // The decompressor routine (s3init code) - placeholder
        self.files.insert("s3init.bin".to_string(), Fsh1File {
            name: "s3init.bin".to_string(),
            offset: 0x6325A + 0x1000,
            size: 0x20000,
            decomp_size: 0x20000,
        });
        
        if trace_mmio() { 
            eprintln!("[FSFS] Total files: {}", self.files.len()); 
        }
    }

    /// Register map (speculative based on typical flash filesystem controllers):
    /// 0x00 - Control/Status
    /// 0x04 - File handle / Command
    /// 0x08 - Offset
    /// 0x0C - Length
    /// 0x10 - Status/Result
    /// 0x14 - Data port (read/write)
    /// 0x18 - AT45 address
    /// 0x1C - Data port 2
    fn handle_read32(&mut self, offset: usize) -> u32 {
        match offset {
            0x00 => self.regs[0], // Control/Status
            0x04 => self.regs[4], // File handle
            0x08 => self.regs[8], // Offset
            0x0C => self.regs[12], // Length
            0x10 => self.regs[16], // Status
            0x14 => self.read_data_port(), // Data port
            0x18 => self.regs[24], // AT45 address
            0x1C => self.regs[28], // Data port 2
            _ => 0,
        }
    }

    fn handle_write32(&mut self, offset: usize, val: u32) {
        if offset >= self.regs.len() { return; }
        self.regs[offset] = val;
        
        match offset {
            0x00 => { // Control register - command
                self.handle_command(val);
            }
            0x04 => { // File handle / filename pointer
                // In real hardware this might be a pointer to filename string
            }
            0x08 => { // Offset in file
                self.read_pos = val;
            }
            0x0C => { // Length to read
                self.regs[12] = val;
            }
            0x18 => { // AT45 address
                self.regs[24] = val;
            }
            _ => {}
        }
    }

    fn handle_command(&mut self, cmd: u32) {
        // Speculative command encoding based on typical flash filesystem controllers
        match cmd & 0xFF {
            0x01 => { // Open file
                self.state = FsfsState::FileOpen;
                if trace_mmio() { eprintln!("[FSFS] CMD: Open file"); }
            }
            0x02 => { // Read file
                self.state = FsfsState::FileRead;
                if trace_mmio() { eprintln!("[FSFS] CMD: Read file, len={}", self.regs[12]); }
            }
            0x03 => { // Close file
                self.current_file = None;
                self.state = FsfsState::Idle;
                if trace_mmio() { eprintln!("[FSFS] CMD: Close file"); }
            }
            0x10 => { // Init/Reset
                self.state = FsfsState::Idle;
                if trace_mmio() { eprintln!("[FSFS] CMD: Init/Reset"); }
            }
            _ => {
                if trace_mmio() { eprintln!("[FSFS] Unknown command: 0x{:02x}", cmd & 0xFF); }
            }
        }
        // Update status register
        self.regs[16] = match self.state {
            FsfsState::Idle => 0x0001,      // Ready
            FsfsState::FileOpen => 0x0002,  // File opened
            FsfsState::FileRead => 0x0004,  // Reading
        };
    }

    fn read_data_port(&mut self) -> u32 {
        if let Some(filename) = &self.current_file {
            if let Some(file) = self.files.get(filename) {
                let pos = self.read_pos as usize;
                let data_start = file.offset as usize;
                let abs_pos = data_start + pos;
                
                if abs_pos + 4 <= self.flash_data.len() {
                    let val = u32::from_le_bytes([
                        self.flash_data[abs_pos],
                        self.flash_data[abs_pos + 1],
                        self.flash_data[abs_pos + 2],
                        self.flash_data[abs_pos + 3],
                    ]);
                    self.read_pos += 4;
                    return val;
                }
            }
        }
        0xFFFFFFFF
    }
}

impl Peripheral for FsfsController {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = (addr - self.base) as usize;
        let val = self.handle_read32(offset);
        if trace_mmio() { eprintln!("[FSFS] R {:#x} -> {:#x}", addr, val); }
        Ok(val)
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = (addr - self.base) as usize;
        if trace_mmio() { eprintln!("[FSFS] W {:#x} <- {:#x}", addr, val); }
        self.handle_write32(offset, val);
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
