//! Dump the FSB channel engine registers and the surrounding RAM after the
//! kernel settles, to see what frame/stream a blocked task is waiting for.
//! Usage: fsbdump <flash.BIN> [insns]

use std::collections::HashSet;
use metaemu_core::cpu::StopReason;
use metaemu_core::Peripheral;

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

fn hex(v: u32) -> String { format!("{:#010x}", v) }

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 2 { anyhow::bail!("usage: fsbdump <flash.BIN> [insns]"); }
    let insns: u64 = a.get(2).map(|s| s.parse()).transpose()?.unwrap_or(2_000_000);

    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let fsb = cpu.fsb.clone().ok_or_else(|| anyhow::anyhow!("no FSB engine"))?;
    let mut seen = HashSet::new();
    settle(&mut cpu, insns, &mut seen)?;
    println!("after {} insns: {} PCs, threads at PCs {:?}", insns, seen.len(),
        (0..4).map(|t| cpu.threads[t].regs.pc).collect::<Vec<_>>());

    println!("\n== FSB channel registers (engine) ==");
    let mut e = fsb.lock().unwrap();
    for ch in 0..4 {
        let mut row = Vec::new();
        for reg in 0..5 {
            let addr = 0x0200_1000 + (ch * 0x20) as u32 + reg * 4;
            row.push(format!("+{:#04x}={}", reg * 4, hex(e.read32(addr).unwrap())));
        }
        println!("ch{}: {}", ch, row.join("  "));
    }
    println!("pending channels: {:?}", e.pending_dma());
    drop(e);

    // Dump the class-20/43 port register windows and the engine neighbourhood.
    for (name, base) in [("engine", 0x0200_1000u32), ("port20", 0x0201_7000), ("port43", 0x0201_9000)] {
        println!("\n== RAM {name} @ {} ==", hex(base));
        for r in (0..0x40).step_by(16) {
            let mut row = Vec::new();
            for c in 0..4 {
                let v = cpu.memory.read32(base + r as u32 + c as u32 * 4).unwrap_or(0);
                row.push(hex(v));
            }
            println!("  +{:#04x}: {}", r, row.join(" "));
        }
    }

    // Dump the kernel data/bss region where FSB contexts and rings live.
    println!("\n== RAM 0xB05B6A00 (device table) ==");
    for r in (0..0x80).step_by(16) {
        let mut row = Vec::new();
        for c in 0..4 {
            let v = cpu.memory.read32(0xB05B6A00 + r as u32 + c as u32 * 4).unwrap_or(0);
            row.push(hex(v));
        }
        println!("  +{:#04x}: {}", r, row.join(" "));
    }
    Ok(())
}