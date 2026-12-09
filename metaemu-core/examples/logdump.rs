//! Dump the MEOS kernel log ring buffer while running 0037.
//!
//! FUN_b0375274 initialises the kernel log with
//!   log_init(&hdr /*0xb05bf030*/, buf /*0xb07cce18*/, 0x300, ...);
//! (thunk_FUN_800204c0). The kernel object pointer lives at A1GbP-108, and the
//! log header / buffer pointers are fields [kobj+0x30] / [kobj+0x34].
//!
//! A1GbP is recovered dynamically: the log-buffer global 0xb07cce18 is written
//! into RAM at A1GbP-108, so the slot holding it gives A1GbP = slot + 108.
//!
//! Usage: logdump <flash> <max>
use metaemu_core::cpu::StopReason;

fn rd(cpu: &metaemu_core::cpu::MetaCpu, a: u32) -> u32 {
    cpu.memory.read32(a).unwrap_or(0)
}

fn find_a1gbp(cpu: &metaemu_core::cpu::MetaCpu) -> u32 {
    let needle = 0xb07cce18u32.to_le_bytes();
    for region in cpu.memory.regions() {
        if let Some(data) = &region.data {
            if !region.perms.write { continue; }
            let base = region.base;
            let mut i = 0;
            while i + 4 <= data.len() {
                if data[i..i + 4] == needle {
                    let gbp = (base + i as u32).wrapping_add(108);
                    let kobj = rd(cpu, gbp - 108);
                    if rd(cpu, kobj + 0x34) == 0xb07cce18 {
                        return gbp;
                    }
                }
                i += 4;
            }
        }
    }
    0
}

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() != 3 { anyhow::bail!("usage: logdump <flash> <max>"); }
    let max: u64 = a[2].parse()?;
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;

    let mut a1gbp: u32 = 0;
    let mut last = String::new();
    while cpu.instruction_count < max {
        match cpu.step()? {
            StopReason::None | StopReason::Halt => {}
            other => { println!("stop {:?}", other); break; }
        }
        if a1gbp == 0 && cpu.instruction_count % 20_000 == 0 {
            a1gbp = find_a1gbp(&cpu);
            if a1gbp != 0 {
                println!("[insn={}] recovered A1GbP={:08x}", cpu.instruction_count, a1gbp);
            }
        }
        if a1gbp != 0 && cpu.instruction_count % 100_000 == 0 {
            let kobj = rd(&cpu, a1gbp - 108);
            let hdr = rd(&cpu, kobj + 0x30);
            let buf = rd(&cpu, kobj + 0x34);
            if buf != 0 {
                let mut s = String::new();
                for i in 0..0x300u32 {
                    let b = cpu.memory.read8(buf + i).unwrap_or(0);
                    if b == 0 { s.push('\u{0}'); }
                    else if (0x20..0x7f).contains(&b) { s.push(b as char); }
                    else { s.push('.'); }
                }
                if s != last {
                    last = s.clone();
                    let txt: String = s.chars().filter(|&c| c != '\u{0}').collect();
                    println!("[insn={}] kobj={:08x} hdr={:08x} buf={:08x} :: {}",
                        cpu.instruction_count, kobj, hdr, buf, txt);
                }
            }
        }
    }
    if a1gbp == 0 {
        println!("A1GbP not recovered within {} insns (log buffer never written)", max);
    }
    Ok(())
}