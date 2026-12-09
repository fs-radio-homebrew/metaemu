//! Run the boot, then dump a memory range (from the live CPU RAM).
//! Usage: dumprun <flash.BIN> <addr> <len> [insns]
use metaemu_core::cpu::StopReason;
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 4 { anyhow::bail!("usage: dumprun <flash.BIN> <addr> <len> [insns]"); }
    let addr: u32 = u32::from_str_radix(a[2].trim_start_matches("0x"),16)?;
    let len: u32 = u32::from_str_radix(a[3].trim_start_matches("0x"),16)?;
    let insns: u64 = a.get(4).map(|s| s.parse()).transpose()?.unwrap_or(2_000_000);
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let tgt = cpu.instruction_count + insns;
    while cpu.instruction_count < tgt {
        if let StopReason::InvalidInstruction(_) | StopReason::Exception(_) = cpu.step()? { break; }
    }
    for r in (0..len).step_by(16) {
        let mut row = Vec::new();
        for c in 0..4 {
            let v = cpu.memory.read32(addr + r + c*4).unwrap_or(0);
            row.push(format!("{:#010x}", v));
        }
        println!("{:#x}: {}", addr+r, row.join(" "));
    }
    Ok(())
}
