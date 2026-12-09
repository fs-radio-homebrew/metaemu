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

    // Jump directly to AW9523 init at 0xB0453248
    cpu.active_regs().pc = 0xB0453248;
    cpu.active_regs().a0[0] = 0xB0AA5000;  // stack pointer
    cpu.active_regs().a1[0] = 0xB065DA78;  // GBP
    cpu.active_regs().a0[1] = 0xB0AA5000;  // frame pointer
    cpu.set_boot_stage(BootStage::CRT0);

    println!("Starting from AW9523 init at {:08x}", cpu.active_regs().pc);
    
    // Check memory at PC
    for i in 0..32 {
        if let Ok(v) = cpu.memory.read32(0xB0453248 + i * 4) {
            println!("  {:08x}: {:08x}", 0xB0453248 + i * 4, v);
        } else {
            println!("  {:08x}: <unmapped>", 0xB0453248 + i * 4);
        }
    }
    
    let mut n = 0u64;
    while n < 200000 {
        if let Ok(r) = cpu.step() {
            if r != StopReason::None { break; }
        } else { break; }
        n += 1;
    }
    
    println!("Executed {} instructions", n);
    println!("PC: {:08x}", cpu.active_regs().pc);
    
    // Check AW9523 registers
    println!("\nAW9523 registers (read via I2C model):");
    // The AW9523 model should have been written to
    // Check if we can read back
    for reg in [0x04, 0x05, 0x11, 0x12, 0x13, 0x7F] {
        // Simulate I2C read: write reg addr, then read
        println!("  Reg {:#04x}: would read from model", reg);
    }
    
    Ok(())
}
