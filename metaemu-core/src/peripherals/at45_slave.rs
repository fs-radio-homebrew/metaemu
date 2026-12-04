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
            // AT45DB321 binary-page addressing with 528-byte pages:
            // address = page << 10 | byte (byte < 528). The boot chain blocks
            // (0x60000, 0x60080, .., 0x60180 -> 0x60400) follow the same rule.
            let (mut p, mut b) = (((a >> 10) as usize) % pages.max(1), (a & 0x3FF) as usize);
            (0..n).map(|_| { let v = Self::byte(f, p, b); b += 1; if b >= Self::PAGE { b = 0; p = (p + 1) % pages.max(1); } v }).collect()
        };
        match tx[0] {
            0xE8 | 0x0B | 0x03 | 0x1B | 0x68 | 0xD2 | 0x52 => read_from(addr(1)),
            // status: ready + density (0xB4 = 32 Mbit AT45DB321, 0xBC = 64 Mbit for
            // flashes synthesized with 16384 pages by isu_to_flash).
            0xD7 | 0x57 => vec![if pages > 8192 { 0xBC } else { 0xB4 }; n],
            0x9F => if pages > 8192 { [0x1F, 0x28, 0x00, 0x00] } else { [0x1F, 0x27, 0x01, 0x00] }
                .iter().copied().cycle().take(n).collect(), // AT45DB642 / AT45DB321
            _ => vec![0xFF; n],
        }
    }

    /// Execute a completed (CS deasserted) write/erase/transfer command.
    /// `bufs` are the two 528-byte SRAM buffers. AT45DB321 528-byte-page
    /// addressing: page = (addr >> 10) & 0x3FFF (14 bits: up to 16384 pages), byte = addr & 0x3FF.
    /// Returns a short description for tracing, or None if not a write.
    pub fn execute(f: &mut [u8], bufs: &mut [Vec<u8>; 2], tx: &[u8]) -> Option<String> {
        if tx.len() < 4 { return None; }
        let a = ((tx[1] as u32) << 16) | ((tx[2] as u32) << 8) | tx[3] as u32;
        let pages = f.len() / Self::PAGE;
        let page = ((a >> 10) & 0x3FFF) as usize;
        let byte = (a & 0x3FF) as usize;
        for b in bufs.iter_mut() { if b.len() != Self::PAGE { *b = vec![0xFF; Self::PAGE]; } }
        let range = |p: usize| p * Self::PAGE..(p + 1) * Self::PAGE;
        let fill = |buf: &mut Vec<u8>, data: &[u8]| {
            for (i, &d) in data.iter().enumerate() { buf[(byte + i) % Self::PAGE] = d; }
        };
        let program = |f: &mut [u8], buf: &[u8], p: usize, erase: bool| {
            if p >= pages { return; }
            let dst = &mut f[range(p)];
            for (d, &s) in dst.iter_mut().zip(buf) { *d = if erase { s } else { *d & s }; }
        };
        match tx[0] {
            0x84 | 0x87 => { let i = (tx[0] == 0x87) as usize; fill(&mut bufs[i], &tx[4..]); Some(format!("buf{} write @{} len {}", i + 1, byte, tx.len() - 4)) }
            0x83 | 0x86 | 0x88 | 0x89 => {
                let i = (tx[0] == 0x86 || tx[0] == 0x89) as usize;
                let erase = tx[0] == 0x83 || tx[0] == 0x86;
                let b = bufs[i].clone(); program(f, &b, page, erase);
                Some(format!("buf{} -> page {} ({})", i + 1, page, if erase { "erase+program" } else { "program" }))
            }
            0x82 | 0x85 => {
                let i = (tx[0] == 0x85) as usize;
                fill(&mut bufs[i], &tx[4..]);
                let b = bufs[i].clone(); program(f, &b, page, true);
                Some(format!("page {} program through buf{} ({} bytes)", page, i + 1, tx.len() - 4))
            }
            0x53 | 0x55 => {
                let i = (tx[0] == 0x55) as usize;
                if page < pages { bufs[i].copy_from_slice(&f[range(page)]); }
                Some(format!("page {} -> buf{}", page, i + 1))
            }
            0x81 => { if page < pages { f[range(page)].fill(0xFF); } Some(format!("page {} erase", page)) }
            0x50 => {
                let p0 = page & !7;
                for p in p0..(p0 + 8).min(pages) { f[range(p)].fill(0xFF); }
                Some(format!("block erase pages {}..{}", p0, p0 + 7))
            }
            _ => None,
        }
    }
}
