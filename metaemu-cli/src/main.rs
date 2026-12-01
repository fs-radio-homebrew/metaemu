use clap::{Parser, Subcommand};
use metaemu_core::{create_cpu_0037, create_cpu_0286, create_cpu_from_flash, load_homebrew_elf, MetaCpu, StopReason};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "metaemu")]
#[command(about = "META CPU Emulator for Frontier Silicon FS2026")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run 0037 core from RAM image (map.json + VA.bin files)
    Run0037 {
        /// Path to map.json from core_loadscript.py
        #[arg(short, long)]
        map: PathBuf,

        /// Maximum instructions to execute (0 = unlimited)
        #[arg(short, long, default_value = "0")]
        max_instr: u64,

        /// Enable single-step mode
        #[arg(short, long)]
        step: bool,

        /// Breakpoint address (can specify multiple)
        #[arg(short = 'b', long)]
        breakpoint: Vec<u32>,

        /// Dump register state on stop
        #[arg(long)]
        dump_regs: bool,
    },

    /// Run 0286 core from RAM image
    Run0286 {
        #[arg(short, long)]
        map: PathBuf,

        #[arg(short, long, default_value = "0")]
        max_instr: u64,

        #[arg(short, long)]
        step: bool,

        #[arg(short = 'b', long)]
        breakpoint: Vec<u32>,

        #[arg(long)]
        dump_regs: bool,
    },

    /// Run 0037 from raw AT45DB flash dump (full boot chain)
    RunFlash {
        /// Path to raw flash dump (.BIN)
        #[arg(short, long)]
        flash: PathBuf,

        #[arg(short, long, default_value = "0")]
        max_instr: u64,

        #[arg(short, long)]
        step: bool,

        #[arg(short = 'b', long)]
        breakpoint: Vec<u32>,

        #[arg(long)]
        dump_regs: bool,

        /// True LLE boot: start from the on-chip ROM at 0x80000000 and run the
        /// real stage2 -> image B -> stage3 chain (no HLE core preload).
        #[arg(long)]
        lle: bool,
    },

    /// Load and run homebrew ELF firmware
    RunElf {
        #[arg(short, long)]
        elf: PathBuf,

        #[arg(short, long, default_value = "0")]
        max_instr: u64,

        #[arg(short, long)]
        step: bool,

        #[arg(short = 'b', long)]
        breakpoint: Vec<u32>,

        #[arg(long)]
        dump_regs: bool,
    },

    /// Test instruction decoding with objdump output
    TestDecode {
        #[arg(short, long)]
        disasm: PathBuf,
    },
}

fn main() -> anyhow::Result<()> {
    env_logger::init();
    let cli = Cli::parse();

    match cli.command {
        Commands::Run0037 { map, max_instr, step, breakpoint, dump_regs } => {
            run_core("0037", &map, max_instr, step, breakpoint, dump_regs)
        }
        Commands::Run0286 { map, max_instr, step, breakpoint, dump_regs } => {
            run_core("0286", &map, max_instr, step, breakpoint, dump_regs)
        }
        Commands::RunFlash { flash, max_instr, step, breakpoint, dump_regs, lle } => {
            run_flash(&flash, max_instr, step, breakpoint, dump_regs, lle)
        }
        Commands::RunElf { elf, max_instr, step, breakpoint, dump_regs } => {
            run_elf(&elf, max_instr, step, breakpoint, dump_regs)
        }
        Commands::TestDecode { disasm } => {
            test_decode(&disasm)
        }
    }
}

fn run_core(
    core: &str,
    map_path: &PathBuf,
    max_instr: u64,
    step: bool,
    breakpoints: Vec<u32>,
    dump_regs: bool,
) -> anyhow::Result<()> {
    println!("=== metaemu: Loading {} core from {} ===", core, map_path.display());

    let map_str = map_path.to_str().ok_or_else(|| anyhow::anyhow!("Invalid path"))?;
    let mut cpu = match core {
        "0037" => create_cpu_0037(map_str)?,
        "0286" => create_cpu_0286(map_str)?,
        _ => anyhow::bail!("Unknown core: {}", core),
    };

    for bp in breakpoints {
        cpu.add_breakpoint(bp);
        println!("Breakpoint at {:08X}", bp);
    }

    if step {
        cpu.enable_single_step();
    }

    println!("Initial state:");
    print_regs(&cpu);

    let mut executed = 0u64;
    loop {
        if max_instr > 0 && executed >= max_instr {
            println!("\nReached max instructions ({})", max_instr);
            break;
        }

        let reason = cpu.step()?;
        executed += 1;

        match reason {
            StopReason::None => {}
            StopReason::Breakpoint => {
                println!("\nBreakpoint hit at {:08X}", cpu.active_regs_ref().pc);
                if dump_regs { print_regs(&cpu); }
                if !step { break; }
            }
            StopReason::SingleStep => {
                if dump_regs { print_regs(&cpu); }
                println!("Step: PC={:08X}", cpu.active_regs_ref().pc);
                if !step { break; }
            }
            StopReason::Halt => {
                println!("\nCPU halted");
                break;
            }
            StopReason::Exception(e) => {
                println!("\nException: {:?}", e);
                if dump_regs { print_regs(&cpu); }
                break;
            }
            StopReason::InvalidInstruction(instr) => {
                println!("\nInvalid instruction {:08X} at {:08X}", instr, cpu.active_regs_ref().pc);
                if dump_regs { print_regs(&cpu); }
                break;
            }
        }

        // Progress indicator
        if executed % 10000 == 0 {
            print!("\rExecuted: {} instructions", executed);
            use std::io::{self, Write};
            io::stdout().flush()?;
        }
    }

    println!("\n\nFinal state (after {} instructions):", executed);
    print_regs(&cpu);
    println!("Cycles: {}", cpu.cycle_count);
    if std::env::var("METAEMU_ROM_TRACE").is_ok() { eprintln!("{}", cpu.uart_report()); }
    if let Some((pc, log)) = &cpu.pc_write_log {
        eprintln!("writes at {:08x}: {}", pc, log.len());
        let mut last = 0u64;
        for &(n, a, v) in log.iter().take(40) { eprintln!("  +{} insns [{:08x}] <- {:08x}", n - last, a, v); last = n; }
    }

    Ok(())
}

