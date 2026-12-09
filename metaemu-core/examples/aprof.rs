//! Full-LLE run with per-function profile (names.csv) and MMIO summary.
//! usage: METAEMU_PROFILE=1 aprof <flash> <names.csv> [insns]
use std::collections::BTreeMap;
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let n: u64 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(30_000_000);
    let mut names: BTreeMap<u32, String> = BTreeMap::new();
    for l in std::fs::read_to_string(&a[2])?.lines() {
        let f: Vec<&str> = l.split(',').collect();
        if f.len() > 2 { if let Ok(v) = u32::from_str_radix(f[1].trim_start_matches("0x"), 16) { names.insert(v, f[2].to_string()); } }
    }
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    for _ in 0..n { if let Err(e) = cpu.step() { println!("err {e}"); break; } }
    let mut by: BTreeMap<String, u64> = BTreeMap::new();
    for ((_, pc), c) in cpu.profile.as_ref().unwrap() {
        let nm = names.range(..=*pc).next_back().map(|(b, s)| if pc - b < 0x1000 { s.clone() } else { format!("{pc:08x}") }).unwrap_or(format!("{pc:08x}"));
        *by.entry(nm).or_insert(0) += c;
    }
    let mut v: Vec<_> = by.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1));
    for (k, c) in v.iter().take(25) { println!("{c:>10} {k}"); }
    let mut m: Vec<_> = cpu.mmio_seen.iter().copied().collect(); m.sort();
    println!("unmapped MMIO: {:08x?}", m);
    Ok(())
}
