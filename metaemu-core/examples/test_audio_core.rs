use metaemu_core::{MetaCpu, loader::load_core_image, cpu::BootStage, cpu::StopReason};
use std::sync::{Arc, Mutex};
use metaemu_core::peripherals::{create_peripherals_0286, SystemIrqController};
use metaemu_core::memory::Memory;

fn main() -> anyhow::Result<()> {
    let mut memory = Memory::new();
    load_core_image(&mut memory, "../dump/core_0286_map.json")?;

    let irq_controller = Arc::new(Mutex::new(SystemIrqController::new()));
    let peripherals = create_peripherals_0286(None, None);

    for p in &peripherals {
        let p_locked = p.lock().unwrap();
        let region = metaemu_core::memory::MemRegion::mmio(
            p_locked.base_addr(),
            p_locked.size(),
            p_locked.name().to_string(),
            p.clone()
        );
        memory.add_region(region);
    }

    let mut cpu = MetaCpu::new(memory, irq_controller);

    // Jump to audio init function (found at offset 0x236B74 in core = 0xB0236B74)
    cpu.active_regs().pc = 0xB0236B74;
    cpu.active_regs().a0[0] = 0xB0AA5000;  // stack pointer
    cpu.active_regs().a1[0] = 0xB065DA78;  // GBP
    cpu.active_regs().a0[1] = 0xB0AA5000;  // frame pointer
    cpu.set_boot_stage(BootStage::CRT0);

    println!("Starting from audio init at {:08x}", cpu.active_regs().pc);
    
    // Check memory at PC
    for i in 0..16 {
        if let Ok(v) = cpu.memory.read32(0xB0452A00 + i * 4) {
            println!("  {:08x}: {:08x}", 0xB0452A00 + i * 4, v);
        } else {
            println!("  {:08x}: <unmapped>", 0xB0452A00 + i * 4);
        }
    }
    
    let mut n = 0u64;
    while n < 100000 {
        if let Ok(r) = cpu.step() {
            if r != StopReason::None { break; }
        } else { break; }
        n += 1;
    }
    
    println!("Executed {} instructions", n);
    println!("PC: {:08x}", cpu.active_regs().pc);
    println!("Threads:");
    for (i, t) in cpu.threads.iter().enumerate() {
        let r = &t.regs;
        println!("T{} run={} istat={} waiting={} pc={:08x} A0StP={:08x} A1GbP={:08x}",
            i, t.running, r.istat, r.waiting, r.pc, r.a0[0], r.a1[0]);
    }
    
    // Check SCB1 registers
    println!("\nSCB1 registers (0x02043000):");
    for off in (0..0x100).step_by(16) {
        let mut line = format!("  +{:02x}:", off);
        for i in 0..16 {
            if let Ok(v) = cpu.memory.read32(0x02043000 + off + i * 4) {
                line.push_str(&format!(" {:08x}", v));
            }
        }
        println!("{}", line);
    }
    
    Ok(())
}
