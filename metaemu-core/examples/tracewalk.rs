//! Log every PC in the timer-walk range 0x80021e68..0x80022000 until cap.
//! Usage: tracewalk <flash.BIN> <max_instr>
use metaemu_core::cpu::StopReason;

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 {
        anyhow::bail!("usage: tracewalk <flash.BIN> <max_instr>");
    }
    let max: u64 = a[2].parse()?;
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let mut seen: Vec<(u64, u8, u32)> = Vec::new();
    let cap: usize = 80;
    let mut consec_same = 0u64;
    let mut last_pc: Option<u32> = None;
    while cpu.instruction_count < max && seen.len() < cap {
        let t = cpu.active_thread;
        let pc = cpu.active_regs_ref().pc;
        if pc >= 0x80021e68 && pc < 0x80022000 {
            if last_pc == Some(pc) { consec_same += 1; } else { consec_same = 1; last_pc = Some(pc); }
            seen.push((cpu.instruction_count, t, pc));
        } else {
            last_pc = None; consec_same = 0;
        }
        match cpu.step()? {
            StopReason::None | StopReason::Halt => {}
            other => {
                println!("stop: {:?} {:?} at ic={}", other, cpu.last_fault, cpu.instruction_count);
                break;
            }
        }
    }
    println!("walk pc samples ({}):", seen.len());
    for (ic, th, pc) in &seen {
        println!("ic={} T{} pc={:08x}", ic, th, pc);
    }
    if consec_same > 5 {
        println!("NOTE: last {} consecutive instructions all at pc={:08x} (tight spin)", consec_same, last_pc.unwrap_or(0));
    }
    Ok(())
}
