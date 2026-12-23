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

use crate::cpu::{RegisterFile, U_A0, U_A1, U_CT, U_D0, U_D1, U_TR};
use crate::isa::{Enc, InsnType, Template};

pub mod ext;
pub use ext::Xop;

/// One instruction of a trace. `cc` != 0: executed only when the condition
/// holds (wrapped around `op`; ops with their own `cc` field keep it at 0 here).
#[derive(Clone, Copy, Debug)]
pub struct Ins { pub op: Op, pub cc: u32, pub w: u32, pub tp: usize }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Src {
    Zero, Imm(u32), Reg(u32, u32),
    /// Pop of the read pipeline (RD as source through o2r).
    RdPop,
}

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
    /// Memory form with no native translation: interpreter call once the
    /// whole range is known to be plain RAM.
    CallMem { w: u32, pc: u32, tp: usize },
    /// Needs the exact machine state after a step prologue (timers, triggers,
    /// locks, PC as operand...): a trace of its own, run by `jit_sync`.
    Sync,
    /// Forms of [`ext`].
    X(Xop),
    /// MOV between plain registers (`Enc::MovU2U`), executed if condition
    /// code `cc` holds (0 = always).
    Mov { dst: (u32, u32), src: (u32, u32), cc: u32 },
    /// MIN/MAX signed on two D registers. `kind`: 0=MIN, 1=MAX.
    MinMax { kind: u32, dst: (u32, u32), a: Src, b: Src },
}

const U_RD: u32 = 6;
fn short_unit(v: u32) -> u32 { match v & 3 { 0 => U_A1, 1 => U_D0, 2 => U_D1, _ => U_A0 } }
fn pair_unit(u: u32) -> u32 { match u { U_D0 => U_D1, U_D1 => U_D0, U_A0 => U_A1, _ => U_A0 } }
/// A register the native code may touch directly (no PC alias, no special unit).
fn plain_reg(u: u32, n: u32) -> bool { matches!(u, U_D0 | U_D1) || (matches!(u, U_A0 | U_A1) && n < 16) }

/// Destination the native code may write: a plain register or a control
/// register without side effects (loop registers included: the trace ends there).
fn dst_reg(u: u32, n: u32) -> bool { plain_reg(u, n) || (u == U_CT && !ext::ct_special(n)) }
/// SWAP operand: Some(None) = PC, Some(Some(r)) = register, TXMASK/TXMASKI included.
fn swap_reg(u: u32, n: u32) -> Option<Option<(u32, u32)>> {
    match u {
        5 | 0xA => Some(None),
        U_TR if matches!(n & 7, 1 | 3) && !crate::env_flag!("METAEMU_TRACE_TXMASKI") => Some(Some((U_TR, n & 7))),
        _ => plain_reg(u, n).then_some(Some((u, n))),
    }
}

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
        if s2n >> 3 == 2 { return Some(Src::RdPop); }
        if u == u32::MAX { return None; }
        Some(Src::Reg(u, s2n & 7))
    } else { Some(Src::Reg(base, s2n)) }
}

