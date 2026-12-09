//! Debug harness: run a RAM image from an arbitrary entry point and dump the
//! SCB (I2C) register state afterwards — used to watch the audio path init.
//!
//! Usage: test_audio_core <map.json> <id> <pc> [scb_base]
//!   <map.json>  core_loadscript.py RAM image
//!   <id>        product customisation id; the machine is config/<id>.yaml
//!   <pc>        entry point to start from (hex, e.g. 0xB0236B74)
//!   [scb_base]  SCB window to dump (hex, default 0x02043000)

use metaemu_core::cpu::{BootStage, StopReason};
use metaemu_core::hw;
use metaemu_core::loader::create_cpu_from_ram_image;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let (map, id, pc) = match (args.next(), args.next(), args.next()) {
        (Some(map), Some(id), Some(pc)) => (map, id, pc),
        _ => anyhow::bail!("usage: test_audio_core <map.json> <id> <pc> [scb_base]"),
    };
    let pc = u32::from_str_radix(pc.trim_start_matches("0x"), 16)?;
    let scb = match args.next() {
        Some(s) => u32::from_str_radix(s.trim_start_matches("0x"), 16)?,
        None => 0x0204_3000,
    };

    let (path, cfg) = hw::select(None, Some(&id))?;
    println!("machine: {} ({})", cfg.id, path.display());
    let mut cpu = create_cpu_from_ram_image(&map, &cfg, None)?;

    cpu.active_regs().pc = pc;
    cpu.set_boot_stage(BootStage::CRT0);
    println!("Starting from {:#010x}", cpu.active_regs().pc);

    let mut n = 0u64;
    while n < 100_000 {
        if let Ok(r) = cpu.step() {
            if r != StopReason::None {
                break;
            }
        } else {
            break;
        }
        n += 1;
    }

    println!("Executed {} instructions", n);
    println!("PC: {:08x}", cpu.active_regs().pc);
    println!("Threads:");
    for (i, t) in cpu.threads.iter().enumerate() {
        let r = &t.regs;
        println!(
            "T{} run={} istat={} waiting={} pc={:08x} A0StP={:08x} A1GbP={:08x}",
            i, t.running, r.istat, r.waiting, r.pc, r.a0[0], r.a1[0]
        );
    }

    println!("\nSCB registers ({:#010x}):", scb);
    for off in (0..0x100).step_by(16) {
        let mut line = format!("  +{:02x}:", off);
        for i in 0..16 {
            if let Ok(v) = cpu.memory.read32(scb + off + i * 4) {
                line.push_str(&format!(" {:08x}", v));
            }
        }
        println!("{}", line);
    }

    Ok(())
}