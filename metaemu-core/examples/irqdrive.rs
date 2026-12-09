//! Drive one IRQ periodically and watch whether boot keeps progressing.
//! Usage: irqdrive <flash.BIN> <irq> [period_insns] [rounds]
use std::collections::HashSet;
use metaemu_core::cpu::StopReason;

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let flash = a.get(1).ok_or_else(|| anyhow::anyhow!("usage: irqdrive <flash.BIN> <irq> [period] [rounds]"))?;
    let irq: u32 = a.get(2).map(|s| s.parse()).transpose()?.unwrap_or(37);
    let period: u64 = a.get(3).map(|s| s.parse()).transpose()?.unwrap_or(500_000);
    let rounds: u32 = a.get(4).map(|s| s.parse()).transpose()?.unwrap_or(40);

    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(flash, None)?;
    let mut seen: HashSet<u32> = HashSet::new();
    // settle
    let tgt = cpu.instruction_count + 2_000_000;
    while cpu.instruction_count < tgt { let t = cpu.active_thread as usize; seen.insert(cpu.threads[t].regs.pc); cpu.step()?; }
    println!("after settle: {} PCs", seen.len());

    for r in 0..rounds {
        cpu.irq_controller.lock().unwrap().trigger(irq);
        let before = seen.len();
        let tgt = cpu.instruction_count + period;
        while cpu.instruction_count < tgt {
            let t = cpu.active_thread as usize;
            seen.insert(cpu.threads[t].regs.pc);
            if let StopReason::InvalidInstruction(_) | StopReason::Exception(_) = cpu.step()? {
                println!("  stop: {:?}", cpu.last_fault); return Ok(());
            }
        }
        cpu.irq_controller.lock().unwrap().set_level(irq, false);
        println!("round {:>2}: total PCs {} (+{})", r, seen.len(), seen.len() - before);
    }
    Ok(())
}
