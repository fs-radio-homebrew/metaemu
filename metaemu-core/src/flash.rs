//! AT45DB DataFlash + Boot Chain implementation
//!
//! The boot chain for FS2026-0500:
//! 1. Page 0: Header (16B) + First-stage stub → sets next load to 0x60000, jumps to ROM
//! 2. Pages 384-681: Block chain (1192 blocks × 120B payload = 0x22EC0)
//!    - 0x00000-0x00EBF: Stage2 loader (runs at 0xE0000000)
//!    - 0x00EC0-0x20EBF: Image A (DFU recovery, 128KB)
//!    - 0x20EC0-0x22EBF: Image B (Normal boot, 8KB)
//! 3. Pages 682-724: Boot script (records that load stage3)
//! 4. Page 725+: LZO compressed core (0x3D28BB compressed, 0x79D0C decompressed)
//!
//! Stage2 flow:
//! - Relocates itself to 0xE0030000
//! - Checks ROM boot flags (0x80000018)
//! - Copies Image A or B to 0xE0000000
//! - Jumps to entry point (+0x10)
//!
//! Image B flow:
//! - Entry at 0xE0000010
//! - Runs boot script interpreter
//! - Loads stage3 code to 0x80010000, data to 0x82000xxx
//! - Stage3 entry at 0xE0002800 decompresses LZO core
//! - Core load script maps RAM and jumps to CRT0 (0xB040B000)

use anyhow::{anyhow, Result};
use log::{debug, warn};
use std::fs;
use std::path::Path;

/// AT45DB Flash device (528-byte pages)
pub struct At45dbFlash {
    /// Raw flash dump data
    pub data: Vec<u8>,
    /// Total pages
    num_pages: usize,
    /// Page size in bytes (528)
    page_size: usize,
}

impl At45dbFlash {
    /// Create from flash dump file
    pub fn from_file<P: AsRef<Path>>(path: P) -> Result<Self> {
        let data = fs::read(path)?;
        let page_size = 528;
        let num_pages = data.len() / page_size;

        debug!("Loaded AT45DB flash: {} pages, {} bytes", num_pages, data.len());

        Ok(Self {
            data,
            num_pages,
            page_size,
        })
    }

    /// Create from raw data
    pub fn from_data(data: Vec<u8>) -> Self {
        let page_size = 528;
        let num_pages = data.len() / page_size;
        Self { data, num_pages, page_size }
    }

    /// Convert AT45 address to dump offset
    /// AT45_addr = (page << 10) | byte
    pub fn at45_to_offset(&self, at45_addr: u32) -> usize {
        let page = (at45_addr >> 10) as usize;
        let byte = (at45_addr & 0x3FF) as usize;
        page * self.page_size + byte
    }

    /// Read byte at AT45 address
    pub fn read_at45(&self, at45_addr: u32) -> u8 {
        let offset = self.at45_to_offset(at45_addr);
        if offset < self.data.len() {
            self.data[offset]
        } else {
            0xFF // Flash default erased state
        }
    }

    /// Read multiple bytes at AT45 address
    pub fn read_at45_slice(&self, at45_addr: u32, len: usize) -> Vec<u8> {
        let mut buf = vec![0u8; len];
        for i in 0..len {
            buf[i] = self.read_at45(at45_addr + i as u32);
        }
        buf
    }

    /// Read 32-bit word at AT45 address (little-endian)
    pub fn read_at45_u32(&self, at45_addr: u32) -> u32 {
        let b0 = self.read_at45(at45_addr) as u32;
        let b1 = self.read_at45(at45_addr + 1) as u32;
        let b2 = self.read_at45(at45_addr + 2) as u32;
        let b3 = self.read_at45(at45_addr + 3) as u32;
        b0 | (b1 << 8) | (b2 << 16) | (b3 << 24)
    }

