//! Boot and report progress: last instruction count at which a new PC was
//! executed, plus per-thread hot PCs in the final window.
//! Usage: progress <flash.BIN> <max_instr> [window]
use std::collections::{HashMap, HashSet};
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let max: u64 = a[2].parse()?;
    let win: u64 = a.get(3).map(|s| s.parse()).transpose()?.unwrap_or(2_000_000);
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let mut seen: HashSet<u32> = HashSet::new();
    let mut last_new = (0u64, 0u32, 0usize);
    let mut hot: Vec<HashMap<u32, u64>> = vec![HashMap::new(); 4];
    let mut marks = Vec::new();
    while cpu.instruction_count < max {
        let t = cpu.active_thread as usize;
        let pc = cpu.threads[t].regs.pc;
        if seen.insert(pc) { last_new = (cpu.instruction_count, pc, t); }
        if cpu.instruction_count + win >= max { *hot[t].entry(pc).or_default() += 1; }
        if cpu.instruction_count % 10_000_000 == 0 { marks.push((cpu.instruction_count, seen.len())); }
        if let Err(e) = cpu.step() { eprintln!("stop: {e:?} at T{t} pc={pc:08x}"); break; }
    }
    for (i, n) in marks { println!("@{:>11} unique PCs {}", i, n); }
    println!("instr={} unique={} last new PC {:08x} (T{}) at instr {}", cpu.instruction_count, seen.len(), last_new.1, last_new.2, last_new.0);
    for (t, h) in hot.iter().enumerate() {
        if h.is_empty() { continue; }
        let mut v: Vec<_> = h.iter().collect(); v.sort_by(|a, b| b.1.cmp(a.1));
        println!("T{t}: pc={:08x} hot: {}", cpu.threads[t].regs.pc, v.iter().take(8).map(|(p, c)| format!("{:08x}x{}", p, c)).collect::<Vec<_>>().join(" "));
    }
    Ok(())
}
