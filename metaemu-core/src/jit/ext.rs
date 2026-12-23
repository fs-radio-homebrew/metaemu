//! Second half of the native translator: every form the plain [`super::decode`]
//! leaves out and that has a register/RAM-only meaning. DSP templates (H11),
//! DSP ALU / shift / MOV with DSP-RAM and accumulator operands, the RD read
//! pipeline, conditional GP forms and control-register moves.
//!
//! Each `emit_*` mirrors one `MetaCpu::exec_*` function; the differential
//! fuzzer in `cpu/jit_test.rs` checks them against it state by state.

use super::{dst_reg, pair_unit, plain_reg, reg_b, sext16, short_unit, swap_reg, Op, Src, U_RD};
use crate::cpu::{U_CT, U_D0, U_D1, U_TR};
use crate::isa::{Enc, InsnType, Template};

/// Shift family of a mnemonic: (left, arithmetic); None = not a shift.
pub fn shift_kind(name: &str) -> Option<(bool, bool)> {
    if name.starts_with("LSL") { Some((true, false)) }
    else if name.starts_with("ASL") { Some((true, true)) }
    else if name.starts_with("LSR") { Some((false, false)) }
    else if name.starts_with("ASR") { Some((false, true)) }
    else { None }
}

/// Control registers with side effects or a time-dependent value: TXENABLE,
/// TXSTATUS (ISTAT view), TXTIMER, TXTIMERI.
pub fn ct_special(n: u32) -> bool { matches!(n, 0 | 2 | 4 | 13) }
/// Hardware-loop registers: a write ends the trace (loop ends are checked on entry).
pub fn ct_loop(n: u32) -> bool { (5..=10).contains(&n) }

#[derive(Clone, Copy, Debug)]
pub enum Xop {
    Nop,
    CtGet { n: u32, dst: (u32, u32) },
    CtSet { n: u32, src: Src },
    TrGet { n: u32, dst: (u32, u32) },
    /// GETx into the read pipeline; `view` = RD port register (extraction).
    RaLoad { size: u32, view: u32, base: (u32, u32), off: Src, ua: bool, pp: bool },
    /// SETx from the read pipeline.
    RdStore { size: u32, base: (u32, u32), off: Src, ua: bool, pp: bool },
    /// Pop into a register (`hi`: second destination of MOVL).
    RdPop { lo: (u32, u32), hi: Option<(u32, u32)> },
    Drain { n: u32 },
    /// Bit operation, all encodings: kind 0 XSDB 1 XSDW 2 RTDW 3 ABS 4 FFB 5 NORM.
    Bit { kind: u32, src: (u32, u32), dst: (u32, u32), nz: bool, dual: bool },
    /// DSP MOV with RD as source.
    DRd { unit1: bool, dn: u32, dual: bool },
    DMov9 { w: u32, to_dsp: bool },
    /// DSP ALU, major 0..4 or 6 (`mulw`: 16x16).
    DAlu { w: u32, major: u32, args: u32, mulw: bool },
    DShift { w: u32, left: bool, arith: bool },
    /// H11 template definition (DaOpPaMe 't' instruction): recorded in slot n.
    TDef { n: u32, w: u32, tp: usize, mac: bool },
    /// H11 template execution for definition `dw`.
    Tmpl(Tm),
}

#[derive(Clone, Copy, Debug)]
pub struct Tm {
    pub n: u32, pub o: [u32; 4], pub dw: u32, pub daop_only: bool,
    pub major: u32, pub args: u32,
    /// major 5: (left, arith); major 7: 0 NORM, 1 ABS, 2 NEG, 3 copy.
    pub sh: (bool, bool), pub bit: u32,
}

pub fn template(w: u32, tp: &Template, dw: u32, dtp: &Template) -> Option<Xop> {
    let major = dtp.opc >> 28;
    if major > 7 { return None; }
    let sh = if major == 5 { shift_kind(dtp.name)? } else { (false, false) };
    let bit = match dtp.name { "NORM" => 0, "ABS" => 1, "NEG" => 2, _ => 3 };
    Some(Xop::Tmpl(Tm {
        n: tp.opc & 0xf, o: [(w >> 19) & 31, (w >> 14) & 31, (w >> 9) & 31, (w >> 4) & 31],
        dw, daop_only: (w >> 24) & 0xf == 3, major, args: dtp.args, sh, bit,
    }))
}

