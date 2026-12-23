//! High-level emulation (HLE) of hot leaf arithmetic routines.
//!
//! Profiling the 0286 boot shows that the OpenSSL RSA key generation
//! (`fsRsaGenerateKeyTask`, 2048-bit, BN_GENCB `fsRsaGenerateKeyCb`) spends
//! almost all its time in a handful of pure leaf functions:
//!
//! * the clean-room ROM `__divsi3/__udivsi3/__modsi3/__umodsi3` (32-step
//!   shift/subtract loop, ~400 insns per call),
//! * libgcc `__muldi3` / `__umoddi3` built from 16-bit MULDs,
//! * the OpenSSL 1.0.2 `bn_asm.c` word routines (`bn_mul_add_words`,
//!   `bn_mul_words`, `bn_sqr_words`, `bn_add_words`, `bn_sub_words`,
//!   `bn_mul_comba8`, `bn_sqr_comba8`, `bn_sqr_comba4`), which call
//!   `__muldi3` for every 32x32 product,
//! * a `udelay()` TXTIMER busy-wait used by drivers while the key is generated.
//!
//! On entry to one of these functions the result is computed natively, the
//! memory writes and return registers are applied and the thread returns to
//! D1RtP. Firmware routines are located by address and verified by code
//! words, so other cores/firmware versions simply fall back to emulation.
//!
//! * `METAEMU_NO_HLE=1` disables all of it (`METAEMU_NO_DIV_HLE=1` only the
//!   ROM division slots, `METAEMU_NO_BN_HLE=1` only the firmware routines,
//!   `METAEMU_NO_DELAY_HLE=1` only the udelay busy-wait).
//! * `METAEMU_HLE_VERIFY=1` does not short-circuit: it computes the expected
//!   result at entry, lets the guest code run and compares registers and
//!   memory when the function returns (mismatches are printed; a summary is
//!   available through `MetaCpu::hle_report`).
//!
//! A nominal cycle cost close to the guest routine's cost is charged so the
//! emulated timebase keeps roughly its pace. Memory writes done here bypass
//! METAEMU_WATCH watchpoints.

use super::{MetaCpu, StopReason};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    DivSi3, UDivSi3, ModSi3, UModSi3,
    MulDi3, UModDi3,
    BnMulAddWords, BnMulWords, BnSqrWords, BnAddWords, BnSubWords,
    BnMulComba8, BnSqrComba8, BnSqrComba4,
    Udelay,
    DspGain,
    DspSkip,
}

/// Clean-room ROM API slots (loaders/rom/rom.S, slots 0x270..0x27C): fixed addresses.
const ROM_SLOTS: [(u32, Kind); 4] = [
    (0x8000_226C, Kind::DivSi3), (0x8000_2270, Kind::UDivSi3),
    (0x8000_2274, Kind::ModSi3), (0x8000_2278, Kind::UModSi3),
];

