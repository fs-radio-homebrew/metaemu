//! Exercise the clean-room ROM API through the SRAM jump table (0x80010000+off)
//! after a full-LLE ROM boot. usage: romtest <flash>
use metaemu_core::MetaCpu;
const RET: u32 = 0xB010_0000; // "B ." landing pad
const STK: u32 = 0xB020_0000;
fn call(cpu: &mut MetaCpu, off: u32, args: &[u32]) -> u32 {
    let r = &mut cpu.threads[0].regs;
    // META ABI: D1Ar1=D1.3, D0Ar2=D0.3, D1Ar3=D1.2, D0Ar4=D0.2, D1Ar5=D1.1, D0Ar6=D0.1
    let slots: [(bool, usize); 6] = [(true, 3), (false, 3), (true, 2), (false, 2), (true, 1), (false, 1)];
    for (i, a) in args.iter().enumerate() { let (d1, n) = slots[i]; if d1 { r.d1[n] = *a } else { r.d0[n] = *a } }
    r.d1[4] = RET; r.a0[0] = STK; r.pc = 0x8001_0000 + off;
    for _ in 0..2_000_000 { if cpu.threads[0].regs.pc == RET { return cpu.threads[0].regs.d0[0]; } cpu.step().unwrap(); }
    panic!("call {off:#x} did not return (pc={:08x})", cpu.threads[0].regs.pc);
}
fn put(cpu: &mut MetaCpu, a: u32, b: &[u8]) { cpu.memory.write_bytes(a, b).unwrap(); }
fn cstr(cpu: &MetaCpu, a: u32) -> String { let mut s = vec![]; for i in 0..200 { let c = cpu.memory.read8(a + i).unwrap(); if c == 0 { break } s.push(c) } String::from_utf8_lossy(&s).into() }
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    for _ in 0..50_000_000u64 { if cpu.threads[0].regs.pc == 0xE000_0000 { break } cpu.step()?; }
    cpu.memory.write32(RET, 0xA000_0000)?; // B .
    let mut ok = true;
    let mut chk = |name: &str, got: u32, want: u32| { let p = got == want; ok &= p; println!("{} {name}: got {got:#x} want {want:#x}", if p {"OK  "} else {"FAIL"}); };
    for (n, d) in [(100u32, 7u32), (0xFFFF_FFFF, 3), (1_000_000, 1000), (5, 9), (0x1234_5678, 0x10000)] {
        chk(&format!("udivsi3 {n}/{d}"), call(&mut cpu, 0x274, &[n, d]), n / d);
        chk(&format!("umodsi3 {n}%{d}"), call(&mut cpu, 0x27c, &[n, d]), n % d);
    }
    for (n, d) in [(-100i32, 7i32), (100, -7), (-100, -7), (7, 2)] {
        chk(&format!("divsi3 {n}/{d}"), call(&mut cpu, 0x270, &[n as u32, d as u32]), (n / d) as u32);
        chk(&format!("modsi3 {n}%{d}"), call(&mut cpu, 0x278, &[n as u32, d as u32]), (n % d) as u32);
    }
    put(&mut cpu, 0xB000_1000, b"hello world\0");
    chk("strlen", call(&mut cpu, 0x12c, &[0xB000_1000]), 11);
    chk("memcpy ret", call(&mut cpu, 0x16c, &[0xB000_2000, 0xB000_1000, 12]), 0xB000_2000);
    let s = cstr(&cpu, 0xB000_2000); chk(&format!("memcpy data '{s}'"), (s == "hello world") as u32, 1);
    chk("memset ret", call(&mut cpu, 0x0a8, &[0xB000_2000, 0x41, 5]), 0xB000_2000);
    let s = cstr(&cpu, 0xB000_2000); chk(&format!("memset data '{s}'"), (s == "AAAAA world") as u32, 1);
    // vsnprintf: va_list points just above the first vararg, args read with [--ap].
    put(&mut cpu, 0xB000_3000, b"x=%d u=%u h=%04x s=%s c=%c %%\0");
    put(&mut cpu, 0xB000_3100, b"abc\0");
    let args: [u32; 5] = [(-42i32) as u32, 7, 0xbe, 0xB000_3100, b'Z' as u32];
    let ap = 0xB000_4000u32;
    for (i, v) in args.iter().enumerate() { cpu.memory.write32(ap - 4 * (i as u32 + 1), *v)?; }
    let n = call(&mut cpu, 0x184, &[0xB000_5000, 64, 0xB000_3000, ap]);
    let s = cstr(&cpu, 0xB000_5000); let want = "x=-42 u=7 h=00be s=abc c=Z %";
    chk(&format!("vsnprintf '{s}'"), (s == want) as u32, 1); chk("vsnprintf len", n, want.len() as u32);
    let n = call(&mut cpu, 0x184, &[0xB000_5000, 5, 0xB000_3000, ap]);
    let s = cstr(&cpu, 0xB000_5000); chk(&format!("vsnprintf trunc '{s}'"), (s == "x=-4") as u32, 1); chk("vsnprintf trunc len", n, want.len() as u32);
    // CRC-16/CCITT-FALSE (slot 0x1b8): known-answer test on the C rom_crc16
    // (formerly rom_crc16.S). CRC-16/CCITT-FALSE("123456789", 0xFFFF) == 0x29B1.
    put(&mut cpu, 0xB000_1000, b"123456789\0");
    chk("crc16 ccitt false", call(&mut cpu, 0x1b8, &[0xB000_1000, 9, 0xFFFF]), 0x29B1);
    // Residue over a real whole AT45 record (incl. its u16 CRC field) == 0x1D0F.
    // Bytes are a genuine 246-byte 0x8005 boot-script record from image B
    // (flash offset 0x586e0, "Roberts istream2 at45db 528 22nov24.BIN").
    put(&mut cpu, 0xB000_2000,
        &[0x05, 0x80, 0xf6, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x80, 0x05, 0x02, 0x04, 0x00, 0x04, 0x00,
          0x02, 0x00, 0x00, 0x00, 0x04, 0x10, 0x05, 0x02, 0x00, 0x20, 0x00, 0x20, 0x02, 0x00, 0x00, 0x00,
          0x00, 0x10, 0x05, 0x02, 0x00, 0x20, 0x00, 0x20, 0x02, 0x00, 0x00, 0x00, 0x04, 0x10, 0x05, 0x02,
          0x00, 0x00, 0x00, 0x04, 0x02, 0x00, 0x00, 0x00, 0x00, 0x10, 0x05, 0x02, 0x00, 0x04, 0x00, 0x04,
          0x02, 0x00, 0x00, 0x00, 0x04, 0x00, 0x05, 0x02, 0x00, 0x08, 0x00, 0x08, 0x02, 0x00, 0x00, 0x00,
          0x00, 0x00, 0x05, 0x02, 0x00, 0x08, 0x00, 0x08, 0x02, 0x00, 0x00, 0x00, 0x04, 0x00, 0x05, 0x02,
          0x00, 0x00, 0x10, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x02, 0x10, 0x00, 0x10, 0x00,
          0x02, 0x00, 0x00, 0x00, 0x00, 0x10, 0x05, 0x02, 0x00, 0x00, 0x00, 0x08, 0x02, 0x00, 0x00, 0x00,
          0x04, 0x50, 0x05, 0x02, 0x00, 0x00, 0x00, 0x08, 0x02, 0x00, 0x00, 0x00, 0x00, 0x50, 0x05, 0x02,
          0x00, 0x08, 0x00, 0x08, 0x02, 0x00, 0x00, 0x00, 0x04, 0x80, 0x05, 0x02, 0x40, 0x00, 0x40, 0x00,
          0x02, 0x00, 0x00, 0x00, 0x00, 0x80, 0x05, 0x02, 0x40, 0x00, 0x40, 0x00, 0x02, 0x00, 0x00, 0x00,
          0x04, 0x80, 0x05, 0x02, 0x00, 0x00, 0x00, 0x40, 0x02, 0x00, 0x00, 0x00, 0x00, 0x80, 0x05, 0x02,
          0x00, 0x40, 0x00, 0x40, 0x02, 0x00, 0x00, 0x00, 0x70, 0x00, 0x80, 0x04, 0x30, 0x30, 0x00, 0x00,
          0x02, 0x00, 0x00, 0x00, 0x70, 0x10, 0x80, 0x04, 0x34, 0x34, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
          0x70, 0x20, 0x80, 0x04, 0x38, 0x38, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x70, 0x30, 0x80, 0x04,
          0xf0, 0xf0, 0x00, 0x00, 0xf0, 0x25]);
    chk("crc16 record residue (0x1d0f)", call(&mut cpu, 0x1b8, &[0xB000_2000, 246, 0xFFFF]), 0x1D0F);
    // __TBICtxSave/Restore with no extended state: return pExt unchanged.
    chk("TBICtxSave noext", call(&mut cpu, 0x288, &[0xB000_6000, 0, 0xB000_7000]), 0xB000_7000);
    chk("TBICtxRestore noext", call(&mut cpu, 0x284, &[0xB000_6000, 0, 0xB000_7000]), 0xB000_7000);
    println!("{}", if ok { "ALL OK" } else { "FAILURES" });
    Ok(())
}
