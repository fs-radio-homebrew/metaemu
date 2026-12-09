//! Print function-transition flow (names.csv) of the full-LLE boot.
//! usage: aflow <flash> <names.csv> [insns] [skip_prefixes,comma]
use std::collections::BTreeMap;
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let n: u64 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(5_000_000);
    let skip: Vec<String> = a.get(4).map(|s| s.split(',').map(|x| x.to_string()).collect()).unwrap_or_default();
    let mut names: BTreeMap<u32, String> = BTreeMap::new();
    for l in std::fs::read_to_string(&a[2])?.lines() {
        let f: Vec<&str> = l.split(',').collect();
        if f.len() > 2 { if let Ok(v) = u32::from_str_radix(f[1].trim_start_matches("0x"), 16) { names.insert(v, f[2].to_string()); } }
    }
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let mut last = String::new();
    for i in 0..n {
        let t = cpu.active_thread as usize;
        let pc = cpu.threads[t].regs.pc;
        let nm = names.range(..=pc).next_back().map(|(_, s)| s.split("__").next().unwrap().to_string()).unwrap_or_default();
        if nm != last {
            if !skip.iter().any(|p| nm.starts_with(p.as_str())) { println!("{i:>9} T{t} {pc:08x} {nm}"); }
            last = nm;
        }
        if let Err(e) = cpu.step() { println!("err {e}"); break; }
    }
    Ok(())
}