/// Firmware routines: located by scanning RAM for their leading code words
/// (prologue up to the first PC-relative call, so the pattern does not depend
/// on the load address). Taken from the 0286 V2.11.12 core; a signature must
/// match exactly once, otherwise the routine stays emulated.
const SIGS: &[(Kind, &[u32])] = &[
    // libgcc (coremem)
    (Kind::MulDi3, &[0xB92801E8, 0xA3194440, 0x00200404, 0x221FFFF8, 0x2227FFF8, 0x01300404, 0x5610A064, 0x64010664, 0x01380604, 0x53196040, 0x00280404, 0x65109663]),
    (Kind::UModDi3, &[0xB92003E8, 0x82000180, 0x0F288024, 0x00280404, 0x00300404, 0xA51FFC6C, 0x01300604, 0xA00003A4, 0x70009601, 0xA0000834, 0x7217FFF8, 0xA0001AB4]),
    // OpenSSL 1.0.2o crypto/bn/bn_asm.c (BN_LLONG, 32-bit BN_ULONG)
    (Kind::BnMulAddWords, &[0xB92003E8, 0x82000180, 0x1B100000, 0xA517FEF4, 0xA51FFDF4, 0xA51FFE6C, 0xA517FF6C, 0xA000009A, 0x02200004, 0xA527FD6C, 0xA00016E0, 0xA727FE6C]),
    (Kind::BnMulWords, &[0xB92003E8, 0x82000180, 0x1B100000, 0xA517FE74, 0xA51FFD74, 0xA51FFDEC, 0xA517FEEC, 0x14294A3C, 0xA000119C, 0xA727FDEC, 0xA73FFEEC, 0x02280004]),
    (Kind::BnSqrWords, &[0xB92003E8, 0x82000100, 0x1F288024, 0xA3194820, 0x00300604, 0xA0000BFC, 0x06214122, 0xA527FFEC, 0x0620C122, 0xA527FF6C, 0x06214222, 0xA527FEEC]),
    (Kind::BnAddWords, &[0xB92801E8, 0x82000040, 0x1E288022, 0xA3188860, 0xA3184440, 0xA3104820, 0x1400003C, 0xA0000B1C, 0x062140A2, 0x52210440, 0xA320C400, 0x12100008]),
    (Kind::BnSubWords, &[0xB92800E8, 0x1A100000, 0x1400003C, 0xA000097C, 0x0630C324, 0x07308322, 0x07188228, 0x0718C226, 0x0610C128, 0x07108126, 0x0700C122, 0x0728C324]),
    (Kind::BnMulComba8, &[0xB92003E8, 0x820001C0, 0xA3108820, 0x00380604, 0xC61881A3, 0x01380404, 0xA51FFFF4, 0xA517FF6C, 0xC611C022, 0x03180004, 0x03100004]),
    (Kind::BnSqrComba8, &[0xB92003E8, 0x820000C0, 0xA3188440, 0xA3198440, 0xC61081C3, 0x01380604, 0xA517FFF4, 0x03100004, 0x00180404, 0x01180404]),
    // udelay(us): busy-waits on T0 TXTIMER (0x04800020, 1 MHz) until `us`
    // microseconds have elapsed. Replaced by charging the same time at once.
    (Kind::Udelay, &[0x02202405, 0xC61108A4, 0xA3188820, 0x00180804, 0xC620C022, 0x10211401, 0x70010400, 0xA0FFFFA6, 0xA32008A0]),
    // Audio PCM gain (0286 T0, called from the mixer with gain != 0x40000001):
    // a META DSP template loop (DLT/T0/T1, TXL1 hardware loop, RA/RD read
    // pipeline) that the emulator does not implement; it stopped on the DLT
    // as soon as the source changed (e.g. Mode -> AUX in).
    (Kind::DspGain, &[0xA3090C20, 0x86080626, 0xB9081FE8, 0xA71FFE75, 0x0218E005]),
    (Kind::BnSqrComba4, &[0xB92003E8, 0x82000040, 0xA319C440, 0x03100004, 0xC611C1C3, 0x00300604, 0x01300604, 0x00180404, 0x01180404]),
];

/// Prologue of the 0286 audio DSP kernels (`MOV D0FrT,A0FrP; ADD A0FrP,
/// A0StP,#0x18; MSETL [A0StP++],D0Ar6..D0.7`). A function with this prologue
/// that uses META DSP instructions within its first words is skipped
/// (Kind::DspSkip) because the emulator has no DSP template/accumulator model.
const DSP_PROLOGUE: &[u32] = &[0xA3090C20, 0x86080626, 0xB9081FE8];

/// Entry of the DSP-buffer kernels without the standard prologue, e.g.
/// 0xB008F4C0 (`MOV D0FrT,TXMODE` then DSP buffer-register moves, tail-
/// called from 0xB008F65C): same skip treatment when the body uses
/// unexecutable DSP instructions before its epilogue.
const DSP_TXMODE_ENTRY: &[u32] = &[0xA309_0020];

fn is_dsp_insn(w: u32) -> bool {
    crate::isa::lookup(w).map_or(false, |t| t.ty != crate::isa::InsnType::Gp)
}

