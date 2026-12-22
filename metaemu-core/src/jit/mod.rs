//! Native code for hot straight-line runs of plain GP instructions
//! (Cranelift). See docs/JIT.md, step 3.
//!
//! Covered exactly (anything else stays with the interpreter), mirroring
//! `MetaCpu::exec_alu` / `exec_cmp` / `exec_shift` / the Branch arm of `exec`:
//! - GP `Enc::Alu` majors 0..4 (ADD/SUB/AND/OR/XOR incl. MOV/MOVT/MB/MT),
//!   unconditional, data-unit destination, operands D0/D1/A0/A1, with or
//!   without the S (flags) bit;
//! - GP `Enc::Cmp` (CMP/TST, immediate or register), unconditional;
//! - GP `Enc::Shift` LSL/ASL/LSR/ASR, unconditional (flags: immediate only);
//! - GP `Enc::Bitop` (ABS, NORM, FFB, RTDW, XSDB/XSDW) and `Enc::MinMax`
//!   (MIN/MAX signed), unconditional, D-unit operands;
//! - a final GP branch (`Bcc` on the flags, `BR`/`B<cc>R` on TXRPT).

use crate::cpu::{RegisterFile, U_A0, U_A1, U_D0, U_D1};
use crate::isa::{Enc, InsnType, Template};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Src { Zero, Imm(u32), Reg(u32, u32) }

#[derive(Clone, Copy, Debug)]
pub enum Op {
    /// dst = a (major) b; `setf` updates ZNCV.
    Alu { major: u32, dst: (u32, u32), a: Src, b: Src, setf: bool, dual: Option<(Src, Src, (u32, u32))> , cc: u32 },
    /// flags of a - b (CMP) or a & b (TST).
    Cmp { a: Src, b: Src, tst: bool },
    /// dst = a shifted by `sh` (Imm or Reg & 31); kind 0 LSL, 1 LSR, 2 ASR.
    Shift { kind: u32, dst: (u32, u32), a: Src, sh: Src, setf: bool, dual: Option<(Src, (u32, u32))> },
    /// Final branch: target, condition code (0 = always), TXRPT repeat form.
    Branch { target: u32, cc: u32, rpt: bool },
    /// GETx/SETx through the memory helpers (plain RAM only, else the trace
    /// exits before this instruction). `ua`: base update, `pp`: post.
    Mem { get: bool, size: u32, reg: (u32, u32), base: (u32, u32), off: Src, ua: bool, pp: bool },
    /// CALLR: link register = pc + 4, jump to `target` (ends the trace).
    Call { target: u32, link: (u32, u32), ret: u32 },
    /// JUMP/CALL: target = base + off; CALL also links base = pc + 4.
    Jump { base: (u32, u32), off: u32, call: bool, ret: u32 },
    /// SWAP: `a`/`b` = Some(reg) or None (= PC). With the PC it is a
    /// call/return and ends the trace; `pc` = this instruction.
    Swap { a: Option<(u32, u32)>, b: Option<(u32, u32)>, pc: u32 },
    /// MGETx/MSETx: registers `regs` of unit `ru` (+pair if 64-bit),
    /// consecutive from [base]; base advances past the block.
    Multi { get: bool, is64: bool, ru: u32, regs: [u32; 8], count: u32, base: (u32, u32) },
    /// Instruction run by the interpreter (`MetaCpu::exec`) from inside the
    /// trace: template/DSP/bitop forms with no native translation.
    Interp { w: u32, pc: u32, tp: usize },
    /// Address-unit ADD/SUB An = An +/- x with the TXMODE modulo wrap
    /// applied by the `jit_mod` helper (exec_alu's modwrap case).
    AddrMod { sub: bool, dst: (u32, u32), a: Src, b: Src },
    /// H11 MAC template (shape of `tmpl_mac_fast`) compiled for the definition
    /// `dw` current at build time; guarded at run time (tdef_w/tdef_mac), else
    /// it runs through jit_exec like Interp.
    TmplMac { n: u32, o: [u32; 4], dw: u32, w: u32, pc: u32, tp: usize },
    /// Generic H11 DSP template (D Tn o0,o1,o2[,o3]): ALU op, optional memory
    /// access via read pipeline or direct, optional accumulator target,
    /// optional post-modify of base register. `major` = dtp.opc >> 28,
    /// `args` = dtp.args (for DACC/ACC2 detection), `shift_kind` = 0 LSL/ASL,
    /// 1 LSR, 2 ASR (only for major 5).
    /// Guarded at run time on `tdef_w[n] == dw`; falls back to `jit_exec`/`exec_tmpl_h11` on mismatch.
    Tmpl { n: u32, o: [u32; 4], dw: u32, major: u32, args: u32, shift_kind: u32, w: u32, pc: u32, tp: usize },
    /// MOV between plain registers (`Enc::MovU2U`), executed if condition
    /// code `cc` holds (0 = always).
    Mov { dst: (u32, u32), src: (u32, u32), cc: u32 },
    /// DSP/GP bitop: XSD byte/halfword, RTDW, ABS, FFB, NORM. `kind`:
    /// 0=XSDB/XSDSB (sign-ext byte), 1=XSDW/XSDSW (sign-ext halfword),
    /// 2=RTDW/RTDSW (rotate 16), 3=ABS, 4=FFB (find first bit), 5=NORM.
    /// `setf` sets flags (Z/N for XSD*/RTD*, C/N for FFB). `dual` is the
    /// DSP dual-unit form (same op on the other data unit).
    Bitop { kind: u32, dst: (u32, u32), a: Src, setf: bool, dual: Option<(Src, (u32, u32))> },
    /// MIN/MAX signed on two D registers. `kind`: 0=MIN, 1=MAX.
    MinMax { kind: u32, dst: (u32, u32), a: Src, b: Src },
}

const U_RD: u32 = 6;
fn short_unit(v: u32) -> u32 { match v & 3 { 0 => U_A1, 1 => U_D0, 2 => U_D1, _ => U_A0 } }
fn pair_unit(u: u32) -> u32 { match u { U_D0 => U_D1, U_D1 => U_D0, U_A0 => U_A1, _ => U_A0 } }
/// A register the native code may touch directly (no PC alias, no special unit).
fn plain_reg(u: u32, n: u32) -> bool { matches!(u, U_D0 | U_D1) || (matches!(u, U_A0 | U_A1) && n < 16) }

fn o2r_unit(base: u32, sel: u32) -> u32 {
    match (base, sel) {
        (U_D0, 0) | (U_D1, 0) => U_A1,
        (U_D0, 1) => U_D1, (U_D1, 1) => U_D0,
        (U_D0, 3) | (U_D1, 3) => U_A0,
        _ => u32::MAX,
    }
}
fn sext16(v: u32) -> u32 { v as u16 as i16 as i32 as u32 }
fn sext19(v: u32) -> u32 { ((v << 13) as i32 >> 13) as u32 }

fn imm16(w: u32, logic_mb: bool) -> u32 {
    let mut v = (w >> 3) & 0xffff;
    if (w >> 1) & 1 != 0 { v = sext16(v); }
    let top = w & 1 != 0;
    if top { v <<= 16; }
    if logic_mb && (w >> 2) & 1 != 0 { v |= if top { 0x0000_ffff } else { 0xffff_0000 }; }
    v
}
fn reg_b(w: u32, base: u32, s2n: u32) -> Option<Src> {
    if w & 1 != 0 {
        let u = o2r_unit(base, s2n >> 3);
        if u == u32::MAX { return None; }
        Some(Src::Reg(u, s2n & 7))
    } else { Some(Src::Reg(base, s2n)) }
}

