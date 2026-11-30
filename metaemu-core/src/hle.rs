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

    fn hle_cstr(&mut self, mut p: u32) -> Result<Vec<u8>, String> {
        let mut s = Vec::new();
        loop { let c = self.hle_ld8(p)? as u8; if c == 0 || s.len() > 4096 { break; } s.push(c); p = p.wrapping_add(1); }
        Ok(s)
    }

    /// C99 snprintf subset; varargs only from registers (max 3).
    fn hle_snprintf(&mut self, buf: u32, size: u32, fmt: u32, va: &[u32]) -> Result<u32, String> {
        let f = self.hle_cstr(fmt)?;
        let mut out: Vec<u8> = Vec::new();
        let (mut i, mut ai) = (0usize, 0usize);
        let mut next = |ai: &mut usize| -> Result<u32, String> {
            let v = *va.get(*ai).ok_or_else(|| format!("snprintf: more than {} varargs in {:?}", va.len(), String::from_utf8_lossy(&f)))?;
            *ai += 1; Ok(v)
        };
        while i < f.len() {
            let c = f[i]; i += 1;
            if c != b'%' { out.push(c); continue; }
            let (mut left, mut zero) = (false, false);
            while i < f.len() && (f[i] == b'-' || f[i] == b'0' || f[i] == b'+' || f[i] == b' ') { if f[i] == b'-' { left = true } if f[i] == b'0' { zero = true } i += 1; }
            let mut width = 0usize;
            if i < f.len() && f[i] == b'*' { width = next(&mut ai)? as usize; i += 1; }
            while i < f.len() && f[i].is_ascii_digit() { width = width * 10 + (f[i] - b'0') as usize; i += 1; }
            let mut prec: Option<usize> = None;
            if i < f.len() && f[i] == b'.' { i += 1; let mut p = 0; while i < f.len() && f[i].is_ascii_digit() { p = p * 10 + (f[i] - b'0') as usize; i += 1; } prec = Some(p); }
            while i < f.len() && (f[i] == b'l' || f[i] == b'h' || f[i] == b'z') {
                if f[i] == b'l' && i + 1 < f.len() && f[i + 1] == b'l' { return Err("snprintf: %ll not supported".into()); }
                i += 1;
            }
            let conv = if i < f.len() { f[i] } else { break }; i += 1;
            let body: Vec<u8> = match conv {
                b'%' => b"%".to_vec(),
                b'd' | b'i' => format!("{}", next(&mut ai)? as i32).into_bytes(),
                b'u' => format!("{}", next(&mut ai)?).into_bytes(),
                b'x' => format!("{:x}", next(&mut ai)?).into_bytes(),
                b'X' => format!("{:X}", next(&mut ai)?).into_bytes(),
                b'p' => format!("0x{:x}", next(&mut ai)?).into_bytes(),
                b'c' => vec![next(&mut ai)? as u8],
                b's' => { let p = next(&mut ai)?; let mut s = if p == 0 { b"(null)".to_vec() } else { self.hle_cstr(p)? }; if let Some(p) = prec { s.truncate(p) } s }
                o => return Err(format!("snprintf: conversion %{} not supported", o as char)),
            };
            let pad = width.saturating_sub(body.len());
            if left { out.extend(&body); out.extend(std::iter::repeat(b' ').take(pad)); }
            else if zero && conv != b's' && conv != b'c' {
                let (sign, digits) = if body.first() == Some(&b'-') { (&body[..1], &body[1..]) } else { (&body[..0], &body[..]) };
                out.extend(sign); out.extend(std::iter::repeat(b'0').take(pad)); out.extend(digits);
            } else { out.extend(std::iter::repeat(b' ').take(pad)); out.extend(&body); }
        }
        if size > 0 {
            let n = out.len().min(size as usize - 1);
            for (k, b) in out[..n].iter().enumerate() { self.hle_st8(buf.wrapping_add(k as u32), *b as u32)?; }
            self.hle_st8(buf.wrapping_add(n as u32), 0)?;
        }
        if std::env::var("METAEMU_TRACE_PRINTF").is_ok() { eprintln!("PRINTF {:?}", String::from_utf8_lossy(&out)); }
        Ok(out.len() as u32)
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
            // vec 0x8001012C: strlen(s)  [kernel 0x8003ee7c: n=min(strlen(name),0x80)]
            0x8000_2128 => {
                let mut n = 0u32;
                while self.hle_ld8(a[0].wrapping_add(n))? != 0 { n += 1; if n > 0x10_0000 { return Err("strlen: unterminated".into()); } }
                n
            }
            // vec 0x80010140: memcpy(dst, src, n) -> dst  [same site: copy name, then dst[n]=0]
            0x8000_213C => {
                for i in 0..a[2] { let b = self.hle_ld8(a[1].wrapping_add(i))?; self.hle_st8(a[0].wrapping_add(i), b)?; }
                a[0]
            }
            // vec 0x80010178: snprintf(buf, size, fmt, ...)  [kernel logger 0x8003e4ec:
            // "[%7u.%06u]", "<%08x>", "[%s]", "System started [%u.%06u]"]
            0x8000_2174 => self.hle_snprintf(a[0], a[1], a[2], &a[3..6])?,
            // vec 0x80010184: vsnprintf(buf, size, fmt, ap)  [kernel 0x8003e7a4]
            // Meta va_list (verified on "System started [%u.%06u]"): ap points
            // at the last named arg slot, varargs at DECREASING addresses
            // (stack grows up): va_arg = *(ap -= 4).
            0x8000_2180 => {
                let mut va = Vec::new();
                for k in 1..=16u32 { va.push(self.memory.read32(a[3].wrapping_sub(4 * k)).unwrap_or(0)); }
                self.hle_snprintf(a[0], a[1], a[2], &va)?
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
            // vec 0x80010268: memset(dst, c, n)  [display init: clear framebuffer 0x2062000..0x2062080]
            0x8000_2264 => {
                for i in 0..a[2] { self.hle_st8(a[0].wrapping_add(i), a[1])?; }
                a[0]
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
        if std::env::var("METAEMU_TRACE_ROM").is_ok() { eprintln!("ROM {:#010x} -> {:#x}", pc, ret); }
        r.pc = r.d1[4];
        Ok(())
    }
}