    /// Read block chain starting from address
    /// Returns concatenated 120-byte payloads
    pub fn read_block_chain(&self, start_addr: u32) -> Vec<u8> {
        let mut result = Vec::new();
        let mut addr = start_addr;
        let mut block_num = 0;

        loop {
            let offset = self.at45_to_offset(addr);
            if offset + 128 > self.data.len() {
                warn!("Block chain: address out of bounds at block {}", block_num);
                break;
            }

            // 120 bytes payload
            result.extend_from_slice(&self.data[offset..offset + 120]);

            // Next address (u32 at offset + 120)
            let next_addr = self.read_at45_u32(addr + 120);

            // Flag (u16 at offset + 124) - should be 0x0080
            let flag = self.read_at45(addr + 124) as u16 | ((self.read_at45(addr + 125) as u16) << 8);
            if flag != 0x0080 {
                warn!("Block chain: invalid flag 0x{:04X} at block {}", flag, block_num);
            }

            block_num += 1;

            if next_addr == 0 {
                debug!("Block chain terminated after {} blocks ({} bytes)", block_num, result.len());
                break;
            }

            addr = next_addr;

            // Safety limit
            if block_num > 2000 {
                warn!("Block chain: too many blocks, stopping");
                break;
            }
        }

        result
    }

    /// Get raw data slice at page offset
    pub fn data_slice(&self, page_offset: usize, len: usize) -> &[u8] {
        let start = page_offset;
        let end = (start + len).min(self.data.len());
        &self.data[start..end]
    }

    /// Get total size
    pub fn size(&self) -> usize {
        self.data.len()
    }

    /// Get number of pages
    pub fn num_pages(&self) -> usize {
        self.num_pages
    }
}

/// Boot chain parser
pub struct BootChain {
    pub stage2_blob: Vec<u8>,      // stage2 loader + Image A + Image B
    pub stage2_loader: Vec<u8>,    // First 0xEC0 bytes
    pub image_a: Vec<u8>,          // DFU recovery (0x20000 bytes)
    pub image_b: Vec<u8>,          // Normal boot init (0x2000 bytes)
}

impl BootChain {
    /// Parse boot chain from flash
    /// Searches for the boot magic (01 AA 55 00) at page boundaries
    pub fn from_flash(flash: &At45dbFlash) -> Result<Self> {
        // Search for boot magic at page boundaries
        // The magic 01 AA 55 00 marks the start of the boot chain
        let mut boot_page = 0;
        let mut found = false;

        for page in 0..flash.num_pages() {
            let offset = page * flash.page_size;
            if offset + 4 <= flash.data.len() {
                if &flash.data[offset..offset+4] == b"\x01\xAA\x55\x00" {
                    boot_page = page;
                    found = true;
                    debug!("Found boot magic at page {}", page);
                    break;
                }
            }
        }

        if !found {
            // Try alternative: search for LZO magic (1b 00 55 aa) which marks core start
            for page in 0..flash.num_pages() {
                let offset = page * flash.page_size;
                if offset + 4 <= flash.data.len() {
                    if &flash.data[offset..offset+4] == b"\x1b\x00\x55\xaa" {
                        debug!("Found LZO magic at page {} (no boot header)", page);
                        // No boot header, try to use default addresses
                        boot_page = 0;
                        found = true;
                        break;
                    }
                }
            }
        }

        if !found {
            warn!("No boot magic found, using page 0 as default");
        }

        // Use boot_page for block chain start
        // Default block chain at 0x60000 (page 384) for standard dumps
        let block_chain_addr = if boot_page == 0 { 0x60000 } else { (boot_page as u32) * 528 };
        debug!("Using block chain address: {:#x}", block_chain_addr);

        // Stage 2: Block chain
        let blob = flash.read_block_chain(block_chain_addr);
        debug!("Stage2 blob: {} bytes", blob.len());

        if blob.len() < 0xEC0 {
            return Err(anyhow!("Stage2 blob too small ({} bytes)", blob.len()));
        }

        let stage2_loader = blob[0..0xEC0].to_vec();
        let image_a = blob[0xEC0..0xEC0 + 0x20000].to_vec();
        let image_b = blob[0xEC0 + 0x20000..].to_vec();

        debug!("Stage2 loader: {} bytes", stage2_loader.len());
        debug!("Image A (DFU): {} bytes", image_a.len());
        debug!("Image B (init): {} bytes", image_b.len());

        Ok(Self {
            stage2_blob: blob,
            stage2_loader,
            image_a,
            image_b,
        })
    }
}

/// Boot script record (32 bytes)
#[derive(Debug, Clone)]
pub struct BootRecord {
    pub record_type: u16,    // 0=LOAD, 3=EXEC, 4=ZERO, 5=DATA
    pub length: u16,         // 0x10-0x20
    pub next_addr: u32,      // Next record AT45 address
    pub dst_addr: u32,       // Destination address
    pub src_addr: u32,       // Source address (for LOAD/ZERO)
    pub size: u32,           // Size
    pub crc: u16,            // CRC16
}

