//! Trace T0/T2 PCs inside the inter-thread channel setup (0x80033f44..0x800340cc)
//! and the KICK MMIO, from insn START for N insns.
//! Usage: kickwait <flash.BIN> <start_insn> <n>
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let start: u64 = a[2].parse()?; let n: u64 = a[3].parse()?;
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1])?;
    while cpu.instruction_count < start { if cpu.step().is_err() { break; } }
    let mut last = [0u32; 4]; let mut cnt = 0; let mut go = false;
    while cpu.instruction_count < start + n {
        let t = cpu.active_thread as usize;
        let pc = cpu.threads[t].regs.pc; if t == 2 && pc == 0x80034084 { go = true; }
        if t == 2 && go && pc != last[t] && cnt < 3000 {
            println!("{} T{} {:#x}", cpu.instruction_count, t, pc); cnt += 1;
        }
        last[t] = pc;
        if cpu.step().is_err() { break; }
    }
    Ok(())
}
