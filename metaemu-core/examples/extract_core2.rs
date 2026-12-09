use metaemu_core::flash::lzo1x_decompress;

fn main() {
    let flash = std::fs::read("../dump/ir-mmi-FS2026-0500-0286_V2.11.12.EX65933-1A22.isu.bin").unwrap();
    println!("Flash size: {} bytes", flash.len());
    
    let mut out = vec![0u8; 0x80_0000];
    let mut found = false;
    // Scan more aggressively - try every 4 bytes
    for off in (0x10000..flash.len().saturating_sub(16)).step_by(4) {
        if flash[off] <= 17 { continue; }
        if let Ok(n) = lzo1x_decompress(&flash[off..], &mut out) {
            if n >= 0x10_0000 { 
                out.truncate(n); 
                println!("Found LZO at offset {:#x} ({}), decompressed {} bytes ({} MB)", off, off, n, n / 1024 / 1024);
                std::fs::write("../dump/core_0286.bin", &out).unwrap();
                println!("Written to core_0286.bin");
                found = true;
                break;
            }
        }
        if off % 0x100000 == 0 {
            eprint!("\rScanning... {:#x} / {:#x}", off, flash.len());
        }
    }
    if !found {
        println!("\nNo LZO core found");
    }
}
