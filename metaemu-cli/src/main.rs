use clap::{Parser, Subcommand};
use metaemu_core::{AudioFormat, create_cpu_from_ram_image, MetaCpu, StopReason};
use metaemu_core::peripherals::{UsbDevice, UsbHost};
use std::fs;
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;

/// Streaming PCM16 WAV sink fed from the emulated audio bus: the headless
/// counterpart of the SDL host output in metaemu-ui. Samples are drained
/// periodically from `cpu.memory.audio` and appended; the 44-byte header is
/// patched in at the end. If the firmware changes the stream format
/// mid-run the file is restarted (logged).
struct WavSink {
    path: PathBuf,
    file: std::io::BufWriter<fs::File>,
    fmt: AudioFormat,
    generation: u64,
    samples: u64,
}

impl WavSink {
    fn new(path: PathBuf, fmt: AudioFormat, generation: u64) -> anyhow::Result<Self> {
        let mut file = std::io::BufWriter::new(fs::File::create(&path)?);
        file.write_all(&[0u8; 44])?; // header placeholder, patched at finalize
        eprintln!("[AUDIO] WAV sink {} ({} Hz x{} ch)", path.display(), fmt.sample_rate, fmt.channels);
        Ok(Self { path, file, fmt, generation, samples: 0 })
    }

    fn write_samples(&mut self, samples: &[i16]) -> anyhow::Result<()> {
        let mut bytes = Vec::with_capacity(samples.len() * 2);
        for v in samples { bytes.extend_from_slice(&v.to_le_bytes()); }
        self.file.write_all(&bytes)?;
        self.samples += samples.len() as u64;
        Ok(())
    }

    fn finalize(mut self) -> anyhow::Result<()> {
        self.file.flush()?;
        let mut f = self.file.into_inner()?;
        let data = (self.samples * 2) as u32;
        let ch = self.fmt.channels.max(1) as u32;
        let mut h: Vec<u8> = Vec::with_capacity(44);
        h.extend_from_slice(b"RIFF");
        h.extend_from_slice(&(36 + data).to_le_bytes());
        h.extend_from_slice(b"WAVE");
        h.extend_from_slice(b"fmt ");
        h.extend_from_slice(&16u32.to_le_bytes());
        h.extend_from_slice(&1u16.to_le_bytes());
        h.extend_from_slice(&(ch as u16).to_le_bytes());
        h.extend_from_slice(&self.fmt.sample_rate.to_le_bytes());
        h.extend_from_slice(&(self.fmt.sample_rate * ch * 2).to_le_bytes());
        h.extend_from_slice(&(ch as u16 * 2).to_le_bytes());
        h.extend_from_slice(&16u16.to_le_bytes());
        h.extend_from_slice(b"data");
        h.extend_from_slice(&data.to_le_bytes());
        f.seek(SeekFrom::Start(0))?;
        f.write_all(&h)?;
        eprintln!("[AUDIO] WAV {} finalized: {} samples ({:.2} s)", self.path.display(), self.samples,
            self.samples as f64 / (self.fmt.sample_rate as f64 * ch as f64));
        Ok(())
    }
}

fn audio_sink_path(flag: Option<&PathBuf>) -> Option<PathBuf> {
    flag.cloned().or_else(|| std::env::var_os("METAEMU_AUDIO_WAV").map(PathBuf::from))
}

fn audio_open(cpu: &MetaCpu, path: Option<PathBuf>) -> Option<WavSink> {
    let path = path?;
    let bus = &cpu.memory.audio;
    match WavSink::new(path, bus.format(), bus.generation()) {
        Ok(s) => Some(s),
        Err(e) => { eprintln!("[AUDIO] WAV sink disabled: {e}"); None }
    }
}

fn audio_drain(cpu: &MetaCpu, sink: &mut Option<WavSink>) -> anyhow::Result<()> {
    let Some(s) = sink.as_mut() else { return Ok(()) };
    let bus = &cpu.memory.audio;
    if bus.generation() != s.generation {
        let path = s.path.clone();
        eprintln!("[AUDIO] stream format changed, restarting WAV {}", path.display());
        let fmt = bus.format();
        let gen = bus.generation();
        // Drop the old sink without patching its header (superseded file).
        *sink = Some(WavSink::new(path, fmt, gen)?);
        return audio_drain(cpu, sink);
    }
    let samples = bus.drain(usize::MAX);
    if !samples.is_empty() {
        // One-line progress so a silent run is distinguishable from a broken sink.
        static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            let peak = samples.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0);
            eprintln!("[AUDIO] first PCM from firmware: {} samples, peak {}", samples.len(), peak);
        }
        sink.as_mut().unwrap().write_samples(&samples)?;
    }
    // METAEMU_TIMELINE=1: every 10 M insns, simulated time vs idle vs audio out.
    if std::env::var_os("METAEMU_TIMELINE").is_some() {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let ic = cpu.instruction_count;
        if ic >= NEXT.load(std::sync::atomic::Ordering::Relaxed) {
            NEXT.store(ic / 10_000_000 * 10_000_000 + 10_000_000, std::sync::atomic::Ordering::Relaxed);
            if let Some(s) = sink.as_ref() {
                let ch = s.fmt.channels.max(1) as f64;
                static PREV: std::sync::Mutex<(u64, u64)> = std::sync::Mutex::new((0, 0));
                let mut p = PREV.lock().unwrap();
                let (db, di) = (cpu.busy_us() - p.0, cpu.idle_us - p.1);
                *p = (cpu.busy_us(), cpu.idle_us);
                let load = if db + di > 0 { db as f64 * 100.0 / (db + di) as f64 } else { 0.0 };
                eprintln!("\n[TL] insn={} sim_ms={} idle_ms={} load={:.0}% wall_ms={} wav_ms={:.0}", ic, cpu.emulated_us() / 1000, cpu.idle_us / 1000, load, { static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new(); T0.get_or_init(std::time::Instant::now).elapsed().as_millis() },
                    s.samples as f64 * 1000.0 / (s.fmt.sample_rate as f64 * ch));
            }
        }
    }
    Ok(())
}

