use metaemu_core::hwdetect;

fn main() {
    let core = std::fs::read("../dump/core_0286_from_isu.bin").unwrap();
    println!("Core size: {} bytes ({} MB)", core.len(), core.len() / 1024 / 1024);
    hwdetect::report(&core, Some("0286"));
}
