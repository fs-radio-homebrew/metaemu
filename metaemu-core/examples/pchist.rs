//! Histogram of <thread>'s PCs in [start, start+n) instructions (top 40).
//! Usage: pchist <flash.BIN> <start_insn> <n> <thread>
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let start: u64 = a[2].parse()?; let n: u64 = a[3].parse()?; let th: usize = a[4].parse()?;
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    while cpu.instruction_count < start { if cpu.step().is_err() { break; } }
    let mut h = std::collections::HashMap::<u32, u64>::new();
    while cpu.instruction_count < start + n {
        let t = cpu.active_thread as usize;
        if t == th { *h.entry(cpu.threads[t].regs.pc).or_default() += 1; }
        if cpu.step().is_err() { break; }
    }
    let mut v: Vec<_> = h.into_iter().collect(); v.sort_by(|a, b| b.1.cmp(&a.1));
    println!("{} distinct PCs", v.len());
    for (pc, c) in v.iter().take(40) { println!("{:08x} {}", pc, c); }
    let mut app: Vec<_> = v.iter().filter(|(pc, _)| *pc >= 0xB000_0000).collect(); app.sort();
    println!("app PCs: {}", app.len());
    for (pc, c) in app.iter().take(400) { print!("{:08x}:{} ", pc, c); }
    println!();
    Ok(())
}
