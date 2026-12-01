//! Blackbox call + continue, report if display/UI reached.
//! Usage: bbcall2 <flash.BIN> <addr> [insns]
use std::collections::HashSet;
use metaemu_core::cpu::StopReason;
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 { anyhow::bail!("usage: bbcall2 <flash.BIN> <addr> [insns]"); }
    let addr: u32 = u32::from_str_radix(a[2].trim_start_matches("0x"),16)?;
    let insns: u64 = a.get(3).map(|s| s.parse()).transpose()?.unwrap_or(5_000_000);
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1])?;
    let mut seen = HashSet::new();
    let tgt = cpu.instruction_count + 2_000_000;
    while cpu.instruction_count < tgt { let t=cpu.active_thread as usize; seen.insert(cpu.threads[t].regs.pc); if let StopReason::InvalidInstruction(_)|StopReason::Exception(_)=cpu.step()? {break;} }
    cpu.blackbox_call(2, addr);
    let tgt = cpu.instruction_count + insns;
    while cpu.instruction_count < tgt { let t=cpu.active_thread as usize; seen.insert(cpu.threads[t].regs.pc); if let StopReason::InvalidInstruction(_)|StopReason::Exception(_)=cpu.step()? {println!("stop {:?}",cpu.last_fault);break;} }
    println!("total PCs {}; threads {:?}; active T{}", seen.len(), (0..4).map(|t|cpu.threads[t].regs.pc).collect::<Vec<_>>(), cpu.active_thread);
    // check display region 0x0200xxxx / framebuffer writes
    println!("done insn {}", cpu.instruction_count);
    Ok(())
}
