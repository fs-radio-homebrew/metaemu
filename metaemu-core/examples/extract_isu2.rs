use metaemu_core::flash::lzo1x_decompress;
use std::fs;

fn main() {
    let isu = fs::read("../dump/ir-mmi-FS2026-0500-0286_V2.11.12.EX65933-1A22.isu.bin").unwrap();
    println!("ISU size: {} bytes", isu.len());
    
    // Find DecompBuffer marker and parse data fields before it
    let marker = b"DecompBuffer";
    if let Some(p) = isu.windows(marker.len()).position(|w| w == marker) {
        println!("Found DecompBuffer at offset {:#x}", p);
        let mut scan = p.saturating_sub(500);
        let mut comp_size = 0;
        let mut decomp_size = 0;
        while scan < p {
            if scan + 32 <= isu.len() {
                let field_len = u16::from_le_bytes(isu[scan..scan+2].try_into().unwrap()) as usize;
                if field_len >= 16 && field_len <= 48 && scan + field_len <= isu.len() {
                    let name_len = u16::from_le_bytes(isu[scan+6..scan+8].try_into().unwrap()) as usize;
                    if name_len > 0 && name_len < 32 && scan + 8 + name_len <= isu.len() {
                        let name = String::from_utf8_lossy(&isu[scan+8..scan+8+name_len]);
                        if name.contains("CompSize") || name.contains("DecompSize") {
                            let value = if field_len == 32 && scan + 8 + name_len + 8 <= isu.len() {
                                u32::from_le_bytes(isu[scan+8+name_len+4..scan+8+name_len+8].try_into().unwrap())
                            } else { 0 };
                            println!("  Field: name='{}', len={}, value={}", name.trim(), field_len, value);
                            if name.contains("CompSize") { comp_size = value; }
                            if name.contains("DecompSize") { decomp_size = value; }
                        }
                    }
                }
            }
            scan += 1;
        }
        println!("CompSize = {}, DecompSize = {}", comp_size, decomp_size);
        
        // Find core magic
        let core_magic = [0x1B, 0x00, 0x55, 0xAA];
        if let Some(core_pos) = isu.windows(4).position(|w| w == core_magic) {
            println!("Core magic at offset {:#x}", core_pos);
            if core_pos + comp_size as usize <= isu.len() {
                let mut out = vec![0u8; 0x80_0000];
                if let Ok(n) = lzo1x_decompress(&isu[core_pos..core_pos+comp_size as usize], &mut out) {
                    if n >= 0x10_0000 {
                        out.truncate(n);
                        println!("Decompressed {} bytes ({} MB), expected {}", n, n/1024/1024, decomp_size);
                        fs::write("../dump/core_0286_from_isu.bin", &out).unwrap();
                        println!("Saved to core_0286_from_isu.bin");
                        return;
                    }
                }
            }
        }
    }
}