/// Decode a form not covered by [`super::decode`]: (condition code, op).
pub fn decode(w: u32, pc: u32, tp: &Template) -> Option<(u32, Op)> {
    if tp.ty == InsnType::Dsp { return dsp(w, tp).map(|x| (0, Op::X(x))); }
    if tp.ty != InsnType::Gp { return None; }
    let cc = if tp.cond { (w >> 1) & 0xf } else { 0 };
    let base = if (w >> 24) & 1 != 0 { U_D1 } else { U_D0 };
    let imm = (w >> 25) & 1 != 0;
    let cond = (w >> 26) & 1 != 0;
    let ca = (w >> 5) & 1 != 0;
    let (dn, s1n, s2n) = ((w >> 19) & 31, (w >> 14) & 31, (w >> 9) & 31);
    if tp.name == "NOP" { return Some((0, Op::X(Xop::Nop))); }
    match tp.enc {
        Enc::Cacher | Enc::Cachew | Enc::Icache | Enc::Kick => Some((0, Op::X(Xop::Nop))),
        Enc::Alu => {
            if tp.args & 1 != 0 { return None; }
            let major = tp.opc >> 28;
            if major == 6 {
                let kind = if tp.name.starts_with("MULW") { 7 } else if tp.name.starts_with("MUL") { 6 } else { return None };
                let du = if cond && ca { (w >> 1) & 0xf } else { base };
                let (a, b) = if imm {
                    if cond { (Src::Reg(base, s1n), Src::Imm((w >> 6) & 0xff)) }
                    else {
                        let mut v = (w >> 3) & 0xffff;
                        if (w >> 1) & 1 != 0 { v = sext16(v); }
                        if w & 1 != 0 { v <<= 16; }
                        (Src::Reg(base, dn), Src::Imm(v))
                    }
                } else { (Src::Reg(base, s1n), reg_b(w, base, s2n)?) };
                if !dst_reg(du, dn) { return None; }
                return Some((cc, Op::Alu { major: kind, dst: (du, dn), a, b, setf: false, dual: None, cc: 0 }));
            }
            if major > 4 || !cond { return None; }
            let (du, b) = if imm { (if ca { (w >> 1) & 0xf } else { base }, Src::Imm((w >> 6) & 0xff)) }
                else { ((w >> 5) & 0xf, reg_b(w, base, s2n)?) };
            if !dst_reg(du, dn) { return None; }
            Some((cc, Op::Alu { major, dst: (du, dn), a: Src::Reg(base, s1n), b, setf: (w >> 27) & 1 != 0, dual: None, cc: 0 }))
        }
        Enc::Shift => {
            let du = if cond && ca { (w >> 1) & 0xf } else { base };
            let (left, arith) = shift_kind(tp.name)?;
            if !dst_reg(du, dn) { return None; }
            let sh = if imm { Src::Imm(s2n) } else { Src::Reg(base, s2n) };
            Some((cc, Op::Shift { kind: if left { 0 } else if arith { 2 } else { 1 }, dst: (du, dn), a: Src::Reg(base, s1n), sh, setf: (w >> 27) & 1 != 0, dual: None }))
        }
        Enc::Cmp => {
            if !(tp.cond || cond) { return None; }
            let tst = tp.name.starts_with("TST");
            let (a, b) = if imm {
                if cond { (Src::Reg(base, s1n), Src::Imm((w >> 6) & 0xff)) } else { return None }
            } else { (Src::Reg(base, s1n), reg_b(w, base, s2n)?) };
            Some((cc, Op::Cmp { a, b, tst }))
        }
        Enc::MovU2U => {
            if matches!(w, 0x0138_0804 | 0x0120_0e04 | 0xa320_8880 | 0xa340_04a0) { return None; }
            if (w & 1) != 0 && (w >> 9) & 1 == 0 { return None; } // kick form
            let (du, dn) = ((w >> 5) & 0xf, (w >> 14) & 31);
            let (su, sn) = ((w >> 10) & 0xf, (w >> 19) & 31);
            if plain_reg(su, sn) {
                if du == 5 && dn == 0 { return Some((cc, Op::Jump { base: (su, sn), off: 0, call: false, ret: pc.wrapping_add(4) })); }
                if du == U_TR && matches!(dn & 7, 1 | 3) && !crate::env_flag!("METAEMU_TRACE_TXMASKI") { return Some((cc, Op::Mov { dst: (U_TR, dn & 7), src: (su, sn), cc: 0 })); }
                if du == U_CT && !ct_special(dn) { return Some((cc, Op::X(Xop::CtSet { n: dn, src: Src::Reg(su, sn) }))); }
                return None;
            }
            if !plain_reg(du, dn) { return None; }
            match su {
                U_CT if !ct_special(sn) => Some((cc, Op::X(Xop::CtGet { n: sn, dst: (du, dn) }))),
                U_TR if matches!(sn & 7, 1 | 3) => Some((cc, Op::X(Xop::TrGet { n: sn & 7, dst: (du, dn) }))),
                U_RD => Some((cc, Op::X(Xop::RdPop { lo: (du, dn), hi: None }))),
                _ => None,
            }
        }
        Enc::MovCt => {
            if (w >> 2) & 1 != 0 { return Some((0, Op::X(Xop::Nop))); }
            // The generic writer stores ct[n] raw here (no TXENABLE/TXSTATUS
            // handling), but keep the time/thread registers out all the same.
            if ct_special(dn) { return None; }
            let mut v = (w >> 3) & 0xffff;
            if (w >> 1) & 1 != 0 { v = sext16(v); }
            if w & 1 != 0 { v <<= 16; }
            Some((cc, Op::X(Xop::CtSet { n: dn, src: Src::Imm(v) })))
        }
        Enc::Jump if tp.cond => None,
        Enc::Swap if tp.cond && cc != 0 => {
            let (su, sn) = ((w >> 10) & 0xf, (w >> 19) & 31);
            let (du, dn) = ((w >> 5) & 0xf, (w >> 14) & 31);
            let (a, b) = (swap_reg(su, sn)?, swap_reg(du, dn)?);
            if a.is_none() && b.is_none() { return None; }
            Some((cc, Op::Swap { a, b, pc }))
        }
        Enc::GetSet => {
            if (w >> 1) & 0xf != U_RD { return None; }
            let size = match (w >> 24) & 5 { 5 => 8, 4 => 4, 1 => 2, _ => 1 };
            let bu = short_unit(w >> 5);
            if !plain_reg(bu, s1n) { return None; }
            let off = if imm { Src::Imm(((((w >> 8) & 0x3f) << 26) as i32 >> 26).wrapping_mul(size as i32) as u32) }
                else { if !plain_reg(bu, s2n) { return None; } Src::Reg(bu, s2n) };
            let (ua, pp, b) = ((w >> 7) & 1 != 0, w & 1 != 0, (bu, s1n));
            Some((cc, Op::X(if tp.opc >> 28 == 0xC { Xop::RaLoad { size, view: dn, base: b, off, ua, pp } } else { Xop::RdStore { size, base: b, off, ua, pp } })))
        }
        Enc::CondSet => {
            let su = (w >> 10) & 0xf;
            let size = match w & 0x201 { 0x201 => 8, 0x200 => 4, 0x001 => 2, _ => 1 };
            let b = (short_unit(w >> 5), s1n);
            if !plain_reg(b.0, b.1) || su == U_RD { return None; }
            if !plain_reg(su, dn) || (size == 8 && !plain_reg(pair_unit(su), dn)) { return None; }
            Some((cc, Op::Mem { get: false, size, reg: (su, dn), base: b, off: Src::Zero, ua: false, pp: false }))
        }
        Enc::MovPort => {
            let cc = if cc == 15 { 0 } else { cc }; // "NV" = no valid check, always executed
            if (w >> 24) & 0xf == 2 {
                let du = short_unit(w >> 5);
                let (l, h) = ((du, s1n), (pair_unit(du), s2n));
                if !plain_reg(l.0, l.1) || !plain_reg(h.0, h.1) { return None; }
                Some((cc, Op::X(Xop::RdPop { lo: l, hi: Some(h) })))
            } else {
                let l = ((w >> 5) & 0xf, s1n);
                if !plain_reg(l.0, l.1) { return None; }
                Some((cc, Op::X(Xop::RdPop { lo: l, hi: None })))
            }
        }
        Enc::Mdrd => Some((cc, Op::X(Xop::Drain { n: ((w >> 7) & 3) + 1 }))),
        Enc::Bitop => bitop(w, tp).map(|x| (cc, Op::X(x))),
        _ => None,
    }
}

fn bitop(w: u32, tp: &Template) -> Option<Xop> {
    let swap = tp.opc >> 28 == 0xA;
    let su = if swap { if w & 1 != 0 { U_D1 } else { U_D0 } } else if (w >> 24) & 1 != 0 { U_D1 } else { U_D0 };
    let du = if swap && ((w >> 1) & 0xb) == 0xa { pair_unit(su) } else { su };
    let kind = match tp.name { "XSDB" | "XSDSB" => 0, "XSDW" | "XSDSW" => 1, "RTDW" | "RTDSW" => 2, "ABS" => 3, "FFB" => 4, "NORM" => 5, _ => return None };
    Some(Xop::Bit {
        kind, src: (su, (w >> 14) & 31), dst: (du, (w >> 19) & 31),
        nz: tp.name.starts_with("XSDS") || tp.name == "RTDSW",
        dual: tp.ty == InsnType::Dsp && w & 0x10 != 0 && !swap,
    })
}

