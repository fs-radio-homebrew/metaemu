//! Inject an FSB frame on a channel and watch whether the boot progresses and
//! what the firmware decodes. Words are the raw data words read by the RX ISR;
//! the ISR accumulates them into a frame and decodes each message header
//! (type = low byte, stream = next, len = high 16 bits) per fsb_fw.c.
//! Usage: fsbinject <flash.BIN> <ch> <irq> <w0,w1,...> [rounds]

use std::collections::HashSet;
use metaemu_core::cpu::StopReason;
use metaemu_core::peripherals::FsbMsg;

fn settle(cpu: &mut metaemu_core::MetaCpu, insns: u64, seen: &mut HashSet<u32>) -> anyhow::Result<()> {
    let tgt = cpu.instruction_count + insns;
    while cpu.instruction_count < tgt {
        let t = cpu.active_thread as usize;
        seen.insert(cpu.threads[t].regs.pc);
        if let StopReason::InvalidInstruction(_) | StopReason::Exception(_) = cpu.step()? {
            println!("  stop: {:?}", cpu.last_fault); break;
        }
    }
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 5 { anyhow::bail!("usage: fsbinject <flash.BIN> <ch> <irq> <w0,w1,...> [rounds]"); }
    let ch: usize = a[2].parse()?;
    let irq: u32 = a[3].parse()?;
    let words: Vec<u32> = a[4].split(',')
        .map(|s| u32::from_str_radix(s.trim().trim_start_matches("0x"), 16))
        .collect::<Result<_, _>>()?;
    let rounds: u32 = a.get(5).map(|s| s.parse()).transpose()?.unwrap_or(8);

    // Show what the firmware's decoder will see (frame = words, nmsgs = n-3).
    if words.len() >= 4 {
        for i in 0..words.len() - 3 {
            let m = FsbMsg::decode(words[i], words[i + 1], words[i + 2], words[i + 3]);
            println!("frame msg[{}]: {} stream={} len={} payload={:02x?}", i, m.name(), m.stream, m.len, &m.payload[..m.len.min(12) as usize]);
        }
    }

    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    let fsb = cpu.fsb.clone().ok_or_else(|| anyhow::anyhow!("no FSB engine"))?;
    let mut seen = HashSet::new();
    settle(&mut cpu, 2_000_000, &mut seen)?;
    println!("after settle: {} PCs", seen.len());

    for r in 0..rounds {
        let before = seen.len();
        fsb.lock().unwrap().inject(ch, irq, &words);
        settle(&mut cpu, 500_000, &mut seen)?;
        let left = fsb.lock().unwrap().pending();
        println!("round {:>2}: total PCs {} (+{}), channels still pending: {:?}",
            r, seen.len(), seen.len() - before, left);
        if left.is_empty() && seen.len() == before { break; }
    }
    Ok(())
}