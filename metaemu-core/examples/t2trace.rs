//! Trace T2's PC flow (unique PCs in order) until it reaches a target or N insns.
//! Usage: t2trace <flash.BIN> <max_insns> [target_pc]
use metaemu_core::cpu::StopReason;
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 { anyhow::bail!("usage: t2trace <flash.BIN> <max_insns> [target_pc]"); }
    let max: u64 = a[2].parse()?;
    let target: Option<u32> = a.get(3).map(|s| u32::from_str_radix(s.trim_start_matches("0x"),16)).transpose()?;
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let tgt = cpu.instruction_count + max;
    let mut last_t = usize::MAX;
    let mut last_pc = 0u32;
    let mut n = 0;
    while cpu.instruction_count < tgt {
        let t = cpu.active_thread as usize;
        let pc = cpu.threads[t].regs.pc;
        if t == 2 && pc != last_pc {
            if n < 4000 { println!("T2 {:#x}", pc); }
            n += 1;
            if Some(pc) == target { println!("REACHED target {:#x} at insn {}", pc, cpu.instruction_count); return Ok(()); }
            last_pc = pc;
        }
        last_t = t;
        if let StopReason::InvalidInstruction(_) | StopReason::Exception(_) = cpu.step()? { println!("stop {:?}", cpu.last_fault); break; }
    }
    let _ = last_t;
    println!("done: {} unique T2 PCs, insn {}", n, cpu.instruction_count);
    Ok(())
}