fn dsp(w: u32, tp: &Template) -> Option<Xop> {
    if tp.enc != Enc::Dalu || tp.cond || (tp.args >= 0x8000 && w & 0x0200_0002 != 2) || !crate::cpu::jit_dsp_ok() { return None; }
    let major = tp.opc >> 28;
    if w & 0x0200_0002 == 0x2 && major != 9 {
        return Some(Xop::TDef { n: (w >> 9) & 0xf, w, tp: crate::isa::lookup(w)? as *const Template as usize, mac: crate::cpu::tmpl_mac_shape(w, tp) });
    }
    if tp.args & 0x04 != 0 && w & 0x40 != 0 { return None; }  // QUICKRoT
    let imm = (w >> 25) & 1 != 0;
    let cond = (w >> 26) & 1 != 0;
    match major {
        9 => {
            // Mirrors the range checks of exec_dsp_mov9 (they bail there).
            let to_dsp = (tp.opc >> 24) & 0xff == 0x91;
            let (dest, imm2) = ((w >> 19) & 31, w & 2 != 0);
            let src = if imm2 { (w >> 9) & 31 } else { (w >> 14) & 31 };
            if to_dsp { if dest >= 20 || (!imm2 && w & 0x80 != 0 && !(16..20).contains(&src)) { return None; } }
            else if !imm2 && src >= 20 { return None; }
            Some(Xop::DMov9 { w, to_dsp })
        }
        7 => bitop(w, tp),
        5 => {
            if cond { return None; }
            let (left, arith) = shift_kind(tp.name)?;
            if !imm && (w >> 27) & 1 != 0 { return None; } // register count + flags
            Some(Xop::DShift { w, left, arith })
        }
        0..=4 | 6 => {
            if major == 0 && w & 1 != 0 && !imm && !cond && (w >> 2) & 1 != 0 && {
                let sel = (w >> 12) & 3; // o2r unit of s2n
                sel == 2
            } { return Some(Xop::DRd { unit1: (w >> 24) & 1 != 0, dn: (w >> 19) & 31, dual: w & 0x10 != 0 }); }
            if tp.args & 0x08 != 0 && ((w >> 6) & 5) == 5 { return None; } // XACC
            if cond || (w & 1 != 0 && !imm) { return None; }
            let mulw = tp.name.starts_with("MULW");
            if major == 6 && !tp.name.starts_with("MUL") { return None; }
            Some(Xop::DAlu { w, major, args: tp.args, mulw })
        }
        _ => None,
    }
}

#[cfg(feature = "jit")]
pub use emit::{bail_block, emit, Env};

#[cfg(feature = "jit")]
mod emit {
    use super::*;
    use crate::cpu::{MetaCpu, RdFifo, RegisterFile, RD_CAP, U_A0, U_A1};
    use crate::jit::native::{ct_off, reg_off};
    use cranelift_codegen::ir::condcodes::IntCC;
    use cranelift_codegen::ir::{types, Block, FuncRef, InstBuilder, MemFlagsData, StackSlot, Value};
    use cranelift_frontend::FunctionBuilder;
    use std::mem::{offset_of, size_of};

    type B<'a> = FunctionBuilder<'a>;

    /// Values and helper references shared by the emitters of one trace.
    pub struct Env {
        pub regs: Value, pub cpu: Value, pub ptr: types::Type, pub fl: MemFlagsData, pub slot: StackSlot,
        pub ld: FuncRef, pub st: FuncRef, pub range: FuncRef, pub sync: FuncRef,
    }

    fn i32c(b: &mut B, v: u32) -> Value { b.ins().iconst(types::I32, v as i32 as i64) }
    fn d(u: bool) -> u32 { if u { U_D1 } else { U_D0 } }

    impl Env {
        fn r(&self, b: &mut B, u: u32, n: u32) -> Value { b.ins().load(types::I32, self.fl, self.regs, reg_off(u, n)) }
        fn w(&self, b: &mut B, u: u32, n: u32, v: Value) { b.ins().store(self.fl, v, self.regs, reg_off(u, n)); }
        fn ct(&self, b: &mut B, n: usize) -> Value { b.ins().load(types::I32, self.fl, self.regs, ct_off(n)) }
        fn src(&self, b: &mut B, s: Src) -> Value {
            match s { Src::Zero => i32c(b, 0), Src::Imm(v) => i32c(b, v), Src::Reg(u, n) => self.r(b, u, n), Src::RdPop => self.pop(b).0 }
        }
        fn acc_off(u: bool, p: u32) -> i32 { (offset_of!(RegisterFile, acc) + 8 * (4 * u as usize + (p & 3) as usize)) as i32 }
        fn acc(&self, b: &mut B, u: bool, p: u32) -> Value { b.ins().load(types::I64, self.fl, self.regs, Self::acc_off(u, p)) }
        fn acc_w(&self, b: &mut B, u: bool, p: u32, v: Value) { b.ins().store(self.fl, v, self.regs, Self::acc_off(u, p)); }
        /// acc <- / += / -= v per bits 0x84 of the instruction or definition.
        fn acc_upd(&self, b: &mut B, u: bool, p: u32, mode: u32, v: Value) {
            let r = match mode & 0x84 {
                0x04 => v,
                0x80 => { let o = self.acc(b, u, p); b.ins().iadd(o, v) }
                _ => { let o = self.acc(b, u, p); b.ins().isub(o, v) }
            };
            self.acc_w(b, u, p, r);
        }
        fn dreg_off(u: bool, i: usize) -> i32 { (offset_of!(RegisterFile, dsp_ram_regs) + 64 * u as usize + 4 * i) as i32 }

        /// `dsp_ram_addr_h11`: host address of the operand, pointer updated.
        fn dram(&self, b: &mut B, u: bool, code: u32, store: bool) -> Value {
            let (bk, p, m) = ((code >> 3) & 1, (code >> 2) & 1, code & 3);
            let s = if store { 2 } else { 0 };
            let ptr_i = (bk * 4 + s + p) as usize;
            let inc_i = (8 + bk * 4 + s) as usize;
            let a = b.ins().load(types::I32, self.fl, self.regs, Self::dreg_off(u, ptr_i));
            if m != 0 {
                let dl = if m == 1 { i32c(b, 1) } else { b.ins().load(types::I32, self.fl, self.regs, Self::dreg_off(u, inc_i + (m == 3) as usize)) };
                let n0 = b.ins().iadd(a, dl);
                let drs = self.ct(b, 15);
                let ms = if bk == 1 { let t = b.ins().ushr_imm(drs, 16); b.ins().band_imm(t, 0xfff) } else { b.ins().band_imm(drs, 0xfff) };
                let (wrap, join) = (b.create_block(), b.create_block());
                b.append_block_param(join, types::I32);
                let big = b.ins().icmp_imm(IntCC::UnsignedGreaterThanOrEqual, ms, 2);
                b.ins().brif(big, wrap, &[], join, &[n0.into()]);
                b.switch_to_block(wrap);
                self.wrap(b, a, n0, ms, join);
                b.switch_to_block(join);
                let nv = b.block_params(join)[0];
                b.ins().store(self.fl, nv, self.regs, Self::dreg_off(u, ptr_i));
            }
            let ad = b.ins().ishl_imm(a, 2);
            let ad = b.ins().band_imm(ad, 0xFFFC);
            let ad = b.ins().uextend(self.ptr, ad);
            let bp = b.ins().load(self.ptr, self.fl, self.regs, offset_of!(RegisterFile, dsp_ram) as i32);
            let bp = b.ins().iadd_imm(bp, 0x1_0000 * u as i64);
            b.ins().iadd(bp, ad)
        }
        /// Operand code: 0..15 data register, 16..31 DSP RAM.
        fn opr(&self, b: &mut B, u: bool, code: u32) -> Value {
            if code < 16 { return self.r(b, d(u), code); }
            let p = self.dram(b, u, code, false);
            b.ins().load(types::I32, self.fl, p, 0)
        }
        fn opw(&self, b: &mut B, u: bool, code: u32, v: Value) {
            if code < 16 { return self.w(b, d(u), code, v); }
            let p = self.dram(b, u, code, true);
            b.ins().store(self.fl, v, p, 0);
        }

