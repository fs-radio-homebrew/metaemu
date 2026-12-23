use crate::hw::{self, HwConfig};
use crate::{Memory, MetaCpu};
use std::sync::{Arc, Mutex};
use crate::flash::At45dbFlash;
use anyhow::{anyhow, Result};

/// Boot stage enum (re-export from cpu)
pub use crate::cpu::BootStage;

/// Clean-room replacement boot ROM image (build: `make -C rom`).
const CLEANROOM_ROM: &[u8] = include_bytes!("../../loaders/rom/rom.bin");
/// ROM reset entry (`rom_boot_entry`, rom.S .org 0x5000).
const ROM_RESET_PC: u32 = 0x8000_5000;

/// Load a core RAM image from core_loadscript.py output
pub fn load_core_image(memory: &mut Memory, map_path: &str) -> Result<()> {
    // The RAM image starts at CRT0 (or wherever the map's spans begin), but
    // flash code still reaches ROM services through the 0x8001xxxx API
    // veneers, which branch into the branch table at 0x80001FFC+off. Map the
    // clean-room ROM at 0x80000000 (same window the LLE boot uses) so those
    // calls land in ROM code instead of faulting on an unmapped fetch.
    let mut rom = CLEANROOM_ROM.to_vec();
    rom.resize(0x1_0000, 0);
    memory.add_region(crate::memory::MemRegion::rom(
        0x8000_0000,
        0x1_0000,
        "cleanroom_rom".to_string(),
        rom,
    ));
    memory.load_ram_image(map_path)
}

/// Create a MetaCpu from a `core_loadscript.py` RAM image (map.json + payload
/// spans).
///
/// The machine comes from `cfg`, the same `config/<id>.yaml` the flash boot
/// uses: there is no per-product device list in this file.
pub fn create_cpu_from_ram_image(
    map_path: &str,
    cfg: &HwConfig,
    usb_dir: Option<std::path::PathBuf>,
) -> Result<MetaCpu> {
    println!("[BOOT] RAM image {} -> product {} ({})", map_path, cfg.id, cfg.product);
    // A RAM image carries no dataflash: the AT45 model is simply empty.
    let hw = hw::build(cfg, Vec::new(), usb_dir)?;
    let mut memory = Memory::with_audio_path(hw.audio_path.clone());
    load_core_image(&mut memory, map_path)?;

    let peripherals = hw.peripherals;
    for p in &peripherals {
        let p_locked = p.lock().unwrap();
        let region = crate::memory::MemRegion::mmio(
            p_locked.base_addr(),
            p_locked.size(),
            p_locked.name().to_string(),
            p.clone()
        );
        memory.add_region(region);
    }

    let mut cpu = MetaCpu::new(memory, hw.irq.clone());
    cpu.fsb = hw.fsb.clone();

    // Kernel entry: CRT0 of the linked image, with the stack and the global
    // base pointer the image expects. These come from the map, not from the
    // product: every MEOS RAM image seen so far starts here.
    const RAM_IMAGE_ENTRY_PC: u32 = 0xB040_B000;
    const RAM_IMAGE_STACK: u32 = 0xB0AA_5000;
    const RAM_IMAGE_GBP: u32 = 0xB065_DA78;
    cpu.active_regs().a0[0] = RAM_IMAGE_STACK;
    cpu.active_regs().pc = RAM_IMAGE_ENTRY_PC;
    cpu.active_regs().a1[0] = RAM_IMAGE_GBP;
    cpu.active_regs().a0[1] = RAM_IMAGE_STACK;
    cpu.set_boot_stage(BootStage::CRT0);

    Ok(cpu)
}

/// Create a MetaCpu configured for 0037 from raw AT45DB flash dump
fn rd16(b: &[u8], o: usize) -> Result<u16> {
    b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]])).ok_or_else(|| anyhow!("script: read16 out of range at {:#x}", o))
}
fn rd32(b: &[u8], o: usize) -> Result<u32> {
    b.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])).ok_or_else(|| anyhow!("script: read32 out of range at {:#x}", o))
}

