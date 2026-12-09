//! Print TXTIMER (us) at each entry of a PC: tickper <flash> <pc> <insns>
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let pc = u32::from_str_radix(&a[2], 16)?; let n: u64 = a[3].parse()?;
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let mut last = 0u32;
    for i in 0..n { if cpu.threads[cpu.active_thread as usize].regs.pc == pc { let t = cpu.threads[0].regs.ct[4]; println!("i={i} us={t} d={}", t.wrapping_sub(last)); last = t; } cpu.step()?; }
    Ok(())
}
