use metaemu_core::flash::lzo1x_decompress;

fn main() {
    let flash = std::fs::read("../dump/ir-mmi-FS2026-0500-0286_V2.11.12.EX65933-1A22.isu.bin").unwrap();
    println!("Flash size: {} bytes ({} MB)", flash.len(), flash.len() / 1024 / 1024);
    
    // Try the known 0037 offset
    let known = [0x5D750usize];
    let mut out = vec![0u8; 0x80_0000];
    for off in known.iter().copied().chain((0x40000..flash.len().saturating_sub(16)).step_by(4)) {
        if off >= flash.len() { continue; }
        if !known.contains(&off) && flash[off] <= 17 { continue; }
        if let Ok(n) = lzo1x_decompress(&flash[off..], &mut out) {
            if n >= 0x10_0000 { 
                out.truncate(n); 
                println!("Found LZO at offset {:#x} ({}), decompressed {} bytes ({} MB)", off, off, n, n / 1024 / 1024);
                std::fs::write("../dump/core_0286.bin", &out).unwrap();
                println!("Written to core_0286.bin");
                return;
            }
        }
    }
    println!("No LZO core found");
}