fn run_flash(
    flash_path: &PathBuf,
    max_instr: u64,
    step: bool,
    breakpoints: Vec<u32>,
    dump_regs: bool,
    lle: bool,
) -> anyhow::Result<()> {
    println!("=== metaemu: Flash Boot Mode from {} ===", flash_path.display());

    let flash_str = flash_path.to_str().ok_or_else(|| anyhow::anyhow!("Invalid path"))?;
    let mut cpu = if lle {
        metaemu_core::create_cpu_from_flash_lle(flash_str)?
    } else {
        create_cpu_from_flash(flash_str)?
    };
    println!("Flash boot: CPU initialized ({})", if lle { "LLE" } else { "HLE" });

    for bp in breakpoints {
        cpu.add_breakpoint(bp);
        println!("Breakpoint at {:08X}", bp);
    }

    if step {
        cpu.enable_single_step();
    }

    println!("Initial state (post-boot):");
    print_regs(&cpu);

    // Opt-in blackbox unblock (METAEMU_BLACKBOX=1): let the kernel settle, then
    // set the 0037 pre-audio flag so the boot proceeds past FUN_b0375274.
    if std::env::var("METAEMU_BLACKBOX").is_ok() {
        let settle = 2_000_000u64;
        let tgt = cpu.instruction_count + settle;
        while cpu.instruction_count < tgt {
            if let StopReason::InvalidInstruction(_) | StopReason::Exception(_) = cpu.step()? { break; }
        }
        cpu.blackbox_unblock();
        println!("[BLACKBOX] set [A1GbP+0x7974/0x7978] after {} insns", cpu.instruction_count);
    }

    let mut executed = 0u64;
    loop {
        if max_instr > 0 && executed >= max_instr {
            println!("\nReached max instructions ({})", max_instr);
            break;
        }

        let reason = cpu.step()?;
        executed += 1;

        match reason {
            StopReason::None => {}
            StopReason::Breakpoint => {
                println!("\nBreakpoint hit at {:08X}", cpu.active_regs_ref().pc);
                if dump_regs { print_regs(&cpu); }
                if !step { break; }
            }
            StopReason::SingleStep => {
                if dump_regs { print_regs(&cpu); }
                println!("Step: PC={:08X}", cpu.active_regs_ref().pc);
                if !step { break; }
            }
            StopReason::Halt => {
                println!("\nCPU halted");
                break;
            }
            StopReason::Exception(e) => {
                println!("\nException: {:?}", e);
                if dump_regs { print_regs(&cpu); }
                break;
            }
            StopReason::InvalidInstruction(instr) => {
                println!("\nInvalid instruction {:08X} at {:08X}", instr, cpu.active_regs_ref().pc);
                if dump_regs { print_regs(&cpu); }
                break;
            }
        }

        if executed % 10000 == 0 {
            print!("\rExecuted: {} instructions", executed);
            use std::io::{self, Write};
            io::stdout().flush()?;
        }
    }

    println!("\n\nFinal state (after {} instructions):", executed);
    print_regs(&cpu);
    println!("Cycles: {}", cpu.cycle_count);
    // Simulated time calculation (CPI=1 means 1 instruction per cycle, 166MHz = 166 cycles/us)
    let cycles_per_us = 166; // 166 MHz / 1e6
    let simulated_us = cpu.instruction_count / cycles_per_us + cpu.idle_us;
    println!("Simulated time: {:.3} s ({} us skipped while idle)",
        simulated_us as f64 / 1e6, cpu.idle_us);
    if let Some(p) = &cpu.profile {
        let mut v: Vec<_> = p.iter().collect();
        v.sort_by(|a, b| b.1.cmp(a.1));
        println!("Hottest PCs:");
        for ((t, pc), n) in v.iter().take(std::env::var("METAEMU_PROFILE_N").ok().and_then(|s| s.parse().ok()).unwrap_or(25)) {
            let w = cpu.memory.read32(*pc).unwrap_or(0);
            let name = metaemu_core::isa::lookup(w).map(|t| t.name).unwrap_or("?");
            println!("  T{} {:08X} {:>10}  {:08X} {}", t, pc, n, w, name);
        }
    }
    if std::env::var("METAEMU_ROM_TRACE").is_ok() { eprintln!("{}", cpu.uart_report()); }
    if let Some((pc, log)) = &cpu.pc_write_log {
        eprintln!("writes at {:08x}: {}", pc, log.len());
        let mut last = 0u64;
        for &(n, a, v) in log.iter().take(40) { eprintln!("  +{} insns [{:08x}] <- {:08x}", n - last, a, v); last = n; }
    }

    Ok(())
}