/// Load of the emulated core since the previous call: share of emulated time
/// spent executing rather than skipped as idle (progress line).
fn load_pct(cpu: &MetaCpu) -> f64 {
    static PREV: std::sync::Mutex<(u64, u64)> = std::sync::Mutex::new((0, 0));
    let mut p = PREV.lock().unwrap();
    let (b, i) = (cpu.busy_us(), cpu.idle_us);
    let (db, di) = (b.saturating_sub(p.0), i.saturating_sub(p.1));
    *p = (b, i);
    if db + di == 0 { 0.0 } else { db as f64 * 100.0 / (db + di) as f64 }
}

/// Progress. On a terminal: a fixed status line on the first row (the rest
/// of the screen scrolls below it, ANSI scroll region), refreshed at most
/// every 250 ms: instructions, emulated time, emulated-core load, speed.
/// Not a terminal, or METAEMU_NO_STATUSLINE: the old `\rExecuted` line.
fn status_line(cpu: &MetaCpu, executed: u64) {
    use std::io::{IsTerminal, Write};
    static ST: std::sync::Mutex<Option<(std::time::Instant, u64, bool)>> = std::sync::Mutex::new(None);
    let tty = std::io::stdout().is_terminal() && std::env::var_os("METAEMU_NO_STATUSLINE").is_none();
    let mut out = std::io::stdout();
    if !tty {
        let _ = write!(out, "\rExecuted: {} instructions  CPU emulata {:3.0}%", executed, load_pct(cpu));
        return;
    }
    let mut g = ST.lock().unwrap();
    let now = std::time::Instant::now();
    let sim = cpu.emulated_us();
    let (t0, s0, init) = g.get_or_insert((now, sim, false));
    if !*init {
        // Reserve row 1: scroll region = rows 2..bottom, cursor below it.
        let _ = write!(out, "\x1b[2J\x1b[2r\x1b[2;1H");
        *init = true;
    }
    let dt = now.duration_since(*t0);
    if dt < std::time::Duration::from_millis(250) { return; }
    let speed = sim.saturating_sub(*s0) as f64 / 1e6 / dt.as_secs_f64();
    *t0 = now; *s0 = sim;
    let line = format!(" insn {:>7.1} M | tempo emulato {:>8.2} s | CPU emulata {:3.0}% ({}) | velocita {:.2}x ",
        executed as f64 / 1e6, sim as f64 / 1e6, load_pct(cpu), thread_loads(cpu), speed);
    let _ = write!(out, "\x1b7\x1b[1;1H\x1b[2K\x1b[7m{}\x1b[0m\x1b8", line);
    let _ = out.flush();
}

/// Restore the full scroll region (status line) before the final report.
/// Per-thread share of emulated time since the previous call: "T0 nn T1 nn ...".
fn thread_loads(cpu: &MetaCpu) -> String {
    static PREV: std::sync::Mutex<Option<([u64; 4], u64)>> = std::sync::Mutex::new(None);
    let mut p = PREV.lock().unwrap();
    let (tb, now) = (cpu.thread_busy_us(), cpu.emulated_us());
    let (pb, pn) = p.unwrap_or(([0; 4], 0));
    *p = Some((tb, now));
    let dt = now.saturating_sub(pn).max(1) as f64;
    (0..4).map(|i| format!("T{} {:3.0}", i, tb[i].saturating_sub(pb[i]) as f64 * 100.0 / dt)).collect::<Vec<_>>().join(" ")
}

fn status_end() {
    use std::io::{IsTerminal, Write};
    if std::io::stdout().is_terminal() && std::env::var_os("METAEMU_NO_STATUSLINE").is_none() {
        let mut out = std::io::stdout();
        let _ = write!(out, "\x1b7\x1b[r\x1b8");
        let _ = out.flush();
    }
}

fn audio_finish(cpu: &MetaCpu, sink: &mut Option<WavSink>) -> anyhow::Result<()> {
    audio_drain(cpu, sink)?;
    let bus = &cpu.memory.audio;
    let (pushed, dropped) = bus.stats();
    eprintln!("[AUDIO] bus: pushed={} dropped={} buffered={} fmt={} Hz x{} ch",
        pushed, dropped, bus.buffered(), bus.format().sample_rate, bus.format().channels);
    if let Some(s) = sink.take() { s.finalize()?; }
    Ok(())
}

