use crate::{Memory, MetaCpu, create_peripherals_0037, create_peripherals_0286};
use std::sync::{Arc, Mutex};
use crate::flash::At45dbFlash;
use anyhow::{anyhow, Result};

/// Boot stage enum (re-export from cpu)
pub use crate::cpu::BootStage;

/// Load a core RAM image from core_loadscript.py output
pub fn load_core_image(memory: &mut Memory, map_path: &str) -> Result<()> {
    memory.load_ram_image(map_path)
}

/// Create a MetaCpu configured for 0037 (Roberts iStream2) from RAM image
pub fn create_cpu_0037(map_path: &str) -> Result<MetaCpu> {
    let mut memory = Memory::new();
    load_core_image(&mut memory, map_path)?;

    let irq_controller = Arc::new(Mutex::new(crate::peripherals::SystemIrqController::new()));
    let peripherals = create_peripherals_0037(None);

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

    let mut cpu = MetaCpu::new(memory, irq_controller);

    cpu.active_regs().a0[0] = 0xB0AA5000;
    cpu.active_regs().pc = 0xB040B000;
    cpu.active_regs().a1[0] = 0xB065DA78;
    cpu.active_regs().a0[1] = 0xB0AA5000;
    cpu.set_boot_stage(BootStage::CRT0);

    Ok(cpu)
}

/// Create a MetaCpu for TRUE LLE boot from flash (0037 Roberts iStream2).
/// Starts from image B (init stage) at 0xE0000010 with AT45 flash access.
/// This bypasses the HLE loader and lets the CPU run the real boot process:
/// image B -> boot script -> stage 3 -> LZO decompress -> core load script.
pub fn create_cpu_from_flash_lle(flash_path: &str) -> Result<MetaCpu> {
    // Boot image selection is encoded in the ROM boot flags (a2 / D0Ar2),
    // which the CPU ROM sets before handing off to the stage2_loader:
    //   (flags >> 0x14) & 3 == 1  -> image A (USB DFU recovery)
    //   (flags >> 0x12) & 3 != 3  -> image B (normal boot)  [default]
    // METAEMU_BOOT_IMAGE=A selects image A (DFU); default is image B.
    let image_a = std::env::var("METAEMU_BOOT_IMAGE").map(|v| v.eq_ignore_ascii_case("a") || v.eq_ignore_ascii_case("dfu")).unwrap_or(false);
    create_cpu_from_flash_lle_mode(flash_path, image_a)
}

