//! Print TXTIMER/TXTIMERI/TXSTATI/TXMASKI each time PC hits target (first N hits).
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let target = u32::from_str_radix(a[2].trim_start_matches("0x"), 16)?;
    let n: u32 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(10);
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let mut hits = 0;
    for i in 0..100_000_000u64 {
        let t = cpu.active_thread as usize;
        let r = &cpu.threads[t].regs;
        if r.pc == target {
            println!("i={i} T{t} pc={:08x} pcx={:08x} waiting={} TXTIMER={:08x} TXTIMERI={:08x} STATI={:x} MASKI={:x} istat={} D0Ar2={:08x} D0Ar6={:08x} D1Ar5={:08x} idle_us={}", r.pc, r.pcx, r.waiting, r.ct[4], r.ct[13], r.tr[2], r.tr[3], r.istat, r.d0[3], r.d0[1], r.d1[1], cpu.idle_us);
            hits += 1; if hits >= n { break; }
        }
        cpu.step()?;
    }
    Ok(())
}