#[derive(Parser)]
#[command(name = "metaemu")]
#[command(about = "META CPU Emulator for Frontier Silicon FS2026")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run a core from a RAM image (map.json + VA.bin files). The machine
    /// comes from config/<id>.yaml, like the flash boot.
    RunRam {
        /// Path to map.json from core_loadscript.py
        #[arg(long, value_name = "MAP")]
        map: PathBuf,

        /// Product customisation id: the machine is config/<id>.yaml
        #[arg(long, value_name = "ID")]
        id: Option<String>,

        /// Hardware description YAML (overrides --id; same as METAEMU_HW_CONFIG)
        #[arg(long, value_name = "FILE")]
        hw: Option<PathBuf>,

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

    /// Run from a raw AT45DB flash dump (LLE boot chain); the product comes
    /// from the flash name field and config/<id>.yaml describes the machine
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

        /// Route the emulated PCM output to a host WAV file (also
        /// METAEMU_AUDIO_WAV). Without this the headless run only counts
        /// the samples on the audio bus; metaemu-ui plays them live via SDL.
        #[arg(long = "audio-wav", value_name = "FILE")]
        audio_wav: Option<PathBuf>,
    },

    /// Same, but starting from the real ROM boot code
    RunFlashRom {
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

        /// Save the flash (with the firmware's writes) to FILE at exit (default: volatile)
        #[arg(long, value_name = "FILE")]
        save_flash: Option<PathBuf>,

        /// Connect the Ethernet port (KSZ8851SNL, if the board has one) to the
        /// host network (user-mode NAT: no admin rights, no TAP/bridge helper)
        #[arg(long)]
        net: bool,

        /// Forward a host port to the radio (implies --net), repeatable:
        /// [tcp|udp:][hostaddr:]hostport:radioport, e.g. 8080:80, udp:5353:53
        #[arg(long = "net-fwd", value_name = "RULE")]
        net_fwd: Vec<String>,

        /// Log network connections, DHCP and DNS
        #[arg(long)]
        net_verbose: bool,

        /// Connect the WiFi SDIO port (sd8782) to the host network
        /// (user-mode NAT, same virtual network as --net)
        #[arg(long)]
        wifi: bool,

        /// Serve a local directory as a USB mass storage device (FAT32)
        /// with MP3 files. Default: ./usb
        #[arg(long, value_name = "DIR")]
        usb_dir: Option<PathBuf>,

        /// No USB stick, even if config/metaemu.yaml enables it
        #[arg(long)]
        no_usb: bool,

        /// No WiFi network (overrides --wifi)
        #[arg(long)]
        no_wifi: bool,

        /// No Ethernet network (overrides --net / --net-fwd)
        #[arg(long)]
        no_eth: bool,

        /// Hardware description YAML (default: config/<id>.yaml, id taken
        /// from the flash name field)
        #[arg(long, value_name = "FILE")]
        hw: Option<PathBuf>,

        /// Derive config/<id>.yaml from the firmware signatures, save it and
        /// boot with it
        #[arg(long)]
        autodetect_hw: bool,

        /// Print the device map the hardware config produces, then exit
        #[arg(long)]
        dump_hw: bool,

        /// Route the emulated PCM output to a host WAV file (also
        /// METAEMU_AUDIO_WAV)
        #[arg(long = "audio-wav", value_name = "FILE")]
        audio_wav: Option<PathBuf>,
    },

    /// DFU over the emulated USB bus (full LLE): boots image A (USB DFU
    /// recovery), enumerates it and downloads or uploads a firmware file.
    /// DFU errors (GETSTATUS bStatus/bState/iString) are reported and cleared.
    Dfu {
        /// Raw AT45 flash dump to boot
        #[arg(short, long)]
        flash: PathBuf,
        /// Direction: host -> device (write FILE to the device)
        #[arg(long, value_name = "FILE", conflicts_with = "upload")]
        download: Option<PathBuf>,
        /// Direction: device -> host (read the device into FILE)
        #[arg(long, value_name = "FILE")]
        upload: Option<PathBuf>,
        /// Upload size limit in bytes
        #[arg(long, default_value_t = 16 * 1024 * 1024)]
        max_len: usize,
        /// Only enumerate and print DFU status
        #[arg(long)]
        status: bool,
        /// Write the (possibly modified) emulated flash back to this file
        #[arg(long, value_name = "FILE")]
        save_flash: Option<PathBuf>,
        /// Log USB host transactions
        #[arg(short, long)]
        verbose: bool,
        /// Skip the .sap.bin signature/size check on --download
        #[arg(long)]
        force: bool,
    },

    /// Test instruction decoding with objdump output
    TestDecode {
        #[arg(short, long)]
        disasm: PathBuf,
    },

    /// Convert an ISU firmware file to a bootable flash image and boot it
    Isu {
        /// Path to the ISU firmware file (.isu.bin)
        #[arg(value_name = "ISU")]
        isu: PathBuf,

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

        /// Route the emulated PCM output to a host WAV file
        #[arg(long = "audio-wav", value_name = "FILE")]
        audio_wav: Option<PathBuf>,
    },
}

fn main() -> anyhow::Result<()> {
    env_logger::init();
    let cli = Cli::parse();

    match cli.command {
        Commands::RunRam { map, id, hw, max_instr, step, breakpoint, dump_regs } => {
            run_ram(&map, id, hw, max_instr, step, breakpoint, dump_regs)
        }
        Commands::RunFlash { flash, max_instr, step, breakpoint, dump_regs, audio_wav } => {
            run_flash(&flash, max_instr, step, breakpoint, dump_regs, audio_wav)
        }
        Commands::RunFlashRom { flash, max_instr, step, breakpoint, dump_regs, save_flash, net, net_fwd, net_verbose, wifi, usb_dir, no_usb, no_wifi, no_eth, hw, autodetect_hw, dump_hw, audio_wav } => {
            if no_usb { std::env::set_var("METAEMU_NO_USB", "1"); std::env::remove_var("METAEMU_USB_DIR"); }
            let wifi = wifi && !no_wifi;
            let net = if (net || !net_fwd.is_empty()) && !no_eth || wifi {
                let forwards = net_fwd.iter().map(|r| r.parse()).collect::<anyhow::Result<Vec<_>>>()?;
                Some(metaemu_netbridge::NetConfig { forwards, verbose: net_verbose })
            } else { None };
            run_flash_rom(&flash, max_instr, step, breakpoint, dump_regs, save_flash, net, wifi, usb_dir, hw, autodetect_hw, dump_hw, audio_wav)
        }
        Commands::Dfu { flash, download, upload, max_len, status, save_flash, verbose, force } => {
            run_dfu(&flash, download, upload, max_len, status, save_flash, verbose, force)
        }
        Commands::TestDecode { disasm } => {
            test_decode(&disasm)
        }
        Commands::Isu { isu, max_instr, step, breakpoint, dump_regs, audio_wav } => {
            let config = metaemu_core::MetaemuConfig::load(None)?;
            let flash = metaemu_core::isu_to_flash(&isu, &config)?;
            run_flash_rom(&flash, max_instr, step, breakpoint, dump_regs, None, None, false, None, None, false, false, audio_wav)
        }
    }
}

