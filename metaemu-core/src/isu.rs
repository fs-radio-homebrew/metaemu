//! ISU/SAP/flash conversion utilities for metaemu

use anyhow::{anyhow, Result};
use std::fs;
use std::path::Path;

const PAGE: usize = 528;
const DEFAULT_PAGES: usize = 8192;
const TAIL_PAGES: usize = 128; // FSMD area at the end of the flash
const NAME_OFF: usize = 0x10800; // page 128
const CHAIN_START: u32 = 0x60000;

fn u16le(b: &[u8], o: usize) -> u16 { u16::from_le_bytes([b[o], b[o + 1]]) }
fn u32le(b: &[u8], o: usize) -> u32 { u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) }
fn at45(a: u32) -> usize { (a >> 10) as usize * PAGE + (a & 0x3FF) as usize }

/// CRC-16/CCITT-FALSE (ROM `_rom_crc16`); over data+CRC the residue is 0x1D0F.
fn crc16(b: &[u8]) -> u16 {
    let mut c: u16 = 0xFFFF;
    for &x in b {
        c ^= (x as u16) << 8;
        for _ in 0..8 { c = if c & 0x8000 != 0 { (c << 1) ^ 0x1021 } else { c << 1 }; }
    }
    c
}

fn md5(msg: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
        5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
        4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
        6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21];
    let k: Vec<u32> = (0..64).map(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32).collect();
    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    let mut m = msg.to_vec();
    m.push(0x80);
    while m.len() % 64 != 56 { m.push(0); }
    m.extend_from_slice(&((msg.len() as u64).wrapping_mul(8)).to_le_bytes());
    for ch in m.chunks(64) {
        let w: Vec<u32> = ch.chunks(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(w[g]);
            a = d; d = c; c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a); b0 = b0.wrapping_add(b); c0 = c0.wrapping_add(c); d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    for (i, v) in [a0, b0, c0, d0].iter().enumerate() { out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes()); }
    out
}

struct Isu { version: String, module: String, sap: Vec<u8> }

/// Parse `.isu.bin` format
fn parse_isu(d: &[u8]) -> Result<Isu, anyhow::Error> {
    if d.len() < 0x40 { return Err(anyhow!("ISU too small")); }
    let h = u32le(d, 4) as usize;
    if h < 24 || h + 4 > d.len() { return Err(anyhow!("bad ISU header length {:#x}", h)); }
    let sap = d[h..].to_vec();
    if md5(&sap) != d[h - 16..h] { return Err(anyhow!("ISU MD5 mismatch (corrupt or unknown format)")); }
    if sap[..4] != [0x05, 0x00, 0x10, 0x00] { eprintln!("warning: sap does not start with 05 00 10 00"); }
    let text: String = d[12..h - 16].iter().map(|&c| if (0x20..0x7f).contains(&c) { c as char } else { ' ' }).collect();
    let mut words = text.split_whitespace();
    let version = words.next().unwrap_or("").to_string();
    let module = words.find(|w| w.starts_with("ir-") || w.contains("FS2")).unwrap_or("").to_string();
    if version.is_empty() || module.is_empty() { return Err(anyhow!("cannot parse ISU version/module")); }
    Ok(Isu { version, module, sap })
}

/// Read a path from the ISU file, generate a flash image, and return the path to the generated flash file
pub fn isu_to_flash(isu_path: &Path, config: &crate::config::MetaemuConfig) -> Result<std::path::PathBuf, anyhow::Error> {
    let isu_data = fs::read(isu_path)?;
    let isu = parse_isu(&isu_data)?;
    
    let fw_name = format!("{}_V{}.bin", isu.module, isu.version);
    println!("ISU: {} ({} B sap)", fw_name, isu.sap.len());

    // Use clean-room stage2 + imageB from loaders
    let stage2 = include_bytes!("../../loaders/stage2/build/stage2_loader.bin");
    let image_b = include_bytes!("../../loaders/imageb/build/imageB_init.bin");
    
    // Build the flash image
    let flash = build_flash_image(&isu, &fw_name, stage2, image_b)?;
    
    // Write to flashdir from config
    let flash_dir = config.flash.dir.clone();
    fs::create_dir_all(&flash_dir)?;
    let flash_path = flash_dir.join(fw_name.replace(".bin", ".flash.bin"));
    fs::write(&flash_path, flash)?;
    println!("Generated flash: {}", flash_path.display());
    
    Ok(flash_path)
}

