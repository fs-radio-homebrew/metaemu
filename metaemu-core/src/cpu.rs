//! Imagination META (metag) CPU core.
//!
//! Decoding uses the binutils opcode table (`isa::OPTAB`, first match wins, the
//! same rule as objdump). Operand field layouts follow binutils `metag-dis.c`.
//! Only general-purpose (non-DSP/FPU) instructions are executed; anything not
//! implemented stops the CPU with `StopReason::InvalidInstruction` instead of
//! being silently skipped.
//!
//! Conventions taken from the ISA tables (not guessed):
//! - condition field = bits 1..4 for every conditional template;
//! - `CS`==`LO`, `CC`==`HS`: after a subtract C is the *borrow* flag;
//! - short unit field (2 bits): 0=A1 1=D0 2=D1 3=A0;
//! - register 16 of A0/A1 in ADDR ops is CPC0/CPC1 (current PC).
//! Assumptions still to be verified against real behaviour are marked `ASSUME`.

use crate::isa::{DecodeCache, Enc, InsnType, Template};
use crate::memory::{MemError, Memory};
use std::sync::{Arc, Mutex};
use anyhow::Result;
use log::{debug, trace, warn};
use std::collections::{HashMap, HashSet};


/// Cached METAEMU_* environment lookups (the per-instruction paths used to
/// call std::env::var on every step).
macro_rules! env_on { ($n:literal) => {{
    static F: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *F.get_or_init(|| std::env::var_os($n).is_some())
}} }
macro_rules! env_val { ($n:literal) => {{
    static V: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    V.get_or_init(|| std::env::var($n).ok()).as_ref()
}} }

#[path = "hle.rs"]
mod hle;
#[path = "cdmcu.rs"]
mod cdmcu;
#[cfg(all(test, feature = "jit"))]
#[path = "jit_test.rs"]
mod jit_test;

pub const NUM_HW_THREADS: usize = 4;


/// METAEMU_CYC_STATS=1: core cycles charged per encoding (interpreted path)
/// and per native trace, printed every 100 M instructions.
pub(crate) fn cyc_note(key: &'static str, insns: u64, cycles: u64, ic: u64) {
    use std::sync::Mutex;
    static M: Mutex<Option<(HashMap<&'static str, (u64, u64)>, u64)>> = Mutex::new(None);
    let mut g = M.lock().unwrap();
    let (h, next) = g.get_or_insert_with(|| (HashMap::new(), 100_000_000));
    let e = h.entry(key).or_insert((0, 0)); e.0 += insns; e.1 += cycles;
    if ic >= *next {
        *next = ic + 100_000_000;
        let (ti, tc): (u64, u64) = h.values().fold((0, 0), |a, v| (a.0 + v.0, a.1 + v.1));
        let mut v: Vec<_> = h.iter().map(|(k, v)| (*k, *v)).collect();
        v.sort_by(|a, b| b.1 .1.cmp(&a.1 .1));
        eprintln!("\n[CYC] insn={} total insns={} cycles={} cpi={:.2}", ic, ti, tc, tc as f64 / ti.max(1) as f64);
        for (k, (i, cy)) in v.iter().take(14) { eprintln!("[CYC]   {:<12} insns={:>11} cycles={:>11} ({:.1}%) cpi={:.2}", k, i, cy, *cy as f64 * 100.0 / tc.max(1) as f64, *cy as f64 / (*i).max(1) as f64); }
        h.clear();
    }
}
/// Slot of `pc` in the trace cache (256 K entries, direct-mapped: one word per
/// slot over 1 MB of code, higher address bits folded in).
const JIT_SLOTS: usize = 1 << 18;
#[inline]
fn jit_idx(pc: u32) -> usize { ((pc >> 2) ^ ((pc >> 20).wrapping_mul(0x9E37_79B1) >> 14)) as usize & (JIT_SLOTS - 1) }

/// Native DSP translation allowed: H11 model with none of the diagnostic
/// options that alter it.
pub(crate) fn jit_dsp_ok() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| tmpl_h11() && !trace_tmpl()
        && !["METAEMU_JIT_NO_DSP", "METAEMU_TMPL_NORD", "METAEMU_TMPL_SWAPDIR", "METAEMU_TMPL_NOSWAP", "METAEMU_TMPL_NOSWAPLD",
             "METAEMU_TMPL_NOSWAPST", "METAEMU_TMPL_NOHI", "METAEMU_TMPL_NOFRAC", "METAEMU_TMPL_ACC16", "METAEMU_NO_DRMOD",
             "METAEMU_NO_ACSHIFT", "METAEMU_TMPL_DEF_STATS"].iter().any(|v| std::env::var_os(v).is_some())
        && std::env::var("METAEMU_TMPL_IDX").map_or(true, |v| v != "pre"))
}

/// How the trace builder runs an instruction without native translation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum JitClass {
    /// Interpreter call inside the trace (registers and DSP state only).
    Call,
    /// Same, last instruction of the trace (TXMASKI swaps, loop registers).
    Tail,
    /// Interpreter call if the memory range is plain RAM.
    CallMem,
    /// Alone, right after a step prologue.
    Sync,
}
fn jit_class(w: u32, tp: &Template) -> JitClass {
    use JitClass::*;
    if tp.ty != InsnType::Gp && !matches!(tp.enc, Enc::Dalu | Enc::Dtemplate) { return Sync; }
    if matches!(tp.name, "RTH" | "RTI" | "LOCK0" | "LOCK1" | "LOCK2") { return Sync; }
    let (cond, ca, imm) = ((w >> 26) & 1 != 0, (w >> 5) & 1 != 0, (w >> 25) & 1 != 0);
    let (f19, f14, f9) = ((w >> 19) & 31, (w >> 14) & 31, (w >> 9) & 31);
    let data = |u: u32| matches!(u, U_D0 | U_D1 | U_A0 | U_A1);
    let is_a = |u: u32| matches!(u, U_A0 | U_A1);
    // A?.16 reads as the PC, which is only exact at the start of a trace.
    let pc_alias = |u: u32, n: u32| is_a(u) && n == 16;
    let ct_ok = |n: u32| !crate::jit::ext::ct_special(n) && !crate::jit::ext::ct_loop(n);
    match tp.enc {
        Enc::Dtemplate => Call,
        Enc::Dalu => if cond && !imm { Sync } else { Call },
        Enc::Bitop | Enc::MinMax | Enc::Cmp | Enc::Mdrd => Call,
        Enc::Shift => if cond && ca && !data((w >> 1) & 0xf) { Sync } else { Call },
        Enc::Alu => {
            let du = if !cond { U_D0 } else if imm || tp.opc >> 28 == 6 { if ca { (w >> 1) & 0xf } else { U_D0 } } else { (w >> 5) & 0xf };
            if !data(du) || (tp.opc >> 28 == 8 && (f14 == 16 || f9 == 16 || f19 == 16)) { Sync } else { Call }
        }
        Enc::MovPort => {
            if (w >> 24) & 0xf != 2 && !data((w >> 5) & 0xf) { Sync } else { Call }
        }
        Enc::MovU2U => {
            if w & 1 != 0 && (w >> 9) & 1 == 0 { return Sync; }
            let (du, su) = ((w >> 5) & 0xf, (w >> 10) & 0xf);
            let src = (data(su) && !pc_alias(su, f19)) || su == U_RD || (su == U_CT && ct_ok(f19)) || (su == U_TR && matches!(f19 & 7, 1 | 3));
            if !src || w == 0xa340_04a0 { return Sync; }
            if data(du) || du == U_TT || (du == U_CT && ct_ok(f14)) { Call }
            else if du == U_CT && crate::jit::ext::ct_loop(f14) { Tail } else { Sync }
        }
        Enc::MovCt => if ct_ok(f19) { Call } else if crate::jit::ext::ct_loop(f19) { Tail } else { Sync },
        // Control-register swaps (TXMASKI critical sections): last op of the
        // trace, so a mask change is seen by the next prologue.
        Enc::Swap => {
            let (su, du) = ((w >> 10) & 0xf, (w >> 5) & 0xf);
            let ok = |u: u32, n: u32| (data(u) && !pc_alias(u, n)) || u == U_TR;
            if (su == U_TR || du == U_TR) && ok(su, f19) && ok(du, f14) { Tail } else { Sync }
        }
        Enc::GetSet => {
            let (ru, bu) = ((w >> 1) & 0xf, short_unit(w >> 5));
            if !(data(ru) || ru == U_RD) || pc_alias(ru, f19) || pc_alias(bu, f14) || (!imm && pc_alias(bu, f9)) { Sync } else { CallMem }
        }
        Enc::GetSetExt => if pc_alias(short_unit(w >> 3), f19) { Sync } else { CallMem },
        Enc::MgetMset => if pc_alias(short_unit(w >> 5), f14) || (is_a(short_unit(w >> 3)) && f19 + 7 >= 16) { Sync } else { CallMem },
        Enc::CondSet => {
            let su = (w >> 10) & 0xf;
            if !(data(su) || su == U_RD) || pc_alias(su, f19) || pc_alias(short_unit(w >> 5), f14) { Sync } else { CallMem }
        }
        Enc::Xfr => if [f19, f14, f9, (w >> 4) & 31].contains(&16) { Sync } else { CallMem },
        _ => Sync,
    }
}

/// DSP RAM word access (64 KB per unit, byte-addressed, wraps): fast path for
/// an in-range aligned-or-not word, byte loop only at the wrap point.
#[inline]
fn dram_rd(ram: &[u8], a: u32) -> u32 {
    let n = ram.len();
    let a = a as usize % n.max(1);
    if a + 4 <= n { u32::from_le_bytes([ram[a], ram[a + 1], ram[a + 2], ram[a + 3]]) }
    else { (0..4usize).fold(0, |v, k| v | (ram[(a + k) % n] as u32) << (8 * k)) }
}
#[inline]
fn dram_wr(ram: &mut [u8], a: u32, v: u32) {
    let n = ram.len();
    let a = a as usize % n.max(1);
    if a + 4 <= n { ram[a..a + 4].copy_from_slice(&v.to_le_bytes()); }
    else { for k in 0..4usize { ram[(a + k) % n] = (v >> (8 * k)) as u8; } }
}
/// Template definition handled by `tmpl_mac_fast`: MUL (major 6) writing an
/// accumulator (DSP_ARGS_ACC dest + bits 0x84), a load through the read
/// pipeline from a register-addressed buffer (not DSP RAM), with no option
/// that changes the generic path (H11 defaults only).
pub(crate) fn tmpl_mac_shape(dw: u32, dtp: &Template) -> bool {
    if env_on!("METAEMU_TMPL_NO_FAST") || env_on!("METAEMU_TMPL_NORD") || env_on!("METAEMU_TMPL_SWAPDIR")
        || env_on!("METAEMU_TMPL_NOSWAP") || env_on!("METAEMU_TMPL_NOSWAPLD") || env_on!("METAEMU_TMPL_NOHI")
        || env_on!("METAEMU_TMPL_NOFRAC") || env_on!("METAEMU_TMPL_ACC16") || env_on!("METAEMU_NO_DRMOD")
        || trace_tmpl() || std::env::var("METAEMU_TMPL_IDX").map(|v| v == "pre").unwrap_or(false) { return false; }
    let dacc = dtp.args & 0x10 != 0 && (dw & 0x84) != 0;
    dtp.opc >> 28 == 6 && dacc && (dw >> 13) & 1 != 0 && (dw >> 17) & 3 != 3
}

/// DSP read pipeline (RD) of a thread: fixed ring of (lo, hi) pairs at a
/// fixed layout so JIT code can pop/push it in line. Capacity 64; a push on a
/// full ring drops the oldest entry (warned once).
#[repr(C)]
#[derive(Debug, Clone)]
pub struct RdFifo { pub head: u32, pub len: u32, pub buf: [[u32; 2]; RD_CAP] }
pub const RD_CAP: usize = 64;
impl Default for RdFifo { fn default() -> Self { Self { head: 0, len: 0, buf: [[0; 2]; RD_CAP] } } }
/// Interior mutability as the former RefCell (register reads pop through
/// `&self`); repr(transparent) keeps RdFifo's layout at the field offset.
#[repr(transparent)]
#[derive(Default)]
pub struct RdCell(std::cell::UnsafeCell<RdFifo>);
impl Clone for RdCell { fn clone(&self) -> Self { RdCell(std::cell::UnsafeCell::new(self.borrow().clone())) } }
impl std::fmt::Debug for RdCell { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { self.borrow().fmt(f) } }
impl RdCell {
    // Single-threaded emulator state; no reference is held across calls.
    #[inline] #[allow(clippy::mut_from_ref)] pub fn borrow_mut(&self) -> &mut RdFifo { unsafe { &mut *self.0.get() } }
    #[inline] pub fn borrow(&self) -> &RdFifo { unsafe { &*self.0.get() } }
}
impl RdFifo {
    #[inline] pub fn len(&self) -> usize { self.len as usize }
    #[inline] pub fn pop_front(&mut self) -> Option<(u32, u32)> {
        if self.len == 0 { return None; }
        let e = self.buf[self.head as usize];
        self.head = (self.head + 1) % RD_CAP as u32; self.len -= 1;
        Some((e[0], e[1]))
    }
    #[inline] pub fn push_back(&mut self, (lo, hi): (u32, u32)) {
        if self.len as usize == RD_CAP {
            static W: std::sync::Once = std::sync::Once::new();
            W.call_once(|| eprintln!("[RD] read pipeline overflow ({} entries): oldest dropped", RD_CAP));
            self.head = (self.head + 1) % RD_CAP as u32; self.len -= 1;
        }
        let i = (self.head + self.len) as usize % RD_CAP;
        self.buf[i] = [lo, hi]; self.len += 1;
    }
}

/// Zeroed DSP RAM allocated directly on the heap (no 128 KB stack temporary).
fn new_dsp_ram() -> Box<[[u8; 0x1_0000]; 2]> {
    let b = vec![0u8; 0x2_0000].into_boxed_slice();
    // SAFETY: same size and alignment (u8) as [[u8; 0x10000]; 2].
    unsafe { Box::from_raw(Box::into_raw(b) as *mut [[u8; 0x1_0000]; 2]) }
}

const TRACE_LEN: usize = 4096;
thread_local! { static JIT_WHY: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
/// Fixed-size ring of the last executed (thread, pc, insn), oldest first.
/// Zeroed ROM area used as the ITC route word ([ROUTE+16] == 0).
const ITC_ROUTE: u32 = 0x8000_F000;

pub struct TraceRing { buf: Box<[(u8, u32, u32)]>, head: usize, len: usize }
impl Default for TraceRing {
    fn default() -> Self { Self { buf: vec![(0, 0, 0); TRACE_LEN].into_boxed_slice(), head: 0, len: 0 } }
}
impl Clone for TraceRing {
    fn clone(&self) -> Self { Self { buf: self.buf.clone(), head: self.head, len: self.len } }
}
impl TraceRing {
    #[inline]
    pub fn push(&mut self, e: (u8, u32, u32)) {
        self.buf[self.head] = e;
        self.head = (self.head + 1) & (TRACE_LEN - 1);
        if self.len < TRACE_LEN { self.len += 1; }
    }
    pub fn len(&self) -> usize { self.len }
    pub fn is_empty(&self) -> bool { self.len == 0 }
    /// Entries oldest -> newest.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &(u8, u32, u32)> + '_ {
        let start = (self.head + TRACE_LEN - self.len) & (TRACE_LEN - 1);
        (0..self.len).map(move |i| &self.buf[(start + i) & (TRACE_LEN - 1)])
    }
}

// Unit numbers (enum metag_unit)
pub const U_CT: u32 = 0;
pub const U_D0: u32 = 1;
pub const U_D1: u32 = 2;
pub const U_A0: u32 = 3;
pub const U_A1: u32 = 4;
pub const U_PC: u32 = 5;
pub const U_RD: u32 = 6;
pub const U_TR: u32 = 7;
pub const U_TT: u32 = 8;
pub const U_FX: u32 = 9;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Flags { pub z: bool, pub n: bool, pub c: bool, pub v: bool }

