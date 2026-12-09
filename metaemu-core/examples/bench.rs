//! Headless interpreter throughput. Usage: bench <flash.BIN> <instr>
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let n: u64 = a[2].parse()?;
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let t = std::time::Instant::now();
    let mut last = t;
    while cpu.instruction_count < n {
        cpu.step()?;
        if cpu.instruction_count % 5_000_000 == 0 {
            let dt = last.elapsed().as_secs_f64(); last = std::time::Instant::now();
            eprintln!("@{:>10} {:.2} MIPS  emu={}us idle={}us", cpu.instruction_count, 5.0/dt, cpu.emulated_us(), cpu.idle_us);
        }
    }
    let s = t.elapsed().as_secs_f64();
    println!("{} instr in {:.2}s = {:.2} MIPS", n, s, n as f64 / s / 1e6);
    Ok(())
}
