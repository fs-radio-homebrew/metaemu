//! Dump globals at A1GbP+offset for each thread, and a RAM region.
//! Usage: gbdump <flash.BIN> <gbp_offset> <len> [insns]
use metaemu_core::cpu::StopReason;
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 4 { anyhow::bail!("usage: gbdump <flash.BIN> <gbp_offset> <len> [insns]"); }
    let off: u32 = u32::from_str_radix(&a[2],16)?;
    let len: u32 = u32::from_str_radix(&a[3],16)?;
    let insns: u64 = a.get(4).map(|s| s.parse()).transpose()?.unwrap_or(2_000_000);
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let tgt = cpu.instruction_count + insns;
    while cpu.instruction_count < tgt {
        if let StopReason::InvalidInstruction(_) | StopReason::Exception(_) = cpu.step()? { break; }
    }
    for t in 0..4 {
        let gbp = cpu.threads[t].regs.gbp();
        if gbp == 0 { continue; }
        println!("T{}: A1GbP={:#x}", t, gbp);
        for r in (0..len).step_by(16) {
            let mut row = Vec::new();
            for c in 0..4 {
                let v = cpu.memory.read32(gbp + off + r + c*4).unwrap_or(0);
                row.push(format!("{:#010x}", v));
            }
            println!("  +{:#06x}: {}", off+r, row.join(" "));
        }
    }
    Ok(())
}