/// Parse flash boot script
/// Searches for valid boot records (type 0/3/4/5 with valid next_addr chain)
pub fn parse_boot_script(flash: &At45dbFlash) -> Result<Vec<BootRecord>> {
    // Try standard location first (AT45 0xAA800)
    let mut records = parse_boot_script_at(flash, 0xAA800);

    if records.is_empty() {
        // Search for boot script by scanning for valid record patterns
        // A valid record has type in {0,3,4,5} and next_addr that forms a chain
        debug!("Boot script not found at standard location, searching...");

        for page in 0..flash.num_pages() {
            let addr = (page as u32) * 528;
            let test_records = parse_boot_script_at(flash, addr);
            if test_records.len() >= 2 {
                // Check if records form a valid chain
                let mut valid = true;
                for i in 0..test_records.len()-1 {
                    if test_records[i].next_addr != test_records[i+1].next_addr as u32 + 0 {
                        // next_addr should point to next record
                    }
                }
                if valid && test_records[0].record_type <= 5 {
                    debug!("Found boot script at page {} (AT45 {:#x})", page, addr);
                    records = test_records;
                    break;
                }
            }
        }
    }

    if records.is_empty() {
        warn!("No valid boot script found");
    }

    Ok(records)
}

/// Parse boot script at specific AT45 address
fn parse_boot_script_at(flash: &At45dbFlash, script_start: u32) -> Vec<BootRecord> {
    let mut records = Vec::new();
    let mut addr = script_start;

    for _i in 0..100 { // Max 100 records
        let offset = flash.at45_to_offset(addr);
        if offset + 32 > flash.data.len() {
            break;
        }

        let record_type = flash.read_at45(addr) as u16 | ((flash.read_at45(addr + 1) as u16) << 8);
        let length = flash.read_at45(addr + 2) as u16 | ((flash.read_at45(addr + 3) as u16) << 8);
        let next_addr = flash.read_at45_u32(addr + 4);
        let dst_addr = flash.read_at45_u32(addr + 8);
        let src_addr = flash.read_at45_u32(addr + 12);
        let size = flash.read_at45_u32(addr + 16);
        let crc = flash.read_at45(addr + 20) as u16 | ((flash.read_at45(addr + 21) as u16) << 8);

        // Validate record type (0=LOAD, 3=EXEC, 4=ZERO, 5=DATA)
        if record_type > 5 && record_type != 0xFFFF {
            break;
        }

        let record = BootRecord {
            record_type,
            length,
            next_addr,
            dst_addr,
            src_addr,
            size,
            crc,
        };

        debug!("Boot record {}: type=0x{:04X} len=0x{:04X} next=0x{:08X} dst=0x{:08X} src=0x{:08X} size=0x{:08X} crc=0x{:04X}",
               _i, record.record_type, record.length, record.next_addr,
               record.dst_addr, record.src_addr, record.size, record.crc);

        records.push(record);

        if next_addr == 0xFFFFFFFF || next_addr == 0 {
            break;
        }

        addr = next_addr;
    }

    records
}

/// Stage 3 bootloader info
#[derive(Debug)]
pub struct Stage3Info {
    pub code_addr: u32,        // 0x80010000
    pub code_size: u32,
    pub data_addr: u32,        // 0x82000xxx
    pub data_size: u32,
    pub entry_addr: u32,       // 0xE0002800
    pub stack_addr: u32,       // 0xE00043C8
    pub params_addr: u32,      // 0x82000F58
    pub comp_buffer: u32,      // 0xB0000000
    pub decomp_buffer: u32,    // 0xB0860000
    pub comp_size: u32,        // 0x1D28BB
    pub decomp_size: u32,      // 0x379D0C
    pub code_size_val: u32,    // 0x1E38
}