fn run_ram(
    map_path: &PathBuf,
    id: Option<String>,
    hw: Option<PathBuf>,
    max_instr: u64,
    step: bool,
    breakpoints: Vec<u32>,
    dump_regs: bool,
) -> anyhow::Result<()> {
    println!("=== metaemu: Loading RAM image from {} ===", map_path.display());

    let (path, cfg) = metaemu_core::hw::select(hw.as_deref(), id.as_deref())?;
    println!("[BOOT] machine: {} ({})", cfg.id, path.display());
    let map_str = map_path.to_str().ok_or_else(|| anyhow::anyhow!("Invalid path"))?;
    let mut cpu = create_cpu_from_ram_image(map_str, &cfg, None)?;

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
    let ic0 = cpu.instruction_count;
    let mut next_print = 1_000_000u64;
    let mut next_drain = 1_000_000u64;
    loop {
        if max_instr > 0 && executed >= max_instr {
            println!("\nReached max instructions ({})", max_instr);
            break;
        }

        let reason = cpu.step()?;
        // A step can run a whole block (METAEMU_JIT): count real instructions.
        executed = cpu.instruction_count - ic0;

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
        if executed >= next_print {
            next_print += 1_000_000;
            status_line(&cpu, executed);
            use std::io::{self, Write};
            io::stdout().flush()?;
        }
    }

    status_end();
    println!("\n\nFinal state (after {} instructions):", executed);
    print_regs(&cpu);
    println!("Cycles: {}", cpu.cycle_count);
    dump_panel_pbm(&cpu);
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
    audio_wav: Option<PathBuf>,
) -> anyhow::Result<()> {
    println!("=== metaemu: Flash Boot Mode from {} ===", flash_path.display());

    let flash_str = flash_path.to_str().ok_or_else(|| anyhow::anyhow!("Invalid path"))?;
    let mut cpu = metaemu_core::create_cpu_from_flash_lle(flash_str, None)?;
    println!("Flash boot: CPU initialized (LLE)");
    let mut audio_sink = audio_open(&cpu, audio_sink_path(audio_wav.as_ref()));
    // METAEMU_WIFI=1: connect the sd8782 to the user-mode network (as --wifi
    // does for run-flash-rom and metaemu-ui).
    if std::env::var_os("METAEMU_WIFI").is_some() {
        metaemu_netbridge::attach_wifi(&cpu, metaemu_netbridge::NetConfig { forwards: Vec::new(), verbose: false })?;
    }

    for bp in breakpoints {
        cpu.add_breakpoint(bp);
        println!("Breakpoint at {:08X}", bp);
    }

    if step {
        cpu.enable_single_step();
    }

    println!("Initial state (post-boot):");
    print_regs(&cpu);

    // USB host simulation (enabled via METAEMU_USB_HOST=1)
    let mut usb_host = None;
    let usb_host_enabled = std::env::var("METAEMU_USB_HOST").is_ok();
    if usb_host_enabled {
        eprintln!("[USB HOST] Looking for USB Device Controller at 0x0200_0000");
        // Debug: list all peripherals
        for (base, region) in &cpu.memory.regions {
            if let Some(p) = &region.peripheral {
                let p_locked = p.lock().unwrap();
                eprintln!("[USB HOST] Found peripheral: {} at {:#x}", p_locked.name(), base);
            }
        }
        // Find USB device in memory regions (base 0x0200_0000 for DFU)
        if let Some(usb_peripheral) = cpu.memory.get_peripheral(0x0200_0000) {
            let mut p_locked = usb_peripheral.lock().unwrap();
            eprintln!("[USB HOST] Found peripheral at 0x0200_0000: {}", p_locked.name());
            if p_locked.name() == "USB Device Controller" {
                if let Some(usb_dev) = p_locked.as_any_mut().downcast_mut::<UsbDevice>() {
                    let firmware_path = std::env::var("METAEMU_USB_FIRMWARE").ok().map(PathBuf::from);
                    let upload_mode = std::env::var("METAEMU_USB_UPLOAD").is_ok();
                    let upload_output = std::env::var("METAEMU_USB_UPLOAD_OUTPUT").ok().map(PathBuf::from);
                    // In upload mode the host reads firmware FROM the device, so seed
                    // the device with the source image (METAEMU_USB_FIRMWARE) to read back.
                    if upload_mode {
                        // The DFU device's storage is the emulated AT45 flash, exactly as
                        // imageA would expose it for a DFU upload. De-page the 528-byte
                        // records (120 data bytes + 8-byte trailer) so the upload yields
                        // a flat firmware image rather than the raw paged dump.
                        let flat = de_page_at45(&fs::read(flash_path).unwrap_or_default());
                        // A *.sap.bin output requests the ISU -> SAP transform
                        // (strip the 0x7C-byte ISU header, append the stored MD5),
                        // i.e. exactly what metaemu-isu-to-sap produces.
                        let sap = upload_output.as_ref()
                            .map(|p| p.to_string_lossy().to_lowercase().ends_with("sap.bin"))
                            .unwrap_or(false);
                        let seed = if sap { isu_to_sap(&flat) } else { flat };
                        eprintln!("[USB HOST] Upload mode: device flash exposed as {} bytes ({})", seed.len(), if sap { "sap" } else { "raw" });
                        usb_dev.set_firmware(seed);
                    }
                    usb_host = Some(UsbHost::new(0x0200_0000, firmware_path, upload_mode, upload_output));
                    eprintln!("[USB HOST] Host simulator enabled at 0x0200_0000 (upload_mode={})", upload_mode);
                }
            }
        } else {
            eprintln!("[USB HOST] No peripheral found at 0x0200_0000");
        }
    }

    let mut executed = 0u64;
    let ic0 = cpu.instruction_count;
    let mut next_print = 1_000_000u64;
    let mut next_drain = 1_000_000u64;
    loop {
        // Run USB host simulation step
        if let Some(ref mut host) = usb_host {
            if let Some(usb_peripheral) = cpu.memory.get_peripheral(0x0200_0000) {
                let mut p_locked = usb_peripheral.lock().unwrap();
                if p_locked.name() == "USB Device Controller" {
                    if let Some(usb_dev) = p_locked.as_any_mut().downcast_mut::<UsbDevice>() {
                        host.step(usb_dev);
                        if host.completed {
                            eprintln!("\n[USB HOST] Transfer complete, stopping emulator");
                            break;
                        }
                    }
                }
            }
        }
        if max_instr > 0 && executed >= max_instr {
            println!("\nReached max instructions ({})", max_instr);
            break;
        }

        let reason = cpu.step()?;
        // A step can run a whole block (METAEMU_JIT): count real instructions.
        executed = cpu.instruction_count - ic0;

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

        if executed >= next_print {
            next_print += 1_000_000;
            status_line(&cpu, executed);
            use std::io::{self, Write};
            io::stdout().flush()?;
        }
        // METAEMU_LCD_TRACE: log framebuffer changes (see `lcd_trace`).
        if executed >= next_drain {
            next_drain += 1_000_000; lcd_trace(&cpu, executed); audio_drain(&cpu, &mut audio_sink)?; }
    }
    audio_finish(&cpu, &mut audio_sink)?;

    status_end();
    println!("\n\nFinal state (after {} instructions):", executed);
    print_regs(&cpu);
    println!("Cycles: {}", cpu.cycle_count);
    dump_panel_pbm(&cpu);
    dump_mem_env(&cpu);
    // Simulated time calculation (CPI=1 means 1 instruction per cycle, 166MHz = 166 cycles/us)
    let cycles_per_us = 166; // 166 MHz / 1e6
    let simulated_us = cpu.instruction_count / cycles_per_us + cpu.idle_us;
    println!("JIT: {} insns in blocks, {} native, {} traces compiled, {} revalidated, {} chained", cpu.jit_stats.0, cpu.jit_stats.1, cpu.jit_stats.2, cpu.jit_stats.3, cpu.jit_chain_links);
    println!("Simulated time: {:.3} s ({} us skipped while idle)",
        simulated_us as f64 / 1e6, cpu.idle_us);
    if std::env::var("METAEMU_ROM_TRACE").is_ok() { eprintln!("{}", cpu.uart_report()); }
    if let Some((pc, log)) = &cpu.pc_write_log {
        eprintln!("writes at {:08x}: {}", pc, log.len());
        let mut last = 0u64;
        for &(n, a, v) in log.iter().take(40) { eprintln!("  +{} insns [{:08x}] <- {:08x}", n - last, a, v); last = n; }
    }

    Ok(())
}

