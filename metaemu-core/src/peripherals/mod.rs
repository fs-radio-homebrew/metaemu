//! Peripheral models for the FS2026-0500 (Chorus 3) platform, customisation 0037.
//!
//! Each peripheral is defined in its own module file and re-exported here.
//! All modules provide an English `//!` doc comment describing the device.

mod uart;
mod display;
mod spi1;
pub mod ksz8851;
mod fsb;
mod fsb_msg;
mod fsb_port;
mod at45_slave;
pub(crate) mod system_irq;
mod irq;
mod irq_share;
mod irq_selftest;
mod chip_id;
mod function_table;
mod mcp_host_port;
mod gpio;
mod input_status;
mod front_panel;
mod timer;
mod meos_thread;
mod scheduler_kick;
pub mod coremem_port;
mod at45_flash;
mod adc;
mod debug_uart;
mod fsfs;
mod usb;
pub mod emu_strap;
pub mod st7565;
pub mod usb_ci;
mod sysctl;
mod audser;
pub mod scb;
pub mod dw_mmc;
pub mod sd8782;
pub mod usb_host_fat32;
pub use sysctl::SysCtrl;
pub use usb_ci::UsbCi;
pub mod gpio_bank;
mod fpmcu;
mod spdif;

pub use uart::*;
pub use display::*;
pub use spi1::*;
pub use fsb::*;
pub use fsb_port::*;
pub use fsfs::*;
pub use fsb_msg::*;
pub use at45_slave::*;
pub use system_irq::*;
pub use irq::*;
pub use irq_share::*;
pub use irq_selftest::*;
pub use chip_id::*;
pub use function_table::*;
pub use mcp_host_port::*;
pub use gpio::*;
pub use input_status::*;
pub use front_panel::*;
pub use timer::*;
pub use meos_thread::*;
pub use scheduler_kick::*;
pub use coremem_port::*;
pub use at45_flash::*;
pub use adc::*;
pub use debug_uart::*;
pub use usb::*;
pub use emu_strap::*;
pub use fpmcu::*;
pub use spdif::*;
pub use audser::*;

use crate::memory::MemRegion;
use std::sync::{Arc, Mutex};

/// Shared handle for the FSB engine; forwards MMIO to the shared engine.
pub struct FsbShare(pub Arc<Mutex<FsbEngine>>);

/// Shared handle for the IRQ controller; forwards MMIO to the shared controller.
pub struct IrqShare(pub Arc<Mutex<SystemIrqController>>);

/// One DMA channel transfer. `to_periph`: memory -> peripheral (the bus reads
/// `len` bytes at `addr` and hands them over); otherwise peripheral -> memory
/// (the peripheral returns `len` bytes the bus writes at `addr`).
pub struct DmaJob {
    pub ch: u8,
    pub addr: u32,
    pub len: u32,
    pub ctrl_raw: u32,
    pub to_periph: bool,
}