/// Decode `w` at `pc` into a covered [`Op`].
pub fn decode(w: u32, pc: u32, tp: &Template) -> Option<Op> {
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
                if cc != 0 && !imm && w & 1 != 0 && s2n >> 3 == 2 { return None; }
                let a = Src::Reg(base, s1n);
                let (du, b) = if imm {
                    let ca = (w >> 5) & 1 != 0;
                    if ca && tp.cond { return None; } // ca: dest unit overlaps cc
                    (if ca { (w >> 1) & 0xf } else { base }, Src::Imm((w >> 6) & 0xff))
                } else { ((w >> 5) & 0xf, reg_b(w, base, s2n)?) };
                if !dst_reg(du, dn) || !plain_reg(base, s1n) { return None; }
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
                        if !dst_reg(du, dn) || !plain_reg(abase, s1n) { return None; }
                        return Some(Op::Alu { major: if sub { 1 } else { 0 }, dst: (du, dn), a: Src::Reg(abase, s1n), b: Src::Imm((w >> 6) & 0xff), setf: false, dual: None, cc });
                    }
                    let du = (w >> 5) & 0xf;
                    let a = Src::Reg(abase, s1n);
                    let b = if w & 1 != 0 {
                        let u = match (abase, s2n >> 3) { (U_A0, 0) => U_A1, (U_A0, 1) => U_D0, (U_A0, 3) => U_D1, (U_A1, 0) => U_D1, (U_A1, 1) => U_D0, (U_A1, 3) => U_A0, _ => return None };
                        Src::Reg(u, s2n & 7)
                    } else { Src::Reg(abase, s2n) };
                    if !dst_reg(du, dn) || !plain_reg(abase, s1n) { return None; }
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
            let (a, b) = (swap_reg(su, sn)?, swap_reg(du, dn)?);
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
        Enc::MinMax if !crate::env_flag!("METAEMU_JIT_NO_BITOP") => {
            let bu = if (w >> 24) & 0xf != 0 { U_D1 } else { U_D0 };
            let rn_a = (w >> 14) & 31;
            let rn_b = (w >> 9) & 31;
            if tp.cond { return None; }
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

#[cfg(feature = "jit")]
mod native {
    use super::*;
    use super::ext::{bail_block, emit, Env};
    use cranelift_codegen::ir::condcodes::IntCC;
    use cranelift_codegen::ir::{types, AbiParam, Block, InstBuilder, MemFlagsData, Value};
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

    pub(super) fn reg_off(unit: u32, n: u32) -> i32 {
        let base = match unit {
            U_D0 => std::mem::offset_of!(RegisterFile, d0),
            U_D1 => std::mem::offset_of!(RegisterFile, d1),
            U_A0 => std::mem::offset_of!(RegisterFile, a0),
            U_CT => std::mem::offset_of!(RegisterFile, ct),
            U_TR => std::mem::offset_of!(RegisterFile, tr),
            _ => std::mem::offset_of!(RegisterFile, a1),
        };
        (base + 4 * (n & 31) as usize) as i32
    }
    pub(super) fn ct_off(n: usize) -> i32 { (std::mem::offset_of!(RegisterFile, ct) + 4 * n) as i32 }

    pub struct Compiler { module: JITModule, ctx: cranelift_codegen::Context, fctx: FunctionBuilderContext, n: u64 }

    impl Compiler {
        /// `ld`/`st`: the memory helpers (see `MetaCpu::jit_ld/jit_st`).
        /// `lookup`: `jit_trace_lookup(cpu, pc) -> *const u8` for trace linking.
        pub fn new(ld: *const u8, st: *const u8, range: *const u8, ex: *const u8, sync: *const u8, cmem: *const u8, lookup: *const u8) -> Option<Self> {
            let mut fb = settings::builder();
            fb.set("opt_level", "speed").ok()?;
            fb.set("enable_verifier", if std::env::var_os("METAEMU_JIT_VERIFY").is_some() { "true" } else { "false" }).ok()?;
            let isa = cranelift_native::builder().ok()?.finish(settings::Flags::new(fb)).ok()?;
            let mut jb = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
            jb.symbol("jit_ld", ld);
            jb.symbol("jit_st", st);
            jb.symbol("jit_range", range);
            jb.symbol("jit_exec", ex);
            jb.symbol("jit_sync", sync);
            jb.symbol("jit_cmem", cmem);
            jb.symbol("jit_trace_lookup", lookup);
            let module = JITModule::new(jb);
            let ctx = module.make_context();
            Some(Self { module, ctx, fctx: FunctionBuilderContext::new(), n: 0 })
        }

        /// Compile ops starting at `pc` (one per word); returns the function.
        pub fn compile(&mut self, pc: u32, ops: &[Ins]) -> Option<TraceFn> {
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
            // jit_sync / jit_cmem: same signature as jit_exec
            let fsy = self.module.declare_function("jit_sync", Linkage::Import, &sex).ok()?;
            let fcm = self.module.declare_function("jit_cmem", Linkage::Import, &sex).ok()?;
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
                let rsy = self.module.declare_func_in_func(fsy, b.func);
                let rcm = self.module.declare_func_in_func(fcm, b.func);
                let rlk = self.module.declare_func_in_func(flk, b.func);
                // Signature for indirect call to a trace: (regs, cpu, lookup_fn) -> u64
                let mut stc = self.module.make_signature();
                for t in [ptr, ptr, ptr] { stc.params.push(AbiParam::new(t)); }
                stc.returns.push(AbiParam::new(types::I64));
                let stc_id = b.func.dfg.signatures.push(stc);
                let link_slot = b.create_sized_stack_slot(cranelift_codegen::ir::StackSlotData::new(cranelift_codegen::ir::StackSlotKind::ExplicitSlot, 8, 3));
                let env = Env { regs, cpu, ptr, fl, slot: link_slot, ld: rld, st: rst, range: rrg, sync: rsy };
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
                        Src::RdPop => env.pop(b).0,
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
                // Flags of an ALU result (exec_alu: add / sub / logic).
                let mut alu_flags = |b: &mut FunctionBuilder, major: u32, x: Value, y: Value, r: Value| {
                    match major {
                        0 => {
                            let cb = b.ins().icmp(IntCC::UnsignedLessThan, r, x);
                            let c = b2i(b, cb);
                            let t1 = b.ins().bxor(x, r); let t2 = b.ins().bxor(y, r);
                            let t = b.ins().band(t1, t2); let v = b.ins().ushr_imm(t, 31);
                            set_flags(b, r, Some(c), Some(v));
                        }
                        1 => {
                            let cb = b.ins().icmp(IntCC::UnsignedLessThan, x, y);
                            let c = b2i(b, cb);
                            let t1 = b.ins().bxor(x, y); let t2 = b.ins().bxor(x, r);
                            let t = b.ins().band(t1, t2); let v = b.ins().ushr_imm(t, 31);
                            set_flags(b, r, Some(c), Some(v));
                        }
                        _ => { let z0 = b.ins().iconst(types::I32, 0); set_flags(b, r, Some(z0), Some(z0)); }
                    }
                };
                // Interpreter call: 1 = go on in `cont`; else leave the trace
                // (2 = executed and redirected, caller takes the PC from the
                // cpu; 0 = error, not counted).
                let call_exec = |b: &mut FunctionBuilder, k: u32, at: u32, w: u32, tp: usize, cont: Block| {
                    let wv = b.ins().iconst(types::I32, w as i32 as i64);
                    let pv = b.ins().iconst(types::I32, at as i32 as i64);
                    let tv = b.ins().iconst(ptr, tp as i64);
                    let call = b.ins().call(rex, &[cpu, wv, pv, tv]);
                    let rv = b.inst_results(call)[0];
                    let isok = b.ins().icmp_imm(IntCC::Equal, rv, 1);
                    let exit = b.create_block();
                    b.set_cold_block(exit);
                    b.ins().brif(isok, cont, &[], exit, &[]);
                    b.switch_to_block(exit);
                    let atv = b.ins().iconst(types::I32, at as i32 as i64);
                    let r_red = pack(b, k + 1, atv);
                    let r_err = pack(b, k, atv);
                    let is2 = b.ins().icmp_imm(IntCC::Equal, rv, 2);
                    let r = b.ins().select(is2, r_red, r_err);
                    b.ins().return_(&[r]);
                };
                let mut ret: Option<Value> = None;
                let mut end = pc.wrapping_add(4 * ops.len() as u32);
                for (k, ins) in ops.iter().enumerate() {
                    let at = pc.wrapping_add(4 * k as u32);
                    let skip = if ins.cc != 0 {
                        let t = cond_val(&mut b, ins.cc);
                        let (body, skip) = (b.create_block(), b.create_block());
                        b.ins().brif(t, body, &[], skip, &[]);
                        b.switch_to_block(body);
                        Some(skip)
                    } else { None };
                    match ins.op {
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
                            if setf { alu_flags(&mut b, major, x, y, r); }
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
                                let c = if !matches!(sh, Src::Imm(_)) {
                                    // Register count: C unchanged for a zero shift.
                                    let k = if kind == 0 { b.ins().ineg(s) } else { b.ins().iadd_imm(s, -1) };
                                    let t = b.ins().ushr(x, k);
                                    let t = b.ins().band_imm(t, 1);
                                    let old = b.ins().load(types::I32, fl, regs, ct_off(2));
                                    let old = b.ins().band_imm(old, 1);
                                    let z = b.ins().icmp_imm(IntCC::Equal, s, 0);
                                    Some(b.ins().select(z, old, t))
                                } else if shv == 0 { None } else if kind == 0 {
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
                        Op::AddrMod { sub, dst, a, b: bb } => {
                            let x = src(&mut b, a);
                            let y = src(&mut b, bb);
                            let r = if sub { b.ins().isub(x, y) } else { b.ins().iadd(x, y) };
                            let r = if crate::env_flag!("METAEMU_NO_MODULO_ADD") { r } else { env.modwrap(&mut b, dst.0, x, r) };
                            b.ins().store(fl, r, regs, reg_off(dst.0, dst.1));
                        }
                        Op::Interp { w, tp, .. } => {
                            let cont = b.create_block();
                            call_exec(&mut b, k as u32, at, w, tp, cont);
                            b.switch_to_block(cont);
                        }
                        Op::CallMem { w, tp, .. } => {
                            let wv = b.ins().iconst(types::I32, w as i32 as i64);
                            let pv = b.ins().iconst(types::I32, at as i32 as i64);
                            let tv = b.ins().iconst(ptr, tp as i64);
                            let call = b.ins().call(rcm, &[cpu, wv, pv, tv]);
                            let rv = b.inst_results(call)[0];
                            let (cont, other, red, bail) = (b.create_block(), b.create_block(), b.create_block(), b.create_block());
                            let isok = b.ins().icmp_imm(IntCC::Equal, rv, 1);
                            b.ins().brif(isok, cont, &[], other, &[]);
                            b.switch_to_block(other);
                            b.ins().brif(rv, red, &[], bail, &[]);
                            b.switch_to_block(red);
                            let atv = b.ins().iconst(types::I32, at as i32 as i64);
                            let r = pack(&mut b, k as u32 + 1, atv);
                            b.ins().return_(&[r]);
                            bail_block(&mut b, &env, bail, k as u32, at, w, tp);
                            b.switch_to_block(cont);
                        }
                        Op::Sync => {
                            let (bail, dead) = (b.create_block(), b.create_block());
                            b.ins().jump(bail, &[]);
                            bail_block(&mut b, &env, bail, k as u32, at, ins.w, ins.tp);
                            b.switch_to_block(dead);
                        }
                        Op::X(x) => {
                            let (fail, slow, cont) = (b.create_block(), b.create_block(), b.create_block());
                            emit(&mut b, &env, x, &mut alu_flags, fail, slow);
                            b.ins().jump(cont, &[]);
                            if matches!(x, Xop::RaLoad { .. } | Xop::RdStore { .. }) { bail_block(&mut b, &env, fail, k as u32, at, ins.w, ins.tp); }
                            else { b.switch_to_block(fail); b.ins().trap(cranelift_codegen::ir::TrapCode::unwrap_user(1)); }
                            b.set_cold_block(slow);
                            b.switch_to_block(slow);
                            if matches!(x, Xop::Tmpl(_)) { call_exec(&mut b, k as u32, at, ins.w, ins.tp, cont); }
                            else { b.ins().trap(cranelift_codegen::ir::TrapCode::unwrap_user(1)); }
                            b.switch_to_block(cont);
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
                            let done = b.create_block();
                            {
                                // Whole block inside a RAM window: direct accesses.
                                let (fast, slow) = (b.create_block(), b.create_block());
                                b.set_cold_block(slow);
                                let (okw, ha) = env.window(&mut b, addr, count * step);
                                let okw = if get { okw } else {
                                    let en = b.ins().load(types::I32, fl, cpu, std::mem::offset_of!(crate::cpu::MetaCpu, jit_st_inline) as i32);
                                    let en = b.ins().icmp_imm(IntCC::NotEqual, en, 0);
                                    b.ins().band(okw, en)
                                };
                                let am = b.ins().band_imm(addr, 3);
                                let al = b.ins().icmp_imm(IntCC::Equal, am, 0);
                                let okw = b.ins().band(okw, al);
                                b.ins().brif(okw, fast, &[], slow, &[]);
                                b.switch_to_block(fast);
                                let mf = MemFlagsData::new();
                                for (i, &rn) in rl[..count as usize].iter().enumerate() {
                                    let o = (i as u32 * step) as i32;
                                    if !get {
                                        let v = src(&mut b, Src::Reg(ru, rn));
                                        b.ins().store(mf, v, ha, o);
                                        if is64 { let v = src(&mut b, Src::Reg(pair_unit(ru), rn)); b.ins().store(mf, v, ha, o + 4); }
                                        continue;
                                    }
                                    let v = b.ins().load(types::I32, mf, ha, o);
                                    b.ins().store(fl, v, regs, reg_off(ru, rn));
                                    if is64 { let v = b.ins().load(types::I32, mf, ha, o + 4); b.ins().store(fl, v, regs, reg_off(pair_unit(ru), rn)); }
                                }
                                if !get {
                                    env.touch(&mut b, addr);
                                    let z = b.ins().iadd_imm(addr, (count * step) as i64 - 1);
                                    env.touch(&mut b, z); // the block may end in the next page
                                }
                                b.ins().jump(done, &[]);
                                b.switch_to_block(slow);
                            }
                            let len = b.ins().iconst(types::I32, (count * step) as i64);
                            let stf = b.ins().iconst(types::I32, (!get) as i64);
                            let call = b.ins().call(rrg, &[cpu, addr, len, stf]);
                            let okv = b.inst_results(call)[0];
                            let bail = b.create_block();
                            let cont = b.create_block();
                            b.ins().brif(okv, cont, &[], bail, &[]);
                            bail_block(&mut b, &env, bail, k as u32, at, ins.w, ins.tp);
                            b.switch_to_block(cont);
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
                            b.ins().jump(done, &[]);
                            b.switch_to_block(done);
                            let nb = b.ins().iadd_imm(addr, (count * step) as i64);
                            b.ins().store(fl, nb, regs, reg_off(base.0, base.1));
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
                            let bail = b.create_block();
                            if get {
                                // Interpreter order: base update, then destination(s).
                                let (lo, hi) = env.load(&mut b, addr, size, bail);
                                if let Some(nb) = nb { b.ins().store(fl, nb, regs, reg_off(base.0, base.1)); }
                                b.ins().store(fl, lo, regs, reg_off(reg.0, reg.1));
                                if size == 8 { b.ins().store(fl, hi, regs, reg_off(pair_unit(reg.0), reg.1)); }
                            } else {
                                let lo = src(&mut b, Src::Reg(reg.0, reg.1));
                                let hi = if size == 8 { src(&mut b, Src::Reg(pair_unit(reg.0), reg.1)) } else { b.ins().iconst(types::I32, 0) };
                                env.store(&mut b, addr, size, lo, hi, bail);
                                if let Some(nb) = nb { b.ins().store(fl, nb, regs, reg_off(base.0, base.1)); }
                            }
                            let cont = b.create_block();
                            b.ins().jump(cont, &[]);
                            bail_block(&mut b, &env, bail, k as u32, at, ins.w, ins.tp);
                            b.switch_to_block(cont);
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
                                let r = pack(&mut b, k as u32 + 1, tgt);
                                b.ins().return_(&[r]);
                                b.switch_to_block(cont);
                            }
                        }
                    }
                    if let Some(skip) = skip {
                        // A conditional jump taken leaves the trace here.
                        match ret.take() { Some(r) => { b.ins().return_(&[r]); } None => { b.ins().jump(skip, &[]); } }
                        b.switch_to_block(skip);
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
                b.switch_to_block(ret_blk);
                let final_val = b.ins().load(types::I64, fl, sp, 0);
                b.ins().return_(&[final_val]);

                b.seal_all_blocks();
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
#[derive(Clone)]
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
    /// Starts with an instruction that needs a fresh step prologue
    /// ([`Op::Sync`]): never entered by trace linking.
    pub sync: bool,
    /// Last successor: (pc, trace address, `MetaCpu::jit_stamp` it was resolved at).
    pub link: std::cell::Cell<(u32, usize, u64)>,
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