/// Decode `w` at `pc` into a covered [`Op`].
pub fn decode(w: u32, pc: u32, tp: &Template) -> Option<Op> {
    if tp.ty == InsnType::Dsp { return decode_dsp(w, tp); }
    if tp.ty != InsnType::Gp { return None; }
    let base = if (w >> 24) & 1 != 0 { U_D1 } else { U_D0 };
    let imm = (w >> 25) & 1 != 0;
    let cond = (w >> 26) & 1 != 0;
    let (dn, s1n, s2n) = ((w >> 19) & 31, (w >> 14) & 31, (w >> 9) & 31);
    match tp.enc {
        Enc::Alu => {
            // tp.cond: condition checked by exec (cc in bits 4..1). Bit 26 set
            // without tp.cond: the 8-bit-immediate / unit-select operand format,
            // executed unconditionally.
            if tp.args & 1 != 0 || (tp.cond && !cond) { return None; }
            let major = tp.opc >> 28;
            if major == 6 && !cond && !imm && !tp.cond && tp.ty == InsnType::Gp && !crate::env_flag!("METAEMU_JIT_NO_MUL") {
                // MULD/MUL: low 32 bits; MULW: 16x16 unsigned (exec_alu).
                let kind = if tp.name.starts_with("MULW") { 7 } else if tp.name.starts_with("MUL") { 6 } else { return None };
                if (w >> 27) & 1 != 0 { return None; }
                let b = reg_b(w, base, s2n)?;
                if !plain_reg(base, dn) || !plain_reg(base, s1n) { return None; }
                if let Src::Reg(u, n) = b { if !plain_reg(u, n) { return None; } }
                return Some(Op::Alu { major: kind, dst: (base, dn), a: Src::Reg(base, s1n), b, setf: false, dual: None, cc: 0 });
            }
            if cond && major != 8 {
                // Conditional GP ALU (ADDNE, SUBEQ...): cc in bits 4..1, 8-bit
                // immediate (bits 13..6) or register form with dest unit in bits 8..5.
                if major > 4 || crate::env_flag!("METAEMU_JIT_NO_CALU") { return None; }
                let setf = (w >> 27) & 1 != 0;
                let cc = if tp.cond { (w >> 1) & 0xf } else { 0 };
                if setf && cc != 0 { return None; }
                let a = Src::Reg(base, s1n);
                let (du, b) = if imm {
                    let ca = (w >> 5) & 1 != 0;
                    if ca && tp.cond { return None; } // ca: dest unit overlaps cc
                    (if ca { (w >> 1) & 0xf } else { base }, Src::Imm((w >> 6) & 0xff))
                } else { ((w >> 5) & 0xf, reg_b(w, base, s2n)?) };
                if !plain_reg(du, dn) || !plain_reg(base, s1n) { return None; }
                if let Src::Reg(u, n) = b { if !plain_reg(u, n) { return None; } }
                return Some(Op::Alu { major, dst: (du, dn), a, b, setf, dual: None, cc });
            }
            if major == 8 {
                // Address-unit ADD/SUB (incl. MOV/MOVT): exec_alu applies the
                // modulo wrap only when !o1z && (imm || s1n == dn); not covered.
                let o1z = (w >> 2) & 1 != 0;
                let abase = if (w >> 24) & 1 != 0 { U_A1 } else { U_A0 };
                let sub = (w >> 27) & 1 != 0;
                if (w >> 26) & 1 != 0 {
                    // Conditional form (cc in bits 4..1 when tp.cond): no modulo wrap.
                    if crate::env_flag!("METAEMU_JIT_NO_ACOND") { return None; }
                    let cc = if tp.cond { (w >> 1) & 0xf } else { 0 };
                    if imm {
                        let ca = (w >> 5) & 1 != 0;
                        if ca && tp.cond { return None; }
                        let du = if ca { (w >> 1) & 0xf } else { abase };
                        if !plain_reg(du, dn) || !plain_reg(abase, s1n) { return None; }
                        return Some(Op::Alu { major: if sub { 1 } else { 0 }, dst: (du, dn), a: Src::Reg(abase, s1n), b: Src::Imm((w >> 6) & 0xff), setf: false, dual: None, cc });
                    }
                    let du = (w >> 5) & 0xf;
                    let a = Src::Reg(abase, s1n);
                    let b = if w & 1 != 0 {
                        let u = match (abase, s2n >> 3) { (U_A0, 0) => U_A1, (U_A0, 1) => U_D0, (U_A0, 3) => U_D1, (U_A1, 0) => U_D1, (U_A1, 1) => U_D0, (U_A1, 3) => U_A0, _ => return None };
                        Src::Reg(u, s2n & 7)
                    } else { Src::Reg(abase, s2n) };
                    if !plain_reg(du, dn) || !plain_reg(abase, s1n) { return None; }
                    if let Src::Reg(u, n) = b { if !plain_reg(u, n) { return None; } }
                    return Some(Op::Alu { major: if sub { 1 } else { 0 }, dst: (du, dn), a, b, setf: false, dual: None, cc });
                }
                if !o1z && (imm || s1n == dn) {
                    // Modulo-capable pointer update An = An +/- x.
                    if dn > 15 || crate::env_flag!("METAEMU_JIT_NO_AMOD") || !plain_reg(abase, dn) { return None; }
                    let b = if imm {
                        let mut v = (w >> 3) & 0xffff;
                        if (w >> 1) & 1 != 0 { v = sext16(v); }
                        if w & 1 != 0 { v <<= 16; }
                        Src::Imm(v)
                    } else if w & 1 != 0 {
                        let u = match (abase, s2n >> 3) { (U_A0, 0) => U_A1, (U_A0, 1) => U_D0, (U_A0, 3) => U_D1, (U_A1, 0) => U_D1, (U_A1, 1) => U_D0, (U_A1, 3) => U_A0, _ => return None };
                        Src::Reg(u, s2n & 7)
                    } else { Src::Reg(abase, s2n) };
                    if let Src::Reg(u, n) = b { if !plain_reg(u, n) { return None; } }
                    return Some(Op::AddrMod { sub, dst: (abase, dn), a: Src::Reg(abase, dn), b });
                }
                let (mut d, a, b);
                if imm {
                    let mut v = (w >> 3) & 0xffff;
                    if (w >> 1) & 1 != 0 { v = sext16(v); }
                    if w & 1 != 0 { v <<= 16; }
                    d = dn;
                    if dn & !0xf != 0 { d = dn & 0xf; a = Src::Imm(pc); } else { a = Src::Zero; } // o1z here
                    b = Src::Imm(v);
                } else {
                    d = dn;
                    a = if o1z { Src::Zero } else { Src::Reg(abase, s1n) };
                    b = if w & 1 != 0 {
                        let u = match ((abase, s2n >> 3)) { (U_A0, 0) => U_A1, (U_A0, 1) => U_D0, (U_A0, 3) => U_D1, (U_A1, 0) => U_D1, (U_A1, 1) => U_D0, (U_A1, 3) => U_A0, _ => return None };
                        Src::Reg(u, s2n & 7)
                    } else { Src::Reg(abase, s2n) };
                }
                if !plain_reg(abase, d) { return None; }
                for x in [a, b] { if let Src::Reg(u, n) = x { if !plain_reg(u, n) { return None; } } }
                return Some(Op::Alu { major: if sub { 1 } else { 0 }, dst: (abase, d), a, b, setf: false, dual: None, cc: 0 });
            }
            if major > 4 { return None; }
            let setf = (w >> 27) & 1 != 0;
            let o1z = matches!(major, 0 | 1) && (w >> 2) & 1 != 0;
            let (a, b) = if imm {
                (if o1z { Src::Zero } else { Src::Reg(base, dn) }, Src::Imm(imm16(w, matches!(major, 2 | 3 | 4))))
            } else {
                (if o1z { Src::Zero } else { Src::Reg(base, s1n) }, reg_b(w, base, s2n)?)
            };
            Some(Op::Alu { major, dst: (base, dn), a, b, setf, dual: None, cc: 0 })
        }
        Enc::Cmp => {
            if tp.cond || cond { return None; }
            let tst = tp.name.starts_with("TST");
            let (a, b) = if imm {
                (Src::Reg(base, dn), Src::Imm(imm16(w, true)))
            } else {
                (Src::Reg(base, s1n), reg_b(w, base, s2n)?)
            };
            Some(Op::Cmp { a, b, tst })
        }
        Enc::Shift => {
            if tp.cond || cond { return None; }
            let n = tp.name;
            let kind = if n.starts_with("LSL") || n.starts_with("ASL") { 0 } else if n.starts_with("LSR") { 1 } else if n.starts_with("ASR") { 2 } else { return None };
            let setf = (w >> 27) & 1 != 0;
            let sh = if imm { Src::Imm((w >> 9) & 31) } else { if setf { return None; } Src::Reg(base, s2n) };
            Some(Op::Shift { kind, dst: (base, dn), a: Src::Reg(base, s1n), sh, setf, dual: None })
        }
        Enc::GetSet => {
            let is_get = tp.opc >> 28 == 0xC;
            let size = match (w >> 24) & 5 { 5 => 8, 4 => 4, 1 => 2, _ => 1 };
            let ru = (w >> 1) & 0xf;
            let rn = (w >> 19) & 31;
            if ru == U_RD || !plain_reg(ru, rn) || (size == 8 && !plain_reg(pair_unit(ru), rn)) { return None; }
            let bu = short_unit(w >> 5);
            let bn = (w >> 14) & 31;
            if !plain_reg(bu, bn) { return None; }
            let off = if (w >> 25) & 1 != 0 {
                Src::Imm(((((w >> 8) & 0x3f) << 26) as i32 >> 26).wrapping_mul(size as i32) as u32)
            } else {
                let on = (w >> 9) & 31;
                if !plain_reg(bu, on) { return None; }
                Src::Reg(bu, on)
            };
            if (is_get && crate::env_flag!("METAEMU_JIT_NO_GET")) || (!is_get && crate::env_flag!("METAEMU_JIT_NO_SET")) { return None; }
            Some(Op::Mem { get: is_get, size, reg: (ru, rn), base: (bu, bn), off, ua: (w >> 7) & 1 != 0, pp: w & 1 != 0 })
        }
        Enc::GetSetExt => {
            // exec_get_set_ext: base unit/number from bits 5/0, 12-bit scaled
            // immediate offset, no base update; minor 6 (MOV to RD) excluded.
            let minor = (tp.opc >> 24) & 0xf;
            if minor == 6 { return None; }
            let is_get = minor == 7;
            let size = match (w >> 1) & 3 { 3 => 8, 2 => 4, 1 => 2, _ => 1 };
            let (ru, rn) = (short_unit(w >> 3), (w >> 19) & 31);
            let (bu, bn) = (short_unit(w >> 5), w & 1);
            if !plain_reg(ru, rn) || (size == 8 && !plain_reg(pair_unit(ru), rn)) || !plain_reg(bu, bn) { return None; }
            if (is_get && crate::env_flag!("METAEMU_JIT_NO_GET")) || (!is_get && crate::env_flag!("METAEMU_JIT_NO_SET")) { return None; }
            let off = ((((w >> 7) & 0xfff) << 20) as i32 >> 20).wrapping_mul(size as i32) as u32;
            Some(Op::Mem { get: is_get, size, reg: (ru, rn), base: (bu, bn), off: Src::Imm(off), ua: false, pp: false })
        }
        Enc::Callr => {
            if tp.cond { return None; }
            let link = (short_unit(w >> 3), w & 7);
            if !plain_reg(link.0, link.1) { return None; }
            Some(Op::Call { target: pc.wrapping_add(sext19((w >> 5) & 0x7ffff).wrapping_mul(4)), link, ret: pc.wrapping_add(4) })
        }
        Enc::Jump => {
            if tp.cond { return None; }
            let base = (short_unit(w), (w >> 19) & 31);
            if !plain_reg(base.0, base.1) { return None; }
            Some(Op::Jump { base, off: (w >> 3) & 0xffff, call: tp.name == "CALL", ret: pc.wrapping_add(4) })
        }
        Enc::Swap => {
            // Conditional template with cc = 0 (always) is the common encoding.
            if tp.cond && ((w >> 1) & 0xf != 0 || crate::env_flag!("METAEMU_JIT_NO_SWAPAL")) { return None; }
            let (su, sn) = ((w >> 10) & 0xf, (w >> 19) & 31);
            let (du, dn) = ((w >> 5) & 0xf, (w >> 14) & 31);
            let a = if su == 0xA { None } else if plain_reg(su, sn) { Some((su, sn)) } else { return None };
            let b = if du == 0xA { None } else if plain_reg(du, dn) { Some((du, dn)) } else { return None };
            if a.is_none() && b.is_none() { return None; }
            Some(Op::Swap { a, b, pc })
        }
        Enc::MgetMset => {
            let minor = (tp.opc >> 24) & 0xf;
            if minor & 6 == 6 || tp.cond { return None; }
            let get = tp.opc >> 28 == 0xC;
            let is64 = minor & 1 != 0;
            let ru = short_unit(w >> 3);
            let rn = (w >> 19) & 31;
            let mut rmask = (w >> 7) & 0x7f;
            let base = (short_unit(w >> 5), (w >> 14) & 31);
            if !plain_reg(base.0, base.1) { return None; }
            let mut regs = [0u32; 8];
            let mut count = 0usize;
            regs[0] = rn; count += 1;
            for i in 1..8 { if rmask & 1 != 0 { regs[count] = rn + i; count += 1; } rmask >>= 1; }
            for &r in &regs[..count] {
                if !plain_reg(ru, r) || (is64 && !plain_reg(pair_unit(ru), r)) { return None; }
                if get && ((ru, r) == base || (is64 && (pair_unit(ru), r) == base)) { return None; }
            }
            if (get && crate::env_flag!("METAEMU_JIT_NO_GET")) || (!get && crate::env_flag!("METAEMU_JIT_NO_SET")) { return None; }
            Some(Op::Multi { get, is64, ru, regs, count: count as u32, base })
        }
        Enc::MovU2U => {
            if matches!(w, 0x0138_0804 | 0x0120_0e04 | 0xa320_8880 | 0xa340_04a0) { return None; }
            let cc = if tp.cond { (w >> 1) & 0xf } else { 0 };
            let is_kick = (w & 1) != 0 && (w >> 9) & 1 == 0;
            if is_kick { return None; }
            let (du, dn) = ((w >> 5) & 0xf, (w >> 14) & 31);
            let (su, sn) = ((w >> 10) & 0xf, (w >> 19) & 31);
            if du == 5 && dn == 0 && cc == 0 && plain_reg(su, sn) && !crate::env_flag!("METAEMU_JIT_NO_MOVPC") {
                // MOV PC,Rx (e.g. return through D1RtP): register jump, ends the trace.
                return Some(Op::Jump { base: (su, sn), off: 0, call: false, ret: pc.wrapping_add(4) });
            }
            if !plain_reg(du, dn) || !plain_reg(su, sn) { return None; }
            Some(Op::Mov { dst: (du, dn), src: (su, sn), cc })
        }
        Enc::Bitop if !crate::env_flag!("METAEMU_JIT_NO_BITOP") => {
            // Must match MetaCpu::exec_bitop exactly. FFB/NORM (flag and zero
            // semantics) and the SWAP-encoded forms (destination unit swap)
            // stay interpreted.
            if tp.opc >> 28 == 0xA { return None; }
            let base = if (w >> 24) & 1 != 0 { U_D1 } else { U_D0 };
            let rn = (w >> 14) & 31;
            let dn = (w >> 19) & 31;
            if !plain_reg(base, rn) || !plain_reg(base, dn) { return None; }
            let kind = match tp.name {
                "XSDB" | "XSDSB" => 0,
                "XSDW" | "XSDSW" => 1,
                "RTDW" | "RTDSW" => 2,
                "ABS" => 3,
                _ => return None,
            };
            // Flags only for the S forms (set_nz on the result).
            let setf = tp.name.starts_with("XSDS") || tp.name == "RTDSW";
            // Dual DSP form: ABS is recomputed on the other unit's source; the
            // other ops write the same result r to the other unit (interpreter).
            let dual = if tp.ty == InsnType::Dsp && (w & 0x10) != 0 {
                let other = pair_unit(base);
                if !plain_reg(other, rn) || !plain_reg(other, dn) { return None; }
                if kind == 3 { Some((Src::Reg(other, rn), (other, dn))) } else { Some((Src::Reg(base, rn), (other, dn))) }
            } else { None };
            Some(Op::Bitop { kind, dst: (base, dn), a: Src::Reg(base, rn), setf, dual })
        }
        Enc::MinMax if !crate::env_flag!("METAEMU_JIT_NO_BITOP") => {
            let bu = if (w >> 24) & 0xf != 0 { U_D1 } else { U_D0 };
            let rn_a = (w >> 14) & 31;
            let rn_b = (w >> 9) & 31;
            let rn_d = (w >> 19) & 31;
            if !plain_reg(bu, rn_a) || !plain_reg(bu, rn_b) || !plain_reg(bu, rn_d) { return None; }
            let kind = if tp.name.starts_with("MIN") { 0 } else { 1 };
            Some(Op::MinMax { kind, dst: (bu, rn_d), a: Src::Reg(bu, rn_a), b: Src::Reg(bu, rn_b) })
        }
        Enc::Branch => {
            let target = pc.wrapping_add(sext19((w >> 5) & 0x7ffff).wrapping_mul(4));
            let rpt = tp.name.len() > 1 && tp.name.ends_with('R');
            let cc = if tp.cond { (w >> 1) & 0xf } else { 0 };
            Some(Op::Branch { target, cc, rpt })
        }
        _ => None,
    }
}

