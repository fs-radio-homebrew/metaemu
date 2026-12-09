//! Probe which external IRQ unblocks the core.
//!
//! Runs the flash boot, lets MEOS settle, then pulses one IRQ at a time at a
//! fixed simulated-time spacing and reports whether new code (PCs not seen while
//! idle) starts executing after each pulse.
//!
//! Usage: irqprobe <flash.BIN> [irq,irq,...]   (default: 5,33,34,77,9,37,38,81)
use std::collections::HashSet;
use metaemu_core::cpu::StopReason;

fn run(cpu: &mut metaemu_core::MetaCpu, insns: u64) -> anyhow::Result<HashSet<u32>> {
    let mut pcs = HashSet::new();
    let target = cpu.instruction_count + insns;
    while cpu.instruction_count < target {
        let t = cpu.active_thread as usize;
        pcs.insert(cpu.threads[t].regs.pc);
        if let StopReason::InvalidInstruction(_) | StopReason::Exception(_) = cpu.step()? {
            println!("  stop: {:?}", cpu.last_fault);
            break;
        }
    }
    Ok(pcs)
}

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let flash = a.get(1).ok_or_else(|| anyhow::anyhow!("usage: irqprobe <flash.BIN> [irq,...]"))?;
    let irqs: Vec<u32> = a.get(2).map(|s| s.split(',').filter_map(|x| x.parse().ok()).collect())
        .unwrap_or_else(|| vec![5, 33, 34, 77, 9, 37, 38, 81]);

    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(flash, None)?;

    // Let the kernel reach its idle state.
    let baseline = run(&mut cpu, 2_000_000)?;
    println!("baseline idle PCs: {}", baseline.len());

    for &irq in &irqs {
        // A few seconds of simulated time between pulses (idle skip jumps the
        // timebase; in instructions this stays small, so use an instruction gap).
        let before = cpu.instruction_count;
        cpu.irq_controller.lock().unwrap().trigger(irq);
        let after = run(&mut cpu, 3_000_000)?;
        let new: Vec<u32> = after.difference(&baseline).copied().collect();
        // Release the level so it does not latch forever.
        cpu.irq_controller.lock().unwrap().set_level(irq, false);
        println!(
            "IRQ {:>3}: {} new PCs after pulse (ran {} insns){}",
            irq, new.len(), cpu.instruction_count - before,
            if new.len() > 20 { "  <-- core progressed" } else { "" }
        );
        if new.len() > 20 {
            let mut v: Vec<u32> = new; v.sort();
            print!("   e.g.");
            for p in v.iter().take(12) { print!(" {p:08x}"); }
            println!();
        }
    }
    Ok(())
}
