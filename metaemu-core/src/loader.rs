use crate::{Memory, MetaCpu, create_peripherals_0037, create_peripherals_0286};
use std::sync::{Arc, Mutex};
use crate::flash::{At45dbFlash, lzo1x_decompress};
use anyhow::{anyhow, Result};
use log::debug;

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
        (0xE000_0000, 0x0010_0000, "coremem_e0000000"),
    ];
    let mut banks: Vec<Vec<u8>> = BANKS.iter().map(|b| vec![0u8; b.1 as usize]).collect();
    
    // Load the chain into the E0000000 bank
    let chain_len = STUB_SIZE + IMG_A_SIZE + IMG_B_SIZE;
    let e0000_bank_idx = BANKS.iter().position(|b| b.0 == 0xE000_0000).unwrap();
    let e0000_off = 0; // 0xE0000000 is the base of this bank
    banks[e0000_bank_idx][e0000_off..e0000_off + chain_len].copy_from_slice(&chain_blob[..chain_len]);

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
    
    // Patch vector table in SRAM bank
    if let Some((_, data)) = BANKS.iter().zip(banks.iter_mut()).find(|(b, _)| b.0 == 0x8001_0000) {
        const BRANCH_TO_HLE: u32 = 0xA0FF_C7FF;
        let hle_vectors = [
            0x8001_00A8u32, 0x8001_00ACu32, 0x8001_00B0u32, 0x8001_00B4u32, 0x8001_00B8u32, 0x8001_00BCu32,
            0x8001_012Cu32, 0x8001_0130u32, 0x8001_0134u32, 0x8001_0140u32, 0x8001_0144u32, 0x8001_0178u32, 0x8001_017Cu32, 0x8001_0184u32, 0x8001_0188u32,
            0x8001_0268u32, 0x8001_026Cu32, 0x8001_0270u32, 0x8001_0274u32, 0x8001_027Cu32, 0x8001_0278u32, 0x8001_0280u32, 0x8001_0284u32, 0x8001_0288u32, 0x8001_028Cu32, 0x8001_0290u32, 0x8001_0294u32,
        ];
        for &vec in &hle_vectors {
            let offset = (vec - 0x8001_0000u32) as usize;
            if offset + 4 <= data.len() {
                data[offset..offset+4].copy_from_slice(&BRANCH_TO_HLE.to_le_bytes());
            }
        }
    }
    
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
    
    // Pre-load boot script record headers into SRAM at 0x8010_0000
    // (where core-mem port bank=0x11 maps to)
    // The script is at AT45 flash address 0xAA800, record headers are 32 bytes each
    // linked via 'next' field. We extract and place them contiguously.
    // Patch 'next' fields to be SRAM offsets from script_sram_base (divided by 4 for word_addr).
    let script_sram_base = 0x8010_0000u32;
    let sram_bank_base = 0x8001_0000u32;
    if let Some((_, sram_data)) = BANKS.iter().zip(banks.iter_mut()).find(|(b, _)| b.0 == 0x8001_0000) {
        let flash_data = std::fs::read("../dump/Roberts istream2 at45db 528 22nov24.BIN").unwrap_or_default();
        let mut addr = 0xAA800u32;
        let mut sram_offset = (script_sram_base - sram_bank_base) as usize;
        let mut prev_offset = 0usize;
        for _ in 0..5000 { // max records
            let page = addr >> 10;
            let byte = addr & 0x3FF;
            let flash_offset = (page as usize) * 528 + (byte as usize);
            if flash_offset + 32 > flash_data.len() { break; }
            let rec = &flash_data[flash_offset..flash_offset+32];
            if sram_offset + 32 > sram_data.len() { break; }
            sram_data[sram_offset..sram_offset+32].copy_from_slice(rec);
            let nxt = u32::from_le_bytes([rec[4], rec[5], rec[6], rec[7]]);
            // Patch next field to be word offset from script_sram_base
            // The core-mem port ctrl uses word_addr = (offset / 4)
            if nxt != 0 && nxt != addr {
                let next_sram_offset = prev_offset + 32;
                let next_word_addr = (next_sram_offset / 4) as u32;
                // Write patched next field (word_addr in bits 15:2 of ctrl)
                // But the firmware reads 'next' as AT45 address, then computes ctrl.
                // We can't easily patch this without knowing the firmware's computation.
                // Instead, patch 'next' to be the SRAM offset (byte) so firmware can use it directly.
                // Actually, the firmware at 0xE00032D0 reads 'next' via D0FrT++ (post-increment)
                // and uses it to compute the next record's address.
                // Let's patch 'next' to be the byte offset from script_sram_base.
                let patched_next = (next_sram_offset) as u32;
                sram_data[sram_offset+4..sram_offset+8].copy_from_slice(&patched_next.to_le_bytes());
            }
            if nxt == 0 || nxt == addr { break; }
            addr = nxt;
            prev_offset = sram_offset;
            sram_offset += 32;
        }
        println!("[BOOT] Pre-loaded boot script headers into SRAM at {:x}", script_sram_base);
    }
    
    // Add all banks to memory
    let mut memory = Memory::new();
    // Clean-room boot ROM (metaemu/rom, real META code, executed by the CPU).
    let mut rom = CLEANROOM_ROM.to_vec();
    rom.resize(0x1_0000, 0);
    memory.add_region(crate::memory::MemRegion::rom(0x8000_0000, 0x1_0000, "cleanroom_rom".to_string(), rom));
    for (b, data) in BANKS.iter().zip(banks) {
        let mut r = crate::memory::MemRegion::ram(b.0, b.1, b.2.to_string());
        r.data = Some(data);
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
    
    // Give CoreMemPort access to all RAM banks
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
                // Add all RAM regions for complete phys_addr coverage
                for (base, size, data) in &memory_snapshot {
                    if *base != 0x8001_0000 && *base != 0xB000_0000 {
                        core_mem.add_ram(Arc::new(Mutex::new(data.clone())), *base, *size);
                    }
                }
                // Fallback: direct memory read for any phys_addr (handles descriptor mirror, ROM, etc.)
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
    cpu.hle_rom_enabled = false; // LLE: the CPU executes the ROM image
    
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

    // Thread 0 (T2) runs the stage2_loader reset vector
    cpu.threads[0].running = true;
    cpu.threads[0].regs.a0[0] = 0xE002_43C8; // A0StP (stack, grows up)
    cpu.threads[0].regs.pc = 0xE000_0000; // stage2_loader reset vector
    // META ABI register numbering: D1Ar1=D1.3, D0Ar2=D0.3, D1Ar3=D1.2,
    // D0Ar4=D0.2, D1Ar5=D1.1, D0Ar6=D0.1 (verified on 5000 objdump MOVs).
    cpu.threads[0].regs.d1[3] = ROM_BOOT_DESC; // D1Ar1 = ROM boot-device descriptor
    // D0Ar2 = ROM boot flags: bit 0x14 field = 1 selects image A (DFU); 0 = image B.
    cpu.threads[0].regs.d0[3] = if image_a { 1u32 << 0x14 } else { 0 };
    cpu.threads[0].regs.d1[2] = 0xE002_2EC0; // D1Ar3 = end of loaded blob
    cpu.threads[0].regs.d1[4] = 0xE000_0000; // D1RtP = return to load base
    cpu.threads[0].regs.ct[0] = (0 << 8) | 0xC << 12 | 1; // TXENABLE

    // Thread 1 (T0) - halt
    cpu.threads[1].running = false;

    cpu.active_thread = 0;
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

/// Load homebrew ELF firmware
pub fn load_homebrew_elf(elf_path: &str) -> Result<(MetaCpu, u32)> {
    let mut memory = Memory::new();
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
    let entry = cpu.memory.load_elf(elf_path)?;

    cpu.active_regs().pc = entry;
    cpu.active_regs().a0[0] = 0xB0AA5000;
    cpu.active_regs().a1[0] = 0xB065DA78;
    cpu.active_regs().a0[1] = 0xB0AA5000;
    cpu.set_boot_stage(BootStage::Running);

    Ok((cpu, entry))
}

/// Create a MetaCpu configured for 0037 from raw AT45DB flash dump
/// Records of the core's own load script (inside the decompressed core).
/// See sdk/docs/CORE_LOAD.md and extra-tools/core_loadscript.py.
pub struct CoreScript {
    pub loads: Vec<(u32, usize, usize)>, // (dst VA, image offset, len)
    pub zeros: Vec<(u32, u32)>,          // (dst VA, size)
    pub threads: Vec<(u32, u32)>,        // (A0StP, PC) per hardware thread
}

fn rd16(b: &[u8], o: usize) -> Result<u16> {
    b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]])).ok_or_else(|| anyhow!("script: read16 out of range at {:#x}", o))
}
fn rd32(b: &[u8], o: usize) -> Result<u32> {
    b.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])).ok_or_else(|| anyhow!("script: read32 out of range at {:#x}", o))
}

