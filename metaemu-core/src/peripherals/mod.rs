//! Peripheral models for the FS2026-0500 (Chorus 3) platform, customisation 0037.
//!
//! Each peripheral is defined in its own module file and re-exported here.
//! All modules provide an English `//!` doc comment describing the device.

mod uart;
mod display;
mod spi1;
mod fsb;
mod fsb_msg;
mod at45_slave;
mod system_irq;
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

pub use uart::*;
pub use display::*;
pub use spi1::*;
pub use fsb::*;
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
    /// Optional access to shared FSB engine for FSBShare.
    fn fsb(&self) -> Option<Arc<Mutex<FsbEngine>>> { None }
    /// Optional DMA job fetch for FSB engine.
    fn take_dma(&mut self) -> Option<DmaJob> { None }
    /// DMA exchange for FSB engine / FSBMsg.
    fn dma_exchange(&mut self, _job: &DmaJob, _tx: &[u8]) -> Vec<u8> { Vec::new() }
    /// IRQ controller access for IrqShare / SystemIrqController.
    fn irq_controller(&self) -> Option<Arc<Mutex<SystemIrqController>>> { None }
    /// IRQ line trigger for IrqShare.
    fn irq_line(&mut self, _irq: u32) { }
    fn take_bus_writes(&mut self) -> Vec<(u32, u32)> { Vec::new() }
    fn dma_complete(&mut self, _job: &DmaJob) {}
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

pub fn create_peripherals_0037(irq_share: Option<Arc<Mutex<SystemIrqController>>>) -> Vec<Arc<Mutex<dyn Peripheral>>> {
    use std::sync::Arc;
    use std::sync::Mutex;
    use crate::peripherals::fsfs::FsfsController;
    use crate::peripherals::{Uart, DisplayController, FrontPanelSerial, Spi1Master, FsbEngine, FsbShare, SystemIrqController, IrqShare, MeosThreadControl, SchedulerKick, ChipId, FunctionTable, McpHostPort, At45Flash, IrqSelfTest, At45Slave, CoreMemPort, UsbDevice, Timer, GpioController, GpioInputStatus, DebugUart};
    
    let flash_data = std::fs::read("../dump/Roberts istream2 at45db 528 22nov24.BIN").unwrap_or_default();
    
    let irq = Arc::new(Mutex::new(SystemIrqController::new()));
    let irq_share = Arc::new(Mutex::new(IrqShare(irq.clone())));
    let fsb = Arc::new(Mutex::new(FsbEngine::new(0x0200_1000, irq.clone())));
    let spi1_bus = fsb.lock().unwrap().spi1_bus();
    
    // Initialize FSB channel 1 (SPI1/AT45) as if ROM did it, and attach the
    // AT45 flash contents so the SPI1/AT45 DMA exchange returns real data (the
    // boot-script records) instead of 0xFF. Without this the firmware reads a
    // bogus record type and panics (imageB 0x248 -> 0x264 bit-bang).
    {
        let mut fsb_eng = fsb.lock().unwrap();
        fsb_eng.attach_at45(flash_data.clone());
        if fsb_eng.chans.len() > 1 {
            fsb_eng.chans[1].config = 0x0101_0CD8; // SPI1 peripheral select
            fsb_eng.chans[1].ctrl_raw = 0; // not started
            fsb_eng.chans[1].addr = 0; // will be set by firmware
            if trace_mmio() { eprintln!("[FSB] ch1 initialized: config=0x01010CD8"); }
        }
    }
    
    let mut peripherals: Vec<Arc<Mutex<dyn Peripheral>>> = vec![
        Arc::new(Mutex::new(CoreMemPort::new(0x0483_0300))),
        Arc::new(Mutex::new(Spi1Master::new(0x0204_3300, spi1_bus))),
        Arc::new(Mutex::new(FunctionTable::new(0x0400_0000, 0x400))),
        Arc::new(Mutex::new(ChipId::new(0x0483_0000, 0x20103, 0x20103))), // Chorus 3
        irq_share.clone(),
        Arc::new(Mutex::new(FsbShare(fsb.clone()))),
        Arc::new(Mutex::new(MeosThreadControl::new(0x0400_0040))),
        Arc::new(Mutex::new(SchedulerKick::new(0x0400_0100))),
        Arc::new(Mutex::new(FrontPanelSerial::new(0x0204_0000))), // front-panel serial engine (0037)
        Arc::new(Mutex::new(DisplayController::new(0x0206_2000))), // front panel display
        // Timer/TBI at 0x02000000/0x02002000 (per ROM: TIMER_CTRL=0x02000000, TBI_CTRL=0x02002000)
        // The real ROM from 0037 dump initializes these for timer/TBI.
        Arc::new(Mutex::new(Timer::new(0x0200_0000, 0))),
        // FSFS Flash Controller at 0x06000000 (runtime flash filesystem access)
        Arc::new(Mutex::new(FsfsController::new(0x0600_0000, Arc::new(flash_data)))),
        // USB Device Controller for DFU (imageA) - address TBD for 0037
        Arc::new(Mutex::new(UsbDevice::new(0x0200_0000, None))),
        Arc::new(Mutex::new(AdcController::new(0x0204_7000))), // ADC/GPIO entropy at 0x02047000
        Arc::new(Mutex::new(GpioController::new(0x0482_0000))), // GPIO Controller
        Arc::new(Mutex::new(GpioInputStatus::new(0x0480_0000))), // GPIO Input Status (boot mode pin)
        // DEBUG_UART at 0x03F8 (standard COM1 address) - enabled via METAEMU_DEBUG_UART=1
        Arc::new(Mutex::new(DebugUart::new(0x03F8))), // DEBUG_UART (16550)
    ];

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

pub fn create_peripherals_0286(irq_share: Option<Arc<Mutex<SystemIrqController>>>) -> Vec<Arc<Mutex<dyn Peripheral>>> {
    use crate::peripherals::{Uart, DisplayController, FrontPanelSerial, Spi1Master, FsbEngine, FsbShare, SystemIrqController, IrqShare, MeosThreadControl, SchedulerKick, ChipId, FunctionTable, McpHostPort, At45Flash, IrqSelfTest, At45Slave, CoreMemPort};
    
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
        // 0286 uses USB host (Jungo stack), not USB device
    ];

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