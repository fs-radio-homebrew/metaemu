//! AT45 DataFlash SPI slave responder translating SPI command/address frames into 528-byte page data bytes.

pub struct At45Slave;

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

impl At45Slave {
    pub const PAGE: usize = 528;
    fn byte(f: &[u8], page: usize, b: usize) -> u8 { *f.get(page * Self::PAGE + b).unwrap_or(&0xFF) }
    pub fn respond(f: &[u8], tx: &[u8], n: usize) -> Vec<u8> {
        let addr = |i: usize| -> u32 { ((tx.get(i).copied().unwrap_or(0) as u32) << 16) | ((tx.get(i + 1).copied().unwrap_or(0) as u32) << 8) | tx.get(i + 2).copied().unwrap_or(0) as u32 };
        let pages = f.len() / Self::PAGE;
        let read_from = |a: u32| -> Vec<u8> {
            // The flash dump stores the boot chain as a LINEAR byte stream starting at
            // physical offset 0x31800 (page 384, byte 384) for AT45 address 0x60000.
            // The chain consists of 128-byte blocks (120 payload + 4 next_addr + 4 padding)
            // at consecutive addresses: 0x60000, 0x60080, 0x60100, ...
            // For addresses in the chain region, use linear mapping from physical 0x31800.
            // For other addresses (e.g., page 0 header at address 0), use 1024-byte page mapping.
            let chain_start = 0x60000u32;
            let chain_phys_start = 0x31800usize;
            let chain_end = chain_start + 1192 * 128; // 0x85400
            let (mut p, mut b) = if a >= chain_start && a < chain_end {
                // Linear mapping for chain region
                let offset = chain_phys_start + (a - chain_start) as usize;
                (offset / Self::PAGE, offset % Self::PAGE)
            } else {
                // 1024-byte page mapping for other regions (e.g., page 0)
                (((a >> 10) as usize) % pages.max(1), (a & 0x3FF) as usize)
            };
            (0..n).map(|_| { let v = Self::byte(f, p, b); b += 1; if b >= Self::PAGE { b = 0; p = (p + 1) % pages.max(1); } v }).collect()
        };
        match tx[0] {
            0xE8 | 0x0B | 0x03 | 0x1B | 0x68 | 0xD2 | 0x52 => read_from(addr(1)),
            0xD7 | 0x57 => vec![0xB4; n],               // status: ready, 32 Mbit, 528-B pages
            0x9F => [0x1F, 0x27, 0x01, 0x00].iter().copied().cycle().take(n).collect(), // AT45DB321
            _ => vec![0xFF; n],
        }
    }
}
