//! Dump every executed PC (all threads) to a text file, one hex per line.
//! Usage: pcset <flash.BIN> <max_instr> <out.txt>
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let max: u64 = a[2].parse()?;
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let mut seen = std::collections::HashSet::<u32>::new();
    while cpu.instruction_count < max {
        seen.insert(cpu.threads[cpu.active_thread as usize].regs.pc);
        if cpu.step().is_err() { break; }
    }
    let mut v: Vec<_> = seen.into_iter().collect(); v.sort();
    let s: String = v.iter().map(|p| format!("{:08x}\n", p)).collect();
    std::fs::write(&a[3], s)?;
    Ok(())
}