/// Handle `--hw` / `--autodetect-hw` / `--dump-hw`: resolve (or generate) the
/// machine description and export it to the loader through `METAEMU_HW_CONFIG`.
fn prepare_hw(
    flash_path: &PathBuf,
    hw: Option<PathBuf>,
    autodetect: bool,
    dump: bool,
) -> anyhow::Result<()> {
    use metaemu_core::hw;

    let raw = std::fs::read(flash_path)
        .map_err(|e| anyhow::anyhow!("cannot read {}: {}", flash_path.display(), e))?;

    let (path, cfg) = if autodetect {
        let core = metaemu_core::hwdetect::extract_core(&raw).map(|(_, c)| c);
        let mut cfg = hw::autodetect::detect(&raw, core.as_deref());
        // Keep only what the die and module layers do not already provide.
        hw::autodetect::prune(&mut cfg, std::path::Path::new("."));
        // Never touch config/<id>.yaml: hand-written hardware files win. The
        // suggestion lands next to it and the user decides whether to adopt it
        // (`--hw config/<id>_autodetect.yaml` to try it as-is).
        let path = hw::autodetect_path(std::path::Path::new("."), &cfg.id);
        if path.exists() {
            println!("[HW] overwriting the previous suggestion {}", path.display());
        }
        hw::save(&cfg, &path)?;
        println!(
            "[HW] autodetected {} -> {} (suggestion only; config/{}.yaml is untouched)",
            cfg.id,
            path.display(),
            cfg.id
        );
        for c in hw::autodetect::conflicts(&cfg) {
            println!("[HW] unresolved conflict: {}", c);
        }
        (path, cfg)
    } else if let Some(p) = hw {
        let cfg = hw::load(&p)?;
        (p, cfg)
    } else {
        let id = hw::product_id_from_flash(&raw).ok_or_else(|| {
            anyhow::anyhow!(
                "cannot identify the product: the flash name field (0x10800) is blank.\n\
                 Pass --hw config/<id>.yaml (or set METAEMU_HW_CONFIG / METAEMU_CORE=<id>)."
            )
        })?;
        match hw::resolve(id) {
            Some((p, c)) => (p, c),
            None => anyhow::bail!(
                "no config/{:04}.yaml for product {:04} (search: METAEMU_HW_DIR, cwd, .., crate root, exe dir).\n\
                 Point at a file with --hw or METAEMU_HW_CONFIG.",
                id,
                id
            ),
        }
    };

    if dump {
        print!("{}", hw::describe(&cfg));
        std::process::exit(0);
    }
    std::env::set_var("METAEMU_HW_CONFIG", &path);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_flash_rom(
    flash_path: &PathBuf,
    max_instr: u64,
    step: bool,
    breakpoints: Vec<u32>,
    dump_regs: bool,
    save_flash: Option<PathBuf>,
    net: Option<metaemu_netbridge::NetConfig>,
    wifi: bool,
    usb_dir: Option<PathBuf>,
    hw: Option<PathBuf>,
    autodetect_hw: bool,
    dump_hw: bool,
    audio_wav: Option<PathBuf>,
) -> anyhow::Result<()> {
    println!("=== metaemu: Flash Boot Mode (ROM path) ===");
    println!("Using REAL ROM boot code at 0x80005000");

    let flash_str = flash_path.to_str().ok_or_else(|| anyhow::anyhow!("Invalid path"))?;
    if std::env::var_os("METAEMU_NO_HWDETECT").is_none() {
        if let Ok(raw) = std::fs::read(flash_path) { metaemu_core::hwdetect::report_flash(&raw); }
    }
    prepare_hw(flash_path, hw, autodetect_hw, dump_hw)?;
    // config/metaemu.yaml: usb.enable/dir when --usb-dir is not given.
    let no_usb = std::env::var_os("METAEMU_NO_USB").is_some();
    let usb_dir = if no_usb { None } else { usb_dir }.or_else(|| std::env::var_os("METAEMU_USB_DIR").filter(|_| !no_usb).map(PathBuf::from)).or_else(|| {
        metaemu_core::MetaemuConfig::load(None).ok().filter(|c| c.usb.enable && !no_usb).map(|c| c.usb.dir)
    });
    if let Some(ref dir) = usb_dir {
        eprintln!("[CLI] USB Host Mass Storage: serving files from {}", dir.display());
    }
    let mut cpu = metaemu_core::create_cpu_from_flash_lle_rom(flash_str, usb_dir.clone())?;
    println!("Flash boot (ROM path): CPU initialized");
    let mut audio_sink = audio_open(&cpu, audio_sink_path(audio_wav.as_ref()));
    if let Some(cfg) = net {
        if wifi {
            metaemu_netbridge::attach_wifi(&cpu, cfg)?;
        } else {
            metaemu_netbridge::attach(&cpu, cfg)?;
        }
    }

    for bp in breakpoints {
        cpu.add_breakpoint(bp);
        println!("Breakpoint at {:08X}", bp);
    }

    if step {
        cpu.enable_single_step();
    }

    println!("Initial state (at ROM boot entry):");
    print_regs(&cpu);

    // METAEMU_PANEL=insn:action[,insn:action...] : inject front-panel events
    // headlessly (same paths the GUI uses: panel_ladder / panel_encoder).
    // actions: e+ e- = encoder 0 detents, sel = select press (ladder ch1 idx 3),
    //          selrel = release select, menu = ladder ch1 idx1, mode = ch1 idx0,
    //          alarm = ladder ch2 idx3, back = ladder ch2 idx0.
    let mut panel_script: Vec<(u64, Vec<String>)> = std::env::var("METAEMU_PANEL").ok()
        .map(|v| v.split(',').filter_map(|tok| {
            let (insn, act) = tok.split_once(':')?;
            let i = insn.trim().parse::<u64>().ok()?;
            let acts = act.split('|').map(|s| s.trim().to_string()).collect::<Vec<_>>();
            Some((i, acts))
        }).collect())
        .unwrap_or_default();
    panel_script.sort_by_key(|(i, _)| *i);
    use std::collections::VecDeque;
    let mut panel_script: VecDeque<(u64, Vec<String>)> = panel_script.into();
    let mut pbm_at: VecDeque<u64> = std::env::var("METAEMU_PANEL_PBM_AT").ok()
        .map(|v| { let mut a: Vec<u64> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect(); a.sort(); a.into() })
        .unwrap_or_default();

    let mut executed = 0u64;
    let ic0 = cpu.instruction_count;
    let mut next_print = 1_000_000u64;
    let mut next_drain = 1_000_000u64;
    loop {
        if max_instr > 0 && executed >= max_instr {
            println!("
Reached max instructions ({})", max_instr);
            break;
        }

        if !pbm_at.is_empty() { dump_panel_at(&cpu, &mut pbm_at); }
                // METAEMU_MEMDUMP_AT=insn:addr:len:file[,...] (hex addr/len): snapshot a
                // memory range from the CLI loop, without touching the CPU path
                // (JIT, timing and guest behaviour are unchanged).
                {
                    static MD: std::sync::Mutex<Option<Vec<(u64, u32, u32, String)>>> = std::sync::Mutex::new(None);
                    let mut g = MD.lock().unwrap();
                    let v = g.get_or_insert_with(|| std::env::var("METAEMU_MEMDUMP_AT").ok().map(|v| v.split(',').filter_map(|e| {
                        let p: Vec<&str> = e.split(':').collect();
                        Some((p.first()?.parse().ok()?, u32::from_str_radix(p.get(1)?.trim_start_matches("0x"), 16).ok()?, u32::from_str_radix(p.get(2)?.trim_start_matches("0x"), 16).ok()?, p.get(3)?.to_string()))
                    }).collect()).unwrap_or_default());
                    let ic = cpu.instruction_count;
                    v.retain(|(at, a, l, f)| {
                        if ic < *at { return true; }
                        let buf: Vec<u8> = (0..*l).map(|i| cpu.memory.read8(a.wrapping_add(i)).unwrap_or(0)).collect();
                        let _ = std::fs::write(f, buf);
                        println!("[MEMDUMP] {:08x}+{:x} -> {} @ {}", a, l, f, ic);
                        false
                    });
                }
                // Fire panel events at the correct CPU instruction count
        let ic = cpu.instruction_count;
        while let Some(&(fire_at, _)) = panel_script.front() {
            if fire_at > ic { break; }
            let (_, acts) = panel_script.pop_front().unwrap();
            use metaemu_core::peripherals::emu_strap::{panel_encoder, panel_ladder};
            for a in &acts {
                match a.as_str() {
                    "e+" => { panel_encoder(0, 1); println!("[PANEL-CLI] e+ @ {}", ic); }
                    "e-" => { panel_encoder(0, -1); println!("[PANEL-CLI] e- @ {}", ic); }
                    "v+" => { panel_encoder(1, 1); println!("[PANEL-CLI] v+ @ {}", ic); }
                    "v-" => { panel_encoder(1, -1); println!("[PANEL-CLI] v- @ {}", ic); }
                    "rel" => { panel_ladder(1, None); panel_ladder(2, None); }
                    s if s.starts_with("ladder:") => {
                        let p: Vec<&str> = s.split(':').collect();
                        if let (Some(c), Some(i)) = (p.get(1).and_then(|x| x.parse().ok()), p.get(2).and_then(|x| x.parse().ok())) {
                            panel_ladder(c, Some(i)); println!("[PANEL-CLI] {} @ {}", s, ic);
                        }
                    }
                    "sel" => { panel_ladder(1, Some(3)); println!("[PANEL-CLI] sel @ {}", ic); }
                    "selrel" => { panel_ladder(1, None); }
                    "menu" => { panel_ladder(1, Some(1)); println!("[PANEL-CLI] menu @ {}", ic); }
                    "mode" => { panel_ladder(1, Some(0)); println!("[PANEL-CLI] mode @ {}", ic); }
                    "alarm" => { panel_ladder(2, Some(3)); println!("[PANEL-CLI] alarm @ {}", ic); }
                    "back" => { panel_ladder(2, Some(0)); println!("[PANEL-CLI] back @ {}", ic); }
                    _ => {}
                }
            }
            if acts.iter().any(|x| x == "sel") { panel_ladder(1, None); }
        }

        let reason = cpu.step()?;
        // A step can run a whole block (METAEMU_JIT): count real instructions.
        executed = cpu.instruction_count - ic0;

        match reason {
            StopReason::None => {}
            StopReason::Breakpoint => {
                println!("
Breakpoint hit at {:08X}", cpu.active_regs_ref().pc);
                if dump_regs { print_regs(&cpu); }
                if !step { break; }
            }
            StopReason::SingleStep => {
                if dump_regs { print_regs(&cpu); }
                println!("Step: PC={:08X}", cpu.active_regs_ref().pc);
                if !step { break; }
            }
            StopReason::Halt => {
                println!("
CPU halted");
                break;
            }
            StopReason::Exception(e) => {
                println!("
Exception: {:?}", e);
                if dump_regs { print_regs(&cpu); }
                break;
            }
            StopReason::InvalidInstruction(instr) => {
                println!("
Invalid instruction {:08X} at {:08X}", instr, cpu.active_regs_ref().pc);
                if dump_regs { print_regs(&cpu); }
                break;
            }
        }

        if executed >= next_print {
            next_print += 1_000_000;
            status_line(&cpu, executed);
            use std::io::{self, Write};
            io::stdout().flush()?;
        }
        // METAEMU_LCD_TRACE=1: log every front-panel framebuffer change (checked
        // every 1M insns) with instruction count, emulated time and wall time;
        // METAEMU_LCD_TRACE=prefix also saves each frame as prefix_<insn>.pgm.
        if executed >= next_drain {
            next_drain += 1_000_000; lcd_trace(&cpu, executed); audio_drain(&cpu, &mut audio_sink)?; }
    }
    audio_finish(&cpu, &mut audio_sink)?;

    status_end();
    println!("

Final state (after {} instructions):", executed);
    print_regs(&cpu);
    println!("Cycles: {}", cpu.cycle_count);
    dump_panel_pbm(&cpu);
    dump_mem_env(&cpu);
    if std::env::var("METAEMU_ROM_TRACE").is_ok() { eprintln!("{}", cpu.uart_report()); }
    if let Some((pc, log)) = &cpu.pc_write_log {
        eprintln!("writes at {:08x}: {}", pc, log.len());
        let mut last = 0u64;
        for &(n, a, v) in log.iter().take(40) { eprintln!("  +{} insns [{:08x}] <- {:08x}", n - last, a, v); last = n; }
    }

    if let Some(out) = save_flash {
        if cpu.save_flash(&out)? { println!("flash saved to {}", out.display()); } else { println!("flash unchanged, {} not written", out.display()); }
    }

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

fn print_regs(cpu: &MetaCpu) {    let r = cpu.active_regs_ref();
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
        if i as u8 != cpu.active_thread {
            for (name, u) in [("D0", &r.d0), ("D1", &r.d1), ("A0", &r.a0), ("A1", &r.a1)] {
                print!("       {}:", name);
                for k in 0..8 { print!(" {:08X}", u[k]); }
                println!();
            }
        }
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
/// Convert a raw AT45DB 528-byte-page dump into a flat firmware image by
/// stripping the 8-byte block trailer (next pointer + flags + CRC16) that
/// follows every 120 data bytes. This is the layout imageA exposes for a DFU
/// upload, and matches the flat binary produced by `metaemu-isu-to-sap`.
fn de_page_at45(raw: &[u8]) -> Vec<u8> {
    const PAGE: usize = 528;
    const DATA: usize = 120;
    let mut out = Vec::with_capacity(raw.len() / PAGE * DATA);
    for page in raw.chunks(PAGE) {
        out.extend_from_slice(&page[..page.len().min(DATA)]);
    }
    out
}

/// ISU -> SAP transform (same as metaemu-isu-to-sap): drop the 0x7C-byte
/// ISU header and append the 4-byte MD5 stored at 0x6C.
fn isu_to_sap(isu: &[u8]) -> Vec<u8> {
    if isu.len() < 124 { return isu.to_vec(); }
    let mut sap = Vec::with_capacity(isu.len() - 76 + 4);
    sap.extend_from_slice(&isu[76..isu.len() - 16]);
    sap.extend_from_slice(&isu[108..112]);
    sap
}

/// Boot image A in full LLE and act as a USB DFU host.
fn run_dfu(flash: &PathBuf, download: Option<PathBuf>, upload: Option<PathBuf>, max_len: usize,
           status_only: bool, save_flash: Option<PathBuf>, verbose: bool, force: bool) -> anyhow::Result<()> {
    use metaemu_core::usb_host::UsbHost;
    // Validate the download file before booting the emulator.
    let dl_image = match &download {
        Some(p) => {
            let img = fs::read(p)?;
            if !force { metaemu_core::usb_host::check_sap(&img).map_err(|e| anyhow::anyhow!("{}: {} (use --force to override)", p.display(), e))?; }
            Some(img)
        }
        None => None,
    };
    let flash_str = flash.to_str().ok_or_else(|| anyhow::anyhow!("invalid path"))?;
    let mut cpu = metaemu_core::create_cpu_from_flash_lle_mode(flash_str, true, None)?;
    let mut host = UsbHost { verbose, ..Default::default() };
    let t0 = std::time::Instant::now();
    host.attach(&mut cpu)?;
    host.enumerate(&mut cpu)?;
    let st = host.get_status(&mut cpu)?;
    println!("DFU status: {}", st);
    let result = if status_only {
        Ok(())
    } else if let Some(path) = download {
        let image = dl_image.unwrap_or_default();
        println!("DFU download {} ({} bytes, wTransferSize {})", path.display(), image.len(), host.transfer_size);
        host.download(&mut cpu, &image).map(|st| println!("DFU download OK: {}", st))
    } else if let Some(path) = upload {
        println!("DFU upload -> {} (wTransferSize {})", path.display(), host.transfer_size);
        host.upload(&mut cpu, max_len).and_then(|img| {
            fs::write(&path, &img)?;
            println!("DFU upload OK: {} bytes", img.len());
            Ok(())
        })
    } else {
        Err(anyhow::anyhow!("specify --download FILE, --upload FILE or --status"))
    };
    if let Some(out) = save_flash {
        if let Some(p) = cpu.memory.get_peripheral(0x0200_1000) {
            if let Some(fsb) = p.lock().unwrap().fsb() {
                if let Some(data) = fsb.lock().unwrap().at45_data() { fs::write(&out, data)?; println!("flash saved to {}", out.display()); }
            }
        }
    }
    println!("{} instructions, {:.1}s", cpu.instruction_count, t0.elapsed().as_secs_f32());
    result
}

fn lcd_trace(cpu: &MetaCpu, executed: u64) {
    use std::sync::{Mutex, OnceLock};
    static ST: OnceLock<Option<(String, Mutex<(u64, std::time::Instant)>)>> = OnceLock::new();
    let Some((prefix, last)) = ST.get_or_init(|| std::env::var("METAEMU_LCD_TRACE").ok()
        .map(|v| (v, Mutex::new((0, std::time::Instant::now()))))).as_ref() else { return };
    let Some(fb) = cpu.memory.get_peripheral(metaemu_core::peripherals::st7565::LCD_PANEL_BASE)
        .and_then(|p| p.lock().unwrap().framebuffer_copy()) else { return };
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    fb.hash(&mut h);
    let hv = h.finish();
    let mut l = last.lock().unwrap();
    if hv == l.0 { return; }
    l.0 = hv;
    let lit = fb.iter().map(|b| b.count_ones()).sum::<u32>();
    eprintln!("[LCD] change at insn={} emu={:.3}s wall={:.1}s lit_px={}", executed, cpu.emulated_us() as f64 / 1e6, l.1.elapsed().as_secs_f64(), lit);
    if prefix != "1" {
        let mut img = b"P5\n128 64\n255\n".to_vec();
        for y in 0..64 { for x in 0..128 { img.push(if fb[(y / 8) * 128 + x] >> (y % 8) & 1 != 0 { 255 } else { 0 }); } }
        let _ = std::fs::write(format!("{}_{:010}.pgm", prefix, executed), img);
    }
}

fn dump_mem_env(cpu: &MetaCpu) {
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
    if let Some(r) = cpu.hle_report() { eprint!("{}", r); }
    if let Some(r) = cpu.probe_report() { eprint!("{}", r); }
    if let Some(r) = cpu.callwatch_report() { eprint!("{}", r); }
    // METAEMU_LCD_DUMP=file.pgm: save the front-panel framebuffer (128x64) at exit.
    if let Ok(path) = std::env::var("METAEMU_LCD_DUMP") {
        if let Some(fb) = cpu.memory.get_peripheral(metaemu_core::peripherals::st7565::LCD_PANEL_BASE)
            .and_then(|p| p.lock().unwrap().framebuffer_copy())
        {
            let mut img = format!("P5\n128 64\n255\n").into_bytes();
            for y in 0..64 { for x in 0..128 { img.push(if fb[(y / 8) * 128 + x] >> (y % 8) & 1 != 0 { 255 } else { 0 }); } }
            if std::fs::write(&path, img).is_ok() { println!("[LCD] framebuffer -> {}", path); }
        }
    }
    // METAEMU_DUMP_MEM=addr:len:file[,addr:len:file...] (hex addr/len): dump memory at exit.
    if let Ok(spec) = std::env::var("METAEMU_DUMP_MEM") {
        for e in spec.split(',') {
            let p: Vec<&str> = e.split(':').collect();
            if p.len() != 3 { continue; }
            let (Ok(a), Ok(l)) = (u32::from_str_radix(p[0].trim_start_matches("0x"), 16), u32::from_str_radix(p[1].trim_start_matches("0x"), 16)) else { continue };
            let buf: Vec<u8> = (0..l).map(|i| cpu.memory.read8(a.wrapping_add(i)).unwrap_or(0)).collect();
            if std::fs::write(p[2], &buf).is_ok() { println!("[DUMP] {:08x}+{:x} -> {}", a, l, p[2]); }
        }
    }
}

/// METAEMU_PANEL_PBM=<file>: at exit, write the front-panel framebuffer (the
/// first display peripheral that has one) as a 1bpp PBM, for checking the
/// display without the SDL UI.
fn dump_panel_pbm(cpu: &metaemu_core::cpu::MetaCpu) {
    let Some(path) = std::env::var_os("METAEMU_PANEL_PBM") else { return };
    dump_panel_to(cpu, std::path::Path::new(&path));
}

/// METAEMU_PANEL_PBM_AT=insn[,insn...] (with METAEMU_PANEL_PBM=<file>): also
/// dump the panel at those instruction counts, to <file>.<insn>.
fn dump_panel_at(cpu: &metaemu_core::cpu::MetaCpu, next: &mut std::collections::VecDeque<u64>) {
    while let Some(&at) = next.front() {
        if cpu.instruction_count < at { break; }
        next.pop_front();
        if let Some(base) = std::env::var_os("METAEMU_PANEL_PBM") {
            let mut p = std::path::PathBuf::from(base).into_os_string();
            p.push(format!(".{}", at));
            dump_panel_to(cpu, std::path::Path::new(&p));
        }
    }
}

fn dump_panel_to(cpu: &metaemu_core::cpu::MetaCpu, path: &std::path::Path) {
    // Colour TFT mirror: written as a binary PPM (P6) instead.
    use metaemu_core::peripherals::tft_gpio::{TFT_PANEL_BASE, TFT_W, TFT_H};
    if let Some(p) = cpu.memory.get_peripheral(TFT_PANEL_BASE) {
        let mut p = p.lock().unwrap();
        let n = p.read32(TFT_PANEL_BASE + 4).unwrap_or(0);
        let fb = p.framebuffer_copy().unwrap_or_default();
        let mut out = format!("P6\n{} {}\n255\n", TFT_W, TFT_H).into_bytes();
        let mut lit = 0;
        for c in fb.chunks_exact(2) {
            let v = u16::from_le_bytes([c[0], c[1]]);
            lit += (v != 0) as usize;
            out.extend_from_slice(&[((v >> 11 & 31) * 255 / 31) as u8, ((v >> 5 & 63) * 255 / 63) as u8, ((v & 31) * 255 / 31) as u8]);
        }
        match std::fs::write(&path, out) {
            Ok(()) => eprintln!("[PANEL] tft_panel {}x{} RGB565, {} pixel bytes received, {} non-black pixels -> {:?}", TFT_W, TFT_H, n, lit, path),
            Err(e) => eprintln!("[PANEL] write {:?}: {}", path, e),
        }
        return;
    }
    let fb = [metaemu_core::peripherals::st7565::LCD_PANEL_BASE, 0x0204_0000]
        .iter()
        .find_map(|&b| cpu.memory.get_peripheral(b).and_then(|p| p.lock().unwrap().framebuffer_copy()));
    let Some(fb) = fb else { eprintln!("[PANEL] no display framebuffer"); return };
    if let Some(p) = cpu.memory.get_peripheral(metaemu_core::peripherals::st7565::LCD_PANEL_BASE) {
        let mut p = p.lock().unwrap();
        let b = metaemu_core::peripherals::st7565::LCD_PANEL_BASE;
        eprintln!("[PANEL] lcd_panel state={:#x} data_bytes={}", p.read32(b).unwrap_or(0), p.read32(b + 4).unwrap_or(0));
    }
    let (w, h) = (128usize, fb.len() * 8 / 128);
    let mut out = format!("P1\n{} {}\n", w, h).into_bytes();
    let mut lit = 0;
    for y in 0..h {
        for x in 0..w {
            let on = fb[(y / 8) * w + x] >> (y % 8) & 1 == 1;
            lit += on as usize;
            out.extend_from_slice(if on { b"1 " } else { b"0 " });
        }
        out.push(b'\n');
    }
    match std::fs::write(&path, out) {
        Ok(()) => eprintln!("[PANEL] {}x{} framebuffer, {} pixels lit -> {:?}", w, h, lit, path),
        Err(e) => eprintln!("[PANEL] write {:?}: {}", path, e),
    }
}
