//! Run full-LLE boot until PC == target, print the last N (thread,pc,insn) and regs.
//! usage: catchpc <flash> <target_hex> [N]
use std::collections::VecDeque;
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let target = u32::from_str_radix(a[2].trim_start_matches("0x"), 16)?;
    let keep: usize = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(80);
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let mut h: VecDeque<(usize, u32, u32)> = VecDeque::new();
    for i in 0..100_000_000u64 {
        let t = cpu.active_thread as usize;
        let pc = cpu.threads[t].regs.pc;
        if pc == target {
            for (t, p, w) in &h { println!("T{t} {p:08x}: {w:08x}"); }
            let r = &cpu.threads[t].regs;
            println!("HIT at insn {i}: T{t} pc={pc:08x} D1RtP={:08x} A0StP={:08x} A0FrP={:08x}", r.d1[4], r.a0[0], r.a0[1]);
            for k in 0..8 { println!("D0.{k}={:08x} D1.{k}={:08x} A0.{k}={:08x} A1.{k}={:08x}", r.d0[k], r.d1[k], r.a0[k], r.a1[k]); }
            return Ok(());
        }
        let w = cpu.memory.read32(pc).unwrap_or(0);
        // keep only non-sequential flow (jump targets) + the insn before them
        let seq = h.back().map(|&(_, p, _)| p.wrapping_add(4) == pc).unwrap_or(false);
        if !seq || std::env::var("ALL").is_ok() { h.push_back((t, pc, w)); if h.len() > keep { h.pop_front(); } }
        else if let Some(b) = h.back_mut() { *b = (t, pc, w); }
        cpu.step()?;
    }
    println!("not reached");
    Ok(())
}
