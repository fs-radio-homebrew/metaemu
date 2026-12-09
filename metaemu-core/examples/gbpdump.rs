//! Scan emulated RAM for the firmware log-buffer global 0xb07cce18 and, for each
//! hit, treat it as *(A1GbP-108) to recover A1GbP and the kernel-object pointers.
//! Usage: gbpdump <flash> <max>
use metaemu_core::cpu::StopReason;
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() != 3 { anyhow::bail!("usage: gbpdump <flash> <max>"); }
    let max: u64 = a[2].parse()?;
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    while cpu.instruction_count < max {
        match cpu.step()? { StopReason::None | StopReason::Halt => {} other => { println!("stop {:?}", other); break; } }
    }
    let needle = 0xb07cce18u32.to_le_bytes();
    let mut hits = vec![];
    for region in cpu.memory.regions() {
        if let Some(data) = &region.data {
            if region.perms.write {
                let base = region.base;
                let mut i = 0;
                while i + 4 <= data.len() {
                    if data[i..i+4] == needle { hits.push(base + i as u32); }
                    i += 4;
                }
            }
        }
    }
    println!("0xb07cce18 at {} VA(s):", hits.len());
    for h in hits.iter().take(20) {
        // If h == A1GbP-108 then A1GbP = h+108 ; but the pointer stored at h is
        // the log buffer; the kernel object is at *(A1GbP-108)?? Actually h IS
        // that slot. So the kernel object pointer is the value stored somewhere.
        // The log buffer ptr 0xb07cce18 is stored at A1GbP-108? No: log buf is a
        // field. Print candidate A1GbP = h+108 and its kobj chain.
        let gbp = h.wrapping_add(108);
        let kobj = cpu.memory.read32(gbp.wrapping_sub(108)).unwrap_or(0);
        println!("  slot={:08x} A1GbP?={:08x} *(A1GbP-108)=kobj={:08x} [kobj+0x30]={:08x} [kobj+0x34]={:08x}",
            h, gbp, kobj,
            cpu.memory.read32(kobj.wrapping_add(0x30)).unwrap_or(0),
            cpu.memory.read32(kobj.wrapping_add(0x34)).unwrap_or(0));
    }
    // Additionally: dump any pointer in RAM whose +0x34 == 0xb07cce18 (log buf field)
    println!("--- scanning for kobj where [kobj+0x34]==0xb07cce18 ---");
    for region in cpu.memory.regions() {
        if let Some(data) = &region.data {
            if region.perms.write {
                let base = region.base;
                let mut i = 0usize;
                while i + 4 <= data.len() {
                    let v = u32::from_le_bytes([data[i],data[i+1],data[i+2],data[i+3]]);
                    if v == 0xb07cce18 {
                        // candidate kobj = base+i-0x34
                        let kobj = base.wrapping_add(i as u32).wrapping_sub(0x34);
                        println!("  kobj={:08x} [+0x30]={:08x} [+0x34]=buf", kobj,
                            cpu.memory.read32(kobj.wrapping_add(0x30)).unwrap_or(0));
                    }
                    i += 4;
                }
            }
        }
    }
    Ok(())
}