/// Plain DSP-pipe ALU/shift forms (`Enc::Dalu`, H11 model), mirroring the
/// DSP branches of `exec_alu` / `exec_shift` that apply to them.
fn decode_dsp(w: u32, tp: &Template) -> Option<Op> {
    if tp.enc != Enc::Dalu || tp.cond || tp.args >= 0x8000 || !crate::cpu::tmpl_h11() { return None; }
    if crate::env_flag!("METAEMU_JIT_NO_DSP") { return None; }
    if (w & 0x0200_0002) == 0x2 && tp.opc >> 28 != 9 { return None; } // template-usage (exec_dlt)
    if tp.args & 0x04 != 0 && w & 0x40 != 0 { return None; }          // excluded from dsp_alu
    let major = tp.opc >> 28;
    let imm = (w >> 25) & 1 != 0;
    let cond = (w >> 26) & 1 != 0;
    if cond || w & 1 != 0 { return None; }                              // conditional, o2r / RD pipe
    let base = if (w >> 24) & 1 != 0 { U_D1 } else { U_D0 };
    let other = if base == U_D0 { U_D1 } else { U_D0 };
    let (dn, s1n, s2n) = ((w >> 19) & 31, (w >> 14) & 31, (w >> 9) & 31);
    if dn > 15 || (!imm && (s1n > 15 || s2n > 15)) { return None; }   // DSPRAM / accumulators
    match major {
        0..=4 => {
            if tp.args & 0x08 != 0 && ((w >> 6) & 5) == 5 { return None; } // XACC
            if tp.args & 0x10 != 0 && (w & 0x84) != 0 && (16..20).contains(&dn) { return None; }
            let o1z = matches!(major, 0 | 1) && (w >> 2) & 1 != 0;
            let setf = (w >> 27) & 1 != 0;
            if imm {
                let mut v = (w >> 3) & 0xffff;
                if (w >> 1) & 1 != 0 { v = sext16(v); }
                let a = if o1z { Src::Zero } else { Src::Reg(base, dn) };
                // H11 dual immediate (bit 2): same op in the other unit.
                let dual = if (w & 0x4) != 0 { Some((if o1z { Src::Zero } else { Src::Reg(other, dn) }, Src::Imm(v), (other, dn))) } else { None };
                Some(Op::Alu { major, dst: (base, dn), a, b: Src::Imm(v), setf, dual, cc: 0 })
            } else {
                let a = if o1z { Src::Zero } else { Src::Reg(base, s1n) };
                let dual = if (w & 0x10) != 0 { Some((if o1z { Src::Zero } else { Src::Reg(other, s1n) }, Src::Reg(other, s2n), (other, dn))) } else { None };
                Some(Op::Alu { major, dst: (base, dn), a, b: Src::Reg(base, s2n), setf, dual, cc: 0 })
            }
        }
        5 => {
            if !imm { return None; } // register shifts are dsp_shift (signed) in H11
            let n = tp.name;
            let kind = if n.starts_with("LSL") || n.starts_with("ASL") { 0 } else if n.starts_with("LSR") { 1 } else if n.starts_with("ASR") { 2 } else { return None };
            let sh = (w >> 9) & 31;
            let dual = if (w & 0x10) != 0 { Some((Src::Reg(other, s1n), (other, dn))) } else { None };
            if s1n > 15 { return None; }
            Some(Op::Shift { kind, dst: (base, dn), a: Src::Reg(base, s1n), sh: Src::Imm(sh), setf: (w >> 27) & 1 != 0, dual })
        }
        _ => None,
    }
}

#[cfg(feature = "jit")]
mod native {
    use super::*;
    use cranelift_codegen::ir::condcodes::IntCC;
    use cranelift_codegen::ir::{types, AbiParam, InstBuilder, MemFlagsData, Value};
    use cranelift_codegen::settings::{self, Configurable};
    use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
    use cranelift_jit::{JITBuilder, JITModule};
    use cranelift_module::{Linkage, Module};

    /// Runs the trace: (regs, cpu, lookup_fn) -> (executed << 32) | next PC.
    /// `lookup_fn(cpu, pc) -> *const u8` returns the native function pointer of
    /// the compiled trace at `pc`, or 0 if none (not compiled, invalid, or
    /// needs full per-PC handling). When non-zero, the trace does a direct
    /// indirect call to the next trace instead of returning to Rust.
    pub type TraceFn = unsafe extern "C" fn(*mut RegisterFile, *mut u8, *const u8) -> u64;

    fn reg_off(unit: u32, n: u32) -> i32 {
        let base = match unit {
            U_D0 => std::mem::offset_of!(RegisterFile, d0),
            U_D1 => std::mem::offset_of!(RegisterFile, d1),
            U_A0 => std::mem::offset_of!(RegisterFile, a0),
            _ => std::mem::offset_of!(RegisterFile, a1),
        };
        (base + 4 * (n & 31) as usize) as i32
    }
    fn ct_off(n: usize) -> i32 { (std::mem::offset_of!(RegisterFile, ct) + 4 * n) as i32 }

    pub struct Compiler { module: JITModule, ctx: cranelift_codegen::Context, fctx: FunctionBuilderContext, n: u64 }

    impl Compiler {
        /// `ld`/`st`: the memory helpers (see `MetaCpu::jit_ld/jit_st`).
        /// `lookup`: `jit_trace_lookup(cpu, pc) -> *const u8` for trace linking.
        pub fn new(ld: *const u8, st: *const u8, range: *const u8, ex: *const u8, md: *const u8, drd: *const u8, dwr: *const u8, tmem: *const u8, lookup: *const u8) -> Option<Self> {
            let mut fb = settings::builder();
            fb.set("opt_level", "speed").ok()?;
            fb.set("enable_verifier", if std::env::var_os("METAEMU_JIT_VERIFY").is_some() { "true" } else { "false" }).ok()?;
            let isa = cranelift_native::builder().ok()?.finish(settings::Flags::new(fb)).ok()?;
            let mut jb = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
            jb.symbol("jit_ld", ld);
            jb.symbol("jit_st", st);
            jb.symbol("jit_range", range);
            jb.symbol("jit_exec", ex);
            jb.symbol("jit_mod", md);
            jb.symbol("jit_drd", drd);
            jb.symbol("jit_dwr", dwr);
            jb.symbol("jit_tmem", tmem);
            jb.symbol("jit_trace_lookup", lookup);
            let module = JITModule::new(jb);
            let ctx = module.make_context();
            Some(Self { module, ctx, fctx: FunctionBuilderContext::new(), n: 0 })
        }

