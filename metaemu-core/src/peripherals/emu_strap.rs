//! Emulator-only board boot straps (read-only word at 0x03FFF000).
//!
//! The real FS2026 ROM samples boot-mode pins we have not identified; the
//! clean-room ROM (`metaemu/rom/rom.c`, `EMU_STRAP`) reads this word and hands
//! it verbatim to the stage2 loader in D0Ar2. Stage2 selects image A (USB DFU)
//! when `(flags >> 20) & 3 == 1` (or `(flags >> 18) & 3 == 3`), image B otherwise.
//!
//! `METAEMU_BOOT_IMAGE=A` (or `DFU`) -> `0x0010_0000`; default (image B) -> 0.

use crate::peripherals::Peripheral;

pub const EMU_STRAP_BASE: u32 = 0x03FF_F000;
pub const BOOT_FLAGS_IMAGE_A: u32 = 0x0010_0000;

pub struct EmuStrap {
    pub flags: u32,
}

impl EmuStrap {
    pub fn new(flags: u32) -> Self { Self { flags } }

    /// Boot flags selected by `METAEMU_BOOT_IMAGE` (A/DFU -> image A, else image B).
    pub fn from_env() -> Self {
        Self::new(if boot_image_a_from_env() { BOOT_FLAGS_IMAGE_A } else { 0 })
    }
}

/// True when `METAEMU_BOOT_IMAGE` selects image A (USB DFU recovery).
pub fn boot_image_a_from_env() -> bool {
    std::env::var("METAEMU_BOOT_IMAGE")
        .map(|v| v.eq_ignore_ascii_case("a") || v.eq_ignore_ascii_case("dfu"))
        .unwrap_or(false)
}

impl Peripheral for EmuStrap {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        Ok(if addr == EMU_STRAP_BASE { self.flags } else { 0 })
    }
    fn write32(&mut self, _addr: u32, _val: u32) -> Result<(), String> { Ok(()) }
    fn name(&self) -> &str { "EMU boot straps" }
    fn base_addr(&self) -> u32 { EMU_STRAP_BASE }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}
