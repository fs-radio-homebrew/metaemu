//! metaemu-core: META CPU emulator core
//!
//! Implements the Imagination META (metag) CPU architecture with 4 hardware threads,
//! memory management with MMIO peripherals, and interrupt handling.

pub mod audio;
pub mod cpu;
pub mod flash;
pub mod hw;
pub mod hwdetect;
pub mod isa;
pub mod loader;
pub mod memory;
pub mod peripherals;
pub mod usb_host;

pub use cpu::{MetaCpu, RegisterFile, ThreadContext, StopReason, Breakpoint, ExceptionKind, Flags, Fault, NUM_HW_THREADS};
pub use audio::{AudioBus, AudioFormat};
pub use flash::{At45dbFlash, BootChain, BootRecord, parse_boot_script};
pub use loader::{create_cpu_0037, create_cpu_0286, load_core_image, create_cpu_from_flash_lle, create_cpu_from_flash_lle_mode, create_cpu_from_flash_lle_rom};
pub use memory::{Memory, MemRegion, Perms, MemError, LedWatch};
pub use peripherals::{Peripheral, IrqController, FsbEngine, fsb_type_name, CoreMemPort, create_peripherals_0037, create_peripherals_0286};