        fn fifo(f: usize) -> i32 { (offset_of!(RegisterFile, rd_fifo) + f) as i32 }
        fn ring(&self, b: &mut B, i: Value) -> Value {
            let i = b.ins().band_imm(i, RD_CAP as i64 - 1);
            let i = b.ins().ishl_imm(i, 3);
            let i = b.ins().uextend(self.ptr, i);
            b.ins().iadd(self.regs, i)
        }
        /// Oldest (lo, hi) of the read pipeline, (0, 0) when empty; not removed.
        fn peek(&self, b: &mut B) -> (Value, Value) {
            let head = b.ins().load(types::I32, self.fl, self.regs, Self::fifo(offset_of!(RdFifo, head)));
            let len = b.ins().load(types::I32, self.fl, self.regs, Self::fifo(offset_of!(RdFifo, len)));
            let e = self.ring(b, head);
            let bo = Self::fifo(offset_of!(RdFifo, buf));
            let lo = b.ins().load(types::I32, self.fl, e, bo);
            let hi = b.ins().load(types::I32, self.fl, e, bo + 4);
            let z = i32c(b, 0);
            let ne = b.ins().icmp_imm(IntCC::NotEqual, len, 0);
            (b.ins().select(ne, lo, z), b.ins().select(ne, hi, z))
        }
        /// Remove min(n, len) entries.
        fn drop_n(&self, b: &mut B, n: u32) {
            let ho = Self::fifo(offset_of!(RdFifo, head));
            let lo = Self::fifo(offset_of!(RdFifo, len));
            let head = b.ins().load(types::I32, self.fl, self.regs, ho);
            let len = b.ins().load(types::I32, self.fl, self.regs, lo);
            let nv = i32c(b, n);
            let k = b.ins().umin(nv, len);
            let h = b.ins().iadd(head, k);
            let h = b.ins().band_imm(h, RD_CAP as i64 - 1);
            let l = b.ins().isub(len, k);
            b.ins().store(self.fl, h, self.regs, ho);
            b.ins().store(self.fl, l, self.regs, lo);
        }
        /// push_back; a full ring drops its oldest entry.
        fn push(&self, b: &mut B, lo_v: Value, hi_v: Value) {
            let ho = Self::fifo(offset_of!(RdFifo, head));
            let lo = Self::fifo(offset_of!(RdFifo, len));
            let bo = Self::fifo(offset_of!(RdFifo, buf));
            let head = b.ins().load(types::I32, self.fl, self.regs, ho);
            let len = b.ins().load(types::I32, self.fl, self.regs, lo);
            let i = b.ins().iadd(head, len);
            let e = self.ring(b, i);
            b.ins().store(self.fl, lo_v, e, bo);
            b.ins().store(self.fl, hi_v, e, bo + 4);
            let full = b.ins().icmp_imm(IntCC::Equal, len, RD_CAP as i64);
            let h1 = b.ins().iadd_imm(head, 1);
            let h1 = b.ins().band_imm(h1, RD_CAP as i64 - 1);
            let l1 = b.ins().iadd_imm(len, 1);
            let h = b.ins().select(full, h1, head);
            let l = b.ins().select(full, len, l1);
            b.ins().store(self.fl, h, self.regs, ho);
            b.ins().store(self.fl, l, self.regs, lo);
        }

