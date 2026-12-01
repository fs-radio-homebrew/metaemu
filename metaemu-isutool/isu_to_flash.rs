use std::env;
use std::fs;

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 3 { eprintln!("Usage: isu_to_flash input.isu output.bin"); std::process::exit(1); }
    let in_path = &args[1]; let out_path = &args[2];
    let data = match fs::read(in_path) { Ok(d) => d, Err(e) => { eprintln!("Failed: {}", e); std::process::exit(1); } };
    if data.len() < 124 { eprintln!("Too small"); std::process::exit(1); }
    
    // ISU body = data[0x7C..] (skip 76-byte header)
    // Flash dump = 8192 pages * 528 bytes = 4,325,376 bytes
    let flash_size = 8192 * 528;
    let mut flash = vec![0u8; flash_size];
    
    // Copy ISU body to flash starting at page 682 (offset 682*528)
    let isu_body = &data[76..];
    let start_offset = 682 * 528 - 48;
    let copy_len = std::cmp::min(isu_body.len(), flash_size - start_offset);
    flash[start_offset..start_offset + copy_len].copy_from_slice(&isu_body[..copy_len]);
    
    if let Err(e) = fs::write(out_path, &flash) { eprintln!("Write fail: {}", e); std::process::exit(1); }
    println!("Wrote {} ({} bytes, ISU body copied to flash page 682+)", out_path, flash.len());
}