/// Base trait for all memory-mapped peripherals
pub trait Peripheral: Send + Sync {
    fn read32(&mut self, addr: u32) -> Result<u32, String>;
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String>;
    fn name(&self) -> &str;
    fn base_addr(&self) -> u32;
    fn size(&self) -> u32;
    fn as_any(&self) -> &dyn std::any::Any;
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any;
    /// Optional framebuffer for display peripherals.
    fn framebuffer(&self) -> Option<&[u8]> { None }
    /// Optional mutable framebuffer for display peripherals.
    fn framebuffer_mut(&mut self) -> Option<&mut [u8]> { None }
    /// Snapshot of a panel framebuffer (8 pages x 128 columns, bit0 = top).
    fn framebuffer_copy(&self) -> Option<Vec<u8>> { None }
    /// Optional access to shared FSB engine for FSBShare.
    fn fsb(&self) -> Option<Arc<Mutex<FsbEngine>>> { None }
    /// Optional DMA job fetch for FSB engine.
    fn take_dma(&mut self) -> Option<DmaJob> { None }
    /// MDC list mode: (channel, first descriptor address) of a started list.
    fn take_dma_list(&mut self) -> Option<(u8, u32)> { None }
    /// Exchange one list descriptor with peripheral `periph` (config word).
    fn dma_list_exchange(&mut self, _periph: u32, _to_periph: bool, _tx: &[u8], len: usize) -> Vec<u8> { vec![0xFF; len] }
    /// The list on `ch` completed (`irq` = a descriptor requested an interrupt).
    fn dma_list_done(&mut self, _ch: u8, _irq: bool) {}
    /// DMA exchange for FSB engine / FSBMsg.
    fn dma_exchange(&mut self, _job: &DmaJob, _tx: &[u8]) -> Vec<u8> { Vec::new() }
    /// IRQ controller access for IrqShare / SystemIrqController.
    fn irq_controller(&self) -> Option<Arc<Mutex<SystemIrqController>>> { None }
    /// IRQ line trigger for IrqShare.
    fn irq_line(&mut self, _irq: u32) { }
    fn take_bus_writes(&mut self) -> Vec<(u32, u32)> { Vec::new() }
    fn dma_complete(&mut self, _job: &DmaJob) {}
    /// Bus masters (e.g. the EHCI host) are polled periodically with direct
    /// access to RAM through [`crate::memory::Memory::poll_masters`].
    fn is_bus_master(&self) -> bool { false }
    /// Periodic bus-master work. Only RAM may be touched (`get_slice*`):
    /// the peripheral is locked while this runs.
    fn bus_poll(&mut self, _mem: &mut crate::memory::Memory) {}
}

