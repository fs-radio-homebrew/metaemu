//! Block at 0x02062000 = **Synopsys DesignWare MMC/SD host (dw_mmc)**, identified
//! from the register use (CTRL 0x00, PWREN 0x04, TMOUT 0x14, CTYPE 0x18,
//! BLKSIZ 0x1C, BYTCNT 0x20, INTMASK 0x24, RINTSTS 0x44, FIFOTH 0x4C,
//! DEBNCE 0x64, BMOD 0x80, DBADDR 0x88, IDSTS 0x8C, IDINTEN 0x90) - not the
//! front-panel display as HARDWARE_0037.md assumed. Minimal model from the 0037
//! core init at 0xB04CFED0 / 0xB04CF664:
//!   +0x00 = 0x02000007, +0x04 = 3, +0x64 = 4, +0x18 = 0, +0x24 = 0xBFCE,
//!   +0x44 = 0xFFFFFFFF, +0x00 |= 0x10, +0x14 = (v & 0xFF) | 0x7700 then 0x40;
//!   then +0x00 |= 0x2, +0x00 |= 0x4, +0x80 |= 0x1 and the driver polls until
//!   all three bits read back 0 (with a 1-tick delay per iteration).
//! Those bits are modelled as self-clearing commands that complete at once.
//! Everything else is plain read/write storage. METAEMU_TRACE_BLK02062=1 logs.

use crate::peripherals::Peripheral;

pub const BLK02062_BASE: u32 = 0x0206_2000;

pub struct Blk02062 {
    base: u32,
    regs: [u32; 0x40],
    trace: bool,
}

impl Blk02062 {
    pub fn new(base: u32) -> Self {
        Self { base, regs: [0; 0x40], trace: std::env::var_os("METAEMU_TRACE_BLK02062").is_some() }
    }
}

impl Peripheral for Blk02062 {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let off = addr - self.base;
        let v = self.regs.get(off as usize / 4).copied().unwrap_or(0);
        if self.trace { eprintln!("[BLK02062] R +{:#04x} -> {:#x}", off, v); }
        Ok(v)
    }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let off = addr - self.base;
        if self.trace { eprintln!("[BLK02062] W +{:#04x} <- {:#x}", off, val); }
        let v = match off {
            0x00 => val & !0x6, // bits 1, 2: self-clearing commands
            0x80 => val & !0x1, // bit 0: self-clearing command
            _ => val,
        };
        if let Some(r) = self.regs.get_mut(off as usize / 4) { *r = v; }
        Ok(())
    }
    fn name(&self) -> &str { "blk 0x02062000 (unidentified)" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}