fn run_elf(
    elf_path: &PathBuf,
    max_instr: u64,
    step: bool,
    breakpoints: Vec<u32>,
    dump_regs: bool,
) -> anyhow::Result<()> {
    println!("=== metaemu: Loading homebrew ELF from {} ===", elf_path.display());

    let elf_str = elf_path.to_str().ok_or_else(|| anyhow::anyhow!("Invalid path"))?;
    let (mut cpu, entry) = load_homebrew_elf(elf_str)?;
    println!("Entry point: {:08X}", entry);

    for bp in breakpoints {
        cpu.add_breakpoint(bp);
    }

    if step {
        cpu.enable_single_step();
    }

    print_regs(&cpu);

    let mut executed = 0u64;
    loop {
        if max_instr > 0 && executed >= max_instr {
            break;
        }

        let reason = cpu.step()?;
        executed += 1;

        match reason {
            StopReason::Breakpoint => {
                println!("\nBreakpoint at {:08X}", cpu.active_regs_ref().pc);
                if dump_regs { print_regs(&cpu); }
                if !step { break; }
            }
            StopReason::SingleStep => {
                if dump_regs { print_regs(&cpu); }
            }
            StopReason::Halt | StopReason::Exception(_) | StopReason::InvalidInstruction(_) => {
                if dump_regs { print_regs(&cpu); }
                break;
            }
            _ => {}
        }
    }

    println!("\nExecuted: {} instructions", executed);
    print_regs(&cpu);
    Ok(())
}

fn test_decode(disasm_path: &PathBuf) -> anyhow::Result<()> {
    use std::fs;
    println!("Testing decode against {}", disasm_path.display());
    let content = fs::read_to_string(disasm_path)?;
    let lines: Vec<&str> = content.lines().collect();

    for line in lines.iter().take(100) {
        if line.contains(':') && line.contains('\t') {
            println!("{}", line);
        }
    }
    Ok(())
}

fn print_regs(cpu: &MetaCpu) {
    let r = cpu.active_regs_ref();
    let f = r.flags();
    println!("Thread {}:  PC={:08X}  flags Z{} N{} C{} V{}", cpu.active_thread, r.pc, f.z as u8, f.n as u8, f.c as u8, f.v as u8);
    println!("  A0StP={:08X} A0FrP={:08X} A1GbP={:08X} A1LbP={:08X} D1RtP={:08X}", r.a0[0], r.a0[1], r.a1[0], r.a1[1], r.d1[4]);
    for (name, u) in [("D0", &r.d0), ("D1", &r.d1), ("A0", &r.a0), ("A1", &r.a1)] {
        print!("  {}:", name);
        for i in 0..8 { print!(" {:08X}", u[i]); }
        println!();
    }
    for (i, t) in cpu.threads.iter().enumerate().filter(|(_, t)| t.running) {
        let r = &t.regs;
        println!("  [T{}] pc={:08X} pcx={:08X} istat={} TXSTAT={:08X} TXMASK={:08X} TXSTATI={:08X} TXMASKI={:08X} TXTIMER={:08X} TXTIMERI={:08X} TXDIVTIME={:08X}",
            i, r.pc, r.pcx, r.istat as u8, r.tr[0], r.tr[1], r.tr[2], r.tr[3], r.ct[4], r.ct[13], r.ct[28]);
    }
    if let Some(f) = &cpu.last_fault {
        println!("  STOP at {:08X}: insn {:08X} - {}", f.pc, f.insn, f.what);
    }
    if cpu.instruction_count > 0 {
        println!("  last instructions of this thread:");
        for (t, pc, w) in cpu.trace.iter().filter(|e| e.0 == cpu.active_thread).rev().take(70).collect::<Vec<_>>().into_iter().rev() {
            let name = metaemu_core::isa::lookup(*w).map(|t| t.name).unwrap_or("?");
            println!("    T{} {:08X}: {:08X}  {}", t, pc, w, name);
        }
    }
}
