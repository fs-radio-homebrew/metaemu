//! Count how often each PC in a window executes (coverage of B0 code).
//! Usage: countpc <flash.BIN> <max_instr> <lo_hex> <hi_hex>
use metaemu_core::cpu::StopReason;
use std::collections::BTreeMap;

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 5 {
        anyhow::bail!("usage: countpc <flash.BIN> <max_instr> <lo_hex> <hi_hex>");
    }
    let max: u64 = a[2].parse()?;
    let lo = u32::from_str_radix(a[3].trim_start_matches("0x"), 16)?;
    let hi = u32::from_str_radix(a[4].trim_start_matches("0x"), 16)?;
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let mut counts: BTreeMap<u32, u64> = BTreeMap::new();
    while cpu.instruction_count < max {
        let pc = cpu.active_regs_ref().pc;
        if pc >= lo && pc < hi {
            *counts.entry(pc).or_insert(0) += 1;
        }
        match cpu.step()? {
            StopReason::None | StopReason::Halt => {}
            other => {
                println!("stop: {:?} {:?} at ic={}", other, cpu.last_fault, cpu.instruction_count);
                break;
            }
        }
    }
    let mut v: Vec<_> = counts.into_iter().collect();
    v.sort_by_key(|(pc, _)| *pc);
    for (pc, c) in v {
        println!("{:08x} {}", pc, c);
    }
    Ok(())
}
