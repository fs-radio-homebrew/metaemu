use metaemu_core::hwdetect::extract_core;
use std::env;
use std::fs;

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("Usage: extract_core_tmp <flash.bin> <output.bin>");
        std::process::exit(1);
    }
    let flash = fs::read(&args[1]).expect("read flash");
    let (off, core) = extract_core(&flash).expect("extract core");
    println!("Core at flash {:#x}, {} bytes", off, core.len());
    fs::write(&args[2], &core).expect("write core");
    println!("Saved to {}", args[2]);
}
