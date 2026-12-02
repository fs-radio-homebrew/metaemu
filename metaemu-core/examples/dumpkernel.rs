//! Dump the DDR region (0xB0000000) after the stage3 LZO decompress completes.
//! Runs the LLE boot until the s3init loop (0xE0003A68), then writes the DDR
//! kernel region to a binary file for inspection.
//! Usage: cargo run --release -p metaemu-core --example dumpkernel -- <flash.BIN> <out.bin> [max_insns]
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 {
        anyhow::bail!("usage: dumpkernel <flash.BIN> <out.bin> [max_insns]");
    }
    let max_insns: u64 = if a.len() > 3 { a[3].parse()? } else { 60_000_000 };
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1])?;
    // Run until the s3init loop (after LZO) or max instructions.
    let mut hit = false;
    for _ in 0..max_insns {
        if cpu.active_regs_ref().pc == 0xE000_3A68 { hit = true; break; }
        if let Ok(metaemu_core::StopReason::Exception(_) | metaemu_core::StopReason::InvalidInstruction(_)) = cpu.step() { break; }
    }
    eprintln!("reached s3init loop: {} (pc={:#x})", hit, cpu.active_regs_ref().pc);
    // Dump DDR 0xB0000000..0xB0400000 (4 MiB) - the decompressed kernel region.
    let base = 0xB000_0000u32;
    let len = 0x40_0000u32;
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len {
        out.push(cpu.memory.read8(base.wrapping_add(i)).unwrap_or(0));
    }
    std::fs::write(&a[2], out)?;
    eprintln!("dumped {} B of DDR @ 0xB0000000 to {}", len, a[2]);
    Ok(())
}