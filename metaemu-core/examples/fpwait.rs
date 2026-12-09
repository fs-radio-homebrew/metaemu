//! Break when a thread's PC enters [lo,hi) and dump regs. Usage: fpwait <flash> <max> <lo_hex> <hi_hex>
use metaemu_core::cpu::StopReason;
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() != 5 { anyhow::bail!("usage: fpwait <flash> <max> <lo_hex> <hi_hex>"); }
    let max: u64 = a[2].parse()?;
    let lo = u32::from_str_radix(&a[3], 16)?;
    let hi = u32::from_str_radix(&a[4], 16)?;
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    while cpu.instruction_count < max {
        let pc = cpu.active_regs_ref().pc;
        if pc >= lo && pc < hi {
            println!("HIT pc={:08x} at insn={} T{}", pc, cpu.instruction_count, cpu.active_thread);
            for (i, t) in cpu.threads.iter().enumerate() {
                let r = &t.regs;
                println!("  T{} run={} waiting={} istat={} pc={:08x}", i, t.running, r.waiting, r.istat, r.pc);
            }
            return Ok(());
        }
        match cpu.step()? { StopReason::None | StopReason::Halt => {} other => { println!("stop {:?}", other); break; } }
    }
    println!("not reached within {} insns", max);
    Ok(())
}
