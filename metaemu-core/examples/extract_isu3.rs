use metaemu_core::flash::lzo1x_decompress;
use std::fs;

fn main() {
    let isu = fs::read("../dump/ir-mmi-FS2026-0500-0286_V2.11.12.EX65933-1A22.isu.bin").unwrap();
    println!("ISU size: {} bytes", isu.len());
    
    // Core magic at 0x592c
    let core_pos = 0x592c;
    let comp_size = 0x001f1a02; // 2,040,322 bytes from data field
    let decomp_size = 0x003bb16c; // 3,916,140 bytes from data field
    
    println!("Core at {:#x}, comp_size={}, decomp_size={}", core_pos, comp_size, decomp_size);
    
    if core_pos + comp_size as usize <= isu.len() {
        let mut out = vec![0u8; decomp_size as usize];
        match lzo1x_decompress(&isu[core_pos..core_pos+comp_size as usize], &mut out) {
            Ok(n) => {
                out.truncate(n);
                println!("Decompressed {} bytes ({} MB), expected {}", n, n/1024/1024, decomp_size);
                fs::write("../dump/core_0286_from_isu.bin", &out).unwrap();
                println!("Saved to core_0286_from_isu.bin");
            }
            Err(e) => {
                println!("Decompression failed: {}", e);
                // Try without the magic header (skip 4 bytes)
                let mut out2 = vec![0u8; decomp_size as usize];
                match lzo1x_decompress(&isu[core_pos+4..core_pos+comp_size as usize], &mut out2) {
                    Ok(n) => {
                        out2.truncate(n);
                        println!("Decompressed (skip 4) {} bytes ({} MB)", n, n/1024/1024);
                        fs::write("../dump/core_0286_from_isu.bin", &out2).unwrap();
                        println!("Saved to core_0286_from_isu.bin");
                    }
                    Err(e2) => println!("Also failed: {}", e2),
                }
            }
        }
    } else {
        println!("Core extends past end of file");
    }
}
