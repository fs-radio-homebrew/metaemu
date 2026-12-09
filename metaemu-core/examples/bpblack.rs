//! Set breakpoints, optionally blackbox-unblock after settle, report hits.
//! Usage: bpblack <flash.BIN> <max_insns> <addr,...>
use metaemu_core::cpu::StopReason;
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 4 { anyhow::bail!("usage: bpblack <flash.BIN> <max_insns> <addr,...>"); }
    let max: u64 = a[2].parse()?;
    let addrs: Vec<u32> = a[3].split(',').map(|s| u32::from_str_radix(s.trim().trim_start_matches("0x"),16)).collect::<Result<_,_>>()?;
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    for &ad in &addrs { cpu.add_breakpoint(ad); }
    // settle then blackbox
    let tgt = cpu.instruction_count + 2_000_000;
    while cpu.instruction_count < tgt {
        if let StopReason::InvalidInstruction(_) | StopReason::Exception(_) = cpu.step()? { break; }
    }
    cpu.blackbox_unblock();
    println!("[BLACKBOX] after settle, insn {}", cpu.instruction_count);
    let tgt = cpu.instruction_count + max;
    while cpu.instruction_count < tgt {
        match cpu.step()? {
            StopReason::Breakpoint => {
                let t = cpu.active_thread; let pc = cpu.threads[t as usize].regs.pc;
                println!("HIT on T{} at {:#x} (insn {})", t, pc, cpu.instruction_count);
                for &ad in &addrs { println!("  bp {:#x}: hits={}", ad, cpu.breakpoints.get(&ad).map(|b|b.hit_count).unwrap_or(0)); }
                return Ok(());
            }
            StopReason::InvalidInstruction(_) | StopReason::Exception(_) => { println!("stop {:?}", cpu.last_fault); return Ok(()); }
            _ => {}
        }
    }
    println!("no hit in {} insns", max);
    Ok(())
}
