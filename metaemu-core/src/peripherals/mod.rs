//! Peripheral models for the FS2026-0500 (Chorus 3) platform.
//!
//! Each peripheral is defined in its own module file and re-exported here.
//! All modules provide an English `//!` doc comment describing the device.
//!
//! Which device lives at which address is *not* decided here: the machine is
//! described by `config/<id>.yaml` and built by [`crate::hw`]. This module only
//! holds the models and the shared handles they are wired through.

mod uart;
pub mod display;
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
mod dabfm;
mod ir;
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
pub use display::{lcdc, st7565, tft_gpio};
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
pub use dabfm::*;
pub use ir::*;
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
    /// One descriptor of a still-running list finished (METAEMU_DMA_PACE=desc).
    fn dma_desc_done(&mut self, _ch: u8) {}
    /// The live list walk on `ch` is now transferring descriptor `node`.
    fn dma_desc_current(&mut self, _ch: u8, _node: u32) {}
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
    fn dma_desc_done(&mut self, ch: u8) { self.0.lock().unwrap().desc_done(ch) }
    fn dma_desc_current(&mut self, ch: u8, node: u32) { if let Some(c) = self.0.lock().unwrap().chans.get_mut(ch as usize) { c.cur_node = node; } }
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

/// Cached `METAEMU_TRACE_MMIO` lookup (avoids per-access `std::env::var`).
pub fn trace_mmio() -> bool {
    static T: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *T.get_or_init(|| crate::env_flag!("METAEMU_TRACE_MMIO"))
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