        pub fn pop(&self, b: &mut B) -> (Value, Value) { let r = self.peek(b); self.drop_n(b, 1); r }
        /// (`addr`..+`len` lies in one of the RAM windows, host address).
        pub fn window(&self, b: &mut B, addr: Value, len: u32) -> (Value, Value) {
            // DDR alias, as Memory's `xl`.
            use crate::memory::{DDR_ALIAS_BASE, DDR_ALIAS_SIZE, DDR_BASE};
            let ar = b.ins().iadd_imm(addr, (DDR_ALIAS_BASE as i64).wrapping_neg());
            let al = b.ins().icmp_imm(IntCC::UnsignedLessThan, ar, DDR_ALIAS_SIZE as i64);
            let ad = b.ins().iadd_imm(ar, DDR_BASE as i32 as i64);
            let addr = b.ins().select(al, ad, addr);
            let win = |b: &mut B, ob: usize, ol: usize, op: usize| -> (Value, Value) {
                let rb = b.ins().load(types::I32, self.fl, self.cpu, ob as i32);
                let rl = b.ins().load(types::I32, self.fl, self.cpu, ol as i32);
                let rp = b.ins().load(self.ptr, self.fl, self.cpu, op as i32);
                let rel = b.ins().isub(addr, rb);
                let relp = b.ins().uextend(self.ptr, rel);
                // rel + len <= window, in 64 bits (an empty window never matches).
                let endp = b.ins().iadd_imm(relp, len as i64);
                let rlp = b.ins().uextend(self.ptr, rl);
                (b.ins().icmp(IntCC::UnsignedLessThanOrEqual, endp, rlp), b.ins().iadd(rp, relp))
            };
            let (in1, h1) = win(b, offset_of!(MetaCpu, jit_ram_base), offset_of!(MetaCpu, jit_ram_len), offset_of!(MetaCpu, jit_ram_ptr));
            let (in2, h2) = win(b, offset_of!(MetaCpu, jit_ram_base2), offset_of!(MetaCpu, jit_ram_len2), offset_of!(MetaCpu, jit_ram_ptr2));
            let (in3, h3) = win(b, offset_of!(MetaCpu, jit_ram_base3), offset_of!(MetaCpu, jit_ram_len3), offset_of!(MetaCpu, jit_ram_ptr3));
            let i12 = b.ins().bor(in1, in2);
            let h12 = b.ins().select(in1, h1, h2);
            (b.ins().bor(i12, in3), b.ins().select(in3, h3, h12))
        }
        /// Load `size` bytes (zero-extended) from guest RAM; anything that is
        /// not plain aligned RAM jumps to `fail` with no state changed.
        pub fn load(&self, b: &mut B, addr: Value, size: u32, fail: Block) -> (Value, Value) {
            let (inr, ha) = self.window(b, addr, size);
            let am = b.ins().band_imm(addr, size.min(4) as i64 - 1);
            let al = b.ins().icmp_imm(IntCC::Equal, am, 0);
            let ok = b.ins().band(inr, al);
            let (fast, slow, got, join) = (b.create_block(), b.create_block(), b.create_block(), b.create_block());
            b.append_block_param(join, types::I32);
            b.append_block_param(join, types::I32);
            b.set_cold_block(slow);
            b.set_cold_block(got);
            b.ins().brif(ok, fast, &[], slow, &[]);
            b.switch_to_block(fast);
            let mf = MemFlagsData::new();
            let lo = match size { 1 => b.ins().uload8(types::I32, mf, ha, 0), 2 => b.ins().uload16(types::I32, mf, ha, 0), _ => b.ins().load(types::I32, mf, ha, 0) };
            let hi = if size == 8 { b.ins().load(types::I32, mf, ha, 4) } else { i32c(b, 0) };
            b.ins().jump(join, &[lo.into(), hi.into()]);
            b.switch_to_block(slow);
            let sp = b.ins().stack_addr(self.ptr, self.slot, 0);
            let sp4 = b.ins().iadd_imm(sp, 4);
            let sz = i32c(b, size);
            let c = b.ins().call(self.ld, &[self.cpu, sp, sp4, addr, sz]);
            let r = b.inst_results(c)[0];
            b.ins().brif(r, got, &[], fail, &[]);
            b.switch_to_block(got);
            let lo = b.ins().stack_load(self.ptr, types::I32, self.slot, 0);
            let hi = if size == 8 { b.ins().stack_load(self.ptr, types::I32, self.slot, 4) } else { i32c(b, 0) };
            b.ins().jump(join, &[lo.into(), hi.into()]);
            b.switch_to_block(join);
            (b.block_params(join)[0], b.block_params(join)[1])
        }
        /// Store: in line for aligned addresses of the RAM windows (data and
        /// page generation, when no write diagnostic is on), else `jit_st`;
        /// not plain RAM -> `fail`, nothing written.
        pub fn store(&self, b: &mut B, addr: Value, size: u32, lo: Value, hi: Value, fail: Block) {
            let (inr, ha) = self.window(b, addr, size);
            let am = b.ins().band_imm(addr, size.min(4) as i64 - 1);
            let al = b.ins().icmp_imm(IntCC::Equal, am, 0);
            let ok = b.ins().band(inr, al);
            let en = b.ins().load(types::I32, self.fl, self.cpu, offset_of!(MetaCpu, jit_st_inline) as i32);
            let en = b.ins().icmp_imm(IntCC::NotEqual, en, 0);
            let ok = b.ins().band(ok, en);
            let (fast, slow, cont) = (b.create_block(), b.create_block(), b.create_block());
            b.set_cold_block(slow);
            b.ins().brif(ok, fast, &[], slow, &[]);
            b.switch_to_block(fast);
            let mf = MemFlagsData::new();
            match size {
                1 => { b.ins().istore8(mf, lo, ha, 0); }
                2 => { b.ins().istore16(mf, lo, ha, 0); }
                4 => { b.ins().store(mf, lo, ha, 0); }
                _ => { b.ins().store(mf, lo, ha, 0); b.ins().store(mf, hi, ha, 4); }
            }
            self.touch(b, addr);
            b.ins().jump(cont, &[]);
            b.switch_to_block(slow);
            let sz = i32c(b, size);
            let c = b.ins().call(self.st, &[self.cpu, addr, sz, lo, hi]);
            let r = b.inst_results(c)[0];
            b.ins().brif(r, cont, &[], fail, &[]);
            b.switch_to_block(cont);
        }
        /// `Memory::bump_code` of the page of `addr` (DDR alias resolved).
        pub fn touch(&self, b: &mut B, addr: Value) {
            use crate::memory::{DDR_ALIAS_BASE, DDR_ALIAS_SIZE, DDR_BASE};
            let ar = b.ins().iadd_imm(addr, (DDR_ALIAS_BASE as i64).wrapping_neg());
            let al = b.ins().icmp_imm(IntCC::UnsignedLessThan, ar, DDR_ALIAS_SIZE as i64);
            let ad = b.ins().iadd_imm(ar, DDR_BASE as i32 as i64);
            let addr = b.ins().select(al, ad, addr);
            let pg = b.ins().ushr_imm(addr, 12);
            let pg = b.ins().uextend(self.ptr, pg);
            let pg = b.ins().ishl_imm(pg, 2);
            let gp = b.ins().load(self.ptr, self.fl, self.cpu, offset_of!(MetaCpu, jit_gen_ptr) as i32);
            let gp = b.ins().iadd(gp, pg);
            let mf = MemFlagsData::new();
            let g = b.ins().load(types::I32, mf, gp, 0);
            let g = b.ins().iadd_imm(g, 1);
            b.ins().store(mf, g, gp, 0);
        }
        /// Position `a + d` wrapped in the region of `ms` (>= 2) units that
        /// starts at `a` aligned down to next_power_of_two(ms): `start +
        /// (n0 - start) mod ms`. Leaves through `join` (one I32 parameter).
        fn wrap(&self, b: &mut B, a: Value, n0: Value, ms: Value, join: Block) {
            let m1 = b.ins().iadd_imm(ms, -1);
            let lz = b.ins().clz(m1);
            let ones = i32c(b, u32::MAX);
            let low = b.ins().ushr(ones, lz); // p2 - 1 (ms >= 2: lz <= 31)
            let start = b.ins().band_not(a, low);
            let x = b.ins().isub(n0, start);
            let inr = b.ins().icmp(IntCC::UnsignedLessThan, x, ms);
            let rem = b.create_block();
            b.ins().brif(inr, join, &[n0.into()], rem, &[]);
            b.switch_to_block(rem);
            let r0 = b.ins().srem(x, ms);
            let neg = b.ins().icmp_imm(IntCC::SignedLessThan, r0, 0);
            let r1 = b.ins().iadd(r0, ms);
            let r = b.ins().select(neg, r1, r0);
            let n1 = b.ins().iadd(start, r);
            b.ins().jump(join, &[n1.into()]);
        }
        /// `modwrap`, in line: TXMODE A?ADDR == 3 and TXMRSIZE >= 2.
        pub fn modwrap(&self, b: &mut B, unit: u32, old: Value, new: Value) -> Value {
            if (unit != U_A0 && unit != U_A1) || crate::env_flag!("METAEMU_NO_MODULO") { return new; }
            let tm = self.ct(b, 1);
            let sh = if unit == U_A0 { 8 } else { 12 };
            let m = b.ins().band_imm(tm, 7 << sh);
            let on = b.ins().icmp_imm(IntCC::Equal, m, 3 << sh);
            let (chk, go, join) = (b.create_block(), b.create_block(), b.create_block());
            b.append_block_param(join, types::I32);
            b.ins().brif(on, chk, &[], join, &[new.into()]);
            b.switch_to_block(chk);
            let sz = self.ct(b, 12);
            let sz = b.ins().band_imm(sz, 0xffff);
            let big = b.ins().icmp_imm(IntCC::UnsignedGreaterThanOrEqual, sz, 2);
            b.ins().brif(big, go, &[], join, &[new.into()]);
            b.switch_to_block(go);
            self.wrap(b, old, new, sz, join);
            b.switch_to_block(join);
            b.block_params(join)[0]
        }
        fn nz(&self, b: &mut B, r: Value, z_of: Value) {
            let old = self.ct(b, 2);
            let z = b.ins().icmp_imm(IntCC::Equal, z_of, 0);
            let n = b.ins().icmp_imm(IntCC::SignedLessThan, r, 0);
            let z = b.ins().uextend(types::I32, z);
            let n = b.ins().uextend(types::I32, n);
            let z = b.ins().ishl_imm(z, 3);
            let n = b.ins().ishl_imm(n, 2);
            let k = b.ins().band_imm(old, !0xc);
            let k = b.ins().bor(k, z);
            let k = b.ins().bor(k, n);
            b.ins().store(self.fl, k, self.regs, ct_off(2));
        }
        /// `dsp_mul32` product before the final narrowing.
        fn product(&self, b: &mut B, x: Value, y: Value) -> Value {
            let tm = self.ct(b, 1);
            let x = b.ins().sextend(types::I64, x);
            let y = b.ins().sextend(types::I64, y);
            let p = b.ins().imul(x, y);
            let f = b.ins().ushr_imm(tm, 2);
            let f = b.ins().band_imm(f, 1);
            let p = b.ins().ishl(p, f);
            let m = b.ins().band_imm(tm, 3);
            let hi = b.ins().icmp_imm(IntCC::Equal, m, 2);
            let ph = b.ins().sshr_imm(p, 32);
            b.ins().select(hi, ph, p)
        }
    }