/// Create a MetaCpu for TRUE LLE boot from flash using the REAL ROM boot code.
/// Starts at the ROM boot entry (0x80005000), lets the ROM do hardware init,
/// chain loading, and register setup, then jump to stage2.
pub fn create_cpu_from_flash_lle_rom(flash_path: &str) -> Result<MetaCpu> {
    // Boot image selection via METAEMU_BOOT_IMAGE=A (DFU) or default (normal boot)
    let image_a = std::env::var("METAEMU_BOOT_IMAGE").map(|v| v.eq_ignore_ascii_case("a") || v.eq_ignore_ascii_case("dfu")).unwrap_or(false);
    println!("=== TRUE LLE Flash boot (ROM path) ===");
    let flash = At45dbFlash::from_file(flash_path)?;
    println!("[BOOT] flash: {} pages x 528 B = {} bytes", flash.num_pages(), flash.size());
    println!("[BOOT] image_a = {}", image_a);

    // Build RAM image with flash mapped for ROM access
    let mut memory = Memory::new();
    
    // Physical RAM banks (same as LLE mode)
    const BANKS: [(u32, u32, &str); 5] = [
        (0x0400_0000, 0x0100_0000, "coremem_04000000"),
        (0x8001_0000, 0x0003_0000, "sram_80010000"),
        (0x8200_0000, 0x0001_0000, "sram_82000000"),
        (0xB000_0000, 0x0200_0000, "ddr_b0000000"),
        (0xE000_0000, 0x0200_0000, "coremem_e0000000"),
    ];
    let mut banks: Vec<Vec<u8>> = BANKS.iter().map(|b| vec![0u8; b.1 as usize]).collect();
    
    // Load clean-room boot ROM
    let mut rom = CLEANROOM_ROM.to_vec();
    rom.resize(0x1_0000, 0);
    
    // Add all banks to memory
    let mut memory = Memory::new();
    memory.add_region(crate::memory::MemRegion::rom(0x8000_0000, 0x1_0000, "cleanroom_rom".to_string(), rom));
    for (b, data) in BANKS.iter().zip(banks) {
        let mut r = crate::memory::MemRegion::ram(b.0, b.1, b.2.to_string());
        r.data = Some(data);
        memory.add_region(r);
    }
    
    let peripherals = create_peripherals_0037(None);
    
    // Find RAM banks for CoreMemPort
    let sram_bank = memory.regions().find(|r| r.base == 0x8001_0000).and_then(|r| r.data.clone());
    let ddr_bank = memory.regions().find(|r| r.base == 0xB000_0000).and_then(|r| r.data.clone());
    
    for p in &peripherals {
        let pl = p.lock().unwrap();
        memory.add_region(crate::memory::MemRegion::mmio(
            pl.base_addr(), pl.size(), pl.name().to_string(), p.clone()
        ));
    }
    
    // Wire CoreMemPort
    let memory_snapshot: Vec<(u32, u32, Vec<u8>)> = memory.regions().filter_map(|r| r.data.as_ref().map(|d| (r.base, r.size, d.clone()))).collect();
    for p in &peripherals {
        let mut pl = p.lock().unwrap();
        if pl.name() == "core-memory port" {
            if let Some(core_mem) = pl.as_any_mut().downcast_mut::<crate::peripherals::coremem_port::CoreMemPort>() {
                if let Some(sram) = &sram_bank {
                    core_mem.add_ram(Arc::new(Mutex::new(sram.clone())), 0x8001_0000, 0x0003_0000);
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
    }
    
    let irq_controller = peripherals.iter().find_map(|p| {
        let pl = p.lock().unwrap();
        pl.irq_controller()
    }).unwrap();
    
    let fsb = peripherals.iter().find_map(|p| p.lock().unwrap().fsb());
    
    let mut cpu = MetaCpu::new(memory, irq_controller);
    cpu.fsb = fsb;
    
    // Start at ROM boot entry (0x80005000)
    // The ROM boot code will run and return stage2 entry in D0Re0.
    // We need to pass the boot mode (image_a) via registers for stage2.
    // D0Ar2 = 0 for normal boot, 0x100000 for DFU (image A)
    // D1RtP = 0xE0001D88 for imageB .data destination
    cpu.threads[0].running = true;
    cpu.threads[0].regs.a0[0] = 0xE001_B000; // A0StP (stack, grows up)
    cpu.threads[0].regs.pc = 0x8000_5000;    // ROM boot entry
    cpu.threads[0].regs.ct[0] = (0 << 8) | 0xC << 12 | 1; // TXENABLE
    // Pass boot mode in a register that the trampoline will use
    cpu.threads[0].regs.d0[5] = if image_a { 0x10_0000 } else { 0 }; // D0.5 = boot mode (stage2 reads D0.5)
    // D1RtP = stage2 loader entry: _rom_boot() returns straight into it
    // (the trampoline's "MOV PC,D1RtP" is the fallback path).
    cpu.threads[0].regs.d1[4] = 0xE000_0000;
    // Stage2 first call uses D1RtP=0xE0000108 (set at 0x08-0x0C).
    // After first call returns, stage2 restores D1RtP from D1_7 at 0xF8 (MOV D1RtP,D1_7).
    // So D1_7 must contain the relocated copy func address (0xE0030108) for the second call.
    cpu.threads[0].regs.d1[7] = if image_a { 0xE003_0108 } else { 0xE000_1D88 };
    
    // Park other threads
    const IDLE_PC: u32 = 0xE00F_F000;
    for t in 1..4 {
        cpu.threads[t].running = true;
        cpu.threads[t].halted = true;
        cpu.threads[t].regs.a0[0] = 0xE001_B000 + (t as u32) * 0x1000;
        cpu.threads[t].regs.a0[1] = 0;
        cpu.threads[t].regs.a1[0] = 0;
        cpu.threads[t].regs.pc = IDLE_PC;
        cpu.threads[t].regs.ct[0] = (0 << 8) | 0xC << 12 | 1;
    }
    let _ = cpu.memory.write32(IDLE_PC, 0xA0FF_FFFE);
    
    cpu.active_thread = 0;
    cpu.rom_handoff = true;
    cpu.rom_handoff_image_a = image_a;
    cpu.set_boot_stage(BootStage::Init);
    
    Ok(cpu)
}

/// Where the ROM model places its boot-device descriptor (top of core memory,
/// outside the blob, the stage2 copy at 0xE0030000 and image B's stack).
/// Clean-room replacement boot ROM image (build: `make -C rom`).
const CLEANROOM_ROM: &[u8] = include_bytes!("../../rom/rom.bin");

const ROM_BOOT_DESC: u32 = 0xE00F_0000;

/// Build the LLE CPU, selecting image A (DFU) or image B (normal boot) via the
/// ROM boot flags handed to the stage2_loader in D0Ar2.
pub fn create_cpu_from_flash_lle_mode(flash_path: &str, image_a: bool) -> Result<MetaCpu> {
    println!("=== TRUE LLE Flash boot: {} ===", flash_path);
    let flash = At45dbFlash::from_file(flash_path)?;
    println!("[BOOT] flash: {} pages x 528 B = {} bytes", flash.num_pages(), flash.size());

    // Extract the chain (stage2_loader + image A + image B) from AT45 chain at 0x60000
    let flash_obj = At45dbFlash::from_file(flash_path)?;
    let chain_blob = flash_obj.read_block_chain(0x60000);
    let chain_blocks = chain_blob.len() / 120;
    println!("[BOOT] chain: {} blocks, {} bytes", chain_blocks, chain_blob.len());

    // Load kernel and decompressor from flash FSFS regions
    // AT45 address 0x300000 -> kernel at DDR 0xB0000000
    // AT45 address 0x400000 -> decompressor at SRAM 0x80010000
    let flash_data = &flash_obj.data;
    let mut kernel_data = vec![0u8; 0x80000];
    let mut decompressor_data = vec![0u8; 0x20000];
    
    let kernel_phys = flash_obj.at45_to_offset(0x300000) as usize;
    let decomp_phys = flash_obj.at45_to_offset(0x400000) as usize;
    
    let kernel_len = kernel_data.len().min(flash_data.len().saturating_sub(kernel_phys));
    let decomp_len = decompressor_data.len().min(flash_data.len().saturating_sub(decomp_phys));
    
    if kernel_phys + kernel_len <= flash_data.len() {
        kernel_data[..kernel_len].copy_from_slice(&flash_data[kernel_phys..kernel_phys + kernel_len]);
        eprintln!("[LOADER] Loaded kernel from AT45 0x300000 (phys 0x{:x}), {} bytes", kernel_phys, kernel_len);
    }
    if decomp_phys + decomp_len <= flash_data.len() {
        decompressor_data[..decomp_len].copy_from_slice(&flash_data[decomp_phys..decomp_phys + decomp_len]);
        eprintln!("[LOADER] Loaded decompressor from AT45 0x400000 (phys 0x{:x}), {} bytes", decomp_phys, decomp_len);
    }
    
    // Chain layout at 0xE0000000:
    // 0x00000..0x00EC0: stage2_loader (0xEC0 bytes)
    // 0x00EC0..0x20EC0: image A (USB DFU recovery, 0x20000)
    // 0x20EC0..0x22EC0: image B (0x2000 bytes)
    const STUB_SIZE: usize = 0xEC0;
    const IMG_A_SIZE: usize = 0x20000;
    const IMG_B_OFF: usize = 0x20EC0;
    const IMG_B_SIZE: usize = 0x2000;
    const LOAD_BASE: u32 = 0xE000_0000;
    const ENTRY_B: u32 = LOAD_BASE + 0x10; // image B second entry point
    
    if chain_blob.len() < STUB_SIZE + IMG_A_SIZE + IMG_B_SIZE {
        return Err(anyhow!("chain too small"));
    }
    
    // Build RAM image with the chain at 0xE0000000
    let mut memory = Memory::new();
    
    // Physical RAM banks
    const BANKS: [(u32, u32, &str); 5] = [
        (0x0400_0000, 0x0100_0000, "coremem_04000000"),
        (0x8001_0000, 0x0003_0000, "sram_80010000"),
        (0x8200_0000, 0x0001_0000, "sram_82000000"),
        (0xB000_0000, 0x0200_0000, "ddr_b0000000"), // 32 MiB SDRAM (LZO buffer reaches 0xB0BD9D0C)
        (0xE000_0000, 0x0200_0000, "coremem_e0000000"),
    ];
    let mut banks: Vec<Vec<u8>> = BANKS.iter().map(|b| vec![0u8; b.1 as usize]).collect();
    
    // Load the chain into the E0000000 bank
    let chain_len = STUB_SIZE + IMG_A_SIZE + IMG_B_SIZE;
    let e0000_bank_idx = BANKS.iter().position(|b| b.0 == 0xE000_0000).unwrap();
    let e0000_off = 0; // 0xE0000000 is the base of this bank
    banks[e0000_bank_idx][e0000_off..e0000_off + chain_len].copy_from_slice(&chain_blob[..chain_len]);
    // Debug: verify chain at s3init poll offset
    let poll_off = 0x3A68;
    let word = u32::from_le_bytes([
        banks[e0000_bank_idx][poll_off],
        banks[e0000_bank_idx][poll_off+1],
        banks[e0000_bank_idx][poll_off+2],
        banks[e0000_bank_idx][poll_off+3],
    ]);
    eprintln!("[LOADER] Chain at 0xE000{:04x} = {:08x}", poll_off, word);

    // Populate SRAM vector table at 0x80010000 (opt-in: METAEMU_ROM_VECTORS=1) (SRAM bank index 1) with pointers
    // to cleanroom ROM kernel API functions. This replaces the ROM boot-time
    // initialization that we bypass in LLE mode.
    let sram_bank_idx = BANKS.iter().position(|b| b.0 == 0x8001_0000).unwrap();
    let inject_vectors = std::env::var("METAEMU_ROM_VECTORS").is_ok();
    let mut put_vt = |offset: u32, target: u32| {
        let off = offset as usize;
        banks[sram_bank_idx][off..off + 4].copy_from_slice(&target.to_le_bytes());
    };
    // Map vector table entries to ROM kernel API stubs
if inject_vectors {
    put_vt(0x00a8, 0x8000_3000); // thunk_EXT_FUN_800100a8 -> rom_kapi_00a8
    put_vt(0x012c, 0x8000_3100); // thunk_EXT_FUN_8001012c -> rom_kapi_012c
    put_vt(0x016c, 0x8000_3200); // thunk_EXT_FUN_8001016c -> rom_kapi_016c
    put_vt(0x0184, 0x8000_3300); // thunk_EXT_FUN_80010184 -> rom_kapi_0184
    put_vt(0x0270, 0x8000_3400); // thunk_EXT_FUN_80010270 -> rom_kapi_0270
    put_vt(0x0274, 0x8000_3410); // thunk_EXT_FUN_80010274 -> rom_kapi_0274
    put_vt(0x027c, 0x8000_3420); // thunk_EXT_FUN_8001027c -> rom_kapi_027c
    put_vt(0x0284, 0x8000_3430); // thunk_EXT_FUN_80010284 -> rom_kapi_0284
    put_vt(0x0288, 0x8000_3440); // thunk_EXT_FUN_80010288 -> rom_kapi_0288
    put_vt(0x0300, 0x8000_3500); // thunk_EXT_FUN_80010300 -> rom_kapi_0300
    put_vt(0x0314, 0x8000_3600);
    } // thunk_EXT_FUN_80010314 -> rom_kapi_0314

    // Patch stage2 at 0x44 to NOT overwrite D1_7 (which we pre-load with 0xE0001D88).
    // 0x44: was MOV D1_7,D1RtP -> NOP (0x00000000)
    // This preserves D1_7=0xE0001D88 so stage2's restore at 0xF8 (MOV D1RtP,D1_7) works.
    // 0xF8 (MOV D1RtP,D1_7) and 0xFC (MOVT D0_8,#0xE000) + 0x100 (ADD D0_8,#0x10)
    // are left intact to set up the jump to imageB entry at 0xE0000010.
    // Patch imageB at 0x12C: fix MOV A1_2, D1RtP encoding (sn=4 for D1RtP instead of sn=6 for D1_6)
    // Chain offset: imageB starts at 0x20EC0, so 0x12C within imageB = 0x20EC0 + 0x12C = 0x20FEC
    if !image_a {
        let patch = |data: &mut [u8], off: usize, w: u32| data[off..off+4].copy_from_slice(&w.to_le_bytes());
        patch(&mut banks[e0000_bank_idx], 0x44, 0x0000_0000);  // NOP - preserve D1_7 (pre-loaded with 0xE0001D88)
        patch(&mut banks[e0000_bank_idx], 0x20FEC, 0xA320_8880); // MOV A1_2, D1RtP (correct encoding)
        // Debug: verify patches
        let verify = |off: usize| {
            let v = u32::from_le_bytes([
                banks[e0000_bank_idx][off],
                banks[e0000_bank_idx][off+1],
                banks[e0000_bank_idx][off+2],
                banks[e0000_bank_idx][off+3],
            ]);
            v
        };
        eprintln!("[LOADER] Patch verify: 0x44={:#x}, 0xF8={:#x}, 0xFC={:#x}, 0x20FEC={:#x}",
            verify(0x44), verify(0xF8), verify(0xFC), verify(0x20FEC));
    } else {
        // For imageA (DFU), patch the D1RtP setup at 0xBC-0xC0 (relocated to 0xE00300BC-0xE00300C0)
        // Original: MOVT D1RtP,#0xE000; ADD D1RtP,#0x0 -> D1RtP = 0xE0000000 (WRONG)
        // Fixed: MOVT D1RtP,#0xE003; ADD D1RtP,#0x108 -> D1RtP = 0xE0030108 (correct copy func addr)
        // Chain offset: stage2 at 0xE0030000 = chain offset 0. So 0xE00300BC = chain offset 0xBC
        let patch = |data: &mut [u8], off: usize, w: u32| data[off..off+4].copy_from_slice(&w.to_le_bytes());
        patch(&mut banks[e0000_bank_idx], 0xBC, 0x032B_0005); // MOVT D1RtP,#0xE003
        patch(&mut banks[e0000_bank_idx], 0xC0, 0x022C_8108); // ADD D1RtP,#0x108
        // Debug: verify patches
        let verify = |off: usize| {
            let v = u32::from_le_bytes([
                banks[e0000_bank_idx][off],
                banks[e0000_bank_idx][off+1],
                banks[e0000_bank_idx][off+2],
                banks[e0000_bank_idx][off+3],
            ]);
            v
        };
        eprintln!("[LOADER] Patch verify: 0xBC={:#x}, 0xC0={:#x}",
            verify(0xBC), verify(0xC0));
    }

    // ---- On-chip ROM model: boot-device descriptor (0x100 B) ----
    // The ROM hands stage2 (and, via stage2, image B) a pointer in D1Ar1 to
    // the descriptor of the boot device it booted from. Image B copies 0x100 B
    // from it (0xE0000164) and uses (reconstructed from image B):
    //   +136 flash address of the boot script   (= page-0 header word 2);
    //        image B loads it in D0.5 (0xE0000E64) and passes it as the
    //        AT45 address (D1Ar5) of every record read (0xE0000584)
    //   +96  flash read type 1..4; 1 = AT45 0xE8 continuous read,
    //        3 addr bytes (page<<10|byte) + 4 dummy
    //   +200 SPI config (= page-0 header word 3): bits[25:24] SPI port,
    //        bit8 transfer path, bit16 / bit12 / bit4 options
    // ROM code is not in the dump; values come from the page-0 header the
    // ROM itself parses (magic 0x01AA5500, hlen, script addr, SPI cfg).
    let hdr = |i: usize| -> u32 {
        let o = flash.at45_to_offset(i as u32 * 4);
        u32::from_le_bytes([flash.data[o], flash.data[o + 1], flash.data[o + 2], flash.data[o + 3]])
    };
    if hdr(0) != 0x01AA_5500 {
        return Err(anyhow!("page-0 boot header magic {:#x} != 0x01AA5500", hdr(0)));
    }
    let desc_off = (ROM_BOOT_DESC - 0xE000_0000) as usize;
    let mut put = |o: usize, v: u32| banks[e0000_bank_idx][desc_off + o..desc_off + o + 4].copy_from_slice(&v.to_le_bytes());
    put(136, hdr(2));
    put(96, 1);
    put(200, hdr(3));
    // Image B copies the descriptor to 0x04830000 (0xE000048C) and stage3
    // passes that pointer to the ROM callback table (0xE0003A68), so the
    // same 0x100-byte descriptor must also be visible in core-memory.
    let cm_base = BANKS.iter().position(|b| b.0 == 0x0400_0000).unwrap();
    let desc: Vec<u8> = banks[e0000_bank_idx][desc_off..desc_off + 0x100].to_vec();
    banks[cm_base][0x0030_0000..0x0030_0000 + 0x100].copy_from_slice(&desc);
    println!("[ROM] boot descriptor @ {:#x}: script={:#x} type=1 spicfg={:#x} (+ mirror @ 0x04830000)", ROM_BOOT_DESC, hdr(2), hdr(3));
    // Debug: verify chain data at 0xE002294C (offset 0x2294C in bank)
    let check_offset = 0x2294C;
    if check_offset + 4 <= banks[e0000_bank_idx].len() {
        let val = u32::from_le_bytes([
            banks[e0000_bank_idx][check_offset],
            banks[e0000_bank_idx][check_offset+1],
            banks[e0000_bank_idx][check_offset+2],
            banks[e0000_bank_idx][check_offset+3],
        ]);
        eprintln!("[LOADER] Verify E002294C = {:#x} (expected a300d020)", val);
    }
    
    // Debug: report SRAM vector table state after load (METAEMU_TRACE_MMIO).
    {
        let idx = BANKS.iter().position(|b| b.0 == 0x8001_0000).unwrap();
        let nz = banks[idx][0..0x400].iter().filter(|&&b| b != 0).count();
        println!("[LOADER] SRAM vector table @ 0x80010000: {} non-zero bytes in first 0x400", nz);
        for off in (0..0x400).step_by(4) {
            let v = u32::from_le_bytes([banks[idx][off], banks[idx][off+1], banks[idx][off+2], banks[idx][off+3]]);
            if v != 0 { println!("[LOADER]   VT[0x{:04x}] = {:#010x}", 0x10000 + off, v); }
        }
    }

    // Vector table patch (BNVR -> HLE ROM) disabled for LLE mode.
    // In LLE, the boot script DMA loads the real vectors into SRAM.
    // Re-enable only for HLE mode.
    
    // Fix thread pointer and return address for T2
    if let Some((_, data)) = BANKS.iter().zip(banks.iter_mut()).find(|(b, _)| b.0 == 0xB000_0000) {
        // Fix thread pointer at A1GbP-108 (b05b763c for T2)
        let src = 0xb05b75a0 - 0xB000_0000;
        let dst = 0xb05b763c - 0xB000_0000;
        if src + 4 <= data.len() && dst + 4 <= data.len() {
            let val = u32::from_le_bytes([data[src], data[src+1], data[src+2], data[src+3]]);
            if val != 0 {
                data[dst..dst+4].copy_from_slice(&0xb05bf030_u32.to_le_bytes());
            }
        }
        // Fix kernel object return address at offset 484 (0x1E4) = b05bf214
        let ret_offset = 0xb05bf214 - 0xB000_0000;
        if ret_offset + 4 <= data.len() {
            data[ret_offset..ret_offset+4].copy_from_slice(&0xb0375000_u32.to_le_bytes());
        }
    }
    
    // NOTE: previously we pre-loaded the raw AT45 boot-script records into SRAM
    // at 0x80010000 (an HLE shortcut for the old stage-3 reimplementation).
    // In the LLE boot, imageB reads and processes the boot script itself via
    // the real SPI1/FSB AT45 DMA and loads the next-stage code where it belongs,
    // so pre-seeding 0x80010000 only corrupted the hand-off target. Removed.
    
    // Add all banks to memory
    let mut memory = Memory::new();
    // Clean-room boot ROM (metaemu/rom, real META code, executed by the CPU).
    let mut rom = CLEANROOM_ROM.to_vec();
    rom.resize(0x1_0000, 0);
    memory.add_region(crate::memory::MemRegion::rom(0x8000_0000, 0x1_0000, "cleanroom_rom".to_string(), rom));
    for (b, data) in BANKS.iter().zip(banks) {
        let mut r = crate::memory::MemRegion::ram(b.0, b.1, b.2.to_string());
        // Override SRAM and DDR with preloaded data
        let final_data = if b.0 == 0x8001_0000 {
            let mut merged = data;
            let copy_len = decompressor_data.len().min(merged.len());
            merged[..copy_len].copy_from_slice(&decompressor_data[..copy_len]);
            Some(merged)
        } else if b.0 == 0xB000_0000 {
            let mut merged = data;
            let copy_len = kernel_data.len().min(merged.len());
            merged[..copy_len].copy_from_slice(&kernel_data[..copy_len]);
            Some(merged)
        } else {
            Some(data)
        };
        r.data = final_data;
        memory.add_region(r);
    }
    
    let peripherals = create_peripherals_0037(None);
    
    // Find RAM banks to give to CoreMemPort (script may be in SRAM or DDR)
    let sram_bank = memory.regions().find(|r| r.base == 0x8001_0000).and_then(|r| r.data.clone());
    let ddr_bank = memory.regions().find(|r| r.base == 0xB000_0000).and_then(|r| r.data.clone());
    
    for p in &peripherals {
        let pl = p.lock().unwrap();
        memory.add_region(crate::memory::MemRegion::mmio(
            pl.base_addr(), pl.size(), pl.name().to_string(), p.clone()
        ));
    }
    
    // 2. Build a complete snapshot of all RAM regions AFTER all peripherals have been added
    let memory_snapshot: Vec<(u32, u32, Vec<u8>)> = memory.regions().filter_map(|r| r.data.as_ref().map(|d| (r.base, r.size, d.clone()))).collect();
    
    // 3. Now wire CoreMemPort.read_phys to that complete snapshot
    for p in &peripherals {
        let mut pl = p.lock().unwrap();
        if pl.name() == "core-memory port" {
            if let Some(core_mem) = pl.as_any_mut().downcast_mut::<crate::peripherals::coremem_port::CoreMemPort>() {
                // 1. Add RAM banks (SRAM + DDR) directly to CoreMemPort
                if let Some(sram) = &sram_bank {
                    core_mem.add_ram(Arc::new(Mutex::new(sram.clone())), 0x8001_0000, 0x0003_0000);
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
    }
    
    let irq_controller = peripherals.iter().find_map(|p| {
        let pl = p.lock().unwrap();
        pl.irq_controller()
    }).unwrap();
    
    let fsb = peripherals.iter().find_map(|p| p.lock().unwrap().fsb());
    
    let mut cpu = MetaCpu::new(memory, irq_controller);
    cpu.fsb = fsb;
    
    // Start from the stage2_loader reset vector (0xE0000000), NOT image B.
    // Image B is linked for load base 0xE0000000 but sits at chain offset
    // 0x20EC0; the stage2_loader self-relocates to 0xE0030000 and then copies
    // image B down to 0xE0000000 before jumping to its entry (+0x10). Jumping
    // straight to image B at 0xE0020EC0 lands in a zero-padded region because
    // its absolute MOVT #0xe000 references assume base 0xE0000000.
    // Arguments match the ROM->stage2 hand-off:
    //   a1 (D1Ar1) = ROM boot struct pointer (0 = none)
    //   a2 (D0Ar2) = boot flags (0 = normal boot)
    //   a3 (D1Ar3) = end of loaded blob = 0xE0022EC0
    cpu.threads[0].running = false;
    cpu.threads[1].running = false;

    // Thread 0 runs the stage2_loader entry at 0xE0000000 (after ROM would have
    // loaded the blob via the 128-byte chain). The stage2_loader expects:
    //   D0Ar2 (D0.3) = boot mode (0 = normal, 1 = DFU recovery)
    //   D1Ar1 (D1.3) = ROM boot descriptor pointer (0xE000F000)
    //   D1RtP (D1.4) = return address (0 = none)
    //   A0StP (A0.0) = stack pointer (grows up)
    cpu.threads[0].running = true;
    cpu.threads[0].regs.a0[0] = 0xE001_B000; // A0StP (stack, grows up)
    cpu.threads[0].regs.pc = 0xE000_0000;    // stage2_loader entry 0 (inits D0.7=D1Ar3)

    // META ABI: D1Ar1=D1.3, D0Ar2=D0.3, D1Ar3=D1.2, D0Ar4=D0.2, D1Ar5=D1.1, D0Ar6=D0.1
    cpu.threads[0].regs.d1[3] = ROM_BOOT_DESC; // D1Ar1 = ROM boot-device descriptor
    cpu.threads[0].regs.d0[5] = if image_a { 0x10_0000 } else { 0 }; // D0.5 = boot mode (stage2 reads D0.5) (imageA DFU = 0x10000)
    cpu.threads[0].regs.d1[2] = 0xE002_2EC0; // D1Ar3 = end of loaded blob
    // D1RtP: the ROM hands imageB the address of its .data load area; imageB
    // uses it as the copy destination (A1.2 = D1RtP at 0xE0000130). With 0 the
    // copy targets address 0 and imageB loops forever.
    cpu.threads[0].regs.d1[4] = if image_a { 0 } else { 0xE000_1D88 };
    cpu.threads[0].regs.d1[5] = 0xE000_0000; // D1.5 = PIC load base (imageB reloc)
    // Stage2 clobbers D1RtP at 0x08-0x0C (MOVT D1RtP,#0xE000; ADD D1RtP,#0)
    // before saving it to D1_7 at 0x44. Pre-load D1_7 with the correct
    // copy func address for the SECOND call (relocated to 0xE0030108).
    // The first call uses D1RtP=0xE0000108 (set explicitly in stage2 at 0x08-0x0C).
    // After first call returns, stage2 restores D1RtP from D1_7 at 0xF8 (MOV D1RtP,D1_7).
    // So D1_7 must contain the relocated copy func address (0xE0030108) for the second call.
    cpu.threads[0].regs.d1[7] = if image_a { 0xE003_0108 } else { 0xE000_1D88 };
    cpu.threads[0].regs.ct[0] = (0 << 8) | 0xC << 12 | 1; // TXENABLE

    // Threads 1-3 (T1..T3): hardware threads exist but are halted until kicked.
    // They need stack pointers and a valid PC: the MEOS context switch restores
    // PC from the thread context, so a zero PC makes the kernel jump to 0x0.
    // Park them on a "spin forever" loop (B .) in core memory.
    const IDLE_PC: u32 = 0xE00F_F000;
    for t in 1..4 {
        cpu.threads[t].running = true;
        cpu.threads[t].halted = true;
        cpu.threads[t].regs.a0[0] = 0xE001_B000 + (t as u32) * 0x1000; // T1=E001C000, T2=E001D000, T3=E001E000
        cpu.threads[t].regs.a0[1] = 0; // A0FrP
        cpu.threads[t].regs.a1[0] = 0; // A1GbP
        cpu.threads[t].regs.pc = IDLE_PC; // park on B .
        cpu.threads[t].regs.ct[0] = (0 << 8) | 0xC << 12 | 1; // TXENABLE
    }

    // Park code for T1..T3: "B ." (branch to self).
    let _ = cpu.memory.write32(IDLE_PC, 0xA0FF_FFFE);
    cpu.active_thread = 0;
    cpu.set_boot_stage(BootStage::Stage2Load);
    cpu.set_boot_stage(BootStage::Stage2Load);

    Ok(cpu)
}

/// Create a MetaCpu configured for 0286 (DigitRadio 580) from RAM image
pub fn create_cpu_0286(map_path: &str) -> Result<MetaCpu> {
    let mut memory = Memory::new();
    load_core_image(&mut memory, map_path)?;

    let irq_controller = Arc::new(Mutex::new(crate::peripherals::SystemIrqController::new()));
    let peripherals = create_peripherals_0286(None);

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

    // Share the controller with the IRQ test source (if enabled).
    let irq_controller = peripherals.iter().find_map(|p| {
        let pl = p.lock().unwrap();
        pl.irq_controller()
    }).unwrap_or(irq_controller);
    let mut cpu = MetaCpu::new(memory, irq_controller);

    cpu.active_regs().a0[0] = 0xB0AA5000;
    cpu.active_regs().pc = 0xB040B000;
    cpu.active_regs().a1[0] = 0xB065DA78;
    cpu.active_regs().a0[1] = 0xB0AA5000;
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


