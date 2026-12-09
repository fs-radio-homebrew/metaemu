//! Live dump: watch registers / memory while the firmware runs.
//!
//! Usage: livedump <flash.BIN> <max_instr> [options]
//!   --reg  T2:d1.5,T2:a0.0     print when a thread register changes (d0/d1/a0/a1/ct .N, or pc)
//!   --mem  b05c2046,T2gbp+a99e  print when a 32-bit word changes ("T<n>gbp+off" = A1GbP of thread n + off)
//!   --at   b03b7538,b03b759c    full register snapshot of the thread reaching that PC
//!   --from N                    start logging only after N instructions
//!   --limit N                   stop after N printed lines (default 2000)
//! All numbers hex except max_instr/--from/--limit.
use metaemu_core::cpu::{MetaCpu, RegisterFile, StopReason};

#[derive(Clone)]
struct RegW { t: usize, bank: String, idx: usize, last: Option<u32> }
#[derive(Clone)]
struct MemW { spec: String, t: Option<usize>, off: u32, last: Option<u32> }

fn hex(s: &str) -> u32 { u32::from_str_radix(s.trim_start_matches("0x"), 16).expect("hex") }

fn reg(r: &RegisterFile, bank: &str, i: usize) -> u32 {
    match bank { "d0" => r.d0[i], "d1" => r.d1[i], "a0" => r.a0[i], "a1" => r.a1[i], "ct" => r.ct[i], "pc" => r.pc, _ => 0 }
}

fn snapshot(cpu: &MetaCpu, t: usize) {
    let r = &cpu.threads[t].regs;
    println!("  D0: {}", (0..8).map(|i| format!("{:08x}", r.d0[i])).collect::<Vec<_>>().join(" "));
    println!("  D1: {}", (0..8).map(|i| format!("{:08x}", r.d1[i])).collect::<Vec<_>>().join(" "));
    println!("  A0: {}  A1: {}", (0..4).map(|i| format!("{:08x}", r.a0[i])).collect::<Vec<_>>().join(" "),
             (0..4).map(|i| format!("{:08x}", r.a1[i])).collect::<Vec<_>>().join(" "));
    println!("  pcx={:08x} istat={} flags={:x} stack:{}", r.pcx, r.istat, r.ct[2] & 0xf,
             (0..8).map(|i| format!(" {:08x}", cpu.memory.read32(r.a0[0].wrapping_sub(32) + i * 4).unwrap_or(0xDEADDEAD))).collect::<String>());
}

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 { anyhow::bail!("usage: livedump <flash.BIN> <max_instr> [--reg ..] [--mem ..] [--at ..] [--from N] [--limit N]"); }
    let max: u64 = a[2].parse()?;
    let (mut regs, mut mems, mut ats) = (Vec::<RegW>::new(), Vec::<MemW>::new(), Vec::<u32>::new());
    let (mut from, mut limit) = (0u64, 2000u64);
    let mut i = 3;
    while i + 1 < a.len() {
        let v = &a[i + 1];
        match a[i].as_str() {
            "--reg" => for s in v.split(',') {
                let (t, r) = s.split_once(':').expect("T<n>:reg");
                let t: usize = t.trim_start_matches('T').parse()?;
                let (bank, idx) = r.split_once('.').unwrap_or((r, "0"));
                regs.push(RegW { t, bank: bank.to_lowercase(), idx: idx.parse()?, last: None });
            },
            "--mem" => for s in v.split(',') {
                if let Some((t, off)) = s.split_once("gbp+") {
                    mems.push(MemW { spec: s.into(), t: Some(t.trim_start_matches('T').parse()?), off: hex(off), last: None });
                } else {
                    mems.push(MemW { spec: s.into(), t: None, off: hex(s), last: None });
                }
            },
            "--at" => ats.extend(v.split(',').map(hex)),
            "--from" => from = v.parse()?,
            "--limit" => limit = v.parse()?,
            o => anyhow::bail!("opzione sconosciuta {o}"),
        }
        i += 2;
    }
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let mut printed = 0u64;
    let mut last_pc = [u32::MAX; 4];
    while cpu.instruction_count < max && printed < limit {
        let t = cpu.active_thread as usize;
        let pc = cpu.threads[t].regs.pc;
        let n = cpu.instruction_count;
        let log = n >= from;
        if log && ats.contains(&pc) && last_pc[t] != pc {
            println!("[{n}] T{t} AT {pc:08x}");
            snapshot(&cpu, t);
            printed += 1;
        }
        last_pc[t] = pc;
        match cpu.step()? {
            StopReason::None | StopReason::Halt => {}
            other => { println!("[{n}] stop: {:?} {:?}", other, cpu.last_fault); break; }
        }
        for w in regs.iter_mut() {
            let v = reg(&cpu.threads[w.t].regs, &w.bank, w.idx);
            if w.last != Some(v) {
                if log { println!("[{n}] T{} {}.{}: {} -> {:08x}  (pc {:08x}, by T{t})", w.t, w.bank, w.idx,
                         w.last.map_or("--------".into(), |x| format!("{x:08x}")), v, pc); printed += 1; }
                w.last = Some(v);
            }
        }
        for w in mems.iter_mut() {
            let addr = match w.t { Some(tt) => cpu.threads[tt].regs.a1[0].wrapping_add(w.off), None => w.off };
            let v = cpu.memory.read32(addr).unwrap_or(0xDEADDEAD);
            if w.last != Some(v) {
                if log { println!("[{n}] MEM {} @{:08x}: {} -> {:08x}  (pc {:08x}, T{t})", w.spec, addr,
                         w.last.map_or("--------".into(), |x| format!("{x:08x}")), v, pc); printed += 1; }
                w.last = Some(v);
            }
        }
    }
    println!("fine: {} istruzioni, {} righe", cpu.instruction_count, printed);
    Ok(())
}
