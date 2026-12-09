//! Inject a signal/post into the MEOS kernel event queue to unblock a waiting
//! thread, then continue and report how far the init proceeds.
//!
//! The 0037 main init (FUN_b0375274 -> FUN_b03751b0) blocks in
//! 80021768/800214b8 waiting on kernel object +0x48 (queue 0xb0612044); the
//! init-completion callback 0xb03b72c4 only runs once that queue is posted
//! (FUN_80021844 splices the first waiter's TCB back onto the ready list and
//! the scheduler resumes it).
//!
//! This tool runs until PC first reaches `block_pc` (the SWAP that switches to
//! the scheduler), then rewinds the PC to `post_pc` (FUN_80021844) with
//! D1Ar1 = queue object and D0Ar2 = signal, so the firmware's own post path
//! performs the wake, and continues to `max`.
//!
//! Usage: injectpost <flash> <block_pc_hex> <post_pc_hex> <queue_hex> <signal_hex> <max>
//! Env:   METAEMU_INJECT_MAX  (default 8) — max injections
use metaemu_core::cpu::StopReason;

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() != 7 { anyhow::bail!("usage: injectpost <flash> <block_pc> <post_pc> <queue> <signal> <max>"); }
    let block_pc = u32::from_str_radix(&a[2], 16)?;
    let post_pc = u32::from_str_radix(&a[3], 16)?;
    let queue = u32::from_str_radix(&a[4], 16)?;
    let signal: u32 = a[5].parse()?;
    let max: u64 = a[6].parse()?;
    let inject_max: usize = std::env::var("METAEMU_INJECT_MAX").ok().and_then(|v| v.parse().ok()).unwrap_or(8);

    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let mut injected = 0usize;
    let mut armed = false;
    while cpu.instruction_count < max {
        let pc = cpu.active_regs_ref().pc;
        let t = cpu.active_thread;
        // Arm only on the MAIN init thread (T2) reaching FUN_b03751b0, so we do
        // not disturb the early T0 boot-time waits.
        if !armed && t == 2 && pc == 0xb037_51b0 { armed = true; }
        if armed && t == 2 && pc == block_pc && injected < inject_max {
            // Rewind to the post routine and set up its arguments.
            {
                let r = &mut cpu.threads[cpu.active_thread as usize].regs;
                r.pc = post_pc;
                r.d1[1] = queue; // D1Ar1 = queue object
                r.d0[2] = signal; // D0Ar2 = signal value
            }
            injected += 1;
            println!("[insn={}] inject #{}: block {:08x} -> post {:08x} queue={:08x} sig={}",
                cpu.instruction_count, injected, block_pc, post_pc, queue, signal);
        }
        match cpu.step()? {
            StopReason::None | StopReason::Halt => {}
            other => { println!("stop {:?} at insn={}", other, cpu.instruction_count); break; }
        }
    }
    println!("=== final state (injected {} post(s)) ===", injected);
    for (i, t) in cpu.threads.iter().enumerate() {
        let r = &t.regs;
        println!("  T{} run={} waiting={} istat={} pc={:08x}", i, t.running, r.waiting, r.istat, r.pc);
    }
    Ok(())
}