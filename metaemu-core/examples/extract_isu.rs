use metaemu_core::flash::lzo1x_decompress;
use std::fs;

fn main() {
    let isu = fs::read("../dump/ir-mmi-FS2026-0500-0286_V2.11.12.EX65933-1A22.isu.bin").unwrap();
    println!("ISU size: {} bytes", isu.len());
    
    // Find ISU magic 0x1176 (little-endian: 76 11 00 00)
    let magic = [0x76, 0x11, 0x00, 0x00];
    let mut pos = 0;
    while let Some(p) = isu[pos..].windows(4).position(|w| w == magic) {
        let abs_pos = pos + p;
        println!("Found ISU magic at offset {:#x}", abs_pos);
        
        // Parse header: length (u32), isu_version (u32), version (32 bytes), customisation (64 bytes), uuid (16 bytes)
        if abs_pos + 4 + 4 + 32 + 64 + 16 <= isu.len() {
            let length = u32::from_le_bytes(isu[abs_pos+4..abs_pos+8].try_into().unwrap());
            let isu_version = u32::from_le_bytes(isu[abs_pos+8..abs_pos+12].try_into().unwrap());
            let version = String::from_utf8_lossy(&isu[abs_pos+12..abs_pos+44]).trim_end_matches(' ').to_string();
            let customisation = String::from_utf8_lossy(&isu[abs_pos+44..abs_pos+108]).trim_end_matches(' ').to_string();
            println!("  Length: {}", length);
            println!("  ISU version: {}", isu_version);
            println!("  Version: {}", version);
            println!("  Customisation: {}", customisation);
        }
        pos = abs_pos + 1;
    }
    
    // Find data fields marker "DecompBuffer"
    let marker = b"DecompBuffer";
    if let Some(p) = isu.windows(marker.len()).position(|w| w == marker) {
        println!("\nFound DecompBuffer at offset {:#x}", p);
        // Data fields are before this, each has a length prefix
        // Let's look for CompSize and DecompSize fields
        let mut scan = p.saturating_sub(200);
        while scan < p {
            if scan + 32 <= isu.len() {
                let name_len = u16::from_le_bytes(isu[scan+6..scan+8].try_into().unwrap()) as usize;
                if name_len > 0 && name_len < 32 && scan + 8 + name_len <= isu.len() {
                    let name = String::from_utf8_lossy(&isu[scan+8..scan+8+name_len]);
                    if name.contains("CompSize") || name.contains("DecompSize") {
                        let field_len = u16::from_le_bytes(isu[scan..scan+2].try_into().unwrap()) as usize;
                        let value = if field_len == 32 && scan + 8 + name_len + 8 <= isu.len() {
                            u32::from_le_bytes(isu[scan+8+name_len+4..scan+8+name_len+8].try_into().unwrap())
                        } else { 0 };
                        println!("  {}: length={}, value={}", name.trim(), field_len, value);
                    }
                }
            }
            scan += 1;
        }
    }
    
    // Find core: LZO stream with 0x1B 0x00 0x55 0xAA pattern
    let core_magic = [0x1B, 0x00, 0x55, 0xAA];
    pos = 0;
    while let Some(p) = isu[pos..].windows(4).position(|w| w == core_magic) {
        let abs_pos = pos + p;
        println!("\nFound core magic at offset {:#x}", abs_pos);
        
        // Try to decompress from here with different sizes
        for comp_size in [3132978, 3000000, 2500000, 2000000, 1500000, 1000000] {
            if abs_pos + comp_size <= isu.len() {
                let mut out = vec![0u8; 0x80_0000];
                if let Ok(n) = lzo1x_decompress(&isu[abs_pos..abs_pos+comp_size], &mut out) {
                    if n >= 0x10_0000 {
                        out.truncate(n);
                        println!("  CompSize {}: decompressed {} bytes ({} MB)", comp_size, n, n/1024/1024);
                        fs::write("../dump/core_0286_from_isu.bin", &out).unwrap();
                        println!("  Saved to core_0286_from_isu.bin");
                        return;
                    }
                }
            }
        }
        pos = abs_pos + 1;
    }
}
