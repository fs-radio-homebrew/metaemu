use metaemu_core::flash::lzo1x_decompress;

fn main() {
    let flash = std::fs::read("../dump/backup 580.bin").unwrap();
    println!("Flash size: {} bytes ({} pages)", flash.len(), flash.len() / 528);
    
    let mut out = vec![0u8; 0x80_0000];
    let mut found_any = false;
    for off in (0x10000..flash.len().saturating_sub(16)).step_by(4) {
        if flash[off] <= 17 { continue; }
        if let Ok(n) = lzo1x_decompress(&flash[off..], &mut out) {
            if n >= 0x10_0000 { 
                out.truncate(n); 
                println!("Found LZO at offset {:#x} ({}), decompressed {} bytes ({} MB)", off, off, n, n / 1024 / 1024);
                found_any = true;
            }
        }
    }
    if !found_any {
        println!("No LZO cores found");
    }
}
