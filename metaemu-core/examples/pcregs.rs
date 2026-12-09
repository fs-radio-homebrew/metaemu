//! Stop the first time <thread> reaches <pc> and print its D0/D1 regs plus words at [D1Ar1+off..].
//! Usage: pcregs <flash.BIN> <max_insns> <pc hex> <thread> [dumpva hex len hex]
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let max: u64 = a[2].parse()?;
    let pc = u32::from_str_radix(a[3].trim_start_matches("0x"), 16)?;
    let th: usize = a[4].parse()?;
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    while cpu.instruction_count < max {
        let t = cpu.active_thread as usize;
        if t == th && cpu.threads[t].regs.pc == pc {
            let r = &cpu.threads[t].regs;
            println!("hit {:#x} T{} insn {}", pc, t, cpu.instruction_count);
            println!("D0: {:08x?}", &r.d0[..8]); println!("D1: {:08x?}", &r.d1[..8]);
            println!("A0: {:08x?}", &r.a0[..4]); println!("A1: {:08x?}", &r.a1[..4]);
            if a.len() >= 7 {
                let va = u32::from_str_radix(a[5].trim_start_matches("0x"), 16)?;
                let len = u32::from_str_radix(a[6].trim_start_matches("0x"), 16)?;
                for o in (0..len).step_by(16) {
                    let w: Vec<String> = (0..4).map(|k| format!("{:08x}", cpu.memory.read32(va + o + k*4).unwrap_or(0))).collect();
                    println!("{:08x}: {}", va + o, w.join(" "));
                }
            }
            return Ok(());
        }
        if cpu.step().is_err() { break; }
    }
    println!("not hit");
    Ok(())
}