    fn clamp32(b: &mut B, v: Value) -> Value {
        let lo = b.ins().iconst(types::I64, i32::MIN as i64);
        let hi = b.ins().iconst(types::I64, i32::MAX as i64);
        let c = b.ins().icmp(IntCC::SignedLessThan, v, lo);
        let v = b.ins().select(c, lo, v);
        let c = b.ins().icmp(IntCC::SignedGreaterThan, v, hi);
        let v = b.ins().select(c, hi, v);
        b.ins().ireduce(types::I32, v)
    }
    fn norm(b: &mut B, x: Value) -> Value {
        let s = b.ins().sshr_imm(x, 31);
        let m = b.ins().bxor(x, s);
        let z = b.ins().clz(m);
        let r = b.ins().iadd_imm(z, -1);
        let k = crate::cpu::norm32(0); // METAEMU_NORM0
        if k == 31 { return r; }
        let e = b.ins().icmp_imm(IntCC::Equal, m, 0);
        let kv = i32c(b, k);
        b.ins().select(e, kv, r)
    }
    fn abs(b: &mut B, x: Value) -> Value {
        let n = b.ins().ineg(x);
        let c = b.ins().icmp_imm(IntCC::SignedLessThan, x, 0);
        b.ins().select(c, n, x)
    }
    /// `dsp_shift`: signed count, negative = opposite direction.
    fn dshift(b: &mut B, left: bool, arith: bool, a: Value, amt: Value) -> Value {
        let neg = b.ins().icmp_imm(IntCC::SignedLessThan, amt, 0);
        let na = b.ins().ineg(amt);
        let n = b.ins().select(neg, na, amt);
        let z = i32c(b, 0);
        let big = b.ins().icmp_imm(IntCC::UnsignedGreaterThanOrEqual, n, 32);
        let l = b.ins().ishl(a, n);
        let l = b.ins().select(big, z, l);
        let r = if arith {
            let m = i32c(b, 31);
            let k = b.ins().umin(n, m);
            b.ins().sshr(a, k)
        } else { let r = b.ins().ushr(a, n); b.ins().select(big, z, r) };
        if left { b.ins().select(neg, r, l) } else { b.ins().select(neg, l, r) }
    }
    fn alu(b: &mut B, major: u32, x: Value, y: Value) -> Value {
        match major { 0 => b.ins().iadd(x, y), 1 => b.ins().isub(x, y), 2 => b.ins().band(x, y), 3 => b.ins().bor(x, y), _ => b.ins().bxor(x, y) }
    }

    /// Block reached when op `k` could not run natively (not plain RAM). The
    /// first op of a trace entered right after the step prologue is executed
    /// here by the interpreter helper; otherwise the trace exits before it.
    pub fn bail_block(b: &mut B, e: &Env, blk: Block, k: u32, at: u32, w: u32, tp: usize) {
        b.set_cold_block(blk);
        b.switch_to_block(blk);
        let atv = b.ins().iconst(types::I64, (k as i64) << 32 | at as i64);
        if k != 0 { b.ins().return_(&[atv]); return; }
        let wv = i32c(b, w);
        let pv = i32c(b, at);
        let tv = b.ins().iconst(e.ptr, tp as i64);
        let c = b.ins().call(e.sync, &[e.cpu, wv, pv, tv]);
        let r = b.inst_results(c)[0];
        let done = b.ins().iconst(types::I64, 1i64 << 32 | at.wrapping_add(4) as i64);
        let ok = b.ins().icmp_imm(IntCC::NotEqual, r, 0);
        let v = b.ins().select(ok, done, atv);
        b.ins().return_(&[v]);
    }

