//! metaemu-core: META CPU emulator core
//!
//! Implements the Imagination META (metag) CPU architecture with 4 hardware threads,
//! memory management with MMIO peripherals, and interrupt handling.

/// Cached presence test of an environment variable (one getenv per call site).
#[macro_export]
macro_rules! env_flag { ($n:literal) => {{
    static F: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *F.get_or_init(|| std::env::var_os($n).is_some())
}} }

pub mod audio;
pub mod config;
pub mod cpu;
pub mod flash;
pub mod hw;
pub mod hwdetect;
pub mod isa;
pub mod jit;
pub mod loader;
pub mod isu;
pub mod memory;
pub mod peripherals;
pub mod usb_host;

pub use config::{MetaemuConfig, CliArgs};
pub use cpu::{MetaCpu, RegisterFile, ThreadContext, StopReason, Breakpoint, ExceptionKind, Flags, Fault, NUM_HW_THREADS};
pub use audio::{AudioBus, AudioFormat};
pub use flash::{At45dbFlash, BootChain, BootRecord, parse_boot_script};
pub use isu::isu_to_flash;
pub use loader::{create_cpu_from_ram_image, load_core_image, create_cpu_from_flash_lle, create_cpu_from_flash_lle_mode, create_cpu_from_flash_lle_rom};
pub use memory::{Memory, MemRegion, Perms, MemError, LedWatch};
pub use peripherals::{Peripheral, IrqController, FsbEngine, fsb_type_name, CoreMemPort};