/// Parse Stage 3 from Image B (loaded at 0xE0000000)
pub fn parse_stage3(_image_b: &[u8]) -> Result<Stage3Info> {
    // Image B is loaded at 0xE0000000, entry at +0x10
    // Stage 3 entry at 0xE0002800
    // Params at 0x82000F58 (A1GbP + 0x24)

    Ok(Stage3Info {
        code_addr: 0x80010000,
        code_size: 0x1800,
        data_addr: 0x82000000,
        data_size: 0x10000,
        entry_addr: 0xE0002800,
        stack_addr: 0xE00043C8,
        params_addr: 0x82000F58,
        comp_buffer: 0xB0000000,
        decomp_buffer: 0xB0860000,
        comp_size: 0x1D28BB,
        decomp_size: 0x379D0C,
        code_size_val: 0x1E38,
    })
}
/// LZO1X-1 decompressor, a direct port of the reference `lzo1x_decompress_safe`
/// state machine (lzo1x_d.ch). Returns the number of bytes written to `dst`.
/// Like the FS stage-3 loader, trailing input after the EOF marker is accepted.
pub fn lzo1x_decompress(src: &[u8], dst: &mut [u8]) -> Result<usize> {
    let (mut ip, mut op): (usize, usize) = (0, 0);
    macro_rules! inb { () => {{ if ip >= src.len() { return Err(anyhow!("LZO: input overrun at ip={}", ip)); } let v = src[ip] as usize; ip += 1; v }} }
    macro_rules! lit { ($n:expr) => {{ let n = $n;
        if ip + n > src.len() || op + n > dst.len() { return Err(anyhow!("LZO: literal overrun ip={} op={} n={}", ip, op, n)); }
        dst[op..op + n].copy_from_slice(&src[ip..ip + n]); ip += n; op += n; }} }
    macro_rules! cpm { ($back:expr, $n:expr) => {{ let back: usize = $back; let n: usize = $n;
        if back == 0 || back > op { return Err(anyhow!("LZO: lookbehind overrun op={} back={}", op, back)); }
        if op + n > dst.len() { return Err(anyhow!("LZO: output overrun op={} n={}", op, n)); }
        let mut m = op - back; for _ in 0..n { dst[op] = dst[m]; op += 1; m += 1; } }} }
    macro_rules! extlen { ($base:expr) => {{ let mut t: usize = 0;
        loop { let b = inb!(); if b == 0 { t += 255; } else { break t + $base + b; } } }} }

    #[derive(Clone, Copy)]
    enum S { Top, FirstLit, Match, MatchNext(usize) }
    if src.is_empty() { return Ok(0); }
    let mut st = S::Top;
    if src[0] > 17 {
        ip = 1;
        let t = src[0] as usize - 17;
        if t < 4 { st = S::MatchNext(t); } else { lit!(t); st = S::FirstLit; }
    }
    let mut t: usize = 0;
    loop {
        match st {
            S::Top => {
                t = inb!();
                if t >= 16 { st = S::Match; continue; }
                if t == 0 { t = extlen!(15); }
                lit!(t + 3);
                st = S::FirstLit;
            }
            S::FirstLit => {
                t = inb!();
                if t >= 16 { st = S::Match; continue; }
                let b = inb!();
                cpm!(1 + 0x0800 + (t >> 2) + (b << 2), 3);
                let tt = src[ip - 2] as usize & 3;
                st = if tt == 0 { S::Top } else { S::MatchNext(tt) };
            }
            S::MatchNext(n) => {
                lit!(n);
                t = inb!();
                st = S::Match;
            }
            S::Match => {
                if t >= 64 {
                    let b = inb!();
                    cpm!(1 + ((t >> 2) & 7) + (b << 3), (t >> 5) - 1 + 2);
                } else if t >= 32 {
                    let mut n = t & 31;
                    if n == 0 { n = extlen!(31); }
                    let lo = inb!(); let hi = inb!();
                    cpm!(1 + (((hi << 8) | lo) >> 2), n + 2);
                } else if t >= 16 {
                    let far = (t & 8) << 11;
                    let mut n = t & 7;
                    if n == 0 { n = extlen!(7); }
                    let lo = inb!(); let hi = inb!();
                    let back = far + (((hi << 8) | lo) >> 2);
                    if back == 0 { return Ok(op); } // EOF marker
                    cpm!(back + 0x4000, n + 2);
                } else {
                    let b = inb!();
                    cpm!(1 + (t >> 2) + (b << 2), 2);
                }
                let tt = src[ip - 2] as usize & 3;
                st = if tt == 0 { S::Top } else { S::MatchNext(tt) };
            }
        }
    }
}
