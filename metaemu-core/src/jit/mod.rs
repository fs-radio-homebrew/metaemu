//! Native code for hot straight-line runs of plain GP ALU instructions
//! (Cranelift). See docs/JIT.md, step 3.
//!
//! Covered exactly (anything else stays with the interpreter): GP `Enc::Alu`
//! majors 0..4 (ADD/SUB/AND/OR/XOR, incl. MOV/MOVT/MB/MT immediate forms),
//! unconditional, no flag update, data-unit destination, operands from
//! D0/D1/A0/A1. Semantics mirror `MetaCpu::exec_alu` for those forms.

use crate::cpu::{RegisterFile, U_A0, U_A1, U_D0, U_D1};
use crate::isa::{Enc, InsnType, Template};

/// Operand of a covered ALU instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Src { Zero, Imm(u32), Reg(u32, u32) }

/// One covered ALU instruction: dst = a (op) b.
#[derive(Clone, Copy, Debug)]
pub struct AluOp { pub major: u32, pub dst: (u32, u32), pub a: Src, pub b: Src }

fn o2r_unit(base: u32, sel: u32) -> u32 {
    match (base, sel) {
        (U_D0, 0) | (U_D1, 0) => U_A1,
        (U_D0, 1) => U_D1, (U_D1, 1) => U_D0,
        (U_D0, 3) | (U_D1, 3) => U_A0,
        _ => u32::MAX, // RD (2) or other: not covered
    }
}

fn sext16(v: u32) -> u32 { v as u16 as i16 as i32 as u32 }

/// Decode `w` into an [`AluOp`] if it is one of the covered forms.
pub fn alu_op(w: u32, tp: &Template) -> Option<AluOp> {
    if tp.ty != InsnType::Gp || tp.enc != Enc::Alu || tp.cond || tp.args & 1 != 0 { return None; }
    let major = tp.opc >> 28;
    if major > 4 { return None; }
    let imm = (w >> 25) & 1 != 0;
    let cond = (w >> 26) & 1 != 0;
    let setf = (w >> 27) & 1 != 0;
    if cond || setf { return None; }
    let o2r = w & 1 != 0;
    let base = if (w >> 24) & 1 != 0 { U_D1 } else { U_D0 };
    let o1z = matches!(major, 0 | 1) && (w >> 2) & 1 != 0;
    let dn = (w >> 19) & 31;
    let s1n = (w >> 14) & 31;
    let s2n = (w >> 9) & 31;
    let (a, b);
    if imm {
        let mut v = (w >> 3) & 0xffff;
        if (w >> 1) & 1 != 0 { v = sext16(v); }
        let top = w & 1 != 0;
        if top { v <<= 16; }
        if matches!(major, 2 | 3 | 4) && (w >> 2) & 1 != 0 { v |= if top { 0x0000_ffff } else { 0xffff_0000 }; }
        a = if o1z { Src::Zero } else { Src::Reg(base, dn) };
        b = Src::Imm(v);
    } else {
        a = if o1z { Src::Zero } else { Src::Reg(base, s1n) };
        b = if o2r {
            let u = o2r_unit(base, s2n >> 3);
            if u == u32::MAX { return None; }
            Src::Reg(u, s2n & 7)
        } else { Src::Reg(base, s2n) };
    }
    Some(AluOp { major, dst: (base, dn), a, b })
}

#[cfg(feature = "jit")]
mod native {
    use super::*;
    use cranelift_codegen::ir::{types, AbiParam, InstBuilder, MemFlagsData, Value};
    use cranelift_codegen::settings::{self, Configurable};
    use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
    use cranelift_jit::{JITBuilder, JITModule};
    use cranelift_module::{Linkage, Module};

    pub type TraceFn = unsafe extern "C" fn(*mut RegisterFile);

    fn reg_off(unit: u32, n: u32) -> i32 {
        let base = match unit {
            U_D0 => std::mem::offset_of!(RegisterFile, d0),
            U_D1 => std::mem::offset_of!(RegisterFile, d1),
            U_A0 => std::mem::offset_of!(RegisterFile, a0),
            _ => std::mem::offset_of!(RegisterFile, a1),
        };
        (base + 4 * (n & 31) as usize) as i32
    }

    pub struct Compiler { module: JITModule, ctx: cranelift_codegen::Context, fctx: FunctionBuilderContext, n: u64 }

    impl Compiler {
        pub fn new() -> Option<Self> {
            let mut fb = settings::builder();
            fb.set("opt_level", "speed").ok()?;
            let isa = cranelift_native::builder().ok()?.finish(settings::Flags::new(fb)).ok()?;
            let module = JITModule::new(JITBuilder::with_isa(isa, cranelift_module::default_libcall_names()));
            let ctx = module.make_context();
            Some(Self { module, ctx, fctx: FunctionBuilderContext::new(), n: 0 })
        }

        /// Compile a straight-line run of ALU ops into one native function.
        pub fn compile(&mut self, ops: &[AluOp]) -> Option<TraceFn> {
            let ptr = self.module.target_config().pointer_type();
            self.ctx.func.signature.params.clear();
            self.ctx.func.signature.params.push(AbiParam::new(ptr));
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
                let fl = MemFlagsData::trusted();
                // Register values are re-loaded per op (later ops see earlier
                // writes); Cranelift's GVN/alias analysis removes the rest.
                let mut src = |b: &mut FunctionBuilder, s: Src| -> Value {
                    match s {
                        Src::Zero => b.ins().iconst(types::I32, 0),
                        Src::Imm(v) => b.ins().iconst(types::I32, v as i32 as i64),
                        Src::Reg(u, n) => b.ins().load(types::I32, fl, regs, reg_off(u, n)),
                    }
                };
                for op in ops {
                    let a = src(&mut b, op.a);
                    let c = src(&mut b, op.b);
                    let r = match op.major {
                        0 => b.ins().iadd(a, c),
                        1 => b.ins().isub(a, c),
                        2 => b.ins().band(a, c),
                        3 => b.ins().bor(a, c),
                        _ => b.ins().bxor(a, c),
                    };
                    b.ins().store(fl, r, regs, reg_off(op.dst.0, op.dst.1));
                }
                b.ins().return_(&[]);
                b.finalize(fcfg);
            }
            let ok = self.module.define_function(id, &mut self.ctx).is_ok();
            self.module.clear_context(&mut self.ctx);
            if !ok { return None; }
            self.module.finalize_definitions().ok()?;
            let code = self.module.get_finalized_function(id);
            Some(unsafe { std::mem::transmute::<*const u8, TraceFn>(code) })
        }
    }
}
#[cfg(feature = "jit")]
pub use native::{Compiler, TraceFn};

/// A compiled trace starting at `pc`: `n` instructions, `cycles` total.
#[derive(Clone, Copy)]
pub struct Trace {
    pub pc: u32,
    pub n: u32,
    pub cycles: u32,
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
