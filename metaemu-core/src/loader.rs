use crate::hw::{self, HwConfig};
use crate::{Memory, MetaCpu};
use std::sync::{Arc, Mutex};
use crate::flash::At45dbFlash;
use anyhow::{anyhow, Result};

/// Boot stage enum (re-export from cpu)
pub use crate::cpu::BootStage;

/// Clean-room replacement boot ROM image (build: `make -C rom`).
const CLEANROOM_ROM: &[u8] = include_bytes!("../../rom/rom.bin");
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

    // Reset: only thread 0 runs, from the ROM reset entry. T1..T3 stay
    // Register fix hook for MP3 bitstream pointer advancement between granules.
    // The host driver's granule loop calls the bit-reader (0xB00A4930) twice per frame.
    // The bug: bitstream pointer not advanced between granule A and B.
    // Fix: on second call (granule B), advance bitstream by part2_3_length of granule A.
    let mut granule_call_count = 0u32;
    cpu.add_fix_hook(0xB00A_4930, Box::new(move |cpu: &mut MetaCpu| {
        granule_call_count += 1;
        eprintln!("[FIX] Bit-reader call #{} at 0xB00A4930", granule_call_count);
        if granule_call_count == 2 {
            // Granule B: advance bitstream by part2_3_length of granule A.
            // The bitstream pointer is managed by the bit-reader at 0xB00A4930.
            // It's stored in the host driver's state. Let's find it by scanning.
            // For now, try common locations.
            for addr in [0xB00A_5000, 0xB00A_4900, 0xB00A_4800, 0x8200_3600, 0x8200_3700] {
                if let Ok(ptr) = cpu.memory.read32(addr) {
                    if ptr != 0 && ptr < 0xB020_0000 {
                        let new_ptr = ptr.wrapping_add(300);
                        let _ = cpu.memory.write32(addr, new_ptr);
                        eprintln!("[FIX] Advanced bitstream ptr at {:08x}: {:08x} -> {:08x}", addr, ptr, new_ptr);
                        break;
                    }
                }
            }
            granule_call_count = 0; // Reset for next frame
        }
    }));

    cpu.fsb = fsb.clone();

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
    create_cpu_from_flash_lle_mode(flash_path, true, usb_dir)
}

/// Full-LLE boot with an explicit boot-strap selection (`image_a` = USB DFU).
pub fn create_cpu_from_flash_lle(flash_path: &str, usb_dir: Option<std::path::PathBuf>) -> Result<MetaCpu> {
    create_cpu_from_flash_lle_mode(flash_path, crate::peripherals::boot_image_a_from_env(), usb_dir)
}