    /// Emit `x`. `fail` = bail-out taken before any state change; `slow` =
    /// interpreter call for this instruction (template definition changed).
    pub fn emit(b: &mut B, e: &Env, x: Xop, set_flags: &mut dyn FnMut(&mut B, u32, Value, Value, Value), fail: Block, slow: Block) {
        match x {
            Xop::Nop => {}
            Xop::CtGet { n, dst } => { let v = e.ct(b, n as usize); e.w(b, dst.0, dst.1, v); }
            Xop::CtSet { n, src } => { let v = e.src(b, src); b.ins().store(e.fl, v, e.regs, ct_off(n as usize)); }
            Xop::TrGet { n, dst } => {
                let v = b.ins().load(types::I32, e.fl, e.regs, (offset_of!(RegisterFile, tr) + 4 * n as usize) as i32);
                e.w(b, dst.0, dst.1, v);
            }
            Xop::RaLoad { size, view, base, off, ua, pp } => {
                let bv = e.r(b, base.0, base.1);
                let ov = e.src(b, off);
                let sum = b.ins().iadd(bv, ov);
                let addr = if ua && pp { bv } else { sum };
                let (lo, hi) = e.load(b, addr, size, fail);
                let lo = match view {
                    24 => b.ins().band_imm(lo, 0xff),
                    25 => b.ins().band_imm(lo, 0xffff),
                    28 => { let t = b.ins().ireduce(types::I8, lo); b.ins().sextend(types::I32, t) }
                    29 => { let t = b.ins().ireduce(types::I16, lo); b.ins().sextend(types::I32, t) }
                    _ => lo,
                };
                if ua { let nb = e.modwrap(b, base.0, bv, sum); e.w(b, base.0, base.1, nb); }
                e.push(b, lo, hi);
            }
            Xop::RdStore { size, base, off, ua, pp } => {
                let bv = e.r(b, base.0, base.1);
                let ov = e.src(b, off);
                let sum = b.ins().iadd(bv, ov);
                let addr = if ua && pp { bv } else { sum };
                let (lo, hi) = e.peek(b);
                e.store(b, addr, size, lo, hi, fail);
                e.drop_n(b, 1);
                if ua { e.w(b, base.0, base.1, sum); }
            }
            Xop::RdPop { lo, hi } => {
                let (l, h) = e.peek(b);
                e.drop_n(b, 1);
                e.w(b, lo.0, lo.1, l);
                if let Some(hd) = hi { e.w(b, hd.0, hd.1, h); }
            }
            Xop::Drain { n } => e.drop_n(b, n),
            Xop::Bit { kind, src, dst, nz, dual } => {
                let s = e.r(b, src.0, src.1);
                let one = |b: &mut B, s: Value| match kind {
                    0 => { let t = b.ins().ireduce(types::I8, s); b.ins().sextend(types::I32, t) }
                    1 => { let t = b.ins().ireduce(types::I16, s); b.ins().sextend(types::I32, t) }
                    2 => b.ins().rotl_imm(s, 16),
                    3 => abs(b, s),
                    4 => { let z = b.ins().clz(s); let m = i32c(b, 31); b.ins().isub(m, z) } // clz(0) = 32 -> -1
                    _ => norm(b, s),
                };
                let r = one(b, s);
                if nz { e.nz(b, r, r); }
                if kind == 4 { e.nz(b, r, s); }
                e.w(b, dst.0, dst.1, r);
                if dual {
                    let o = pair_unit(dst.0);
                    let r2 = if kind == 3 || kind == 5 { let s2 = e.r(b, o, src.1); one(b, s2) } else { r };
                    e.w(b, o, dst.1, r2);
                }
            }
            Xop::DRd { unit1, dn, dual } => {
                let (l, h) = e.peek(b);
                e.drop_n(b, 1);
                e.opw(b, unit1, dn, l);
                if dual { e.opw(b, !unit1, dn, h); }
            }
            Xop::DMov9 { w, to_dsp } => {
                let (dest, imm) = ((w >> 19) & 31, w & 2 != 0);
                let sc = if imm { (w >> 9) & 31 } else { (w >> 14) & 31 };
                let p1 = w & 1 != 0;
                let units: &[bool] = if w & 4 != 0 { &[p1, !p1] } else { &[p1] };
                for &u in units {
                    let dsp_rd = |b: &mut B| if sc < 16 { b.ins().load(types::I32, e.fl, e.regs, Env::dreg_off(u, sc as usize)) }
                        else { b.ins().load(types::I32, e.fl, e.regs, Env::acc_off(u, sc - 16)) }; // low word (little-endian host)
                    let v = if imm { i32c(b, sext16((w >> 3) & 0xffff)) }
                        else if to_dsp { if w & 0x80 != 0 { dsp_rd(b) } else { e.r(b, d(u), sc) } }
                        else { dsp_rd(b) };
                    if !to_dsp { e.w(b, d(u), dest, v); }
                    else if dest < 16 { b.ins().store(e.fl, v, e.regs, Env::dreg_off(u, dest as usize)); }
                    else { let v = b.ins().sextend(types::I64, v); e.acc_w(b, u, dest - 16, v); }
                }
            }
            Xop::DAlu { w, major, args, mulw } => {
                let imm = (w >> 25) & 1 != 0;
                let p1 = (w >> 24) & 1 != 0;
                let (dn, s1n, s2n) = ((w >> 19) & 31, (w >> 14) & 31, (w >> 9) & 31);
                let o1z = major <= 1 && (w >> 2) & 1 != 0;
                let acc_dest = (16..20).contains(&dn) && args & 0x10 != 0 && w & 0x84 != 0;
                let acc2 = (16..20).contains(&s2n) && (w >> 7) & 1 != 0 && args & 0x02 != 0;
                let one = |b: &mut B, u: bool| -> (Value, Value, Value) {
                    let (x, y);
                    if imm {
                        let mut v = (w >> 3) & 0xffff;
                        if (w >> 1) & 1 != 0 { v = sext16(v); }
                        x = if o1z { i32c(b, 0) } else { e.r(b, d(u), dn) };
                        y = i32c(b, v);
                    } else {
                        // The interpreter reads s1 (pointer update included)
                        // even when o1z then replaces it by 0 -- primary unit only.
                        let xv = if o1z && u != p1 { i32c(b, 0) } else { e.opr(b, u, s1n) };
                        x = if o1z { i32c(b, 0) } else { xv };
                        y = if acc2 { let a = e.acc(b, u, s2n - 16); b.ins().ireduce(types::I32, a) } else { e.opr(b, u, s2n) };
                    }
                    let r = if major == 6 {
                        if mulw { let a = b.ins().band_imm(x, 0xffff); let c = b.ins().band_imm(y, 0xffff); b.ins().imul(a, c) }
                        else { let p = e.product(b, x, y); b.ins().ireduce(types::I32, p) }
                    } else { alu(b, major, x, y) };
                    (x, y, r)
                };
                let put = |b: &mut B, u: bool, r: Value| {
                    if acc_dest { let v = b.ins().sextend(types::I64, r); e.acc_upd(b, u, dn - 16, w, v); }
                    else { e.opw(b, u, dn, r); }
                };
                let (x, y, r) = one(b, p1);
                if (w >> 27) & 1 != 0 && major <= 4 { set_flags(b, major, x, y, r); }
                let dual = if imm { w & 4 != 0 && major <= 4 && dn < 16 } else { w & 0x10 != 0 };
                if dual { let (_, _, r2) = one(b, !p1); put(b, !p1, r2); }
                put(b, p1, r);
            }
            Xop::DShift { w, left, arith } => {
                let imm = (w >> 25) & 1 != 0;
                let p1 = (w >> 24) & 1 != 0;
                let dual = w & 0x10 != 0;
                let (dn, s1n, s2n) = ((w >> 19) & 31, (w >> 14) & 31, (w >> 9) & 31);
                if w & 1 != 0 && (16..20).contains(&s1n) {
                    // Accumulator source: 64-bit shift, saturated to 32 bits.
                    let sh = if imm { i32c(b, s2n) } else { let v = e.r(b, d(p1), s2n); b.ins().band_imm(v, 63) };
                    let units: &[bool] = if dual { &[false, true] } else if p1 { &[true] } else { &[false] };
                    for &u in units {
                        let v = e.acc(b, u, s1n);
                        let r = if left { b.ins().ishl(v, sh) } else if arith { b.ins().sshr(v, sh) } else { b.ins().ushr(v, sh) };
                        let r = clamp32(b, r);
                        e.w(b, d(u), dn, r);
                    }
                    return;
                }
                let one = |b: &mut B, u: bool| -> (Value, Value) {
                    let a = e.r(b, d(u), s1n);
                    let r = if imm {
                        if left { b.ins().ishl_imm(a, s2n as i64) } else if arith { b.ins().sshr_imm(a, s2n as i64) } else { b.ins().ushr_imm(a, s2n as i64) }
                    } else { let c = e.r(b, d(u), s2n); dshift(b, left, arith, a, c) };
                    (a, r)
                };
                let (a, r) = one(b, p1);
                if (w >> 27) & 1 != 0 {
                    // Immediate count only (decode): C = last bit shifted out.
                    if s2n != 0 {
                        let c = b.ins().ushr_imm(a, if left { 32 - s2n } else { s2n - 1 } as i64);
                        let c = b.ins().band_imm(c, 1);
                        let old = e.ct(b, 2);
                        let k = b.ins().band_imm(old, !1);
                        let k = b.ins().bor(k, c);
                        b.ins().store(e.fl, k, e.regs, ct_off(2));
                    }
                    e.nz(b, r, r);
                }
                if dual { let (_, r2) = one(b, !p1); e.w(b, d(!p1), dn, r2); }
                e.w(b, d(p1), dn, r);
            }
            Xop::TDef { n, w, tp, mac } => {
                let n = n as usize;
                let (wv, tv) = (i32c(b, w), b.ins().iconst(e.ptr, tp as i64));
                let mv = b.ins().iconst(types::I8, mac as i64);
                b.ins().store(e.fl, wv, e.regs, (offset_of!(RegisterFile, tdef_w) + 4 * n) as i32);
                b.ins().store(e.fl, tv, e.regs, (offset_of!(RegisterFile, tdef_t) + size_of::<usize>() * n) as i32);
                b.ins().store(e.fl, mv, e.regs, (offset_of!(RegisterFile, tdef_mac) + n) as i32);
            }
            Xop::Tmpl(t) => tmpl(b, e, t, slow),
        }
    }

