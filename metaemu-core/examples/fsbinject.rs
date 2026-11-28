//! Inject an FSB frame on a channel and watch whether the boot progresses.
//! Usage: fsbinject <flash.BIN> <ch> <irq> <word0,word1,...> [rounds]
//!
//! The channel/IRQ mapping (class-20 port -> IRQ 37, class-43 -> IRQ 38) and the
//! frame contents are not yet known; this tool is for experimenting with them.
use std::collections::HashSet;
use metaemu_core::cpu::StopReason;

fn settle(cpu: &mut metaemu_core::MetaCpu, insns: u64, seen: &mut HashSet<u32>) -> anyhow::Result<()> {
    let tgt = cpu.instruction_count + insns;
    while cpu.instruction_count < tgt {
        let t = cpu.active_thread as usize;
        seen.insert(cpu.threads[t].regs.pc);
        if let StopReason::InvalidInstruction(_) | StopReason::Exception(_) = cpu.step()? {
            println!("  stop: {:?}", cpu.last_fault); break;
        }
    }
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 5 { anyhow::bail!("usage: fsbinject <flash.BIN> <ch> <irq> <w0,w1,...> [rounds]"); }
    let ch: usize = a[2].parse()?;
    let irq: u32 = a[3].parse()?;
    let words: Vec<u32> = a[4].split(',')
        .map(|s| u32::from_str_radix(s.trim().trim_start_matches("0x"), 16))
        .collect::<Result<_, _>>()?;
    let rounds: u32 = a.get(5).map(|s| s.parse()).transpose()?.unwrap_or(20);

    let mut cpu = metaemu_core::loader::create_cpu_from_flash(&a[1])?;
    let fsb = cpu.fsb.clone().ok_or_else(|| anyhow::anyhow!("no FSB engine"))?;

    let mut seen = HashSet::new();
    settle(&mut cpu, 2_000_000, &mut seen)?;
    println!("after settle: {} PCs", seen.len());

    for r in 0..rounds {
        let before = seen.len();
        fsb.lock().unwrap().inject(ch, irq, &words);
        settle(&mut cpu, 500_000, &mut seen)?;
        let left = fsb.lock().unwrap().pending();
        println!("round {:>2}: total PCs {} (+{}), channels still pending: {:?}",
            r, seen.len(), seen.len() - before, left);
    }
    Ok(())
}
