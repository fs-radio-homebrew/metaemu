//! Inject FSB frames right after settle (no channel open) and watch coverage.
//! Usage: fsbwait <flash.BIN> <ch> <irq> <w0,w1,...> [insns]
use std::collections::HashSet;
use metaemu_core::cpu::StopReason;
fn settle(cpu: &mut metaemu_core::MetaCpu, insns: u64, seen: &mut HashSet<u32>) -> anyhow::Result<()> {
    let tgt = cpu.instruction_count + insns;
    while cpu.instruction_count < tgt {
        let t = cpu.active_thread as usize;
        seen.insert(cpu.threads[t].regs.pc);
        if let StopReason::InvalidInstruction(_) | StopReason::Exception(_) = cpu.step()? { break; }
    }
    Ok(())
}
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 5 { anyhow::bail!("usage: fsbwait <flash.BIN> <ch> <irq> <w0,w1,...> [insns]"); }
    let ch: usize = a[2].parse()?; let irq: u32 = a[3].parse()?;
    let words: Vec<u32> = a[4].split(',').map(|s| u32::from_str_radix(s.trim().trim_start_matches("0x"),16)).collect::<Result<_,_>>()?;
    let insns: u64 = a.get(5).map(|s| s.parse()).transpose()?.unwrap_or(3_000_000);
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let fsb = cpu.fsb.clone().unwrap();
    let mut seen = HashSet::new();
    settle(&mut cpu, 2_000_000, &mut seen)?;
    let base = seen.len();
    println!("after settle: {} PCs; threads {:?}", base, (0..4).map(|t| cpu.threads[t].regs.pc).collect::<Vec<_>>());
    fsb.lock().unwrap().inject(ch, irq, &words);
    settle(&mut cpu, insns, &mut seen)?;
    println!("after inject+run: {} PCs (+{}); threads {:?}; pending {:?}",
        seen.len(), seen.len()-base, (0..4).map(|t| cpu.threads[t].regs.pc).collect::<Vec<_>>(), fsb.lock().unwrap().pending());
    Ok(())
}
