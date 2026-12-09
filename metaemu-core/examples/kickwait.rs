//! Trace T0/T2 PCs inside the inter-thread channel setup (0x80033f44..0x800340cc)
//! and the KICK MMIO, from insn START for N insns.
//! Usage: kickwait <flash.BIN> <start_insn> <n> [trigger_pc hex] [thread] [max_pcs]
//! Prints the PC flow of <thread> once it reaches <trigger_pc>.
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let start: u64 = a[2].parse()?; let n: u64 = a[3].parse()?;
    let trig = u32::from_str_radix(a.get(4).map(|s| s.as_str()).unwrap_or("80034084"), 16)?;
    let trig_t: usize = a.get(5).map(|s| s.parse()).transpose()?.unwrap_or(2);
    let maxp: usize = a.get(6).map(|s| s.parse()).transpose()?.unwrap_or(3000);
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    while cpu.instruction_count < start { if cpu.step().is_err() { break; } }
    let mut last = [0u32; 4]; let mut cnt = 0; let mut go = false;
    while cpu.instruction_count < start + n {
        let t = cpu.active_thread as usize;
        let pc = cpu.threads[t].regs.pc; if t == trig_t && pc == trig { go = true; }
        if t == trig_t && go && pc != last[t] && cnt < maxp {
            println!("{} T{} {:#x}", cpu.instruction_count, t, pc); cnt += 1;
        }
        last[t] = pc;
        if cpu.step().is_err() { break; }
    }
    Ok(())
}
