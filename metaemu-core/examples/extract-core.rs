//! Dump the decompressed firmware core from a raw flash image.
//!
//! ```sh
//! cargo run -p metaemu-core --release --example extract-core -- flash.bin core.bin
//! ```
//!
//! Useful with `strings`/`grep` when checking whether a driver is really present
//! (hardware evidence) rather than assuming it from the SDK.

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(src), Some(dst)) = (args.next(), args.next()) else {
        eprintln!("usage: extract-core <flash.bin> <core.bin>");
        std::process::exit(2);
    };
    let raw = std::fs::read(&src).unwrap_or_else(|e| panic!("{}: {}", src, e));
    let (off, core) =
        metaemu_core::hwdetect::extract_core(&raw).unwrap_or_else(|| panic!("no core in {}", src));
    std::fs::write(&dst, &core).unwrap_or_else(|e| panic!("{}: {}", dst, e));
    eprintln!("core at flash 0x{:X}, {} bytes -> {}", off, core.len(), dst);
}
