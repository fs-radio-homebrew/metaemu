//! Run to insn A then single-step printing pc, insn word, D1RtP, A0StP, istat.
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let from: u64 = a[2].parse()?; let cnt: u64 = a[3].parse()?;
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    for _ in 0..from { cpu.step()?; }
    for i in 0..cnt {
        let t = cpu.active_thread as usize; let r = &cpu.threads[t].regs;
        let w = cpu.memory.read32(r.pc).unwrap_or(0);
        println!("{} T{} pc={:08x} w={:08x} D1RtP={:08x} D0FrT={:08x} sp={:08x} istat={} [e001b0e4]={:08x}", from + i, t, r.pc, w, r.d1[4], r.d0[4], r.a0[0], r.istat, cpu.memory.read32(0xe001b0e4).unwrap_or(0));
        cpu.step()?;
    }
    Ok(())
}
