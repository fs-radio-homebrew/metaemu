//! Run the full-LLE boot until PC == target (hit #N) and dump regs.
//! usage: bootregs <flash> [target_hex] [hit_count]
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let target = a.get(2).map(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap()).unwrap_or(0xE000_0000);
    let hits: u32 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(1);
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let mut n = 0;
    let lim: u64 = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(50_000_000);
    for _ in 0..lim {
        let t = cpu.active_thread as usize;
        if cpu.threads[t].regs.pc == target { n += 1; if n >= hits { break; } }
        cpu.step()?;
    }
    let t = cpu.active_thread as usize;
    let r = &cpu.threads[t].regs;
    println!("T{} pc={:08x} pcx={:08x} istat={} hits={}", t, r.pc, r.pcx, r.istat, n);
    for i in 0..8 { println!("D0.{i}={:08x} D1.{i}={:08x}", r.d0[i], r.d1[i]); }
    println!("TR={:08x?}", r.tr);
    if let Ok(d) = std::env::var("DUMP") { for spec in d.split(',') {
        let mut it = spec.split(':'); let a = u32::from_str_radix(it.next().unwrap().trim_start_matches("0x"), 16)?; let n = it.next().map(|v| v.parse().unwrap()).unwrap_or(16u32);
        for i in 0..n { if i % 8 == 0 { print!("\n{:08x}:", a + i*4); } print!(" {:08x}", cpu.memory.read32(a + i*4).unwrap_or(0xdeadbeef)); } println!();
    } }
    Ok(())
}
