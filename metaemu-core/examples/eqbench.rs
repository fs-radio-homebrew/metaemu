//! Offline bench for the 0286 EQ (FUN_b012cf78): replay a KDUMP capture.
//! Usage: eqbench <map.json> <dir> <k>   (dir holds ram.k.* in.k.* out.k.*)
use metaemu_core::cpu::BootStage;
use metaemu_core::hw;
use metaemu_core::loader::create_cpu_from_ram_image;
fn arr(s: &str, key: &str) -> Vec<u64> {
    let l = s.lines().find(|l| l.starts_with(&format!("{}=", key))).unwrap();
    l[key.len()+1..].trim_matches(|c| c == (91 as char) || c == (93 as char)).split(", ").map(|x| u64::from_str_radix(x.trim(), 16).unwrap_or(0)).collect()
}
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let (map, dir, k) = (&a[1], &a[2], &a[3]);
    let (_p, cfg) = hw::select(None, Some("0286"))?;
    let mut cpu = create_cpu_from_ram_image(map, &cfg, None)?;
    cpu.set_boot_stage(BootStage::CRT0);
    let regs = std::fs::read_to_string(format!("{}/ram.{}.regs", dir, k))?;
    let (d0, d1, a0, a1) = (arr(&regs, "d0"), arr(&regs, "d1"), arr(&regs, "a0"), arr(&regs, "a1"));
    let wr = |cpu: &mut metaemu_core::cpu::MetaCpu, base: u32, f: String| { let b = std::fs::read(f).unwrap(); for (i, x) in b.iter().enumerate() { let _ = cpu.memory.write8(base + i as u32, *x); } };
    wr(&mut cpu, 0xb0300000, format!("{}/ram.{}.in", dir, k));
    let (inp, out) = (d1[2] as u32, d0[2] as u32);
    wr(&mut cpu, inp, format!("{}/in.{}.in", dir, k));
    wr(&mut cpu, out, format!("{}/out.{}.in", dir, k));
    let ret;
    { let r = cpu.active_regs(); for i in 0..32 { r.d0[i] = d0[i] as u32; r.d1[i] = d1[i] as u32; r.a0[i] = a0[i] as u32; r.a1[i] = a1[i] as u32; } r.pc = 0xb012cf78; ret = r.d1[4]; }
    let mut n = 0u64; let mut tr = 0; let mut hist = std::collections::BTreeMap::new();
    while cpu.active_regs().pc != ret && n < 50_000_000 { { let pc = cpu.active_regs().pc; if pc >= 0xb012d118 && pc < 0xb012d150 && tr < 40 && std::env::var("TR").is_ok() { tr += 1; let r = cpu.active_regs(); println!("T {:08x} d0Re0={:08x} d0.5={:08x} d0.8={:08x} d0.9={:08x} d0.10={:08x} ar4={:08x} ar6={:08x} acc={:x?} a0.6={:08x} a1.4={:08x} a0.2={:08x}", pc, r.d0[0], r.d0[5], r.d0[8], r.d0[9], r.d0[10], r.d0[2], r.d0[1], r.acc, r.a0[6], r.a1[4], r.a0[2]); } } if std::env::var("PCT").is_ok() { *hist.entry(cpu.active_regs().pc).or_insert(0u64) += 1; } if let Err(e) = cpu.step() { println!("err {} at {:08x}", e, cpu.active_regs().pc); break; } n += 1; }
    for (p, c) in &hist { println!("PC {:08x} {}", p, c); }
    println!("steps {} pc {:08x}", n, cpu.active_regs().pc);
    let rd = |cpu: &metaemu_core::cpu::MetaCpu, b: u32, i: u32| cpu.memory.read32(b + 8 * i).unwrap_or(0) as i32;
    let (mut mi, mut mo) = (0i64, 0i64);
    for i in 0..0x480 { mi = mi.max((rd(&cpu, inp, i) as i64).abs()); mo = mo.max((rd(&cpu, out, i) as i64).abs()); }
    println!("in max {} out max {}", mi, mo);
    for i in 0..6 { print!("({} {}) ", rd(&cpu, inp, i), rd(&cpu, out, i)); } println!();
    let o: Vec<u8> = (0..0x2400).map(|i| cpu.memory.read8(out + i).unwrap_or(0)).collect();
    std::fs::write(format!("/tmp/eqout.{}.bin", k), o)?;
    Ok(())
}