pub fn parse_core_script(b: &[u8]) -> Result<CoreScript> {
    if rd32(b, 0)? != 0x01AA5500 {
        return Err(anyhow!("decompressed core: bad header {:#010x}", rd32(b, 0)?));
    }
    let mut cs = CoreScript { loads: vec![], zeros: vec![], threads: vec![] };
    let mut a = rd32(b, 8)?;
    let mut seen = std::collections::HashSet::new();
    while a != 0xFFFF_FFFF && seen.insert(a) {
        let r = a as usize;
        let (t, next) = (rd16(b, r)?, rd32(b, r + 4)?);
        match t {
            0 => {
                let (dst, src, ln) = (rd32(b, r + 8)?, rd32(b, r + 12)? as usize, rd16(b, r + 16)? as usize);
                if rd16(b, src)? != 0x8000 || rd16(b, src + 2)? as usize != ln {
                    return Err(anyhow!("LOAD record {:#x}: bad chunk header", a));
                }
                cs.loads.push((dst, src + 4, ln - 6));
            }
            4 => cs.zeros.push((rd32(b, r + 8)?, rd32(b, r + 12)?)),
            3 => {
                let (src, ln) = (rd32(b, r + 8)? as usize, rd16(b, r + 12)? as usize);
                let p = b.get(src + 4..src + ln - 2).ok_or_else(|| anyhow!("EXEC payload out of range"))?;
                let n = rd32(p, 0)? as usize;
                for i in 0..n { cs.threads.push((rd32(p, 4 + 16 * i)?, rd32(p, 8 + 16 * i)?)); }
            }
            5 => {} // register-write lists (clock/PLL/DDR init): no-op in the emulator
            _ => return Err(anyhow!("unknown load-script record type {} at {:#x}", t, a)),
        }
        a = next;
    }
    Ok(cs)
}