/// Per hardware-thread register file.
#[derive(Debug, Clone)]
pub struct RegisterFile {
    pub d0: [u32; 32],
    pub d1: [u32; 32],
    pub a0: [u32; 32],
    pub a1: [u32; 32],
    pub ct: [u32; 32],
    pub tr: [u32; 8],
    pub pc: u32,
    /// PC of the other execution level (background <-> interrupt).
    pub pcx: u32,
    /// TXSTATUS.ISTAT: thread is at interrupt level.
    pub istat: bool,
    /// Pending kick counts (background TXSTAT / interrupt TXSTATI).
    pub kicks: u32,
    pub kicks_i: u32,
    /// Blocked on a TXSTAT/TXSTATI read (waiting for a trigger).
    pub waiting: bool,
    /// The blocking read is on TXSTATI (interrupt level) rather than TXSTAT.
    pub wait_i: bool,
    /// Read pipeline: `GETx RA,[addr]` (unit RD as destination) issues a load
    /// whose (lo, hi) result is queued; each read of RD pops the oldest one
    /// (e.g. `SETB [D1.5++],RD`, 0x80010488 in the stage3 LZO copy loop).
    pub rd_fifo: RdCell,
    /// DSP template definitions T0..TF: four 5-bit register codes each
    /// (bits 19/14/9/4 of the D insn; codes >15 select DSPRAM buffer
    /// operands per binutils metag_dsp_tmpl_regtab). Execution of the
    /// template side of DLT insns is not modelled yet (DspSkip covers
    /// the kernels that use it), but the definitions are stored so the
    /// state is faithful when template execution lands.
    pub tmpl: [[u32; 4]; 16],
    /// H11: template definitions recorded by DaOpPaMe 't' ALU insns
    /// (`DT/DLT.. [mem],Tn`): defining word + its template.
    /// Template part (null pointer = none); the word is in `tdef_w`.
    pub tdef_t: [Option<&'static Template>; 16],
    /// DSP RAM pointer registers per data unit (index: D0=0, D1=1;
    /// regs 0..15 = AR.0 AR.1 AW.0 AW.1 BR.0 BR.1 BW.0 BW.1 ARI.0
    /// ARI.1 AWI.0 AWI.1 BRI.0 BRI.1 BWI.0 BWI.1, binutils dsp_regtab).
    pub dsp_ram_regs: [[u32; 16]; 2],
    /// DSP accumulators AC0.0..3 / AC1.0..3 (64-bit parts; register reads
    /// take the low 32 bits — ASSUME: AC parts are full 64-bit accumulators
    /// as in the Meta DSP, truncated on transfer to GP registers).
    pub acc: [[i64; 4]; 2],
    /// DSP local RAM windows per data unit (separate from GP memory;
    /// addressed by the DSPRAM buffer operands AW/AR/BW/BR + index).
    /// DSP RAM, 64 KB per unit, on the heap (a 128 KB inline array per thread
    /// overflowed the 1 MB Windows main-thread stack). JIT code loads this Box
    /// pointer from its fixed field offset.
    pub dsp_ram: Box<[[u8; 0x1_0000]; 2]>,
    /// Per template slot: the definition matches the MAC fast path (see
    /// `MetaCpu::tmpl_mac_fast`).
    pub tdef_mac: [bool; 16],
    /// Definition word per slot (raw copy of tdef for the JIT guard).
    pub tdef_w: [u32; 16],
}

impl Default for RegisterFile {
    fn default() -> Self {
        Self { d0: [0; 32], d1: [0; 32], a0: [0; 32], a1: [0; 32], ct: [0; 32], tr: [0; 8], pc: 0, pcx: 0, istat: false, kicks: 0, kicks_i: 0, waiting: false, wait_i: false, rd_fifo: RdCell::default(), tmpl: [[0; 4]; 16], tdef_t: [None; 16], dsp_ram_regs: [[0; 16]; 2], acc: [[0; 4]; 2], dsp_ram: new_dsp_ram(), tdef_mac: [false; 16], tdef_w: [0; 16] }
    }
}

impl RegisterFile {
    pub fn new() -> Self { Self::default() }
    pub fn tdef(&self, n: usize) -> Option<(u32, &'static Template)> { self.tdef_t[n].map(|t| (self.tdef_w[n], t)) }
    pub fn sp(&self) -> u32 { self.a0[0] }   // A0StP
    pub fn fp(&self) -> u32 { self.a0[1] }   // A0FrP
    pub fn gbp(&self) -> u32 { self.a1[0] }  // A1GbP
    pub fn rtp(&self) -> u32 { self.d1[4] }  // D1RtP
    pub fn txenable(&self) -> u32 { self.ct[0] }
    pub fn txmaski(&self) -> u32 { self.tr[3] }
    /// Condition flags are the low bits of TXSTATUS (CT.2): C=1 V=2 N=4 Z=8.
    pub fn flags(&self) -> Flags {
        let s = self.ct[2];
        Flags { c: s & 1 != 0, v: s & 2 != 0, n: s & 4 != 0, z: s & 8 != 0 }
    }
    pub fn set_flags(&mut self, f: Flags) {
        self.ct[2] = (self.ct[2] & !0xf) | f.c as u32 | (f.v as u32) << 1 | (f.n as u32) << 2 | (f.z as u32) << 3;
    }
}

#[derive(Debug, Clone, Default)]
pub struct ThreadContext {
    pub regs: RegisterFile,
    pub running: bool,
    pub halted: bool,
    /// Saved D1.5 (state register) during ISR entry for register banking
    pub isr_saved_d1_5: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootStage {
    Init, Page0Stub, BlockChain, Stage2Load, ImageBReloc, BootScript, Stage3Load,
    LZODecompress, CoreLoadScript, CRT0, Running, Halted,
}

#[derive(Debug, Clone)]
pub struct Breakpoint { pub address: u32, pub enabled: bool, pub hit_count: u64 }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    None,
    Breakpoint,
    SingleStep,
    Halt,
    Exception(ExceptionKind),
    InvalidInstruction(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionKind { IllegalInstruction, MemoryFault, DivideByZero, Debug }

/// Why the last instruction could not be executed (for diagnostics).
#[derive(Debug, Clone, Default)]
pub struct Fault { pub pc: u32, pub insn: u32, pub what: String }

/// ROM API slots 0x004..0x09C: libgcc soft-float helpers, in the alphabetical
/// order of their names (docs/ROM_API_SLOTS.md). `a` = D1Ar1, D0Ar2, D1Ar3,
/// D0Ar4: a double is (high word in D1, low word in D0), a float takes one
/// register. Returns (D0Re0, D1Re0 when the result is a double).
fn rom_soft_float(slot: u32, a: [u32; 4]) -> Option<(u32, Option<u32>)> {
    let (x, y) = (f64::from_bits((a[0] as u64) << 32 | a[1] as u64), f64::from_bits((a[2] as u64) << 32 | a[3] as u64));
    let (f, g) = (f32::from_bits(a[0]), f32::from_bits(a[1]));
    let d = |v: f64| { let v = v.to_bits(); Some((v as u32, Some((v >> 32) as u32))) };
    let s = |v: f32| Some((v.to_bits(), None));
    let i = |v: i32| Some((v as u32, None));
    // Comparison result; an unordered pair gives -1 for ge/gt, 1 for the others.
    let cmp = |o: Option<std::cmp::Ordering>, nan: i32| i(o.map_or(nan, |o| o as i32));
    match slot {
        0x004 => d(x + y), 0x008 => s(f + g),
        0x018 => d(x / y), 0x01c => s(f / g),
        0x024 | 0x028 => cmp(x.partial_cmp(&y), -1),                 // ge gt
        0x020 | 0x02c | 0x030 | 0x034 => cmp(x.partial_cmp(&y), 1),  // eq le lt ne
        0x03c | 0x040 => cmp(f.partial_cmp(&g), -1),
        0x038 | 0x044 | 0x048 | 0x04c => cmp(f.partial_cmp(&g), 1),
        0x050 => d(f as f64),
        0x058 => i(x as i32), 0x060 => i(f as i32),
        0x068 => i(x as u32 as i32), 0x070 => i(f as u32 as i32),
        0x07c => d(a[0] as i32 as f64), 0x080 => s(a[0] as i32 as f32),
        0x084 => d(x * y), 0x088 => s(f * g),
        0x08c => d(-x), 0x090 => s(-f),
        0x094 => d(x - y), 0x098 => s(f - g),
        0x09c => s(x as f32),
        _ => None,
    }
}

#[cfg(test)]
mod rom_soft_float_tests {
    use super::rom_soft_float as rf;
    fn dd(x: f64, y: f64) -> [u32; 4] { let (x, y) = (x.to_bits(), y.to_bits()); [(x >> 32) as u32, x as u32, (y >> 32) as u32, y as u32] }
    fn rd(r: Option<(u32, Option<u32>)>) -> f64 { let (l, h) = r.unwrap(); f64::from_bits((h.unwrap() as u64) << 32 | l as u64) }
    #[test]
    fn doubles() {
        assert_eq!(rd(rf(0x94, dd(1.5, 4.0))), -2.5);
        assert_eq!(rd(rf(0x7c, [-3i32 as u32, 0, 0, 0])), -3.0);
        assert_eq!(rf(0x58, dd(-2.9, 0.0)).unwrap().0 as i32, -2);
        assert_eq!(rf(0x28, dd(1e300, 0.0)).unwrap().0 as i32, 1);
        assert_eq!(rf(0x24, dd(f64::NAN, 0.0)).unwrap().0 as i32, -1);
        assert_eq!(rf(0x30, dd(f64::NAN, 0.0)).unwrap().0 as i32, 1);
    }
    #[test]
    fn floats() {
        let ff = |a: f32, b: f32| [a.to_bits(), b.to_bits(), 0, 0];
        assert_eq!(f32::from_bits(rf(0x98, ff(1.0, 0.5)).unwrap().0), 0.5);
        assert_eq!(rf(0x48, ff(-1.0, 0.0)).unwrap().0 as i32, -1);
        assert_eq!(rf(0x60, ff(-7.9, 0.0)).unwrap().0 as i32, -7);
        assert_eq!(rf(0x98, ff(1.0, 0.5)).unwrap().1, None); // D1Re0 untouched
    }
}

/// A METAEMU_CALLWATCH entry that has not returned yet.
#[derive(Debug, Clone)]
pub struct PendingCall { pub thread: u8, pub func: u32, pub ret: u32, pub sp: u32, pub args: [u32; 5], pub insn: u64 }

/// Per-address statistics collected by METAEMU_PROBE.
#[derive(Debug, Clone, Default)]
pub struct ProbeStat {
    pub reads: u64,
    pub writes: u64,
    pub last_val: u32,
    pub first_pc: u32,
    pub first_insn: u64,
    pub last_pc: u32,
}

pub struct MetaCpu {
    pub threads: [ThreadContext; NUM_HW_THREADS],
    pub active_thread: u8,
    pub memory: Memory,
    pub irq_controller: Arc<Mutex<crate::peripherals::SystemIrqController>>,
    /// Lock-free IRQ controller summary (avoids a mutex per instruction).
    irq_status: Arc<std::sync::atomic::AtomicU8>,
    /// Shared handle to the FSB channel/message engine (for device injection).
    pub fsb: Option<Arc<Mutex<crate::peripherals::FsbEngine>>>,
    pub cycle_count: u64,
    pub instruction_count: u64,
    pub breakpoints: HashMap<u32, Breakpoint>,
    pub single_step: bool,
    pub stop_reason: StopReason,
    pub boot_stage: BootStage,
    pub boot_log: Vec<String>,
    /// Instructions executed per thread before switching (round robin).
    pub timeslice: u32,
    slice_left: u32,
    decode: DecodeCache,
    pub last_fault: Option<Fault>,
    /// Unmodelled MMIO addresses already reported once.
    pub mmio_seen: HashSet<u32>,
    /// METAEMU_PROBE=1: statistics of accesses to unmodelled I/O addresses.
    pub probe: Option<std::collections::BTreeMap<u32, ProbeStat>>,
    /// Ring buffer of the last executed (thread, pc, insn) for post-mortem.
    pub trace: TraceRing,
    /// Record executed instructions in `trace` (crash dumps of the CLI). The
    /// UI turns it off unless METAEMU_TRACE_RING is set; METAEMU_NO_TRACE_RING
    /// turns it off everywhere.
    pub trace_enabled: bool,
    /// Block runner (METAEMU_JIT=1) and its counters (fast insns).
    jit_on: bool,
    /// Native traces (Cranelift) inside the block runner; METAEMU_NO_JIT_NATIVE=1 off.
    jit_native: bool,
    #[cfg(feature = "jit")]
    jit_comp: Option<crate::jit::Compiler>,
    jit_traces: Vec<Option<Box<crate::jit::Trace>>>,
    /// Compact (pc, gen, epoch) of each jit_traces slot (pc = 1: empty), so
    /// the per-call hit test touches 12 bytes instead of a ~200-byte Trace.
    jit_keys: Vec<(u32, u32, u32)>,
    jit_hot: Vec<u16>,
    /// (pc, page gen, epoch) where building a trace failed: skip until changed.
    jit_fail: Vec<(u32, u32, u32)>,
    /// Set by `jit_exec` when an interpreted instruction inside a trace
    /// redirected the PC (target) or failed (error message).
    jit_redirect: Option<u32>,
    /// `jit_sync` may run: the step prologue has just been executed.
    jit_sync_ok: bool,
    /// Generated code may store to the RAM windows in line (no watchpoint,
    /// write log or LED watch); address of `memory.code_gen` for it.
    pub(crate) jit_st_inline: u32,
    pub(crate) jit_gen_ptr: usize,
    /// Changes whenever a resolved trace successor may have become invalid
    /// (trace installed / dropped, PC filter or HLE map changed).
    jit_stamp: u64,
    /// Known ends of TXL hardware loops: traces are always cut there.
    jit_loop_ends: HashSet<u32>,
    jit_err: Option<String>,
    jit_pending_err: Option<String>,
    /// Instruction words of each compiled trace (revalidation after a page
    /// write: same words = still valid, no recompile).
    jit_words: Vec<Vec<u32>>,
    /// Hits before a PC's trace is compiled (METAEMU_JIT_HOT, default 1000).
    jit_hot_min: u16,
    /// Instruction count of the last METAEMU_KEYS event (no native code before).
    keys_until: u64,
    /// METAEMU_KEYS schedule present (handled in the prologue, both paths).
    keys_on: bool,
    pub jit_stats: (u64, u64, u64, u64),
    /// Main RAM window for in-line JIT loads (refreshed when code_epoch moves).
    pub(crate) jit_ram_base: u32,
    pub(crate) jit_ram_len: u32,
    pub(crate) jit_ram_ptr: usize,
    pub(crate) jit_ram_base2: u32,
    pub(crate) jit_ram_len2: u32,
    pub(crate) jit_ram_ptr2: usize,
    pub(crate) jit_ram_base3: u32,
    pub(crate) jit_ram_len3: u32,
    pub(crate) jit_ram_ptr3: usize,
    jit_ram_epoch: u32,
    /// Core cycles charged per hardware thread (per-thread load).
    pub thread_cycles: [u64; NUM_HW_THREADS],
    jit_chain_stop: bool,
    pub jit_chain_links: u64,
    /// Decoded-instruction cache: (pc, insn, template, page gen, epoch),
    /// direct-mapped on pc. Valid while the page's write generation and the
    /// memory map epoch are unchanged (METAEMU_NO_ICACHE disables).
    icache: Vec<(u32, u32, Option<&'static Template>, u32, u32)>,
    icache_on: bool,
    /// Instructions between external IRQ deliveries (METAEMU_IRQ_BATCH).
    irq_batch: u64,
    /// Some per-step debug option (PCSAMPLE, CALLWATCH, KEYS, DUMP_AT,
    /// TRACE_REGS/FROM/INSN, KDUMP) is set: read once, so a plain run skips
    /// those blocks instead of probing their OnceLocks every instruction.
    dbg_any: bool,
    /// Write watchpoints [start, end) (METAEMU_WATCH=addr[:len],...): logged with PC.
    pub watch: Vec<(u32, u32)>,
    /// Per-PC execution counts (enabled with METAEMU_PROFILE=1).
    pub profile: Option<HashMap<(u8, u32), u64>>,

    pub mmio_regs: HashMap<u32, u32>,
    /// Simulated microseconds skipped while all threads were idle.
    pub idle_us: u64,
    /// Cycles to charge to TXTIMER for the NEXT step (cycle-accurate CPI model:
    /// set from the previously executed instruction's class cost).
    pending_cycles: u32,
    /// Next look for the keypad driver's encoder block (emulated us).
    enc_scan_us: u64,
    /// Core clock in MHz (cycles per TXTIMER microsecond); META122 @ 166 MHz
    /// (sdk/docs/PLATFORM.md). Override with METAEMU_CPU_MHZ.
    pub cpu_mhz: u32,
    /// Cycles not yet converted into whole TXTIMER microseconds.
    cycle_frac: u32,
    idle_skip_pause: u32,
    irq_selftest_done: bool,
    /// BOOT_TRACE LZO-completion detector state.
    lzo_seen: bool,
    lzo_done: bool,
    lzo_last: u64,
    /// BOOT_TRACE known-function entry logger state.
    bootfn_last_name: Option<String>,
    bootfn_last: u64,
    /// (pc, vector) of ROM calls, for ROM-vector tracing (METAEMU_ROM_TRACE=1).
    pub rom_trace: Vec<(u32, u32)>,
    /// Stop before executing a ROM vector (METAEMU_STOP_ROM=vec hex).
    pub stop_rom: Option<u32>,
    /// Write log for a PC (METAEMU_TRACE_PC=hex): "pc: addr <- value".
    pub pc_write_log: Option<(u32, Vec<(u64,u32,u32)>)>,
    /// TXUXXRXDT (0x0480FFF0) / TXUXXRXRQ (0x0480FFF8): any-thread register port.
    pub uxx_dt: u32,
    /// Last ROM API slot branch taken per thread / (slot, caller) already logged.
    pub last_rom_slot: [u32; NUM_HW_THREADS],
    /// ITC opens waiting for the target's receive handle (opener thread, args).
    itc_pending: Vec<(u8, [u32; 5])>,
    /// Decoded kernel channel layout, see `itc_layout`.
    itc_slots: Option<[u32; 3]>,
    /// ITC deliveries postponed until the target is interruptible: (target, handler, args).
    itc_deferred: std::collections::VecDeque<(usize, u32, [u32; 5])>,
    itc_delivering: bool,
    /// META hardware lock (LOCK1 voluntary / LOCK2 exclusive): (owner thread, level).
    pub hw_lock: Option<(u8, u8)>,
    pub rom_unimpl_seen: HashSet<(u32, u32)>,
    /// Hardware thread forced to run during a nested guest call (HLE).
    pub pinned: Option<u8>,
    /// METAEMU_CALLWATCH: entries still waiting for their return.
    pub call_pending: Vec<PendingCall>,
    /// Custom fix hooks for firmware workarounds (PC -> callback).
    pub fix_hooks: HashMap<u32, Box<dyn FnMut(&mut MetaCpu) + Send + Sync>>,
    /// Bloom-style filter over PCs that have a fix hook or breakpoint
    /// (bit (pc >> 2) & 0xFFFF): skips the SipHash map lookups on every step.
    pc_filter: Box<[u64; 1024]>,
    pub uxx_rq: u32,
    /// Native replacements of hot leaf routines (hle.rs).
    hle: hle::HleState,
    /// CD-drive MCU on the ROM UART link (cdmcu.rs).
    cdmcu: cdmcu::CdMcu,
}

/// Line buffer for METAEMU_TRACE_STRINGS serial byte capture.
fn ser_byte(b: u8) {
    use std::sync::Mutex;
    static BUF: Mutex<Vec<u8>> = Mutex::new(Vec::new());
    let mut buf = BUF.lock().unwrap();
    if b == b'\n' || b == b'\r' {
        if !buf.is_empty() {
            eprintln!("[SER] {}", String::from_utf8_lossy(&buf));
            buf.clear();
        }
    } else if b.is_ascii_graphic() || b == b' ' {
        buf.push(b);
        if buf.len() >= 200 {
            eprintln!("[SER] {}", String::from_utf8_lossy(&buf));
            buf.clear();
        }
    } else if !buf.is_empty() {
        eprintln!("[SER] {}", String::from_utf8_lossy(&buf));
        buf.clear();
    }
}

fn sext(v: u32, bits: u32) -> i32 { ((v << (32 - bits)) as i32) >> (32 - bits) }
/// 2-bit "short unit" field: 0=A1 (CT is mapped to A1), 1=D0, 2=D1, 3=A0.
fn short_unit(v: u32) -> u32 { match v & 3 { 0 => U_A1, 1 => U_D0, 2 => U_D1, _ => U_A0 } }
fn pair_unit(u: u32) -> u32 { match u { U_D0 => U_D1, U_D1 => U_D0, U_A0 => U_A1, U_A1 => U_A0, x => x } }
fn o2r_unit(base: u32, sel: u32) -> u32 {
    match (base, sel) {
        (U_A0, 0) => U_A1, (U_A0, 1) => U_D0, (U_A0, 2) => U_RD, (U_A0, 3) => U_D1,
        (U_A1, 0) => U_D1, (U_A1, 1) => U_D0, (U_A1, 2) => U_RD, (U_A1, 3) => U_A0,
        (U_D0, 0) => U_A1, (U_D0, 1) => U_D1, (U_D0, 2) => U_RD, (U_D0, 3) => U_A0,
        (U_D1, 0) => U_A1, (U_D1, 1) => U_D0, (U_D1, 2) => U_RD, (U_D1, 3) => U_A0,
        _ => U_A0,
    }
}

/// Native-trace load helper: plain RAM only (else 0 = interpret). Writes the
/// result straight into the destination register(s), like `exec_get_set`.
extern "C" fn jit_ld(cpu: *mut MetaCpu, dlo: *mut u32, dhi: *mut u32, a: u32, size: u32) -> u32 {
    let cpu = unsafe { &mut *cpu };
    if a < 0x8000_0000 || (size >= 2 && a & (size.min(4) - 1) != 0) { return 0; }
    let m = &cpu.memory;
    if !m.is_plain_mem(a) || (size == 8 && !m.is_plain_mem(a.wrapping_add(4))) { return 0; }
    let (lo, hi) = match size {
        1 => match m.read8(a) { Ok(v) => (v as u32, 0), Err(_) => return 0 },
        2 => match (m.read8(a), m.read8(a.wrapping_add(1))) { (Ok(x), Ok(y)) => (x as u32 | (y as u32) << 8, 0), _ => return 0 },
        4 => match m.read32(a) { Ok(v) => (v, 0), Err(_) => return 0 },
        _ => match (m.read32(a), m.read32(a.wrapping_add(4))) { (Ok(x), Ok(y)) => (x, y), _ => return 0 },
    };
    unsafe { *dlo = lo; if size == 8 { *dhi = hi; } }
    1
}

/// Interpreter call-out from a native trace: execute one instruction exactly
/// as `step_body` would (`exec`). 1 = flow continues, 2 = PC redirected
/// (target in `jit_redirect`; counted as executed), 0 = error (`jit_err`).
extern "C" fn jit_exec(cpu: *mut MetaCpu, w: u32, pc: u32, tp: *const Template) -> u32 {
    let cpu = unsafe { &mut *cpu };
    let tp: &'static Template = unsafe { &*tp };
    if crate::env_flag!("METAEMU_JIT_CALL_STATS") { jit_call_note(w, tp, cpu.instruction_count); }
    let res = if tp.enc == Enc::Dtemplate && tmpl_h11() { cpu.exec_tmpl_h11(w, tp) } else { cpu.exec(w, pc, tp) };
    match res {
        Ok(Flow::Next) => 1,
        Ok(Flow::Jump(t)) => { cpu.jit_redirect = Some(t); 2 }
        Ok(Flow::Stop(e)) => { cpu.jit_err = Some(e); 0 }
        Err(e) => { cpu.jit_err = Some(e.to_string()); 0 }
    }
}

/// First instruction of a trace entered right after `step_prologue`: run it
/// exactly as the interpreter would (MMIO, timers, triggers, locks). Returns 0
/// without doing anything when the prologue is not fresh (linked / chained
/// traces, later loop turns); the trace then exits before the instruction.
extern "C" fn jit_sync(cpu: *mut MetaCpu, w: u32, pc: u32, tp: *const Template) -> u32 {
    { let c = unsafe { &mut *cpu };
      if !c.jit_sync_ok || c.jit_err.is_some() { return 0; }
      c.jit_sync_ok = false; }
    jit_exec(cpu, w, pc, tp)
}

/// Memory instruction through the interpreter, only if everything it touches
/// is plain RAM (else 0, nothing done).
extern "C" fn jit_cmem(cpu: *mut MetaCpu, w: u32, pc: u32, tp: *const Template) -> u32 {
    let c = unsafe { &mut *cpu };
    if !c.jit_mem_plain(w, unsafe { &*tp }) { return 0; }
    jit_exec(cpu, w, pc, tp)
}

/// Native-trace check for MGET/MSET blocks: the whole range is plain RAM
/// (and, for stores, no write diagnostics), so the element accesses cannot
/// fail half-way.
extern "C" fn jit_range(cpu: *mut MetaCpu, a: u32, len: u32, store: u32) -> u32 {
    let cpu = unsafe { &mut *cpu };
    if a < 0x8000_0000 || a & 3 != 0 || len == 0 { return 0; }
    if store != 0 && (!cpu.watch.is_empty() || cpu.pc_write_log.is_some() || env_on!("METAEMU_TRACE_STRINGS")) { return 0; }
    let last = a.wrapping_add(len - 4);
    if last < a { return 0; }
    let m = &cpu.memory;
    let mut p = a & !0xFFF;
    while p <= last { if !m.is_plain_mem(p.max(a)) { return 0; } p = match p.checked_add(0x1000) { Some(v) => v, None => break }; }
    m.is_plain_mem(last) as u32
}

/// Trace linking lookup: given a PC, return the native function pointer of
/// the compiled trace at that PC, or 0 if none / invalid. Called from inside
/// generated code to chain traces without returning to Rust.
extern "C" fn jit_trace_lookup(cpu: *mut MetaCpu, pc: u32) -> *const u8 {
    let cpu = unsafe { &mut *cpu };
    let jix = cpu.jit_slot(pc);
    let (gen, epoch) = (cpu.memory.code_gen[(pc >> 12) as usize], cpu.memory.code_epoch);
    if cpu.jit_keys[jix] != (pc, gen, epoch) { return std::ptr::null(); }
    if !cpu.fast_pc_ok(pc) { return std::ptr::null(); }
    let Some(nt) = cpu.jit_traces[jix].as_ref() else { return std::ptr::null(); };
    if nt.sync { return std::ptr::null(); }
    // No TXL loop end inside the next trace (same rule as jit_chain).
    let nend = pc.wrapping_add(4 * nt.n);
    let nlast = nend.wrapping_sub(4);
    let r = &cpu.threads[cpu.active_thread as usize].regs;
    let inside = |a: u32| a >= pc && a < nlast;
    if (r.ct[5] != 0 && r.ct[7] != 0 && inside(r.ct[6])) || (r.ct[8] != 0 && r.ct[10] != 0 && inside(r.ct[9])) {
        return std::ptr::null();
    }
    nt.f as *const u8
}

/// Native-trace store helper: plain RAM only, no write diagnostics active.
extern "C" fn jit_st(cpu: *mut MetaCpu, a: u32, size: u32, lo: u32, hi: u32) -> u32 {
    let cpu = unsafe { &mut *cpu };
    if a < 0x8000_0000 || (size >= 2 && a & (size.min(4) - 1) != 0) { return 0; }
    if !cpu.watch.is_empty() || cpu.pc_write_log.is_some() || env_on!("METAEMU_TRACE_STRINGS") { return 0; }
    if !cpu.memory.is_plain_mem(a) || (size == 8 && !cpu.memory.is_plain_mem(a.wrapping_add(4))) { return 0; }
    let m = &mut cpu.memory;
    let ok = match size {
        1 => m.write8(a, lo as u8).is_ok(),
        2 => m.write8(a, lo as u8).is_ok() && m.write8(a.wrapping_add(1), (lo >> 8) as u8).is_ok(),
        4 => m.write32(a, lo).is_ok(),
        _ => m.write32(a, lo).is_ok() && m.write32(a.wrapping_add(4), hi).is_ok(),
    };
    ok as u32
}

/// METAEMU_JIT_CALL_STATS: instructions run through `jit_exec` from inside the
/// native traces (i.e. still interpreted), top 40 printed every 50M instructions.
fn jit_call_note(w: u32, tp: &'static Template, ic: u64) {
    static H: std::sync::Mutex<Option<(HashMap<(Enc, InsnType, &'static str, u32), u64>, u64)>> = std::sync::Mutex::new(None);
    let mut g = H.lock().unwrap();
    let (h, next) = g.get_or_insert_with(|| (HashMap::new(), 50_000_000));
    *h.entry((tp.enc, tp.ty, tp.name, w)).or_insert(0) += 1;
    if ic >= *next {
        *next = ic + 50_000_000;
        let tot: u64 = h.values().sum();
        let mut v: Vec<_> = h.iter().map(|(k, n)| (*n, *k)).collect();
        v.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        eprintln!("[JITCALL] insn {} calls {}", ic, tot);
        for (n, k) in v.iter().take(40) { eprintln!("[JITCALL]   {:08x} {:10} {:?}/{:?} {:.2}%", k.3, k.2, k.0, k.1, *n as f64 * 100.0 / tot as f64); }
        h.clear();
    }
}

/// METAEMU_JIT_MISS_STATS: instructions the block runner still interprets
/// (by encoding/type and name), top 30 printed every 50M instructions.
fn jit_miss_note(tp: &'static Template, ic: u64) {
    static H: std::sync::Mutex<Option<(HashMap<(Enc, InsnType, &'static str), u64>, u64)>> = std::sync::Mutex::new(None);
    let mut g = H.lock().unwrap();
    let (h, next) = g.get_or_insert_with(|| (HashMap::new(), 50_000_000));
    *h.entry((tp.enc, tp.ty, tp.name)).or_insert(0) += 1;
    if ic >= *next {
        *next = ic + 50_000_000;
        let tot: u64 = h.values().sum();
        let mut v: Vec<_> = h.iter().map(|(k, n)| (*n, *k)).collect();
        v.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        eprintln!("[JITMISS] insn {} interpreted-in-blocks {}", ic, tot);
        for (n, k) in v.iter().take(30) { eprintln!("[JITMISS]   {:10} {:?}/{:?} {:.2}%", k.2, k.0, k.1, *n as f64 * 100.0 / tot as f64); }
        h.clear();
    }
}

/// Internal result of executing one instruction.
enum Flow { Next, Jump(u32), Stop(String) }

macro_rules! bail { ($($t:tt)*) => { return Ok(Flow::Stop(format!($($t)*))) } }

impl MetaCpu {
    fn disasm_args(t: &crate::isa::Template, insn: u32, pc: u32) -> String {
        use crate::isa::Enc;
        let mut out = String::new();
        match t.enc {
            Enc::None => {}
            Enc::MovU2U => { // MOV rd, rs
                let rd = (insn >> 16) & 0x1f;
                let rs = (insn >> 11) & 0x1f;
                out = format!("D{}.{}, D{}.{}", (insn>>21)&1, rd, (insn>>21)&1, rs);
            }
            Enc::Alu | Enc::Shift | Enc::Bitop | Enc::Cmp | Enc::MinMax => {
                // Generic 3-reg form: rd, rn, rm
                let rd = (insn >> 16) & 0x1f;
                let rn = (insn >> 11) & 0x1f;
                let rm = insn & 0x1f;
                let unit = (insn >> 21) & 1;
                if t.enc == Enc::Shift {
                    let imm = (insn >> 6) & 0x1f;
                    out = format!("D{}.{}, D{}.{}, #{}", unit, rd, unit, rn, imm);
                } else if t.enc == Enc::Cmp {
                    out = format!("D{}.{}, D{}.{}", unit, rd, unit, rn);
                } else {
                    out = format!("D{}.{}, D{}.{}, D{}.{}", unit, rd, unit, rn, unit, rm);
                }
            }
            Enc::Branch => {
                let cond = (insn >> 1) & 0xf;
                // 19-bit signed word offset at bits [23:5], target = PC + (off<<2)
                // (identical to the execution path; the old 22-bit form was wrong).
                let off = sext((insn >> 5) & 0x7ffff, 19).wrapping_mul(4);
                let target = pc.wrapping_add(off as u32);
                // Codes match fn cond(): 0=AL,1=EQ,2=NE,3=CS,4=CC,5=MI,6=PL,
                // 7=VS,8=VC,9=HI,10=LS,11=GE,12=LT,13=GT,14=LE,15=NV.
                let c = ["AL","EQ","NE","CS","CC","MI","PL","VS","VC","HI","LS","GE","LT","GT","LE","NV"][cond as usize];
                out = format!("{} {:08x}", c, target);
            }
            Enc::Jump => {
                let tgt = (insn & 0x3fffff) as i32;
                let target = pc.wrapping_add(4).wrapping_add((tgt as u32) << 2);
                out = format!("{:08x}", target);
            }
            Enc::Callr => {
                // 19-bit PC-relative word offset at bits [23:5] (matches exec).
                let off = sext((insn >> 5) & 0x7ffff, 19).wrapping_mul(4);
                let target = pc.wrapping_add(off as u32);
                out = format!("{:08x}", target);
            }
            Enc::MovCt => {
                let rd = (insn >> 16) & 0x1f;
                let ct = (insn >> 11) & 0x1f;
                let unit = (insn >> 21) & 1;
                out = format!("D{}.{}, CT.{}", unit, rd, ct);
            }
            Enc::GetSet | Enc::GetSetExt => {
                let rd = (insn >> 16) & 0x1f;
                let spec = insn & 0x7ff;
                let unit = (insn >> 21) & 1;
                out = format!("D{}.{}, #{:x}", unit, rd, spec);
            }
            Enc::MovlTtrec => {
                let rd = (insn >> 16) & 0x1f;
                let imm = insn & 0xffff;
                let unit = (insn >> 21) & 1;
                out = format!("D{}.{}, #0x{:x}", unit, rd, imm);
            }
            Enc::MovPort => {
                let rd = (insn >> 16) & 0x1f;
                let port = (insn >> 11) & 0x1f;
                let unit = (insn >> 21) & 1;
                out = format!("D{}.{}, PORT.{}", unit, rd, port);
            }
            Enc::Kick => {
                let t = (insn >> 16) & 0xf;
                let n = insn & 0xffff;
                out = format!("T{}, #{}", t, n);
            }
            Enc::Switch => {
                let mask = insn & 0xffff;
                out = format!("#0x{:x}", mask);
            }
            Enc::CondSet => {
                let rd = (insn >> 16) & 0x1f;
                let cond = (insn >> 22) & 0xf;
                let unit = (insn >> 21) & 1;
                let c = ["EQ","NE","CS","CC","MI","PL","VS","VC","HI","LS","GE","LT","GT","LE","AL","NV"][cond as usize];
                out = format!("D{}.{}, {}", unit, rd, c);
            }
            Enc::Swap => {
                let rd = (insn >> 16) & 0x1f;
                let rs = (insn >> 11) & 0x1f;
                let unit = (insn >> 21) & 1;
                out = format!("D{}.{}, D{}.{}", unit, rd, unit, rs);
            }
            _ => { out = format!("(enc={:?})", t.enc); }
        }
        out
    }

    pub fn new(memory: Memory, irq_controller: Arc<Mutex<crate::peripherals::SystemIrqController>>) -> Self {
        let irq_status = irq_controller.lock().unwrap().status_handle();
        let mut threads: [ThreadContext; NUM_HW_THREADS] = Default::default();
        threads[0].running = true;
        Self {
            irq_status, threads, active_thread: 0, memory, irq_controller, fsb: None, cycle_count: 0, instruction_count: 0,
            breakpoints: HashMap::new(), single_step: false, stop_reason: StopReason::None,
            boot_stage: BootStage::Init, boot_log: Vec::new(), timeslice: 64, slice_left: 64,
            decode: DecodeCache::default(), last_fault: None, mmio_seen: HashSet::new(), probe: std::env::var_os("METAEMU_PROBE").map(|_| Default::default()),
            trace: TraceRing::default(),
            trace_enabled: std::env::var_os("METAEMU_NO_TRACE_RING").is_none(),
            jit_on: std::env::var_os("METAEMU_NO_JIT").is_none()
                && ["METAEMU_TRACE_DRAIN", "METAEMU_TRACE_TMPL_AT", "METAEMU_HLE_VERIFY", "METAEMU_TRACE_BOOTFN"].iter().all(|v| std::env::var_os(v).is_none()),
            jit_stats: (0, 0, 0, 0),
            jit_ram_base: 0, jit_ram_len: 0, jit_ram_ptr: 0, jit_ram_base2: 0, jit_ram_len2: 0, jit_ram_ptr2: 0, jit_ram_base3: 0, jit_ram_len3: 0, jit_ram_ptr3: 0, jit_ram_epoch: u32::MAX,
            thread_cycles: [0; NUM_HW_THREADS],
            jit_chain_stop: false,
            jit_chain_links: 0,
            jit_native: std::env::var_os("METAEMU_NO_JIT_NATIVE").is_none(),
            #[cfg(feature = "jit")]
            jit_comp: None,
            jit_traces: vec![None; JIT_SLOTS],
            jit_keys: vec![(1, 0, 0); JIT_SLOTS],
            jit_hot: vec![0; JIT_SLOTS],
            jit_fail: vec![(1, 0, 0); JIT_SLOTS],
            jit_redirect: None,
            jit_sync_ok: false,
            jit_st_inline: 0,
            jit_gen_ptr: 0,
            jit_stamp: 1,
            jit_loop_ends: HashSet::new(),
            jit_err: None,
            jit_pending_err: None,
            jit_words: vec![Vec::new(); JIT_SLOTS],
            jit_hot_min: std::env::var("METAEMU_JIT_HOT").ok().and_then(|v| v.parse().ok()).unwrap_or(300),
            keys_until: std::env::var("METAEMU_KEYS").ok().and_then(|v| v.split(',').filter_map(|e| e.split(':').next()?.parse::<u64>().ok()).max()).unwrap_or(0),
            keys_on: std::env::var_os("METAEMU_KEYS").is_some() || std::env::var_os("METAEMU_KEYS_US").is_some(),
            icache: vec![(1, 0, None, 0, 0); 1 << 16],
            icache_on: std::env::var_os("METAEMU_NO_ICACHE").is_none(),
            irq_batch: std::env::var("METAEMU_IRQ_BATCH").ok().and_then(|v| v.parse().ok()).filter(|&v: &u64| v > 0).unwrap_or(8),
            dbg_any: ["METAEMU_PCSAMPLE", "METAEMU_CALLWATCH", "METAEMU_DUMP_AT", "METAEMU_TRACE_REGS",
                      "METAEMU_TRACE_FROM", "METAEMU_TRACE_INSN", "METAEMU_TMPL_STATS"].iter().any(|v| std::env::var_os(v).is_some()),
            watch: std::env::var("METAEMU_WATCH").ok().map(|v| v.split(',').filter_map(|e| {
                let mut it = e.split(':');
                let a = u32::from_str_radix(it.next()?.trim_start_matches("0x"), 16).ok()?;
                let l = it.next().and_then(|l| u32::from_str_radix(l.trim_start_matches("0x"), 16).ok()).unwrap_or(4);
                Some((a, a.wrapping_add(l)))
            }).collect()).unwrap_or_default(),
            profile: std::env::var("METAEMU_PROFILE").ok().map(|_| HashMap::new()),
            mmio_regs: HashMap::new(),
            idle_us: 0,
            pending_cycles: 1,
            enc_scan_us: 0,
            cpu_mhz: std::env::var("METAEMU_CPU_MHZ").ok().and_then(|v| v.parse().ok()).filter(|&v: &u32| v > 0).unwrap_or(166),
            cycle_frac: 0,
            idle_skip_pause: 0,
            irq_selftest_done: false,
            lzo_seen: false,
            lzo_done: false,
            lzo_last: 0,
            bootfn_last_name: None,
            bootfn_last: 0,
            rom_trace: Vec::new(),

            uxx_dt: 0,
            last_rom_slot: [0; NUM_HW_THREADS],
            itc_pending: Vec::new(), itc_slots: None,
            itc_deferred: std::collections::VecDeque::new(),
            itc_delivering: false,
            hw_lock: None,
            rom_unimpl_seen: HashSet::new(),
            pinned: None,
            call_pending: Vec::new(),
            fix_hooks: HashMap::new(),
            pc_filter: Box::new([0u64; 1024]),
            uxx_rq: 0x8000_0000,
            hle: Default::default(),
            cdmcu: Default::default(),
            pc_write_log: std::env::var("METAEMU_TRACE_PC").ok().and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok()).map(|p| (p, Vec::new())),
            stop_rom: std::env::var("METAEMU_STOP_ROM").ok().and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok()),
        }
    }

    pub fn uart_report(&self) -> String {
        let mut counts: HashMap<(u32, u32), u64> = HashMap::new();
        for &(pc, v) in &self.rom_trace { *counts.entry((pc, v)).or_insert(0) += 1; }
        let mut v: Vec<_> = counts.into_iter().collect();
        v.sort_by_key(|((pc, _), _)| *pc);
        let mut s = String::new();
        for ((pc, vec), n) in v { s.push_str(&format!("ROM {:08X} vec={:08X} x{}\n", pc, vec, n)); }
        s
    }
    /// Deliver device IRQs to the META trigger registers of their target threads.
    pub fn deliver_irqs(&mut self) -> usize {
        use crate::peripherals::system_irq::IRQ_ST_ACTIVE;
        if self.irq_status.load(std::sync::atomic::Ordering::Acquire) & IRQ_ST_ACTIVE == 0 { return 0; }
        let irq = self.irq_controller.lock().unwrap();
        let n = irq.deliver(&mut self.threads);
        drop(irq);
        if n != 0 { debug!("delivered {} external IRQ triggers", n); }
        // HWVEC preemption: on HW an IRQ routed to a parked thread's trigger
        // preempts the running thread and vectors into the target thread's
        // ISR context. Our per-thread check_triggers only runs on the active
        // thread, so switch to a parked thread with an unmasked pending
        // external trigger (e.g. FSB IRQ37 -> trig4 on parked thread0;
        // without this the class-20 RX ISR never ran and MP3 decode deadlocked
        // waiting for the MCP return message).
        let cur = self.active_thread as usize;
        for t in 0..self.threads.len() {
            if t == cur { continue; }
            let th = &self.threads[t];
            if th.running || th.halted { continue; }
            let r = &th.regs;
            if r.tr[2] & r.tr[3] & 0xF0 != 0 {
                if env_on!("METAEMU_TRACE_TRIG") { eprintln!("PREEMPT T{} -> parked T{} (trig pend {:04x} mask {:04x}) insn={}", cur, t, r.tr[2], r.tr[3], self.instruction_count); }
                self.active_thread = t as u8;
                break;
            }
        }
        n
    }
    /// Call once per instruction to run the optional IRQ 33 self-test after the
    /// MCP controller has enabled and routed its interrupt.
    pub fn tick_irq_sources(&mut self) {
        if self.irq_selftest_done { return; }
        use crate::peripherals::system_irq::IRQ_ST_SELFTEST;
        if self.irq_status.load(std::sync::atomic::Ordering::Acquire) & IRQ_ST_SELFTEST == 0 { return; }
        let ready = self.irq_controller.lock().unwrap().selftest_ready();
        if ready {
            self.irq_controller.lock().unwrap().trigger(33);
            self.irq_selftest_done = true;
            warn!("IRQ self-test: pulsed IRQ 33 (META trigger 37) once; no device data");
        }
    }
    pub fn active_regs(&mut self) -> &mut RegisterFile { &mut self.threads[self.active_thread as usize].regs }
    pub fn active_regs_ref(&self) -> &RegisterFile { &self.threads[self.active_thread as usize].regs }

    pub fn fetch_instruction(&mut self) -> Result<u32, MemError> {
        let pc = self.active_regs_ref().pc;
        self.memory.read32(pc)
    }

    // ---------------- register access by (unit, number) ----------------
    fn rd(&self, unit: u32, no: u32) -> Option<u32> {
        let r = self.active_regs_ref();
        let n = (no & 31) as usize;
        Some(match unit {
            U_D0 => r.d0[n], U_D1 => r.d1[n],
            U_A0 => if n == 16 { r.pc } else { r.a0[n] },
            U_A1 => if n == 16 { r.pc } else { r.a1[n] },
            // TXENABLE bits 10:8 = hardware thread number (read-only). MEOS derives
            // each thread's own T<n>KICKI address from it (0x80022458).
            U_CT if n == 0 => (r.ct[0] & !0x700) | ((self.active_thread as u32 & 7) << 8),
            U_CT if n == 2 => (r.ct[2] & !0x1_0000) | (r.istat as u32) << 16,
            U_CT => r.ct[n],
            // Reading PC yields the address of the next instruction: this is what
            // makes `SWAP PC,D1RtP` work as a call (verified on the CRT0 ctor loop).
            U_PC => if n == 0 { r.pc.wrapping_add(4) } else { r.pcx },
            U_RD => r.rd_fifo.borrow_mut().pop_front().map(|(lo, _)| lo).unwrap_or(0),
            U_TR => match n & 7 {
                4 => r.tr[0] & r.tr[1], // TXPOLL  = TXSTAT  & TXMASK
                6 => r.tr[2] & r.tr[3], // TXPOLLI = TXSTATI & TXMASKI
                k => r.tr[k],
            },
            _ => return None,
        })
    }
    /// Returns Some(new_pc) when the write targets the PC.
    pub fn wr(&mut self, unit: u32, no: u32, v: u32) -> Result<Option<u32>, String> {
        // TXENABLE (CT.0) bit 0: start a hardware thread. Reached through
        // T<n>UCTREG0 (0x0480n000) or the TXUXXRX port with the target thread
        // selected as active. Only the 0 -> 1 edge on a stopped thread is
        // modelled (stage3 starts T2 at the core entry this way).
        if unit == U_CT && no & 31 == 0 {
            let t = self.active_thread as usize;
            let was = self.threads[t].running;
            if env_on!("METAEMU_TRACE_MMIO") || env_on!("METAEMU_PROBE") {
                eprintln!("[TXENABLE] T{} <- {:#x} (running={} pc={:#010x}) insn={}", t, v, was, self.threads[t].regs.pc, self.instruction_count);
            }
            if v & 1 != 0 && !was {
                self.threads[t].running = true;
                self.threads[t].halted = false;
            }
        }
        let n = (no & 31) as usize;
        let t = self.active_thread;
        let ic = self.instruction_count;
        let r = self.active_regs();
        match unit {
            U_D0 => r.d0[n] = v, U_D1 => r.d1[n] = v,
            U_A0 => r.a0[n] = v, U_A1 => r.a1[n] = v,
            U_CT if n == 2 => r.ct[2] = (v & !0x1_0000) | (r.ct[2] & 0x1_0000),
            // TXTIMER (ct4) / TXTIMERI (ct13) are plain up-counters; the
            // interrupt timer trigger is raised in advance_timers() when
            // TXTIMERI crosses from negative to >= 0 (Linux metag_generic.c
            // arms it with -delta). Writes just load the counter.
            U_CT => r.ct[n] = v,
            U_PC => if n == 0 { return Ok(Some(v)) } else { r.pcx = v },
            U_TR => match n & 7 {
                // TXSTAT / TXSTATI: write 1 to acknowledge (clear) a trigger.
                // A kick trigger stays set while further kicks are pending.
                0 => { let old = r.kicks; r.tr[0] &= !v; r.kicks = r.kicks.saturating_sub(v & 0xFFFF); if r.kicks > 0 { r.tr[0] |= 2; } { debug!("T{} ack TXSTAT {:#x} kicks {}->{}", t, v, old, r.kicks); } }
                2 => { r.tr[2] &= !v; if v & 2 != 0 && r.kicks_i > 0 { r.kicks_i -= 1; } if r.kicks_i > 0 { r.tr[2] |= 2; } }
                4 | 6 => {}
                k => {
                    if k == 3 && env_on!("METAEMU_TRACE_TXMASKI") {
                        eprintln!("TXMASKI T{} pc={:08x}: {:08x} -> {:08x} (insn={})", t, r.pc, r.tr[3], v, ic);
                    }
                    r.tr[k] = v;
                }
            },
            U_TT => {} // trace unit: ignored
            _ => return Err(format!("write to unsupported unit {}", unit)),
        }
        Ok(None)
    }

    // ---------------- memory with unmodelled-MMIO tolerance ----------------
    fn mmio_note(&mut self, addr: u32, w: Option<u32>) {
        if self.probe.is_some() {
            let (t, pc, ic) = (self.active_thread, self.active_regs_ref().pc, self.instruction_count);
            let p = self.probe.as_mut().unwrap();
            let new = !p.contains_key(&addr);
            let e = p.entry(addr).or_insert(ProbeStat { first_pc: pc, first_insn: ic, ..Default::default() });
            if let Some(v) = w { e.writes += 1; e.last_val = v; } else { e.reads += 1; }
            e.last_pc = pc;
            if new {
                match w {
                    Some(v) => eprintln!("[PROBE] new W [{:#010x}] = {:#010x}  T{} pc={:#010x} insn={}", addr, v, t, pc, ic),
                    None => eprintln!("[PROBE] new R [{:#010x}]               T{} pc={:#010x} insn={}", addr, t, pc, ic),
                }
            }
        }
        if env_on!("METAEMU_TRACE_MMIO") {
            match w {
                Some(v) => eprintln!("MMIO W [{:#010x}] = {:#010x} pc={:#010x} insn={}", addr, v, self.active_regs_ref().pc, self.instruction_count),
                None => eprintln!("MMIO R [{:#010x}] pc={:#010x} insn={}", addr, self.active_regs_ref().pc, self.instruction_count),
            }
        }
        if self.mmio_seen.insert(addr) || env_on!("METAEMU_MMIO_ALL") {
            match w {
                Some(v) => warn!("unmodelled MMIO write [{:#010x}] = {:#010x} (pc={:#010x})", addr, v, self.active_regs_ref().pc),
                None => warn!("unmodelled MMIO read  [{:#010x}] -> 0 (pc={:#010x})", addr, self.active_regs_ref().pc),
            }
        }
    }
    fn is_io(addr: u32) -> bool { addr < 0x8000_0000 }
    /// METAEMU_CALLWATCH report: calls that never returned (blocked waiters).
    pub fn callwatch_report(&self) -> Option<String> {
        if std::env::var_os("METAEMU_CALLWATCH").is_none() { return None; }
        let mut out = format!("=== CALLWATCH: {} calls not returned ===\n", self.call_pending.len());
        for c in &self.call_pending {
            out += &format!("  T{} {:08x} from {:08x} sp={:08x} args {:08x} {:08x} {:08x} {:08x} {:08x}  since insn {}\n",
                c.thread, c.func, c.ret, c.sp, c.args[0], c.args[1], c.args[2], c.args[3], c.args[4], c.insn);
        }
        Some(out)
    }
    /// METAEMU_PROBE report: unmodelled I/O grouped by 4 KiB block, hottest first.
    pub fn probe_report(&self) -> Option<String> {
        let p = self.probe.as_ref()?;
        let mut blocks: std::collections::BTreeMap<u32, Vec<(&u32, &ProbeStat)>> = Default::default();
        for (a, st) in p { blocks.entry(a & !0xFFF).or_default().push((a, st)); }
        let mut order: Vec<_> = blocks.into_iter().collect();
        order.sort_by_key(|(_, v)| std::cmp::Reverse(v.iter().map(|(_, s)| s.reads + s.writes).sum::<u64>()));
        let mut out = format!("=== PROBE: {} unmodelled I/O addresses in {} blocks ===\n", p.len(), order.len());
        for (b, v) in order {
            let tot: u64 = v.iter().map(|(_, s)| s.reads + s.writes).sum();
            out += &format!("block {:#010x}: {} accesses\n", b, tot);
            for (a, s) in v {
                out += &format!("  {:#010x}  R {:>9}  W {:>9}  last={:#010x}  first pc={:#010x} @{}  last pc={:#010x}\n",
                    a, s.reads, s.writes, s.last_val, s.first_pc, s.first_insn, s.last_pc);
            }
        }
        Some(out)
    }
    /// Unmodelled MMIO read: last written value plus identified status bits.
    fn mmio_read(&self, a: u32) -> u32 {
        let v = self.mmio_regs.get(&a).copied().unwrap_or(0);
        // META MMU linear table window 0x05000000..0x05FFFFFF: one 32-bit PTE
        // per 4 KiB page; local tables at thread*0x200000, global table at
        // +0x800000 (VA bit 31). The kernel's software walk (0x8002322C) and
        // virt->phys (0x80031254, used by drivers to choose DMA vs bounce
        // buffer) read PTEs here; bit 0 = valid. The emulator has no MMU, so
        // an unwritten PTE reports an identity mapping for any backed page.
        if (0x0500_0000..0x0600_0000).contains(&a) && !self.mmio_regs.contains_key(&a) && !env_on!("METAEMU_NO_MMU_PTE")
            // Only for the single-level linear walk, selected by the kernel when
            // TXENABLE[7:4] <= 2 (0x80023238 -> 0x800233D4, as on 0037). The
            // other walk (0x800232F4.., taken by 0286) reads first-level
            // entries through the same window: synthetic PTEs would be taken
            // as table pointers (0286 then jumped to 0xB0581FFF).
            && (self.threads[self.active_thread as usize].regs.ct[0] & 0xF0) <= 0x2F {
            let off = a - 0x0500_0000;
            let va = if off >= 0x80_0000 { 0x8000_0000 | ((off - 0x80_0000) & 0x1F_FFFC) << 10 }
                     else { (off & 0x1F_FFFC) << 10 };
            return if self.memory.find_region(va).is_some() { va | 1 } else { 0 };
        }
        match a {
            // 0x02047000 block: after setting enable bit 0x100 in +0x40 the driver
            // (0x8003A478) polls +0x44 bit 0. ASSUME: bit 0 = ready/done.
            0x0204_7044 => v | 1,
            // 0x02047000 = auxiliary ADC. Kernel 0x8003ad84(ch) starts a
            // conversion and polls +0x4c bit0 (done); sample = (v & 0x7ff) >> 1
            // (10 bit). The boot entropy gatherer (b03b72c4) feeds the sample
            // LSB through a von Neumann extractor (b03b7184): a constant
            // sample never yields a bit and hangs boot. The board's straps
            // and the noise both come from peripherals::adc::sample, the same
            // function the modelled ADC answers with — a board must not
            // change behaviour depending on whether `kind: adc` is in its
            // config.
            0x0204_704c => {
                // Channel selected by the last 0x02047048 write ((ch<<3)|0xC002).
                let ch = ((self.mmio_regs.get(&0x0204_7048).copied().unwrap_or(0) >> 3) & 7) as usize;
                crate::peripherals::sample(ch, self.instruction_count)
            }
            _ => v,
        }
    }
    /// T<n>KICK (0x04800800 + n*0x1000) / T<n>KICKI (+8): add kicks to a thread.
    fn kick_write(&mut self, a: u32, v: u32) -> bool {
        if a & 0xFFFF_0FF7 != 0x0480_0800 || (a >> 12) & 0xF >= NUM_HW_THREADS as u32 { return false; }
        let t = ((a >> 12) & 0xF) as usize;
        if env_on!("METAEMU_KICK_TRACE") { eprintln!("[KICK] T{} kick{} += {} (pc={:#x} running={} halted={}) insn={}", t, if a&8!=0 {"i"} else {""}, v & 0xFFFF, self.threads[t].regs.pc, self.threads[t].running, self.threads[t].halted, self.instruction_count); }
        // Hardware thread wake: a kick on a halted hardware thread makes it
        // runnable (the TBI loads its saved context on dispatch).
        self.threads[t].halted = false;
        let r = &mut self.threads[t].regs;
        let n = v & 0xFFFF;
        if a & 8 != 0 { r.kicks_i += n; if r.kicks_i > 0 { r.tr[2] |= 2; } r.waiting = false; }
        else { r.kicks += n; if r.kicks > 0 { r.tr[0] |= 2; } r.waiting = false; }
        true
    }
    fn ld8(&mut self, a: u32) -> Result<u32, String> {
        match self.memory.read8(a) { Ok(v) => Ok(v as u32), Err(MemError::Unmapped { .. }) if Self::is_io(a) => { self.mmio_note(a, None); Ok(0) } Err(e) => Err(e.to_string()) }
    }
    /// TXUXXRXRQ request: DREADY(31) RDnWR(16) thread(13:12) reg(8:4) unit(3:0).
    /// Transfers between TXUXXRXDT and another thread's register, completing
    /// immediately (DREADY set). Used by stage3 to set up a thread's context.
    fn uxx_request(&mut self, rq: u32) {
        let t = ((rq >> 12) & 3) as usize;
        let reg = (rq >> 4) & 0x1F;
        let unit = rq & 0xF;
        let read = rq & 0x1_0000 != 0;
        if env_on!("METAEMU_TRACE_MMIO") { eprintln!("[UXXRX] {} T{} unit {} reg {} data {:#x}", if read {"RD"} else {"WR"}, t, unit, reg, self.uxx_dt); }
        if t < NUM_HW_THREADS {
            let saved = self.active_thread;
            self.active_thread = t as u8;
            if read {
                self.uxx_dt = self.rd(unit, reg).unwrap_or(0);
            } else if unit == U_PC {
                let v = self.uxx_dt;
                let r = self.active_regs();
                if reg == 0 { r.pc = v; } else { r.pcx = v; }
            } else {
                let v = self.uxx_dt;
                let _ = self.wr(unit, reg, v);
            }
            self.active_thread = saved;
        }
        self.uxx_rq = rq | 0x8000_0000;
    }
    /// T<n>UCTREG<r> (0x04800000 + n*0x1000 + r*8): memory-mapped CT registers.
    fn uct_reg(a: u32) -> Option<(usize, u32)> {
        if a & 0xFFFF_0F07 == 0x0480_0000 && a & 0xFF < 0x100 && ((a >> 12) & 0xF) < NUM_HW_THREADS as u32 {
            Some((((a >> 12) & 0xF) as usize, (a & 0xFF) >> 3))
        } else { None }
    }
    fn ld32(&mut self, a: u32) -> Result<u32, String> {
        if a == 0x0480_FFF0 { return Ok(self.uxx_dt); }
        if a == 0x0480_FFF8 { return Ok(self.uxx_rq); }
        if let Some((t, r)) = Self::uct_reg(a) {
            let saved = self.active_thread;
            self.active_thread = t as u8;
            let v = self.rd(U_CT, r).unwrap_or(0);
            self.active_thread = saved;
            return Ok(v);
        }
        if let Some(w) = env_val!("METAEMU_WATCH_READ") {
            if a == u32::from_str_radix(w.trim_start_matches("0x"), 16).unwrap_or(u32::MAX) {
                let pc = self.threads[self.active_thread as usize].regs.pc;
                eprintln!("WATCH_READ {:08x} by T{} pc={:08x} insn={}", a, self.active_thread, pc, self.instruction_count);
            }
        }
        if a & 3 != 0 {
            let mut v = 0; for i in 0..4 { v |= self.ld8(a.wrapping_add(i))? << (8 * i); } return Ok(v);
        }
        match self.memory.read32(a) { Ok(v) => Ok(v), Err(MemError::Unmapped { .. }) if Self::is_io(a) => { self.mmio_note(a, None); Ok(self.mmio_read(a)) } Err(e) => Err(e.to_string()) }
    }
    fn ld16(&mut self, a: u32) -> Result<u32, String> { Ok(self.ld8(a)? | (self.ld8(a.wrapping_add(1))? << 8)) }
    fn watch_hit(&self, a: u32, v: u32, size: u32) {
        if self.watch.iter().any(|&(s, e)| a < e && a.wrapping_add(size) > s) {
            let r = self.active_regs_ref();
            eprintln!("WATCH T{} pc={:08x} [{:08x}]<-{:08x} (size {}) D1RtP={:08x} insn={}", self.active_thread, r.pc, a, v, size, r.d1[4], self.instruction_count);
        }
    }
    fn st8(&mut self, a: u32, v: u32) -> Result<(), String> {
        if !self.watch.is_empty() { self.watch_hit(a, v, 1); }
        match self.memory.write8(a, v as u8) { Ok(()) => Ok(()), Err(MemError::Unmapped { .. }) if Self::is_io(a) => { self.mmio_note(a, Some(v)); Ok(()) } Err(e) => Err(e.to_string()) }
    }
    /// Resolve a pointer into the loaded image rodata to a printable string.
    fn rodata_string(&self, p: u32) -> Option<String> {
        if p < 0xE000_0000 || p > 0xE010_0000 { return None; }
        let mut s = String::new();
        for i in 0..64 {
            let b = self.memory.read8(p.wrapping_add(i)).ok()?;
            if b == 0 { break; }
            if !b.is_ascii_graphic() && b != b' ' { return None; }
            s.push(b as char);
        }
        if s.len() >= 3 { Some(s) } else { None }
    }
    fn st32(&mut self, a: u32, v: u32) -> Result<(), String> {
        if let Some((pc, log)) = self.pc_write_log.as_mut() { if *pc == self.threads[self.active_thread as usize].regs.pc { log.push((self.instruction_count, a, v)); } }
        // METAEMU_TRACE_STRINGS: imageA passes message strings by value to its
        // front-panel write helper (FUN_e0000a30); log the string argument.
        if env_on!("METAEMU_TRACE_STRINGS") && self.threads[self.active_thread as usize].regs.pc == 0xE000_0A30 {
            let r = self.active_regs_ref();
            if let Some(s) = self.rodata_string(r.d0[3]) {
                eprintln!("[STR] T{} pc=e0000a30 panel-write \"{}\"", self.active_thread, s);
            }
        }
        // METAEMU_TRACE_STRINGS: log printable bytes written to MMIO (internal
        // debug serial port) as buffered text lines.
        if env_on!("METAEMU_TRACE_STRINGS") && Self::is_io(a) {
            ser_byte(v as u8);
        }
        // METAEMU_TRACE_STRINGS: log writes of pointers into the image rodata
        // string area (the DFU status/console messages), resolved to text.
        if env_on!("METAEMU_TRACE_STRINGS") {
            let pc = self.threads[self.active_thread as usize].regs.pc;
            if let Some(s) = self.rodata_string(v) {
                eprintln!("[STR] T{} pc={:08x} [{:08x}] <- {:08x} \"{}\"", self.active_thread, pc, a, v, s);
            }
        }
        if self.kick_write(a, v) { return Ok(()); }
        // Scheduler kick: *(0x04000100)=0 clears it; *sched->hwRegs=1 (a CT
        // register of some thread) raises the kick trigger on that thread.
        if a == 0x0400_0100 {
            if env_on!("METAEMU_WATCH_WRITE") {
                eprintln!("WATCH_WRITE 04000100 v={:08x} by T{} pc={:08x} insn={}", v, self.active_thread, self.threads[self.active_thread as usize].regs.pc, self.instruction_count);
            }
            self.mmio_regs.insert(a, v);
            // Legacy shortcut (HLE): set the caller's kernel-call completion flag
            // immediately. Not needed since TXENABLE reports the real thread id
            // (each thread now kicks its own interrupt level and the MEOS ISR
            // sets the flag itself). Kept only behind METAEMU_WAKEUP_HLE=1.
            if v == 0 && env_on!("METAEMU_WAKEUP_HLE") {
                if let Some(s) = self.memory.read32(self.active_regs_ref().gbp() - 108).ok().and_then(|p| self.memory.read32(p).ok()) {
                    let _ = self.memory.write32(s + 0xC, 1);
                }
            }
            return Ok(());
        }
        if a == 0x0480_FFF0 { self.uxx_dt = v; return Ok(()); }
        if a == 0x0480_FFF8 { self.uxx_request(v); return Ok(()); }
        if let Some((t, r)) = Self::uct_reg(a) {
            let saved = self.active_thread;
            self.active_thread = t as u8;
            let _ = self.wr(U_CT, r, v);
            self.active_thread = saved;
            return Ok(());
        }
        if !self.watch.is_empty() && a & 3 == 0 { self.watch_hit(a, v, 4); }
        if a & 3 != 0 { for i in 0..4 { self.st8(a.wrapping_add(i), v >> (8 * i))?; } return Ok(()); }
        match self.memory.write32(a, v) { Ok(()) => Ok(()), Err(MemError::Unmapped { .. }) if Self::is_io(a) => { self.mmio_note(a, Some(v)); self.mmio_regs.insert(a, v); Ok(()) } Err(e) => Err(e.to_string()) }
    }
    fn st16(&mut self, a: u32, v: u32) -> Result<(), String> { self.st8(a, v)?; self.st8(a.wrapping_add(1), v >> 8) }
    fn ld(&mut self, a: u32, size: u32) -> Result<(u32, u32), String> {
        Ok(match size { 1 => (self.ld8(a)?, 0), 2 => (self.ld16(a)?, 0), 4 => (self.ld32(a)?, 0), _ => (self.ld32(a)?, self.ld32(a.wrapping_add(4))?) })
    }
    fn st(&mut self, a: u32, size: u32, lo: u32, hi: u32) -> Result<(), String> {
        match size { 1 => self.st8(a, lo), 2 => self.st16(a, lo), 4 => self.st32(a, lo), _ => { self.st32(a, lo)?; self.st32(a.wrapping_add(4), hi) } }
    }

    // ---------------- flags / conditions ----------------
    fn cond(&self, cc: u32) -> bool {
        let f = self.active_regs_ref().flags();
        match cc & 0xf {
            0 => true, 1 => f.z, 2 => !f.z, 3 => f.c, 4 => !f.c, 5 => f.n, 6 => !f.n, 7 => f.v, 8 => !f.v,
            9 => !f.c && !f.z, 10 => f.c || f.z, 11 => f.n == f.v, 12 => f.n != f.v,
            13 => !f.z && f.n == f.v, 14 => f.z || f.n != f.v, _ => false,
        }
    }
    fn upd_flags(&mut self, z: Option<bool>, n: Option<bool>, c: Option<bool>, v: Option<bool>) {
        let regs = self.active_regs();
        let mut f = regs.flags();
        if let Some(x) = z { f.z = x; } if let Some(x) = n { f.n = x; }
        if let Some(x) = c { f.c = x; } if let Some(x) = v { f.v = x; }
        regs.set_flags(f);
    }
    fn set_nz(&mut self, r: u32) { self.upd_flags(Some(r == 0), Some((r as i32) < 0), None, None); }
    fn flags_add(&mut self, a: u32, b: u32) -> u32 {
        let (r, c) = a.overflowing_add(b);
        let v = ((a ^ r) & (b ^ r)) >> 31 != 0;
        self.upd_flags(Some(r == 0), Some((r as i32) < 0), Some(c), Some(v)); r
    }
    fn flags_sub(&mut self, a: u32, b: u32) -> u32 {
        let (r, borrow) = a.overflowing_sub(b);
        let v = ((a ^ b) & (a ^ r)) >> 31 != 0;
        self.upd_flags(Some(r == 0), Some((r as i32) < 0), Some(borrow), Some(v)); r
    }
    fn flags_logic(&mut self, r: u32) -> u32 {
        // ASSUME: logical ops with S clear C and V
        self.upd_flags(Some(r == 0), Some((r as i32) < 0), Some(false), Some(false)); r
    }

    // ---------------- main step ----------------
    pub fn step(&mut self) -> Result<StopReason> {
        self.step_prologue();
        if self.jit_on && !self.single_step && self.pinned.is_none() && !self.dbg_any { return self.fast_run(); }
        self.step_body()
    }

    /// Every 100 ms of emulated time until found: the keypad driver's block in
    /// kernel RAM, for the encoder wiring.
    fn read_encoder_block(&mut self) {
        if self.memory.now_us < self.enc_scan_us { return; }
        self.enc_scan_us = self.memory.now_us + 100_000;
        let ram: Vec<u32> = crate::peripherals::ENC_RAM.step_by(4).map(|a| self.memory.read32(a).unwrap_or(0)).collect();
        crate::peripherals::scan_encoder_block(&ram);
    }

    /// Per-instruction bookkeeping before fetch: soft reset, bus masters,
    /// deferred DMA, scheduler, external IRQs, timers, triggers.
    fn step_prologue(&mut self) {
        if let Some(flags) = crate::peripherals::take_soft_reset() { self.soft_reset(flags); }
        if self.instruction_count & 0x3FF == 0 { self.memory.poll_masters(); }
        if self.instruction_count & 0x3F == 0 { self.memory.now_us = self.emulated_us(); self.memory.poll_deferred_dma(); crate::peripherals::panel_tick_at(self.memory.now_us); if crate::peripherals::encoders_pending() { self.read_encoder_block(); } }
        if let Some(p) = self.pinned {
            self.active_thread = p;
        } else {
            self.schedule();
            // External IRQ delivery every `irq_batch` instructions (default 8,
            // METAEMU_IRQ_BATCH=1 = every instruction as before): the
            // controller lock dominated this path, and a few instructions of
            // latency is far below the hardware's own IRQ entry time.
            if (if self.irq_batch.is_power_of_two() { self.instruction_count & (self.irq_batch - 1) } else { self.instruction_count % self.irq_batch }) == 0 {
                self.tick_irq_sources();
                self.deliver_irqs();
            }
            self.tick_timers();
            self.check_triggers();
        }
        // BOOT_TRACE: detect when stage3's LZO decompressor (copy loop in
        // 0x80010000..0x80010700) has finished, i.e. PC stays out of that
        // region for > 2M instructions after having run in it. Prints once.
        {
            let pc = self.threads[self.active_thread as usize].regs.pc;
            let in_lzo = pc >= 0x8001_0000 && pc < 0x8001_0700;
            if in_lzo {
                self.lzo_seen = true;
                self.lzo_last = self.instruction_count;
            } else if self.lzo_seen && !self.lzo_done
                && self.instruction_count.saturating_sub(self.lzo_last) > 10_000_000 {
                self.lzo_done = true;
                let nz = self.memory.count_nonzero(0xB000_0000, 0x200_0000);
                if nz > 1000 {
                    eprintln!("[BOOT] LZO decompress complete ({} DDR words) -> starting MEOS/stage3 init at i={}", nz, self.instruction_count);
                }
            }
            // BOOT_TRACE: log entries into known boot functions (high-level flow).
            // Opt-in (METAEMU_TRACE_BOOTFN): the names are imageB addresses
            // and alias image A code (e.g. its USB/UI loops).
            if !env_on!("METAEMU_TRACE_BOOTFN") {} else if let Some(name) = Self::bootfn_name(pc) {
                let dup = self.bootfn_last_name.as_deref() == Some(name)
                    && self.instruction_count.saturating_sub(self.bootfn_last) < 100_000;
                if !dup {
                    eprintln!("[BOOTFN] i={} {} ({:#x})", self.instruction_count, name, pc);
                    self.bootfn_last_name = Some(name.to_string());
                    self.bootfn_last = self.instruction_count;
                }
            }
        }
        // METAEMU_KEYS=insn:ch:val[,insn:ch:val...]: from instruction `insn`
        // the AUX ADC channel `ch` reads `val` (0..1023, decimal); val -1 =
        // release (back to the idle level). ch 11/12 = panel ladder ch1/ch2
        // index `val`; ch 100/101 = `val` detents on encoder 0/1.
        // METAEMU_KEYS_US=us:ch:val[,...]: same events at an emulated time
        // (µs) instead of an instruction count, so the schedule survives any
        // change of instruction counts (JIT, HLE on/off) and needs no JIT gate.
        if self.keys_on && env_on!("METAEMU_KEYS_US") {
            static KS: std::sync::OnceLock<Vec<(u64, usize, i32)>> = std::sync::OnceLock::new();
            let ks = KS.get_or_init(|| std::env::var("METAEMU_KEYS_US").ok().map(|v| v.split(',').filter_map(|e| {
                let p: Vec<&str> = e.split(':').collect();
                Some((p.first()?.parse().ok()?, p.get(1)?.parse().ok()?, p.get(2)?.parse().ok()?))
            }).collect::<Vec<_>>()).map(|mut v| { v.sort_by_key(|e: &(u64, usize, i32)| e.0); v }).unwrap_or_default());
            static KI: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let mut ki = KI.load(std::sync::atomic::Ordering::Relaxed);
            if ki < ks.len() {
                let now = self.emulated_us();
                while ki < ks.len() && ks[ki].0 <= now {
                    let (n, ch, v) = ks[ki];
                    if ch >= 100 { crate::peripherals::panel_encoder(ch - 100, v); }
                    else if ch >= 10 { crate::peripherals::panel_ladder(ch - 10, if v < 0 { None } else { Some(v) }); }
                    else { crate::peripherals::set_adc_key(ch, if v < 0 { None } else { Some(v as u16) }); }
                    eprintln!("[KEYS] t={} us (insn {}) ADC ch{} = {}", n, self.instruction_count, ch, v);
                    ki += 1;
                }
                KI.store(ki, std::sync::atomic::Ordering::Relaxed);
            }
        } else if self.keys_on {
            static KS: std::sync::OnceLock<Vec<(u64, usize, i32)>> = std::sync::OnceLock::new();
            let ks = KS.get_or_init(|| std::env::var("METAEMU_KEYS").ok().map(|v| v.split(',').filter_map(|e| {
                let p: Vec<&str> = e.split(':').collect();
                Some((p.first()?.parse().ok()?, p.get(1)?.parse().ok()?, p.get(2)?.parse().ok()?))
            }).collect::<Vec<_>>()).map(|mut v| { v.sort_by_key(|e: &(u64, usize, i32)| e.0); v }).unwrap_or_default());
            // Sorted schedule + cursor: O(1) per step instead of a full scan.
            static KI: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let mut ki = KI.load(std::sync::atomic::Ordering::Relaxed);
            while ki < ks.len() && ks[ki].0 < self.instruction_count { ki += 1; }
            KI.store(ki, std::sync::atomic::Ordering::Relaxed);
            for &(n, ch, v) in ks[ki..].iter().take_while(|e| e.0 == self.instruction_count) {
                {
                    if ch >= 100 { crate::peripherals::panel_encoder(ch - 100, v); }
                    else if ch >= 10 { crate::peripherals::panel_ladder(ch - 10, if v < 0 { None } else { Some(v) }); }
                    else { crate::peripherals::set_adc_key(ch, if v < 0 { None } else { Some(v as u16) }); }
                    eprintln!("[KEYS] insn {} ADC ch{} = {}", n, ch, v);
                }
            }
        }
    }

    /// True when the instruction at `pc` of the active thread needs none of
    /// the per-PC handling of `step_body` (hooks, breakpoints, HLE entries
    /// and scans, ROM API stubs / intercepts), so `fast_run` may execute it.
    #[inline]
    fn fast_pc_ok(&self, pc: u32) -> bool {
        let b = ((pc >> 2) & 0xFFFF) as usize;
        if self.pc_filter[b >> 6] >> (b & 63) & 1 != 0 { return false; }
        if (0x8000_1FFC..0x8000_2400).contains(&pc) { return false; }
        // METAEMU_FWLOG hooks the logger entries in step_body: keep those two
        // PCs on the full path so the logger also works with the JIT on.
        if env_on!("METAEMU_FWLOG") { let (e, l) = Self::fwlog_pcs(); if pc == e || pc == l { return false; } }
        if env_on!("METAEMU_KDUMP") {
            static KPCS: std::sync::OnceLock<Vec<u32>> = std::sync::OnceLock::new();
            let k = KPCS.get_or_init(|| std::env::var("METAEMU_KDUMP").ok().map(|v| v.split(',')
                .filter_map(|e| u32::from_str_radix(e.split(':').next()?, 16).ok()).collect()).unwrap_or_default());
            if k.contains(&pc) { return false; }
        }
        self.hle_fast_ok(pc)
    }

    /// Block execution (METAEMU_JIT=1): after a full step, keep executing the
    /// active thread's following instructions with only the bookkeeping a
    /// plain instruction needs (same prologue, decoded-instruction cache,
    /// exec, flow, counters). Any instruction that needs the full per-PC
    /// handling runs through `step_body` and ends the block, so every side
    /// effect happens exactly once. Step 2 of docs/JIT.md: the block runner
    /// the Cranelift code will plug into.
    fn fast_run(&mut self) -> Result<StopReason> {
        for turn in 0..64 {
            // The first prologue was run by `step`.
            if turn > 0 {
                if self.slice_left == 0 || crate::peripherals::soft_reset_pending() { break; }
                self.step_prologue();
            }
            let t = self.active_thread as usize;
            if !self.threads[t].running || self.threads[t].halted { return Ok(StopReason::Halt); }
            let pc = self.threads[t].regs.pc;
            let ici = ((pc >> 2) & 0xFFFF) as usize;
            let e = self.icache[ici];
            if !self.fast_pc_ok(pc) {
                let r = self.step_body()?;
                self.jit_stats.0 += 1;
                if r != StopReason::None { return Ok(r); }
                continue;
            }
            if !(self.icache_on && e.0 == pc && e.3 == self.memory.code_gen[(pc >> 12) as usize] && e.4 == self.memory.code_epoch) {
                let r = self.step_body()?;
                self.jit_stats.0 += 1;
                if r != StopReason::None { return Ok(r); }
                continue;
            }
            let (insn, tpl) = (e.1, e.2);
            if self.instruction_count % 4096 == 0 && !self.itc_pending.is_empty() { self.itc_retry_pending()?; }
            if !self.itc_deferred.is_empty() && self.instruction_count % 64 == 0 { self.itc_flush_deferred()?; }
            if self.instruction_count % 2048 == 0 { self.cdmcu_poll()?; }
            if self.trace_enabled { self.trace.push((t as u8, pc, insn)); }
            self.idle_skip();
            if self.jit_native && self.instruction_count >= self.keys_until {
                self.jit_sync_ok = true;
                let done = self.jit_try_native(t, pc, ici);
                self.jit_sync_ok = false;
                if let Some(n) = done {
                    self.jit_stats.1 += n as u64;
                    if !crate::env_flag!("METAEMU_JIT_NO_CHAIN") { self.jit_chain(t); }
                    continue;
                }
            }
            if crate::env_flag!("METAEMU_JIT_MISS_STATS") {
                if let Some(tp) = tpl {
                    jit_miss_note(tp, self.instruction_count);
                    if crate::env_flag!("METAEMU_JIT_MISS_PC") {
                        static P: std::sync::Mutex<Option<HashMap<u32, u64>>> = std::sync::Mutex::new(None);
                        let mut g = P.lock().unwrap();
                        let h = g.get_or_insert_with(HashMap::new);
                        *h.entry(pc).or_insert(0) += 1;
                        if self.instruction_count % 100_000_000 < 64 && h.len() > 0 {
                            let mut v: Vec<_> = h.iter().map(|(a, b)| (*a, *b)).collect();
                            v.sort_unstable_by(|a, b| b.1.cmp(&a.1));
                            for (p, n) in v.iter().take(12) {
                                let i = jit_idx(*p);
                                let tr = self.jit_traces[i].as_ref().map(|t| (t.pc, t.n));
                                eprintln!("[MISSPC] {:08x} {} hot={} fail={:x?} tr={:x?} fastok={} insn={:08x}", p, n, self.jit_hot[i], self.jit_fail[i], tr, self.fast_pc_ok(*p), self.memory.read32(*p).unwrap_or(0));
                            }
                            h.clear();
                        }
                    }
                    if crate::env_flag!("METAEMU_JIT_MISS_DETAIL") && matches!(tp.enc, Enc::MovU2U | Enc::Alu | Enc::GetSet | Enc::Swap) && tp.ty == InsnType::Gp {
                        static D: std::sync::Mutex<Option<HashMap<String, u64>>> = std::sync::Mutex::new(None);
                        let mut g = D.lock().unwrap();
                        let h = g.get_or_insert_with(HashMap::new);
                        let covered = crate::jit::decode(insn, pc, tp).is_some();
                        let key = match tp.enc {
                            Enc::Swap => format!("Swap du={} dn={} su={} sn={} cond={} w={:08x} cov={}", (insn >> 5) & 0xf, (insn >> 14) & 31, (insn >> 10) & 0xf, (insn >> 19) & 31, tp.cond, insn, covered),
                            Enc::MovU2U => format!("MovU2U du={} dn={} su={} sn={} cond={} cov={}", (insn >> 5) & 0xf, (insn >> 14) & 31, (insn >> 10) & 0xf, (insn >> 19) & 31, tp.cond, covered),
                            Enc::Alu => format!("Alu {} major={} imm={} cond={} setf={} o2r={} tcond={} cov={}", tp.name, tp.opc >> 28, (insn >> 25) & 1, (insn >> 26) & 1, (insn >> 27) & 1, insn & 1, tp.cond, covered),
                            _ => format!("GetSet {} ru={} rn={} bu={} bn={} cov={}", tp.name, (insn >> 1) & 0xf, (insn >> 19) & 31, (insn >> 5) & 3, (insn >> 14) & 31, covered),
                        };
                        *h.entry(key).or_insert(0) += 1;
                        if self.instruction_count % 50_000_000 < 64 {
                            let mut v: Vec<_> = h.iter().collect();
                            v.sort_unstable_by(|a, b| b.1.cmp(a.1));
                            for (k, n) in v.iter().take(25) { eprintln!("[MISSD] {} {}", n, k); }
                            h.clear();
                        }
                    }
                }
            }
            let flow = match tpl {
                None => Flow::Stop("no matching opcode template".into()),
                Some(tp) => self.exec(insn, pc, tp)?,
            };
            self.pending_cycles = match (&flow, tpl) {
                (Flow::Jump(_), Some(tp)) => self.insn_cycles(tp, insn, true),
                (_, Some(tp)) => self.insn_cycles(tp, insn, false),
                _ => 1,
            };
            if crate::env_flag!("METAEMU_CYC_STATS") { cyc_note(tpl.map_or("none", |t| t.name), 1, self.pending_cycles as u64, self.instruction_count); }
            match flow {
                Flow::Next => {
                    let r = &mut self.threads[t].regs;
                    let mut np = pc.wrapping_add(4);
                    if r.ct[8] != 0 && pc == r.ct[9] && r.ct[10] != 0 {
                        r.ct[10] -= 1;
                        np = r.ct[8];
                    } else if r.ct[5] != 0 && pc == r.ct[6] && r.ct[7] != 0 {
                        r.ct[7] -= 1;
                        np = r.ct[5];
                    }
                    r.pc = np;
                }
                Flow::Jump(a) => self.threads[t].regs.pc = a,
                Flow::Stop(what) => {
                    let name = self.decode.get(insn).map(|t| t.name).unwrap_or("?");
                    self.last_fault = Some(Fault { pc, insn, what: format!("{} ({})", what, name) });
                    self.stop_reason = StopReason::InvalidInstruction(insn);
                    return Ok(self.stop_reason);
                }
            }
            self.instruction_count += 1;
            self.cycle_count += self.pending_cycles as u64; self.thread_cycles[self.active_thread as usize & 3] += self.pending_cycles as u64;
            self.jit_stats.0 += 1;
        }
        Ok(StopReason::None)
    }

    /// Trace chaining: after a native trace, run the following compiled
    /// traces of the same thread directly, without the per-step prologue,
    /// inside the current 64-instruction window. The slice is consumed as the
    /// prologue would (1 per trace + n-1 inside), the core cycles of the whole
    /// chain go to `pending_cycles` (TXTIMER sees them at the next prologue),
    /// and the chain stops on a redirect/error, a pending trigger on any
    /// thread, a hardware lock, a soft reset, a PC that needs the full path,
    /// or a PC without a valid trace. Trigger/timer checks are thus delayed by
    /// at most one window (same order as METAEMU_IRQ_BATCH).
    fn jit_chain(&mut self, t: usize) {
        static SH: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
        let sh = *SH.get_or_init(|| std::env::var("METAEMU_JIT_CHAIN_WIN").ok().and_then(|v| v.parse::<u32>().ok()).map(|v| v.max(2).next_power_of_two().trailing_zeros()).unwrap_or(6));
        let win = (self.instruction_count - 1) >> sh;
        let mut acc = self.pending_cycles;
        let mut links = 0u64;
        loop {
            if self.jit_chain_stop || self.slice_left == 0 || crate::peripherals::soft_reset_pending() { break; }
            if self.instruction_count >> sh != win || self.instruction_count & ((1u64 << sh) - 1) == 0 { break; }
            if self.threads.iter().any(|th| th.regs.tr[2] != 0) { break; }
            let pc = self.threads[t].regs.pc;
            let ici = ((pc >> 2) & 0xFFFF) as usize;
            let jix = self.jit_slot(pc);
            let (gen, epoch) = (self.memory.code_gen[(pc >> 12) as usize], self.memory.code_epoch);
            if self.jit_keys[jix] != (pc, gen, epoch) { break; }
            if !self.fast_pc_ok(pc) || self.jit_traces[jix].as_ref().map_or(true, |t| t.sync) { break; }
            if self.trace_enabled { let w = self.icache[ici].1; self.trace.push((t as u8, pc, w)); }
            self.slice_left -= 1;
            match self.jit_try_native(t, pc, ici) {
                Some(n) => { self.jit_stats.1 += n as u64; acc += self.pending_cycles; links += 1; }
                None => { self.slice_left += 1; break; }
            }
        }
        self.jit_chain_stop = false;
        self.pending_cycles = acc;
        self.jit_chain_links += links;
    }

    /// Run (or build, once hot) the native trace at `pc`. Returns the number
    /// of instructions executed natively, None to interpret this instruction.
    fn jit_try_native(&mut self, t: usize, pc: u32, ici: usize) -> Option<u32> {
        let r = self.jit_try_native2(t, pc, ici);
        if crate::env_flag!("METAEMU_JIT_WHY") {
            static W: [std::sync::atomic::AtomicU64; 8] = [const { std::sync::atomic::AtomicU64::new(0) }; 8];
            let why = if r.is_some() { 0 } else { JIT_WHY.with(|w| w.get()) };
            W[why].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if W.iter().map(|x| x.load(std::sync::atomic::Ordering::Relaxed)).sum::<u64>() >= 100_000 {
                eprintln!("[JITWHY] ok={} fail={} cold={} txl={} k0={} slice={}", W[0].swap(0, std::sync::atomic::Ordering::Relaxed), W[1].swap(0, std::sync::atomic::Ordering::Relaxed), W[2].swap(0, std::sync::atomic::Ordering::Relaxed), W[3].swap(0, std::sync::atomic::Ordering::Relaxed), W[4].swap(0, std::sync::atomic::Ordering::Relaxed), W[5].swap(0, std::sync::atomic::Ordering::Relaxed));
            }
        }
        r
    }
    fn jit_try_native2(&mut self, t: usize, pc: u32, _ici: usize) -> Option<u32> {
        if self.jit_ram_epoch != self.memory.code_epoch {
            self.jit_ram_epoch = self.memory.code_epoch;
            self.jit_stamp += 1;
            self.jit_gen_ptr = self.memory.code_gen.as_ptr() as usize;
            self.jit_st_inline = (self.watch.is_empty() && self.pc_write_log.is_none() && self.memory.plain_writes()
                && !env_on!("METAEMU_TRACE_STRINGS") && !env_on!("METAEMU_JIT_NO_RAMST")) as u32;
            let w = if crate::env_flag!("METAEMU_JIT_NO_RAMLD") { Vec::new() } else { self.memory.ram_windows() };
            let z = (0u32, 0u32, std::ptr::null_mut::<u8>());
            let (b, l, p) = w.first().copied().unwrap_or(z);
            let (b2, l2, p2) = w.get(1).copied().unwrap_or(z);
            self.jit_ram_base = b; self.jit_ram_len = l; self.jit_ram_ptr = p as usize;
            let (b3, l3, p3) = w.get(2).copied().unwrap_or(z);
            self.jit_ram_base3 = b3; self.jit_ram_len3 = l3; self.jit_ram_ptr3 = p3 as usize;
            self.jit_ram_base2 = b2; self.jit_ram_len2 = l2; self.jit_ram_ptr2 = p2 as usize;
            if crate::env_flag!("METAEMU_JIT_RAM_TRACE") { eprintln!("[JITRAM] epoch {} window {:08x}+{:x}", self.jit_ram_epoch, b, l); }
        }
        let ici = self.jit_slot(pc);
        let why = |n: usize| JIT_WHY.with(|w| w.set(n));
        let gen = self.memory.code_gen[(pc >> 12) as usize];
        let epoch = self.memory.code_epoch;
        // Negative cache: no trace could be built at this pc for this page
        // generation / map epoch (retrying every hot period was pure cost).
        {
            let f = self.jit_fail[ici];
            if f.0 == pc && f.1 == gen && f.2 == epoch { why(1); return None; }
        }
        // Fast check by reference (a Trace is ~200 bytes).
        let hit = self.jit_keys[ici] == (pc, gen, epoch);
        if !hit { match self.jit_traces[ici].as_deref().map(|t| (t.pc, t.epoch)) {
            // Page written since compile: still valid if the code words are
            // unchanged (data next to code). Updated in place: other traces
            // may hold a link to it.
            Some((tpc, tep)) if tpc == pc && tep == epoch
                && self.jit_words[ici].iter().enumerate().all(|(k, &w)| self.memory.read32(pc.wrapping_add(4 * k as u32)).ok() == Some(w)) => {
                if let Some(tr) = self.jit_traces[ici].as_mut() { tr.gen = gen; }
                self.jit_keys[ici] = (pc, gen, epoch); self.jit_stats.3 += 1;
            }
            _ => {
                let h = &mut self.jit_hot[ici];
                *h = h.saturating_add(1);
                if *h < self.jit_hot_min { why(2); return None; }
                *h = 0;
                if !self.jit_install(ici, pc, gen, epoch) { why(1); return None; }
            }
        } }
        // The entry stays in place for the rest of this call (nothing below
        // rebuilds or evicts traces), so borrow it instead of copying ~200 B.
        // TXL hardware loop ending inside the trace (compiled before the loop
        // was known): cut it there and rebuild, once per loop end.
        {
            let tr = self.jit_traces[ici].as_deref()?;
            let last = pc.wrapping_add(4 * tr.n - 4);
            let r = &self.threads[t].regs;
            let inside = |a: u32| a >= pc && a < last;
            let end = if r.ct[8] != 0 && r.ct[10] != 0 && inside(r.ct[9]) { r.ct[9] }
                else if r.ct[5] != 0 && r.ct[7] != 0 && inside(r.ct[6]) { r.ct[6] } else { 0 };
            if end != 0 {
                if end & 3 != 0 || !self.jit_loop_ends.insert(end) { why(3); return None; }
                if !self.jit_install(ici, pc, gen, epoch) { why(1); return None; }
            }
        }
        self.jit_pending_err = None;
        let trp: *const crate::jit::Trace = self.jit_traces[ici].as_deref()?;
        let mut tr = unsafe { &*trp };
        let mut pc = pc;
        // METAEMU_JIT_TOP_FROM=<insn> (default 650 M), METAEMU_JIT_TOP_N=<rows> (default 20).
        static TOPCFG: std::sync::OnceLock<(u64, usize)> = std::sync::OnceLock::new();
        let (top_from, top_n) = *TOPCFG.get_or_init(|| (
            std::env::var("METAEMU_JIT_TOP_FROM").ok().and_then(|v| v.parse().ok()).unwrap_or(650_000_000),
            std::env::var("METAEMU_JIT_TOP_N").ok().and_then(|v| v.parse().ok()).unwrap_or(20)));
        if crate::env_flag!("METAEMU_JIT_TOP") && self.instruction_count >= top_from {
            static H: std::sync::Mutex<Option<(HashMap<u32, (u64, u32)>, u64)>> = std::sync::Mutex::new(None);
            let mut g = H.lock().unwrap();
            let (h, cnt) = g.get_or_insert_with(|| (HashMap::new(), 0));
            let e = h.entry(pc).or_insert((0, tr.n)); e.0 += 1; *cnt += 1;
            if *cnt % 20_000_000 == 0 {
                let mut v: Vec<_> = h.iter().map(|(p, (k, n))| (*k, *p, *n)).collect();
                v.sort_unstable_by(|a, b| b.cmp(a));
                let tot: u64 = v.iter().map(|x| x.0).sum();
                eprintln!("\n[JITTOP] {} calls, {} traces", tot, v.len());
                for (k, p, n) in v.iter().take(top_n) {
                    let last = self.memory.read32(p.wrapping_add(4 * (n - 1))).unwrap_or(0);
                    eprintln!("[JITTOP] {:08x} n={:2} calls={:9} ({:.1}%) last={:08x}", p, n, k, *k as f64 * 100.0 / tot as f64, last);
                    if crate::env_flag!("METAEMU_JIT_TOP_DIS") {
                        let r = &self.threads[t].regs;
                        eprintln!("[JITTOP]    txl1 {:08x}..{:08x} cnt {} txl2 {:08x}..{:08x} cnt {}", r.ct[5], r.ct[6], r.ct[7], r.ct[8], r.ct[9], r.ct[10]);
                        for i in 0..(*n + 2) {
                            let a = p.wrapping_add(4 * i);
                            let w = self.memory.read32(a).unwrap_or(0);
                            let tp = self.decode.get(w);
                            let cov = tp.map_or(false, |tp| crate::jit::decode(w, a, tp).is_some());
                            eprintln!("[JITTOP]    {:08x}: {:08x} {:<10} {:?}/{:?} cond={} cov={}", a, w, tp.map_or("?", |t| t.name), tp.map(|t| t.enc), tp.map(|t| t.ty), tp.map_or(false, |t| t.cond), cov);
                        }
                    }
                }
            }
        }
        let n = tr.n;
        // A trace may overrun the scheduler slice by up to n-1 instructions
        // (METAEMU_JIT_STRICT_SLICE=1: never).
        if self.slice_left < n - 1 && crate::env_flag!("METAEMU_JIT_STRICT_SLICE") { why(5); return None; }
        let mut end = pc.wrapping_add(4 * n);
        let mut last = end.wrapping_sub(4);
        {
            // TXL hardware loops: allowed only when the loop end is the last
            // instruction (the loop-back is applied below, as step_body does).
            let r = &self.threads[t].regs;
            let inside = |a: u32| a >= pc && a < last;
            if (r.ct[5] != 0 && r.ct[7] != 0 && inside(r.ct[6])) || (r.ct[8] != 0 && r.ct[10] != 0 && inside(r.ct[9])) { why(3); return None; }
        }
        let me = self as *mut MetaCpu as *mut u8;
        let mut tn = n;
        // Self-loops (the trace ends by branching / TXL-looping back to its own
        // start) iterate here without the per-step prologue, up to a budget of
        // instructions (IRQ latency of the same order as METAEMU_IRQ_BATCH /
        // the chain window); `pending_cycles` gets the whole run.
        static BUDGET: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        let budget = *BUDGET.get_or_init(|| std::env::var("METAEMU_JIT_LOOP_BUDGET").ok().and_then(|v| v.parse().ok()).unwrap_or(512));
        let link = !crate::env_flag!("METAEMU_JIT_NO_LINK");
        let (mut total, mut acc_cyc) = (0u64, 0u64);
        loop {
        let n = tn;
        #[cfg(feature = "jit")]
        let ret = unsafe { (tr.f)(&mut self.threads[t].regs as *mut RegisterFile, me, jit_trace_lookup as *const u8) };
        #[cfg(not(feature = "jit"))]
        return None;
        let (k, mut next) = ((ret >> 32) as u32, ret as u32);
        if let Some(e) = self.jit_err.take() {
            // The interpreter would have stopped on this instruction: run it
            // again through the normal path (after the k ops done natively).
            self.jit_pending_err = Some(e);
        }
        let redirected = self.jit_redirect.take();
        if redirected.is_some() || self.jit_pending_err.is_some() { self.jit_chain_stop = true; }
        if let Some(t) = redirected { next = t; }
        self.jit_sync_ok = false;
        if k == 0 { if total > 0 { break; } why(4); return None; } // first op not executed natively
        // Fallthrough past the last instruction: TXL2 (inner) then TXL1 loop-back.
        if redirected.is_none() && k == n && next == end {
            let r = &mut self.threads[t].regs;
            if r.ct[8] != 0 && last == r.ct[9] && r.ct[10] != 0 { r.ct[10] -= 1; next = r.ct[8]; }
            else if r.ct[5] != 0 && last == r.ct[6] && r.ct[7] != 0 { r.ct[7] -= 1; next = r.ct[5]; }
        }
        self.threads[t].regs.pc = next;
        let fall = pc.wrapping_add(4 * k);
        let next_for_cycles = if redirected.is_none() && k == n && (next == self.threads[t].regs.ct[8] || next == self.threads[t].regs.ct[5]) && next != end { end } else { next };
        let next = next;
        // Linked traces (METAEMU_JIT_LINK) return the total count over all the
        // traces run (k > n): charge the average cost per insn of the first one.
        let cyc = if k > n { ((tr.cycles as u64 * k as u64) / n.max(1) as u64) as u32 } else if redirected.is_some() { tr.taken[(k as usize).min(32)].max(tr.prefix[(k as usize).min(32)]) as u32 } else if next_for_cycles != fall { tr.taken[k as usize] as u32 } else if k < n { tr.prefix[k as usize] as u32 } else { tr.cycles };
        let n = k;
        let ic0 = self.instruction_count;
        self.instruction_count += n as u64;
        self.cycle_count += cyc as u64;
        self.thread_cycles[t & 3] += cyc as u64;
        self.pending_cycles = cyc;
        if crate::env_flag!("METAEMU_CYC_STATS") { cyc_note("<native>", n as u64, cyc as u64, self.instruction_count); }
        self.slice_left = self.slice_left.saturating_sub(n - 1);
        // Periodic work that fell on the skipped instructions (ic0, ic0+n-1].
        let (a, b) = (ic0, ic0 + n as u64 - 1);
        let crossed = |m: u64| if m.is_power_of_two() { (a ^ b) >= m && (a & !(m - 1)) != (b & !(m - 1)) } else { b / m != a / m };
        // Nothing below is due more often than every min(irq_batch, 64) insns.
        if self.irq_batch != 8 || (a ^ b) >> 3 != 0 {
        if crossed(0x400) { self.memory.poll_masters(); }
        if crossed(0x40) { self.memory.now_us = self.emulated_us(); self.memory.poll_deferred_dma(); crate::peripherals::panel_tick_at(self.memory.now_us); if crate::peripherals::encoders_pending() { self.read_encoder_block(); } }
        if crossed(self.irq_batch) { self.tick_irq_sources(); self.deliver_irqs(); }
        if crossed(4096) && !self.itc_pending.is_empty() { let _ = self.itc_retry_pending(); }
        if crossed(64) && !self.itc_deferred.is_empty() { let _ = self.itc_flush_deferred(); }
        if crossed(2048) { let _ = self.cdmcu_poll(); }
        }
        total += n as u64;
        acc_cyc += cyc as u64;
        // Trace linking: continue with the trace compiled at `next` (any target,
        // not only a self-loop) without returning to the block runner, under
        // the same conditions the chain/self-loop used: no error, slice left,
        // no hardware lock / soft reset / pending trigger, an instruction budget,
        // a PC that needs no per-step handling, and no TXL loop end inside it.
        let th_ok = { let th = &self.threads[t]; th.running && !th.halted && !th.regs.waiting };
        let common = th_ok && self.jit_pending_err.is_none() && total < budget && self.slice_left > 0
            && !crate::peripherals::soft_reset_pending() && self.threads.iter().all(|th| th.regs.tr[2] == 0);
        if !common { break; }
        if next == pc && redirected.is_none() && n == tn && total + tn as u64 <= budget {
            self.slice_left -= 1;
            continue;
        }
        if !link { break; }
        let (lpc, lptr, lst) = tr.link.get();
        let lptr = lptr as *const crate::jit::Trace;
        let ntp: *const crate::jit::Trace = if lpc == next && lst == self.jit_stamp && self.jit_ram_epoch == self.memory.code_epoch && self.instruction_count < self.hle_scan_due() && {
            let l = unsafe { &*lptr };
            l.gen == self.memory.code_gen[(next >> 12) as usize]
        } { lptr } else {
            let jix = self.jit_slot(next);
            let g2 = self.memory.code_gen[(next >> 12) as usize];
            if self.jit_keys[jix] != (next, g2, self.memory.code_epoch) || !self.fast_pc_ok(next) { break; }
            let Some(nt) = self.jit_traces[jix].as_deref() else { break };
            if nt.sync { break; }
            tr.link.set((next, nt as *const crate::jit::Trace as usize, self.jit_stamp));
            nt
        };
        let nt = unsafe { &*ntp };
        let (nend, nlast) = (next.wrapping_add(4 * nt.n), next.wrapping_add(4 * nt.n).wrapping_sub(4));
        {
            let r = &self.threads[t].regs;
            let inside = |a: u32| a >= next && a < nlast;
            if (r.ct[5] != 0 && r.ct[7] != 0 && inside(r.ct[6])) || (r.ct[8] != 0 && r.ct[10] != 0 && inside(r.ct[9])) { break; }
        }
        if total + nt.n as u64 > budget { break; }
        pc = next; tr = nt; tn = nt.n; end = nend; last = nlast;
        self.slice_left -= 1;
        }
        // METAEMU_JIT_PROF=from:every (decimal insns): instructions run natively per
        // (thread, trace start), printed and cleared every `every` instructions.
        // Unlike METAEMU_PCSAMPLE it leaves the JIT on.
        if crate::env_flag!("METAEMU_JIT_PROF") {
            static CFG: std::sync::OnceLock<(u64, u64)> = std::sync::OnceLock::new();
            let (from, every) = *CFG.get_or_init(|| std::env::var("METAEMU_JIT_PROF").ok()
                .and_then(|v| { let (a, b) = v.split_once(':')?; Some((a.parse().ok()?, b.parse().ok()?)) }).unwrap_or((0, 200_000_000)));
            static H: std::sync::Mutex<Option<(HashMap<(usize, u32), u64>, u64)>> = std::sync::Mutex::new(None);
            if self.instruction_count >= from {
                let mut g = H.lock().unwrap();
                let (h, next) = g.get_or_insert_with(|| (HashMap::new(), self.instruction_count + every));
                *h.entry((t, pc)).or_insert(0) += total;
                if self.instruction_count >= *next {
                    *next = self.instruction_count + every;
                    let mut v: Vec<_> = h.iter().map(|(k, n)| (*n, *k)).collect();
                    v.sort_unstable_by(|a, b| b.cmp(a));
                    eprintln!("\n[JITPROF] insn {} t={:.2}s native {:.1}%", self.instruction_count, self.emulated_us() as f64 / 1e6, v.iter().map(|x| x.0).sum::<u64>() as f64 * 100.0 / every as f64);
                    for (n, (th, p)) in v.iter().take(40) { eprintln!("[JITPROF] T{} {:08x} {:.2}%", th, p, *n as f64 * 100.0 / every as f64); }
                    h.clear();
                }
            }
        }
        self.pending_cycles = acc_cyc.min(u32::MAX as u64) as u32;
        Some(total as u32)
    }

    /// Slot of the trace at `pc`: its home slot, or the neighbour when the
    /// home is taken by a trace of another address.
    #[inline]
    fn jit_slot(&self, pc: u32) -> usize {
        let i = jit_idx(pc);
        let k = self.jit_keys[i].0;
        if k == pc || k == 1 { return i; }
        i ^ 1
    }

    /// Build the trace at `pc` into slot `ici`; false = not compilable
    /// (remembered in the negative cache).
    fn jit_install(&mut self, ici: usize, pc: u32, gen: u32, epoch: u32) -> bool {
        self.jit_stamp += 1;
        match self.jit_build(pc, gen, epoch) {
            Some(tr) => {
                self.jit_words[ici] = (0..tr.n).map(|k| self.memory.read32(pc.wrapping_add(4 * k)).unwrap_or(0)).collect();
                self.jit_traces[ici] = Some(Box::new(tr));
                self.jit_keys[ici] = (pc, gen, epoch);
                true
            }
            None => {
                self.jit_traces[ici] = None;
                self.jit_keys[ici] = (1, 0, 0);
                self.jit_fail[ici] = (pc, gen, epoch);
                false
            }
        }
    }

    /// Every address the memory instruction `w` touches is plain RAM.
    fn jit_mem_plain(&self, w: u32, tp: &Template) -> bool {
        let (f19, f14, f9) = ((w >> 19) & 31, (w >> 14) & 31, (w >> 9) & 31);
        let reg = |u: u32, n: u32| self.rd(u, n).unwrap_or(0);
        let plain = |a: u32, len: u32| {
            let z = a.wrapping_add(len - 1);
            a >= 0x8000_0000 && z >= a && self.memory.is_plain_mem(a) && self.memory.is_plain_mem(z)
        };
        match tp.enc {
            Enc::GetSet => {
                let size = match (w >> 24) & 5 { 5 => 8, 4 => 4, 1 => 2, _ => 1 };
                let bu = short_unit(w >> 5);
                let off = if (w >> 25) & 1 != 0 { (sext((w >> 8) & 0x3f, 6) * size as i32) as u32 } else { reg(bu, f9) };
                let b = reg(bu, f14);
                plain(if (w >> 7) & 1 != 0 && w & 1 != 0 { b } else { b.wrapping_add(off) }, size)
            }
            Enc::GetSetExt => {
                let size = match (w >> 1) & 3 { 3 => 8, 2 => 4, 1 => 2, _ => 1 };
                plain(reg(short_unit(w >> 5), w & 1).wrapping_add((sext((w >> 7) & 0xfff, 12) * size as i32) as u32), size)
            }
            Enc::MgetMset => {
                let n = 1 + ((w >> 7) & 0x7f).count_ones();
                plain(reg(short_unit(w >> 5), f14), n * if (tp.opc >> 24) & 1 != 0 { 8 } else { 4 })
            }
            Enc::CondSet => plain(reg(short_unit(w >> 5), f14), match w & 0x201 { 0x201 => 8, 0x200 => 4, 1 => 2, _ => 1 }),
            Enc::Xfr => {
                if !tmpl_h11() || env_on!("METAEMU_XFR_PRE") { return false; }
                let size = if tp.name.starts_with("XFRL") { 8 } else { 4 };
                let (su, du) = (short_unit(w >> 2), short_unit(w));
                // Registers updated by the transfer must not feed its offsets.
                if (su, f14) == (su, f19) || (su, f14) == (du, f9) || (du, (w >> 4) & 31) == (du, f9) || (du, (w >> 4) & 31) == (su, f19) || (su, f19) == (du, f9) { return false; }
                let (mut s, so, mut d, d_o) = (reg(su, f19), reg(su, f14), reg(du, f9), reg(du, (w >> 4) & 31));
                for _ in 0..self.active_regs_ref().ct[3].wrapping_add(1).min(0x10000) {
                    if !plain(d, size) || !plain(s, size) { return false; }
                    if (w >> 27) & 1 != 0 { s = self.modwrap(su, s, s.wrapping_add(so)); }
                    if (w >> 26) & 1 != 0 { d = self.modwrap(du, d, d.wrapping_add(d_o)); }
                }
                true
            }
            _ => false,
        }
    }

    /// Collect the straight-line run at `pc` and compile it. Every instruction
    /// the emulator implements gets into a trace: translated, or as a call to
    /// the interpreter (`JitClass`), or alone when it needs a fresh prologue.
    fn jit_build(&mut self, pc: u32, gen: u32, epoch: u32) -> Option<crate::jit::Trace> {
        use crate::jit::{Ins, Op};
        let mut ops: Vec<Ins> = Vec::new();
        let (mut cycles, mut cycles_t) = (0u32, 0u32);
        let mut prefix = [0u16; 33];
        let mut taken = [0u16; 33];
        let mut sync = false;
        // Template definitions seen earlier in this trace win over the current ones.
        let mut defs: [Option<(u32, &'static Template)>; 16] = std::array::from_fn(|n| self.active_regs_ref().tdef(n));
        let cap = |c: u32| c.min(u16::MAX as u32) as u16;
        for k in 0..32u32 {
            let a = pc.wrapping_add(4 * k);
            if crate::env_flag!("METAEMU_JIT_BUILD_DBG") && k == 0 {
                let w = self.memory.read32(a).unwrap_or(0);
                let tp = self.decode.get(w);
                eprintln!("[JITB] {:08x} w={:08x} fastok={} plain={} tp={:?} dec={}", a, w, self.fast_pc_ok(a), self.memory.is_plain_mem(a), tp.map(|t| (t.name, t.enc)), tp.map_or(false, |t| crate::jit::decode(w, a, t).is_some()));
            }
            if a >> 12 != pc >> 12 || !self.fast_pc_ok(a) || !self.memory.is_plain_mem(a) { break; }
            let w = match self.memory.read32(a) { Ok(w) => w, Err(_) => break };
            let Some(tp) = self.decode.get(w) else { break };
            let loop_end = {
                let r = &self.threads[self.active_thread as usize].regs;
                (r.ct[5] != 0 && a == r.ct[6]) || (r.ct[8] != 0 && a == r.ct[9]) || self.jit_loop_ends.contains(&a)
            };
            let tpa = tp as *const Template as usize;
            let call = Op::Interp { w, pc: a, tp: tpa };
            let mut ends = false;
            if tp.enc == Enc::Dalu && tp.ty == InsnType::Dsp && w & 0x0200_0002 == 2 && tp.opc >> 28 != 9 && !tp.cond {
                defs[((w >> 9) & 0xf) as usize] = Some((w, tp));
            }
            let native = if tp.enc == Enc::Dtemplate {
                match defs[(tp.opc & 0xf) as usize] {
                    Some((dw, dtp)) if jit_dsp_ok() && !crate::env_flag!("METAEMU_JIT_NO_TMPL") => crate::jit::ext::template(w, tp, dw, dtp).map(|x| (0, Op::X(x))),
                    _ => None,
                }
            } else {
                crate::jit::decode(w, a, tp).map(|op| (0, op)).or_else(|| if crate::env_flag!("METAEMU_JIT_NO_EXT") { None } else { crate::jit::ext::decode(w, a, tp) })
            };
            let (cc, op) = match native {
                Some(x) => x,
                None => {
                    (0, match jit_class(w, tp) {
                        JitClass::Call => call,
                        JitClass::Tail => { ends = true; call }
                        JitClass::CallMem => Op::CallMem { w, pc: a, tp: tpa },
                        JitClass::Sync => { if k > 0 { break; } ends = true; sync = true; Op::Sync }
                    })
                }
            };
            prefix[ops.len()] = cap(cycles);
            ops.push(Ins { op, cc, w, tp: tpa });
            taken[ops.len()] = cap(cycles + self.insn_cycles(tp, w, true));
            // Calls, register jumps and SWAP with the PC always redirect
            // (unless conditional: then a side exit); loop-register writes end
            // the trace so that the next entry sees the new loop.
            let jumps = match op {
                Op::Call { .. } | Op::Jump { .. } => true,
                Op::Swap { a, b, .. } => a.is_none() || b.is_none(),
                Op::Branch { cc, rpt, .. } => cc == 0 && !rpt,
                _ => false,
            };
            ends |= jumps && cc == 0;
            // Loop registers (checked on entry) and trigger masks (seen by the
            // next prologue): last instruction of the trace, condition or not.
            ends |= match op {
                Op::X(crate::jit::Xop::CtSet { n, .. }) => crate::jit::ext::ct_loop(n),
                Op::Alu { dst: (U_CT, n), .. } | Op::Shift { dst: (U_CT, n), .. } => crate::jit::ext::ct_loop(n),
                Op::Mov { dst: (U_TR, _), .. } => true,
                Op::Swap { a, b, .. } => matches!(a, Some((U_TR, _))) || matches!(b, Some((U_TR, _))),
                _ => false,
            };
            cycles_t = cycles + self.insn_cycles(tp, w, jumps || matches!(op, Op::Branch { .. }));
            cycles += self.insn_cycles(tp, w, false);
            if ends || loop_end { break; }
        }
        if ops.is_empty() { return None; }
        if ops.len() < 33 { prefix[ops.len()] = cap(cycles); }
        #[cfg(feature = "jit")]
        {
            if self.jit_comp.is_none() { self.jit_comp = crate::jit::Compiler::new(jit_ld as *const u8, jit_st as *const u8, jit_range as *const u8, jit_exec as *const u8, jit_sync as *const u8, jit_cmem as *const u8, jit_trace_lookup as *const u8); }
            let f = self.jit_comp.as_mut()?.compile(pc, &ops)?;
            self.jit_stats.2 += 1;
            return Some(crate::jit::Trace { pc, n: ops.len() as u32, cycles, cycles_t, prefix, taken, gen, epoch, sync, link: std::cell::Cell::new((1, 0, 0)), f });
        }
        #[cfg(not(feature = "jit"))]
        None
    }

    /// Fetch, per-PC handling and execution of one instruction of the active
    /// thread (the part of a step after `step_prologue`).
    fn step_body(&mut self) -> Result<StopReason> {
        let t = self.active_thread as usize;
        if !self.threads[t].running || self.threads[t].halted {
            return Ok(StopReason::Halt);
        }
        let pc = self.threads[t].regs.pc;
        // METAEMU_PCSAMPLE=from:every (decimal insns): sample (thread, pc) every
        // `every` instructions after `from`; print the top 20 every 20M insns.
        if self.dbg_any {
            static CFG: std::sync::OnceLock<Option<(u64, u64)>> = std::sync::OnceLock::new();
            if let Some((from, every)) = *CFG.get_or_init(|| std::env::var("METAEMU_PCSAMPLE").ok().and_then(|v| { let (a, b) = v.split_once(':')?; Some((a.parse().ok()?, b.split(':').next()?.parse().ok()?)) })) {
                let win: u64 = std::env::var("METAEMU_PCSAMPLE").ok().and_then(|v| v.split(':').nth(2).and_then(|x| x.parse().ok())).unwrap_or(20_000_000);
                let ic = self.instruction_count;
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                static NEXTP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                use std::sync::atomic::Ordering::Relaxed;
                if ic >= from && ic >= NEXT.load(Relaxed) {
                    NEXT.store(ic + every, Relaxed);
                    static H: std::sync::Mutex<Option<HashMap<(usize, u32), u64>>> = std::sync::Mutex::new(None);
                    let mut g = H.lock().unwrap();
                    let h = g.get_or_insert_with(HashMap::new);
                    *h.entry((t, pc)).or_insert(0) += 1;
                    if ic >= NEXTP.load(Relaxed) {
                        NEXTP.store(ic + win, Relaxed);
                        let mut v: Vec<_> = h.iter().map(|(k, c)| (*c, *k)).collect();
                        v.sort_unstable_by(|a, b| b.cmp(a));
                        eprintln!("[PCSAMPLE] insn {} top:", ic);
                        for (i, th) in self.threads.iter().enumerate() {
                            eprintln!("[PCSAMPLE]   thread T{} running={} halted={} pc={:08x} rtp={:08x} txmaski={:08x} txstat={:08x?} timeri={} timer={} waiting={} wait_i={} istat={} idle_us={}", i, th.running, th.halted, th.regs.pc, th.regs.d1[4], th.regs.tr[3], &th.regs.tr[..4], th.regs.ct[13] as i32, th.regs.ct[4] as i32, th.regs.waiting, th.regs.wait_i, th.regs.istat, self.idle_us);
                        }
                        for (c, (th, p)) in v.iter().take(20) { eprintln!("[PCSAMPLE]   T{} {:08x} {}", th, p, c); }
                        h.clear();
                    }
                }
            }
        }
        // Execute any custom fix hooks registered at this PC.
        let pcbit = ((pc >> 2) & 0xFFFF) as usize;
        let pc_flagged = self.pc_filter[pcbit >> 6] >> (pcbit & 63) & 1 != 0;
        if pc_flagged {
        if let Some(mut hook) = self.fix_hooks.remove(&pc) {
            hook(self);
            self.fix_hooks.insert(pc, hook);
        }
        }
        if !pc_flagged {} else if let Some(bp) = self.breakpoints.get_mut(&pc) {
            if bp.enabled && !self.single_step {
                bp.hit_count += 1;
                self.stop_reason = StopReason::Breakpoint;
                return Ok(self.stop_reason);
            }
        }
        let ici = ((pc >> 2) & 0xFFFF) as usize;
        let gen = self.memory.code_gen[(pc >> 12) as usize];
        let epoch = self.memory.code_epoch;
        let e = self.icache[ici];
        let ic_hit = self.icache_on && e.0 == pc && e.3 == gen && e.4 == epoch;
        let ic_tpl = if ic_hit { Some(e.2) } else { None };
        let insn = if ic_hit { Ok(e.1) } else { self.memory.read32(pc) };
        let insn = match insn {
            Ok(v) => {
                if !ic_hit && self.icache_on && pc & 3 == 0 && self.memory.is_plain_mem(pc) {
                    let tp = self.decode.get(v);
                    self.icache[ici] = (pc, v, tp, gen, epoch);
                }
                v
            }
            Err(e) => {
                self.last_fault = Some(Fault { pc, insn: 0, what: format!("instruction fetch: {}", e) });
                self.stop_reason = StopReason::Exception(ExceptionKind::MemoryFault);
                return Ok(self.stop_reason);
            }
        };
        // Instruction trace with disassembly (opt-in: METAEMU_TRACE_INSN)
        // METAEMU_CALLWATCH=addr[,addr...] (hex): log entries to these PCs with
        // caller (D1RtP) and the first three arguments.
        if self.dbg_any {
            static CW: std::sync::OnceLock<Vec<u32>> = std::sync::OnceLock::new();
            let cw = CW.get_or_init(|| std::env::var("METAEMU_CALLWATCH").ok().map(|v| v.split(',')
                .filter_map(|x| u32::from_str_radix(x.trim().trim_start_matches("0x"), 16).ok()).collect()).unwrap_or_default());
            if !self.call_pending.is_empty() {
                let sp = self.active_regs_ref().a0[0];
                if let Some(i) = self.call_pending.iter().position(|c| c.thread == t as u8 && c.ret == pc && c.sp == sp) {
                    let c = self.call_pending.swap_remove(i);
                    let r = self.active_regs_ref();
                    if !env_on!("METAEMU_CALLWATCH_QUIET") {
                        eprintln!("[RET]  T{} {:08x} -> {:08x} (obj {:08x}, {} insns) insn={}", t, c.func, r.d0[0], c.args[0], self.instruction_count - c.insn, self.instruction_count);
                    }
                }
            }
            if !cw.is_empty() && cw.contains(&pc) {
                let r = self.active_regs_ref();
                // ABI: D1Ar1=D1.3, D0Ar2=D0.3, D1Ar3=D1.2, D0Ar4=D0.2, D1Ar5=D1.1
                let args = [r.d1[3], r.d0[3], r.d1[2], r.d0[2], r.d1[1]];
                let (ret, sp) = (r.d1[4], r.a0[0]);
                if !env_on!("METAEMU_CALLWATCH_QUIET") {
                    eprintln!("[CALL] T{} {:08x} from {:08x} args {:08x} {:08x} {:08x} {:08x} {:08x} sp={:08x} insn={}", t, pc, ret, args[0], args[1], args[2], args[3], args[4], sp, self.instruction_count);
                }
                self.call_pending.push(PendingCall { thread: t as u8, func: pc, ret, sp, args, insn: self.instruction_count });
            }
        }
        // Clean-room ROM API slot branches live at 0x80001FFC + slot. Record the
        // slot a thread took so a hit on _rom_api_unimpl (0x80002314) names it.
        if (0x8000_1FFC..0x8000_2314).contains(&pc) {
            self.last_rom_slot[t as usize] = pc - 0x8000_1FFC;
            // METAEMU_ROM_STRTRACE=<substr> (diagnostic; use with METAEMU_NO_JIT=1):
            // log ROM API slot entries whose first three args point to a C
            // string containing <substr>, with caller and the strings.
            if env_on!("METAEMU_ROM_STRTRACE") {
                static NEEDLE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
                let nd = NEEDLE.get_or_init(|| std::env::var("METAEMU_ROM_STRTRACE").unwrap_or_default().into_bytes());
                let r = self.active_regs_ref();
                let (ret, args) = (r.d1[4], [r.d1[3], r.d0[3], r.d1[2]]);
                let rs = |a: u32| -> Vec<u8> { let mut v = Vec::new(); for i in 0..96u32 { match self.memory.read8(a.wrapping_add(i)) { Ok(0) | Err(_) => break, Ok(c) => v.push(c) } } v };
                let ss: Vec<Vec<u8>> = args.iter().map(|&a| rs(a)).collect();
                // "@<hex slot>" selects every call to that slot instead.
                let slot_sel = if nd.first() == Some(&b'@') { u32::from_str_radix(std::str::from_utf8(&nd[1..]).unwrap_or(""), 16).ok() } else { None };
                let hit = match slot_sel { Some(sl) => pc - 0x8000_1FFC == sl, None => !nd.is_empty() && ss.iter().any(|v| v.windows(nd.len()).any(|w| w == &nd[..])) };
                if hit {
                    let show = |v: &Vec<u8>| String::from_utf8_lossy(v).replace(|c: char| c.is_control(), ".");
                    eprintln!("[ROMSTR] slot {:#05x} T{} from {:08x} a1={:08x} \"{}\" a2={:08x} \"{}\" a3={:08x} \"{}\" insn={}",
                        pc - 0x8000_1FFC, t, ret, args[0], show(&ss[0]), args[1], show(&ss[1]), args[2], show(&ss[2]), self.instruction_count);
                }
            }
        }
        // METAEMU_TRACE_DRAIN: dump ABI regs at the FSB RX ISR entries
        // (class-20 = 0xB00FBFE4, class-43 = 0xB00FCDB8; arg1 = ctx in D1Ar1)
        // and at ROM slot 0x268 entries (0x80002264) from METAEMU_TRACE_DRAIN_FROM
        // insns on (FSB RX drain bring-up; capped). Also prints the dword at
        // [A0StP-8] (the drain's saved frame-header word). 0xB00FBFE4 is the
        // real runtime class-20 ISR; the old label 0xB009A8D8 was a stale load
        // base and never fired (see docs/AUDIO_RX_LOADBASE.md).
        if env_on!("METAEMU_TRACE_DRAIN") && (pc == 0x8000_2264 || pc == 0xB00F_BFE4 || pc == 0xB00F_CDB8) {
            use std::sync::atomic::{AtomicU32, AtomicU64};
            // Per-site classification (real runtime addresses, docs/AUDIO_RX_LOADBASE.md):
            //   rtP 0x800384c4 = descriptor/table-store caller (wants the ADDR; identity ok)
            //   rtP 0x8003854c = frame parser FUN_800384fc word reader (wants the next WORD); the ISR
            //                    drains via this when a frame arrives
            //   rtP 0x80038694 = FUN_8003865c word writer (reads a value, stores to channel data reg)
            //   rtP 0x800386fc = the drain caller the old stub keyed on
            //   pc 0xB00FBFE4/0xB00FCDB8 = the RX ISRs themselves (ctx in D1Ar1)
            let site: u32 = if pc == 0xB00F_BFE4 { 1 }
                else if pc == 0xB00F_CDB8 { 2 }
                else { match self.active_regs_ref().d1[4] {
                    0x8003_84c4 => 10,   // table/store (noise)
                    0x8003_854c => 20,   // frame parser word read
                    0x8003_8694 => 30,   // FUN_8003865c writer
                    0x8003_86fc => 40,   // old drain site
                    _          => 99, } };
            static C: [AtomicU32; 8] = [AtomicU32::new(0),AtomicU32::new(0),AtomicU32::new(0),
                AtomicU32::new(0),AtomicU32::new(0),AtomicU32::new(0),AtomicU32::new(0),AtomicU32::new(0)];
            let idx = match site { 1=>0, 2=>1, 10=>2, 20=>3, 30=>4, 40=>5, _=>6 };
            static TOTAL: AtomicU64 = AtomicU64::new(0);
            let tot = TOTAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let c = C[idx].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            // print a sample line for the interesting (non-table-store) sites, and a
            // rolling summary every power-of-two hits so the noise can't starve the log.
            if site != 10 && c < 12 {
                let r = self.active_regs_ref();
                let sp = r.a0[0];
                eprintln!("[DRAIN] T{} pc={:08x} rtP={:08x} d1ar1={:08x} d0ar3={:08x} d0ar5={:08x} sp={:08x} insn={}",
                    t, pc, r.d1[4], r.d1[3], r.d0[3], r.d1[1], sp, self.instruction_count);
            }
            if tot & (tot - 1) == 0 || tot % 100_000 == 0 {
                eprintln!("[DRAIN] total={} isr20={} isr43={} table={} frameparser={} writer3865c={} drain386fc={} other={}",
                    tot,
                    C[0].load(std::sync::atomic::Ordering::Relaxed),
                    C[1].load(std::sync::atomic::Ordering::Relaxed),
                    C[2].load(std::sync::atomic::Ordering::Relaxed),
                    C[3].load(std::sync::atomic::Ordering::Relaxed),
                    C[4].load(std::sync::atomic::Ordering::Relaxed),
                    C[5].load(std::sync::atomic::Ordering::Relaxed),
                    C[6].load(std::sync::atomic::Ordering::Relaxed));
            }
        }
        if self.instruction_count % 4096 == 0 && !self.itc_pending.is_empty() { self.itc_retry_pending()?; }
        if !self.itc_deferred.is_empty() && self.instruction_count % 64 == 0 { self.itc_flush_deferred()?; }
        if self.instruction_count % 2048 == 0 { self.cdmcu_poll()?; }
        // METAEMU_DUMP_AT=insn:addr:len (hex addr/len): hex-dump memory once.
        if self.dbg_any {
            static DA: std::sync::OnceLock<Option<(u64, u32, u32)>> = std::sync::OnceLock::new();
            if let Some((n, a, l)) = *DA.get_or_init(|| std::env::var("METAEMU_DUMP_AT").ok().and_then(|v| {
                let p: Vec<&str> = v.split(':').collect();
                Some((p.first()?.parse().ok()?, u32::from_str_radix(p.get(1)?, 16).ok()?, u32::from_str_radix(p.get(2)?, 16).ok()?))
            })) {
                if self.instruction_count == n {
                    for o in (0..l).step_by(16) {
                        let w: Vec<String> = (0..4).map(|k| format!("{:08x}", self.rd32(a + o + 4 * k))).collect();
                        eprintln!("[DUMP] {:08x}: {}", a + o, w.join(" "));
                    }
                }
            }
        }
        // HLE of hot arithmetic leaf routines (ROM division, libgcc, OpenSSL
        // bn_asm): see hle.rs.
        if let Some(r) = self.hle_step(t, pc) { return Ok(r); }
        // METAEMU_TRACE_ROMLIB=1: log the string helpers the USB file-type
        // lookup goes through. The firmware classifies a directory entry with
        // strrchr(name,'.') (slot 0x148) + strcasecmp(tail, ".mp3") (slot 0x120)
        // against the table at A1GbP+0xB8E8; the slot stubs are at
        // 0x80001FFC + slot, and the arguments are still live there.
        if pc == 0x8000_2144 || pc == 0x8000_211C {
            static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            if *ON.get_or_init(|| env_on!("METAEMU_TRACE_ROMLIB")) {
                let r = self.active_regs_ref();
                let (a, b) = (r.d1[3], r.d0[3]);
                if pc == 0x8000_2144 {
                    eprintln!("[ROMLIB] strrchr({:08x} {:?}, {:?}) cc={} T{}", a,
                        self.rd_cstr(a, 64), b as u8 as char, self.instruction_count, t);
                } else {
                    eprintln!("[ROMLIB] strcasecmp({:08x} {:?}, {:08x} {:?}) cc={} T{}", a,
                        self.rd_cstr(a, 64), b, self.rd_cstr(b, 64), self.instruction_count, t);
                }
            }
        }
        // ROM API libgcc soft-float double slots used by SDK <= 2.6 cores
        // (0015 V2.5.15/V2.6.17, 0052 V2.6.17). Identified from the call
        // sites (0015 V2.6.17 @0x40074A9C, @0x40351100): a double travels in a
        // register pair with the HIGH word in D1 (D1Ar1/D1Ar3/D1Re0) and the
        // LOW word in D0 (D0Ar2/D0Ar4/D0Re0), like the 64-bit integer helpers.
        //   0x004..0x09c: see rom_soft_float (table in docs/ROM_API_SLOTS.md)
        //   0x0a4 memmove(dst, src, n) (ring-buffer shift @0x403027FC)
        // Stubs at 0x80001FFC + slot. METAEMU_NO_ROM_DF=1 disables.
        if (0x8000_1FFC..0x8000_2100).contains(&pc) && !env_on!("METAEMU_NO_ROM_DF") {
            let slot = pc - 0x8000_1FFC;
            if slot == 0x0a4 {
                let r = self.active_regs_ref();
                let (dst, src, n, ret) = (r.d1[3], r.d0[3], r.d1[2], r.d1[4]);
                let buf: Vec<u8> = (0..n).map(|i| self.memory.read8(src.wrapping_add(i)).unwrap_or(0)).collect();
                for (i, b) in buf.iter().enumerate() { let _ = self.memory.write8(dst.wrapping_add(i as u32), *b); }
                let r = self.active_regs();
                r.d0[0] = dst; r.pc = ret;
                return Ok(StopReason::None);
            }
            if let Some((lo, hi)) = {
                let r = self.active_regs_ref();
                rom_soft_float(slot, [r.d1[3], r.d0[3], r.d1[2], r.d0[2]])
            } {
                let r = self.active_regs();
                r.d0[0] = lo;
                if let Some(hi) = hi { r.d1[0] = hi; }
                r.pc = r.d1[4];
                return Ok(StopReason::None);
            }
        }
        // ROM API slots 0x2F8 / 0x2FC: UART open(cfg) / write(handle, len,
        // buf, done_cb) (sdk/docs/INPUT_SEARCH.md). The 0286 core uses them
        // for the CD-drive MCU link (UART0, 19200 baud) as soon as the CD
        // source is selected; unimplemented they spun in _rom_api_unimpl and
        // froze the UI. Open returns 0; write logs the bytes (no device is
        // attached yet) and tail-calls the completion callback, which
        // returns straight to the caller. METAEMU_NO_ROM_UART=1 disables.
        if (pc == 0x8000_22F4 || pc == 0x8000_22F8) && !env_on!("METAEMU_NO_ROM_UART") {
            let r = self.active_regs_ref();
            let (cfg, len, buf, cb, ret) = (r.d1[3], r.d0[3], r.d1[2], r.d0[2], r.d1[4]);
            if pc == 0x8000_22F4 { self.cdmcu_open(t, cfg); } else { self.cdmcu_write(buf, len); }
            let r = self.active_regs();
            r.d0[0] = 0;
            r.pc = if pc == 0x8000_22F8 && cb >= 0x8000_0000 { cb } else { ret };
            return Ok(StopReason::None);
        }
        // ROM API slot 0x280: inter-thread channel transport (see itc_request).
        if pc == 0x8000_227C && !env_on!("METAEMU_NO_ITC") {
            let (r0, r1) = self.itc_request(t)?;
            let r = self.active_regs();
            r.d0[0] = r0; r.d1[0] = r1;
            r.pc = r.d1[4];
            return Ok(StopReason::None);
        }
        // METAEMU_FWLOG=1 (0286 core, opt-in): firmware logger. 0x8003DE50 =
        // log_enabled(module, level) -> forced true; 0x8003E520 =
        // log(module, level, fmt, ...) -> printed here (register varargs only).
        if env_on!("METAEMU_FWLOG") && (pc == Self::fwlog_pcs().0 || pc == Self::fwlog_pcs().1) {
            let r = self.active_regs_ref();
            let (m, lvl, fmt, ret) = (r.d1[3], r.d0[3], r.d1[2], r.d1[4]);
            let va = [r.d0[2], r.d1[1], r.d0[1]];
            if pc == Self::fwlog_pcs().1 {
                let msg = self.fwlog_format(fmt, &va);
                eprintln!("[FWLOG] T{} m{} l{} insn={} {}", t, m, lvl, self.instruction_count, msg.trim_end());
            }
            let r = self.active_regs();
            r.d0[0] = 1; r.pc = ret;
            return Ok(StopReason::None);
        }
        // A thread that enters the trap never comes back: say so once per slot,
        // or it only shows up as a saturated CPU.
        if pc == 0x8000_2314 {
            let slot = self.last_rom_slot[t as usize];
            static SEEN: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());
            let mut seen = SEEN.lock().unwrap();
            if !seen.contains(&slot) {
                seen.push(slot);
                eprintln!("[ROM] T{} stuck: ROM API slot {:#05x} not implemented, called from {:08x}", t, slot, self.active_regs_ref().d1[4]);
            }
        }
        // METAEMU_ROM_UNIMPL_RET0=1 (diagnostic, opt-in): an unimplemented ROM
        // API slot returns 0 instead of spinning, logging slot/caller/args once
        // per (slot, caller), so one run lists every missing slot.
        if pc == 0x8000_2314 && env_on!("METAEMU_ROM_UNIMPL_RET0") {
            let slot = self.last_rom_slot[t as usize];
            let r = self.active_regs_ref();
            let (ret, args) = (r.d1[4], [r.d1[3], r.d0[3], r.d1[2], r.d0[2], r.d1[1], r.d0[1]]);
            if self.rom_unimpl_seen.insert((slot, ret)) {
                eprintln!("[ROMAPI] unimplemented slot {:#05x} T{} from {:08x} args {:08x} {:08x} {:08x} {:08x} {:08x} {:08x} insn={}",
                    slot, t, ret, args[0], args[1], args[2], args[3], args[4], args[5], self.instruction_count);
            }
            let r = self.active_regs();
            r.d0[0] = 0; r.d1[0] = 0;
            r.pc = ret;
            return Ok(StopReason::None);
        }
        let trace_from = if !self.dbg_any { u64::MAX } else {
            static TF: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
            *TF.get_or_init(|| std::env::var("METAEMU_TRACE_FROM").ok().and_then(|v| v.parse().ok()).unwrap_or(u64::MAX))
        };
        if self.dbg_any {
            static TR: std::sync::OnceLock<Option<(u64, u64)>> = std::sync::OnceLock::new();
            if let Some((f, t2)) = *TR.get_or_init(|| std::env::var("METAEMU_TRACE_REGS").ok().and_then(|v| { let p: Vec<&str> = v.split(':').collect(); Some((p.first()?.parse().ok()?, p.get(1)?.parse().ok()?)) })) {
                if self.instruction_count >= f && self.instruction_count <= t2 && t == 0 {
                    let tmpl = self.decode.get(insn);
                    let nm = tmpl.map(|t| t.name).unwrap_or("?");
                    let args = tmpl.map(|t| Self::disasm_args(t, insn, pc)).unwrap_or_default();
                    let r = self.active_regs_ref();
                    eprintln!("RG {:08x} {:08x} {:6} {:28} | D0 {:08x?} | D1 {:08x?} | acc0 {:x} rd={}", pc, insn, nm, args, &r.d0[..16], &r.d1[..16], r.acc[0][0], r.rd_fifo.borrow().len());
                }
            }
        }
        if self.dbg_any && (env_on!("METAEMU_TRACE_INSN") || self.instruction_count >= trace_from) {
            let tmpl = self.decode.get(insn);
            let mnemonic = tmpl.map(|t| t.name).unwrap_or("?");
            let args = tmpl.map(|t| Self::disasm_args(t, insn, pc)).unwrap_or_default();
            eprintln!("INSN T{} {:08x}: {:08x}  {:12} {}", t, pc, insn, mnemonic, args);
        }
        trace!("T{} {:08x}: {:08x}", t, pc, insn);
        if self.profile.is_some() {
            static PF: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
            let from = *PF.get_or_init(|| std::env::var("METAEMU_PROFILE_FROM").ok().and_then(|v| v.parse().ok()).unwrap_or(0));
            if self.instruction_count >= from { if let Some(p) = self.profile.as_mut() { *p.entry((t as u8, pc)).or_insert(0) += 1; } }
        }
        if self.trace_enabled { self.trace.push((t as u8, pc, insn)); }

        // Strada 1: when every running thread is spinning in kernel/ROM code (or
        // blocked) with no pending trigger, jump the timebase to the next timer
        // expiry so the firmware's own scheduler runs the ready task. idle_skip
        // self-gates (returns early unless all_blocked) and rate-limits via
        // idle_skip_pause, so this is a no-op during normal execution.
        self.idle_skip();

        // FSB RX drain helper: ROM slot 0x268 (0x80002264) called from
        // 0x800386f8 (return 0x800386fc) inside the drain 0x800386AC.
        // Evidence (METAEMU_TRACE_DRAIN): arg1 = ring slot ptr
        // (ctx+0x128+80 base + chan<<5, 32-byte slots), arg2 = frame
        // header word; the return value is compared against the header
        // (terminator). The real ROM helper reads the next word from the
        // channel data-register FIFO into the slot; our identity
        // _rom_bus_addr returns the slot address, which never equals the
        // header, so frames never terminated and the RX handler was
        // never dispatched. Emulate just this call site: pop one word
        // from the MCP RX queue, store it at *slot, return it. Other
        // slot-0x268 callers (poll 0x80038628, table store 0xB0376A14,
        // DDR object 0xB04CF6EC) keep the identity implementation.
        // METAEMU_KDUMP=pc:addr:len:prefix[,...]: on entry to `pc` dump
        // [addr,addr+len) to prefix[.k].in (+ .regs) and on return to
        // prefix[.k].out. addr is hex or an argument register name
        // (D1Ar1 D0Ar2 D1Ar3 D0Ar4 D1Ar5 D0Ar6) sampled at entry.
        // METAEMU_KDUMP_N=n dumps the first n calls (files prefix.k.*).
        // Works with the JIT on: the KDUMP entry PCs are kept off the fast path
        // (fast_pc_ok), so their entries always reach step_body. The .out dump
        // needs the return PC on the slow path too and is best-effort with JIT.
        if self.dbg_any || env_on!("METAEMU_KDUMP") {
            static KD: std::sync::OnceLock<Vec<(u32, String, u32, String)>> = std::sync::OnceLock::new();
            let kd = KD.get_or_init(|| std::env::var("METAEMU_KDUMP").ok().map(|v| v.split(',').filter_map(|e| {
                let p: Vec<&str> = e.split(':').collect();
                Some((u32::from_str_radix(p.first()?, 16).ok()?, p.get(1)?.to_string(), u32::from_str_radix(p.get(2)?, 16).ok()?, p.get(3)?.to_string()))
            }).collect()).unwrap_or_default());
            static NMAX: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
            let nmax = *NMAX.get_or_init(|| std::env::var("METAEMU_KDUMP_N").ok().and_then(|v| v.parse().ok()).unwrap_or(1));
            static STATE: std::sync::Mutex<Vec<(usize, u32, u32, u32, String)>> = std::sync::Mutex::new(Vec::new()); // (idx, ret, sp, addr, path)
            static COUNT: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());
            if !kd.is_empty() {
                let dump = |cpu: &mut Self, a: u32, l: u32, path: String| {
                    let buf: Vec<u8> = (0..l).map(|i| cpu.memory.read8(a.wrapping_add(i)).unwrap_or(0)).collect();
                    let _ = std::fs::write(path, buf);
                };
                let sp = self.active_regs_ref().a0[0];
                let pend: Vec<(usize, u32, u32, u32, String)> = STATE.lock().unwrap().clone();
                for (i, ret, psp, addr, path) in pend {
                    if pc == ret && sp == psp {
                        dump(self, addr, kd[i].2, format!("{}.out", path));
                        let r = self.active_regs_ref();
                        let mut dr = Vec::new();
                        for u in 0..2 { dr.extend_from_slice(&r.dsp_ram[u][..0x400]); }
                        let _ = std::fs::write(format!("{}.dspram", path), dr);
                        STATE.lock().unwrap().retain(|x| !(x.0 == i && x.4 == path));
                    }
                }
                {
                    let mut cnt = COUNT.lock().unwrap();
                    if cnt.len() < kd.len() { cnt.resize(kd.len(), 0); }
                }
                // METAEMU_KDUMP_FROM=<insn>: ignore entries before that instruction count.
                static KFROM: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
                let kfrom = *KFROM.get_or_init(|| std::env::var("METAEMU_KDUMP_FROM").ok().and_then(|v| v.parse().ok()).unwrap_or(0));
                for (i, (kpc, aspec, l, pfx)) in kd.iter().enumerate() {
                    if pc != *kpc || self.instruction_count < kfrom { continue; }
                    // METAEMU_KDUMP_IF=lo:hi (hex): only calls whose D1Ar1 (first arg,
                    // e.g. a memcpy destination) lies in [lo,hi).
                    static KIF: std::sync::OnceLock<Option<(u32, u32)>> = std::sync::OnceLock::new();
                    if let Some((lo, hi)) = *KIF.get_or_init(|| std::env::var("METAEMU_KDUMP_IF").ok().and_then(|v| {
                        let (a, b) = v.split_once(':')?;
                        Some((u32::from_str_radix(a.trim_start_matches("0x"), 16).ok()?, u32::from_str_radix(b.trim_start_matches("0x"), 16).ok()?))
                    })) {
                        let a1 = self.active_regs_ref().d1[3];
                        if a1 < lo || a1 >= hi { continue; }
                    }
                    let k = { let mut cnt = COUNT.lock().unwrap(); let k = cnt[i]; cnt[i] += 1; k };
                    if k >= nmax { continue; }
                    let r = self.active_regs_ref();
                    let (reg, off) = match aspec.split_once('@') { Some((a, o)) => (a, u32::from_str_radix(o, 16).ok()), None => (aspec.as_str(), None) };
                    let base = match reg {
                        "SP" => r.a0[0].wrapping_sub(0x400), "D1Ar1" => r.d1[3], "D0Ar2" => r.d0[3], "D1Ar3" => r.d1[2], "D0Ar4" => r.d0[2], "D1Ar5" => r.d1[1], "D0Ar6" => r.d0[1],
                        h => u32::from_str_radix(h, 16).unwrap_or(0),
                    };
                    let addr = match off { Some(o) => self.rd32(base.wrapping_add(o)), None => base };
                    let path = if nmax > 1 { format!("{}.{}", pfx, k) } else { pfx.clone() };
                    let regs = format!("d0={:08x?}\nd1={:08x?}\na0={:08x?}\na1={:08x?}\nacc={:x?}\ntxmode={:08x}\naddr={:08x}\ninsn={}\nthread={}\ntxtimer={}\nidle_us={}\n", r.d0, r.d1, r.a0, r.a1, r.acc, r.ct[1], addr, self.instruction_count, self.active_thread, self.threads[0].regs.ct[4] as i32, self.idle_us);
                    let ret = r.d1[4];
                    let _ = std::fs::write(format!("{}.regs", path), regs);
                    dump(self, addr, *l, format!("{}.in", path));
                    STATE.lock().unwrap().push((i, ret, sp, addr, path));
                }
            }
        }
        // METAEMU_TRACE_TMPL_AT=pc (hex): dump template defs T0..T7 + key regs (first 3 hits).
        {
            static TA: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
            if let Some(a) = *TA.get_or_init(|| std::env::var("METAEMU_TRACE_TMPL_AT").ok().and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok())) {
                static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                if pc == a && N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 3 {
                    let r = self.active_regs_ref();
                    eprintln!("[TMPL] pc={:08x} T0..7={:08x?} acc={:x?} d0[0..4]={:08x?} d1[0..4]={:08x?}", pc, &r.tmpl[..8], r.acc, &r.d0[..4], &r.d1[..4]);
                }
            }
        }
        // METAEMU_TRACE_S160=1: log ROM slot 0x160 calls (args + first src/dst words).
        if pc == 0x8000_215C && env_on!("METAEMU_TRACE_S160") {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < std::env::var("METAEMU_TRACE_S160_N").ok().and_then(|v| v.parse().ok()).unwrap_or(400) {
                let r = self.active_regs_ref();
                let a = [r.d1[3], r.d0[3], r.d1[2], r.d0[2], r.d1[1], r.d0[1]];
                let ret = r.d1[4];
                let nz = (0..a[2].min(0x400) * 2).filter(|&k| self.rd32(a[1] + 4 * k) != 0).count();
                let src: Vec<String> = (0..8).map(|k| format!("{:08x}", self.rd32(a[1] + 4 * k))).collect();
                eprintln!("[S160] src nonzero words: {} stage(D1.5)={:08x} cb={:08x} cbarg={:08x}", nz, r.d1[5], self.rd32(r.d1[5]), self.rd32(r.d1[5].wrapping_add(8)));
                let ctx: Vec<String> = (0..8).map(|k| format!("{:08x}", self.rd32(a[0] + 4 * k))).collect();
                eprintln!("[S160] T{} ret={:08x} args={:08x?} out*={:08x} insn={}\n  src: {}\n  ctx: {}",
                    t, ret, a, self.rd32(a[4]), self.instruction_count, src.join(" "), ctx.join(" "));
            }
        }
        let tpl = match ic_tpl { Some(t) => t, None => self.decode.get(insn) };
        // METAEMU_TMPL_STATS=from (decimal insns): histogram of executed
        // templates (name/encoding) after `from`, top 40 printed every 20M
        // insns. Sizes the JIT's first coverage target.
        if self.dbg_any {
            static FROM: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
            if let Some(from) = *FROM.get_or_init(|| std::env::var("METAEMU_TMPL_STATS").ok().and_then(|v| v.parse().ok())) {
                if self.instruction_count >= from {
                    static H: std::sync::Mutex<Option<HashMap<(&'static str, Enc, InsnType), u64>>> = std::sync::Mutex::new(None);
                    let mut g = H.lock().unwrap();
                    let h = g.get_or_insert_with(HashMap::new);
                    if let Some(tp) = tpl { *h.entry((tp.name, tp.enc, tp.ty)).or_insert(0) += 1; }
                    if (self.instruction_count - from) % 20_000_000 == 19_999_999 {
                        let tot: u64 = h.values().sum();
                        let mut v: Vec<_> = h.iter().map(|(k, c)| (*c, *k)).collect();
                        v.sort_unstable_by(|a, b| b.0.cmp(&a.0));
                        let mut by_enc: HashMap<(Enc, InsnType), u64> = HashMap::new();
                        for (c, k) in &v { *by_enc.entry((k.1, k.2)).or_insert(0) += c; }
                        let mut e: Vec<_> = by_enc.into_iter().collect();
                        e.sort_unstable_by(|a, b| b.1.cmp(&a.1));
                        eprintln!("[TMPL] insn {} total {}", self.instruction_count, tot);
                        for (k, c) in &e { eprintln!("[TMPL] enc {:?}/{:?} {:.2}%", k.0, k.1, *c as f64 * 100.0 / tot as f64); }
                        for (c, k) in v.iter().take(40) { eprintln!("[TMPL]   {:10} {:?}/{:?} {:.2}%", k.0, k.1, k.2, *c as f64 * 100.0 / tot as f64); }
                    }
                }
            }
        }
        let flow = if pc == 0x8000_2264 && self.active_regs_ref().d1[4] == 0x8003_86fc {
            let slot = self.active_regs_ref().d1[3];
            let word = self.fsb.as_ref().map(|f| f.lock().unwrap().mcp_pop_word(slot)).unwrap_or(0);
            self.wr32(slot, word);
            self.active_regs().d0[0] = word;
            Flow::Jump(0x8003_86fc)
        } else {
            match tpl {
                None => Flow::Stop("no matching opcode template".into()),
                Some(tp) => self.exec(insn, pc, tp)?,
            }
        };
        // Charge this instruction's cycle cost to the NEXT tick_timers() call.
        // (Cycle-accurate CPI model; `taken` = the PC was redirected.)
        self.pending_cycles = match (&flow, tpl) {
            (Flow::Jump(_), Some(tp)) => self.insn_cycles(tp, insn, true),
            (_, Some(tp)) => self.insn_cycles(tp, insn, false),
            _ => 1,
        };
        if crate::env_flag!("METAEMU_CYC_STATS") { cyc_note(tpl.map_or("none", |t| t.name), 1, self.pending_cycles as u64, self.instruction_count); }
        match flow {
            Flow::Next => {
                let r = &mut self.threads[t].regs;
                let mut np = pc.wrapping_add(4);
                // TXL1/TXL2 hardware loops (CT.5/6/7 and CT.8/9/10 = START/
                // END/COUNT): the body START..END executes COUNT+1 times;
                // falling through END with COUNT != 0 decrements COUNT and
                // jumps back to START. Firmware pattern: COUNT = n-1 with a
                // BMI guard for n == 0 (e.g. ring-buffer push 0xB008F414,
                // FIR loop 0xB0090A70). TXL2 is the inner loop, check first.
                if r.ct[8] != 0 && pc == r.ct[9] && r.ct[10] != 0 {
                    r.ct[10] -= 1;
                    np = r.ct[8];
                } else if r.ct[5] != 0 && pc == r.ct[6] && r.ct[7] != 0 {
                    r.ct[7] -= 1;
                    np = r.ct[5];
                }
                r.pc = np;
            }
            Flow::Jump(a) => self.threads[t].regs.pc = a,
            Flow::Stop(what) => {
                let name = self.decode.get(insn).map(|t| t.name).unwrap_or("?");
                self.last_fault = Some(Fault { pc, insn, what: format!("{} ({})", what, name) });
                self.stop_reason = StopReason::InvalidInstruction(insn);
                return Ok(self.stop_reason);
            }
        }
        self.instruction_count += 1;
        self.cycle_count += self.pending_cycles as u64; self.thread_cycles[self.active_thread as usize & 3] += self.pending_cycles as u64;

        // NOTE: removed HLE workarounds (AT45 bit-bang force-exit @ 0xE0000264,
        // memcpy force-exit @ 0xE00010F4). These truncated real firmware loops
        // and corrupted the boot. The full-duplex SPI1/FSB AT45 DMA and coremem
        // write path now handle these faithfully (LLE).

        if self.single_step {
            self.single_step = false;
            self.stop_reason = StopReason::SingleStep;
            return Ok(self.stop_reason);
        }
        Ok(StopReason::None)
    }

    /// Global timebase: TXTIMER (CT.4) and TXTIMERI (CT.13) count UP once per
    /// microsecond. TXTIMER is the free-running clock; TXTIMERI is armed with
    /// -delta and raises TIMER (bit 0) in TXSTATI when it overflows to >= 0
    /// (Linux drivers/clocksource/metag_generic.c). Same rule for TXTIMER/TXSTAT.
    /// Cycles per instruction at the 166 MHz core clock. TXTIMER (ct4) is
    /// clocked from the core clock, so ct4 advances by the executed
    /// instruction's cycle cost each step (delay values in the firmware are
    /// native TXTIMER ticks). The absolute 166 MHz never enters the model —
    /// the firmware only uses timer DELTAS, so frequency cancels out and only
    /// the cycles-per-instruction ratio matters. Default model is cycle-
    /// accurate per instruction class (see `insn_cycles`); override the whole
    /// model with METAEMU_CPI=N for a fixed CPI.
    pub const CPI: u32 = 1;
    /// Reconstructed per-class cycle costs for the META HTP in-order pipeline.
    /// No public TRM exists; these are derived from the Chorus 3 pipeline model
    /// and the firmware's own delay/scheduler loops. `taken` marks a control-
    /// flow instruction that actually redirected the PC (branch/jump/call/swap).
    fn insn_cycles(&self, tp: &crate::isa::Template, insn: u32, taken: bool) -> u32 {
        use crate::isa::Enc::*;
        // Fixed-CPI override for diagnostics / A-B comparison.
        if let Some(v) = env_val!("METAEMU_CPI") {
            return v.parse().unwrap_or(Self::CPI);
        }
        match tp.enc {
            // Multi-register memory transfers (MSETL/MSETD/MGETL/MGETD):
            // 1 cycle + 2 cycles per additional word moved (load/store unit
            // is 2 words/cycle). Count field is bits [7:4] (ASSUME).
            MgetMset => {
                let n = ((insn >> 4) & 0xf).max(1);
                1 + 2 * n
            }
            // Memory/control-register accesses (GETD/SETD/GET/SET/LNKGET and the
            // DgetSet template): 2 cycles (address gen + load-use latency).
            Mdrd | GetSet | GetSetExt | Lnkget | DgetSet => 2,
            // Taken control flow costs a pipeline refill; untaken is single-cycle.
            Branch | Jump | Callr | Swap => if taken { 2 } else { 1 },
            // FPU / DSP multi-cycle execution units.
            Fmov | Fmmov | FmovData | FmovI | Fpack | Fswap | Fcmp | Fminmax
            | Fconv | Fconvx | Fbarith | Fearith | Frec | Fsimd | FgetSetAcf
            | Dalu | Dtemplate => 2,
            // Single-cycle: ALU, shift, bitop, cmp, minmax, mov, movt/add,
            // cache maintenance, kick, swizzle, cond-set, etc.
            _ => 1,
        }
    }
    fn tick_timers(&mut self) {
        // Legacy diagnostic: METAEMU_INSNS_PER_US=N -> 1 ct4 tick per N insns.
        if let Some(v) = env_val!("METAEMU_INSNS_PER_US") {
            let div: u64 = v.parse().unwrap_or(10);
            if self.instruction_count % div != 0 { return; }
            self.advance_timers(1);
            return;
        }
        // Cycle-accurate: the previous instruction's cost in core cycles,
        // converted to the 1 MHz TXTIMER at the core clock.
        self.cycle_frac += self.pending_cycles.max(1);
        if self.cycle_frac < self.cpu_mhz { return; }
        let us = self.cycle_frac / self.cpu_mhz;
        self.cycle_frac -= us * self.cpu_mhz;
        self.advance_timers(us);
        // Preemptive scheduling: if an interrupt trigger (timer or external)
        // fires on a non-active thread, force a context switch to that thread
        // (TBI preemption).
        // For external IRQs (bits 4-7), check unmasked TXSTATI because the
        // thread may have them masked in TXMASKI but the interrupt controller
        // still asserted the line; we need to switch to that thread so its
        // check_triggers() can handle the unmasked case.
        for t in 0..NUM_HW_THREADS {
            if self.threads[t].running && !self.threads[t].halted {
                let r = &self.threads[t].regs;
                // External IRQs: check unmasked bits 4-7 in TXSTATI.
                let pend_i = (r.tr[2] & 0xF0) != 0;
                // Timer interrupt (bit 0): still respect mask (standard behavior).
                let pend_timer = (r.tr[2] & r.tr[3] & 1) != 0;
                if (pend_i || pend_timer) && t != self.active_thread as usize {
                    // Interrupt trigger on non-active thread: force context switch
                    self.active_thread = t as u8;
                    if env_on!("METAEMU_TRACE_PREEMPT") {
                        let kind = if pend_i { "IRQ" } else { "timer" };
                        eprintln!("[PREEMPT] {} interrupt on T{} -> switch to T{}", kind, t, t);
                    }
                    return;
                }
            }
        }
    }
    fn advance_timers(&mut self, us: u32) {
        for t in self.threads.iter_mut().filter(|t| t.running) {
            let r = &mut t.regs;
            // TXTIMER: free-running 1 MHz clock. Background timer trigger
            // (TXSTAT bit 0) on the crossing from negative to >= 0, same rule
            // as TXTIMERI/TXSTATI (stage3 delay: TXTIMER=-8192, TXMASK|=1,
            // then a blocking MOV from TXSTAT).
            let old4 = r.ct[4] as i32;
            r.ct[4] = r.ct[4].wrapping_add(us);
            if old4 < 0 && (r.ct[4] as i32) >= 0 {
                r.tr[0] |= 1;
            }
            // TXTIMERI: counts up with the same clock; interrupt-level timer
            // trigger (TXSTATI bit 0) on the crossing from negative to >= 0.
            let old = r.ct[13] as i32;
            let new = old.wrapping_add(us as i32);
            r.ct[13] = new as u32;
            if old < 0 && new >= 0 {
                r.tr[2] |= 1;
            }
        }
    }
    /// When every running thread is blocked waiting for a trigger, jump the
    /// timebase forward to the next timer expiry instead of spinning.
    fn idle_skip(&mut self) {
        if env_on!("METAEMU_NO_IDLE_SKIP") { return; }
        // Fast exit: the active thread runs and is not in a blocking read, so
        // not every thread is blocked (same result as the full check below).
        {
            let a = &self.threads[self.active_thread as usize];
            if a.running && !a.regs.waiting && !env_on!("METAEMU_TRACE_IDLE") { return; }
        }
        // A thread is blockable when nothing is pending and unmasked AND it is
        // either (a) in the explicit blocking TXSTAT/TXSTATI read (r.waiting),
        // or (b) spinning in kernel/ROM code (pc >= 0x8000_0000) — the MEOS
        // idle loop (0x80020750) polls for work with interrupts enabled but
        // nothing to do; on real HW the timer preempts it. Treating that spin
        // as idle lets the timebase jump to the next timer expiry so the kernel
        // scheduler runs the ready task (Strada 1: model the trigger, let the
        // firmware's own scheduler dispatch).
        let all_blocked = self.threads.iter().filter(|t| t.running).all(|t| {
            let r = &t.regs;
            // Pending = what would release the thread's blocking read: a
            // TXSTATI wait ignores background (TXSTAT) triggers such as a
            // pending background kick, exactly like the read itself.
            let pend_i = ((r.tr[2] & r.tr[3]) | (r.tr[2] & 4)) & 0xFFFF != 0;
            let pending = if r.waiting && r.wait_i { pend_i } else { pend_i || (r.tr[0] & r.tr[1]) & 0xFFFF != 0 };
            // Only a thread blocked in a TXSTAT/TXSTATI read is idle. (The old
            // "pc >= 0x80000000 = spinning in ROM" heuristic skipped time
            // while ROM API calls ran inside ISRs, refiring the tick forever.)
            !pending && r.waiting
        });
        if env_on!("METAEMU_TRACE_IDLE") {
            static C: std::sync::Mutex<[u64; 4]> = std::sync::Mutex::new([0; 4]);
            let mut c = C.lock().unwrap();
            c[if all_blocked { 1 } else { 0 }] += 1;
            if !all_blocked && (c[0] % 1_000_000 == 0) {
                let st: Vec<String> = self.threads.iter().enumerate().filter(|(_, t)| t.running).map(|(i, t)| format!("T{} pc={:08x} w={} stat={:x}/{:x} stati={:x}/{:x} timeri={}", i, t.regs.pc, t.regs.waiting as u8, t.regs.tr[0], t.regs.tr[1], t.regs.tr[2], t.regs.tr[3], t.regs.ct[13] as i32)).collect();
                eprintln!("[IDLE] blocked={} notblocked={} idle_us={} {}", c[1], c[0], self.idle_us, st.join(" | "));
            }
        }
        if !all_blocked { return; }
        if self.idle_skip_pause > 0 { self.idle_skip_pause -= 1; return; }
        self.idle_skip_pause = 2;
        let next = self.threads.iter().filter(|t| t.running).flat_map(|t| {
            let r = &t.regs;
            let mut v = vec![];
            // Armed interrupt timer: TXTIMERI < 0 fires after -TXTIMERI us.
            if r.tr[3] & 1 != 0 && (r.ct[13] as i32) < 0 {
                v.push((r.ct[13] as i32).unsigned_abs() as u64);
            }
            // Armed background timer: TXTIMER < 0 with TXMASK bit 0.
            if r.tr[1] & 1 != 0 && (r.ct[4] as i32) < 0 {
                v.push((r.ct[4] as i32).unsigned_abs() as u64);
            }
            v
        }).chain(self.memory.next_deferred_dma_us()).min();
        if let Some(us) = next {
            self.advance_timers(us as u32);
            self.idle_us += us;
        }
    }

    /// Takes a pending interrupt-level trigger on the active thread.
    fn check_triggers(&mut self) {
        let me = self.active_thread as usize;
        let r = &mut self.threads[me].regs;
        // External IRQs are triggers 4-7 (bits 4-7 in TXSTATI/TXMASKI).
        // When blocked in a TXSTATI read (waiting && wait_i), the HW takes
        // any pending external IRQ regardless of TXMASKI, so we check
        // unmasked bits 4-7 in that case.
        let ext_pend = (r.tr[2] & 0xF0) != 0;
        let pend = ((r.tr[2] & r.tr[3]) | (r.tr[2] & 4)) & 0xFFFF;
        let effective_pend = if r.waiting && r.wait_i {
            pend | (if ext_pend { 0xF0 } else { 0 })
        } else {
            pend
        };
        if r.istat || effective_pend == 0 { return; }
        r.istat = true;
        std::mem::swap(&mut r.pc, &mut r.pcx);
        if env_on!("METAEMU_ISR_BANK_D15") { self.threads[me].isr_saved_d1_5 = Some(r.d1[5]); }
        let bit = 31 - effective_pend.leading_zeros();
        r.ct[28] = (r.ct[28] & !0x0F00_0000) | (bit & 0xF) << 24;
        if env_on!("METAEMU_TRACE_TRIG") {
            eprintln!("TRIG T{} bit={} -> ISR pcx={:08x} (pend={:04x} mask={:04x} ext_pend={}) insn={}",
                me, bit, r.pc, pend, r.tr[3], ext_pend, self.instruction_count);
        }
        debug!("T{} trigger {} -> {:#010x}", me, bit, r.pc);
    }

    /// Simple round-robin between running hardware threads.
    /// Known boot-function entry points for BOOT_TRACE (high-level flow).
    fn bootfn_name(pc: u32) -> Option<&'static str> {
        Some(match pc {
            // --- on-chip ROM ---
            0x8000_0000 => "ROM _rom_start",
            0x8000_0014 => "ROM block_check",
            0x8000_0018 => "ROM delay_unit",
            0x8000_012c => "ROM chain-load return",
            0x8000_405c => "ROM block_check_impl",
            0x8002_21b4 => "ROM crc16",
            0x8002_0750 => "MEOS scheduler (ready-group)",
            0x8002_0b94 => "MEOS scheduler idle",
            0x8002_1988 => "MEOS post (bitmap insert)",
            0x8002_1a28 => "MEOS post (group set)",
            0x8002_2958 => "MEOS TBI epilogue (RTI)",
            0x8002_286c => "MEOS RTH (ISR return)",
            // --- stage2 / imageB ---
            0xE000_0000 => "stage2 entry",
            0xE000_0084 => "stage2 dispatch",
            0xE000_00a4 => "stage2 -> imageA DFU",
            0xE000_00d0 => "stage2 -> imageB normal",
            0xE000_0108 => "stage2 memcpy",
            0xE003_0000 => "stage2 relocated",
            0xE003_001c => "s2reloc main",
            0xE003_0080 => "s2reloc dispatch",
            0xE003_0084 => "s2reloc dispatch",
            0xE003_00a4 => "s2reloc imageA DFU path",
            0xE003_00d0 => "s2reloc imageB normal path",
            0xE003_0108 => "s2reloc copy func",
            0xE003_0000 => "stage2 relocated",
            0xE000_00d4 => "imageB init",
            0xE000_0e00 => "imageB record-processor",
            0xE000_0e18 => "imageB record-read",
            0xE000_0138 => "imageB copy-loop",
            0xE000_0584 => "imageB record-load",
            0xE000_1d84 => "imageB main",
            // --- stage3 ---
            0x8001_0000 => "stage3 entry",
            0x8001_05c0 => "stage3 LZO",
            0x8001_0654 => "stage3 LZO copy",
            // --- stage3 MEOS-init state machine (0xE0003xxx) ---
            0xE000_3a68 => "s3init poll",
            0xE000_3a78 => "s3init state1",
            0xE000_39e4 => "s3init state2",
            0xE000_3804 => "s3init state3",
            0xE000_3ae4 => "s3init dispatch",
            0xE000_3bdc => "s3init loop-head",
            // --- decompressed MEOS kernel (DDR, 0037) ---
            0xb03b_7538 => "kernel init callback (re-arm)",
            0xb03b_7334 => "kernel init re-arm branch",
            0xb061_2044 => "kernel timer obj wait",
            0xb043_8874 => "kernel step callback",
            _ => return None,
        })
    }

    fn rd32(&self, a: u32) -> u32 { self.memory.read32(a).unwrap_or(0) }
    fn rd_cstr(&self, mut a: u32, max: usize) -> String {
        let mut v = Vec::new();
        while v.len() < max { match self.memory.read8(a) { Ok(0) | Err(_) => break, Ok(b) => v.push(b) } a = a.wrapping_add(1); }
        String::from_utf8_lossy(&v).into_owned()
    }
    /// (log_enabled, log) entry points: METAEMU_FWLOG=<hex>:<hex> for other
    /// cores (0041 V2.10.13c: 8003e9b0:8003f080), default = 0286 V2.11.12.
    fn fwlog_pcs() -> (u32, u32) {
        static P: std::sync::OnceLock<(u32, u32)> = std::sync::OnceLock::new();
        *P.get_or_init(|| std::env::var("METAEMU_FWLOG").ok().and_then(|v| {
            let (a, b) = v.split_once(':')?;
            Some((u32::from_str_radix(a, 16).ok()?, u32::from_str_radix(b, 16).ok()?))
        }).unwrap_or((0x8003_DE50, 0x8003_E520)))
    }

    /// Minimal printf for METAEMU_FWLOG (%s %d %i %u %x %X %c %p, flags/width ignored).
    fn fwlog_format(&self, fmt: u32, va: &[u32]) -> String {
        let f = self.rd_cstr(fmt, 256);
        let (mut out, mut it, mut k) = (String::new(), f.chars().peekable(), 0usize);
        while let Some(c) = it.next() {
            if c != '%' { out.push(c); continue; }
            while let Some(&d) = it.peek() { if "0123456789-+ #.lhz".contains(d) { it.next(); } else { break; } }
            let Some(conv) = it.next() else { break };
            if conv == '%' { out.push('%'); continue; }
            let a = va.get(k).copied(); k += 1;
            let Some(a) = a else { out.push_str("<?>"); continue };
            match conv {
                's' => out.push_str(&self.rd_cstr(a, 128)),
                'd' | 'i' => out.push_str(&(a as i32).to_string()),
                'u' => out.push_str(&a.to_string()),
                'c' => out.push(a as u8 as char),
                _ => out.push_str(&format!("{:x}", a)),
            }
        }
        out
    }
    fn wr32(&mut self, a: u32, v: u32) { let _ = self.memory.write32(a, v); }

    /// Run guest function `f` on hardware thread `t` with ABI args
    /// (D1Ar1, D0Ar2, D1Ar3, D0Ar4, D1Ar5) until it returns; the thread's
    /// registers are restored afterwards. Returns (D0Re0, D1Re0).
    pub fn guest_call(&mut self, t: usize, f: u32, a: [u32; 5]) -> Result<(u32, u32)> {
        const MAGIC: u32 = 0x8000_FFF0;
        let saved = self.threads[t].regs.clone();
        let (saved_active, saved_pin) = (self.active_thread, self.pinned);
        {
            let r = &mut self.threads[t].regs;
            r.d1[3] = a[0]; r.d0[3] = a[1]; r.d1[2] = a[2]; r.d0[2] = a[3]; r.d1[1] = a[4];
            r.d1[4] = MAGIC; r.pc = f;
            // The interrupted code can be a DSP kernel with modulo addressing on
            // (0015 V2.5.15 synthesis window: TXMODE 0x31E, TXMRSIZE 0xBB0). It
            // must not apply to the handler: A0StP wrapped inside the DSP
            // buffer size and the handler returned to 0.
            r.ct[1] = 0;
        }
        self.pinned = Some(t as u8);
        let mut n = 0u32;
        while self.threads[t].regs.pc != MAGIC {
            if n > 500_000 {
                let (pc, sp) = (self.threads[t].regs.pc, self.threads[t].regs.a0[0]);
                self.pinned = saved_pin;
                anyhow::bail!("guest_call {:#x} on T{} did not return (pc {:08x} sp {:08x}, called at pc {:08x} sp {:08x} txmode {:x})", f, t, pc, sp, saved.pc, saved.a0[0], saved.ct[1]);
            }
            self.step()?; n += 1;
        }
        let res = (self.threads[t].regs.d0[0], self.threads[t].regs.d1[0]);
        self.threads[t].regs = saved;
        self.pinned = saved_pin;
        self.active_thread = saved_active;
        Ok(res)
    }

    /// HLE of ROM slot 0x280, the transport of the MEOS inter-thread channels
    /// (kernel 0x80023C74 create, 0x80024700 open, 0x8002407C write,
    /// 0x80023EE4 read/ack, 0x80023FC4 close). Request word D0Ar4 = Id:
    /// bits 31:26 target hardware thread, 0x01000000 ISTAT, 0x100 list select,
    /// op = (Id >> 10) & 0x3F. Op 4 = open (handled here: bind the target's
    /// receive handle with the same key, reply op 5 to the opener). Ops 5..11
    /// are delivered to the target thread's TBI fnSigs[op-4] handler
    /// (pTBI = [GbP-324]; installed by 0x80023C74: 5 open-reply, 6 data,
    /// 7 read/ack, 8 close, 9 close-reply, 11 nack) with the caller's
    /// registers. Handlers queue finished handles on [GbP-320]; a KICKI on the
    /// target runs its ISR 0x800345EC, which posts the waiting semaphores.
    fn itc_request(&mut self, s: usize) -> Result<(u32, u32)> {
        let r = &self.threads[s].regs;
        let a = [r.d1[3], r.d0[3], r.d1[2], r.d0[2], r.d1[1]];
        let id = a[3];
        let op = (id >> 10) & 0x3F;
        let tt = ((id as i32) >> 26) as i64;
        let trace = env_on!("METAEMU_ITC_TRACE");
        if trace { eprintln!("[ITC] T{} op {} -> T{} args {:08x} {:08x} {:08x} {:08x} {:08x} insn={}", s, op, tt, a[0], a[1], a[2], a[3], a[4], self.instruction_count); }
        if tt < 0 || tt as usize >= NUM_HW_THREADS || !self.threads[tt as usize].running {
            if trace { eprintln!("[ITC]   reject: target T{} not running", tt); }
            return Ok((0, 0xFFFF_FFFF));
        }
        let t = tt as usize;
        let gbp_t = self.threads[t].regs.a1[0];
        if op == 4 {
            if !self.itc_try_open(s, a)? {
                // Receiver not created yet: keep the open pending (the opener
                // waits for the op-5 reply) and bind it once the handle exists.
                if trace { eprintln!("[ITC]   open: no receive handle with key {:08x} on T{} (pending)", a[2], t); }
                self.itc_pending.push((s as u8, a));
            }
            return Ok((ITC_ROUTE + 0x20, 0));
        }
        let ptbi = self.itc_ptbi(gbp_t);
        let idx = op.wrapping_sub(4);
        if ptbi == 0 || idx > 0x1F {
            if trace { eprintln!("[ITC]   reject: ptbi {:08x} idx {}", ptbi, idx); }
            return Ok((0, 0xFFFF_FFFF));
        }
        let hfn = self.rd32(ptbi + 16 + 4 * idx);
        if hfn == 0 {
            if trace { eprintln!("[ITC]   no handler for op {} on T{}", op, t); }
            return Ok((0, 0xFFFF_FFFF));
        }
        // The target handler runs at the target's interrupt level. If the
        // target is not interruptible right now (kick trigger masked in
        // TXMASKI = critical section, or inside an ISR outside the TBI wait),
        // or earlier deliveries to it are still queued, postpone the handler
        // (FIFO) and report success (0, 0) to the sender. The kernel cannot
        // take a "busy" on the last chunk: 0x8002407C sets the channel state
        // to -4 (await ack) before sending it, so a retry exits at once with
        // -4 and the sender loops forever. Running the handler immediately
        // instead raced with the target's own queue updates: on 0037 a T0
        // log message delivered while T2 sat masked in its write-retry loop
        // was lost, T0 kept the log channel 0x1F semaphore forever and every
        // task that logged afterwards froze (MP3 playback stopped after
        // ~2.7 s). T2 only looked permanently masked because the old
        // kick-first scheduler starved it inside that critical section.
        // METAEMU_ITC_NO_DEFER restores immediate delivery.
        if !env_on!("METAEMU_ITC_NO_DEFER") && (self.itc_deferred.iter().any(|d| d.0 == t) || !self.itc_interruptible(t)) {
            if trace { let r = &self.threads[t].regs; eprintln!("[ITC]   target T{} not interruptible (txmaski={:08x} istat={} waiting={}) -> deferred", t, r.tr[3], r.istat, r.waiting); }
            self.itc_deferred.push_back((t, hfn, a));
            return Ok((0, 0));
        }
        if trace { let r = &self.threads[t].regs; eprintln!("[ITC]   target T{} state: pc={:08x} istat={} waiting={} txmaski={:08x} txstati={:08x}", t, r.pc, r.istat, r.waiting, r.tr[3], r.tr[2]); }
        let res = self.guest_call(t, hfn, a)?;
        if trace { eprintln!("[ITC]   T{} handler {:08x} -> {:08x} {:08x}", t, hfn, res.0, res.1); }
        self.itc_notify(t);
        Ok(res)
    }

    /// GbP-relative slots of the kernel's inter-thread channel globals:
    /// (receive-handle count, receive-handle pool, TBI/fnSigs pointer).
    ///
    /// They move with every kernel build (about 30 layouts over the 144 known
    /// cores: fnSigs is at GbP-316 on SDK 2.5/2.6, -324 on 0037 V2.10, -332 on
    /// 2.10.13c, -348 on 2.11.13c, ... -756 on 2.12.23c), so they are decoded
    /// from the kernel routine that allocates a receive handle (0037:
    /// 0x80023C74), which loads all three:
    ///   GETD D1Re0,[A1GbP+#n] ; CMP D1Re0,#0 ; BLT ; GETD D1Ar5,[A1GbP+#pool]
    ///   GETD D0FrT,[D1Ar5+#12] ... GETD D1Ar3,[A1GbP+#tbi] ; MOV ; GETD D0FrT,[D1Ar3+#20]
    fn itc_layout(&mut self) -> Option<[u32; 3]> {
        if self.itc_slots.is_some() { return self.itc_slots; }
        const IMM: u32 = 0x0007_FF80; // signed word offset, bits 18:7
        let same = |w: u32, r: u32| (w ^ r) & !IMM == 0;
        let slot = |w: u32| ((((w & IMM) << 13) as i32) >> 20 << 2) as u32;
        const LO: u32 = 0x8001_0000;
        let w: Vec<u32> = (0..0xC000u32).map(|i| self.rd32(LO + 4 * i)).collect();
        for i in 0..w.len() - 26 {
            if !same(w[i], 0xA707_F894) || !same(w[i + 3], 0xA70F_F814) || w[i + 4] != 0xA720_01CD { continue; }
            for j in i + 5..i + 24 {
                if same(w[j], 0xA717_D794) && w[j + 2] == 0xC620_8542 {
                    let l = [slot(w[i]), slot(w[i + 3]), slot(w[j])];
                    if env_on!("METAEMU_ITC_TRACE") {
                        eprintln!("[ITC] kernel layout at {:08x}: count GbP{} pool GbP{} fnSigs GbP{}", LO + 4 * i as u32, l[0] as i32, l[1] as i32, l[2] as i32);
                    }
                    self.itc_slots = Some(l);
                    return self.itc_slots;
                }
            }
        }
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| eprintln!("[ITC] kernel channel layout not found: inter-thread channels will not work on this core"));
        None
    }

    /// TBI pointer (table of the channel handlers, fnSigs at +16) of a thread.
    fn itc_ptbi(&mut self, gbp: u32) -> u32 {
        let Some(l) = self.itc_layout() else { return 0 };
        self.rd32(gbp.wrapping_add(l[2]))
    }

    /// Bind an op-4 open from thread `s` (args `a`) to the target's receive
    /// handle with the same key and send the op-5 reply. False if the target
    /// has no such handle yet.
    fn itc_try_open(&mut self, s: usize, a: [u32; 5]) -> Result<bool> {
        let trace = env_on!("METAEMU_ITC_TRACE");
        let t = ((a[3] as i32) >> 26) as usize;
        let gbp_t = self.threads[t].regs.a1[0];
        let key = a[2];
        let Some(l) = self.itc_layout() else { return Ok(false) };
        let (pool, n) = (self.rd32(gbp_t.wrapping_add(l[1])), self.rd32(gbp_t.wrapping_add(l[0])) as i32);
        let mut hr = 0;
        for i in 0..=n.clamp(0, 256) as u32 {
            let h = pool + i * 0x28;
            if self.rd32(h + 12) == key && self.rd32(h + 36) != 0 { hr = h; break; }
        }
        if hr == 0 {
            if trace && self.instruction_count > 100_000_000 && self.instruction_count % 50_000_000 < 4096 {
                eprintln!("[ITC]   retry key {:08x} T{}: gbp {:08x} pool {:08x} n {}", key, t, gbp_t, pool, n);
            }
            return Ok(false);
        }
        let back = ((s as u32) << 26) | 0x0100_0100;
        self.wr32(hr + 8, back);
        self.wr32(hr + 24, a[1]);
        self.wr32(hr + 20, ITC_ROUTE);
        self.wr32(hr + 4, (-3i32) as u32);
        let rtok = self.rd32(hr + 16);
        // Open reply (op 5) to the opener's fnSigs[1].
        let gbp_s = self.threads[s].regs.a1[0];
        let ptbi = self.itc_ptbi(gbp_s);
        let hfn = self.rd32(ptbi + 20);
        let id5 = ((s as u32) << 26) | 0x0100_0100 | (5 << 10) | 1;
        if trace { eprintln!("[ITC]   open: bound T{} handle {:08x} key {:08x} (tok {:08x}); reply op5 via {:08x} insn={}", t, hr, key, rtok, hfn, self.instruction_count); }
        if hfn != 0 { self.guest_call(s, hfn, [rtok, a[1], a[1], id5, ITC_ROUTE])?; } // reply handler looks up D0Ar2
        self.itc_notify(s);
        Ok(true)
    }

    /// Retry pending channel opens (called periodically from step()).
    fn itc_retry_pending(&mut self) -> Result<()> {
        if self.itc_pending.is_empty() { return Ok(()); }
        let pending = std::mem::take(&mut self.itc_pending);
        for (s, a) in pending {
            if !self.itc_try_open(s as usize, a)? { self.itc_pending.push((s, a)); }
        }
        Ok(())
    }

    /// Wake hardware thread `t` so its kernel drains the channel ready list:
    /// push a 16-byte record (word0 = 0 -> kernel hook [MEOS+488] =
    /// 0x800345EC, which posts the semaphores of completed handles) into the
    /// thread's TBI pCCB ring (pTBI = [GbP+4], ring = [pTBI+8]: +4 head, +8 mask, +12 tail, records
    /// at +0x10; consumed by the signal handler 0x800205E4 / 0x80020404) and
    /// write its kick register ([pTBI+4]).
    fn itc_interruptible(&self, t: usize) -> bool {
        let r = &self.threads[t].regs;
        r.tr[3] & 2 != 0 && !(r.istat && !r.waiting)
    }
    /// Deliver postponed ITC handlers whose target became interruptible.
    fn itc_flush_deferred(&mut self) -> Result<()> {
        if self.itc_delivering { return Ok(()); }
        self.itc_delivering = true;
        let trace = env_on!("METAEMU_ITC_TRACE");
        let mut i = 0;
        while i < self.itc_deferred.len() {
            let (t, hfn, a) = self.itc_deferred[i];
            // keep FIFO per target: only the first queued entry of t may go
            if self.itc_deferred.iter().take(i).any(|d| d.0 == t) || !self.itc_interruptible(t) { i += 1; continue; }
            self.itc_deferred.remove(i);
            if trace { eprintln!("[ITC]   deferred delivery to T{} handler {:08x} args {:08x?} insn={}", t, hfn, a, self.instruction_count); }
            let res = self.guest_call(t, hfn, a);
            if let Err(e) = res { self.itc_delivering = false; return Err(e); }
            self.itc_notify(t);
        }
        self.itc_delivering = false;
        Ok(())
    }
    fn itc_notify(&mut self, t: usize) {
        let gbp = self.threads[t].regs.a1[0];
        let ptbi = self.rd32(gbp.wrapping_add(4)); // interrupt-level TBI
        if ptbi == 0 { return; }
        let (kick, ring) = (self.rd32(ptbi + 4), self.rd32(ptbi + 8));
        if ring != 0 {
            let (head, mask, tail) = (self.rd32(ring + 4), self.rd32(ring + 8), self.rd32(ring + 12));
            if head.wrapping_sub(tail) > mask && env_on!("METAEMU_ITC_TRACE") {
                eprintln!("[ITC]   RING FULL T{} ring {:08x} head={:08x} tail={:08x} mask={:08x} -> notify record dropped", t, ring, head, tail, mask);
            }
            if head.wrapping_sub(tail) <= mask {
                let rec = ring + 0x10 + (head & mask & !15);
                for k in 0..4 { self.wr32(rec + 4 * k, 0); }
                self.wr32(ring + 4, head.wrapping_add(16));
            }
        }
        let ka = if kick != 0 { kick } else { 0x0480_0808 | ((t as u32) << 12) };
        if env_on!("METAEMU_ITC_TRACE") { eprintln!("[ITC]   notify T{} ring {:08x} kick {:08x}", t, ring, ka); }
        if !self.kick_write(ka, 1) { self.wr32(ka, 1); }
    }

    fn schedule(&mut self) {
        // LOCK2 (exclusive): only the owner issues instructions.
        if let Some((o, 2)) = self.hw_lock {
            let th = &self.threads[o as usize];
            if th.running && !th.halted { self.active_thread = o; return; }
        }
        if self.slice_left > 0 { self.slice_left -= 1; return; }
        // EXPERIMENTAL: kick-first arbitration. The full hardware priority
        // (kick, external triggers, TXPOLL bitmap) is still being verified.
        // META hardware threads issue concurrently, so a sticky background
        // kick bit (T0 TXSTAT bit1 stays set while it decodes) must not let
        // one thread win every slice: on 0037 it starved T2 for ~14M insns
        // in the middle of an ITC exchange and froze MP3 playback. Plain
        // round-robin is the default; METAEMU_SCHED_KICKFIRST=1 restores it.
        static KF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let kickfirst = *KF.get_or_init(|| env_on!("METAEMU_SCHED_KICKFIRST"));
        if kickfirst { if let Some(n) = (0..NUM_HW_THREADS).find(|&n| {
            let t = &self.threads[n];
            let bg = t.regs.tr[0] & t.regs.tr[1] & 2 != 0;
            let ik = t.regs.tr[2] & t.regs.tr[3] & 2 != 0;
            // A thread blocked in an interrupt-level TXSTATI read (TBI wait at
            // 0x80022808) is not woken by a pending *background* kick: picking
            // it on that basis starves every other thread (0037: T0 hogs the
            // core after T2's channel-setup kick, T2 never resumes).
            let wake = if t.regs.waiting && t.regs.istat { ik } else { bg || ik };
            t.running && !t.halted && wake
        }) { self.active_thread = n as u8; self.slice_left = self.slice_for(n); return; } }
        for i in 1..=NUM_HW_THREADS {
            let n = (self.active_thread as usize + i) % NUM_HW_THREADS;
            if self.threads[n].running && !self.threads[n].halted { self.active_thread = n as u8; self.slice_left = self.slice_for(n); return; }
        }
    }

    /// Per-thread time slice: METAEMU_SLICE=t0,t1,t2,t3 (instructions),
    /// default `timeslice` (64) for every thread.
    fn slice_for(&self, n: usize) -> u32 {
        static S: std::sync::OnceLock<Option<Vec<u32>>> = std::sync::OnceLock::new();
        S.get_or_init(|| std::env::var("METAEMU_SLICE").ok().map(|v| v.split(',').filter_map(|x| x.trim().parse().ok()).collect()))
            .as_ref().and_then(|v| v.get(n).copied()).unwrap_or(self.timeslice)
    }
    fn exec(&mut self, w: u32, pc: u32, tp: &'static Template) -> Result<Flow> {
        // DSP-pipe versions of the plain GP ALU ops (binutils "DL" prefix,
        // e.g. DL MOV D0.5,D0Re0 = 0x00280114): same encoding fields and
        // register operands as Enc::Alu, only the execution pipe differs
        // (pipe-select bits 4/8-10). Route DSP ALU forms through the GP
        // handlers by major opcode (see Enc::Dalu dispatch below). The args
        // field is a union of a template's forms; per metag-dis.c
        // print_dalu the accumulator/QUICKRoT special forms are selected
        // per-word by bits 7 (ACC2 src), 6+8 (XACC), 7+2 (DACC dest) and
        // 6 (QUICKRoT) when the template carries the matching DSP_ARGS_*
        // bit; forms 16+ (args >= 0x8000) are MAC/DSP-register forms.
        // Exclude those words (they keep bailing) and execute plain forms.
        // False positives cannot occur for GP words: a GP encoding matches
        // its GP template first in OPTAB order.
        let dsp_alu = tp.ty == InsnType::Dsp && tp.enc == Enc::Dalu
            && tp.args < 0x8000
            // Template-usage dual-issue forms (DLT/DT: bits 25=0,1=1 per
            // print_dalu is_template) go to exec_dlt instead.
            && ((w & 0x0200_0002) != 0x2 || tp.opc >> 28 == 9)
            && !(tp.args & 0x04 != 0 && w & 0x40 != 0);
        let dsp_tmpl_use = tp.ty == InsnType::Dsp && tp.enc == Enc::Dalu && (w & 0x0200_0002) == 0x2 && tp.opc >> 28 != 9;
        if tp.ty != InsnType::Gp && !dsp_alu && !dsp_tmpl_use && tp.enc != Enc::Dtemplate {
            bail!("DSP/FPU instruction not implemented");
        }
        self.trace_copy_func(pc, w);
        if tp.cond && !self.cond(w >> 1) && !(tp.enc == Enc::MovPort && ((w >> 1) & 0xf) == 15) {
            if env_on!("METAEMU_TRACE_COND") {
                eprintln!("[COND] skip pc={:#x} insn={:08x} name={} enc={:?} condcode={}", pc, w, tp.name, tp.enc, (w>>1)&0xf);
            }
            return Ok(Flow::Next);
        }
        // Cheap prefilter: the special-cased names all start with R/L/N.
        if matches!(tp.name.as_bytes().first(), Some(b'R' | b'L' | b'N')) { match tp.name {
            // RTH: switch execution level, continue with the next instruction.
            "RTH" => { let r = self.active_regs(); r.istat = !r.istat; return Ok(Flow::Next); }
            // RTI: return to background at PCX; PCX = where the next trigger enters.
            "RTI" => {
                let me = self.active_thread as usize;
                if let Some(saved) = self.threads[me].isr_saved_d1_5.take() {
                    self.threads[me].regs.d1[5] = saved;
                }
                let r = self.active_regs();
                r.istat = false;
                let target = r.pcx;
                r.pcx = pc.wrapping_add(4);
                return Ok(Flow::Jump(target));
            }
            // Inter-thread locks: single-host emulation, nothing to arbitrate.
            // (The kernel also brackets these with SWAP TXMASKI, which already
            // masks the trigger, so LOCK as NOP is not the divergence.)
            "LOCK0" | "LOCK1" | "LOCK2" => {
                // META global lock. LOCK1/LOCK2 acquire (stall while another
                // thread owns it; LOCK2 also stops every other thread, see
                // schedule()), LOCK0 releases. A no-op model broke the MEOS
                // cross-thread critical sections once threads interleave.
                if env_on!("METAEMU_NO_HWLOCK") { return Ok(Flow::Next); }
                let me = self.active_thread;
                let lvl = match tp.name { "LOCK1" => 1, "LOCK2" => 2, _ => 0 };
                if lvl == 0 {
                    if matches!(self.hw_lock, Some((o, _)) if o == me) { self.hw_lock = None; }
                    return Ok(Flow::Next);
                }
                match self.hw_lock {
                    Some((o, l)) if o != me => { let _ = l; self.slice_left = 0; return Ok(Flow::Jump(pc)); }
                    Some((_, l)) => { self.hw_lock = Some((me, l.max(lvl))); }
                    None => { self.hw_lock = Some((me, lvl)); }
                }
                return Ok(Flow::Next);
            }
            // NOP (0xA0FFFFFE, exact match in the binutils table): no operation.
            "NOP" => return Ok(Flow::Next),
            _ => {}
        } }
        let r = match tp.enc {
            Enc::Branch => {
                // META PC-relative branch: 19-bit signed word offset in bits 23-5
                // (same field as CALLR/JUMP), target = PC + (offset << 2).
                // The previous (w>>4)&0xffffff form double-counted bit 4 and
                // mis-signed negative offsets, landing in zero-padded regions.
                let off = sext((w >> 5) & 0x7ffff, 19).wrapping_mul(4);
                // "B<cc>R" = branch-repeat on the TXRPT (CT.3) hardware loop counter.
                // ASSUME: taken while TXRPT != 0, decremented when taken
                // (so MOV TXRPT,#n runs the loop body n+1 times).
                if tp.name.len() > 1 && tp.name.ends_with('R') {
                    let r = self.active_regs();
                    if r.ct[3] == 0 { return Ok(Flow::Next); }
                    r.ct[3] -= 1;
                }
                Ok(Flow::Jump(pc.wrapping_add(off as u32)))
            }
            Enc::Callr => {
                let reg_unit = short_unit(w >> 3);
                let off = sext((w >> 5) & 0x7ffff, 19).wrapping_mul(4);
                let _ = self.wr(reg_unit, w & 7, pc.wrapping_add(4));
                Ok(Flow::Jump(pc.wrapping_add(off as u32)))
            }
            Enc::Jump => {
                let unit = short_unit(w);
                let no = (w >> 19) & 31;
                let base = self.rd(unit, no).unwrap_or(0);
                let target = base.wrapping_add((w >> 3) & 0xffff);
                if tp.name == "CALL" {
                    let _ = self.wr(unit, no, pc.wrapping_add(4));
                }
                Ok(Flow::Jump(target))
            }
            Enc::Alu => self.exec_alu(w, pc, tp),
            // DSP-pipe ALU/shift/bitop forms (see dsp_alu above): same field
            // layout as their GP counterparts, dispatched by major opcode.
            Enc::Dalu => if (w & 0x0200_0002) == 0x2 && tp.opc >> 28 != 9 { self.exec_dlt(w, tp) } else { match tp.opc >> 28 {
                5 => self.exec_shift(w, tp),
                7 => self.exec_bitop(w, tp),
                _ => self.exec_alu(w, pc, tp),
            } },
            Enc::Cmp => self.exec_cmp(w, tp),
            Enc::Shift => self.exec_shift(w, tp),
            Enc::MovU2U => {
                // Decode fixes for MOV forms whose unit/index fields do not
                // follow the generic layout (verified against objdump metag):
                //   0x01380804  MOV D1.7,  D1RtP   (stage2 save return addr)
                //   0x01200e04  MOV D1RtP, D1.7    (stage2 restore)
                //   0xa3208880  MOV A1.2,  D1RtP   (imageB .data dest)
                match w {
                    0x0138_0804 => { let v = self.active_regs_ref().d1[4]; self.active_regs().d1[7] = v; return Ok(Flow::Next); }
                    0x0120_0e04 => { let v = self.active_regs_ref().d1[7]; self.active_regs().d1[4] = v; return Ok(Flow::Next); }
                    0xa320_8880 => { let v = self.active_regs_ref().d1[4]; self.active_regs().a1[2] = v; return Ok(Flow::Next); }
                    // 0xa34004a0  MOV PC,D0.8  (stage2/imageB absolute jump)
                    // Generic decode gives du=5,dn=0,su=1,sn=8 (MOV D0.5,D1.8)
                    // because the PC destination (unit 0xA) is encoded in the
                    // source-unit field position. Handle explicitly.
                    0xa340_04a0 => { let v = self.active_regs_ref().d0[8]; return Ok(Flow::Jump(v)); }
                    _ => {}
                }
                let du = (w >> 5) & 0xf;
                let dn = (w >> 14) & 31;
                let is_kick = (w & 1) != 0 && (w >> 9) & 1 == 0;
                let su = if is_kick { U_TR } else { (w >> 10) & 0xf };
                if w >> 28 == 0xA && (w >> 24) & 0xf == 3 && su == 0xf {
                    bail!("RTI/RTH not implemented");
                }
                let sn = (w >> 19) & 31;
                // Reading TXSTAT/TXSTATI blocks until a trigger is pending
                // (TXPOLL/TXPOLLI are the non-blocking forms). The TBI wait path
                // (BoingWait) idles this way. Retry the instruction and yield.
                if su == U_TR && (sn == 0 || sn == 2) {
                    let r = self.active_regs_ref();
                    let pend = if sn == 0 { r.tr[0] & r.tr[1] } else { (r.tr[2] & r.tr[3]) | (r.tr[2] & 4) };
                    if pend & 0xFFFF == 0 {
                        let r = self.active_regs();
                        r.waiting = true;
                        r.wait_i = sn == 2;
                        self.slice_left = 0;
                        self.idle_skip();
                        return Ok(Flow::Jump(pc));
                    }
                    let r = self.active_regs();
                    r.waiting = false;
                    // The TBI wait path (0x80022808: MOV D0Ar4,TXSTATI ; MOV D1Ar3,
                    // TXDIVTIME) takes the trigger number from IRQENC, then acks it
                    // with LSL TXSTATI,#1,IRQENC. IRQENC must therefore describe the
                    // trigger returned by this read, not the last interrupt entry,
                    // otherwise a stale value acks the wrong bit forever.
                    let bit = 31 - (pend & 0xFFFF).leading_zeros();
                    r.ct[28] = (r.ct[28] & !0x0F00_0000) | (bit & 0xF) << 24;
                }
                let Some(v) = self.rd(su, sn) else { bail!("MOV from unit {}", su) };
                if env_on!("METAEMU_TRACE_MOV") && pc < 0xE004_0000 {
                    eprintln!("[MOV] pc={:#x} insn={:08x} du={} dn={} su={} sn={} v={:#x}", pc, w, du, dn, su, sn, v);
                }
                match self.wr(du, dn, v) { Ok(Some(t)) => Ok(Flow::Jump(t)), Ok(None) => Ok(Flow::Next), Err(e) => bail!("{}", e) }
            }
            Enc::MovCt => {
                let no = (w >> 19) & 31;
                let is_trace = (w >> 2) & 1 != 0;
                let mut v = (w >> 3) & 0xffff;
                if (w >> 1) & 1 != 0 { v = sext(v, 16) as u32; }
                if w & 1 != 0 { v <<= 16; } // MOVT
                if !is_trace { self.active_regs().ct[no as usize] = v; }
                Ok(Flow::Next)
            }
            Enc::Swap => {
                let (su, sn) = ((w >> 10) & 0xf, (w >> 19) & 31);
                let (du, dn) = ((w >> 5) & 0xf, (w >> 14) & 31);
                // SWAP PC,D1RtP is encoded with unit 0xA for PC (a3200aa0).
                let su = if su == 0xA { U_PC } else { su };
                let du = if du == 0xA { U_PC } else { du };
                let pc = self.active_regs_ref().pc;
                let a = if su == U_PC { pc } else { self.rd(su, sn).unwrap_or(0) };
                // SWAP PC,D1RtP acts as a call: the non-PC register gets the
                // return address (PC+4, the delay-slot successor).
                let b = if du == U_PC { pc.wrapping_add(4) } else { self.rd(du, dn).unwrap_or(0) };
                if su == U_PC { self.active_regs().pc = b; } else { self.wr(su, sn, b).map_err(anyhow::Error::msg)?; }
                if du == U_PC { self.active_regs().pc = a; } else { self.wr(du, dn, a).map_err(anyhow::Error::msg)?; }
                let np = self.active_regs_ref().pc;
                if env_on!("METAEMU_SWAP_DBG") { eprintln!("[SWAP] pc={:#x} su={} sn={} du={} dn={} a={:#x} b={:#x} newpc={:#x}", pc, su, sn, du, dn, a, b, np); }
                Ok(if su == U_PC || du == U_PC { Flow::Jump(np) } else { Flow::Next })
            }
            Enc::GetSet => self.exec_get_set(w, tp),
            // MOVx dest[,pair],RD: pop the read pipeline. MOVL (minor 2)
            // pops a (lo,hi) pair into dest and its pair-unit register;
            // MOVB/W/D pop a single (zero-extended by the load) value.
            // MOVLNV's "NV" is the no-valid-check variant, not a condition
            // (exempted from the cond skip above).
            Enc::MovPort => {
                let (lo, hi) = self.active_regs().rd_fifo.borrow_mut().pop_front().unwrap_or((0, 0));
                let mut jump = None;
                if (w >> 24) & 0xf == 2 {
                    let du = short_unit((w >> 5) & 3);
                    match self.wr(du, (w >> 14) & 31, lo) { Ok(t) => jump = t, Err(e) => bail!("{}", e) }
                    match self.wr(pair_unit(du), (w >> 9) & 31, hi) { Ok(t) => if jump.is_none() { jump = t; }, Err(e) => bail!("{}", e) }
                } else {
                    match self.wr((w >> 5) & 0xf, (w >> 14) & 31, lo) { Ok(t) => jump = t, Err(e) => bail!("{}", e) }
                }
                Ok(match jump { Some(t) => Flow::Jump(t), None => Flow::Next })
            }
            Enc::Xfr => self.exec_xfr(w, tp),
            // DSP template definition (D T0..TF #f0,#f1,#f2,#f3): store the
            // four 5-bit register codes; template-number from the template
            // name's low opcode bits (TEMPLATE_INSN opc|n).
            Enc::Dtemplate if tmpl_h11() => self.exec_tmpl_h11(w, tp),
            Enc::Dtemplate => {
                let n = (tp.opc & 0xf) as usize;
                let r = self.active_regs();
                r.tmpl[n] = [(w >> 19) & 31, (w >> 14) & 31, (w >> 9) & 31, (w >> 4) & 31];
                Ok(Flow::Next)
            }
            Enc::GetSetExt => self.exec_get_set_ext(w, tp),
            Enc::MgetMset => self.exec_mget_mset(w, tp),
            Enc::CondSet => {
                let su = (w >> 10) & 0xf;
                let sn = if su == U_RD { 0 } else { (w >> 19) & 31 };
                let size = match w & 0x201 { 0x201 => 8, 0x200 => 4, 0x001 => 2, _ => 1 };
                let base = self.rd(short_unit(w >> 5), (w >> 14) & 31).unwrap_or(0);
                let (Some(lo), hi) = (self.rd(su, sn), self.rd(pair_unit(su), sn).unwrap_or(0)) else { bail!("SETcc unit") };
                match self.st(base, size, lo, hi) { Ok(()) => Ok(Flow::Next), Err(e) => bail!("{}", e) }
            }
            Enc::Switch => {
                // Software trap: background HALT trigger (TXSTATI.BGNDHALT), reason
                // TRAP in TXSTATUS.MAJOR_HALT; PC stays on the SWITCH (the TBI
                // handler steps over it, see Linux traps.c step_over_switch).
                let r = self.active_regs();
                r.tr[2] |= 4;
                r.ct[2] &= !0x000C_0000; // MAJHALT_TRAP = 0
                Ok(Flow::Jump(pc))
            }
            Enc::Cacher | Enc::Cachew | Enc::Icache => Ok(Flow::Next), // cache maintenance: no-op
            Enc::Kick => Ok(Flow::Next), // ASSUME: thread kick has no effect in the emulator
            Enc::Bitop => self.exec_bitop(w, tp),
            Enc::MinMax => {
                let bu = if (w >> 24) & 0xf != 0 { U_D1 } else { U_D0 };
                let a = self.rd(bu, (w >> 14) & 31).unwrap() as i32;
                let b = self.rd(bu, (w >> 9) & 31).unwrap() as i32;
                let r = if tp.name.starts_with("MIN") { a.min(b) } else { a.max(b) };
                let _ = self.wr(bu, (w >> 19) & 31, r as u32);
                Ok(Flow::Next)
            }
            // MDRD: read pipeline drain. Loads queued with MOVx RA..,[...]
            // that were never popped through RD are discarded: the firmware
            // prefetches speculatively and drains before the next use (0286
            // MP3 Huffman walk at 0xB00F11D8: stale entries made MOVS RD
            // return an old value, the tree walk ran off the table and T0
            // spun forever at 100%).
            // The operand is the number of entries to drain (binutils prints
            // MDRD #n, n = bits 7..8 + 1): the synthesis loop at 0xB012D0AC
            // primes 4 MOVD RA loads and ends with MDRD #4.
            Enc::Mdrd => {
                let n = ((w >> 7) & 3) + 1;
                let f = self.active_regs().rd_fifo.borrow_mut();
                for _ in 0..n { if f.pop_front().is_none() { break; } }
                Ok(Flow::Next)
            }
            _ => bail!("encoding {:?} not implemented", tp.enc),
        };
        r
    }

    /// DSPRAM buffer-operand address for register code 16..31 (binutils
    /// metag_dsp_tmpl_regtab): 16..19 = A?.0(+ARI/AWI forms), 20..23 = A?.1,
    /// 24..27 = B?.0, 28..31 = B?.1, where A = AW (store) / AR (load) and
    /// B = BW (store) / BR (load). Codes 17/21/25/29 post-increment the base
    /// register; the others with an index register post-increment the index.
    /// Step is one 32-bit element (ASSUME: DSPRAM accesses are word-sized;
    /// internal consistency is what matters — DSPRAM is only reached via
    /// DSP operands). Applies the post-increment side effect.
    fn dsp_ram_addr(&mut self, unit1: bool, code: u32, store: bool) -> u32 {
        if tmpl_h11() { return self.dsp_ram_addr_h11(unit1, code, store); }
        // dsp_ram_regs indices: AR.0=0 AR.1=1 AW.0=2 AW.1=3 BR.0=4 BR.1=5
        // BW.0=6 BW.1=7 ARI.0=8 ARI.1=9 AWI.0=10 AWI.1=11 BRI.0=12
        // BRI.1=13 BWI.0=14 BWI.1=15.
        let (base_i, idx_i, inc_base) = match code {
            16 => (if store { 2 } else { 0 }, None, false),
            17 => (if store { 2 } else { 0 }, None, true),
            18 => (if store { 2 } else { 0 }, Some(if store { 10 } else { 8 }), false),
            19 => (if store { 2 } else { 0 }, Some(if store { 11 } else { 9 }), false),
            20 => (if store { 3 } else { 1 }, None, false),
            21 => (if store { 3 } else { 1 }, None, true),
            22 => (if store { 3 } else { 1 }, Some(if store { 10 } else { 8 }), false),
            23 => (if store { 3 } else { 1 }, Some(if store { 11 } else { 9 }), false),
            24 => (if store { 6 } else { 4 }, None, false),
            25 => (if store { 6 } else { 4 }, None, true),
            26 => (if store { 6 } else { 4 }, Some(if store { 14 } else { 12 }), false),
            27 => (if store { 6 } else { 4 }, Some(if store { 15 } else { 13 }), false),
            28 => (if store { 7 } else { 5 }, None, false),
            29 => (if store { 7 } else { 5 }, None, true),
            30 => (if store { 7 } else { 5 }, Some(if store { 14 } else { 12 }), false),
            _ => (if store { 7 } else { 5 }, Some(if store { 15 } else { 13 }), false),
        };
        let r = &mut self.active_regs().dsp_ram_regs[unit1 as usize];
        let addr = r[base_i].wrapping_add(idx_i.map_or(0, |i| r[i]));
        if inc_base { r[base_i] = r[base_i].wrapping_add(4); }
        if let Some(i) = idx_i { r[i] = r[i].wrapping_add(4); }
        addr
    }

    fn dsp_ram_read(&mut self, unit1: bool, code: u32) -> u32 {
        let a = self.dsp_ram_addr(unit1, code, false);
        let ram = &self.active_regs().dsp_ram[unit1 as usize];
        dram_rd(ram, a)
    }

    fn dsp_ram_write(&mut self, unit1: bool, code: u32, val: u32) {
        let a = self.dsp_ram_addr(unit1, code, true);
        let ram = &mut self.active_regs().dsp_ram[unit1 as usize];
        dram_wr(ram, a, val);
    }

    /// DSP register-file read by dsp_regtab number: 0..15 = RAM pointer
    /// regs, 16..19 = accumulator parts AC?.0..3.
    fn dsp_reg_read(&self, unit1: bool, code: u32) -> u32 {
        let r = self.active_regs_ref();
        if code < 16 { r.dsp_ram_regs[unit1 as usize][code as usize] }
        else { r.acc[unit1 as usize][(code - 16) as usize] as u32 }
    }

    fn dsp_reg_write(&mut self, unit1: bool, code: u32, val: u32) {
        let r = self.active_regs();
        if code < 16 { r.dsp_ram_regs[unit1 as usize][code as usize] = val; }
        else { r.acc[unit1 as usize][(code - 16) as usize] = val as i32 as i64; }
    }

    /// Major-9 DSP MOV (opc 0x91/0x92, print_dalu OPC_9 group):
    /// 0x91: dest = DSP reg (bits19), src = GP reg / ACC (bit7) / imm5 (bit1);
    /// 0x92: dest = GP reg (bits19), src = DSP reg (bits9).
    /// bit0 = data unit (D1), bit2 = dual-unit (not modelled: bail).
    fn exec_dsp_mov9(&mut self, w: u32, tp: &'static Template) -> Result<Flow> {
        let dual = w & 0x4 != 0;
        let minor91 = (tp.opc >> 24) & 0xff == 0x91;
        let dest_code = (w >> 19) & 31;
        // Immediate form (bit1): imm5 at bits9-13. Register form: src at
        // bits14-18 (verified: 91228004 MOV D0BR.0,D0.10 has f14=10).
        let imm = w & 0x2 != 0;
        let src_code = if imm { (w >> 9) & 31 } else { (w >> 14) & 31 };
        let primary1 = w & 1 != 0;
        let units: &[bool] = if dual { &[primary1, !primary1] } else { &[primary1] };
        for &unit1 in units {
            let base = if unit1 { U_D1 } else { U_D0 };
            let val: u32 = if imm && tmpl_h11() {
                // objdump: 9150000a MOV D0AWI.0,#0x1 / 914fff92 MOV D0ARI.1,#-14:
                // signed 16-bit immediate at bits 3..18.
                sext((w >> 3) & 0xffff, 16) as u32
            } else if imm {
                sext(src_code, 5) as u32
            } else if minor91 {
                if w & 0x80 != 0 {
                    if !(16..20).contains(&src_code) { bail!("DSP MOV9 ACC src code {}", src_code); }
                    self.dsp_reg_read(unit1, src_code)
                } else {
                    self.rd(base, src_code).unwrap_or(0)
                }
            } else {
                if src_code >= 20 { bail!("DSP MOV9 DSP src code {}", src_code); }
                self.dsp_reg_read(unit1, src_code)
            };
            if minor91 {
                if dest_code >= 20 { bail!("DSP MOV9 DSP dest code {}", dest_code); }
                self.dsp_reg_write(unit1, dest_code, val);
            } else {
                match self.wr(base, dest_code, val) { Ok(Some(t)) => return Ok(Flow::Jump(t)), Ok(None) => {}, Err(e) => bail!("{}", e) }
            }
        }
        Ok(Flow::Next)
    }

    /// Template operand read: codes 0..15 = GP reg of the unit,
    /// 16..31 = DSPRAM buffer operand (load table AR/BR side).
    fn tmpl_read(&mut self, unit1: bool, code: u32) -> u32 {
        if code < 16 { self.rd(if unit1 { U_D1 } else { U_D0 }, code).unwrap_or(0) }
        else { self.dsp_ram_read(unit1, code) }
    }

    fn tmpl_write(&mut self, unit1: bool, code: u32, val: u32) {
        if code < 16 { let _ = self.wr(if unit1 { U_D1 } else { U_D0 }, code, val); }
        else { self.dsp_ram_write(unit1, code, val); }
    }

    /// Template-usage DSP ALU instruction (DLT/DT/DLZT/DLPT forms: bit25=0,
    /// bit1=1). The instruction's own register fields encode the memory
    /// operand and the template index (decode_template_definition in
    /// binutils); the operation (mnemonic) executes with operands from the
    /// template definition. Field mapping ASSUME (H9, from kernel
    /// evidence): tmpl = [f0, src1, src2, dst]; a load-form memory
    /// operand replaces src2, a store-form writes the result to memory
    /// with src1 = accumulator (ACC2 forms, part from the instruction
    /// dest field). Load-form results go to the accumulator
    /// [dst&3] (or the DACC part/mode for DACC forms, or DSPRAM when
    /// dst >= 16) — never to GP registers: GP-dest mappings made F4C0
    /// priming clobber D0.10/D0Ar6 (TXLCOUNT sources) and hung its
    /// hardware loops (d5/d10 profiles). F780's T0=[0,9,18,8] under
    /// this model accumulates AC0.0 += D?.9 * mem, matching the
    /// printed DLZT MUL AC0.0 form.
    /// Dual-unit forms (bit4) execute in both units; a dual GP-memory
    /// operand is a 64-bit pair (lo = D0 unit, hi = D1 unit, step 8).
    fn exec_dlt(&mut self, w: u32, tp: &'static Template) -> Result<Flow> {
        static H10: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *H10.get_or_init(|| std::env::var("METAEMU_TMPL").map(|v| v == "h10").unwrap_or(false)) {
            return self.exec_dlt_h10(w, tp);
        }
        if tmpl_h11() {
            let n = ((w >> 9) & 0xf) as usize;
            self.active_regs().tdef_t[n] = Some(tp);
            self.active_regs().tdef_mac[n] = tmpl_mac_shape(w, tp);
            self.active_regs().tdef_w[n] = w;
            return Ok(Flow::Next);
        }
        if tp.args & 0x08 != 0 && (w >> 6) & 5 == 5 { bail!("XACC template form not implemented"); }
        if tp.args & 0x04 != 0 && w & 0x40 != 0 { bail!("QUICKRoT template form not implemented"); }
        let dual = w & 0x10 != 0;
        let unit1 = (w >> 24) & 1 != 0;
        let load = (w >> 13) & 1 != 0;
        let dspram = (w >> 17) & 3 == 3;
        let tidx = ((w >> 9) & 0xf) as usize;
        let t = self.active_regs_ref().tmpl[tidx];
        let units: &[bool] = if dual { &[false, true] } else if unit1 { &[true] } else { &[false] };
        // Memory operand address (GP forms) and post-increment.
        let step: u32 = if dual { 8 } else { 4 };
        let mut gp_addr: u32 = 0;
        let mut gp_post: Option<(u32, u32, i32)> = None;
        if !dspram {
            let au = if (w >> 23) & 1 != 0 { U_A1 } else { U_A0 };
            let base_no = (w >> 19) & 0xf;
            let base = self.rd(au, base_no).unwrap_or(0);
            if (w >> 18) & 1 != 0 {
                gp_addr = base;
                gp_post = match (w >> 14) & 3 { 1 => Some((au, base_no, step as i32)), 3 => Some((au, base_no, -(step as i32))), _ => None };
            } else {
                let off_no = (w >> 14) & 0xf;
                let off = self.rd(au, off_no).unwrap_or(0);
                gp_addr = base.wrapping_add(off);
                gp_post = Some((au, off_no, step as i32));
            }
        }
        // Load memory values per unit (before any writes).
        let mut memval: [u32; 2] = [0, 0];
        if load {
            if dspram {
                let code = (w >> 19) & 31;
                for &u in units { memval[u as usize] = self.dsp_ram_read(u, code); }
            } else if dual {
                memval[0] = self.ld32(gp_addr).map_err(anyhow::Error::msg)?;
                memval[1] = self.ld32(gp_addr.wrapping_add(4)).map_err(anyhow::Error::msg)?;
            } else {
                memval[unit1 as usize] = self.ld32(gp_addr).map_err(anyhow::Error::msg)?;
            }
            if let Some((au, no, d)) = gp_post { let v = self.rd(au, no).unwrap_or(0); let _ = self.wr(au, no, v.wrapping_add(d as u32)); }
        }
        let major = tp.opc >> 28;
        let dacc = tp.args & 0x10 != 0 && (w & 0x84) != 0;
        let acc_mode = w & 0x84; // 0x04 zero, 0x80 add, 0x84 sub (DACC path)
        let acc2_src = tp.args & 0x02 != 0 && (w >> 7) & 1 != 0;
        let mut results: [u32; 2] = [0, 0];
        let instr_part = (((w >> 19) & 31) & 3) as usize;
        for &u in units.iter() {
            let s1 = if acc2_src { self.active_regs_ref().acc[u as usize][instr_part] as u32 } else { self.tmpl_read(u, t[1]) };
            let s2 = if load { memval[u as usize] } else { self.tmpl_read(u, t[2]) };
            let r: u32 = match major {
                0 => s1.wrapping_add(s2),
                1 => s1.wrapping_sub(s2),
                2 => s1 & s2,
                3 => s1 | s2,
                4 => s1 ^ s2,
                5 => match tp.name {
                    n if n.starts_with("ASL") || n.starts_with("LSL") => s1 << (s2 & 31),
                    n if n.starts_with("ASR") => ((s1 as i32) >> (s2 & 31)) as u32,
                    n if n.starts_with("LSR") => s1 >> (s2 & 31),
                    _ => bail!("DLT shift variant {}", tp.name),
                },
                6 => s1.wrapping_mul(s2),
                7 => match tp.name {
                    "ABS" => (s1 as i32).unsigned_abs(),
                    "NORM" => norm32(s1),
                    "NEG" => 0u32.wrapping_sub(s1),
                    _ => bail!("DLT bitop variant {}", tp.name),
                },
                _ => bail!("DLT major {:#x} not implemented", major),
            };
            results[u as usize] = r;
            if dacc {
                let acc = &mut self.active_regs().acc[u as usize][instr_part];
                let rv = r as i32 as i64;
                *acc = match acc_mode { 0x04 => rv, 0x80 => acc.wrapping_add(rv), _ => acc.wrapping_sub(rv) };
            } else if !load {
                // store form: result goes to the memory operand
                if dspram {
                    let code = (w >> 19) & 31;
                    self.dsp_ram_write(u, code, r);
                } else if dual {
                    self.st32(gp_addr.wrapping_add(if u { 4 } else { 0 }), r).map_err(anyhow::Error::msg)?;
                } else {
                    self.st32(gp_addr, r).map_err(anyhow::Error::msg)?;
                }
            } else if t[3] >= 16 {
                self.dsp_ram_write(u, t[3], r);
            } else {
                let acc = &mut self.active_regs().acc[u as usize][(t[3] & 3) as usize];
                *acc = r as i32 as i64;
            }
        }
        if !load && !dspram {
            if let Some((au, no, d)) = gp_post { let v = self.rd(au, no).unwrap_or(0); let _ = self.wr(au, no, v.wrapping_add(d as u32)); }
        }
        Ok(Flow::Next)
    }

    /// H10 (METAEMU_TMPL=h10), from gas tc-metag.c parse_dalu +
    /// interpret_template_regs + parse_dtemplate: a DaOpPaMe ("t" flag)
    /// DSP ALU instruction reuses the ALU register fields for the memory
    /// operand (bits 19/14) and the template index (bits 9..12). The template
    /// definition `D Tn r0,r1,r2,r3` holds data-register numbers (unit from
    /// the instruction). ASSUME: r0 = ALU dest, r1/r2 = ALU sources, r3 =
    /// register transferred by the parallel memory op (store reads it before
    /// the ALU write, load writes it after the ALU read).
    fn exec_dlt_h10(&mut self, w: u32, tp: &'static Template) -> Result<Flow> {
        let dual = w & 0x10 != 0;
        let unit1 = (w >> 24) & 1 != 0;
        let load = (w >> 13) & 1 != 0;
        let dspram = (w >> 17) & 3 == 3;
        let tidx = ((w >> 9) & 0xf) as usize;
        let t = self.active_regs_ref().tmpl[tidx];
        let units_buf = [if dual { false } else { unit1 }, true];
        let units: &[bool] = if dual { &units_buf[..] } else { &units_buf[..1] };
        let du = |u: bool| if u { U_D1 } else { U_D0 };
        let step: u32 = if dual { 8 } else { 4 };
        let mut gp_addr = 0u32;
        let mut gp_post: Option<(u32, u32, i32)> = None;
        if !dspram {
            let au = if (w >> 23) & 1 != 0 { U_A1 } else { U_A0 };
            let base_no = (w >> 19) & 0xf;
            let base = self.rd(au, base_no).unwrap_or(0);
            if (w >> 18) & 1 != 0 {
                gp_addr = base;
                gp_post = match (w >> 14) & 3 { 1 => Some((au, base_no, step as i32)), 3 => Some((au, base_no, -(step as i32))), _ => None };
            } else {
                let off_no = (w >> 14) & 0xf;
                gp_addr = base.wrapping_add(self.rd(au, off_no).unwrap_or(0));
                gp_post = Some((au, off_no, step as i32));
            }
        }
        // Snapshot operands (parallel semantics).
        let mut s1 = [0u32; 2]; let mut s2 = [0u32; 2]; let mut xv = [0u32; 2];
        for &u in units {
            s1[u as usize] = self.rd(du(u), t[1]).unwrap_or(0);
            s2[u as usize] = self.rd(du(u), t[2]).unwrap_or(0);
            xv[u as usize] = self.rd(du(u), t[3]).unwrap_or(0);
        }
        // Memory phase.
        let mut memval = [0u32; 2];
        for (k, &u) in units.iter().enumerate() {
            let a = gp_addr.wrapping_add(if dual { 4 * k as u32 } else { 0 });
            if dspram {
                let code = (w >> 19) & 31;
                if load { memval[u as usize] = self.dsp_ram_read(u, code); } else { self.dsp_ram_write(u, code, xv[u as usize]); }
            } else if load {
                memval[u as usize] = self.ld32(a).map_err(anyhow::Error::msg)?;
            } else {
                self.st32(a, xv[u as usize]).map_err(anyhow::Error::msg)?;
            }
        }
        if let Some((au, no, d)) = gp_post { let v = self.rd(au, no).unwrap_or(0); let _ = self.wr(au, no, v.wrapping_add(d as u32)); }
        // ALU phase.
        let major = tp.opc >> 28;
        let dacc = tp.args & 0x10 != 0 && (w & 0x84) != 0;
        let acc_mode = w & 0x84;
        for &u in units {
            let (a, b) = (s1[u as usize], s2[u as usize]);
            let r: u32 = match major {
                0 => a.wrapping_add(b), 1 => a.wrapping_sub(b), 2 => a & b, 3 => a | b, 4 => a ^ b,
                5 => match tp.name {
                    n if n.starts_with("ASL") || n.starts_with("LSL") => a << (b & 31),
                    n if n.starts_with("ASR") => ((a as i32) >> (b & 31)) as u32,
                    _ => a >> (b & 31),
                },
                6 => ((a as i16 as i32).wrapping_mul(b as i16 as i32)) as u32,
                _ => a,
            };
            if dacc {
                let part = (t[0] & 3) as usize;
                let acc = &mut self.active_regs().acc[u as usize][part];
                let rv = r as i32 as i64;
                *acc = match acc_mode { 0x04 => rv, 0x80 => acc.wrapping_add(rv), _ => acc.wrapping_sub(rv) };
            } else {
                let _ = self.wr(du(u), t[0], r);
            }
        }
        if load { for &u in units { let _ = self.wr(du(u), t[3], memval[u as usize]); } }
        Ok(Flow::Next)
    }


    /// H11 DSP RAM operand (codes 16..31, binutils metag_dsp_tmpl_regtab):
    /// bit3 = bank B, bit2 = pointer 1, bits1..0: 0 ptr, 1 ptr++, 2 ptr+I.0++,
    /// 3 ptr+I.1++. Read operands use AR/BR + ARI/BRI, writes AW/BW + AWI/BWI.
    /// Pointers count 32-bit words; access at ptr, then post-modify.
    fn dsp_ram_addr_h11(&mut self, unit1: bool, code: u32, store: bool) -> u32 {
        let b = (code >> 3) & 1; let p = (code >> 2) & 1; let m = code & 3;
        // dsp_ram_regs: AR.0=0 AR.1=1 AW.0=2 AW.1=3 BR.0=4 BR.1=5 BW.0=6 BW.1=7
        //               ARI.0=8 ARI.1=9 AWI.0=10 AWI.1=11 BRI.0=12 BRI.1=13 BWI.0=14 BWI.1=15
        let ptr_i = (b * 4 + if store { 2 } else { 0 } + p) as usize;
        let inc_i = (8 + b * 4 + if store { 2 } else { 0 }) as usize;
        // TXDRSIZE (CT.15): bank A modulo size bits 0..11, bank B bits 16..27
        // (Linux metag_regs.h RAMODSIZE/RBMODSIZE). Pointer updates wrap in
        // the region aligned to the next power of two >= size.
        let drsize = self.active_regs_ref().ct[15];
        let msize = if b == 1 { (drsize >> 16) & 0xfff } else { drsize & 0xfff };
        let r = &mut self.active_regs().dsp_ram_regs[unit1 as usize];
        let a = r[ptr_i];
        let inc = match m { 1 => Some(1u32), 2 => Some(r[inc_i]), 3 => Some(r[inc_i + 1]), _ => None };
        if let Some(d) = inc {
            let mut n = a.wrapping_add(d);
            if msize >= 2 && !env_on!("METAEMU_NO_DRMOD") {
                let p2 = msize.next_power_of_two();
                let start = a & !(p2 - 1);
                n = start.wrapping_add((n.wrapping_sub(start) as i32).rem_euclid(msize as i32) as u32);
            }
            r[ptr_i] = n;
        }
        a.wrapping_mul(4)
    }
    fn h11_read(&mut self, unit1: bool, code: u32) -> u32 {
        if (16..20).contains(&code) && env_on!("METAEMU_TMPL_ACC16") {
            return self.active_regs_ref().acc[unit1 as usize][(code - 16) as usize] as u32;
        }
        if code < 16 { let r = self.active_regs_ref(); return if unit1 { r.d1[code as usize] } else { r.d0[code as usize] }; }
        let a = self.dsp_ram_addr_h11(unit1, code, false);
        let ram = &self.active_regs().dsp_ram[unit1 as usize];
        let n = ram.len();
        dram_rd(ram, a)
    }
    fn h11_write(&mut self, unit1: bool, code: u32, val: u32) {
        if (16..20).contains(&code) && env_on!("METAEMU_TMPL_ACC16") {
            self.active_regs().acc[unit1 as usize][(code - 16) as usize] = val as i32 as i64; return;
        }
        if code < 16 { let _ = self.wr(if unit1 { U_D1 } else { U_D0 }, code, val); return; }
        let a = self.dsp_ram_addr_h11(unit1, code, true);
        let ram = &mut self.active_regs().dsp_ram[unit1 as usize];
        let n = ram.len();
        dram_wr(ram, a, val);
    }
    /// H11: `D Tn o0,o1,o2[,o3]` executes the template recorded by the last
    /// DaOpPaMe definition of Tn (tc-metag.c parse_dtemplate: operands are
    /// data-register numbers; 3-operand form = minor 0x3, no memory part).
    /// ALU: o0 <- o1 op o2 (DACC defs: accumulator part o0&3). Memory: the
    /// definition's address (base/offset/post-inc, or DSPRAM pointer) with
    /// data register o3 (store reads o3 before the ALU, load writes after).
    /// Fast path of exec_tmpl_h11 for its dominant shape on 0037 (MP3
    /// synthesis MAC, ~80% of template executions): MUL into the accumulator,
    /// load through the read pipeline from a register-addressed buffer, no
    /// DSP-RAM memory side, default H11 options. Same operations in the same
    /// order as the generic path (operand reads, pipeline pop/push, post
    /// modify, MAC, pipeline write-back); METAEMU_TMPL_NO_FAST disables it.
    fn tmpl_mac_fast(&mut self, _w: u32, _n: usize, dw: u32, o: [u32; 4]) -> Result<Flow> {
        let dual = dw & 0x10 != 0;
        let unit1 = (dw >> 24) & 1 != 0;
        let units_buf = [if dual { false } else { unit1 }, true];
        let units: &[bool] = if dual { &units_buf[..] } else { &units_buf[..1] };
        let (mut s1, mut s2) = ([0u32; 2], [0u32; 2]);
        for &u in units { s1[u as usize] = self.h11_read(u, o[1]); s2[u as usize] = self.h11_read(u, o[2]); }
        let mv = self.tmpl_mac_mem(dw)?;
        let memval = if dual { [mv as u32, (mv >> 32) as u32] } else { let mut m = [0u32; 2]; m[units[0] as usize] = mv as u32; m };
        self.tmpl_mac_finish(dw, o, &s1, &s2, &memval);
        Ok(Flow::Next)
    }

    /// Memory side of the MAC template: pop the read pipeline (swapped for a
    /// descending dual access), push the new read, post-modify the base.
    /// Returns lo | hi << 32 (lo = first unit).
    fn tmpl_mac_mem(&mut self, dw: u32) -> Result<u64> {
        let dual = dw & 0x10 != 0;
        let unit1 = (dw >> 24) & 1 != 0;
        let step: u32 = if dual { 8 } else { 4 };
        let au = if (dw >> 23) & 1 != 0 { U_A1 } else { U_A0 };
        let base_no = (dw >> 19) & 0xf;
        let (base, off_no) = {
            let r = self.active_regs_ref();
            let a = if au == U_A1 { &r.a1 } else { &r.a0 };
            (a[base_no as usize], (dw >> 14) & 0xf)
        };
        let desc = dual && unit1;
        let (addr, post): (u32, Option<(u32, i32)>) = if (dw >> 18) & 1 != 0 {
            (base, match (dw >> 14) & 3 { 1 => Some((base_no, step as i32)), 3 => Some((base_no, -(step as i32))), _ => None })
        } else {
            let r = self.active_regs_ref();
            let off = if au == U_A1 { r.a1[off_no as usize] } else { r.a0[off_no as usize] };
            (base, Some((base_no, off as i32)))
        };
        let out;
        {
            let (mut lo, mut hi) = self.active_regs().rd_fifo.borrow_mut().pop_front().unwrap_or((0, 0));
            if desc { std::mem::swap(&mut lo, &mut hi); }
            out = lo as u64 | (hi as u64) << 32;
            let lo2 = self.ld32(addr).map_err(anyhow::Error::msg)?;
            let hi2 = if dual { self.ld32(addr.wrapping_add(4)).map_err(anyhow::Error::msg)? } else { 0 };
            self.active_regs().rd_fifo.borrow_mut().push_back((lo2, hi2));
        }
        if let Some((no, d)) = post {
            let v = self.rd(au, no).unwrap_or(0);
            let nv = if no == base_no { self.modwrap(au, v, v.wrapping_add(d as u32)) } else { v.wrapping_add(d as u32) };
            let _ = self.wr(au, no, nv);
        }
        Ok(out)
    }

    fn tmpl_mac_finish(&mut self, dw: u32, o: [u32; 4], s1: &[u32; 2], s2: &[u32; 2], memval: &[u32; 2]) {
        let dual = dw & 0x10 != 0;
        let unit1 = (dw >> 24) & 1 != 0;
        let units_buf = [if dual { false } else { unit1 }, true];
        let units: &[bool] = if dual { &units_buf[..] } else { &units_buf[..1] };
        let txmode = self.active_regs_ref().ct[1];
        let hi32 = txmode & 3 == 2;
        let frac = txmode & 4 != 0;
        let acc_mode = dw & 0x84;
        for &u in units {
            let mut p = (s1[u as usize] as i32 as i64) * (s2[u as usize] as i32 as i64);
            if frac { p = p.wrapping_shl(1); }
            if hi32 { p >>= 32; }
            let acc = &mut self.active_regs().acc[u as usize][(o[0] & 3) as usize];
            *acc = match acc_mode { 0x04 => p, 0x80 => acc.wrapping_add(p), _ => acc.wrapping_sub(p) };
        }
        for &u in units { self.h11_write(u, o[3], memval[u as usize]); }
    }

    fn exec_tmpl_h11(&mut self, w: u32, tp: &'static Template) -> Result<Flow> {
        let n = (tp.opc & 0xf) as usize;
        let o = [(w >> 19) & 31, (w >> 14) & 31, (w >> 9) & 31, (w >> 4) & 31];
        self.active_regs().tmpl[n] = o;
        let daop_only = (w >> 24) & 0xf == 0x3;
        if self.active_regs_ref().tdef_mac[n] && !daop_only {
            if let Some((dw, _)) = self.active_regs_ref().tdef(n) { return self.tmpl_mac_fast(w, n, dw, o); }
        }
        let Some((dw, dtp)) = self.active_regs_ref().tdef(n) else {
            if trace_tmpl() { eprintln!("[H11] T{:X} executed without definition", n); }
            return Ok(Flow::Next);
        };
        if crate::env_flag!("METAEMU_TMPL_DEF_STATS") && self.instruction_count >= 650_000_000 {
            static H: std::sync::Mutex<Option<(HashMap<(u32, u32, u32), u64>, u64)>> = std::sync::Mutex::new(None);
            let mut g = H.lock().unwrap();
            let (h, cnt) = g.get_or_insert_with(|| (HashMap::new(), 0));
            *h.entry((dw, w & 0x0f00_0000, (w >> 4) & 0xFFFFF)).or_insert(0) += 1; *cnt += 1;
            if *cnt % 5_000_000 == 0 {
                let mut v: Vec<_> = h.iter().map(|(k, n)| (*n, *k)).collect();
                v.sort_unstable_by(|a, b| b.cmp(a));
                eprintln!("\n[TDEF] {} template execs, {} distinct", cnt, v.len());
                for (n, (d, f, ops)) in v.iter().take(14) {
                    let o = [(ops >> 15) & 31, (ops >> 10) & 31, (ops >> 5) & 31, ops & 31];
                    eprintln!("[TDEF] {:6.2}% def={:08x} {} dual={} u1={} load={} dspram={} daop_only={} pm={:x} o={:?} major={}", *n as f64 * 100.0 / *cnt as f64, d, dtp.name, d & 0x10 != 0, (d >> 24) & 1, (d >> 13) & 1, (d >> 17) & 3 == 3, f >> 24 == 3, (d >> 14) & 0x1f, o, dtp.opc >> 28);
                }
            }
        }
        let dual = dw & 0x10 != 0;
        let unit1 = (dw >> 24) & 1 != 0;
        let load = (dw >> 13) & 1 != 0;
        let dspram = (dw >> 17) & 3 == 3;
        let units_buf = [if dual { false } else { unit1 }, true];
        let units: &[bool] = if dual { &units_buf[..] } else { &units_buf[..1] };
        let du = |u: bool| if u { U_D1 } else { U_D0 };
        let mut s1 = [0u32; 2]; let mut s2 = [0u32; 2]; let mut xv = [0u32; 2];
        // ACC2 source (DSP_ARGS_ACC2 + bit7 of the definition): o1 names an
        // accumulator part AC?.(o1&3), not a data register.
        let dacc_def = dtp.args & 0x10 != 0 && (dw & 0x84) != 0;
        // ACC source only for templates flagged DSP_ARGS_ACC2 (bit7); shifts use
        // bits 6..7 as LSL/LSR/ASL/ASR selector. Opt-in: METAEMU_TMPL_ACC2=1.
        // Accumulator sources (gas tc-metag.c parse_dalu): shifts (group 3,
        // major 5) take src1 from ACx.r when bit0 is set (ac_shift = 0);
        // group-1 forms flagged DSP_ARGS_ACC2 take src2 from ACe.r when bit7.
        let acc2 = !dacc_def && (dtp.opc >> 28) == 5 && dw & 1 != 0;
        let acc_s2 = !dacc_def && (dtp.opc >> 28) != 5 && dtp.args & 0x02 != 0 && (dw >> 7) & 1 != 0;
        let mut acc_src = [0i64; 2];
        for &u in units {
            if acc2 { acc_src[u as usize] = self.active_regs_ref().acc[u as usize][(o[1] & 3) as usize]; }
            s1[u as usize] = self.h11_read(u, o[1]);
            s2[u as usize] = if acc_s2 { self.active_regs_ref().acc[u as usize][(o[2] & 3) as usize] as u32 } else { self.h11_read(u, o[2]) };
            let _ = &xv;
        }
        let mut memval = [0u32; 2];
        let mut store_addr: Option<u32> = None;
        let mut store_desc = false;
        if !daop_only {
            let step: u32 = if dual { 8 } else { 4 };
            if dspram {
                let code = (dw >> 19) & 31;
                if !load { store_addr = Some(u32::MAX); } else { for &u in units {
                    let a = self.dsp_ram_addr_h11(u, code, !load);
                    let ram = &mut self.active_regs().dsp_ram[u as usize];
                    let nn = ram.len();
                    if load { memval[u as usize] = dram_rd(ram, a); }
                    else { dram_wr(ram, a, xv[u as usize]); }
                } }
            } else {
                let au = if (dw >> 23) & 1 != 0 { U_A1 } else { U_A0 };
                let base_no = (dw >> 19) & 0xf;
                let base = self.rd(au, base_no).unwrap_or(0);
                // Dual access word order: the primary unit (bit 24) takes the word at
                // the lower address (0xB008F4F0/F4F4 table load, antialias T3/T4).
                // METAEMU_TMPL_SWAPDIR=1: old rule (swap on '--' only).
                let desc = if env_on!("METAEMU_TMPL_SWAPDIR") { dual && (dw >> 18) & 1 != 0 && (dw >> 14) & 3 == 3 } else { dual && (dw >> 24) & 1 != 0 };
                let (addr, post) = if (dw >> 18) & 1 != 0 {
                    (base, match (dw >> 14) & 3 { 1 => Some((base_no, step as i32)), 3 => Some((base_no, -(step as i32))), _ => None })
                } else {
                    // [Ab+Ao++]: METAEMU_TMPL_IDX=pre -> access Ab+Ao then Ao += size;
                    // default -> access Ab then Ab += Ao (post-modify by register).
                    let off_no = (dw >> 14) & 0xf;
                    let off = self.rd(au, off_no).unwrap_or(0);
                    if { static PRE: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); *PRE.get_or_init(|| std::env::var("METAEMU_TMPL_IDX").map(|v| v == "pre").unwrap_or(false)) } { // legacy
                        (base.wrapping_add(off), Some((off_no, step as i32)))
                    } else {
                        if trace_tmpl() && off > 0x1000 && off < 0xffff_f000 { eprintln!("[H11] big post-modify A{}.{}={:08x} base A.{}={:08x}", au, off_no, off, base_no, base); }
                        (base, Some((base_no, off as i32)))
                    }
                };
                let rdpipe = !env_on!("METAEMU_TMPL_NORD");
                if load && rdpipe {
                    // Read pipeline: consume the oldest queued result, queue a
                    // new read from this template's address (primed by MOVx RA).
                    let (mut lo, mut hi) = self.active_regs().rd_fifo.borrow_mut().pop_front().unwrap_or((0, 0));
                    if desc && !env_on!("METAEMU_TMPL_NOSWAP") && !env_on!("METAEMU_TMPL_NOSWAPLD") { std::mem::swap(&mut lo, &mut hi); }
                    if dual { memval[0] = lo; memval[1] = hi; } else { memval[units[0] as usize] = lo; }
                    let lo2 = self.ld32(addr).map_err(anyhow::Error::msg)?;
                    let hi2 = if dual { self.ld32(addr.wrapping_add(4)).map_err(anyhow::Error::msg)? } else { 0 };
                    self.active_regs().rd_fifo.borrow_mut().push_back((lo2, hi2));
                } else {
                    if load { for (k, &u) in units.iter().enumerate() { memval[u as usize] = self.ld32(addr.wrapping_add(4 * k as u32)).map_err(anyhow::Error::msg)?; } }
                    else { store_addr = Some(addr); store_desc = desc && !env_on!("METAEMU_TMPL_NOSWAP") && !env_on!("METAEMU_TMPL_NOSWAPST"); }
                }
                if let Some((no, d)) = post { let v = self.rd(au, no).unwrap_or(0); let nv = if no == base_no { self.modwrap(au, v, v.wrapping_add(d as u32)) } else { v.wrapping_add(d as u32) }; let _ = self.wr(au, no, nv); }
            }
        }
        let major = dtp.opc >> 28;
        let txmode = self.active_regs_ref().ct[1];
        let hi32 = txmode & 3 == 2 && !env_on!("METAEMU_TMPL_NOHI"); // TXMODE_DXARITH_32H
        let frac = txmode & 4 != 0 && !env_on!("METAEMU_TMPL_NOFRAC"); // fractional product shift
        let dacc = dtp.args & 0x10 != 0 && (dw & 0x84) != 0;
        let acc_mode = dw & 0x84;
        for &u in units {
            let (a, b) = (s1[u as usize], s2[u as usize]);
            if acc2 && !dacc {
                // ACC -> data register: shift the 64-bit accumulator, saturate to 32 bit.
                let v = acc_src[u as usize];
                let sh = (b & 63) as u32;
                let r = match major {
                    5 if dtp.name.starts_with("ASR") || dtp.name.starts_with("LSR") => v >> sh,
                    5 => v << sh,
                    0 => v.wrapping_add(b as i32 as i64),
                    1 => v.wrapping_sub(b as i32 as i64),
                    _ => v,
                };
                let r = r.clamp(i32::MIN as i64, i32::MAX as i64) as i32 as u32;
                self.h11_write(u, o[0], r);
                continue;
            }
            if dacc && major == 6 {
                let mut p = (a as i32 as i64) * (b as i32 as i64);
                if frac { p = p.wrapping_shl(1); }
                // 32H: the 40-bit accumulator collects the high (Q31) word of each product.
                if hi32 { p >>= 32; }
                let acc = &mut self.active_regs().acc[u as usize][(o[0] & 3) as usize];
                *acc = match acc_mode { 0x04 => p, 0x80 => acc.wrapping_add(p), _ => acc.wrapping_sub(p) };
                continue;
            }
            let r: u32 = match major {
                0 if txmode & 0x10 != 0 => (a as i32).saturating_add(b as i32) as u32,
                1 if txmode & 0x10 != 0 => (a as i32).saturating_sub(b as i32) as u32,
                0 => a.wrapping_add(b), 1 => a.wrapping_sub(b), 2 => a & b, 3 => a | b, 4 => a ^ b,
                5 => dsp_shift(dtp.name, a, b as i32),
                7 => match dtp.name {
                    "NORM" => norm32(a),
                    "ABS" => (a as i32).unsigned_abs(),
                    "NEG" => 0u32.wrapping_sub(a),
                    _ => a,
                },
                6 => {
                    let mut p = (a as i32 as i64) * (b as i32 as i64);
                    if frac { p = p.wrapping_shl(1); }
                    if hi32 { (p >> 32) as u32 } else { p as u32 }
                }
                _ => a,
            };
            if dacc {
                let acc = &mut self.active_regs().acc[u as usize][(o[0] & 3) as usize];
                let rv = r as i32 as i64;
                *acc = match acc_mode { 0x04 => rv, 0x80 => acc.wrapping_add(rv), _ => acc.wrapping_sub(rv) };
            } else {
                self.h11_write(u, o[0], r);
            }
        }
        if load && !daop_only { for &u in units { self.h11_write(u, o[3], memval[u as usize]); } }
        if let Some(sa) = store_addr {
            // Store forms transfer o3 after the ALU (compute, then store).
            for (k, &u) in units.iter().enumerate() {
                let v = if o[3] < 16 { self.rd(du(u), o[3]).unwrap_or(0) } else { self.h11_read(u, o[3]) };
                if sa == u32::MAX {
                    let code = (dw >> 19) & 31;
                    let a = self.dsp_ram_addr_h11(u, code, true);
                    let ram = &mut self.active_regs().dsp_ram[u as usize];
                    let nn = ram.len();
                    dram_wr(ram, a, v);
                } else {
                    let slot = if store_desc { 1 - k as u32 } else { k as u32 };
                    self.st32(sa.wrapping_add(4 * slot), v).map_err(anyhow::Error::msg)?;
                }
            }
        }
        if trace_tmpl() { eprintln!("[H11] T{:X} o={:?} def={:08x} {} load={} dspram={} dual={} s1={:08x?} s2={:08x?} mem={:08x?} acc0={:x} dr0={:x?}", n, o, dw, dtp.name, load, dspram, dual, s1, s2, memval, self.active_regs_ref().acc[0][0], self.active_regs_ref().dsp_ram_regs[0]); }
        Ok(Flow::Next)
    }

    /// DSP modulo addressing (TXMODE A0ADDR/A1ADDR == 3, size TXMRSIZE >= 2):
    /// a base-register update wraps inside [start, start+size) where start is
    /// the old base aligned down to the next power of two >= size. ASSUME
    /// (from the 0037 synthesis window kernel 0xB0088838: size 0xBB0 =
    /// 11*0x110, buffer at 0x82000000/0x82001000). METAEMU_NO_MODULO disables.
    pub fn modwrap(&self, unit: u32, old: u32, new: u32) -> u32 {
        if unit != U_A0 && unit != U_A1 { return new; }
        let r = self.active_regs_ref();
        let mode = if unit == U_A0 { (r.ct[1] >> 8) & 7 } else { (r.ct[1] >> 12) & 7 };
        let size = r.ct[12] & 0xffff;
        if mode != 3 || size < 2 || env_on!("METAEMU_NO_MODULO") { return new; }
        let p2 = size.next_power_of_two();
        let start = old & !(p2 - 1);
        let rel = (new.wrapping_sub(start) as i32).rem_euclid(size as i32) as u32;
        start.wrapping_add(rel)
    }

    /// DSP 32-bit multiply per TXMODE: 32H arithmetic returns the high word of
    /// the 64-bit product, shifted left by one when the fractional bit is set
    /// (Q31 x Q31 -> Q31); other modes keep the low word.
    fn dsp_mul32(&self, a: u32, b: u32) -> u32 {
        let tm = self.active_regs_ref().ct[1];
        let mut p = (a as i32 as i64) * (b as i32 as i64);
        if tm & 4 != 0 && !env_on!("METAEMU_TMPL_NOFRAC") { p = p.wrapping_shl(1); }
        if tm & 3 == 2 && !env_on!("METAEMU_TMPL_NOHI") { (p >> 32) as u32 } else { p as u32 }
    }

    fn exec_alu(&mut self, w: u32, pc: u32, tp: &'static Template) -> Result<Flow> {
        let major = tp.opc >> 28;
        // H11: DSP MOV with the RD read-pipeline as source via o2r (bit0), e.g.
        // 00d02115 DL MOV [D0BW.0+D0BWI.0++],RD (pipeline drain). One RD pop
        // gives (lo, hi): the primary unit (bit24) takes lo, the other unit hi
        // in dual (bit4) forms.
        if tmpl_h11() && tp.ty == InsnType::Dsp && major == 0 && w & 1 != 0 && (w >> 25) & 3 == 0 && (w >> 2) & 1 != 0 {
            let unit1 = (w >> 24) & 1 != 0;
            let base = if unit1 { U_D1 } else { U_D0 };
            let s2n = (w >> 9) & 31;
            if o2r_unit(base, s2n >> 3) == U_RD {
                let dn = (w >> 19) & 31;
                let (lo, hi) = self.active_regs().rd_fifo.borrow_mut().pop_front().unwrap_or((0, 0));
                let mut put = |cpu: &mut Self, u1: bool, v: u32| {
                    if dn > 15 { cpu.dsp_ram_write(u1, dn, v); } else { let _ = cpu.wr(if u1 { U_D1 } else { U_D0 }, dn, v); }
                };
                put(self, unit1, lo);
                if w & 0x10 != 0 { put(self, !unit1, hi); }
                return Ok(Flow::Next);
            }
        }
        if major == 9 && tp.ty == InsnType::Dsp { return self.exec_dsp_mov9(w, tp); }
        // Cross-unit accumulator op (ACe.e,ACx.r,ACo.e): dest acc of the
        // data unit combines with the other unit's acc part (bits 6+8 set
        // with DSP_ARGS_XACC). ASSUME: result = ACe (op) ACo, op by major.
        if tp.ty == InsnType::Dsp && tp.args & 0x08 != 0 && ((w >> 6) & 5) == 5 {
            let e1 = (w >> 24) & 1 != 0;
            let part = (((w >> 19) & 31) & 3) as usize;
            let r = self.active_regs_ref();
            let (ae, ao) = (r.acc[e1 as usize][part], r.acc[!e1 as usize][part]);
            let v = match major { 0 => ae.wrapping_add(ao), 1 => ae.wrapping_sub(ao), 2 => (ae as u32 & ao as u32) as i64, _ => bail!("XACC major {:#x}", major) };
            self.active_regs().acc[e1 as usize][part] = v;
            return Ok(Flow::Next);
        }
        let is_addr = major == 8;
        let imm = (w >> 25) & 1 != 0;
        let cond = (w >> 26) & 1 != 0;
        let o2r = w & 1 != 0;
        let unit_bit = (w >> 24) & 1;
        let ca = (w >> 5) & 1 != 0;
        let se = (w >> 1) & 1 != 0;
        // NB: for DSP templates args&1 is DSP_ARGS_1 (3 register operands),
        // not GP_ARGS_QR, so the QUICKRoT bail applies to GP templates only.
        if tp.args & 1 != 0 && tp.ty == InsnType::Gp { bail!("QUICKRoT ALU not implemented"); }
        // o1z (bit 2) only exists in the unconditional forms; in conditional
        // forms bits 1..4 are the condition code.
        let o1z = !cond && matches!(major, 0 | 1 | 8) && (w >> 2) & 1 != 0;
        let base = match (is_addr, unit_bit) { (true, 1) => U_A1, (true, _) => U_A0, (false, 1) => U_D1, _ => U_D0 };
        // Destination is bits[23:19] for every major (verified against
        // binutils: ANDT D1.6 = 0x2337fff9, ANDMB D0.5 = 0x222fffc4,
        // AND D0.8 = 0x22400018).
        let mut dn = (w >> 19) & 31;
        let s1n = (w >> 14) & 31;
        let s2n = (w >> 9) & 31;
        let mut du = base;
        let (a, b): (u32, u32);
        if imm {
            if cond {
                if ca { du = (w >> 1) & 0xf; }
                a = self.rd(base, s1n).unwrap();
                b = (w >> 6) & 0xff;
            } else {
                let mut v = (w >> 3) & 0xffff;
                if se { v = sext(v, 16) as u32; }
                // H11: DSP immediates are plain 16-bit fields (objdump 225003ff =
                // DL AND D0.10,D0.10,#0x7f); bits 0/2 are not GP T/MB modifiers.
                let dsp_imm = tmpl_h11() && tp.ty == InsnType::Dsp;
                let top = !dsp_imm && w & 1 != 0; // xxxT: immediate applies to the top half
                if top { v <<= 16; }
                // xxxMB/xxxMT (AND/OR/XOR, bit 2): the other half is all ones,
                // e.g. ANDMB keeps the top 16 bits.
                if !dsp_imm && matches!(major, 2 | 3 | 4) && (w >> 2) & 1 != 0 {
                    v |= if top { 0x0000_ffff } else { 0xffff_0000 };
                }
                if is_addr && dn & !0xf != 0 {
                    dn &= 0xf;
                    a = pc; // CPC0/CPC1
                } else {
                    a = if o1z { 0 } else { self.rd(base, dn).unwrap() };
                }
                b = v;
            }
        } else {
            // DSP register codes >15 select DSPRAM buffer operands
            // (lookup_any_reg_name: 16..31 = AW/AR/BW/BR + index forms).
            a = if tp.ty == InsnType::Dsp && s1n > 15 { self.dsp_ram_read(base == U_D1, s1n) } else { self.rd(base, s1n).unwrap() };
            b = if o2r {
                let u = o2r_unit(base, s2n >> 3);
                match self.rd(u, s2n & 7) { Some(v) => v, None => bail!("o2r source unit {}", u) }
            } else if tp.ty == InsnType::Dsp && (16..20).contains(&s2n) && (w >> 7) & 1 != 0 && tp.args & 0x02 != 0 {
                // ACC2: src2 is an accumulator part (bit7 selects ACC form).
                self.active_regs_ref().acc[(base == U_D1) as usize][(s2n - 16) as usize] as u32
            } else if tp.ty == InsnType::Dsp && s2n > 15 { self.dsp_ram_read(base == U_D1, s2n) } else {
                self.rd(base, s2n).unwrap()
            };
            if cond {
                du = (w >> 5) & 0xf;
                if major == 6 { du = if ca { (w >> 1) & 0xf } else { base }; }
            }
        }
        let a = if o1z && !imm { 0 } else { a };
        let setf = !is_addr && (w >> 27) & 1 != 0 && major <= 4;
        let res = match major {
            0 => if setf { self.flags_add(a, b) } else { a.wrapping_add(b) },
            1 => if setf { self.flags_sub(a, b) } else { a.wrapping_sub(b) },
            2 => { let r = a & b; if setf { self.flags_logic(r) } else { r } }
            3 => { let r = a | b; if setf { self.flags_logic(r) } else { r } }
            4 => { let r = a ^ b; if setf { self.flags_logic(r) } else { r } }
            8 => if (w >> 27) & 1 != 0 { a.wrapping_sub(b) } else { a.wrapping_add(b) },
            6 => match tp.name {
                // ASSUME: MULD = 32x32->low 32, MULW = 16x16 unsigned; plain
                // MUL (incl. DSP-pipe DL MUL) likewise low 32.
                n if n.starts_with("MULW") => (a & 0xffff).wrapping_mul(b & 0xffff),
                n if n.starts_with("MUL") && tp.ty == InsnType::Dsp && tmpl_h11() => self.dsp_mul32(a, b),
                n if n.starts_with("MUL") => a.wrapping_mul(b),
                _ => bail!("multiply variant not implemented"),
            },
            _ => bail!("ALU major {:#x} not implemented", major),
        };
        // Modulo addressing also wraps address-unit ADD/SUB pointer updates
        // (An = An +/- x). The 0037 synthesis window 0xB0088838 sets TXMODE
        // A0ADDR=3 right before ADD A0.4,A0.4,A0.3 on its 0xBB0 V ring;
        // without the wrap the read lands in the other channel's ring and
        // every third call outputs silence. METAEMU_NO_MODULO_ADD disables.
        let res = if is_addr && major == 8 && du == base && !cond && (if imm { true } else { s1n == dn }) && !o1z
            && !env_on!("METAEMU_NO_MODULO_ADD") { self.modwrap(base, a, res) } else { res };
        // ALU ops with o1z and the SUB opcode are NEG; handled by a=0 above.
        let dsp_acc_dest = tp.ty == InsnType::Dsp && (16..20).contains(&dn) && tp.args & 0x10 != 0 && (w & 0x84) != 0;
        // Dual-unit DSP execution (bit4): the same op executes in the other
        // data unit with the same register numbers (DL/DLP forms).
        // H11: dual-unit DSP immediate forms (e.g. DL AND D0.10,D0.10,#0x7f at
        // 0xB008F590) apply the same immediate in the other unit too.
        // gas parse_dalu: DSP #I16 forms set bits 0..1 and use bit 2 (l1_shift=2) for L (dual).
        if tmpl_h11() && tp.ty == InsnType::Dsp && (w & 0x4) != 0 && imm && !cond && !is_addr && (du == U_D0 || du == U_D1) && major <= 4 && dn < 16 {
            let other = if du == U_D0 { U_D1 } else { U_D0 };
            let a2 = if o1z { 0 } else { self.rd(other, dn).unwrap_or(0) };
            let r2 = match major { 0 => a2.wrapping_add(b), 1 => a2.wrapping_sub(b), 2 => a2 & b, 3 => a2 | b, _ => a2 ^ b };
            let _ = self.wr(other, dn, r2);
        }
        if tp.ty == InsnType::Dsp && (w & 0x10) != 0 && !imm && !cond && !o2r && !is_addr && (du == U_D0 || du == U_D1) {
            let other1 = du == U_D0;
            let other = if other1 { U_D1 } else { U_D0 };
            let a2 = if o1z { 0 } else if s1n > 15 { self.dsp_ram_read(other1, s1n) } else { self.rd(other, s1n).unwrap_or(0) };
            let b2 = if (16..20).contains(&s2n) && (w >> 7) & 1 != 0 && tp.args & 0x02 != 0 {
                self.active_regs_ref().acc[other1 as usize][(s2n - 16) as usize] as u32
            } else if s2n > 15 { self.dsp_ram_read(other1, s2n) } else { self.rd(other, s2n).unwrap_or(0) };
            let res2: u32 = match major {
                0 => a2.wrapping_add(b2), 1 => a2.wrapping_sub(b2), 2 => a2 & b2, 3 => a2 | b2, 4 => a2 ^ b2,
                6 => match tp.name { n if n.starts_with("MULW") => (a2 & 0xffff).wrapping_mul(b2 & 0xffff), _ if tp.ty == InsnType::Dsp && tmpl_h11() => self.dsp_mul32(a2, b2), _ => a2.wrapping_mul(b2) },
                _ => bail!("dual-unit ALU major {:#x} not implemented", major),
            };
            if dsp_acc_dest {
                let part = (dn - 16) as usize;
                let acc = &mut self.active_regs().acc[other1 as usize][part];
                let rv = res2 as i32 as i64;
                *acc = match w & 0x84 { 0x04 => rv, 0x80 => acc.wrapping_add(rv), _ => acc.wrapping_sub(rv) };
            } else if dn > 15 {
                self.dsp_ram_write(other1, dn, res2);
            } else {
                let _ = self.wr(other, dn, res2);
            }
        }
        if dsp_acc_dest && (du == U_D0 || du == U_D1) {
            let part = (dn - 16) as usize;
            let acc = &mut self.active_regs().acc[(du == U_D1) as usize][part];
            let rv = res as i32 as i64;
            *acc = match w & 0x84 { 0x04 => rv, 0x80 => acc.wrapping_add(rv), _ => acc.wrapping_sub(rv) };
            return Ok(Flow::Next);
        }
        if tp.ty == InsnType::Dsp && dn > 15 && (du == U_D0 || du == U_D1) {
            self.dsp_ram_write(du == U_D1, dn, res);
            return Ok(Flow::Next);
        }
        match self.wr(du, dn, res) {
            Ok(Some(t)) => Ok(Flow::Jump(t)),
            Ok(None) => Ok(Flow::Next),
            Err(e) => bail!("{}", e),
        }
    }

    fn trace_copy_func(&mut self, pc: u32, w: u32) {
        if env_on!("METAEMU_TRACE_COPYFUNC") && pc >= 0xE003_0108 && pc <= 0xE003_0120 {
            let d1rtp = self.active_regs().d1[4];
            let d1ar3 = self.active_regs().d1[2];
            eprintln!("[COPYFUNC] pc={:#x} insn={:08x} D1RtP={:#x} D1Ar3={:#x}", pc, w, d1rtp, d1ar3);
        }
    }

    fn exec_cmp(&mut self, w: u32, tp: &'static Template) -> Result<Flow> {
        let imm = (w >> 25) & 1 != 0;
        let cond = (w >> 26) & 1 != 0;
        let o2r = w & 1 != 0;
        let base = if (w >> 24) & 1 != 0 { U_D1 } else { U_D0 };
        let se = (w >> 1) & 1 != 0;
        let (a, b);
        if imm {
            if cond {
                a = self.rd(base, (w >> 14) & 31).unwrap();
                b = (w >> 6) & 0xff;
            } else {
                a = self.rd(base, (w >> 19) & 31).unwrap();
                let mut v = (w >> 3) & 0xffff;
                if se { v = sext(v, 16) as u32; }
                let top = w & 1 != 0; // CMPT/TSTT
                if top { v <<= 16; }
                if (w >> 2) & 1 != 0 { v |= if top { 0x0000_ffff } else { 0xffff_0000 }; } // CMPM*/TSTM*
                b = v;
            }
        } else {
            a = self.rd(base, (w >> 14) & 31).unwrap();
            let s2n = (w >> 9) & 31;
            b = if o2r { let u = o2r_unit(base, s2n >> 3); match self.rd(u, s2n & 7) { Some(v) => v, None => bail!("o2r unit") } } else { self.rd(base, s2n).unwrap() };
        }
        if tp.name.starts_with("TST") { self.flags_logic(a & b); } else { self.flags_sub(a, b); }
        Ok(Flow::Next)
    }

    fn exec_shift(&mut self, w: u32, tp: &'static Template) -> Result<Flow> {
        let imm = (w >> 25) & 1 != 0;
        let cond = (w >> 26) & 1 != 0;
        let ca = (w >> 5) & 1 != 0;
        let base = if (w >> 24) & 1 != 0 { U_D1 } else { U_D0 };
        let du = if cond && ca { (w >> 1) & 0xf } else { base };
        // DSP shift from an accumulator (gas parse_dalu ac_shift: bit0 set,
        // source code 16..19 = ACx.0..3), e.g. 52040181 D ASL D0Re0,AC0.0,#0 and
        // DR ASR D0Re0,AC0.0,#0xa in the 0286 EQ (0xB012D140/48): shift the
        // accumulator and saturate to 32 bit. Reading D?.16 instead gave 0 and
        // muted the 0286 EQ output. METAEMU_NO_ACSHIFT=1 restores the old path.
        let s1c = (w >> 14) & 31;
        if tp.ty == InsnType::Dsp && w & 1 != 0 && (16..20).contains(&s1c) && !cond && !env_on!("METAEMU_NO_ACSHIFT") {
            let sh = if imm { (w >> 9) & 31 } else { self.rd(base, (w >> 9) & 31).unwrap_or(0) & 63 };
            let n = tp.name;
            let units: &[bool] = if w & 0x10 != 0 { &[false, true] } else if base == U_D1 { &[true] } else { &[false] };
            for &u in units {
                let v = self.active_regs_ref().acc[u as usize][(s1c & 3) as usize];
                let r = if n.starts_with("ASR") { v >> sh } else if n.starts_with("LSR") { ((v as u64) >> sh) as i64 } else { v.checked_shl(sh).unwrap_or(0) };
                let r = r.clamp(i32::MIN as i64, i32::MAX as i64) as i32 as u32;
                let _ = self.wr(if u { U_D1 } else { U_D0 }, (w >> 19) & 31, r);
            }
            return Ok(Flow::Next);
        }
        let a = self.rd(base, (w >> 14) & 31).unwrap();
        let sh = if imm { (w >> 9) & 31 } else { self.rd(base, (w >> 9) & 31).unwrap() & 31 };
        let n = tp.name;
        // ASL (arithmetic shift left) is bit-identical to LSL for integers.
        let is_left = n.starts_with("LSL") || n.starts_with("ASL");
        let dsp_signed = tmpl_h11() && tp.ty == InsnType::Dsp && !imm;
        let r = if dsp_signed { dsp_shift(n, a, self.rd(base, (w >> 9) & 31).unwrap() as i32) }
            else if is_left { a << sh } else if n.starts_with("LSR") { a >> sh } else if n.starts_with("ASR") { ((a as i32) >> sh) as u32 } else { bail!("shift variant ({})", n) };
        if (w >> 27) & 1 != 0 { // ASSUME: bit 27 = S (flags) like the ALU
            // C = last bit shifted out (unchanged for a zero shift). The TBI timer
            // routine (0x80022560: LSRS D1Ar5,D1Ar5,#1 ; MOVCS TXTIMERI,...) depends
            // on it: without C the MEOS tick timer is never armed.
            let c = if sh == 0 { None } else if is_left { Some((a >> (32 - sh)) & 1 != 0) } else { Some((a >> (sh - 1)) & 1 != 0) };
            self.upd_flags(Some(r == 0), Some((r as i32) < 0), c, None);
        }
        // Dual-unit DSP shift (bit4): same shift in the other data unit.
        if tp.ty == InsnType::Dsp && (w & 0x10) != 0 && !cond {
            let other = pair_unit(base);
            let a2 = self.rd(other, (w >> 14) & 31).unwrap_or(0);
            let sh2 = if imm { sh } else { self.rd(other, (w >> 9) & 31).unwrap_or(0) & 31 };
            let r2 = if dsp_signed { dsp_shift(n, a2, self.rd(other, (w >> 9) & 31).unwrap_or(0) as i32) }
                else if is_left { a2 << sh2 } else if n.starts_with("LSR") { a2 >> sh2 } else { ((a2 as i32) >> sh2) as u32 };
            let _ = self.wr(other, (w >> 19) & 31, r2);
        }
        match self.wr(du, (w >> 19) & 31, r) { Ok(Some(t)) => Ok(Flow::Jump(t)), Ok(None) => Ok(Flow::Next), Err(e) => bail!("{}", e) }
    }

    fn exec_bitop(&mut self, w: u32, tp: &'static Template) -> Result<Flow> {
        let swap_inst = tp.opc >> 28 == 0xA;
        let mut base = if swap_inst { if w & 1 != 0 { U_D1 } else { U_D0 } } else if (w >> 24) & 1 != 0 { U_D1 } else { U_D0 };
        let su = base;
        if swap_inst && ((w >> 1) & 0xb) == 0xa { base = pair_unit(base); }
        let s = self.rd(su, (w >> 14) & 31).unwrap();
        let r = match tp.name {
            "XSDB" | "XSDSB" => s as u8 as i8 as i32 as u32,
            "XSDW" | "XSDSW" => s as u16 as i16 as i32 as u32,
            // Rotate data word: swap the 16-bit halves (S form sets N/Z).
            "RTDW" | "RTDSW" => s.rotate_left(16),
            "ABS" => (s as i32).unsigned_abs(),
            "FFB" => if s == 0 { 0xffff_ffff } else { 31 - s.leading_zeros() }, // ASSUME
            "NORM" => norm32(s),
            n => bail!("bit operation {} not implemented", n),
        };
        if tp.name.starts_with("XSDS") || tp.name == "RTDSW" { self.set_nz(r); }
        // FFB sets Z when the source is zero: the TBI kick handler relies on it
        // (FFB D1Re0,D1Re0 ... MOVEQ PC,A1.3 returns when no event is pending).
        // ASSUME: N reflects the result like the other S operations.
        if tp.name == "FFB" { self.upd_flags(Some(s == 0), Some((r as i32) < 0), None, None); }
        let _ = self.wr(base, (w >> 19) & 31, r);
        // Dual-unit DSP bitop (bit4): same op in the other data unit.
        if tp.ty == InsnType::Dsp && (w & 0x10) != 0 && !swap_inst {
            let other = pair_unit(base);
            let s2 = self.rd(other, (w >> 14) & 31).unwrap_or(0);
            let r2 = match tp.name {
                "ABS" => (s2 as i32).unsigned_abs(),
                "NORM" => norm32(s2),
                _ => r,
            };
            let _ = self.wr(other, (w >> 19) & 31, r2);
        }
        Ok(Flow::Next)
    }

    fn exec_get_set(&mut self, w: u32, tp: &'static Template) -> Result<Flow> {
        let is_get = tp.opc >> 28 == 0xC;
        let size = match (w >> 24) & 5 { 5 => 8, 4 => 4, 1 => 2, _ => 1 };
        let ru = (w >> 1) & 0xf;
        let mut rn = (w >> 19) & 31;
        if !is_get && ru == U_RD { rn = 0; }
        if ru == U_FX { bail!("GET/SET with unit {} not implemented", ru); }
        let bu = short_unit(w >> 5);
        let bn = (w >> 14) & 31;
        let ua = (w >> 7) & 1 != 0;
        let pp = w & 1 != 0;
        let basev = self.rd(bu, bn).unwrap();
        let off: u32 = if (w >> 25) & 1 != 0 {
            (sext((w >> 8) & 0x3f, 6) * size as i32) as u32
        } else {
            self.rd(bu, (w >> 9) & 31).unwrap()
        };
        let (addr, newbase) = if ua {
            if pp { (basev, Some(basev.wrapping_add(off))) } else { let b = basev.wrapping_add(off); (b, Some(b)) }
        } else { (basev.wrapping_add(off), None) };
        if is_get && ru == U_RD {
            // Read-pipeline prefetch (MOVx RA,[...]): queue the loaded value.
            // The port register/view selects the extracted form of the load
            // result (regtab RD unit): RABZ/RAWZ/RADZ = zero-extended
            // byte/halfword/word, RABX/RAWX = sign-extended byte/halfword,
            // RA/RD = full. The Huffman walk at 0xB0090210 loads its table
            // entry with MOVD RAWX and uses the result as a small node
            // offset, so the halfword sign-extension must happen here.
            let (mut lo, hi) = match self.ld(addr, size) { Ok(v) => v, Err(e) => bail!("{}", e) };
            lo = match rn {
                24 => lo & 0xff,
                25 => lo & 0xffff,
                28 => lo as u8 as i8 as i32 as u32,
                29 => lo as u16 as i16 as i32 as u32,
                _ => lo,
            };
            if let Some(nb) = newbase { let nb = self.modwrap(bu, basev, nb); let _ = self.wr(bu, bn, nb); }
            self.active_regs().rd_fifo.borrow_mut().push_back((lo, hi));
        } else if !is_get && ru == U_RD {
            let (lo, hi) = self.active_regs().rd_fifo.borrow_mut().pop_front().unwrap_or((0, 0));
            if let Err(e) = self.st(addr, size, lo, hi) { bail!("{}", e) }
            if let Some(nb) = newbase { let _ = self.wr(bu, bn, nb); }
        } else if is_get {
            let (lo, hi) = match self.ld(addr, size) { Ok(v) => v, Err(e) => bail!("{}", e) };
            if let Some(nb) = newbase { let _ = self.wr(bu, bn, nb); }
            let j = self.wr(ru, rn, lo).map_err(anyhow::Error::msg)?;
            if size == 8 { let _ = self.wr(pair_unit(ru), rn, hi); }
            if let Some(t) = j { return Ok(Flow::Jump(t)); }
        } else {
            let lo = self.rd(ru, rn).unwrap_or(0);
            let hi = self.rd(pair_unit(ru), rn).unwrap_or(0);
            if let Err(e) = self.st(addr, size, lo, hi) { bail!("{}", e) }
            if let Some(nb) = newbase { let _ = self.wr(bu, bn, nb); }
        }
        Ok(Flow::Next)
    }

    /// XFRD/XFRL: pipelined transfer through the read pipeline. The oldest
    /// queued RD result is stored to the destination address and a new load
    /// from the source address is queued, so a primed loop copies one word
    /// per XFR while loads run ahead (e.g. 0xB008FB60: six MOVD RA loads,
    /// then XFRD/SETD drain). us/ud select the base post-increment by the
    /// offset register on each side (binutils print_xfr field layout).
    fn exec_xfr(&mut self, w: u32, tp: &'static Template) -> Result<Flow> {
        if tmpl_h11() { return self.exec_xfr_h11(w, tp); }
        let size = if tp.name.starts_with("XFRL") { 8 } else { 4 };
        let src_unit = short_unit(w >> 2);
        let src_base_no = (w >> 19) & 31;
        let src_off_no = (w >> 14) & 31;
        let dst_unit = short_unit(w);
        let dst_base_no = (w >> 9) & 31;
        let dst_off_no = (w >> 4) & 31;
        let us = (w >> 27) & 1 != 0;
        let ud = (w >> 26) & 1 != 0;
        let src_base = self.rd(src_unit, src_base_no).unwrap_or(0);
        let src_off = self.rd(src_unit, src_off_no).unwrap_or(0);
        let dst_base = self.rd(dst_unit, dst_base_no).unwrap_or(0);
        let dst_off = self.rd(dst_unit, dst_off_no).unwrap_or(0);
        let (lo, hi) = self.active_regs().rd_fifo.borrow_mut().pop_front().unwrap_or((0, 0));
        if let Err(e) = self.st(dst_base.wrapping_add(dst_off), size, lo, hi) { bail!("{}", e) }
        let src_addr = src_base.wrapping_add(src_off);
        let (lo2, hi2) = match self.ld(src_addr, size) { Ok(v) => v, Err(e) => bail!("{}", e) };
        self.active_regs().rd_fifo.borrow_mut().push_back((lo2, hi2));
        if us { let _ = self.wr(src_unit, src_base_no, src_addr); }
        if ud { let _ = self.wr(dst_unit, dst_base_no, dst_base.wrapping_add(dst_off)); }
        Ok(Flow::Next)
    }

    /// H11 XFR: block transfer repeated TXRPT+1 times (MOV TXRPT,#n; XFRD at
    /// 0xB008F6B4 gathers 32 subband samples). Each step stores the oldest RD
    /// result to [dst] and queues a load from [src]; with us/ud the base is
    /// post-modified by the offset register (same as GET/SET [Ab+Ao++]).
    fn exec_xfr_h11(&mut self, w: u32, tp: &'static Template) -> Result<Flow> {
        let size = if tp.name.starts_with("XFRL") { 8 } else { 4 };
        let src_unit = short_unit(w >> 2);
        let src_base_no = (w >> 19) & 31;
        let src_off_no = (w >> 14) & 31;
        let dst_unit = short_unit(w);
        let dst_base_no = (w >> 9) & 31;
        let dst_off_no = (w >> 4) & 31;
        let us = (w >> 27) & 1 != 0;
        let ud = (w >> 26) & 1 != 0;
        let n = self.active_regs_ref().ct[3].wrapping_add(1).min(0x10000);
        for _ in 0..n {
            let src_base = self.rd(src_unit, src_base_no).unwrap_or(0);
            let src_off = self.rd(src_unit, src_off_no).unwrap_or(0);
            let dst_base = self.rd(dst_unit, dst_base_no).unwrap_or(0);
            let dst_off = self.rd(dst_unit, dst_off_no).unwrap_or(0);
            let (dst_addr, src_addr) = if env_on!("METAEMU_XFR_PRE") {
                (dst_base.wrapping_add(dst_off), src_base.wrapping_add(src_off))
            } else { (dst_base, src_base) };
            let (lo, hi) = self.active_regs().rd_fifo.borrow_mut().pop_front().unwrap_or((0, 0));
            if let Err(e) = self.st(dst_addr, size, lo, hi) { bail!("{}", e) }
            let (lo2, hi2) = match self.ld(src_addr, size) { Ok(v) => v, Err(e) => bail!("{}", e) };
            self.active_regs().rd_fifo.borrow_mut().push_back((lo2, hi2));
            if us { let nb = self.modwrap(src_unit, src_base, src_base.wrapping_add(src_off)); let _ = self.wr(src_unit, src_base_no, nb); }
            if ud { let nb = self.modwrap(dst_unit, dst_base, dst_base.wrapping_add(dst_off)); let _ = self.wr(dst_unit, dst_base_no, nb); }
        }
        self.active_regs().ct[3] = 0;
        Ok(Flow::Next)
    }

    fn exec_get_set_ext(&mut self, w: u32, tp: &'static Template) -> Result<Flow> {
        let minor = (tp.opc >> 24) & 0xf;
        if minor == 6 { bail!("MOV to RD (ext) not implemented"); }
        let is_get = minor == 7;
        let size = match (w >> 1) & 3 { 3 => 8, 2 => 4, 1 => 2, _ => 1 };
        let ru = short_unit(w >> 3);
        let rn = (w >> 19) & 31;
        let bu = short_unit(w >> 5);
        let bn = w & 1;
        let off = (sext((w >> 7) & 0xfff, 12) * size as i32) as u32;
        let addr = self.rd(bu, bn).unwrap().wrapping_add(off);
        if is_get {
            let (lo, hi) = match self.ld(addr, size) { Ok(v) => v, Err(e) => bail!("{}", e) };
            let j = self.wr(ru, rn, lo).map_err(anyhow::Error::msg)?;
            if size == 8 { let _ = self.wr(pair_unit(ru), rn, hi); }
            if let Some(t) = j { return Ok(Flow::Jump(t)); }
        } else {
            let lo = self.rd(ru, rn).unwrap_or(0);
            let hi = self.rd(pair_unit(ru), rn).unwrap_or(0);
            if let Err(e) = self.st(addr, size, lo, hi) { bail!("{}", e) }
        }
        Ok(Flow::Next)
    }

    fn exec_mget_mset(&mut self, w: u32, tp: &'static Template) -> Result<Flow> {
        let minor = (tp.opc >> 24) & 0xf;
        if minor & 6 == 6 { bail!("FPU MGET/MSET not implemented"); }
        let is_get = tp.opc >> 28 == 0xC;
        let is64 = minor & 1 != 0;
        let ru = short_unit(w >> 3);
        let rn = (w >> 19) & 31;
        let mut rmask = (w >> 7) & 0x7f;
        let bu = short_unit(w >> 5);
        let bn = (w >> 14) & 31;
        let mut regs = vec![rn];
        for i in 1..8 { if rmask & 1 != 0 { regs.push(rn + i); } rmask >>= 1; }
        let step = if is64 { 8 } else { 4 };
        let mut addr = self.rd(bu, bn).unwrap();
        for r in regs {
            if is_get {
                let (lo, hi) = match self.ld(addr, step) { Ok(v) => v, Err(e) => bail!("{}", e) };
                let _ = self.wr(ru, r, lo);
                if is64 { let _ = self.wr(pair_unit(ru), r, hi); }
            } else {
                let lo = self.rd(ru, r).unwrap_or(0);
                let hi = self.rd(pair_unit(ru), r).unwrap_or(0);
                if let Err(e) = self.st(addr, step, lo, hi) { bail!("{}", e) }
            }
            addr = addr.wrapping_add(step);
        }
        let _ = self.wr(bu, bn, addr); // [base++]: base advances past the block
        Ok(Flow::Next)
    }

    // ---------------- control ----------------
    pub fn add_breakpoint(&mut self, addr: u32) {
        self.mark_pc(addr);
        self.breakpoints.insert(addr, Breakpoint { address: addr, enabled: true, hit_count: 0 });
    }

    /// Register a custom fix hook at a specific PC.
    /// The callback receives a mutable reference to the CPU and can modify state.
    pub fn add_fix_hook(&mut self, pc: u32, hook: Box<dyn FnMut(&mut MetaCpu) + Send + Sync>) {
        self.mark_pc(pc);
        self.fix_hooks.insert(pc, hook);
    }
    fn mark_pc(&mut self, pc: u32) {
        self.jit_stamp += 1;
        let b = ((pc >> 2) & 0xFFFF) as usize;
        self.pc_filter[b >> 6] |= 1 << (b & 63);
    }

    pub fn remove_breakpoint(&mut self, addr: u32) -> bool { self.breakpoints.remove(&addr).is_some() }
    pub fn enable_single_step(&mut self) { self.single_step = true; }
    pub fn stop_reason(&self) -> StopReason { self.stop_reason }

    /// Emulated wall time in microseconds: executed core cycles at `cpu_mhz`
    /// plus the time skipped while all threads were idle. Used by front-ends
    /// to pace emulation against the host clock.
    /// Emulated time spent executing (not skipped as idle), in µs. With
    /// `idle_us` it gives the load of the emulated core over an interval:
    /// load = Δbusy / (Δbusy + Δidle).
    /// Per-thread emulated busy time in µs (sums to ~busy_us()).
    pub fn thread_busy_us(&self) -> [u64; NUM_HW_THREADS] {
        let m = self.cpu_mhz.max(1) as u64;
        let mut r = [0; NUM_HW_THREADS];
        for i in 0..NUM_HW_THREADS { r[i] = self.thread_cycles[i] / m; }
        r
    }
    pub fn busy_us(&self) -> u64 { self.cycle_count / self.cpu_mhz.max(1) as u64 }

    pub fn emulated_us(&self) -> u64 {
        self.cycle_count / self.cpu_mhz.max(1) as u64 + self.idle_us
    }

    /// Resets thread state (memory is left as loaded).
    pub fn reset(&mut self) {
        self.itc_slots = None; // another image may bring another kernel
        for t in &mut self.threads { *t = ThreadContext::default(); }
        self.threads[0].running = true;
        self.active_thread = 0;
        self.cycle_count = 0;
        self.instruction_count = 0;
        self.stop_reason = StopReason::None;
        self.last_fault = None;
        self.boot_stage = BootStage::Init;
        self.boot_log.clear();
    }

    /// SoC soft reset (sysctl +0x04 strobe): every thread back to the ROM
    /// reset entry with the new boot flags on the emulator strap. Memory and
    /// peripheral state are kept (the ROM and the firmware re-initialise
    /// them); keys held at power-on are released.
    pub fn soft_reset(&mut self, boot_flags: u32) {
        self.itc_slots = None; // another image may bring another kernel
        eprintln!("[RESET] SoC soft reset, boot flags {:#x}", boot_flags);
        if let Some(p) = self.memory.get_peripheral(crate::peripherals::EMU_STRAP_BASE) {
            if let Some(s) = p.lock().unwrap().as_any_mut().downcast_mut::<crate::peripherals::EmuStrap>() { s.flags = boot_flags; }
        }
        crate::peripherals::hold_dfu_keys(false);
        for t in &mut self.threads { *t = ThreadContext::default(); t.running = false; t.halted = true; }
        self.threads[0].running = true;
        self.threads[0].halted = false;
        self.threads[0].regs.pc = 0x8000_5000;
        self.threads[0].regs.ct[0] = (0xC << 12) | 1;
        self.active_thread = 0;
        self.stop_reason = StopReason::None;
        self.set_boot_stage(BootStage::Init);
    }

    pub fn set_boot_stage(&mut self, stage: BootStage) {
        self.boot_stage = stage;
        self.boot_log.push(format!("{:?}", stage));
        debug!("Boot stage: {:?}", stage);
    }
    pub fn get_boot_log(&self) -> &[String] { &self.boot_log }

    /// Colour TFT framebuffer of TFT cores (RGB565, `w` x `h`, row-major), read
    /// from RAM. The UI renders into it (0067 V2.11.13c: fill code 0xB03F5450,
    /// stride 0x280); its address is the pointer at [T2 GbP + 0x70628], or at
    /// METAEMU_TFT_PTR (hex address of the pointer variable). None while the
    /// pointer is not set up yet.
    pub fn tft_framebuffer(&self, w: u32, h: u32) -> Option<Vec<u16>> {
        let pv = std::env::var("METAEMU_TFT_PTR").ok()
            .and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok())
            .unwrap_or_else(|| self.threads[2].regs.a1[0].wrapping_add(0x70628));
        let fb = self.rd32(pv);
        let len = w * h * 2;
        if fb & 1 != 0 || !(0xB000_0000..0xB200_0000u32.saturating_sub(len)).contains(&fb) { return None; }
        let mut out = Vec::with_capacity((w * h) as usize);
        for i in 0..(w * h / 2) {
            let v = self.rd32(fb + 4 * i);
            out.push(v as u16); out.push((v >> 16) as u16);
        }
        Some(out)
    }

    /// Current AT45 flash contents, including the firmware's writes (NVRAM, FSMD, DFU).
    pub fn flash_contents(&self) -> Option<Vec<u8>> {
        let p = self.memory.get_peripheral(0x0200_1000)?;
        let fsb = p.lock().unwrap().fsb()?;
        let data = fsb.lock().unwrap().at45_data();
        data
    }

    /// Plug the KSZ8851 Ethernet port (0286) into `backend`. Returns the
    /// function the backend must call whenever it has frames for the radio,
    /// or None if this board has no Ethernet chip.
    pub fn attach_ethernet(&self, backend: Arc<dyn crate::peripherals::ksz8851::EthBackend>) -> Option<Arc<dyn Fn() + Send + Sync>> {
        let p = self.memory.get_peripheral(crate::peripherals::gpio_bank::GPIO_BANK_BASE)?;
        let bus = p.lock().unwrap().as_any().downcast_ref::<crate::peripherals::gpio_bank::GpioBanks>()?.spim0()?;
        bus.lock().unwrap().ksz.as_mut()?.attach(backend);
        Some(Arc::new(move || {
            if let Some(k) = bus.lock().unwrap().ksz.as_mut() { k.poll_net(); }
        }))
    }

    /// Plug the SDIO WiFi (sd8782) into `backend`. Returns the function the
    /// backend must call whenever it has frames for the radio, or None if
    /// this board has no WiFi chip.
    pub fn attach_wifi(&self, backend: Arc<dyn crate::peripherals::ksz8851::EthBackend>) -> Option<Arc<dyn Fn() + Send + Sync>> {
        let p = self.memory.get_peripheral(crate::peripherals::dw_mmc::DW_MMC_BASE)?;
        let mut mmc = p.lock().unwrap();
        let host = mmc.as_any_mut().downcast_mut::<crate::peripherals::dw_mmc::DwMmc>()?;
        let pending = host.net_pending.clone();
        let dev = host.sdio_dev.as_mut()?;
        dev.backend = Some(backend);
        dev.fw_ready = true;
        eprintln!("[WIFI] sd8782 attached to network backend");
        // Called from the network thread: only flag the work, the emulation
        // thread pulls the frames in DwMmc::bus_poll (no cross-thread locking).
        Some(Arc::new(move || pending.store(true, std::sync::atomic::Ordering::Release)))
    }

    /// Write the current flash to `path` if it differs from the file there.
    /// Atomic (temp file + rename). Returns Ok(true) if the file was written.
    pub fn save_flash(&self, path: &std::path::Path) -> anyhow::Result<bool> {
        let Some(data) = self.flash_contents() else { return Ok(false) };
        if std::fs::read(path).map(|old| old == data).unwrap_or(false) { return Ok(false); }
        let tmp = path.with_extension("tmp-save");
        std::fs::write(&tmp, &data)?;
        std::fs::rename(&tmp, path)?;
        Ok(true)
    }
}

/// H11 DSP shift with a signed register amount: a negative amount shifts the
/// other way (dequantiser exponent at 0xB009095C: ASL D0.12,D0.13,D0Ar6 with
/// D0Ar6 < 0). Amounts >= 32 give 0 (or the sign for arithmetic right).
fn dsp_shift(name: &str, a: u32, amt: i32) -> u32 {
    let left = name.starts_with("LSL") || name.starts_with("ASL");
    let arith = name.starts_with("AS");
    let (left, n) = if amt < 0 { (!left, (-amt) as u32) } else { (left, amt as u32) };
    if left { if n >= 32 { 0 } else { a << n } }
    else if arith { ((a as i32) >> n.min(31)) as u32 }
    else if n >= 32 { 0 } else { a >> n }
}

pub(crate) fn tmpl_h11() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // H11 template model is the default: verified bit-exact on the whole 0037
    // MP3 decoder (Huffman..synthesis vs minimp3). METAEMU_TMPL=h9 (or any
    // other value) selects the old model.
    *V.get_or_init(|| std::env::var("METAEMU_TMPL").map(|v| v == "h11").unwrap_or(true))
}
fn trace_tmpl() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| env_on!("METAEMU_TRACE_H11"))
}

/// META NORM: number of redundant sign bits (leading sign bits - 1).
/// For 0 / -1 all 31 bits below the sign are redundant -> 31. Verified on the
/// 0037 MP3 dequant kernel b0090870 (|q|^(4/3) via NORM): with 0 every q=0
/// coefficient dequantised to a large non-zero constant. METAEMU_NORM0 overrides.
pub(crate) fn norm32(s: u32) -> u32 {
    let v = s as i32;
    if v == 0 || v == -1 {
        static Z: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
        return *Z.get_or_init(|| std::env::var("METAEMU_NORM0").ok().and_then(|x| x.parse().ok()).unwrap_or(31));
    }
    (if v < 0 { !s } else { s }).leading_zeros() - 1
}
