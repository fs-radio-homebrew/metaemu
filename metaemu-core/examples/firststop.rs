//! Run like metaemu-ui (stop at the first non-None StopReason or error).
//! Usage: firststop <flash.BIN> <max_insns>
use metaemu_core::cpu::StopReason;
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let max: u64 = a[2].parse()?;
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    while cpu.instruction_count < max {
        match cpu.step() {
            Ok(StopReason::None) => {}
            Ok(r) => { println!("stop {:?} at insn {} T{} pc={:08x}", r, cpu.instruction_count, cpu.active_thread, cpu.active_regs_ref().pc); return Ok(()); }
            Err(e) => { println!("error {} at insn {}", e, cpu.instruction_count); return Ok(()); }
        }
    }
    println!("no stop up to {} emulated_us={}", max, cpu.emulated_us());
    Ok(())
}