/// DSP instructions the emulator still cannot execute: template-usage
/// dual-issue forms (DLT/DT: bit25=0,bit1=1 — the GP-side operands are
/// dummies and the real op is the template's, whose execution is not
/// modelled yet), DgetSet forms and the MAC/accumulator register forms
/// (args >= 0x8000). Plain DSP-pipe ALU ops, template definitions
/// (stored) and major-9 MOVs (DSP reg moves + DSPRAM operands) are
/// executed by cpu.rs.
fn is_unexecutable_dsp(w: u32) -> bool {
    crate::isa::lookup(w).map_or(false, |t| {
        t.ty == crate::isa::InsnType::Dsp
            && (matches!(t.enc, crate::isa::Enc::DgetSet)
                || (t.enc == crate::isa::Enc::Dalu
                    && ((w & 0x0200_0002) == 0x2 || t.args >= 0x8000)))
    })
}

/// Instructions between two signature scans while routines are missing.
const SCAN_INTERVAL: u64 = 20_000_000;

/// Result of a native evaluation.
struct Out {
    d0: Option<u32>,
    d1: Option<u32>,
    writes: Vec<(u32, u32)>,
    cycles: u32,
}

/// Pending verification (METAEMU_HLE_VERIFY).
#[derive(Clone)]
struct Check {
    kind: Kind,
    thread: u8,
    ret: u32,
    sp: u32,
    d0: Option<u32>,
    d1: Option<u32>,
    writes: Vec<(u32, u32)>,
    args: [u32; 4],
}

#[derive(Default, Clone)]
pub struct HleState {
    checks: Vec<Check>,
    /// kind -> (calls handled, verified ok, verify mismatches)
    stats: BTreeMap<Kind, (u64, u64, u64)>,
    /// Located firmware routines (entry pc, kind, signature).
    found: Vec<(u32, Kind, &'static [u32])>,
    /// 64 KiB pages (pc >> 16) that contain an entry: cheap per-step filter.
    pages: Vec<u16>,
    /// Same as `pages`, as a bitmap (one bit per 64 KiB page).
    page_bits: Vec<u64>,
    /// Bit (pc >> 2) & 0xFFFF set for every entry and ROM slot: exact-PC
    /// prefilter so hot code pages skip the linear searches.
    pub(super) pc_bits: Vec<u64>,
    pub(super) next_scan: u64,
    scans: u32,
}

/// Word reader with a write overlay (sequential C semantics without touching
/// guest memory, so verify mode can compare later).
struct Mem<'a> {
    cpu: &'a MetaCpu,
    w: Vec<(u32, u32)>,
}
impl Mem<'_> {
    fn rd(&self, a: u32) -> u32 {
        self.w.iter().rev().find(|e| e.0 == a).map(|e| e.1).unwrap_or_else(|| self.cpu.memory.read32(a).unwrap_or(0))
    }
    fn wr(&mut self, a: u32, v: u32) { self.w.push((a, v)); }
}

/// Upper bound on word counts accepted for HLE (anything larger is left to
/// the guest; bignums in this firmware are at most a few hundred words).
const MAX_WORDS: i32 = 4096;

