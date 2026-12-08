//! Boot N instructions then dump a memory range.
//! Usage: boota <flash.BIN> <max_instr> <va hex> <len hex>
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let max: u64 = a[2].parse()?;
    let va = u32::from_str_radix(a[3].trim_start_matches("0x"), 16)?;
    let len = u32::from_str_radix(a[4].trim_start_matches("0x"), 16)?;
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let mut n = 0u64;
    while n < max {
        if let Ok(r) = cpu.step() {
            if r != metaemu_core::StopReason::None { break; }
        } else { break; }
        n += 1;
    }
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len {
        out.push(cpu.memory.read8(va.wrapping_add(i)).unwrap_or(0));
    }
    let nz = out.iter().filter(|&&b| b != 0).count();
    println!("after {} insns: {:#x}..{:#x}: {} non-zero bytes", n, va, va + len, nz);
    for (i, chunk) in out.chunks(16).enumerate() {
        if chunk.iter().any(|&b| b != 0) {
            print!("  {:#010x}:", va + (i * 16) as u32);
            for b in chunk { print!(" {:02x}", b); }
            println!();
        }
    }
    Ok(())
}