/// Boot the 0037 firmware from a raw AT45DB flash dump.
///
/// What is emulated here is the work of the flash bootloader (stage 3, see
/// sdk/docs/CORE_LOAD.md), done natively (HLE): read the LZO1X core from flash
/// page 725, decompress it, run the core's embedded load script (LOAD/ZERO)
/// and start the EXEC threads. The bootloader stages are not executed as META
/// code yet, because the CPU core cannot decode their instructions.
pub fn create_cpu_from_flash(flash_path: &str) -> Result<MetaCpu> {
    println!("=== Flash boot: {} ===", flash_path);
    let flash = At45dbFlash::from_file(flash_path)?;
    println!("[BOOT] flash: {} pages x 528 B = {} bytes", flash.num_pages(), flash.size());

    // Stage 3 parameters (0037 build, named table at 0x82000F58)
    const COMP_OFF: usize = 0x5D750; // page 725, linear 528-byte offset
    const COMP_SIZE: usize = 0x1D28BB;
    const DECOMP_SIZE: usize = 0x379D0C;
    let comp = flash.data_slice(COMP_OFF, COMP_SIZE);
    if comp.len() != COMP_SIZE {
        return Err(anyhow!("flash dump too small for the compressed core"));
    }
    let mut core = vec![0u8; DECOMP_SIZE];
    let n = lzo1x_decompress(comp, &mut core)?;
    println!("[BOOT] LZO1X: {} -> {} bytes (expected {})", COMP_SIZE, n, DECOMP_SIZE);
    if n != DECOMP_SIZE {
        return Err(anyhow!("decompressed size mismatch"));
    }

    let cs = parse_core_script(&core)?;
    println!("[BOOT] core load script: {} LOAD, {} ZERO, {} threads", cs.loads.len(), cs.zeros.len(), cs.threads.len());

    // Merge LOAD/ZERO targets into contiguous VA spans and build their contents.
    let mut items: Vec<(u32, u32)> = cs.loads.iter().map(|&(d, _, l)| (d, l as u32)).chain(cs.zeros.iter().copied()).collect();
    items.sort();
    let mut spans: Vec<(u32, u32)> = vec![];
    for (d, l) in items {
        match spans.last_mut() {
            Some(s) if d <= s.1 => s.1 = s.1.max(d + l),
            _ => spans.push((d, d + l)),
        }
    }

    // Physical RAM banks. Loaded spans that fall inside a bank are copied into
    // it, so the firmware can also use the RAM around them (stacks, heap, BSS).
    // ASSUME: bank sizes are not documented; chosen to cover every address the
    // boot chain and the load script use (DDR: decomp buffer ends at 0xB0BD9D0C).
    const BANKS: [(u32, u32, &str); 4] = [
        (0x8001_0000, 0x0003_0000, "sram_80010000"),
        (0x8200_0000, 0x0001_0000, "sram_82000000"),
        (0xB000_0000, 0x0200_0000, "ddr_b0000000"), // 32 MiB SDRAM (LZO buffer reaches 0xB0BD9D0C)
        (0xE000_0000, 0x0010_0000, "coremem_e0000000"),
    ];
    let mut banks: Vec<Vec<u8>> = BANKS.iter().map(|b| vec![0u8; b.1 as usize]).collect();
    let mut memory = Memory::new();
    let mut separate = 0;
    for (s, e) in &spans {
        let mut buf = vec![0u8; (e - s) as usize];
        for &(d, src, l) in &cs.loads {
            if d >= *s && d < *e {
                let o = (d - s) as usize;
                buf[o..o + l].copy_from_slice(&core[src..src + l]);
            }
        }
        if let Some(i) = BANKS.iter().position(|b| *s >= b.0 && *e <= b.0 + b.1) {
            let o = (*s - BANKS[i].0) as usize;
            banks[i][o..o + buf.len()].copy_from_slice(&buf);
        } else {
            let mut r = crate::memory::MemRegion::ram(*s, e - s, format!("core_{:08x}", s));
            r.data = Some(buf);
            memory.add_region(r);
            separate += 1;
        }
    }
    for (b, mut data) in BANKS.iter().zip(banks) {
        // Patch vector table in SRAM bank (0x80010000) to point to HLE ROM routines
        // instead of internal ROM at 0x7FE50000+
        if b.0 == 0x8001_0000 {
            // Vector table at offset 4 (VA 0x80010004)
            // All HLE routines are at 0x80002xxx, branch offset from 0x80010xxx is ~0xFFC7FF
            const BRANCH_TO_HLE: u32 = 0xA0FF_C7FF; // B <offset to 0x80002xxx>
            let hle_vectors = [
                0x8001_00A8, 0x8001_00AC, 0x8001_00B0, 0x8001_00B4, 0x8001_00B8, 0x8001_00BC,
                0x8001_012C, 0x8001_0130, 0x8001_0134, 0x8001_0140, 0x8001_0144, 0x8001_0178, 0x8001_017C, 0x8001_0184, 0x8001_0188,
                0x8001_0268u32, 0x8001_026Cu32, 0x8001_0270u32, 0x8001_0274u32, 0x8001_027Cu32, 0x8001_0278u32, 0x8001_0280u32, 0x8001_0284u32, 0x8001_0288u32, 0x8001_028Cu32, 0x8001_0290u32, 0x8001_0294u32,
            ];
            for &vec in &hle_vectors {
                let offset = (vec - b.0) as usize;
                if offset + 4 <= data.len() {
                    data[offset..offset+4].copy_from_slice(&BRANCH_TO_HLE.to_le_bytes());
                }
            }
        }
        let mut r = crate::memory::MemRegion::ram(b.0, b.1, b.2.to_string());
        r.data = Some(data);
        // Debug: verify thread pointer at b05b75a0 (A1GbP-108 for thread 2)
        if b.0 == 0xB000_0000 {
            let offset = (0xb05b75a0 - b.0) as usize;
            if offset + 4 <= r.data.as_ref().unwrap().len() {
                let d = r.data.as_ref().unwrap();
                let val = u32::from_le_bytes([d[offset], d[offset+1], d[offset+2], d[offset+3]]);
                eprintln!("[LOADER] DDR bank at b05b75a0 = {:#x}", val);
            }
            // Fix: kernel expects current thread pointer at A1GbP-108 (b05b763c for T2)
            // but firmware initializes TCB at A1GbP-264 (b05b75a0).
            // Kernel context switch reads kernel object pointer (b05bf030 for T2) from A1GbP-108.
            // This gets initialized by kernel init code, but first timer interrupt fires before that.
            // Pre-initialize with T2's kernel object pointer.
            let src_offset = (0xb05b75a0 - b.0) as usize;
            let dst_offset = (0xb05b763c - b.0) as usize;
            if src_offset + 4 <= r.data.as_ref().unwrap().len() && dst_offset + 4 <= r.data.as_ref().unwrap().len() {
                let d = r.data.as_mut().unwrap();
                let val = u32::from_le_bytes([d[src_offset], d[src_offset+1], d[src_offset+2], d[src_offset+3]]);
                if val != 0 {
                    // Firmware puts TCB at -264; kernel expects kernel object at -108.
                    // T2 kernel object is at b05bf030 (from kernel FINDINGS.md)
                    d[dst_offset..dst_offset+4].copy_from_slice(&0xb05bf030_u32.to_le_bytes());
                    eprintln!("[LOADER] Fixed thread pointer at b05b763c = 0xb05bf030 (kernel object T2)");
                }
            }
            // Fix: kernel object return address at offset 484 (0x1E4) = b05bf214 for T2.
            // Context switch at 80021570 reads [kernel_obj+484] for return address.
            // Initialize with T2's entry point (b0375000) so first context switch works.
            let ret_offset = (0xb05bf214 - b.0) as usize;
            if ret_offset + 4 <= r.data.as_ref().unwrap().len() {
                let d = r.data.as_mut().unwrap();
                d[ret_offset..ret_offset+4].copy_from_slice(&0xb0375000_u32.to_le_bytes());
                // Verify the write
                let val = u32::from_le_bytes([d[ret_offset], d[ret_offset+1], d[ret_offset+2], d[ret_offset+3]]);
                eprintln!("[LOADER] Verified bank at offset {:#x} = {:#x}", ret_offset, val);
                eprintln!("[LOADER] Fixed kernel object return address at b05bf214 = 0xb0375000 (T2 entry)");
            }
        }
        memory.add_region(r);
    }
    println!("[BOOT] {} VA spans loaded ({} outside the RAM banks)", spans.len(), separate);

    let peripherals = create_peripherals_0037(None);
    for p in &peripherals {
        let pl = p.lock().unwrap();
        memory.add_region(crate::memory::MemRegion::mmio(pl.base_addr(), pl.size(), pl.name().to_string(), p.clone()));
    }

    // All loaders share the system interrupt controller created by the factory.
    let irq_controller = peripherals.iter().find_map(|p| {
        let pl = p.lock().unwrap();
        pl.irq_controller()
    }).unwrap();
    // Shared FSB engine handle, for device-frame injection from tools/tests.
    let fsb = peripherals.iter().find_map(|p| p.lock().unwrap().fsb());
    // The EXEC record does not say which hardware thread runs each entry. The
    // image's TBI segment list does: every thread has a STACK segment
    // (id = thread<<26 | scope<<4 | 6) whose address equals that entry's A0StP.
    let find_thread = |sp: u32| -> Option<usize> {
        for &(d, src, l) in &cs.loads {
            let data = &core[src..src + l];
            for o in (0..l.saturating_sub(24)).step_by(4) {
                let w = |k: usize| u32::from_le_bytes(data[o + 4 * k..o + 4 * k + 4].try_into().unwrap());
                let id = w(1);
                if id & 0xF == 6 && w(2) == 0 && w(4) == sp && w(5) == sp {
                    let thr = (id >> 26) as usize;
                    debug!("stack segment {:#x} at {:#x}: thread {}", id, d as usize + o, thr);
                    return Some(thr);
                }
            }
        }
        None
    };

    let mut cpu = MetaCpu::new(memory, irq_controller);
    cpu.fsb = fsb;
    cpu.threads[0].running = false;
    for (idx, &(sp, pc)) in cs.threads.iter().enumerate() {
        let i = match find_thread(sp) {
            Some(t) if t < crate::NUM_HW_THREADS => t,
            _ => { println!("[BOOT] warning: no stack segment for EXEC entry {}, using thread {}", idx, idx); idx }
        };
        let t = &mut cpu.threads[i];
        t.regs.a0[0] = sp; // A0StP
        t.regs.pc = pc;
        t.running = true;
        // TXENABLE: thread number, general-purpose class, enabled
        t.regs.ct[0] = (i as u32) << 8 | 0xC << 12 | 1;
        println!("[BOOT] EXEC thread {}: A0StP={:#010x} PC={:#010x}", i, sp, pc);
    }
    cpu.active_thread = cpu.threads.iter().position(|t| t.running).unwrap_or(0) as u8;
    cpu.set_boot_stage(BootStage::CRT0);
    Ok(cpu)
}
