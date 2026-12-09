//! Dump per-thread timer/trigger registers after N instructions.
//! Usage: dumpregs <flash.BIN> <max_instr>
use metaemu_core::cpu::StopReason;

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() != 3 { anyhow::bail!("usage: dumpregs <flash.BIN> <max_instr>"); }
    let max: u64 = a[2].parse()?;
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    while cpu.instruction_count < max {
        match cpu.step()? {
            StopReason::None | StopReason::Halt => {}
            other => { println!("stop: {:?} {:?}", other, cpu.last_fault); break; }
        }
    }
    for (i, t) in cpu.threads.iter().enumerate() {
        let r = &t.regs;
        println!("T{} run={} halt={} istat={} waiting={} pc={:08x} A1GbP={:08x} A0StP={:08x}",
            i, t.running, t.halted, r.istat, r.waiting, r.pc, r.a1[0], r.a0[0]);
        println!("   TXTIMER(ct4)={:08x} TXTIMERI(ct13)={:08x}", r.ct[4], r.ct[13]);
        println!("   TXSTAT(tr0)={:08x} TXMASK(tr1)={:08x} TXSTATI(tr2)={:08x} TXMASKI(tr3)={:08x}",
            r.tr[0], r.tr[1], r.tr[2], r.tr[3]);
    }
    Ok(())
}