/// Full-LLE flash boot with an explicit boot-strap selection (`image_a` = USB DFU).
pub fn create_cpu_from_flash_lle_mode(flash_path: &str, image_a: bool, usb_dir: Option<std::path::PathBuf>) -> Result<MetaCpu> {
    // The UI passes --usb-dir explicitly; headless runs (metaemu-cli run-flash)
    // only ever set METAEMU_USB_DIR, so honour it here as the common default.
    let usb_dir = usb_dir.or_else(|| std::env::var_os("METAEMU_USB_DIR").map(std::path::PathBuf::from));
    println!("=== FULL LLE flash boot: {} (image {}) ===", flash_path, if image_a { "A/DFU" } else { "B" });
    let flash = At45dbFlash::from_file(flash_path)?;
    println!("[BOOT] flash: {} pages x 528 B = {} bytes", flash.num_pages(), flash.size());

    // Physical memory: on-chip ROM + RAM banks, all zero (the ROM fills them).
    const BANKS: [(u32, u32, &str); 6] = [
        (0x0400_0000, 0x0100_0000, "coremem_04000000"),
        (0x8001_0000, 0x0004_0000, "sram_80010000"), // to 0x80050000: 0067 loads code up to 0x80041324
        (0x8200_0000, 0x0001_0000, "sram_82000000"),
        // Audio/DSP shared RAM window used by the core (0x60004358..0x600043C0
        // descriptor block). Writes used to fall into unmodelled I/O registers
        // and byte reads always returned 0.
        (0x6000_0000, 0x0001_0000, "ram_60000000"),
        (0xB000_0000, 0x0200_0000, "ddr_b0000000"),
        (0xE000_0000, 0x0200_0000, "coremem_e0000000"),
    ];

    let core_id = hw::product_id_from_flash(&flash.data).ok_or_else(|| {
        anyhow!(
            "cannot identify the product: the flash name field (0x10800) is blank.\n\
             Choose the machine explicitly with --hw config/<id>.yaml (or METAEMU_HW_CONFIG),\n\
             or set METAEMU_CORE=<id> for a donor dump."
        )
    })?;
    let (path, cfg) = hw::resolve(core_id).ok_or_else(|| {
        anyhow!(
            "no hardware config for product {:04}: expected config/{:04}.yaml (search: METAEMU_HW_DIR, cwd, .., crate root, exe dir).",
            core_id, core_id
        )
    })?;
    println!("[BOOT] product {:04} ({}) -> hardware config {}", core_id, cfg.product, path.display());
    let hw = hw::build(&cfg, flash.data.clone(), usb_dir.clone())
        .map_err(|e| {
            eprintln!("[HW] {}: {}", path.display(), e);
            e
        })?;
    hw::keytable::load_from_flash(&flash.data);
    let cfg_attached_usb = hw.usb_attached;

    // Keys held at power-on (released on the next soft reset). The board config
    // declared the combination while building the machine.
    if crate::peripherals::boot_keys_dfu_from_env() {
        match crate::peripherals::dfu_keys() {
            Some((c1, c2)) => {
                println!("[BOOT] holding DFU key combination (ADC ch1={}, ch2={})", c1, c2);
                crate::peripherals::hold_dfu_keys(true);
            }
            None => eprintln!(
                "[BOOT] METAEMU_BOOT_KEYS=dfu: {} declares no boot.dfu_keys, so there is no key combination to hold",
                path.display()
            ),
        }
    }

    // Create Memory with the audio path the board config declares
    let mut memory = Memory::with_audio_path(hw.audio_path.clone());

    let mut rom = CLEANROOM_ROM.to_vec();
    rom.resize(0x1_0000, 0);
    memory.add_region(crate::memory::MemRegion::rom(0x8000_0000, 0x1_0000, "cleanroom_rom".to_string(), rom));
    for b in BANKS.iter() {
        memory.add_region(crate::memory::MemRegion::ram(b.0, b.1, b.2.to_string()));
    }

    let peripherals = hw.peripherals;
    for p in &peripherals {
        let mut pl = p.lock().unwrap();
        if let Some(strap) = pl.as_any_mut().downcast_mut::<crate::peripherals::EmuStrap>() {
            strap.flags = if image_a { crate::peripherals::BOOT_FLAGS_IMAGE_A } else { 0 };
        }
        memory.add_region(crate::memory::MemRegion::mmio(
            pl.base_addr(), pl.size(), pl.name().to_string(), p.clone()
        ));
    }

    // USB stick (FAT32 view of a host directory) on the EHCI host port.
    if let Some(usb_dir) = &usb_dir {
        if !cfg_attached_usb {
            crate::peripherals::attach_usb_stick(&peripherals, usb_dir);
        }
    }

    // Core-memory port: give it access to SRAM/DDR and a physical read hook.
    let sram_bank = memory.regions().find(|r| r.base == 0x8001_0000).and_then(|r| r.data.clone());
    let ddr_bank = memory.regions().find(|r| r.base == 0xB000_0000).and_then(|r| r.data.clone());
    let memory_snapshot: Vec<(u32, u32, Vec<u8>)> = memory.regions().filter_map(|r| r.data.as_ref().map(|d| (r.base, r.size, d.clone()))).collect();
    for p in &peripherals {
        let mut pl = p.lock().unwrap();
        if let Some(core_mem) = pl.as_any_mut().downcast_mut::<crate::peripherals::coremem_port::CoreMemPort>() {
            if let Some(sram) = &sram_bank {
                core_mem.add_ram(Arc::new(Mutex::new(sram.clone())), 0x8001_0000, 0x0004_0000);
            }
            if let Some(ddr) = &ddr_bank {
                core_mem.add_ram(Arc::new(Mutex::new(ddr.clone())), 0xB000_0000, 0x0200_0000);
            }
            let snapshot = memory_snapshot.clone();
            core_mem.set_read_phys(Arc::new(move |addr: u32| {
                for (base, size, data) in &snapshot {
                    if *base <= addr && addr + 4 <= *base + *size {
                        let off = (addr - *base) as usize;
                        return u32::from_le_bytes([data[off], data[off+1], data[off+2], data[off+3]]);
                    }
                }
                0
            }));
        }
    }

    let irq_controller = peripherals.iter().find_map(|p| p.lock().unwrap().irq_controller())
        .ok_or_else(|| anyhow!("no IRQ controller in peripheral set"))?;
    let fsb = peripherals.iter().find_map(|p| p.lock().unwrap().fsb());

    let mut cpu = MetaCpu::new(memory, irq_controller);
    cpu.fsb = fsb.clone();

    // METAEMU_SYNTHPROBE=dir: on the first 0037 MP3 synthesis call (0xB008842C,
    // ch0) run impulse probes through the real routine via guest_call and dump
    // PCM + V ring per probe, then restore memory and continue.
    if let Ok(dir) = std::env::var("METAEMU_SYNTHPROBE") {
        let mut done = false;
        cpu.add_fix_hook(0xB008_842C, Box::new(move |cpu: &mut MetaCpu| {
            if done { return; }
            let t = cpu.active_thread as usize;
            let r = cpu.threads[t].regs.clone();
            let (s_in, out) = (r.d1[3], r.d1[2]);
            if s_in != 0x8200_36C8 { return; }
            done = true;
            let save = |cpu: &MetaCpu, a: u32, n: u32| -> Vec<u32> { (0..n).map(|i| cpu.memory.read32(a + 4 * i).unwrap_or(0)).collect() };
            let (m0, m0n) = (0x8200_0000u32, 0x6000u32 / 4);
            let (o0, o0n) = (out, 0x1200u32 / 4);
            let snap_m = save(cpu, m0, m0n);
            let snap_o = save(cpu, o0, o0n);
            let amp: i32 = std::env::var("METAEMU_SYNTHPROBE_AMP").ok().and_then(|v| v.parse().ok()).unwrap_or(1 << 26);
            for k in 0..33u32 {
                // restore, zero V rings + input spectrum (both channels)
                for (i, v) in snap_m.iter().enumerate() { let _ = cpu.memory.write32(m0 + 4 * i as u32, *v); }
                for a in (0x8200_0000u32..0x8200_2000).step_by(4) { let _ = cpu.memory.write32(a, 0); }
                for a in (0x8200_36C8u32..0x8200_36C8 + 0x1200).step_by(4) { let _ = cpu.memory.write32(a, 0); }
                if k < 32 { let _ = cpu.memory.write32(0x8200_36C8 + 4 * 18 * k, amp as u32); }
                let mut pcm = Vec::new();
                let mut vr = Vec::new();
                for c in 0..3u32 {
                    let saved = cpu.threads[t].regs.clone();
                    let res = cpu.guest_call(t, 0xB008_842C, [s_in + 0x18 * c, r.d0[3], out + 0x600 * c, r.d0[2], r.d1[1]]);
                    cpu.threads[t].regs = saved;
                    if let Err(e) = res { eprintln!("[SYNTHPROBE] k={} call {} failed: {}", k, c, e); }
                    for i in 0..192u32 { pcm.extend_from_slice(&cpu.memory.read32(out + 0x600 * c + 8 * i).unwrap_or(0).to_le_bytes()); }
                    for a in (0x8200_0000u32..0x8200_1000).step_by(4) { vr.extend_from_slice(&cpu.memory.read32(a).unwrap_or(0).to_le_bytes()); }
                    if k == 0 {
                        let o: Vec<u8> = (0..0x2000u32).flat_map(|i| cpu.memory.read32(out.wrapping_sub(0x800) + 4 * i).unwrap_or(0).to_le_bytes()).collect();
                        let _ = std::fs::write(format!("{}/outwin.{}", dir, c), o);
                        let _ = std::fs::write(format!("{}/regs.{}", dir, c), format!("{:08x?}\n{:08x?}\n{:08x?}\n{:08x?}\n", r.d0, r.d1, r.a0, r.a1));
                    }
                }
                let _ = std::fs::write(format!("{}/pcm.{}", dir, k), pcm);
                let _ = std::fs::write(format!("{}/v.{}", dir, k), vr);
            }
            for (i, v) in snap_m.iter().enumerate() { let _ = cpu.memory.write32(m0 + 4 * i as u32, *v); }
            for (i, v) in snap_o.iter().enumerate() { let _ = cpu.memory.write32(o0 + 4 * i as u32, *v); }
            eprintln!("[SYNTHPROBE] done -> {}", dir);
        }));
    }

    // METAEMU_NO_FW_LOG=1 (0037): keep the firmware debug log disabled. The
    // log setter 0xB0099E54 (SETB [GbP+0x14150],D1Ar1) is forced to 0, so
    // printf never goes through the kernel channel 0x1F to T2. Diagnostic
    // workaround for the RPC/log/pool deadlock described in docs/DSP_H11.md.
    if std::env::var_os("METAEMU_NO_FW_LOG").is_some() {
        cpu.add_fix_hook(0xB009_9E54, Box::new(|cpu: &mut MetaCpu| {
            if cpu.memory.read32(0xB009_9E60).ok() == Some(0xB61A_0220) || true {
                let t = cpu.active_thread as usize;
                cpu.threads[t].regs.d1[3] = 0;
            }
        }));
    }

    // NOTE: a former "MP3 bit-reservoir" fix hook at 0xB00A4930 was removed:
    // that address is mid-function in the ALAC adaptive-Golomb decoder
    // (ag_dec, fn 0xB00A46A4), not MP3, and the hook patched +300 into code
    // addresses (0xB00A4800/4900/5000). See docs/DSP_H11.md.

    // Reset: only thread 0 runs, from the ROM reset entry. T1..T3 stay
    // disabled until the firmware starts them through TXENABLE.
    for t in 0..crate::NUM_HW_THREADS {
        cpu.threads[t].running = false;
        cpu.threads[t].halted = true;
    }
    cpu.threads[0].running = true;
    cpu.threads[0].halted = false;
    cpu.threads[0].regs.pc = ROM_RESET_PC;
    cpu.threads[0].regs.ct[0] = (0xC << 12) | 1; // TXENABLE
    cpu.active_thread = 0;
    cpu.set_boot_stage(BootStage::Init);
    Ok(cpu)
}

/// Alias of [`create_cpu_from_flash_lle_mode`] (the ROM path is the only path).
pub fn create_cpu_from_flash_lle_rom(flash_path: &str, usb_dir: Option<std::path::PathBuf>) -> Result<MetaCpu> {
    create_cpu_from_flash_lle_mode(flash_path, crate::peripherals::boot_image_a_from_env(), usb_dir)
}

/// Full-LLE boot with an explicit boot-strap selection (`image_a` = USB DFU).
pub fn create_cpu_from_flash_lle(flash_path: &str, usb_dir: Option<std::path::PathBuf>) -> Result<MetaCpu> {
    create_cpu_from_flash_lle_mode(flash_path, crate::peripherals::boot_image_a_from_env(), usb_dir)
}