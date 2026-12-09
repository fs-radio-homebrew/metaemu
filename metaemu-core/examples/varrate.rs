//! Sample a 32-bit var vs TXTIMER: varrate <flash> <addr> <insns> <every>
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let addr = u32::from_str_radix(&a[2], 16)?; let n: u64 = a[3].parse()?; let ev: u64 = a[4].parse()?;
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    for i in 0..n { if i % ev == 0 { println!("i={i} us={} var={}", cpu.threads[0].regs.ct[4], cpu.memory.read32(addr).unwrap_or(0)); } cpu.step()?; }
    Ok(())
}
