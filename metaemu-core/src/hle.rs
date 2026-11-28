//! High-level emulation of the on-chip boot ROM (0x80000000..0x8000FFFF).
//!
//! The 64 KiB boot ROM was never dumped. The firmware reaches it through the
//! RAM vector table at 0x80010000 (`B 0x80002000+4k`). Each ROM routine that is
//! actually used is identified from its call sites and implemented here.
//! Unidentified routines stop the CPU and report their arguments.
//!
//! Meta ABI: args D1Ar1, D0Ar2, D1Ar3, D0Ar4, D1Ar5, D0Ar6; return D0Re0
//! (+D1Re0 for 64 bit); return address D1RtP.

use crate::cpu::MetaCpu;

pub const ROM_BASE: u32 = 0x8000_0000;
pub const ROM_END: u32 = 0x8001_0000;

pub struct Args { pub a: [u32; 6] }

impl MetaCpu {
    fn hle_args(&self) -> Args {
        let r = self.active_regs_ref();
        Args { a: [r.d1[3], r.d0[3], r.d1[2], r.d0[2], r.d1[1], r.d0[1]] }
    }

    /// Executes the ROM routine at `pc`. Ok(true) = handled (PC set to D1RtP),
    /// Err(msg) = routine not identified yet.
    pub(crate) fn hle_rom(&mut self, pc: u32) -> Result<(), String> {
        let a = self.hle_args().a;
        let ret: u32 = match pc {
            // vec 0x800100A8: memset(dst, c, n)  [call: (ptr, 0, 0x220)]
            0x8000_20A4 => {
                for i in 0..a[2] { self.hle_st8(a[0].wrapping_add(i), a[1])?; }
                a[0]
            }
            // vec 0x80010274: unsigned divide   [strtoul: ULONG_MAX / base]
            0x8000_2270 => if a[1] == 0 { 0 } else { a[0] / a[1] },
            // vec 0x8001027C: unsigned modulo   [strtoul: ULONG_MAX % base]
            0x8000_2278 => if a[1] == 0 { 0 } else { a[0] % a[1] },
            // vec 0x80010278: modulo             [leap year: year % 100 == 0]
            // ASSUME signed (identical to unsigned for the observed operands)
            0x8000_2274 => if a[1] == 0 { 0 } else { (a[0] as i32).wrapping_rem(a[1] as i32) as u32 },
            // vec 0x80010284 / 0x80010288: __TBICtxSave / __TBICtxRestore
            // (TBIRES State in D1Ar1:D0Ar2 = pCtx : SaveMask<<16|TrigMask,
            // pExt in D1Ar3). Per Linux arch/metag/tbx/tbictx.S both return pExt
            // unchanged when no extended state is requested (XDX8/XAXX/XHL2/
            // XTDP/XEXT clear) and no catch buffer is dirty (never emulated).
            0x8000_2280 | 0x8000_2284 => {
                if (a[1] >> 16) & 0x1F00 != 0 {
                    return Err(format!("__TBICtxSave/Restore with extended state {:#x} not supported", a[1]));
                }
                a[2]
            }
            _ => {
                let vec = 0x8001_0004 + (pc - 0x8000_2000);
                return Err(format!(
                    "ROM routine {:#010x} (vector {:#010x}) not identified; args D1Ar1={:#x} D0Ar2={:#x} D1Ar3={:#x} D0Ar4={:#x} D1Ar5={:#x} D0Ar6={:#x}, called from {:#010x}",
                    pc, vec, a[0], a[1], a[2], a[3], a[4], a[5], self.active_regs_ref().d1[4].wrapping_sub(4)));
            }
        };
        let r = self.active_regs();
        r.d0[0] = ret;
        r.pc = r.d1[4];
        Ok(())
    }
}
