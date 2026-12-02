//! metaemu-core: META CPU emulator core
//!
//! Implements the Imagination META (metag) CPU architecture with 4 hardware threads,
//! memory management with MMIO peripherals, and interrupt handling.

pub mod cpu;
pub mod flash;
pub mod isa;
pub mod loader;
pub mod meos_task;
pub mod memory;
pub mod peripherals;

pub use cpu::{MetaCpu, RegisterFile, ThreadContext, StopReason, Breakpoint, ExceptionKind, Flags, Fault, NUM_HW_THREADS};
pub use flash::{At45dbFlash, BootChain, BootRecord, Stage3Info, parse_boot_script, parse_stage3};
pub use loader::{create_cpu_0037, create_cpu_0286, load_homebrew_elf, load_core_image, create_cpu_from_flash_lle, create_cpu_from_flash_lle_mode};
pub use meos_task::{MeosTaskControl, MeosScheduler, Tcb};
pub use memory::{Memory, MemRegion, Perms, MemError};
pub use peripherals::{Peripheral, IrqController, FsbEngine, fsb_type_name, BlackboxDevice, CoreMemPort, create_peripherals_0037, create_peripherals_0286};