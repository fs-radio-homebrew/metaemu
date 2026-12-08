//! Profile where 0037 spends instructions and what MMIO/CT registers it touches.
use metaemu_core::cpu::StopReason;
use std::collections::BTreeMap;

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 {
        anyhow::bail!("usage: trace0037 <flash.BIN> <max_instr> [trace_mmio]");
    }
    let max: u64 = a[2].parse()?;
    let trace_mmio = a.get(3).map(|s| s == "1" || s == "true").unwrap_or(false);
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;

    let mut pc_counts: BTreeMap<u32, u64> = BTreeMap::new();
    let mut late_b0_counts: BTreeMap<u32, u64> = BTreeMap::new();
    let mut reg_counts: BTreeMap<u32, u64> = BTreeMap::new();
    let mut mmio_counts: BTreeMap<(bool, u32), u64> = BTreeMap::new();

    while cpu.instruction_count < max {
        let pc = cpu.active_regs().pc;
        *pc_counts.entry(pc).or_insert(0) += 1;
        if cpu.instruction_count > 1000000 && pc >= 0xB0000000 && pc < 0xB0600000 {
            *late_b0_counts.entry(pc).or_insert(0) += 1;
        }
        match cpu.step()? {
            StopReason::None | StopReason::Halt => {}
            other => {
                println!("stop: {:?} {:?} at ic={}", other, cpu.last_fault, cpu.instruction_count);
                break;
            }
        }
    }

    println!("=== Top 50 PCs (0x80000000..0x80040000) ===");
    let mut rom_pcs: Vec<_> = pc_counts.iter().filter(|(pc, _)| **pc >= 0x80000000 && **pc < 0x80040000).collect();
    rom_pcs.sort_by_key(|(_, c)| std::cmp::Reverse(**c));
    for (pc, c) in rom_pcs.iter().take(50) {
        println!("  {:08x}: {} insns", pc, c);
    }

    println!("=== All TBI PCs ===");
    for (pc, c) in pc_counts.iter().filter(|(pc, _)| **pc >= 0x80021000 && **pc < 0x80022000) {
        println!("  {:08x}: {} insns", pc, c);
    }

    println!("=== Late B0 PCs (ic > 1M) ===");
    for (pc, c) in late_b0_counts.iter() {
        println!("  {:08x}: {} insns", pc, c);
    }
    if late_b0_counts.is_empty() {
        println!("=== Early B0 PCs (>= 0xB0370000) ===");
        let mut pcs: Vec<_> = pc_counts.iter().filter(|(pc, _)| **pc >= 0xB0370000 && **pc < 0xB0600000).collect();
        pcs.sort_by_key(|(pc, _)| **pc);
        for (pc, c) in pcs.iter() {
            println!("  {:08x}: {} insns", pc, c);
        }
    }

    println!("=== Top 50 Non-TBI PCs ===");
    let mut pcs: Vec<_> = pc_counts.iter().filter(|(pc, _)| (**pc < 0x80022000 || **pc >= 0x80023000)).collect();
    pcs.sort_by_key(|(_, c)| std::cmp::Reverse(**c));
    for (pc, c) in pcs.iter().take(50) {
        println!("  {:08x}: {} insns", pc, c);
    }

    println!("=== B0xxxxxx PCs hit ===");
    for (pc, c) in pc_counts.iter().filter(|(pc, _)| **pc >= 0xB0000000) {
        println!("  {:08x}: {} insns", pc, c);
    }

    println!("=== Threads ===");
    for (i, t) in cpu.threads.iter().enumerate() {
        let r = &t.regs;
        println!(
            "T{} run={} istat={} waiting={} pc={:08x} A0StP={:08x} A1GbP={:08x} TXTIMER={:08x} TXTIMERI={:08x} TXSTATI={:08x} TXMASKI={:08x}",
            i, t.running, r.istat, r.waiting, r.pc, r.a0[0], r.a1[0], r.ct[4], r.ct[13], r.tr[2], r.tr[3]
        );
        if t.running && r.a0[0] >= 0xB0000000 {
            print!("   stack[{:#x}]: ", r.a0[0]);
            for off in (0..64).step_by(4) {
                let v = cpu.memory.read32(r.a0[0].wrapping_add(off)).unwrap_or(0);
                print!("+{:02x}={:08x} ", off, v);
            }
            println!();
        }
    }
    Ok(())
}