fn build_flash_image(isu: &Isu, fw_name: &str, stage2: &[u8], image_b: &[u8]) -> Result<Vec<u8>, anyhow::Error> {
    const PAGE: usize = 528;
    const DEFAULT_PAGES: usize = 8192;
    const TAIL_PAGES: usize = 128;
    const CHAIN_START: u32 = 0x60000;
    
    let script = u32le(&isu.sap, 4).wrapping_sub(u16le(&isu.sap, 2) as u32);
    if script & 0x3FF != 0 { return Err(anyhow!("ISU boot-script base {:#x} not page aligned", script)); }
    let app_page = (script >> 10) as usize;
    
    let mut pages = 8192;
    while app_page + (isu.sap.len() + PAGE - 1) / PAGE + 128 > pages {
        pages *= 2;
    }
    
    let mut fl = vec![0xFFu8; pages * 528];
    
    // Build block chain: stage2 + blank imageA (0xFF) + imageB
    let image_a_blank = vec![0xFFu8; 0x20000];
    let chain_blob = [stage2, &image_a_blank, image_b].concat();
    
    // Write block chain starting at CHAIN_START
    for (i, chunk) in chain_blob.chunks(120).enumerate() {
        let page = 384 + i / 4;
        let off = (i % 4) * 0x80;
        let addr = (page << 10) | off;
        let offset = at45(addr as u32);
        
        let mut block = vec![0xFFu8; 128];
        block[..chunk.len()].copy_from_slice(chunk);
        
        let next_addr = if i + 1 < (chain_blob.len() + 119) / 120 {
            let next_page = 384 + (i + 1) / 4;
            let next_off = ((i + 1) % 4) * 0x80;
            (next_page << 10) | next_off
        } else { 0 };
        
        block[120..124].copy_from_slice(&(next_addr as u32).to_le_bytes());
        block[124..126].copy_from_slice(&0x80u16.to_le_bytes());
        let crc = (!crc16(&block[..126])).to_be_bytes();
        block[126..128].copy_from_slice(&crc);
        
        let offset = at45(addr as u32);
        fl[offset..offset + 128].copy_from_slice(&block);
    }
    
    // Page 0
    let mut p0 = vec![0xFFu8; 528];
    p0[0..4].copy_from_slice(&0x01AA5500u32.to_le_bytes());
    p0[4..8].copy_from_slice(&0x10u32.to_le_bytes());
    p0[8..12].copy_from_slice(&script.to_le_bytes());
    p0[12..16].copy_from_slice(&0x418F0000u32.to_le_bytes());
    // Fix CRC
    for v in 0..0x10000 {
        let mut h = p0[..14].to_vec();
        h.extend_from_slice(&(v as u16).to_le_bytes());
        if crc16(&h) == 0x1D0F {
            p0[14..16].copy_from_slice(&(v as u16).to_le_bytes());
            break;
        }
    }
    fl[..528].copy_from_slice(&p0);
    
    // Firmware name page
    let np = NAME_OFF / 528 * 528;
    fl[np..np + 528].fill(0);
    fl[NAME_OFF..NAME_OFF + fw_name.len()].copy_from_slice(fw_name.as_bytes());
    
    // SAP at app_page
    let base = app_page * 528;
    fl[base..base + isu.sap.len()].copy_from_slice(&isu.sap);
    
    // FSMD (factory data, first 2 tail pages) from a donor dump when available.
    // Search: METAEMU_DONOR, then "backup 580.bin" in cwd, cwd/dump, exe dir,
    // exe dir/dump and the source tree. Without a donor the area stays erased.
    match find_donor() {
        Some(p) => {
            let donor = fs::read(&p)?;
            let tail_src = (DEFAULT_PAGES - TAIL_PAGES) * PAGE;
            if donor.len() >= tail_src + 2 * PAGE {
                let tail_dst = (pages - TAIL_PAGES) * PAGE;
                fl[tail_dst..tail_dst + 2 * PAGE].copy_from_slice(&donor[tail_src..tail_src + 2 * PAGE]);
                println!("ISU: FSMD factory pages from donor {}", p.display());
            } else {
                eprintln!("ISU: donor {} too small, FSMD left erased", p.display());
            }
        }
        None => eprintln!("ISU: no donor dump found (set METAEMU_DONOR=<flash dump>), FSMD left erased"),
    }

    Ok(fl)
}

fn find_donor() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    if let Some(p) = std::env::var_os("METAEMU_DONOR").map(PathBuf::from) {
        if p.exists() { return Some(p); }
    }
    let name = "backup 580.bin";
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(c) = std::env::current_dir() { dirs.push(c.clone()); dirs.push(c.join("dump")); }
    if let Some(e) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())) {
        dirs.push(e.clone()); dirs.push(e.join("dump"));
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    dirs.push(src.clone()); dirs.push(src.join("../dump"));
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.exists())
}
