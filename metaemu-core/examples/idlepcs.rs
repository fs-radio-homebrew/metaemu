//! Settle, collect the idle PCs of each hardware thread, write them to a file.
//! Usage: idlepcs <flash.BIN> <out.txt> [insns]
use std::collections::HashSet;
use std::io::Write;
use metaemu_core::cpu::StopReason;
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 { anyhow::bail!("usage: idlepcs <flash.BIN> <out.txt> [insns]"); }
    let insns: u64 = a.get(3).map(|s| s.parse()).transpose()?.unwrap_or(2_000_000);
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let mut seen: HashSet<u32> = HashSet::new();
    let tgt = cpu.instruction_count + insns;
    while cpu.instruction_count < tgt {
        let t = cpu.active_thread as usize;
        seen.insert(cpu.threads[t].regs.pc);
        if let StopReason::InvalidInstruction(_) | StopReason::Exception(_) = cpu.step()? { break; }
    }
    let mut f = std::fs::File::create(&a[2])?;
    for pc in &seen { writeln!(f, "{:#x}", pc)?; }
    println!("wrote {} PCs (threads at {:?})", seen.len(), (0..4).map(|t| cpu.threads[t].regs.pc).collect::<Vec<_>>());
    Ok(())
}
