use metaemu_core::hwdetect;

fn main() {
    let flash = std::fs::read("../dump/ir-mmi-FS2026-0500-0286_V2.11.12.EX65933-1A22.isu.bin").unwrap();
    hwdetect::report_flash(&flash);
}
