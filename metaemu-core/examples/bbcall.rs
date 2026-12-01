//! Blackbox direct call: settle, call an address on T2, run, report coverage.
//! Usage: bbcall <flash.BIN> <addr> [insns]
use std::collections::HashSet;
use metaemu_core::cpu::StopReason;
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 { anyhow::bail!("usage: bbcall <flash.BIN> <addr> [insns]"); }
    let addr: u32 = u32::from_str_radix(a[2].trim_start_matches("0x"),16)?;
    let insns: u64 = a.get(3).map(|s| s.parse()).transpose()?.unwrap_or(3_000_000);
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1])?;
    let mut seen = HashSet::new();
    let settle = 2_000_000u64;
    let tgt = cpu.instruction_count + settle;
    while cpu.instruction_count < tgt {
        let t = cpu.active_thread as usize; seen.insert(cpu.threads[t].regs.pc);
        if let StopReason::InvalidInstruction(_) | StopReason::Exception(_) = cpu.step()? { break; }
    }
    let base = seen.len();
    println!("after settle: {} PCs; T2 PC={:#x}", base, cpu.threads[2].regs.pc);
    cpu.blackbox_call(2, addr);
    println!("blackbox call {:#x} on T2", addr);
    let tgt = cpu.instruction_count + insns;
    while cpu.instruction_count < tgt {
        let t = cpu.active_thread as usize; seen.insert(cpu.threads[t].regs.pc);
        if let StopReason::InvalidInstruction(_) | StopReason::Exception(_) = cpu.step()? { println!("stop {:?}", cpu.last_fault); break; }
    }
    println!("after call: {} PCs (+{}); threads {:?}", seen.len(), seen.len()-base, (0..4).map(|t| cpu.threads[t].regs.pc).collect::<Vec<_>>());
    Ok(())
}
