//! Print first-seen PCs (function entry candidates) in a window, mapped via names.csv.
//! usage: fnorder <flash> <from_insn> <to_insn> <names.csv> [base]
use std::collections::{HashMap, HashSet};
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let (from, to): (u64, u64) = (a[2].parse()?, a[3].parse()?);
    let mut names: HashMap<u32, String> = HashMap::new();
    for l in std::fs::read_to_string(&a[4])?.lines() {
        let f: Vec<&str> = l.splitn(4, ',').collect();
        if f.len() > 2 { if let Ok(v) = u32::from_str_radix(f[1].trim_start_matches("0x"), 16) { names.insert(v, f[2].to_string()); } }
    }
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let mut seen = HashSet::new();
    while cpu.instruction_count < to {
        let t = cpu.active_thread as usize;
        let pc = cpu.threads[t].regs.pc;
        if cpu.instruction_count >= from && seen.insert(pc) {
            if let Some(n) = names.get(&pc) { println!("{:>10} T{} {:08x} {}", cpu.instruction_count, t, pc, n); }
        }
        cpu.step()?;
    }
    Ok(())
}
