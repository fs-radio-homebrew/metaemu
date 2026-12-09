//! Log every entry to the given PCs with args (D1Ar1,D0Ar2,D1Ar3,D0Ar4), A0StP, D1RtP.
//! usage: tracecalls <flash> <pc,pc,...> [insns]
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let pcs: Vec<u32> = a[2].split(',').map(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap()).collect();
    let n: u64 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(10_000_000);
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    for i in 0..n {
        let t = cpu.active_thread as usize;
        let r = &cpu.threads[t].regs;
        if pcs.contains(&r.pc) {
            println!("i={i} pc={:08x} a1={:08x} a2={:08x} a3={:08x} a4={:08x} sp={:08x} ret={:08x}", r.pc, r.d1[3], r.d0[3], r.d1[2], r.d0[2], r.a0[0], r.d1[4]);
        }
        cpu.step()?;
    }
    Ok(())
}
