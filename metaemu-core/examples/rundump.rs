//! Boot the flash image for N instructions, then dump a VA range.
//! Usage: rundump <flash.BIN> <max_instr> <va hex> <len hex> <out.bin>
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() != 6 { anyhow::bail!("usage: rundump <flash.BIN> <max_instr> <va hex> <len hex> <out.bin>"); }
    let n: u64 = a[2].parse()?;
    let va = u32::from_str_radix(a[3].trim_start_matches("0x"), 16)?;
    let len = u32::from_str_radix(a[4].trim_start_matches("0x"), 16)?;
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    for _ in 0..n { if cpu.step().is_err() { break; } }
    eprintln!("ran {} instr", cpu.instruction_count);
    let out: Vec<u8> = (0..len).map(|i| cpu.memory.read8(va.wrapping_add(i)).unwrap_or(0)).collect();
    std::fs::write(&a[5], out)?;
    Ok(())
}
