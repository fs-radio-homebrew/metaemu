use metaemu_core::flash::lzo1x_decompress;
use std::fs;

fn main() {
    let flash = fs::read("../dump/backup 580.bin").unwrap();
    println!("Flash size: {} bytes ({} pages)", flash.len(), flash.len() / 528);
    
    let mut out = vec![0u8; 0x80_0000];
    let mut count = 0;
    for off in (0x10000..flash.len().saturating_sub(16)).step_by(4) {
        if flash[off] <= 17 { continue; }
        if let Ok(n) = lzo1x_decompress(&flash[off..], &mut out) {
            if n >= 0x10_0000 { 
                out.truncate(n); 
                let filename = format!("../dump/core_0286_lzo_{:05x}.bin", off);
                fs::write(&filename, &out).unwrap();
                println!("Found LZO at offset {:#x}, decompressed {} bytes -> {}", off, n, filename);
                count += 1;
                if count >= 10 { break; }
            }
        }
    }
    println!("Total: {} cores extracted", count);
}
