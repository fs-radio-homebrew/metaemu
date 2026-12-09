//! Dump a VA range of the RAM image built by the flash loader.
//! Usage: cargo run --release -p metaemu-core --example dumpmem -- <flash.BIN> <va hex> <len hex> <out.bin>
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() != 5 {
        anyhow::bail!("usage: dumpmem <flash.BIN> <va hex> <len hex> <out.bin>");
    }
    let va = u32::from_str_radix(a[2].trim_start_matches("0x"), 16)?;
    let len = u32::from_str_radix(a[3].trim_start_matches("0x"), 16)?;
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len {
        out.push(cpu.memory.read8(va.wrapping_add(i)).unwrap_or(0));
    }
    std::fs::write(&a[4], out)?;
    Ok(())
}
