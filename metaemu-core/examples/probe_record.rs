//! Automated probe: watches record-cursor registers/memory at the stage3 record-walk
//! PCs (0xE0003290, 0xE00032A8, 0xE0003A6C) and dumps register state + [0x0483000C]
//! when values change. Runs headless in background, emits JSONL for analysis.

use metaemu_core::cpu::{MetaCpu, StopReason};
use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io::{BufWriter, Write};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: probe_record <flash.BIN> <max_instr> [--from N] [--out file.jsonl]");
        std::process::exit(1);
    }
    let flash = &args[1];
    let max: u64 = args[2].parse()?;
    let mut from = 0u64;
    let mut out_path = "probe_record.jsonl".to_string();
    let mut i = 3;
    while i + 1 < args.len() {
        match args[i].as_str() {
            "--from" => from = args[i + 1].parse()?,
            "--out" => out_path = args[i + 1].clone(),
            _ => {}
        }
        i += 2;
    }

    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle_mode(flash, false, None)?;
    
    // Target PCs to watch
    let target_pcs = [0xE0003290u32, 0xE00032A8, 0xE0003A6C];
    
    // Track last-seen values
    let mut last = RecordState::default();
    let mut out = BufWriter::new(
        OpenOptions::new().create(true).append(true).open(&out_path)?
    );

    let mut last_pc = [u32::MAX; 4];
    
    while cpu.instruction_count < max {
        let t = cpu.active_thread as usize;
        let pc = cpu.threads[t].regs.pc;
        let n = cpu.instruction_count;
        
        if target_pcs.contains(&pc) && last_pc[t] != pc && n >= from {
            let r = &cpu.threads[t].regs;
            let cur = RecordState {
                pc,
                insn: n,
                a0stp: r.a0[0],
                d0_5: r.d0[5],
                d1_6: r.d1[6],
                d0_7: r.d0[7],
                d1_5: r.d1[5],  // D1Ar5 holds next record ptr at 0xE0003290
                mem_0483000c: cpu.memory.read32(0x0483000C).unwrap_or(0xDEADDEAD),
                mem_04830010: cpu.memory.read32(0x04830010).unwrap_or(0xDEADDEAD),
            };
            
            if cur != last {
                let json = serde_json::to_string(&cur)?;
                writeln!(out, "{}", json)?;
                out.flush()?;
                last = cur;
            }
        }
        last_pc[t] = pc;
        
        match cpu.step()? {
            StopReason::None | StopReason::Halt => {}
            other => { eprintln!("stop: {:?}", other); break; }
        }
    }
    
    eprintln!("Done: {} instructions, output -> {}", cpu.instruction_count, out_path);
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
struct RecordState {
    pc: u32,
    insn: u64,
    a0stp: u32,
    d0_5: u32,
    d1_6: u32,
    d0_7: u32,
    d1_5: u32,
    mem_0483000c: u32,
    mem_04830010: u32,
}

impl Default for RecordState {
    fn default() -> Self {
        Self { pc: 0, insn: 0, a0stp: 0, d0_5: 0, d1_6: 0, d0_7: 0, d1_5: 0, mem_0483000c: 0, mem_04830010: 0 }
    }
}