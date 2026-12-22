use metaemu_core::memory::{Memory, MemRegion};
use metaemu_core::cpu::MetaCpu;
use metaemu_core::peripherals::SystemIrqController;
use std::sync::{Arc, Mutex};
fn main() {
    let words: Vec<u32> = std::env::args().skip(1).map(|a| u32::from_str_radix(a.trim_start_matches("0x"),16).unwrap()).collect();
    let mut m = Memory::new();
    m.add_region(MemRegion::ram(0x10000, 0x1000, "t".into()));
    for (i,w) in words.iter().enumerate() { m.write32(0x10000 + 4*i as u32, *w).unwrap(); }
    let irq = Arc::new(Mutex::new(SystemIrqController::new()));
    let mut c = MetaCpu::new(m, irq);
    { let r = c.active_regs(); r.pc = 0x10000; for i in 0..8 { r.d0[i] = 0x1000_0000 + i as u32; r.d1[i] = 0x2000_0000 + i as u32; } r.acc[0][0] = 0xce84; r.acc[1][0] = 0x5555; if let Ok(t) = std::env::var("TXM") { r.ct[1] = u32::from_str_radix(&t,16).unwrap(); } }
    for _ in 0..words.len() { let _ = c.step(); }
    let r = c.active_regs();
    println!("d0={:08x?} d1={:08x?} acc={:x?}", &r.d0[..8], &r.d1[..8], r.acc);
}
