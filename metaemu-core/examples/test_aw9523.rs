//! Debug harness: run a RAM image from an arbitrary entry point and dump the
//! AW9523 / front-panel I2C writes it makes.
//!
//! Usage: test_aw9523 <map.json> <id> <pc>
//!   <map.json>  core_loadscript.py RAM image
//!   <id>        product customisation id; the machine is config/<id>.yaml
//!   <pc>        entry point to start from (hex, e.g. 0xB0453248)

use metaemu_core::cpu::{BootStage, StopReason};
use metaemu_core::loader::create_cpu_from_ram_image;
use metaemu_core::hw;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let (map, id, pc) = match (args.next(), args.next(), args.next()) {
        (Some(map), Some(id), Some(pc)) => (map, id, pc),
        _ => anyhow::bail!("usage: test_aw9523 <map.json> <id> <pc>"),
    };
    let pc = u32::from_str_radix(pc.trim_start_matches("0x"), 16)?;

    let (path, cfg) = hw::select(None, Some(&id))?;
    println!("machine: {} ({})", cfg.id, path.display());
    let mut cpu = create_cpu_from_ram_image(&map, &cfg, None)?;

    // Jump directly to the routine under study.
    cpu.active_regs().pc = pc;
    cpu.set_boot_stage(BootStage::CRT0);

    println!("Starting from {:#010x}", cpu.active_regs().pc);
    for i in 0..32 {
        let a = pc.wrapping_add(i * 4);
        match cpu.memory.read32(a) {
            Ok(v) => println!("  {:08x}: {:08x}", a, v),
            Err(_) => println!("  {:08x}: <unmapped>", a),
        }
    }

    let mut n = 0u64;
    while n < 200_000 {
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
    Ok(())
}