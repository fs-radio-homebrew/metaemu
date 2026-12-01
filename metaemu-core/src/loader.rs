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
        (0xE000_0000, 0x0100_0000, "coremem_e0000000"),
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
    
    // Pre-load boot script record headers into SRAM at 0x8010_0000
    // (where core-mem port bank=0x11 maps to)
    // The script is at AT45 flash address 0xAA800, record headers are 32 bytes each
    // linked via 'next' field. We extract and place them contiguously.
    // Patch 'next' fields to be SRAM offsets from script_sram_base (divided by 4 for word_addr).
    // The firmware (stage3) reads the boot script via the core-memory port with
    // bank=0x11 -> SRAM 0x80010000, word stride 0x82 (= 520 bytes / 4). So each
    // record is a full 520-byte block (8-byte header + 512-byte payload), and the
    // records are expected CONTIGUOUSLY at 0x80010000. We DMA the whole AT45
    // script chain into SRAM here (the structural equivalent of the hardware
    // script-DMA that programs these 520-byte transfers one record at a time).
    let script_sram_base = 0x8001_0000u32;
    let sram_bank_base = 0x8001_0000u32;
    if let Some((_, sram_data)) = BANKS.iter().zip(banks.iter_mut()).find(|(b, _)| b.0 == 0x8001_0000) {
        let flash_data = std::fs::read("../dump/Roberts istream2 at45db 528 22nov24.BIN").unwrap_or_default();
        let at45_to_offset = |a: u32| -> usize { ((a >> 10) as usize) * 528 + ((a & 0x3FF) as usize) };
        let mut addr = 0xAA800u32;
        let mut sram_offset = (script_sram_base - sram_bank_base) as usize;
        let mut count = 0u32;
        for _ in 0..5000 { // max records
            let flash_offset = at45_to_offset(addr);
            if flash_offset + 8 > flash_data.len() { break; }
            // 8-byte header: [u16 type, u16 len, u32 next]
            let _rtype = u16::from_le_bytes([flash_data[flash_offset], flash_data[flash_offset+1]]);
            let len = u16::from_le_bytes([flash_data[flash_offset+2], flash_data[flash_offset+3]]) as usize;
            let nxt = u32::from_le_bytes([flash_data[flash_offset+4], flash_data[flash_offset+5], flash_data[flash_offset+6], flash_data[flash_offset+7]]);
            // Copy the full 520-byte record (header + up to 512 payload) contiguously.
            let block = 520usize;
            if flash_offset + block > flash_data.len() { break; }
            if sram_offset + block > sram_data.len() { break; }
            sram_data[sram_offset..sram_offset+block].copy_from_slice(&flash_data[flash_offset..flash_offset+block]);
            count += 1;
            sram_offset += block;
            let _ = len;
            if nxt == 0 || nxt == addr { break; }
            addr = nxt;
        }
        println!("[BOOT] DMA'd {} boot-script records ({} B) into SRAM at {:#x}", count, count as usize * 520, script_sram_base);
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

    // Thread 0 (T2) runs the ROM reset vector (0x80000000)
    cpu.threads[0].running = true;
    cpu.threads[0].regs.a0[0] = 0xE002_43C8; // A0StP (stack, grows up)
    cpu.threads[0].regs.pc = 0x8000_0000; // ROM reset vector

    // META ABI register numbering: D1Ar1=D1.3, D0Ar2=D0.3, D1Ar3=D1.2,
    // D0Ar4=D0.2, D1Ar5=D1.1, D0Ar6=D0.1 (verified on 5000 objdump MOVs).
    cpu.threads[0].regs.d1[3] = ROM_BOOT_DESC; // D1Ar1 = ROM boot-device descriptor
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


