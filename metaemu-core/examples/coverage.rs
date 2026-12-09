//! Report which 4 KiB code pages in a VA window were executed.
//! Usage: coverage <flash.BIN> <max_instr> <lo_hex> <hi_hex>
use metaemu_core::cpu::StopReason;
use std::collections::BTreeSet;

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() != 5 { anyhow::bail!("usage: coverage <flash.BIN> <max_instr> <lo_hex> <hi_hex>"); }
    let max: u64 = a[2].parse()?;
    let lo = u32::from_str_radix(&a[3], 16)?;
    let hi = u32::from_str_radix(&a[4], 16)?;
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let mut pages: BTreeSet<u32> = BTreeSet::new();
    while cpu.instruction_count < max {
        let pc = cpu.active_regs_ref().pc;
        if pc >= lo && pc < hi { pages.insert(pc & !0xFFF); }
        match cpu.step()? {
            StopReason::None | StopReason::Halt => {}
            other => { println!("stop: {:?}", other); break; }
        }
    }
    println!("=== executed 4K pages in [{:08x},{:08x}) ===", lo, hi);
    for p in &pages { println!("  {:08x}", p); }
    println!("({} pages)", pages.len());
    Ok(())
}