impl MetaCpu {
    fn hle_eval(&self, kind: Kind, a: [u32; 4]) -> Option<Out> {
        let udm = |n: u32, d: u32| if d == 0 { (u32::MAX, n) } else { (n / d, n % d) };
        let o = |d0: u32, cycles: u32| Some(Out { d0: Some(d0), d1: None, writes: vec![], cycles });
        let mut m = Mem { cpu: self, w: Vec::new() };
        let (r, x, y) = (a[0], a[1], a[2]);
        Some(match kind {
            Kind::DivSi3 => {
                let (n, d) = (a[0] as i32, a[1] as i32);
                let q = udm(n.unsigned_abs(), d.unsigned_abs()).0;
                return o(if (n < 0) != (d < 0) { q.wrapping_neg() } else { q }, 40);
            }
            Kind::UDivSi3 => return o(udm(a[0], a[1]).0, 40),
            Kind::ModSi3 => {
                let (n, d) = (a[0] as i32, a[1] as i32);
                let rm = udm(n.unsigned_abs(), d.unsigned_abs()).1;
                return o(if n < 0 { rm.wrapping_neg() } else { rm }, 40);
            }
            Kind::UModSi3 => return o(udm(a[0], a[1]).1, 40),
            // 64-bit args: a = D1Ar1:D0Ar2, b = D1Ar3:D0Ar4 (hi:lo).
            Kind::MulDi3 => {
                let p = ((a[0] as u64) << 32 | a[1] as u64).wrapping_mul((a[2] as u64) << 32 | a[3] as u64);
                Out { d0: Some(p as u32), d1: Some((p >> 32) as u32), writes: vec![], cycles: 37 }
            }
            Kind::UModDi3 => {
                let d = (a[2] as u64) << 32 | a[3] as u64;
                if d == 0 { return None; } // leave the libgcc divide-by-zero path to the guest
                let rm = ((a[0] as u64) << 32 | a[1] as u64) % d;
                Out { d0: Some(rm as u32), d1: Some((rm >> 32) as u32), writes: vec![], cycles: 90 }
            }
            // udelay(us), us = D1Ar1. Time is charged as core cycles so the
            // next tick advances every TXTIMER by `us` microseconds.
            Kind::Udelay => {
                if a[0] > 1_000_000 || env_on!("METAEMU_NO_DELAY_HLE")  { return None; }
                if env_on!("METAEMU_TRACE_UDELAY") { eprintln!("\n[UDELAY] us={} ret={:08x}", a[0], self.threads[self.active_thread as usize].regs.d1[4]); }
                Out { d0: None, d1: None, writes: vec![], cycles: (a[0] + 1).saturating_mul(self.cpu_mhz) }
            }
            // dsp_gain(int32_t *buf, u32 gain, int frames, 0): in place on
            // `frames` stereo frames (2 x s32). Gain = mantissa (bits 31..8)
            // << shift (bits 7..0) in Q31, so 0x40000001 is unity (the caller
            // skips that value). Reconstructed from the call site, not from
            // the DSP templates: the arithmetic (rounding, saturation) is a
            // best guess; it only shapes the emulated audio samples.
            Kind::DspGain => {
                let n = y as i32;
                // Opt-in (METAEMU_DSP_GAIN_HLE=1): the templates now run for real.
                if !env_on!("METAEMU_DSP_GAIN_HLE") { return None; }
                if n > 1 << 16 || self.memory.read32(self.threads[self.active_thread as usize].regs.pc + 0x28).ok() != Some(0x601C_6112) { return None; }
                let (g, sh) = ((x & !0xFF) as i32 as i64, (x & 0xFF).min(31));
                for i in 0..2 * n.max(0) as u32 {
                    let v = m.rd(r + 4 * i) as i32 as i64;
                    let p = ((v * g) << sh) >> 31;
                    m.wr(r + 4 * i, p.clamp(i32::MIN as i64, i32::MAX as i64) as i32 as u32);
                }
                Out { d0: None, d1: None, writes: m.w, cycles: 40 + 4 * n.max(0) as u32 }
            }
            // Audio DSP kernel we cannot run: return at once (D0Re0 = 0,
            // buffers left untouched). Avoids the stop on the first DSP
            // template instruction; the processed audio is not modelled.
            // METAEMU_DSPKIP_EXCLUDE=<pc,pc,...> runs the listed kernels
            // for real (template-execution bring-up).
            Kind::DspSkip => {
                // With the H11 template model the kernels run for real, so
                // skipping is off by default (it would zero the PCM).
                // METAEMU_DSP_SKIP=1 forces the skip; METAEMU_NO_DSP_SKIP kept.
                // Opt-in only (METAEMU_DSP_SKIP=1): with HLE on by default the
                // skip muted the 0286 EQ (0xB012CF78 has this prologue).
                if env_on!("METAEMU_NO_DSP_SKIP") || !env_on!("METAEMU_DSP_SKIP") { return None; }
                Out { d0: Some(0), d1: None, writes: vec![], cycles: 200 }
            }
            // BN_ULONG bn_mul_add_words(BN_ULONG *rp, const BN_ULONG *ap, int num, BN_ULONG w)
            Kind::BnMulAddWords | Kind::BnMulWords => {
                let (n, w) = (y as i32, a[3] as u64);
                if n > MAX_WORDS { return None; }
                let mut c = 0u64;
                for i in 0..n.max(0) as u32 {
                    let mut t = m.rd(x + 4 * i) as u64 * w + c;
                    if kind == Kind::BnMulAddWords { t += m.rd(r + 4 * i) as u64; }
                    m.wr(r + 4 * i, t as u32);
                    c = t >> 32;
                }
                Out { d0: Some(c as u32), d1: None, writes: m.w, cycles: 20 + 55 * n.max(0) as u32 }
            }
            // void bn_sqr_words(BN_ULONG *r, const BN_ULONG *a, int n)
            Kind::BnSqrWords => {
                let n = y as i32;
                if n > MAX_WORDS { return None; }
                for i in 0..n.max(0) as u32 {
                    let v = m.rd(x + 4 * i) as u64;
                    let t = v * v;
                    m.wr(r + 8 * i, t as u32);
                    m.wr(r + 8 * i + 4, (t >> 32) as u32);
                }
                Out { d0: None, d1: None, writes: m.w, cycles: 20 + 50 * n.max(0) as u32 }
            }
            // BN_ULONG bn_{add,sub}_words(BN_ULONG *r, const BN_ULONG *a, const BN_ULONG *b, int n)
            Kind::BnAddWords | Kind::BnSubWords => {
                let n = a[3] as i32;
                if n > MAX_WORDS { return None; }
                let mut c = 0u32;
                for i in 0..n.max(0) as u32 {
                    let (p, q) = (m.rd(x + 4 * i), m.rd(y + 4 * i));
                    let v = if kind == Kind::BnAddWords {
                        let t = p as u64 + q as u64 + c as u64;
                        c = (t >> 32) as u32;
                        t as u32
                    } else {
                        let t = (p as u64).wrapping_sub(q as u64).wrapping_sub(c as u64);
                        c = (t >> 63) as u32;
                        t as u32
                    };
                    m.wr(r + 4 * i, v);
                }
                Out { d0: Some(c), d1: None, writes: m.w, cycles: 15 + 8 * n.max(0) as u32 }
            }
            // void bn_mul_comba8(BN_ULONG *r, BN_ULONG *a, BN_ULONG *b): r[0..16] = a[0..8] * b[0..8]
            // void bn_sqr_comba{8,4}(BN_ULONG *r, const BN_ULONG *a)
            Kind::BnMulComba8 | Kind::BnSqrComba8 | Kind::BnSqrComba4 => {
                let (n, bp, cyc) = match kind {
                    Kind::BnMulComba8 => (8u32, y, 3300),
                    Kind::BnSqrComba8 => (8, x, 2100),
                    _ => (4, x, 600),
                };
                let av: Vec<u64> = (0..n).map(|i| m.rd(x + 4 * i) as u64).collect();
                let bv: Vec<u64> = (0..n).map(|i| m.rd(bp + 4 * i) as u64).collect();
                let mut acc = vec![0u32; 2 * n as usize];
                for i in 0..n as usize {
                    let mut c = 0u64;
                    for j in 0..n as usize {
                        let t = av[i] * bv[j] + acc[i + j] as u64 + c;
                        acc[i + j] = t as u32;
                        c = t >> 32;
                    }
                    acc[i + n as usize] = c as u32;
                }
                for (k, v) in acc.iter().enumerate() { m.wr(r + 4 * k as u32, *v); }
                Out { d0: None, d1: None, writes: m.w, cycles: cyc }
            }
        })
    }