impl Peripheral for FsbShare {
    fn read32(&mut self, addr: u32) -> Result<u32, String> { self.0.lock().unwrap().read32(addr) }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> { self.0.lock().unwrap().write32(addr, val) }
    fn name(&self) -> &str { "FSB Share" }
    fn base_addr(&self) -> u32 { 0x0200_1000 }
    fn size(&self) -> u32 { 0x200 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn fsb(&self) -> Option<Arc<Mutex<FsbEngine>>> { Some(self.0.clone()) }
    fn take_dma(&mut self) -> Option<DmaJob> { self.0.lock().unwrap().take_dma() }
    fn take_dma_list(&mut self) -> Option<(u8, u32)> { self.0.lock().unwrap().take_list() }
    fn dma_list_exchange(&mut self, periph: u32, to_periph: bool, tx: &[u8], len: usize) -> Vec<u8> { self.0.lock().unwrap().list_exchange(periph, to_periph, tx, len) }
    fn dma_list_done(&mut self, ch: u8, irq: bool) { self.0.lock().unwrap().list_done(ch, irq) }
    fn dma_exchange(&mut self, job: &DmaJob, tx: &[u8]) -> Vec<u8> { self.0.lock().unwrap().dma_exchange(job, tx) }
    fn dma_complete(&mut self, job: &DmaJob) { self.0.lock().unwrap().dma_complete(job) }
    fn take_bus_writes(&mut self) -> Vec<(u32, u32)> { self.0.lock().unwrap().take_bus_writes() }
}

impl Peripheral for IrqShare {
    fn read32(&mut self, addr: u32) -> Result<u32, String> { self.0.lock().unwrap().read32(addr) }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> { self.0.lock().unwrap().write32(addr, val) }
    fn name(&self) -> &str { "IRQ Share" }
    fn base_addr(&self) -> u32 { 0x0482_0000 }
    fn size(&self) -> u32 { 0x10000 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn irq_controller(&self) -> Option<Arc<Mutex<SystemIrqController>>> { Some(self.0.clone()) }
    fn irq_line(&mut self, irq: u32) { self.0.lock().unwrap().irq_line(irq) }
}

/// SPIM0 register base and interrupt line (logical 6 + 4).
pub const SPIM0_BASE: u32 = 0x0204_3500;
pub const SPIM0_IRQ: u32 = 10;

/// Which peripherals to instantiate for 0037.
///
/// The hardware map is being re-validated (see `docs/MMIO_AUDIT_0037.md`), so
/// by default only the devices that the ROM + image A (USB DFU) path actually
/// uses are mapped. `METAEMU_PERIPHERALS=all` restores the full legacy set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeripheralProfile {
    /// Validated boot set (ROM + stage2 + image A or image B): FSB/SPI1 (AT45),
    /// USB, chip id, core-memory port, IRQ controller, debug UART, boot straps.
    /// Independent of `METAEMU_BOOT_IMAGE` (default image B, `A`/`DFU` = image A).
    Boot,
    /// Legacy full set (contains known address collisions).
    All,
}

impl PeripheralProfile {
    pub fn from_env() -> Self {
        match std::env::var("METAEMU_PERIPHERALS") {
            Ok(v) if v.eq_ignore_ascii_case("all") => Self::All,
            _ => Self::Boot,
        }
    }
}

/// Legacy entry point: reads the flash dump from the historical relative path.
pub fn create_peripherals_0037(_irq_share: Option<Arc<Mutex<SystemIrqController>>>) -> Vec<Arc<Mutex<dyn Peripheral>>> {
    let flash_data = std::fs::read("../dump/Roberts istream2 at45db 528 22nov24.BIN").unwrap_or_default();
    create_peripherals_0037_with(flash_data, PeripheralProfile::from_env())
}

/// Build the 0037 peripheral set for `profile`, backing the AT45 with `flash_data`.
pub fn create_peripherals_0037_with(flash_data: Vec<u8>, profile: PeripheralProfile) -> Vec<Arc<Mutex<dyn Peripheral>>> {
    use crate::peripherals::fsfs::FsfsController;

    let irq = Arc::new(Mutex::new(SystemIrqController::new()));
    let irq_share = Arc::new(Mutex::new(IrqShare(irq.clone())));
    let fsb = Arc::new(Mutex::new(FsbEngine::new(0x0200_1000, irq.clone())));
    let spi1_bus = fsb.lock().unwrap().spi1_bus();
    spi1_bus.lock().unwrap().irq = Some(irq.clone());
    // The AT45 sits on SPI1: the FSB DMA exchange returns real flash bytes.
    fsb.lock().unwrap().attach_at45(flash_data.clone());
    // SPIM0: KSZ8851SNL SPI Ethernet controller (0286 LAN, CS = GPIO bank0
    // pin1). On cores without it the chip id check simply fails.
    let gpio_irq = Arc::new(Mutex::new(gpio_bank::GpioIrq::new(Some(irq.clone()))));
    let spim0_bus = {
        let mut b = Spi1Bus::new();
        b.irq = Some(irq.clone());
        b.irq_num = SPIM0_IRQ;
        let mut k = ksz8851::Ksz8851::new();
        k.int_line = Some(gpio_irq.clone());
        b.ksz = Some(k);
        Arc::new(Mutex::new(b))
    };

    // Devices used by ROM + stage2 + image A.
    let mut peripherals: Vec<Arc<Mutex<dyn Peripheral>>> = vec![
        Arc::new(Mutex::new(EmuStrap::from_env())),               // 0x03FFF000 boot straps (emulator)
        Arc::new(Mutex::new(DebugUart::new(0x0204_3100))),       // class-12 UART0 (ROM log)
        Arc::new(Mutex::new(FsbShare(fsb.clone()))),              // 0x02001000 MDC DMA
        Arc::new(Mutex::new(Spi1Master::new(0x0204_3300, spi1_bus.clone()))), // SPI1/SPIM (AT45)
        // SPIM0 (0x02043500, logical IRQ 6 = line 10). The 0286 driver polls +0x28 for idle
        // (bit2 set, bit0 clear) before every transfer; unmodelled it read 0
        // and the boot task spun forever right after the splash.
        Arc::new(Mutex::new(Spi1Master::new(SPIM0_BASE, spim0_bus.clone()))),
        Arc::new(Mutex::new(gpio_bank::GpioBanks::new(spi1_bus.clone()).with_spim0(spim0_bus.clone()).with_irq(gpio_irq.clone()))), // 0x02050000 GPIO (SPI CS, LCD D/C)
        Arc::new(Mutex::new(st7565::LcdPanel(spi1_bus.lock().unwrap().lcd.clone()))), // LCD framebuffer window
        Arc::new(Mutex::new(SysCtrl::new(0x0200_0000))),         // system control words (strobe/scratch/pinmux)
        Arc::new(Mutex::new(UsbCi::new(0x0200_C000).with_irq(irq.clone()))), // USB ChipIdea device (imageA resource table)
        Arc::new(Mutex::new(ChipId::new(0x0483_0000, 0x20103, 0x20103))), // Chorus 3
        Arc::new(Mutex::new(CoreMemPort::new(0x0483_0300))),      // core-memory port
        irq_share.clone(),                                        // 0x04820000 IRQ
        Arc::new(Mutex::new(scb::Scb::new(scb::SCB0_BASE, irq.clone(), scb::SCB0_IRQ))), // SCB/I2C port 0 (core, logical IRQ 5 = line 9)
        Arc::new(Mutex::new(scb::Scb::new(scb::SCB1_BASE, irq.clone(), scb::SCB1_IRQ))), // SCB/I2C port 1 (logical IRQ 4)
        Arc::new(Mutex::new(scb::Scb::new(scb::SCB2_BASE, irq.clone(), scb::SCB2_IRQ))), // SCB/I2C port 2 (logical IRQ 14, 0286 audio 0xB0)
        {
            let mut mmc = dw_mmc::Blk02062::new(dw_mmc::BLK02062_BASE);
            mmc.irq = Some(irq.clone());
            // The dw_mmc host drives one of the enabled system-IRQ lines
            // (37/38/81, routed to META trigger 4 / thread 0). The old
            // assumption (logical 16 = line 20) is never enabled by the
            // firmware, so commands never completed. Default to line 38,
            // override with METAEMU_MMC_IRQ (e.g. 37 or 81).
            mmc.irq_num = std::env::var("METAEMU_MMC_IRQ").ok()
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(38);
            eprintln!("[MMC] irq line {}", mmc.irq_num);
            mmc.attach_sdio(sd8782::Sd8782::new());
            Arc::new(Mutex::new(mmc))
        }, // 0x02062000 DesignWare MMC/SD host + SDIO WiFi (sd8782)
    ];

    if profile == PeripheralProfile::All {
        // Legacy devices, temporarily disabled by default (MMIO audit pending).
        peripherals.extend([
            Arc::new(Mutex::new(FunctionTable::new(0x0400_0000, 0x400))) as Arc<Mutex<dyn Peripheral>>,
            Arc::new(Mutex::new(MeosThreadControl::new(0x0400_0040))),
            Arc::new(Mutex::new(SchedulerKick::new(0x0400_0100))),
            Arc::new(Mutex::new(FrontPanelSerial::new(0x0204_0000))),
            Arc::new(Mutex::new(DisplayController::new(0x0206_2000))),
            Arc::new(Mutex::new(FsfsController::new(0x0600_0000, Arc::new(flash_data)))),
            Arc::new(Mutex::new(AdcController::new(0x0204_7000))),
            Arc::new(Mutex::new(GpioInputStatus::new(0x0480_0000))),
        ]);
        // NOTE: Timer@0x02000000 (collides with USB) and GpioController@0x04820000
        // (collides with the IRQ controller) are left out: see MMIO_AUDIT_0037.md.
    }
    if std::env::var_os("METAEMU_IRQ_SELFTEST").is_some() {
        peripherals.push(Arc::new(Mutex::new(IrqSelfTest::new())));
    }
    eprintln!("[PERIPHERALS] 0037 profile {:?}: {} devices", profile, peripherals.len());
    peripherals
}

/// Which device set the flash boot must use: the firmware customisation id
/// from the flash name field (0x10800), overridable with `METAEMU_CORE`.
/// Falls back to 0037 for donor dumps with a blank name field.
pub fn boot_core_from_flash(flash: &[u8]) -> u32 {
    if let Ok(v) = std::env::var("METAEMU_CORE") {
        if let Ok(n) = v.trim().parse::<u32>() {
            return n;
        }
    }
    customisation_from_flash(flash).unwrap_or(37)
}

/// 0286 (DigitRadio 580) device set for the **flash LLE boot**.
///
/// The ROM + stage2 loadscript chain is only proven on the 0037 device set, so
/// start from it and add the blocks the 580 actually drives whose address
/// window is still free. Blocks that share a window with a boot device are
/// reported and skipped until the mapping is resolved (TODO, "base
/// collisions"): S/PDIF TX @0x02050000 (GPIO banks), OLED display controller
/// @0x02062000 (MMC/SD host), MEOS function table @0x04000000 (coremem RAM).
pub fn create_peripherals_0286_boot(
    flash_data: Vec<u8>,
    profile: PeripheralProfile,
) -> Vec<Arc<Mutex<dyn Peripheral>>> {
    use crate::peripherals::{
        AdcController, DisplayController, Fpmcu, FrontPanelSerial, FsbPort, SpdifTx,
        SystemIrqController, FPMCU_BASE, FPMCU_IRQ, FSB_PORT20_BASE, FSB_PORT43_BASE,
        FSB_PORT_IRQ20, FSB_PORT_IRQ43, SPDIF_BASE, SPDIF_IRQ,
    };

    let mut peripherals = create_peripherals_0037_with(flash_data, profile);
    let irq = peripherals
        .iter()
        .find_map(|p| p.lock().unwrap().irq_controller())
        .unwrap_or_else(|| Arc::new(Mutex::new(SystemIrqController::new())));

    let extras: Vec<(u32, Arc<Mutex<dyn Peripheral>>)> = vec![
        // OLED front panel (3-lane serial, 128x64 SSD1309) + front keys.
        (0x0204_0000, Arc::new(Mutex::new(FrontPanelSerial::new(0x0204_0000)))),
        // AUX ADC (keys) and the FS1230 audio clock/PLL block, same window.
        (0x0204_7000, Arc::new(Mutex::new(AdcController::new(0x0204_7000)))),
        // CD MCU UART (CONFIG_CD), IRQ 17.
        (FPMCU_BASE, Arc::new(Mutex::new(Fpmcu::new(FPMCU_BASE, irq.clone(), FPMCU_IRQ)))),
        // FSB class-20/43 ports (audio DSP interface).
        (FSB_PORT20_BASE, Arc::new(Mutex::new(FsbPort::new(FSB_PORT20_BASE, "FSB Port 20", irq.clone(), FSB_PORT_IRQ20)))),
        (FSB_PORT43_BASE, Arc::new(Mutex::new(FsbPort::new(FSB_PORT43_BASE, "FSB Port 43", irq.clone(), FSB_PORT_IRQ43)))),
        // Still blocked by a boot device (skipped below, reported).
        (SPDIF_BASE, Arc::new(Mutex::new(SpdifTx::new(SPDIF_BASE, irq.clone(), SPDIF_IRQ)))),
        (0x0206_2000, Arc::new(Mutex::new(DisplayController::new(0x0206_2000)))),
    ];

    // (base, size) of every device already mapped, so a new block cannot steal
    // another device's window. A block nested *inside* another window (the ADC
    // inside the front-panel window) is fine: region lookup picks the deepest
    // base, so 0x02047000 wins over 0x02040000+0x10000.
    let mut taken: Vec<(u32, u32)> = peripherals
        .iter()
        .map(|p| { let pl = p.lock().unwrap(); (pl.base_addr(), pl.size()) })
        .collect();
    let mut added = 0usize;
    for (base, dev) in extras {
        let (name, size) = { let pl = dev.lock().unwrap(); (pl.name().to_string(), pl.size()) };
        let (a0, a1) = (base, base.saturating_add(size));
        let clash = taken.iter().any(|&(b, s)| {
            let (b0, b1) = (b, b.saturating_add(s));
            if b0 == a0 { return true; } // same base: later insert would replace it
            let nested = (a0 <= b0 && b1 <= a1) || (b0 <= a0 && a1 <= b1);
            a0 < b1 && b0 < a1 && !nested
        });
        if clash {
            eprintln!("[PERIPHERALS] 0286: skip {} at {:08X}+{:X} (window owned by a boot device)", name, base, size);
            continue;
        }
        eprintln!("[PERIPHERALS] 0286: add {} at {:08X}+{:X}", name, base, size);
        taken.push((base, size));
        peripherals.push(dev);
        added += 1;
    }
    eprintln!("[PERIPHERALS] 0286 boot profile: {} devices (+{} 0286 blocks)", peripherals.len(), added);
    peripherals
}

pub fn create_peripherals_0286(
    _irq_share: Option<Arc<Mutex<SystemIrqController>>>,
    usb_dir: Option<std::path::PathBuf>,
) -> Vec<Arc<Mutex<dyn Peripheral>>> {
    use crate::peripherals::{DisplayController, FrontPanelSerial, Spi1Master, FsbEngine, FsbShare, SystemIrqController, IrqShare, MeosThreadControl, SchedulerKick, ChipId, FunctionTable, At45Flash, IrqSelfTest, CoreMemPort, scb, Fpmcu, SpdifTx, FsbPort};
    
    let flash_data = std::fs::read("../dump/ir-mmi-FS2026-0500-0286_V2.11.12.EX65933-1A22.isu.bin").unwrap_or_default();
    
    let irq = Arc::new(Mutex::new(SystemIrqController::new()));
    let irq_share = Arc::new(Mutex::new(IrqShare(irq.clone())));
    let fsb = Arc::new(Mutex::new(FsbEngine::new(0x0200_1000, irq.clone())));
    let spi1_bus = fsb.lock().unwrap().spi1_bus();
    
    let mut peripherals: Vec<Arc<Mutex<dyn Peripheral>>> = vec![
        Arc::new(Mutex::new(CoreMemPort::new(0x0483_0300))),
        Arc::new(Mutex::new(Spi1Master::new(0x0204_3300, spi1_bus))),
        Arc::new(Mutex::new(FunctionTable::new(0x0400_0000, 0x400))),
        Arc::new(Mutex::new(ChipId::new(0x0483_0000, 0x20103, 0x20103))),
        irq_share.clone(),
        Arc::new(Mutex::new(FsbShare(fsb.clone()))),
        Arc::new(Mutex::new(MeosThreadControl::new(0x0400_0040))),
        Arc::new(Mutex::new(SchedulerKick::new(0x0400_0100))),
        Arc::new(Mutex::new(FrontPanelSerial::new(0x0204_0000))),
        Arc::new(Mutex::new(DisplayController::new(0x0206_2000))),
        {
            let mut at45 = At45Flash::new(0x0200_0000, flash_data);
            at45.set_irq_share(irq_share.clone());
            Arc::new(Mutex::new(at45))
        }, // AT45 DataFlash at 0x02000000
        Arc::new(Mutex::new(AdcController::new(0x0204_7000))), // ADC/GPIO entropy at 0x02047000
        // SCB/I2C ports for 0286 audio
        Arc::new(Mutex::new(scb::Scb::new(scb::SCB1_BASE, irq.clone(), scb::SCB1_IRQ))), // SCB1: PT2314 @0x88, STA333 @0x38
        Arc::new(Mutex::new(scb::Scb::new(scb::SCB2_BASE, irq.clone(), scb::SCB2_IRQ))), // SCB2: DEV_B0 @0xB0
        // FSB Class-20/43 ports (DSP interface)
        Arc::new(Mutex::new(FsbPort::new(FSB_PORT20_BASE, "FSB Port 20", irq.clone(), FSB_PORT_IRQ20))),
        Arc::new(Mutex::new(FsbPort::new(FSB_PORT43_BASE, "FSB Port 43", irq.clone(), FSB_PORT_IRQ43))),
        // CD MCU UART (FPMCU) at UART0 0x02043100, IRQ 17
        Arc::new(Mutex::new(Fpmcu::new(FPMCU_BASE, irq.clone(), FPMCU_IRQ))),
        // S/PDIF Transmitter at 0x02050000
        Arc::new(Mutex::new(SpdifTx::new(SPDIF_BASE, irq.clone(), SPDIF_IRQ))),
        // 0286 uses USB host (Jungo stack), not USB device
    ];

    if let Some(usb_dir) = usb_dir {
        attach_usb_stick(&peripherals, &usb_dir);
    }

    if std::env::var_os("METAEMU_IRQ_SELFTEST").is_some() {
        peripherals.push(Arc::new(Mutex::new(IrqSelfTest::new())));
    }
    // Initialize GPIO boot mode pin based on METAEMU_BOOT_IMAGE
    // Pin 0 at 0x04800000 (GPIO input status) - high = DFU mode, low = normal boot
    let image_a = std::env::var("METAEMU_BOOT_IMAGE").map(|v| v.eq_ignore_ascii_case("a") || v.eq_ignore_ascii_case("dfu")).unwrap_or(false);
    for p in &peripherals {
        let mut pl = p.lock().unwrap();
        if pl.name() == "GPIO Controller" {
            if let Some(gpio) = pl.as_any_mut().downcast_mut::<crate::peripherals::gpio::GpioController>() {
                gpio.set_boot_mode(image_a);
                eprintln!("[PERIPHERALS] GPIO boot mode pin set to DFU={}", image_a);
            }
        } else if pl.name() == "GPIO Input Status" {
            if let Some(gpio_input) = pl.as_any_mut().downcast_mut::<crate::peripherals::gpio::GpioInputStatus>() {
                gpio_input.set_boot_mode(image_a);
                eprintln!("[PERIPHERALS] GPIO Input Status boot mode pin set to DFU={}", image_a);
            }
        }
    }
    peripherals
}

/// Cached `METAEMU_TRACE_MMIO` lookup (avoids per-access `std::env::var`).
pub fn trace_mmio() -> bool {
    static T: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var_os("METAEMU_TRACE_MMIO").is_some())
}

/// Plug a USB stick serving `usb_dir` into the root port of the ChipIdea
/// controller (EHCI host mode) found in `peripherals`. Returns false if the
/// directory is missing or the board has no such controller.
pub fn attach_usb_stick(peripherals: &[Arc<Mutex<dyn Peripheral>>], usb_dir: &std::path::Path) -> bool {
    if !usb_dir.is_dir() {
        eprintln!("[USB] WARNING: USB directory does not exist: {}", usb_dir.display());
        return false;
    }
    for p in peripherals {
        let mut pl = p.lock().unwrap();
        if let Some(ci) = pl.as_any_mut().downcast_mut::<UsbCi>() {
            ci.attach_device(usb_host_fat32::MscDevice::new(usb_dir.to_path_buf()));
            eprintln!("[USB] mass-storage stick on the host port: {}", usb_dir.display());
            return true;
        }
    }
    eprintln!("[USB] WARNING: no USB host controller on this board model");
    false
}