    /// `exec_tmpl_h11` specialised on the definition `t.dw`.
    fn tmpl(b: &mut B, e: &Env, t: Tm, slow: Block) {
        let (n, o, dw) = (t.n as usize, t.o, t.dw);
        let dual = dw & 0x10 != 0;
        let unit1 = (dw >> 24) & 1 != 0;
        let load = (dw >> 13) & 1 != 0;
        let dspram = (dw >> 17) & 3 == 3;
        let units: &[bool] = if dual { &[false, true] } else if unit1 { &[true] } else { &[false] };
        let dacc = t.args & 0x10 != 0 && dw & 0x84 != 0;
        let acc_s1 = !dacc && t.major == 5 && dw & 1 != 0;
        let acc_s2 = !dacc && t.major != 5 && t.args & 0x02 != 0 && (dw >> 7) & 1 != 0;
        let mem = !t.daop_only && !dspram;
        let desc = dual && unit1;
        let size = if dual { 8 } else { 4 };

        let run = b.create_block();
        let gw = b.ins().load(types::I32, e.fl, e.regs, (offset_of!(RegisterFile, tdef_w) + 4 * n) as i32);
        let same = b.ins().icmp_imm(IntCC::Equal, gw, dw as i32 as i64);
        b.ins().brif(same, run, &[], slow, &[]);
        b.switch_to_block(run);

        // Guest memory first: a non-RAM address leaves for the interpreter
        // before anything has changed. The address registers and the loaded
        // words do not depend on the operand reads that follow.
        let au = if (dw >> 23) & 1 != 0 { U_A1 } else { U_A0 };
        let bn = (dw >> 19) & 0xf;
        let mut base = None;
        let mut fetched = None;
        if mem {
            let bv = e.r(b, au, bn);
            base = Some(bv);
            if load { fetched = Some(e.load(b, bv, size, slow)); }
            else {
                let l = i32c(b, size);
                let one = i32c(b, 1);
                let c = b.ins().call(e.range, &[e.cpu, bv, l, one]);
                let r = b.inst_results(c)[0];
                let cont = b.create_block();
                b.ins().brif(r, cont, &[], slow, &[]);
                b.switch_to_block(cont);
            }
        }
        for (i, &v) in o.iter().enumerate() {
            let c = i32c(b, v);
            b.ins().store(e.fl, c, e.regs, (offset_of!(RegisterFile, tmpl) + 16 * n + 4 * i) as i32);
        }
        let mut s = Vec::new();
        for &u in units {
            let a64 = if acc_s1 { Some(e.acc(b, u, o[1])) } else { None };
            let x = e.opr(b, u, o[1]);
            let y = if acc_s2 { let a = e.acc(b, u, o[2]); b.ins().ireduce(types::I32, a) } else { e.opr(b, u, o[2]) };
            s.push((u, a64, x, y));
        }
        let mut memval = [None; 2];
        if !t.daop_only && dspram && load {
            for &u in units {
                let p = e.dram(b, u, (dw >> 19) & 31, false);
                memval[u as usize] = Some(b.ins().load(types::I32, e.fl, p, 0));
            }
        }
        if let Some(bv) = base {
            if let Some((l2, h2)) = fetched {
                let (mut lo, mut hi) = e.peek(b);
                e.drop_n(b, 1);
                e.push(b, l2, h2);
                if desc { std::mem::swap(&mut lo, &mut hi); }
                if dual { memval = [Some(lo), Some(hi)]; } else { memval[units[0] as usize] = Some(lo); }
            }
            let nv = if (dw >> 18) & 1 != 0 {
                match (dw >> 14) & 3 { 1 => Some(b.ins().iadd_imm(bv, size as i64)), 3 => Some(b.ins().iadd_imm(bv, -(size as i64))), _ => None }
            } else { let ov = e.r(b, au, (dw >> 14) & 0xf); Some(b.ins().iadd(bv, ov)) };
            if let Some(nv) = nv { let nv = e.modwrap(b, au, bv, nv); e.w(b, au, bn, nv); }
        }
        for &(u, a64, x, y) in &s {
            if let Some(v) = a64 {
                let sh = b.ins().band_imm(y, 63);
                let r = if t.sh.0 { b.ins().ishl(v, sh) } else { b.ins().sshr(v, sh) };
                let r = clamp32(b, r);
                e.opw(b, u, o[0], r);
                continue;
            }
            if t.major == 6 {
                let p = e.product(b, x, y);
                if dacc { e.acc_upd(b, u, o[0], dw, p); } else { let r = b.ins().ireduce(types::I32, p); e.opw(b, u, o[0], r); }
                continue;
            }
            let r = match t.major {
                0 | 1 => {
                    let r = alu(b, t.major, x, y);
                    let x6 = b.ins().sextend(types::I64, x);
                    let y6 = b.ins().sextend(types::I64, y);
                    let v = alu(b, t.major, x6, y6);
                    let sat = clamp32(b, v);
                    let tm = e.ct(b, 1);
                    let on = b.ins().band_imm(tm, 0x10);
                    b.ins().select(on, sat, r)
                }
                2..=4 => alu(b, t.major, x, y),
                5 => dshift(b, t.sh.0, t.sh.1, x, y),
                _ => match t.bit { 0 => norm(b, x), 1 => abs(b, x), 2 => b.ins().ineg(x), _ => x },
            };
            if dacc { let v = b.ins().sextend(types::I64, r); e.acc_upd(b, u, o[0], dw, v); } else { e.opw(b, u, o[0], r); }
        }
        if t.daop_only { return; }
        if load {
            for &u in units { if let Some(v) = memval[u as usize] { e.opw(b, u, o[3], v); } }
            return;
        }
        // Store forms transfer o3 after the ALU.
        for (k, &u) in units.iter().enumerate() {
            let v = e.opr(b, u, o[3]);
            if dspram {
                let p = e.dram(b, u, (dw >> 19) & 31, true);
                b.ins().store(e.fl, v, p, 0);
            } else {
                let sl = if desc { 1 - k } else { k } as i64;
                let a = b.ins().iadd_imm(base.unwrap(), 4 * sl);
                // The range was checked above: this store cannot fail.
                let z = i32c(b, 0);
                let never = b.create_block();
                e.store(b, a, 4, v, z, never);
                let here = b.current_block().unwrap();
                b.switch_to_block(never);
                b.ins().trap(cranelift_codegen::ir::TrapCode::unwrap_user(1));
                b.switch_to_block(here);
            }
        }
    }
}
