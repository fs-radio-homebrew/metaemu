//! Log the arguments every time a thread reaches one of the given PCs.
//! Usage: tracecall <flash.BIN> <max_instr> <pc hex>[,<pc hex>...]
//! Env: METAEMU_TRACE_OLED=interval  - dump OLED framebuffer every N instructions
use metaemu_core::cpu::StopReason;

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() != 4 {
        anyhow::bail!("usage: tracecall <flash.BIN> <max_instr> <pc,pc,...>");
    }
    let max: u64 = a[2].parse()?;
    let pcs: Vec<u32> = a[3].split(',').map(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16)).collect::<Result<_, _>>()?;
    // Boot image selection: METAEMU_BOOT_IMAGE=A (DFU) or B (normal, default).
    let image_a = std::env::var("METAEMU_BOOT_IMAGE").map(|v| v.eq_ignore_ascii_case("a") || v.eq_ignore_ascii_case("dfu")).unwrap_or(false);
    // Use true LLE boot from the stage2_loader with AT45 access
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle_mode(&a[1], image_a, None)?;
    let mut last = [u32::MAX; 4];
    
    // OLED trace
    let oled_interval: Option<u64> = std::env::var("METAEMU_TRACE_OLED").ok().and_then(|v| v.parse().ok());
    let mut next_oled_dump = oled_interval.unwrap_or(u64::MAX);

    let mut hist: std::collections::VecDeque<u32> = std::collections::VecDeque::with_capacity(32);
    while cpu.instruction_count < max {
        let t = cpu.active_thread as usize;
        let r = &cpu.threads[t].regs;
        if hist.len() == 32 { hist.pop_front(); }
        hist.push_back(r.pc);
        if pcs.contains(&r.pc) && last[t] != r.pc && std::env::var("TC_HIST").is_ok() {
            let h: Vec<String> = hist.iter().map(|p| format!("{:08x}", p)).collect();
            println!("HIST {}", h.join(" "));
        }
        if pcs.contains(&r.pc) && last[t] != r.pc {
            println!(
                "T{} pc={:08x} A0StP={:08x} D0.7={:08x} D1Ar1={:08x} D0Ar2={:08x} D1Ar3={:08x} D0Ar4={:08x} D1Ar5={:08x} D0Ar6={:08x} ret={:08x} insn={}",
                t, r.pc, r.a0[0], r.d0[7], r.d1[3], r.d0[3], r.d1[2], r.d0[2], r.d1[1], r.d0[1], r.d1[4], cpu.instruction_count
            );
        }
        last[t] = cpu.threads[t].regs.pc;
        match cpu.step()? {
            StopReason::None | StopReason::Halt => {}
            other => { println!("stop: {:?} {:?}", other, cpu.last_fault); break; }
        }
        
        // Periodic OLED dump
        if let Some(interval) = oled_interval {
            if cpu.instruction_count >= next_oled_dump {
                if let Some(disp_periph) = cpu.memory.get_peripheral(0x0206_2000) {
                    let guard = disp_periph.lock().unwrap();
                    if let Some(disp) = guard.as_any().downcast_ref::<metaemu_core::peripherals::DisplayController>() {
                        println!("\n=== OLED at {} insn ===\n{}", cpu.instruction_count, disp.render_ascii());
                    }
                }
                next_oled_dump = cpu.instruction_count + interval;
            }
        }
    }
    // TC_DUMP=addr:len,... prints 32-bit words after the run.
    if std::env::var("TC_FINAL").is_ok() {
        for t in 0..4 {
            let r = &cpu.threads[t].regs;
            eprintln!("T{} pc={:08x} A0StP={:08x} D1RtP={:08x} running={} insn={}", t, r.pc, r.a0[0], r.d1[4], cpu.threads[t].running, cpu.instruction_count);
        }
    }
    if let Ok(d) = std::env::var("TC_DUMP") {
        for e in d.split(',') {
            let mut it = e.split(':');
            let base = u32::from_str_radix(it.next().unwrap_or("0").trim_start_matches("0x"), 16)?;
            let len = u32::from_str_radix(it.next().unwrap_or("4"), 16)?;
            for o in (0..len).step_by(4) {
                if o % 16 == 0 { print!("\n{:08x}:", base + o); }
                print!(" {:08x}", cpu.memory.read32(base + o).unwrap_or(0xDEADDEAD));
            }
            println!();
        }
    }
    Ok(())
}