        /// Compile ops starting at `pc` (one per word); returns the function.
        pub fn compile(&mut self, pc: u32, ops: &[Op]) -> Option<TraceFn> {
            let ptr = self.module.target_config().pointer_type();
            self.ctx.func.signature.params.clear();
            self.ctx.func.signature.returns.clear();
            self.ctx.func.signature.params.push(AbiParam::new(ptr));
            self.ctx.func.signature.params.push(AbiParam::new(ptr));
            self.ctx.func.signature.params.push(AbiParam::new(ptr)); // lookup_fn
            self.ctx.func.signature.returns.push(AbiParam::new(types::I64));
            // jit_ld(cpu, dst_lo*, dst_hi*, addr, size) -> ok; jit_st(cpu, addr, size, lo, hi) -> ok
            let mut sld = self.module.make_signature();
            for t in [ptr, ptr, ptr, types::I32, types::I32] { sld.params.push(AbiParam::new(t)); }
            sld.returns.push(AbiParam::new(types::I32));
            let mut sst = self.module.make_signature();
            for t in [ptr, types::I32, types::I32, types::I32, types::I32] { sst.params.push(AbiParam::new(t)); }
            sst.returns.push(AbiParam::new(types::I32));
            let fld = self.module.declare_function("jit_ld", Linkage::Import, &sld).ok()?;
            let fst = self.module.declare_function("jit_st", Linkage::Import, &sst).ok()?;
            // jit_range(cpu, addr, len, store) -> ok
            let mut srg = self.module.make_signature();
            for t in [ptr, types::I32, types::I32, types::I32] { srg.params.push(AbiParam::new(t)); }
            srg.returns.push(AbiParam::new(types::I32));
            let frg = self.module.declare_function("jit_range", Linkage::Import, &srg).ok()?;
            // jit_exec(cpu, w, pc, tp) -> 1 next / 2 redirected / 0 error
            let mut sex = self.module.make_signature();
            for t in [ptr, types::I32, types::I32, ptr] { sex.params.push(AbiParam::new(t)); }
            sex.returns.push(AbiParam::new(types::I32));
            let fex = self.module.declare_function("jit_exec", Linkage::Import, &sex).ok()?;
            // jit_mod(cpu, unit, old, new) -> wrapped new
            let mut smd = self.module.make_signature();
            for t in [ptr, types::I32, types::I32, types::I32] { smd.params.push(AbiParam::new(t)); }
            smd.returns.push(AbiParam::new(types::I32));
            let fmd = self.module.declare_function("jit_mod", Linkage::Import, &smd).ok()?;
            // jit_drd(cpu, unit1, code) -> u32 ; jit_dwr(cpu, unit1, code, val) -> u32
            let mut sdr = self.module.make_signature();
            for t in [ptr, types::I32, types::I32] { sdr.params.push(AbiParam::new(t)); }
            sdr.returns.push(AbiParam::new(types::I32));
            let fdr = self.module.declare_function("jit_drd", Linkage::Import, &sdr).ok()?;
            let mut sdw = self.module.make_signature();
            for t in [ptr, types::I32, types::I32, types::I32] { sdw.params.push(AbiParam::new(t)); }
            sdw.returns.push(AbiParam::new(types::I32));
            let fdw = self.module.declare_function("jit_dwr", Linkage::Import, &sdw).ok()?;
            // jit_tmem(cpu, dw, out*) -> ok (out = lo | hi << 32)
            let mut stm = self.module.make_signature();
            for t in [ptr, types::I32, ptr] { stm.params.push(AbiParam::new(t)); }
            stm.returns.push(AbiParam::new(types::I32));
            let ftm = self.module.declare_function("jit_tmem", Linkage::Import, &stm).ok()?;
            // jit_trace_lookup(cpu, pc) -> *const u8 (next trace fn or 0)
            let mut slk = self.module.make_signature();
            for t in [ptr, types::I32] { slk.params.push(AbiParam::new(t)); }
            slk.returns.push(AbiParam::new(ptr));
            let flk = self.module.declare_function("jit_trace_lookup", Linkage::Import, &slk).ok()?;
            self.n += 1;
            let id = self.module.declare_function(&format!("t{}", self.n), Linkage::Local, &self.ctx.func.signature).ok()?;
            let fcfg = self.module.target_config();
            {
                let mut b = FunctionBuilder::new(&mut self.ctx.func, &mut self.fctx);
                let blk = b.create_block();
                b.append_block_params_for_function_params(blk);
                b.switch_to_block(blk);
                b.seal_block(blk);
                let regs = b.block_params(blk)[0];
                let cpu = b.block_params(blk)[1];
                let lookup_fn_param = b.block_params(blk)[2];
                let fl = MemFlagsData::trusted();
                let rld = self.module.declare_func_in_func(fld, b.func);
                let rst = self.module.declare_func_in_func(fst, b.func);
                let rrg = self.module.declare_func_in_func(frg, b.func);
                let rex = self.module.declare_func_in_func(fex, b.func);
                let rmd = self.module.declare_func_in_func(fmd, b.func);
                let rdr = self.module.declare_func_in_func(fdr, b.func);
                let rdw = self.module.declare_func_in_func(fdw, b.func);
                let rtm = self.module.declare_func_in_func(ftm, b.func);
                let rlk = self.module.declare_func_in_func(flk, b.func);
                // Signature for indirect call to a trace: (regs, cpu, lookup_fn) -> u64
                let mut stc = self.module.make_signature();
                for t in [ptr, ptr, ptr] { stc.params.push(AbiParam::new(t)); }
                stc.returns.push(AbiParam::new(types::I64));
                let stc_id = b.func.dfg.signatures.push(stc);
                let link_slot = b.create_sized_stack_slot(cranelift_codegen::ir::StackSlotData::new(cranelift_codegen::ir::StackSlotKind::ExplicitSlot, 8, 3));
                let slot = link_slot;
                // (executed << 32) | pc
                let pack = |b: &mut FunctionBuilder, k: u32, pcv: Value| -> Value {
                    let p = b.ins().uextend(types::I64, pcv);
                    let kk = b.ins().iconst(types::I64, (k as i64) << 32);
                    b.ins().bor(p, kk)
                };
                let src = |b: &mut FunctionBuilder, s: Src| -> Value {
                    match s {
                        Src::Zero => b.ins().iconst(types::I32, 0),
                        Src::Imm(v) => b.ins().iconst(types::I32, v as i32 as i64),
                        Src::Reg(u, n) => b.ins().load(types::I32, fl, regs, reg_off(u, n)),
                    }
                };
                let b2i = |b: &mut FunctionBuilder, v: Value| b.ins().uextend(types::I32, v);
                // flags: ct[2] = (ct[2] & !0xf) | c | v<<1 | n<<2 | z<<3; None keeps a bit.
                let set_flags = |b: &mut FunctionBuilder, r: Value, c: Option<Value>, v: Option<Value>| {
                    let old = b.ins().load(types::I32, fl, regs, ct_off(2));
                    let zb = b.ins().icmp_imm(IntCC::Equal, r, 0);
                    let z = b2i(b, zb);
                    let nb = b.ins().icmp_imm(IntCC::SignedLessThan, r, 0);
                    let n = b2i(b, nb);
                    let mut keep: i64 = !0xc;
                    let mut acc = b.ins().ishl_imm(z, 3);
                    let n2 = b.ins().ishl_imm(n, 2);
                    acc = b.ins().bor(acc, n2);
                    if let Some(c) = c { keep &= !1; acc = b.ins().bor(acc, c); }
                    if let Some(v) = v { keep &= !2; let v1 = b.ins().ishl_imm(v, 1); acc = b.ins().bor(acc, v1); }
                    let m = b.ins().band_imm(old, keep);
                    let nv = b.ins().bor(m, acc);
                    b.ins().store(fl, nv, regs, ct_off(2));
                };
                // Condition code `cc` on the current flags -> i32 0/1 (exec's cond()).
                let cond_val = |b: &mut FunctionBuilder, cc: u32| -> Value {
                    let f = b.ins().load(types::I32, fl, regs, ct_off(2));
                    let bit = |b: &mut FunctionBuilder, k: i64| { let t = b.ins().ushr_imm(f, k); b.ins().band_imm(t, 1) };
                    let (c, v, n, z) = (bit(b, 0), bit(b, 1), bit(b, 2), bit(b, 3));
                    let one = b.ins().iconst(types::I32, 1);
                    let not = |b: &mut FunctionBuilder, x: Value| b.ins().bxor(x, one);
                    match cc {
                        0 => one,
                        1 => z, 2 => not(b, z), 3 => c, 4 => not(b, c), 5 => n, 6 => not(b, n), 7 => v, 8 => not(b, v),
                        9 => { let nc = not(b, c); let nz = not(b, z); b.ins().band(nc, nz) }
                        10 => b.ins().bor(c, z),
                        11 => { let e = b.ins().bxor(n, v); not(b, e) }
                        12 => b.ins().bxor(n, v),
                        13 => { let e = b.ins().bxor(n, v); let ne = not(b, e); let nz = not(b, z); b.ins().band(nz, ne) }
                        14 => { let e = b.ins().bxor(n, v); b.ins().bor(z, e) }
                        _ => b.ins().iconst(types::I32, 0),
                    }
                };
                let mut ret: Option<Value> = None;
                let mut end = pc.wrapping_add(4 * ops.len() as u32);
                for (k, op) in ops.iter().enumerate() {
                    let at = pc.wrapping_add(4 * k as u32);
                    match *op {
                        Op::Alu { major, dst, a, b: bb, setf, dual, cc } => {
                            let x = src(&mut b, a);
                            let y = src(&mut b, bb);
                            // Dual-unit DSP op: computed from pre-write values,
                            // written before the primary (exec_alu order).
                            if let Some((da, db, dd)) = dual {
                                let x2 = src(&mut b, da);
                                let y2 = src(&mut b, db);
                                let r2 = match major { 0 => b.ins().iadd(x2, y2), 1 => b.ins().isub(x2, y2), 2 => b.ins().band(x2, y2), 3 => b.ins().bor(x2, y2), _ => b.ins().bxor(x2, y2) };
                                b.ins().store(fl, r2, regs, reg_off(dd.0, dd.1));
                            }
                            let r = match major { 0 => b.ins().iadd(x, y), 1 => b.ins().isub(x, y), 2 => b.ins().band(x, y), 3 => b.ins().bor(x, y),
                                6 => b.ins().imul(x, y),
                                7 => { let xm = b.ins().band_imm(x, 0xffff); let ym = b.ins().band_imm(y, 0xffff); b.ins().imul(xm, ym) }
                                _ => b.ins().bxor(x, y) };
                            if setf {
                                match major {
                                    0 => {
                                        let cb = b.ins().icmp(IntCC::UnsignedLessThan, r, x);
                                        let c = b2i(&mut b, cb);
                                        let t1 = b.ins().bxor(x, r); let t2 = b.ins().bxor(y, r);
                                        let t = b.ins().band(t1, t2); let v = b.ins().ushr_imm(t, 31);
                                        set_flags(&mut b, r, Some(c), Some(v));
                                    }
                                    1 => {
                                        let cb = b.ins().icmp(IntCC::UnsignedLessThan, x, y);
                                        let c = b2i(&mut b, cb);
                                        let t1 = b.ins().bxor(x, y); let t2 = b.ins().bxor(x, r);
                                        let t = b.ins().band(t1, t2); let v = b.ins().ushr_imm(t, 31);
                                        set_flags(&mut b, r, Some(c), Some(v));
                                    }
                                    _ => { let z0 = b.ins().iconst(types::I32, 0); set_flags(&mut b, r, Some(z0), Some(z0)); }
                                }
                            }
                            let r = if cc == 0 { r } else {
                                let t = cond_val(&mut b, cc);
                                let old = b.ins().load(types::I32, fl, regs, reg_off(dst.0, dst.1));
                                b.ins().select(t, r, old)
                            };
                            b.ins().store(fl, r, regs, reg_off(dst.0, dst.1));
                        }
                        Op::Cmp { a, b: bb, tst } => {
                            let x = src(&mut b, a);
                            let y = src(&mut b, bb);
                            if tst {
                                let r = b.ins().band(x, y);
                                let z0 = b.ins().iconst(types::I32, 0);
                                set_flags(&mut b, r, Some(z0), Some(z0));
                            } else {
                                let r = b.ins().isub(x, y);
                                let cb = b.ins().icmp(IntCC::UnsignedLessThan, x, y);
                                let c = b2i(&mut b, cb);
                                let t1 = b.ins().bxor(x, y); let t2 = b.ins().bxor(x, r);
                                let t = b.ins().band(t1, t2); let v = b.ins().ushr_imm(t, 31);
                                set_flags(&mut b, r, Some(c), Some(v));
                            }
                        }
                        Op::Shift { kind, dst, a, sh, setf, dual } => {
                            let x = src(&mut b, a);
                            // exec_shift: flags, then the dual write, then the primary.
                            let dual_vals = dual.map(|(da, dd)| (src(&mut b, da), dd));
                            let s = match sh { Src::Imm(v) => b.ins().iconst(types::I32, (v & 31) as i64), other => { let v = src(&mut b, other); b.ins().band_imm(v, 31) } };
                            let r = match kind { 0 => b.ins().ishl(x, s), 1 => b.ins().ushr(x, s), _ => b.ins().sshr(x, s) };
                            if setf {
                                let shv = if let Src::Imm(v) = sh { v & 31 } else { 0 };
                                let c = if shv == 0 { None } else if kind == 0 {
                                    let t = b.ins().ushr_imm(x, (32 - shv) as i64); Some(b.ins().band_imm(t, 1))
                                } else {
                                    let t = b.ins().ushr_imm(x, (shv - 1) as i64); Some(b.ins().band_imm(t, 1))
                                };
                                set_flags(&mut b, r, c, None);
                            }
                            if let Some((x2, dd)) = dual_vals {
                                let r2 = match kind { 0 => b.ins().ishl(x2, s), 1 => b.ins().ushr(x2, s), _ => b.ins().sshr(x2, s) };
                                b.ins().store(fl, r2, regs, reg_off(dd.0, dd.1));
                            }
                            b.ins().store(fl, r, regs, reg_off(dst.0, dst.1));
                        }
                        Op::TmplMac { n, o, dw, w, pc: ipc, tp } => {
                            let fast = b.create_block();
                            let slow = b.create_block();
                            let done = b.create_block();
                            let exit = b.create_block();
                            // guard: same definition still in the slot
                            let gw = b.ins().load(types::I32, fl, regs, (std::mem::offset_of!(RegisterFile, tdef_w) + 4 * n as usize) as i32);
                            let gm = b.ins().uload8(types::I32, fl, regs, (std::mem::offset_of!(RegisterFile, tdef_mac) + n as usize) as i32);
                            let e1 = b.ins().icmp_imm(IntCC::Equal, gw, dw as i32 as i64);
                            let e2 = b.ins().icmp_imm(IntCC::NotEqual, gm, 0);
                            let ok = b.ins().band(e1, e2);
                            b.ins().brif(ok, fast, &[], slow, &[]);
                            // slow: through jit_exec (generic path)
                            b.switch_to_block(slow);
                            b.seal_block(slow);
                            let wv = b.ins().iconst(types::I32, w as i32 as i64);
                            let pv = b.ins().iconst(types::I32, ipc as i32 as i64);
                            let tv = b.ins().iconst(ptr, tp as i64);
                            let call = b.ins().call(rex, &[cpu, wv, pv, tv]);
                            let rv = b.inst_results(call)[0];
                            let isok = b.ins().icmp_imm(IntCC::Equal, rv, 1);
                            b.ins().brif(isok, done, &[], exit, &[]);
                            // fast: native MAC
                            b.switch_to_block(fast);
                            b.seal_block(fast);
                            for (i, &v) in o.iter().enumerate() {
                                let c = b.ins().iconst(types::I32, v as i64);
                                b.ins().store(fl, c, regs, (std::mem::offset_of!(RegisterFile, tmpl) + 16 * n as usize + 4 * i) as i32);
                            }
                            let dual = dw & 0x10 != 0;
                            let unit1 = (dw >> 24) & 1 != 0;
                            let units: Vec<bool> = if dual { vec![false, true] } else { vec![unit1] };
                            let nodrmod = crate::env_flag!("METAEMU_NO_DRMOD") || crate::env_flag!("METAEMU_JIT_NO_DRAM");
                            let mut rd = |b: &mut FunctionBuilder, u: bool, code: u32| -> Value {
                                if code < 16 { return b.ins().load(types::I32, fl, regs, reg_off(if u { U_D1 } else { U_D0 }, code)); }
                                if nodrmod {
                                    let uv = b.ins().iconst(types::I32, u as i64);
                                    let cv = b.ins().iconst(types::I32, code as i64);
                                    let call = b.ins().call(rdr, &[cpu, uv, cv]);
                                    return b.inst_results(call)[0];
                                }
                                // Inline dsp_ram_addr_h11 (read side) + word load from the
                                // inline DSP RAM. Wrap past the end of the RAM -> helper read.
                                let (bk, p, m) = ((code >> 3) & 1, (code >> 2) & 1, code & 3);
                                let ptr_i = (bk * 4 + p) as usize;
                                let inc_i = (8 + bk * 4) as usize;
                                let ro = std::mem::offset_of!(RegisterFile, dsp_ram_regs) + 64 * u as usize;
                                let a = b.ins().load(types::I32, fl, regs, (ro + 4 * ptr_i) as i32);
                                if m != 0 {
                                    let d = if m == 1 { b.ins().iconst(types::I32, 1) } else { b.ins().load(types::I32, fl, regs, (ro + 4 * (inc_i + (m == 3) as usize)) as i32) };
                                    let n0 = b.ins().iadd(a, d);
                                    let drs = b.ins().load(types::I32, fl, regs, ct_off(15));
                                    let ms = if bk == 1 { let t = b.ins().ushr_imm(drs, 16); b.ins().band_imm(t, 0xfff) } else { b.ins().band_imm(drs, 0xfff) };
                                    let wrap = b.create_block();
                                    let join = b.create_block();
                                    b.append_block_param(join, types::I32);
                                    let big = b.ins().icmp_imm(IntCC::UnsignedGreaterThanOrEqual, ms, 2);
                                    b.ins().brif(big, wrap, &[], join, &[n0.into()]);
                                    b.switch_to_block(wrap);
                                    b.seal_block(wrap);
                                    // p2 = next_power_of_two(ms) = 1 << (32 - clz(ms - 1))
                                    let m1 = b.ins().iadd_imm(ms, -1);
                                    let lz = b.ins().clz(m1);
                                    let c32 = b.ins().iconst(types::I32, 32);
                                    let sh = b.ins().isub(c32, lz);
                                    let one = b.ins().iconst(types::I32, 1);
                                    let p2 = b.ins().ishl(one, sh);
                                    let p2m = b.ins().iadd_imm(p2, -1);
                                    let np = b.ins().bnot(p2m);
                                    let start = b.ins().band(a, np);
                                    let x = b.ins().isub(n0, start);
                                    let r0 = b.ins().srem(x, ms);
                                    let neg = b.ins().icmp_imm(IntCC::SignedLessThan, r0, 0);
                                    let r1 = b.ins().iadd(r0, ms);
                                    let r = b.ins().select(neg, r1, r0);
                                    let n1 = b.ins().iadd(start, r);
                                    b.ins().jump(join, &[n1.into()]);
                                    b.switch_to_block(join);
                                    b.seal_block(join);
                                    let nv = b.block_params(join)[0];
                                    b.ins().store(fl, nv, regs, (ro + 4 * ptr_i) as i32);
                                }
                                let ad = b.ins().ishl_imm(a, 2);
                                let ad = b.ins().band_imm(ad, 0xFFFF);
                                let inl = b.create_block();
                                let hlp = b.create_block();
                                let jn = b.create_block();
                                b.append_block_param(jn, types::I32);
                                let fits = b.ins().icmp_imm(IntCC::UnsignedLessThanOrEqual, ad, 0xFFFC);
                                b.ins().brif(fits, inl, &[], hlp, &[]);
                                b.switch_to_block(inl);
                                b.seal_block(inl);
                                let ad64 = b.ins().uextend(ptr, ad);
                                let bp = b.ins().load(ptr, fl, regs, std::mem::offset_of!(RegisterFile, dsp_ram) as i32);
                                let base = b.ins().iadd_imm(bp, 0x1_0000 * u as i64);
                                let at_ = b.ins().iadd(base, ad64);
                                let v = b.ins().load(types::I32, fl, at_, 0);
                                b.ins().jump(jn, &[v.into()]);
                                b.switch_to_block(hlp);
                                b.seal_block(hlp);
                                let uv = b.ins().iconst(types::I32, u as i64);
                                let call = b.ins().call(rdr, &[cpu, uv, ad]);
                                let v2 = b.inst_results(call)[0];
                                b.ins().jump(jn, &[v2.into()]);
                                b.switch_to_block(jn);
                                b.seal_block(jn);
                                b.block_params(jn)[0]
                            };
                            let mut s = Vec::new();
                            for &u in &units { let a = rd(&mut b, u, o[1]); let c = rd(&mut b, u, o[2]); s.push((u, a, c)); }
                            // Memory side in line: loads first (no side effects; a
                            // non-plain address falls back to jit_tmem), then pipeline
                            // pop/push and the base post-modify.
                            let au = if (dw >> 23) & 1 != 0 { U_A1 } else { U_A0 };
                            let base_no = (dw >> 19) & 0xf;
                            let step: i64 = if dual { 8 } else { 4 };
                            let desc = dual && unit1;
                            let base = b.ins().load(types::I32, fl, regs, reg_off(au, base_no));
                            let post: Option<(u32, Option<Value>, i64)> = if (dw >> 18) & 1 != 0 {
                                match (dw >> 14) & 3 { 1 => Some((base_no, None, step)), 3 => Some((base_no, None, -step)), _ => None }
                            } else {
                                let off_no = (dw >> 14) & 0xf;
                                let off = b.ins().load(types::I32, fl, regs, reg_off(au, off_no));
                                Some((base_no, Some(off), 0))
                            };
                            let sp = b.ins().stack_addr(ptr, slot, 0);
                            let sp4 = b.ins().iadd_imm(sp, 4);
                            let szv = b.ins().iconst(types::I32, if dual { 8 } else { 4 });
                            let call = b.ins().call(rld, &[cpu, sp, sp4, base, szv]);
                            let lok = b.inst_results(call)[0];
                            let mjoin = b.create_block();
                            b.append_block_param(mjoin, types::I32);
                            b.append_block_param(mjoin, types::I32);
                            let mfast = b.create_block();
                            let mslow = b.create_block();
                            b.ins().brif(lok, mfast, &[], mslow, &[]);
                            // slow: generic memory side
                            b.switch_to_block(mslow);
                            b.seal_block(mslow);
                            let dwv = b.ins().iconst(types::I32, dw as i32 as i64);
                            let call = b.ins().call(rtm, &[cpu, dwv, sp]);
                            let mok = b.inst_results(call)[0];
                            let mcont = b.create_block();
                            b.ins().brif(mok, mcont, &[], exit, &[]);
                            b.switch_to_block(mcont);
                            b.seal_block(mcont);
                            let mv = b.ins().stack_load(ptr, types::I64, slot, 0);
                            let l0 = b.ins().ireduce(types::I32, mv);
                            let h64 = b.ins().ushr_imm(mv, 32);
                            let h0 = b.ins().ireduce(types::I32, h64);
                            b.ins().jump(mjoin, &[l0.into(), h0.into()]);
                            // fast
                            b.switch_to_block(mfast);
                            b.seal_block(mfast);
                            let lo2 = b.ins().stack_load(ptr, types::I32, slot, 0);
                            let hi2 = if dual { b.ins().stack_load(ptr, types::I32, slot, 4) } else { b.ins().iconst(types::I32, 0) };
                            let fo = std::mem::offset_of!(RegisterFile, rd_fifo);
                            let ho = fo + std::mem::offset_of!(crate::cpu::RdFifo, head);
                            let lo_ = fo + std::mem::offset_of!(crate::cpu::RdFifo, len);
                            let bo = fo + std::mem::offset_of!(crate::cpu::RdFifo, buf);
                            let cap = crate::cpu::RD_CAP as i64;
                            let head = b.ins().load(types::I32, fl, regs, ho as i32);
                            let len = b.ins().load(types::I32, fl, regs, lo_ as i32);
                            // pop (0,0 when empty)
                            let ne = b.ins().icmp_imm(IntCC::NotEqual, len, 0);
                            let h8 = b.ins().ishl_imm(head, 3);
                            let h8p = b.ins().uextend(ptr, h8);
                            let ea = b.ins().iadd(regs, h8p);
                            let plo = b.ins().load(types::I32, fl, ea, bo as i32);
                            let phi = b.ins().load(types::I32, fl, ea, bo as i32 + 4);
                            let z = b.ins().iconst(types::I32, 0);
                            let plo = b.ins().select(ne, plo, z);
                            let phi = b.ins().select(ne, phi, z);
                            let h1 = b.ins().iadd_imm(head, 1);
                            let h1 = b.ins().band_imm(h1, cap - 1);
                            let head2 = b.ins().select(ne, h1, head);
                            let l1 = b.ins().iadd_imm(len, -1);
                            let len2 = b.ins().select(ne, l1, len);
                            // push (len2 < cap always after a pop or when len < cap; if full
                            // and nothing popped, drop the oldest like push_back)
                            let full = b.ins().icmp_imm(IntCC::Equal, len2, cap);
                            let h2 = b.ins().iadd_imm(head2, 1);
                            let h2 = b.ins().band_imm(h2, cap - 1);
                            let head3 = b.ins().select(full, h2, head2);
                            let l2 = b.ins().iadd_imm(len2, -1);
                            let len3 = b.ins().select(full, l2, len2);
                            let ti = b.ins().iadd(head3, len3);
                            let ti = b.ins().band_imm(ti, cap - 1);
                            let t8 = b.ins().ishl_imm(ti, 3);
                            let t8p = b.ins().uextend(ptr, t8);
                            let eb = b.ins().iadd(regs, t8p);
                            b.ins().store(fl, lo2, eb, bo as i32);
                            b.ins().store(fl, hi2, eb, bo as i32 + 4);
                            let len4 = b.ins().iadd_imm(len3, 1);
                            b.ins().store(fl, head3, regs, ho as i32);
                            b.ins().store(fl, len4, regs, lo_ as i32);
                            // post-modify the base (modulo wrap via jit_mod when it is the base)
                            if let Some((no, offv, imm)) = post {
                                let v = b.ins().load(types::I32, fl, regs, reg_off(au, no));
                                let nv = match offv { Some(o_) => b.ins().iadd(v, o_), None => b.ins().iadd_imm(v, imm) };
                                let nv = if no == base_no {
                                    let uv = b.ins().iconst(types::I32, au as i64);
                                    let call = b.ins().call(rmd, &[cpu, uv, v, nv]);
                                    b.inst_results(call)[0]
                                } else { nv };
                                b.ins().store(fl, nv, regs, reg_off(au, no));
                            }
                            let (fl0, fh0) = if desc { (phi, plo) } else { (plo, phi) };
                            b.ins().jump(mjoin, &[fl0.into(), fh0.into()]);
                            b.switch_to_block(mjoin);
                            b.seal_block(mjoin);
                            let lo = b.block_params(mjoin)[0];
                            let hi = b.block_params(mjoin)[1];
                            let txm = b.ins().load(types::I32, fl, regs, ct_off(1));
                            let fr = b.ins().band_imm(txm, 4);
                            let h3 = b.ins().band_imm(txm, 3);
                            let ishi = b.ins().icmp_imm(IntCC::Equal, h3, 2);
                            let acc_mode = dw & 0x84;
                            for &(u, a, c) in &s {
                                let a6 = b.ins().sextend(types::I64, a);
                                let c6 = b.ins().sextend(types::I64, c);
                                let p = b.ins().imul(a6, c6);
                                let p2 = b.ins().ishl_imm(p, 1);
                                let p = b.ins().select(fr, p2, p);
                                let p3 = b.ins().sshr_imm(p, 32);
                                let p = b.ins().select(ishi, p3, p);
                                let ao = (std::mem::offset_of!(RegisterFile, acc) + 8 * (4 * u as usize + (o[0] & 3) as usize)) as i32;
                                let r = match acc_mode {
                                    0x04 => p,
                                    0x80 => { let old = b.ins().load(types::I64, fl, regs, ao); b.ins().iadd(old, p) }
                                    _ => { let old = b.ins().load(types::I64, fl, regs, ao); b.ins().isub(old, p) }
                                };
                                b.ins().store(fl, r, regs, ao);
                            }
                            // pipeline write-back to o3: lo -> first unit, hi -> D1 when dual
                            for &u in &units {
                                let v = if dual { if u { hi } else { lo } } else { lo };
                                if o[3] < 16 { b.ins().store(fl, v, regs, reg_off(if u { U_D1 } else { U_D0 }, o[3])); }
                                else {
                                    let uv = b.ins().iconst(types::I32, u as i64);
                                    let cv = b.ins().iconst(types::I32, o[3] as i64);
                                    b.ins().call(rdw, &[cpu, uv, cv, v]);
                                }
                            }
                            b.ins().jump(done, &[]);
                            b.switch_to_block(exit);
                            b.seal_block(exit);
                            let atv = b.ins().iconst(types::I32, at as i32 as i64);
                            let r_err = pack(&mut b, k as u32, atv);
                            b.ins().return_(&[r_err]);
                            b.switch_to_block(done);
                            b.seal_block(done);
                        }
                        Op::AddrMod { sub, dst, a, b: bb } => {
                            let x = src(&mut b, a);
                            let y = src(&mut b, bb);
                            let r = if sub { b.ins().isub(x, y) } else { b.ins().iadd(x, y) };
                            let uv = b.ins().iconst(types::I32, dst.0 as i64);
                            let call = b.ins().call(rmd, &[cpu, uv, x, r]);
                            let r = b.inst_results(call)[0];
                            b.ins().store(fl, r, regs, reg_off(dst.0, dst.1));
                        }
                        Op::Interp { w, pc: ipc, tp } => {
                            let wv = b.ins().iconst(types::I32, w as i32 as i64);
                            let pv = b.ins().iconst(types::I32, ipc as i32 as i64);
                            let tv = b.ins().iconst(ptr, tp as i64);
                            let call = b.ins().call(rex, &[cpu, wv, pv, tv]);
                            let rv = b.inst_results(call)[0];
                            let isok = b.ins().icmp_imm(IntCC::Equal, rv, 1);
                            let exit = b.create_block();
                            let cont = b.create_block();
                            b.ins().brif(isok, cont, &[], exit, &[]);
                            b.switch_to_block(exit);
                            b.seal_block(exit);
                            // 2 = executed and redirected (caller takes the PC from the
                            // cpu); 0 = error before/while executing (not counted).
                            let atv = b.ins().iconst(types::I32, at as i32 as i64);
                            let r_red = pack(&mut b, k as u32 + 1, atv);
                            let r_err = pack(&mut b, k as u32, atv);
                            let is2 = b.ins().icmp_imm(IntCC::Equal, rv, 2);
                            let r = b.ins().select(is2, r_red, r_err);
                            b.ins().return_(&[r]);
                            b.switch_to_block(cont);
                            b.seal_block(cont);
                        }
                        Op::Call { target, link, ret: r4 } => {
                            let v = b.ins().iconst(types::I32, r4 as i32 as i64);
                            b.ins().store(fl, v, regs, reg_off(link.0, link.1));
                            let t = b.ins().iconst(types::I32, target as i32 as i64);
                            ret = Some(pack(&mut b, k as u32 + 1, t));
                        }
                        Op::Jump { base, off, call, ret: r4 } => {
                            let bv = src(&mut b, Src::Reg(base.0, base.1));
                            let t = b.ins().iadd_imm(bv, off as i64);
                            if call { let v = b.ins().iconst(types::I32, r4 as i32 as i64); b.ins().store(fl, v, regs, reg_off(base.0, base.1)); }
                            ret = Some(pack(&mut b, k as u32 + 1, t));
                        }
                        Op::Swap { a, b: bb, pc: at_pc } => {
                            // exec Swap: a = PC or [su]; b = PC+4 (if du is PC) or [du];
                            // su <- b, du <- a.
                            let av = match a { None => b.ins().iconst(types::I32, at_pc as i32 as i64), Some(r) => src(&mut b, Src::Reg(r.0, r.1)) };
                            let bv = match bb { None => b.ins().iconst(types::I32, at_pc.wrapping_add(4) as i32 as i64), Some(r) => src(&mut b, Src::Reg(r.0, r.1)) };
                            let mut newpc = None;
                            match a { None => newpc = Some(bv), Some(r) => { b.ins().store(fl, bv, regs, reg_off(r.0, r.1)); } }
                            match bb { None => newpc = Some(av), Some(r) => { b.ins().store(fl, av, regs, reg_off(r.0, r.1)); } }
                            if let Some(p) = newpc { ret = Some(pack(&mut b, k as u32 + 1, p)); }
                        }
                        Op::Multi { get, is64, ru, regs: rl, count, base } => {
                            let step: u32 = if is64 { 8 } else { 4 };
                            let addr = src(&mut b, Src::Reg(base.0, base.1));
                            let len = b.ins().iconst(types::I32, (count * step) as i64);
                            let stf = b.ins().iconst(types::I32, (!get) as i64);
                            let call = b.ins().call(rrg, &[cpu, addr, len, stf]);
                            let okv = b.inst_results(call)[0];
                            let bail = b.create_block();
                            let cont = b.create_block();
                            b.ins().brif(okv, cont, &[], bail, &[]);
                            b.switch_to_block(bail);
                            b.seal_block(bail);
                            let atv = b.ins().iconst(types::I32, at as i32 as i64);
                            let r = pack(&mut b, k as u32, atv);
                            b.ins().return_(&[r]);
                            b.switch_to_block(cont);
                            b.seal_block(cont);
                            let sz = b.ins().iconst(types::I32, step as i64);
                            for (i, &rn) in rl[..count as usize].iter().enumerate() {
                                let a = b.ins().iadd_imm(addr, (i as u32 * step) as i64);
                                if get {
                                    let dlo = b.ins().iadd_imm(regs, reg_off(ru, rn) as i64);
                                    let dhi = b.ins().iadd_imm(regs, reg_off(pair_unit(ru), rn) as i64);
                                    b.ins().call(rld, &[cpu, dlo, dhi, a, sz]);
                                } else {
                                    let lo = src(&mut b, Src::Reg(ru, rn));
                                    let hi = if is64 { src(&mut b, Src::Reg(pair_unit(ru), rn)) } else { b.ins().iconst(types::I32, 0) };
                                    b.ins().call(rst, &[cpu, a, sz, lo, hi]);
                                }
                            }
                            let nb = b.ins().iadd_imm(addr, (count * step) as i64);
                            b.ins().store(fl, nb, regs, reg_off(base.0, base.1));
                        }
                        Op::Tmpl { n, o, dw, major, args, shift_kind, w, pc: ipc, tp } => {
                            // Generic H11 DSP template: guard on tdef_w[n] == dw,
                            // then execute natively; fall back to jit_exec.
                            // Native path covers ALU-only templates plus memory
                            // access (read pipeline load / store) for D-register
                            // targets. DSP RAM operands and acc2 forms still
                            // fall back to jit_exec via the guard.
                            let fast = b.create_block();
                            let slow = b.create_block();
                            let done = b.create_block();
                            let exit = b.create_block();
                            let gw = b.ins().load(types::I32, fl, regs, (std::mem::offset_of!(RegisterFile, tdef_w) + 4 * n as usize) as i32);
                            let dwv = b.ins().iconst(types::I32, dw as i32 as i64);
                            let ok = b.ins().icmp(IntCC::Equal, gw, dwv);
                            b.ins().brif(ok, fast, &[], slow, &[]);
                            // ---- slow: jit_exec fallback ----
                            b.switch_to_block(slow);
                            b.seal_block(slow);
                            let wv = b.ins().iconst(types::I32, w as i32 as i64);
                            let pv = b.ins().iconst(types::I32, ipc as i32 as i64);
                            let tv = b.ins().iconst(ptr, tp as i64);
                            let call = b.ins().call(rex, &[cpu, wv, pv, tv]);
                            let rv = b.inst_results(call)[0];
                            let isok = b.ins().icmp_imm(IntCC::Equal, rv, 1);
                            b.ins().brif(isok, done, &[], exit, &[]);
                            // ---- fast: native template execution ----
                            b.switch_to_block(fast);
                            b.seal_block(fast);
                            let dual = (dw & 0x10) != 0;
                            let unit1 = (dw >> 24) & 1 != 0;
                            let load = (dw >> 13) & 1 != 0;
                            let dspram = (dw >> 17) & 3 == 3;
                            let daop_only = (w >> 24) & 0xf == 0x3;
                            let dacc = (args & 0x10) != 0 && (dw & 0x84) != 0;
                            let acc_mode = dw & 0x84;
                            let step: i64 = if dual { 8 } else { 4 };
                            let units: Vec<bool> = if dual { vec![false, true] } else { vec![unit1] };
                            let du = |u: bool| if u { U_D1 } else { U_D0 };
                            let pu = |u: bool| pair_unit(du(u));
                            // ---- memory setup: address, post-modify, store slot ----
                            let mut memval = [None; 2];
                            let mut store_addr_slot: Option<Value> = None;
                            let mut store_desc = false;
                            if !daop_only && !dspram {
                                let au = if (dw >> 23) & 1 != 0 { U_A1 } else { U_A0 };
                                let base_no = (dw >> 19) & 0xf;
                                let basev = b.ins().load(types::I32, fl, regs, reg_off(au, base_no));
                                let desc = dual && unit1;
                                store_desc = desc;
                                let (addr, post_delta): (Value, Option<Value>) =
                                    if (dw >> 18) & 1 != 0 {
                                        let p = match (dw >> 14) & 3 {
                                            1 => Some(b.ins().iconst(types::I64, step)),
                                            3 => Some(b.ins().iconst(types::I64, -step)),
                                            _ => None,
                                        };
                                        (basev, p)
                                    } else {
                                        let off_no = (dw >> 14) & 0xf;
                                        let offv = b.ins().load(types::I32, fl, regs, reg_off(au, off_no));
                                        let off64 = b.ins().uextend(types::I64, offv);
                                        (basev, Some(off64))
                                    };
                                if load {
                                    // ---- read pipeline pop (inline) ----
                                    let fo = std::mem::offset_of!(RegisterFile, rd_fifo);
                                    let ho = fo + std::mem::offset_of!(crate::cpu::RdFifo, head);
                                    let lo_ = fo + std::mem::offset_of!(crate::cpu::RdFifo, len);
                                    let bo = fo + std::mem::offset_of!(crate::cpu::RdFifo, buf);
                                    let cap = crate::cpu::RD_CAP as i64;
                                    let head = b.ins().load(types::I32, fl, regs, ho as i32);
                                    let len = b.ins().load(types::I32, fl, regs, lo_ as i32);
                                    let ne = b.ins().icmp_imm(IntCC::NotEqual, len, 0);
                                    let h8 = b.ins().ishl_imm(head, 3);
                                    let h8p = b.ins().uextend(ptr, h8);
                                    let ea = b.ins().iadd(regs, h8p);
                                    let plo = b.ins().load(types::I32, fl, ea, bo as i32);
                                    let phi = b.ins().load(types::I32, fl, ea, bo as i32 + 4);
                                    let z = b.ins().iconst(types::I32, 0);
                                    let plo = b.ins().select(ne, plo, z);
                                    let phi = b.ins().select(ne, phi, z);
                                    let h1 = b.ins().iadd_imm(head, 1);
                                    let h1 = b.ins().band_imm(h1, cap - 1);
                                    let head2 = b.ins().select(ne, h1, head);
                                    let l1 = b.ins().iadd_imm(len, -1);
                                    let len2 = b.ins().select(ne, l1, len);
                                    let full = b.ins().icmp_imm(IntCC::Equal, len2, cap);
                                    let h2 = b.ins().iadd_imm(head2, 1);
                                    let h2 = b.ins().band_imm(h2, cap - 1);
                                    let head3 = b.ins().select(full, h2, head2);
                                    let l2 = b.ins().iadd_imm(len2, -1);
                                    let len3 = b.ins().select(full, l2, len2);
                                    let ti = b.ins().iadd(head3, len3);
                                    let ti = b.ins().band_imm(ti, cap - 1);
                                    let t8 = b.ins().ishl_imm(ti, 3);
                                    let t8p = b.ins().uextend(ptr, ti);
                                    let eb = b.ins().iadd(regs, t8p);
                                    // Popped values -> memval (written to o3 after ALU).
                                    for (k, &u) in units.iter().enumerate() {
                                        let mv = if k == 0 { plo } else { phi };
                                        memval[k] = Some(mv);
                                    }
                                    // ---- push new read from addr into pipeline ----
                                    // jit_ld(cpu, dst_lo*, dst_hi*, addr, size) -> ok.
                                    // Writes into o3 regs; then we read them back
                                    // for the pipeline push.
                                    for (k, &u) in units.iter().enumerate() {
                                        let a4 = b.ins().iadd_imm(addr, (4 * k as u32) as i64);
                                        let a64 = b.ins().uextend(ptr, a4);
                                        let dlo = b.ins().iadd_imm(regs, reg_off(du(u), o[3]) as i64);
                                        let dhi = b.ins().iadd_imm(regs, reg_off(pu(u), o[3]) as i64);
                                        let sz = b.ins().iconst(types::I32, 4);
                                        let _okv = b.ins().call(rld, &[cpu, dlo, dhi, a64, sz]);
                                        let _ = a4; let _ = a64; let _ = sz;
                                    }
                                    // Read back from o3 regs and push into pipeline.
                                    for (k, &u) in units.iter().enumerate() {
                                        let new_lo = b.ins().load(types::I32, fl, regs, reg_off(du(u), o[3]));
                                        let new_hi = b.ins().load(types::I32, fl, regs, reg_off(pu(u), o[3]));
                                        b.ins().store(fl, new_lo, eb, bo as i32);
                                        b.ins().store(fl, new_hi, eb, bo as i32 + 4);
                                    }
                                    // Update rd_fifo head/len.
                                    let len4 = b.ins().iadd_imm(len3, 1);
                                    b.ins().store(fl, head3, regs, ho as i32);
                                    b.ins().store(fl, len4, regs, lo_ as i32);
                                } else {
                                    // ---- store: save addr on stack for post-ALU use ----
                                    let slot = b.create_sized_stack_slot(cranelift_codegen::ir::StackSlotData::new(cranelift_codegen::ir::StackSlotKind::ExplicitSlot, 4, 4));
                                    let sp = b.ins().stack_addr(ptr, slot, 0);
                                    b.ins().store(fl, addr, sp, 0);
                                    store_addr_slot = Some(sp);
                                }
                                // ---- post-modify base register ----
                                if let Some(delta) = post_delta {
                                    let b64 = b.ins().uextend(types::I64, basev);
                                    let n64 = b.ins().iadd(b64, delta);
                                    let nv32 = b.ins().ireduce(types::I32, n64);
                                    let uv = b.ins().iconst(types::I32, au as i64);
                                    let call = b.ins().call(rmd, &[cpu, uv, basev, nv32]);
                                    let wrapped = b.inst_results(call)[0];
                                    b.ins().store(fl, wrapped, regs, reg_off(au, base_no));
                                }
                            }
                            // ---- read source operands s1, s2 ----
                            // h11_read(u, code): code < 16 -> D[u][code]; else jit_drd.
                            let mut s1 = [None; 2]; let mut s2 = [None; 2];
                            for (ui, &u) in units.iter().enumerate() {
                                let un = if u { U_D1 } else { U_D0 };
                                let code1 = o[1];
                                let v1 = if code1 < 16 {
                                    b.ins().load(types::I32, fl, regs, reg_off(un, code1))
                                } else {
                                    let uv = b.ins().iconst(types::I32, u as i64);
                                    let cv = b.ins().iconst(types::I32, code1 as i64);
                                    let call = b.ins().call(rdr, &[cpu, uv, cv]);
                                    b.inst_results(call)[0]
                                };
                                s1[ui] = Some(v1);
                                let code2 = o[2];
                                let v2 = if code2 < 16 {
                                    b.ins().load(types::I32, fl, regs, reg_off(un, code2))
                                } else {
                                    let uv = b.ins().iconst(types::I32, u as i64);
                                    let cv = b.ins().iconst(types::I32, code2 as i64);
                                    let call = b.ins().call(rdr, &[cpu, uv, cv]);
                                    b.inst_results(call)[0]
                                };
                                s2[ui] = Some(v2);
                            }
                            // ---- TXMODE flags ----
                            let txmode = b.ins().load(types::I32, fl, regs, ct_off(1));
                            let tx3 = b.ins().band_imm(txmode, 3);
                            let tx4 = b.ins().band_imm(txmode, 4);
                            let hi32 = b.ins().icmp_imm(IntCC::Equal, tx3, 2);
                            let frac = b.ins().icmp_imm(IntCC::NotEqual, tx4, 0);
                            // ---- ALU per unit ----
                            for (ui, &u) in units.iter().enumerate() {
                                let s1v = s1[ui].unwrap();
                                let s2v = s2[ui].unwrap();
                                if dacc && major == 6 {
                                    let a64 = b.ins().sextend(types::I64, s1v);
                                    let b64 = b.ins().sextend(types::I64, s2v);
                                    let mut p = b.ins().imul(a64, b64);
                                    let p1 = b.ins().ishl_imm(p, 1);
                                    let p = b.ins().select(frac, p1, p);
                                    let p2 = b.ins().sshr_imm(p, 32);
                                    let p = b.ins().select(hi32, p2, p);
                                    let acc_off = (std::mem::offset_of!(RegisterFile, acc) + 8 * (4 * u as usize + (o[0] & 3) as usize)) as i32;
                                    let old = b.ins().load(types::I64, fl, regs, acc_off);
                                    let new_acc = match acc_mode {
                                        0x04 => p,
                                        0x80 => b.ins().iadd(old, p),
                                        _ => b.ins().isub(old, p),
                                    };
                                    b.ins().store(fl, new_acc, regs, acc_off);
                                    continue;
                                }
                                let r: Value = match major {
                                    0 => b.ins().iadd(s1v, s2v),
                                    1 => b.ins().isub(s1v, s2v),
                                    2 => b.ins().band(s1v, s2v),
                                    3 => b.ins().bor(s1v, s2v),
                                    4 => b.ins().bxor(s1v, s2v),
                                    5 => {
                                        let amt = b.ins().band_imm(s2v, 31);
                                        match shift_kind {
                                            0 => b.ins().ishl(s1v, amt),
                                            1 => b.ins().ushr(s1v, amt),
                                            _ => b.ins().sshr(s1v, amt),
                                        }
                                    }
                                    6 => {
                                        let a64 = b.ins().sextend(types::I64, s1v);
                                        let b64 = b.ins().sextend(types::I64, s2v);
                                        let p = b.ins().imul(a64, b64);
                                        let p1 = b.ins().ishl_imm(p, 1);
                                        let p = b.ins().select(frac, p1, p);
                                        let p2 = b.ins().sshr_imm(p, 32);
                                        let p3 = b.ins().uextend(types::I32, p2);
                                        let p4 = b.ins().uextend(types::I32, p);
                                        b.ins().select(hi32, p3, p4)
                                    }
                                    7 => {
                                        let neg = b.ins().ineg(s1v);
                                        let take = b.ins().icmp_imm(IntCC::SignedLessThan, s1v, 0);
                                        b.ins().select(take, neg, s1v)
                                    }
                                    _ => s1v,
                                };
                                // Write result.
                                if dacc {
                                    let acc_off = (std::mem::offset_of!(RegisterFile, acc) + 8 * (4 * u as usize + (o[0] & 3) as usize)) as i32;
                                    let rv64 = b.ins().uextend(types::I64, r);
                                    let old = b.ins().load(types::I64, fl, regs, acc_off);
                                    let new_acc = match acc_mode {
                                        0x04 => rv64,
                                        0x80 => b.ins().iadd(old, rv64),
                                        _ => b.ins().isub(old, rv64),
                                    };
                                    b.ins().store(fl, new_acc, regs, acc_off);
                                } else if o[0] < 16 {
                                    b.ins().store(fl, r, regs, reg_off(du(u), o[0]));
                                } else {
                                    let uv = b.ins().iconst(types::I32, u as i64);
                                    let cv = b.ins().iconst(types::I32, o[0] as i64);
                                    let _ = b.ins().call(rdw, &[cpu, uv, cv, r]);
                                }
                            }
                            // ---- post-ALU memory: write memval to o3 (load) ----
                            if load && !daop_only && !dspram {
                                for (k, &u) in units.iter().enumerate() {
                                    let mv = memval[k].unwrap_or_else(|| b.ins().iconst(types::I32, 0));
                                    if o[3] < 16 {
                                        b.ins().store(fl, mv, regs, reg_off(du(u), o[3]));
                                    } else {
                                        let uv = b.ins().iconst(types::I32, u as i64);
                                        let cv = b.ins().iconst(types::I32, o[3] as i64);
                                        let _ = b.ins().call(rdw, &[cpu, uv, cv, mv]);
                                    }
                                }
                            }
                            // ---- post-ALU memory: store o3 to memory (!load) ----
                            if !load && !daop_only && !dspram {
                                let sp = store_addr_slot.expect("store addr slot");
                                let saved_addr = b.ins().load(types::I32, fl, sp, 0);
                                for (k, &u) in units.iter().enumerate() {
                                    let slot = if store_desc { 1 - k as u32 } else { k as u32 };
                                    let store_addr = b.ins().iadd_imm(saved_addr, (4 * slot) as i64);
                                    let a64 = b.ins().uextend(ptr, store_addr);
                                    let v = if o[3] < 16 {
                                        b.ins().load(types::I32, fl, regs, reg_off(du(u), o[3]))
                                    } else {
                                        let uv = b.ins().iconst(types::I32, u as i64);
                                        let cv = b.ins().iconst(types::I32, o[3] as i64);
                                        let call = b.ins().call(rdr, &[cpu, uv, cv]);
                                        b.inst_results(call)[0]
                                    };
                                    let hi = if o[3] < 16 { b.ins().iconst(types::I32, 0) } else { b.ins().iconst(types::I32, 0) };
                                    let sz = b.ins().iconst(types::I32, 4);
                                    let _okv = b.ins().call(rst, &[cpu, a64, sz, v, hi]);
                                    let _ = hi;
                                }
                            }
                            b.ins().jump(done, &[]);
                            b.switch_to_block(done);
                            b.seal_block(done);
                            b.switch_to_block(exit);
                            b.seal_block(exit);
                            let atv = b.ins().iconst(types::I32, ipc as i32 as i64);
                            let r_err = pack(&mut b, k as u32, atv);
                            b.ins().return_(&[r_err]);
                        }
                        Op::Mov { dst, src: sr, cc } => {
                            let v = src(&mut b, Src::Reg(sr.0, sr.1));
                            let v = if cc == 0 { v } else {
                                let t = cond_val(&mut b, cc);
                                let old = b.ins().load(types::I32, fl, regs, reg_off(dst.0, dst.1));
                                b.ins().select(t, v, old)
                            };
                            b.ins().store(fl, v, regs, reg_off(dst.0, dst.1));
                        }
                        Op::Bitop { kind, dst, a, setf, dual } => {
                            let x = src(&mut b, a);
                            if let Some((da, dd)) = dual {
                                let x2 = src(&mut b, da);
                                let r2 = match kind {
                                    0 => { let s8 = b.ins().ireduce(types::I8, x2); b.ins().sextend(types::I32, s8) }
                                    1 => { let s16 = b.ins().ireduce(types::I16, x2); b.ins().sextend(types::I32, s16) }
                                    2 => { let shl = b.ins().ishl_imm(x2, 16); let shr = b.ins().ushr_imm(x2, 16); b.ins().bor(shl, shr) }
                                    3 => { let neg = b.ins().ineg(x2); let take = b.ins().icmp_imm(IntCC::SignedLessThan, x2, 0); b.ins().select(take, neg, x2) }
                                    4 => { let lz = b.ins().clz(x2); let c31 = b.ins().iconst(types::I32, 31); b.ins().isub(c31, lz) }
                                    _ => { let not_x = b.ins().bnot(x2); let is_neg = b.ins().icmp_imm(IntCC::SignedLessThan, x2, 0); let lz_neg = b.ins().clz(not_x); let lz_pos = b.ins().clz(x2); let lz = b.ins().select(is_neg, lz_neg, lz_pos); b.ins().iadd_imm(lz, -1) }
                                };
                                b.ins().store(fl, r2, regs, reg_off(dd.0, dd.1));
                            }
                            let r = match kind {
                                0 => { let s8 = b.ins().ireduce(types::I8, x); b.ins().sextend(types::I32, s8) }
                                1 => { let s16 = b.ins().ireduce(types::I16, x); b.ins().sextend(types::I32, s16) }
                                2 => { let shl = b.ins().ishl_imm(x, 16); let shr = b.ins().ushr_imm(x, 16); b.ins().bor(shl, shr) }
                                3 => { let neg = b.ins().ineg(x); let take = b.ins().icmp_imm(IntCC::SignedLessThan, x, 0); b.ins().select(take, neg, x) }
                                4 => { let lz = b.ins().clz(x); let c31 = b.ins().iconst(types::I32, 31); b.ins().isub(c31, lz) }
                                _ => { let not_x = b.ins().bnot(x); let is_neg = b.ins().icmp_imm(IntCC::SignedLessThan, x, 0); let lz_neg = b.ins().clz(not_x); let lz_pos = b.ins().clz(x); let lz = b.ins().select(is_neg, lz_neg, lz_pos); b.ins().iadd_imm(lz, -1) }
                            };
                            if setf {
                                match kind {
                                    4 => { // FFB: C = (x == 0), N = (r < 0); preserve V and Z
                                        let old = b.ins().load(types::I32, fl, regs, ct_off(2));
                                        let c = b.ins().icmp_imm(IntCC::Equal, x, 0);
                                        let n = b.ins().icmp_imm(IntCC::SignedLessThan, r, 0);
                                        let mask = b.ins().band_imm(old, !5);
                                        let acc = b.ins().bor(mask, c);
                                        let n2 = b.ins().ishl_imm(n, 2);
                                        let nv = b.ins().bor(acc, n2);
                                        b.ins().store(fl, nv, regs, ct_off(2));
                                    }
                                    _ => { set_flags(&mut b, r, None, None); } // XSD*/RTD*: set_nz(r)
                                }
                            }
                            b.ins().store(fl, r, regs, reg_off(dst.0, dst.1));
                        }
                        Op::MinMax { kind, dst, a, b: bb } => {
                            let x = src(&mut b, a);
                            let y = src(&mut b, bb);
                            let r = match kind { 0 => b.ins().smin(x, y), _ => b.ins().smax(x, y) };
                            b.ins().store(fl, r, regs, reg_off(dst.0, dst.1));
                        }
                        Op::Mem { get, size, reg, base, off, ua, pp } => {
                            let basev = src(&mut b, Src::Reg(base.0, base.1));
                            let offv = src(&mut b, off);
                            let sum = b.ins().iadd(basev, offv);
                            let (addr, nb) = if ua { if pp { (basev, Some(sum)) } else { (sum, Some(sum)) } } else { (sum, None) };
                            let sz = b.ins().iconst(types::I32, size as i64);
                            let okv = if get {
                                // Interpreter order: base update, then destination.
                                if let Some(nb) = nb { b.ins().store(fl, nb, regs, reg_off(base.0, base.1)); }
                                let dlo = b.ins().iadd_imm(regs, reg_off(reg.0, reg.1) as i64);
                                let dhi = b.ins().iadd_imm(regs, reg_off(pair_unit(reg.0), reg.1) as i64);
                                // In-line load from the main RAM window (aligned, in range);
                                // anything else goes through jit_ld.
                                let off_ = |f: usize| f as i32;
                                use crate::cpu::MetaCpu as MC;
                                let win = |b: &mut FunctionBuilder, ob: usize, ol: usize, op: usize| -> (Value, Value) {
                                    let rb = b.ins().load(types::I32, fl, cpu, off_(ob));
                                    let rl = b.ins().load(types::I32, fl, cpu, off_(ol));
                                    let rp = b.ins().load(ptr, fl, cpu, off_(op));
                                    let rel = b.ins().isub(addr, rb);
                                    let lim = b.ins().iadd_imm(rl, -(size as i64));
                                    let inr = b.ins().icmp(IntCC::UnsignedLessThanOrEqual, rel, lim);
                                    let big = b.ins().icmp_imm(IntCC::UnsignedGreaterThanOrEqual, rl, size as i64);
                                    let inr = b.ins().band(inr, big);
                                    let relp = b.ins().uextend(ptr, rel);
                                    (inr, b.ins().iadd(rp, relp))
                                };
                                let (in1, h1) = win(&mut b, std::mem::offset_of!(MC, jit_ram_base), std::mem::offset_of!(MC, jit_ram_len), std::mem::offset_of!(MC, jit_ram_ptr));
                                let (in2, h2) = win(&mut b, std::mem::offset_of!(MC, jit_ram_base2), std::mem::offset_of!(MC, jit_ram_len2), std::mem::offset_of!(MC, jit_ram_ptr2));
                                let inr = b.ins().bor(in1, in2);
                                let ha0 = b.ins().select(in1, h1, h2);
                                let am = b.ins().band_imm(addr, (size.min(4) as i64) - 1);
                                let al = b.ins().icmp_imm(IntCC::Equal, am, 0);
                                let fastc = b.ins().band(inr, al);
                                let lfast = b.create_block();
                                let lslow = b.create_block();
                                let ljoin = b.create_block();
                                b.append_block_param(ljoin, types::I32);
                                b.ins().brif(fastc, lfast, &[], lslow, &[]);
                                b.switch_to_block(lfast);
                                b.seal_block(lfast);
                                let ha = ha0;
                                let mf = MemFlagsData::new();
                                match size {
                                    1 => { let v = b.ins().uload8(types::I32, mf, ha, 0); b.ins().store(fl, v, regs, reg_off(reg.0, reg.1)); }
                                    2 => { let v = b.ins().uload16(types::I32, mf, ha, 0); b.ins().store(fl, v, regs, reg_off(reg.0, reg.1)); }
                                    4 => { let v = b.ins().load(types::I32, mf, ha, 0); b.ins().store(fl, v, regs, reg_off(reg.0, reg.1)); }
                                    _ => {
                                        let v = b.ins().load(types::I32, mf, ha, 0);
                                        let v2 = b.ins().load(types::I32, mf, ha, 4);
                                        b.ins().store(fl, v, regs, reg_off(reg.0, reg.1));
                                        b.ins().store(fl, v2, regs, reg_off(pair_unit(reg.0), reg.1));
                                    }
                                }
                                let one = b.ins().iconst(types::I32, 1);
                                b.ins().jump(ljoin, &[one.into()]);
                                b.switch_to_block(lslow);
                                b.seal_block(lslow);
                                let call = b.ins().call(rld, &[cpu, dlo, dhi, addr, sz]);
                                let r0 = b.inst_results(call)[0];
                                b.ins().jump(ljoin, &[r0.into()]);
                                b.switch_to_block(ljoin);
                                b.seal_block(ljoin);
                                b.block_params(ljoin)[0]
                            } else {
                                let lo = src(&mut b, Src::Reg(reg.0, reg.1));
                                let hi = if size == 8 { src(&mut b, Src::Reg(pair_unit(reg.0), reg.1)) } else { b.ins().iconst(types::I32, 0) };
                                let call = b.ins().call(rst, &[cpu, addr, sz, lo, hi]);
                                b.inst_results(call)[0]
                            };
                            let bail = b.create_block();
                            let cont = b.create_block();
                            b.ins().brif(okv, cont, &[], bail, &[]);
                            b.switch_to_block(bail);
                            b.seal_block(bail);
                            if get && nb.is_some() { b.ins().store(fl, basev, regs, reg_off(base.0, base.1)); }
                            let atv = b.ins().iconst(types::I32, at as i32 as i64);
                            let r = pack(&mut b, k as u32, atv);
                            b.ins().return_(&[r]);
                            b.switch_to_block(cont);
                            b.seal_block(cont);
                            if !get { if let Some(nb) = nb { b.ins().store(fl, nb, regs, reg_off(base.0, base.1)); } }
                        }
                        Op::Branch { target, cc, rpt } => {
                            // Condition on the current flags. Last op: select;
                            // interior op (superblock): side exit when taken.
                            if k + 1 == ops.len() { end = at.wrapping_add(4); }
                            let f = b.ins().load(types::I32, fl, regs, ct_off(2));
                            let bit = |b: &mut FunctionBuilder, k: i64| { let t = b.ins().ushr_imm(f, k); b.ins().band_imm(t, 1) };
                            let (c, v, n, z) = (bit(&mut b, 0), bit(&mut b, 1), bit(&mut b, 2), bit(&mut b, 3));
                            let one = b.ins().iconst(types::I32, 1);
                            let not = |b: &mut FunctionBuilder, x: Value| b.ins().bxor(x, one);
                            let take = match cc {
                                0 => one,
                                1 => z, 2 => not(&mut b, z), 3 => c, 4 => not(&mut b, c), 5 => n, 6 => not(&mut b, n), 7 => v, 8 => not(&mut b, v),
                                9 => { let nc = not(&mut b, c); let nz = not(&mut b, z); b.ins().band(nc, nz) }
                                10 => b.ins().bor(c, z),
                                11 => { let e = b.ins().bxor(n, v); not(&mut b, e) }
                                12 => b.ins().bxor(n, v),
                                13 => { let e = b.ins().bxor(n, v); let ne = not(&mut b, e); let nz = not(&mut b, z); b.ins().band(nz, ne) }
                                14 => { let e = b.ins().bxor(n, v); b.ins().bor(z, e) }
                                _ => b.ins().iconst(types::I32, 0),
                            };
                            let take = if rpt {
                                // B<cc>R: taken while TXRPT != 0, decremented when taken.
                                let r = b.ins().load(types::I32, fl, regs, ct_off(3));
                                let nzb = b.ins().icmp_imm(IntCC::NotEqual, r, 0);
                                let nzr = b2i(&mut b, nzb);
                                let t = b.ins().band(take, nzr);
                                let dec = b.ins().isub(r, t);
                                b.ins().store(fl, dec, regs, ct_off(3));
                                t
                            } else { take };
                            let tgt = b.ins().iconst(types::I32, target as i32 as i64);
                            if k + 1 == ops.len() {
                                let nxt = b.ins().iconst(types::I32, end as i32 as i64);
                                let sel = b.ins().select(take, tgt, nxt);
                                ret = Some(pack(&mut b, ops.len() as u32, sel));
                            } else {
                                // Superblock: taken = side exit after k+1 ops.
                                let exit = b.create_block();
                                let cont = b.create_block();
                                b.ins().brif(take, exit, &[], cont, &[]);
                                b.switch_to_block(exit);
                                b.seal_block(exit);
                                let r = pack(&mut b, k as u32 + 1, tgt);
                                b.ins().return_(&[r]);
                                b.switch_to_block(cont);
                                b.seal_block(cont);
                            }
                        }
                    }
                }
                // ---- Trace linking: at the end of a trace, try to jump
                // directly to the next compiled trace instead of returning
                // to Rust. Only when ret == None (natural fallthrough).
                let base_r = match ret {
                    Some(r) => r,
                    None => {
                        let e = b.ins().iconst(types::I32, end as i32 as i64);
                        pack(&mut b, ops.len() as u32, e)
                    }
                };

                // Stack slot to pass the return value between blocks.
                let sp = b.ins().stack_addr(ptr, link_slot, 0);
                b.ins().store(fl, base_r, sp, 0);

                // Only attempt linking on natural fallthrough (ret == None).
                // Opt-in: the linked trace runs without the step prologue
                // (IRQs, scheduler slice), not validated yet.
                let can_link = ret.is_none() && crate::env_flag!("METAEMU_JIT_LINK");
                let pc_val = b.ins().ireduce(types::I32, base_r);

                // Call jit_trace_lookup(cpu, next_pc) -> *const u8
                let link_blk = b.create_block();
                let ret_blk = b.create_block();
                let trace_ptr = if can_link {
                    let call_lookup = b.ins().call(rlk, &[cpu, pc_val]);
                    let trace_ptr = b.inst_results(call_lookup)[0];
                    let null = b.ins().iconst(ptr, 0);
                    // icmp yields i8: branch on it directly (the old band with
                    // an i32 constant failed the verifier for every trace).
                    let is_valid = b.ins().icmp(IntCC::NotEqual, trace_ptr, null);
                    b.ins().brif(is_valid, link_blk, &[], ret_blk, &[]);
                    trace_ptr
                } else {
                    let _ = pc_val;
                    let z = b.ins().iconst(ptr, 0);
                    b.ins().jump(ret_blk, &[]);
                    z
                };
                // Seal only after all predecessors exist.
                b.seal_block(link_blk);

                // Link block: indirect call to the next trace
                b.switch_to_block(link_blk);
                let k_val = b.ins().ushr_imm(base_r, 32);
                let call_next = b.ins().call_indirect(stc_id, trace_ptr, &[regs, cpu, lookup_fn_param]);
                let ret2 = b.inst_results(call_next)[0];
                let k2 = b.ins().ushr_imm(ret2, 32);
                let pc2 = b.ins().ireduce(types::I32, ret2);
                let total_k = b.ins().iadd(k_val, k2);
                let k_shifted = b.ins().ishl_imm(total_k, 32);
                let pc2_ext = b.ins().uextend(types::I64, pc2);
                let result = b.ins().bor(k_shifted, pc2_ext);
                b.ins().store(fl, result, sp, 0);
                b.ins().jump(ret_blk, &[]);

                // Return block
                b.seal_block(ret_blk);
                b.switch_to_block(ret_blk);
                let final_val = b.ins().load(types::I64, fl, sp, 0);
                b.ins().return_(&[final_val]);

                b.finalize(fcfg);
            }
            let res = self.module.define_function(id, &mut self.ctx);
            if let Err(e) = &res {
                if crate::env_flag!("METAEMU_JIT_ERR") { eprintln!("[JITERR] define t{} @{:08x}: {:?}\n{}", self.n, pc, e, self.ctx.func.display()); }
            }
            self.module.clear_context(&mut self.ctx);
            if res.is_err() { return None; }
            if let Err(e) = self.module.finalize_definitions() {
                if crate::env_flag!("METAEMU_JIT_ERR") { eprintln!("[JITERR] finalize t{} @{:08x}: {:?}", self.n, pc, e); }
                return None;
            }
            let code = self.module.get_finalized_function(id);
            Some(unsafe { std::mem::transmute::<*const u8, TraceFn>(code) })
        }
    }
}
#[cfg(feature = "jit")]
pub use native::{Compiler, TraceFn};

/// A compiled trace at `pc`: `n` words; cycles if the final branch is not
/// taken (`cycles`) or taken (`cycles_t`).
#[derive(Clone, Copy)]
pub struct Trace {
    pub pc: u32,
    pub n: u32,
    pub cycles: u32,
    pub cycles_t: u32,
    /// Cycles of the first k instructions (early exit before a memory op).
    pub prefix: [u16; 33],
    /// Cycles when the k-th instruction is a branch taken (side exit after k).
    pub taken: [u16; 33],
    pub gen: u32,
    pub epoch: u32,
    #[cfg(feature = "jit")]
    pub f: TraceFn,
}

#[cfg(feature = "jit")]
pub fn host_isa_name() -> String {
    match cranelift_native::builder() {
        Ok(b) => b.triple().to_string(),
        Err(e) => format!("unsupported: {e}"),
    }
}