    /// Scan RAM for the firmware routine signatures (each must be unique).
    fn hle_scan(&mut self) {
        self.hle.scans += 1;
        fn scan_words(base: u32, rd: impl Fn(usize) -> u32, n: usize, found: &mut Vec<(u32, Kind, &'static [u32])>) {
            let mut firsts: Vec<u32> = SIGS.iter().map(|s| s.1[0]).chain([DSP_PROLOGUE[0], DSP_TXMODE_ENTRY[0]]).collect();
            firsts.sort_unstable();
            firsts.dedup();
            for i in 0..n.saturating_sub(16) {
                let w0 = rd(i);
                if firsts.binary_search(&w0).is_err() { continue; }
                for &(kind, sig) in SIGS {
                    if sig[0] == w0 && sig.iter().enumerate().all(|(k, &w)| rd(i + k) == w) {
                        found.push((base + 4 * i as u32, kind, sig));
                    }
                }
                // DspSkip entries only when the skip can fire (not with the
                // default H11 template model): otherwise they only cost scan
                // time and keep the kernel entries off the JIT/fast path.
                let dsp_skip_on = !env_on!("METAEMU_NO_DSP_SKIP") && env_on!("METAEMU_DSP_SKIP");
                if dsp_skip_on && w0 == DSP_TXMODE_ENTRY[0]
                    && (0..128).take_while(|&k| k == 0 || rd(i + k - 1) != 0xA320_08A0)
                        .any(|k| is_unexecutable_dsp(rd(i + k)))
                {
                    found.push((base + 4 * i as u32, Kind::DspSkip, DSP_TXMODE_ENTRY));
                }
                if dsp_skip_on && w0 == DSP_PROLOGUE[0] && rd(i + 1) == DSP_PROLOGUE[1] && rd(i + 2) == DSP_PROLOGUE[2]
                    && ((3..20).any(|k| is_dsp_insn(rd(i + k)))
                        // Stop at the epilogue (MOV PC,D1RtP): the window must
                        // not spill into the next function (the DSP library
                        // packs these kernels back to back).
                        || (0..128).take_while(|&k| k == 0 || rd(i + k - 1) != 0xA320_08A0)
                            .any(|k| is_unexecutable_dsp(rd(i + k))))
                {
                    found.push((base + 4 * i as u32, Kind::DspSkip, DSP_PROLOGUE));
                }
            }
        }
        let mut found = Vec::new();
        // Coremem (0x80000000..0x80050000) is banked, read it word by word.
        let m = &self.memory;
        scan_words(0x8000_0000, |i| m.read32(0x8000_0000 + 4 * i as u32).unwrap_or(0), 0x5_0000 / 4, &mut found);
        for (base, data) in m.ram_slices() {
            if base < 0x8005_0000 { continue; }
            let rd = |i: usize| data.get(4 * i..4 * i + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).unwrap_or(0);
            scan_words(base, rd, data.len() / 4, &mut found);
        }
        // SDK <= 2.6 cores run from the 0x4000_0000 alias of the DDR: register
        // the routines there too, or the RSA key generation is never native.
        use crate::memory::{DDR_ALIAS_BASE, DDR_ALIAS_SIZE, DDR_BASE};
        let alias: Vec<_> = found.iter().filter(|f| f.0.wrapping_sub(DDR_BASE) < DDR_ALIAS_SIZE)
            .map(|f| (f.0 - DDR_BASE + DDR_ALIAS_BASE, f.1, f.2)).collect();
        found.extend(alias);
        // Every copy of a routine is registered (the boot stages keep staging
        // copies around); the code words are re-checked on each hit anyway.
        if !env_on!("METAEMU_HLE_QUIET") {
            for f in found.iter().filter(|f| f.0 >= 0x8000_0000) {
                if !self.hle.found.iter().any(|g| g.0 == f.0 && g.1 == f.1) { eprintln!("[HLE] {:?} at {:08x}", f.1, f.0); }
            }
        }
        self.hle.pages.clear();
        self.hle.page_bits = vec![0u64; 1024];
        self.hle.pc_bits = vec![0u64; 1024];
        self.jit_stamp += 1;
        for b in found.iter().map(|f| f.0).chain(ROM_SLOTS.iter().map(|e| e.0)) {
            let b = ((b >> 2) & 0xFFFF) as usize;
            self.hle.pc_bits[b >> 6] |= 1 << (b & 63);
        }
        for f in &found {
            let pg = (f.0 >> 16) as usize;
            self.hle.page_bits[pg >> 6] |= 1 << (pg & 63);
            let page = (f.0 >> 16) as u16;
            if !self.hle.pages.contains(&page) { self.hle.pages.push(page); }
        }
        self.hle.found = found;
    }

    /// Called on every step before decode. Returns Some(..) when the
    /// instruction at `pc` was replaced by a native function call.
    /// `hle_step` would do nothing at `pc` now: no rescan due, no entry or
    /// ROM slot at this PC (used by the block runner).
    #[inline]
    pub(super) fn hle_fast_ok(&self, pc: u32) -> bool {
        if !hle_on() { return true; }
        if self.instruction_count >= self.hle.next_scan && !env_on!("METAEMU_NO_BN_HLE") && !env_on!("METAEMU_NO_HLE") { return false; }
        let pb = ((pc >> 2) & 0xFFFF) as usize;
        match self.hle.pc_bits.get(pb >> 6) { Some(w) => w >> (pb & 63) & 1 == 0, None => false }
    }

        /// Instruction count of the next HLE scan (u64::MAX: none will run).
    #[inline]
    pub(super) fn hle_scan_due(&self) -> u64 {
        if !hle_on() || env_on!("METAEMU_NO_BN_HLE") || env_on!("METAEMU_NO_HLE") { u64::MAX } else { self.hle.next_scan }
    }

    pub(super) fn hle_step(&mut self, t: usize, pc: u32) -> Option<StopReason> {
        let verify = env_on!("METAEMU_HLE_VERIFY");
        if verify && !self.hle.checks.is_empty() { self.hle_verify_return(t, pc); }
        // ROM division slots stay native even with HLE off: the clean-room
        // ROM has no code behind them (they are ROM functionality, not an
        // optional shortcut).
        let rom = if (pc >> 16) == 0x8000 { ROM_SLOTS.iter().find(|e| e.0 == pc) } else { None };
        if !hle_on() && rom.is_none() { return None; }
        if hle_on() && self.instruction_count >= self.hle.next_scan && !env_on!("METAEMU_NO_BN_HLE") {
            // Frequent rescans while the boot chain is still loading code,
            // rare ones afterwards (a scan costs a few milliseconds).
            self.hle.next_scan = self.instruction_count + if self.hle.scans < 10 { SCAN_INTERVAL } else { 10 * SCAN_INTERVAL };
            self.hle_scan();
        }
        let pb = ((pc >> 2) & 0xFFFF) as usize;
        if rom.is_none() && self.hle.pc_bits.get(pb >> 6).map_or(false, |w| w >> (pb & 63) & 1 == 0) { return None; }
        let kind = if let Some(&(_, k)) = rom {
            if env_on!("METAEMU_NO_DIV_HLE") { return None; }
            k
        } else {
            let pg = (pc >> 16) as usize;
            if self.hle.page_bits.get(pg >> 6).map_or(true, |w| w >> (pg & 63) & 1 == 0) { return None; }
            let &(_, k, sig) = self.hle.found.iter().find(|e| e.0 == pc)?;
            // Re-check the code words (the region may have been overwritten).
            if !sig.iter().enumerate().all(|(i, &w)| self.memory.read32(pc + 4 * i as u32).ok() == Some(w)) { return None; }
            k
        };
        if let (None, Some(ks)) = (rom, std::env::var("METAEMU_HLE_KINDS").ok()) { let nm = format!("{:?}", kind); if !ks.split(',').any(|k| nm.starts_with(k)) { return None; } }
        let r = &self.threads[t].regs;
        // ABI: D1Ar1 = D1.3, D0Ar2 = D0.3, D1Ar3 = D1.2, D0Ar4 = D0.2.
        let args = [r.d1[3], r.d0[3], r.d1[2], r.d0[2]];
        if kind == Kind::DspSkip && env_on!("METAEMU_TRACE_DSPKIP") {
            eprintln!("[DSPKIP] pc={:08x} ret={:08x} args={:08x?} insn={} d0={:08x?} d1={:08x?} tmpl={:x?}", pc, r.d1[4], args, self.instruction_count, &r.d0[8..15], &r.d1[8..15], &r.tmpl[0..6]);
        }
        // METAEMU_DSPKIP_EXCLUDE=<pc,pc,...>: run the listed DSP kernels
        // for real instead of skipping (template-execution bring-up).
        if kind == Kind::DspSkip {
            static EXCLUDE: std::sync::OnceLock<Vec<u32>> = std::sync::OnceLock::new();
            let ex = EXCLUDE.get_or_init(|| std::env::var("METAEMU_DSPKIP_EXCLUDE").map(|v| v.split(',').filter_map(|s| u32::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok()).collect()).unwrap_or_default());
            if ex.contains(&pc) { return None; }
        }
        let (ret, sp) = (r.d1[4], r.a0[0]);
        let out = self.hle_eval(kind, args)?;
        if verify && std::env::var("METAEMU_HLE_VERIFY_KINDS").map_or(true, |ks| { let nm = format!("{:?}", kind); ks.split(',').any(|k| nm.starts_with(k)) }) {
            self.hle.checks.push(Check { kind, thread: t as u8, ret, sp, d0: out.d0, d1: out.d1, writes: out.writes, args });
            return None;
        }
        for &(a, v) in &out.writes { let _ = self.memory.write32(a, v); }
        let r = &mut self.threads[t].regs;
        if let Some(v) = out.d0 { r.d0[0] = v; }
        if let Some(h) = out.d1 { r.d1[0] = h; }
        r.pc = ret;
        self.hle.stats.entry(kind).or_default().0 += 1;
        // Charge the nominal cost to the timebase (applied by the next tick).
        self.pending_cycles = out.cycles;
        self.instruction_count += 1;
        self.cycle_count += out.cycles as u64;
        self.thread_cycles[self.active_thread as usize & 3] += out.cycles as u64;
        if crate::env_flag!("METAEMU_CYC_STATS") { crate::cpu::cyc_note(match kind { Kind::UModDi3 => "h:UModDi3", Kind::MulDi3 => "h:MulDi3", Kind::Udelay => "h:Udelay", Kind::DspGain => "h:DspGain", Kind::DivSi3 | Kind::UDivSi3 | Kind::ModSi3 | Kind::UModSi3 => "h:div32", Kind::DspSkip => "h:DspSkip", _ => "h:Bn" }, 1, out.cycles as u64, self.instruction_count); }
        Some(StopReason::None)
    }

    fn hle_verify_return(&mut self, t: usize, pc: u32) {
        let sp = self.threads[t].regs.a0[0];
        let Some(i) = self.hle.checks.iter().position(|c| c.thread == t as u8 && c.ret == pc && c.sp == sp) else { return };
        let c = self.hle.checks.swap_remove(i);
        let r = &self.threads[t].regs;
        let mut bad = Vec::new();
        if let Some(v) = c.d0 { if r.d0[0] != v { bad.push(format!("D0Re0 {:08x} != hle {:08x}", r.d0[0], v)); } }
        if let Some(h) = c.d1 { if r.d1[0] != h { bad.push(format!("D1Re0 {:08x} != hle {:08x}", r.d1[0], h)); } }
        // Last write per address wins.
        let mut fin: BTreeMap<u32, u32> = BTreeMap::new();
        for &(a, v) in &c.writes { fin.insert(a, v); }
        for (&a, &v) in &fin {
            let g = self.memory.read32(a).unwrap_or(0);
            if g != v && bad.len() < 8 { bad.push(format!("[{:08x}] {:08x} != hle {:08x}", a, g, v)); }
        }
        let s = self.hle.stats.entry(c.kind).or_default();
        if bad.is_empty() { s.1 += 1; } else {
            s.2 += 1;
            if s.2 <= 20 {
                eprintln!("[HLE-VERIFY] {:?} T{} args {:08x} {:08x} {:08x} {:08x} MISMATCH: {}", c.kind, t, c.args[0], c.args[1], c.args[2], c.args[3], bad.join(", "));
            }
        }
    }

    /// Summary of HLE activity (None when nothing was intercepted).
    pub fn hle_report(&self) -> Option<String> {
        if self.hle.stats.is_empty() { return None; }
        let mut s = String::from("HLE routines (handled / verified ok / verify mismatches):\n");
        for (k, (n, ok, bad)) in &self.hle.stats {
            s += &format!("  {:<14} {:>12} {:>10} {:>6}\n", format!("{:?}", k), n, ok, bad);
        }
        Some(s)
    }
}

/// HLE of firmware routines is ON by default (2026-12-22): the 0286/0037 USB
/// playback spends most of T2 in OpenSSL bignum and a udelay busy-wait, and
/// the native versions give identical results (METAEMU_HLE_VERIFY). Off with
/// METAEMU_NO_HLE=1 (udelay only: METAEMU_NO_DELAY_HLE=1). The ROM division slots are always native.
pub(crate) fn hle_on() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| std::env::var_os("METAEMU_NO_HLE").is_none())
}
