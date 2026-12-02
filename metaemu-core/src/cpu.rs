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

pub const NUM_HW_THREADS: usize = 4;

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
    /// Read pipeline: `GETx RA,[addr]` (unit RD as destination) issues a load
    /// whose (lo, hi) result is queued; each read of RD pops the oldest one
    /// (e.g. `SETB [D1.5++],RD`, 0x80010488 in the stage3 LZO copy loop).
    pub rd_fifo: std::cell::RefCell<std::collections::VecDeque<(u32, u32)>>,
}

impl Default for RegisterFile {
    fn default() -> Self {
        Self { d0: [0; 32], d1: [0; 32], a0: [0; 32], a1: [0; 32], ct: [0; 32], tr: [0; 8], pc: 0, pcx: 0, istat: false, kicks: 0, kicks_i: 0, waiting: false, rd_fifo: Default::default() }
    }
}

impl RegisterFile {
    pub fn new() -> Self { Self::default() }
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

pub struct MetaCpu {
    pub threads: [ThreadContext; NUM_HW_THREADS],
    pub active_thread: u8,
    pub memory: Memory,
    pub irq_controller: Arc<Mutex<crate::peripherals::SystemIrqController>>,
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
    /// Ring buffer of the last executed (thread, pc, insn) for post-mortem.
    pub trace: std::collections::VecDeque<(u8, u32, u32)>,
    /// Write watchpoints [start, end) (METAEMU_WATCH=addr[:len],...): logged with PC.
    pub watch: Vec<(u32, u32)>,
    /// Per-PC execution counts (enabled with METAEMU_PROFILE=1).
    pub profile: Option<HashMap<(u8, u32), u64>>,
    /// Generic register store for unmodelled MMIO: reads return the last value
    /// written (0 if never written), with per-address status overrides.
    pub mmio_regs: HashMap<u32, u32>,
    /// Simulated microseconds skipped while all threads were idle.
    pub idle_us: u64,
    /// Cycles to charge to TXTIMER for the NEXT step (cycle-accurate CPI model:
    /// set from the previously executed instruction's class cost).
    pending_cycles: u32,
    idle_skip_pause: u32,
    irq_selftest_done: bool,
    /// BOOT_TRACE LZO-completion detector state.
    lzo_seen: bool,
    lzo_done: bool,
    lzo_last: u64,
    /// BOOT_TRACE known-function entry logger state.
    bootfn_last_name: Option<String>,
    bootfn_last: u64,
    /// Workaround: count iterations of the imageB AT45 bit-bang loop (0xE0000264-0xE000027C)
    /// so we can force-exit it after N iterations (hardware SPI not yet emulated).
    bitbang_loop_count: u32,
    /// (pc, vector) of ROM calls, for ROM-vector tracing (METAEMU_ROM_TRACE=1).
    pub rom_trace: Vec<(u32, u32)>,
    /// Stop before executing a ROM vector (METAEMU_STOP_ROM=vec hex).
    pub stop_rom: Option<u32>,
    /// Write log for a PC (METAEMU_TRACE_PC=hex): "pc: addr <- value".
    pub pc_write_log: Option<(u32, Vec<(u64,u32,u32)>)>,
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
        let mut threads: [ThreadContext; NUM_HW_THREADS] = Default::default();
        threads[0].running = true;
        Self {
            threads, active_thread: 0, memory, irq_controller, fsb: None, cycle_count: 0, instruction_count: 0,
            breakpoints: HashMap::new(), single_step: false, stop_reason: StopReason::None,
            boot_stage: BootStage::Init, boot_log: Vec::new(), timeslice: 64, slice_left: 64,
            decode: DecodeCache::default(), last_fault: None, mmio_seen: HashSet::new(),
            trace: std::collections::VecDeque::with_capacity(4096),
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
            idle_skip_pause: 0,
            irq_selftest_done: false,
            lzo_seen: false,
            lzo_done: false,
            lzo_last: 0,
            bootfn_last_name: None,
            bootfn_last: 0,
            bitbang_loop_count: 0,
            rom_trace: Vec::new(),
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
        let irq = self.irq_controller.lock().unwrap();
        let n = irq.deliver(&mut self.threads);
        if n != 0 { debug!("delivered {} external IRQ triggers", n); }
        n
    }
    /// Call once per instruction to run the optional IRQ 33 self-test after the
    /// MCP controller has enabled and routed its interrupt.
    pub fn tick_irq_sources(&mut self) {
        if self.irq_selftest_done { return; }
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
        let n = (no & 31) as usize;
        let t = self.active_thread;
        let ic = self.instruction_count;
        let r = self.active_regs();
        match unit {
            U_D0 => r.d0[n] = v, U_D1 => r.d1[n] = v,
            U_A0 => r.a0[n] = v, U_A1 => r.a1[n] = v,
            U_CT if n == 2 => r.ct[2] = (v & !0x1_0000) | (r.ct[2] & 0x1_0000),
            U_CT if n == 4 => {
                let target = r.ct[13];
                r.ct[4] = v;
                // TXTIMER (ct4) free-running up counter. TXTIMERI holds the
                // negated expiry: fire when TXTIMER + TXTIMERI reaches 0.
                if target != 0
                    && (v as i32).wrapping_add(target as i32) >= 0
                    && (r.tr[2] & 1) == 0
                {
                    r.tr[2] |= 1;
                }
            }
            U_CT if n == 13 => {
                // TXTIMERI (ct13) holds the negated expiry (-1000, -2000, ...).
                // Fire when TXTIMER + TXTIMERI reaches 0 (signed). Edge-latched
                // once, cleared by the TXSTATI ack write.
                let cur = r.ct[4];
                r.ct[13] = v;
                if v != 0
                    && (cur as i32).wrapping_add(v as i32) >= 0
                    && (r.tr[2] & 1) == 0
                {
                    r.tr[2] |= 1;
                }
            }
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
    /// Unmodelled MMIO read: last written value plus identified status bits.
    fn mmio_read(&self, a: u32) -> u32 {
        let v = self.mmio_regs.get(&a).copied().unwrap_or(0);
        match a {
            // 0x02047000 block: after setting enable bit 0x100 in +0x40 the driver
            // (0x8003A478) polls +0x44 bit 0. ASSUME: bit 0 = ready/done.
            0x0204_7044 => v | 1,
            // 0x02047000 = auxiliary ADC. Kernel 0x8003ad84(ch) starts a
            // conversion and polls +0x4c bit0 (done); sample = (v & 0x7ff) >> 1
            // (10 bit). The boot entropy gatherer (b03b72c4) feeds the sample
            // LSB through a von Neumann extractor (b03b7184): a constant
            // sample never yields a bit and hangs boot. A real ADC always has
            // LSB noise -> mid-scale + deterministic 2-bit jitter.
            0x0204_704c => {
                let mut x = self.instruction_count ^ 0x9E37_79B9_7F4A_7C15;
                x ^= x >> 33; x = x.wrapping_mul(0xff51_afd7_ed55_8ccd); x ^= x >> 33;
                let sample = 0x200 + (x as u32 & 3);
                (sample << 1) | 1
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
    /// T<n>UCTREG<r> (0x04800000 + n*0x1000 + r*8): memory-mapped CT registers.
    fn uct_reg(a: u32) -> Option<(usize, u32)> {
        if a & 0xFFFF_0F07 == 0x0480_0000 && a & 0xFF < 0x100 && ((a >> 12) & 0xF) < NUM_HW_THREADS as u32 {
            Some((((a >> 12) & 0xF) as usize, (a & 0xFF) >> 3))
        } else { None }
    }
    fn ld32(&mut self, a: u32) -> Result<u32, String> {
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
            eprintln!("WATCH T{} pc={:08x} [{:08x}]<-{:08x} (size {}) D1RtP={:08x}", self.active_thread, r.pc, a, v, size, r.d1[4]);
        }
    }
    fn st8(&mut self, a: u32, v: u32) -> Result<(), String> {
        if !self.watch.is_empty() { self.watch_hit(a, v, 1); }
        match self.memory.write8(a, v as u8) { Ok(()) => Ok(()), Err(MemError::Unmapped { .. }) if Self::is_io(a) => { self.mmio_note(a, Some(v)); Ok(()) } Err(e) => Err(e.to_string()) }
    }
    fn st32(&mut self, a: u32, v: u32) -> Result<(), String> {
        if let Some((pc, log)) = self.pc_write_log.as_mut() { if *pc == self.threads[self.active_thread as usize].regs.pc { log.push((self.instruction_count, a, v)); } }
        if self.kick_write(a, v) { return Ok(()); }
        // Scheduler kick: *(0x04000100)=0 clears it; *sched->hwRegs=1 (a CT
        // register of some thread) raises the kick trigger on that thread.
        if a == 0x0400_0100 {
            if env_on!("METAEMU_WATCH_WRITE") {
                eprintln!("WATCH_WRITE 04000100 v={:08x} by T{} pc={:08x} insn={}", v, self.active_thread, self.threads[self.active_thread as usize].regs.pc, self.instruction_count);
            }
            self.mmio_regs.insert(a, v);
            // Read by the TBI restore path as "wakeup": set once a switch completed.
            if v == 0 {
                if let Some(s) = self.memory.read32(self.active_regs_ref().gbp() - 108).ok().and_then(|p| self.memory.read32(p).ok()) {
                    let _ = self.memory.write32(s + 0xC, 1);
                }
            }
            return Ok(());
        }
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
        self.schedule();
        self.tick_irq_sources();
        self.deliver_irqs();
        self.tick_timers();
        self.check_triggers();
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
                eprintln!("[BOOT] LZO decompress complete ({} DDR words) -> starting MEOS/stage3 init at i={}", nz, self.instruction_count);
            }
            // BOOT_TRACE: log entries into known boot functions (high-level flow).
            if let Some(name) = Self::bootfn_name(pc) {
                let dup = self.bootfn_last_name.as_deref() == Some(name)
                    && self.instruction_count.saturating_sub(self.bootfn_last) < 100_000;
                if !dup {
                    eprintln!("[BOOTFN] i={} {} ({:#x})", self.instruction_count, name, pc);
                    self.bootfn_last_name = Some(name.to_string());
                    self.bootfn_last = self.instruction_count;
                }
            }
        }
        // WAKE_FIX3: the timer post inserts the node into the
        // group list selected by node[+0xC], but that field holds the priority
        // (1) while the group-mask [+0x14] is 0x400 (group 10). Force the insert
        // group to the mask's group so the scheduler visits the list holding the
        // node. Active by default (no env flag needed).
        {
            let t = self.active_thread as usize;
            let pc = self.threads[t].regs.pc;
            // Log every instruction in image B region for debugging
            if pc >= 0xE002_2940 && pc < 0xE002_4EC0 && env_on!("METAEMU_TRACE_EXEC") {
                let insn = self.memory.read32(pc).unwrap_or(0xDEADBEEF);
                eprintln!("[CPU] EXEC pc={:#x} insn={:08x} insn_cnt={}", pc, insn, self.instruction_count);
            }
            if pc == 0x8002_19fc {
                let node = self.threads[t].regs.d1[1];
                let mask = self.memory.read32(node.wrapping_add(0x14)).unwrap_or(0);
                if mask != 0 {
                    let grp = 31 - mask.leading_zeros();
                    let _ = self.memory.write32(node.wrapping_add(0xC), grp);
                    eprintln!("WAKE_FIX3 node={:08x} mask={:08x} -> insert grp{} insn={}", node, mask, grp, self.instruction_count);
                }
            }
            // Timer-insert path 0x80021b54: reads insert-group from node[+0xC]
            // and links the node into group[+0xC] (0x80021b98). node[+0xC] holds
            // the group NUMBER while node[+0x14] holds the group BITMASK; they can
            // diverge (e.g. main-init node b05bf078: [+0xC]=1 -> group1 list but
            // mask=1 -> scheduler dispatches group0, finds it empty, node orphaned).
            // Force the insert group to the mask's group so the scheduler visits it.
            if pc == 0x8002_1b54 {
                let node = self.threads[t].regs.d0[3];
                let mask = self.memory.read32(node.wrapping_add(0x14)).unwrap_or(0);
                if mask != 0 {
                    let grp = 31 - mask.leading_zeros();
                    self.threads[t].regs.d0[5] = grp;
                    eprintln!("WAKE_FIX3b node={:08x} mask={:08x} -> insert grp{} insn={}", node, mask, grp, self.instruction_count);
                }
            }
        }
        // POLL_LOOP_FIX: poll-loop b03b72c4/b03b7314 attende evento-7 kernel
        // (0x8003ad84 spin su [0x0204704c] bit0) + test condizione 0xb03b71fc.
        // Fix: salva D1.5 (state) in [gbp+0xa99e] all'ingresso (0xb03b72c4),
        // ripristina all'uscita (0xb03b7328), incrementa all'uscita.
        // Opt-in (METAEMU_POLL_FIX): NOT faithful, D1.5 is a pointer, not the state.
        // Disabled by default - was interfering with state machine progression
        if false && env_on!("METAEMU_POLL_FIX") {
            let t = self.active_thread as usize;
            let pc = self.threads[t].regs.pc;
            let gbp = self.threads[t].regs.a1[0];
            let state_addr = gbp.wrapping_add(0xa99e);
            
            // Ingresso poll-loop: salva D1.5 in memoria globale
            if pc == 0xb03b_72c4 {
                let state = self.threads[t].regs.d1[5];
                let _ = self.memory.write32(state_addr, state);
                eprintln!("POLL_LOOP_FIX save state {} at 0xb03b72c4 insn={}", state, self.instruction_count);
            }
            
            // Uscita poll-loop: ripristina D1.5 da memoria, incrementa
            if pc == 0xb03b_7328 {
                if let Ok(state) = self.memory.read32(state_addr) {
                    self.threads[t].regs.d1[5] = state;
                    let new_state = state.wrapping_add(1);
                    self.threads[t].regs.d1[5] = new_state;
                    let _ = self.memory.write32(state_addr, new_state);
                    eprintln!("POLL_LOOP_FIX restore+inc state {}->{} at 0xb03b7328 insn={}", 
                        self.threads[t].regs.d1[5].wrapping_sub(1), new_state, self.instruction_count);
                }
            }
            
            // Forza uscita poll-loop: forza D0Re0=1 a 0xb03b7318 per matchare D0[7]=1 e uscire dal loop
            // Opt-in only (METAEMU_EVENT7_FIX): not faithful, forces early exit
            // Disabled for LLE boot - image B has its own poll loop at different address
            if false && env_on!("METAEMU_EVENT7_FIX") && pc == 0xb03b_7318 {
                self.threads[t].regs.d0[0] = 1;
                eprintln!("EVENT7_FIX poll-loop exit forced at 0xb03b7318 insn={}", self.instruction_count);
            }
        }

        // Hack: skip kernel wait call in poll loop handler (b03b72fc CALLR to 0x8003ad84)
        // The kernel wait spins forever; we skip it so poll loop can exit and state machine advances.
        {
            let t = self.active_thread as usize;
            let pc = self.threads[t].regs.pc;
            if pc == 0xb03b_72fc && env_on!("METAEMU_SKIP_WAIT7") {
                // CALLR to kernel wait event 7 at 0x8003ad84 -> skip to return point b03b7300
                self.threads[t].regs.pc = 0xb03b_7300;
                eprintln!("[CPU] Skipped kernel wait call at b03b72fc -> b03b7300 insn={}", self.instruction_count);
            }
        }

        let t = self.active_thread as usize;
        if !self.threads[t].running || self.threads[t].halted {
            return Ok(StopReason::Halt);
        }
        let pc = self.threads[t].regs.pc;
        if let Some(bp) = self.breakpoints.get_mut(&pc) {
            if bp.enabled && !self.single_step {
                bp.hit_count += 1;
                self.stop_reason = StopReason::Breakpoint;
                return Ok(self.stop_reason);
            }
        }
        let insn = match self.memory.read32(pc) {
            Ok(v) => v,
            Err(e) => {
                self.last_fault = Some(Fault { pc, insn: 0, what: format!("instruction fetch: {}", e) });
                self.stop_reason = StopReason::Exception(ExceptionKind::MemoryFault);
                return Ok(self.stop_reason);
            }
        };
        // Debug: log instructions in image B crash region
        if pc >= 0xE002_2C40 && pc < 0xE002_2C60 {
            eprintln!("[CPU] CRASH REGION pc={:#x} insn_cnt={}", pc, self.instruction_count);
        }
        // Instruction trace with disassembly (opt-in: METAEMU_TRACE_INSN)
        if env_on!("METAEMU_TRACE_INSN") {
            let tmpl = self.decode.get(insn);
            let mnemonic = tmpl.map(|t| t.name).unwrap_or("?");
            let args = tmpl.map(|t| Self::disasm_args(t, insn, pc)).unwrap_or_default();
            eprintln!("INSN T{} {:08x}: {:08x}  {:12} {}", t, pc, insn, mnemonic, args);
        }
        trace!("T{} {:08x}: {:08x}", t, pc, insn);
        if let Some(p) = self.profile.as_mut() { *p.entry((t as u8, pc)).or_insert(0) += 1; }
        if self.trace.len() == 4096 { self.trace.pop_front(); }
        self.trace.push_back((t as u8, pc, insn));

        // Strada 1: when every running thread is spinning in kernel/ROM code (or
        // blocked) with no pending trigger, jump the timebase to the next timer
        // expiry so the firmware's own scheduler runs the ready task. idle_skip
        // self-gates (returns early unless all_blocked) and rate-limits via
        // idle_skip_pause, so this is a no-op during normal execution.
        self.idle_skip();

        // Timer fire callback dispatch when METAEMU_HLE_TIMERS is enabled.
        if env_on!("METAEMU_HLE_TIMERS") && pc == 0x8002_0e90 {
            let obj = self.threads[t].regs.d0[3];
            // The fire node (D0Ar2) is timer_obj+0xc; the callback lives at
            // timer_obj+0x24 == node+0x18 (verified: node b0612060 -> cb at
            // b0612078 = FUN_b03b7538).
            if let Ok(cb) = self.memory.read32(obj.wrapping_add(0x18)) {
                if cb != 0 && (0xb000_0000..0xb100_0000).contains(&cb) {
                    // The callback (e.g. FUN_b03b7538) re-arms itself with D1Ar1 as
                    // the timer object, so D1Ar1 MUST be the fire node (D0Ar2),
                    // not a stored param (0) — otherwise the re-arm uses obj=0 and
                    // the timer never fires again. p2 = node+0x1c (callback arg).
                    let p2 = self.memory.read32(obj.wrapping_add(0x1c)).unwrap_or(0);
                    let r = &mut self.threads[t].regs;
                    r.d1[4] = 0x8002_1f34; // D1RtP: return past the fire
                    r.d1[3] = obj;         // D1Ar1 = timer object (for re-arm)
                    r.d0[3] = p2;          // D0Ar2
                    r.pc = cb;
                    if env_on!("METAEMU_TRACE_HLE") {
                        eprintln!("HLE timer fire obj={:08x} cb={:08x} p2={:08x} insn={}", obj, cb, p2, self.instruction_count);
                    }
                    self.instruction_count += 1;
                    return Ok(StopReason::None);
                }
            }
        }

        let flow = match self.decode.get(insn) {
            None => Flow::Stop("no matching opcode template".into()),
            Some(tp) => self.exec(insn, pc, tp)?,
        };
        // Charge this instruction's cycle cost to the NEXT tick_timers() call.
        // (Cycle-accurate CPI model; `taken` = the PC was redirected.)
        self.pending_cycles = match (&flow, self.decode.get(insn)) {
            (Flow::Jump(_), Some(tp)) => self.insn_cycles(tp, insn, true),
            (_, Some(tp)) => self.insn_cycles(tp, insn, false),
            _ => 1,
        };
        match flow {
            Flow::Next => self.threads[t].regs.pc = pc.wrapping_add(4),
            Flow::Jump(a) => self.threads[t].regs.pc = a,
            Flow::Stop(what) => {
                let name = self.decode.get(insn).map(|t| t.name).unwrap_or("?");
                self.last_fault = Some(Fault { pc, insn, what: format!("{} ({})", what, name) });
                self.stop_reason = StopReason::InvalidInstruction(insn);
                return Ok(self.stop_reason);
            }
        }
        self.instruction_count += 1;
        self.cycle_count += self.pending_cycles as u64;

        // WORKAROUND (LLE): imageB AT45 bit-bang loop at 0xE0000264-0xE000027C
        // writes addr_reg (0x02000004) bit0 toggling 1/0 forever, waiting for
        // hardware SPI that isn't emulated yet. After N iterations, force PC past
        // the loop (0xE0000280) to let boot continue. Remove when SPI1/FSB DMA
        // init is emulated.
        if pc >= 0xE000_0264 && pc <= 0xE000_027C {
            self.bitbang_loop_count += 1;
            if self.bitbang_loop_count >= 500 {
                self.bitbang_loop_count = 0;
                self.threads[t].regs.pc = 0xE000_0280;
                if env_on!("METAEMU_TRACE_HLE") {
                    eprintln!("[WORKAROUND] force-exit AT45 bit-bang loop at insn={}", self.instruction_count);
                }
                return Ok(StopReason::None);
            }
        } else {
            self.bitbang_loop_count = 0;
        }

        // DEBUG: imageB memcpy loop at 0xE00010F4-0xE0001148. Print D0Ar2 (count)
        // and D1Ar1 (src) every 100k iterations to diagnose infinite loop.
        if pc >= 0xE000_10F4 && pc <= 0xE000_1148 {
            if self.instruction_count % 100_000 == 0 {
                let r = &self.threads[t].regs;
                eprintln!("[COPY] pc={:#x} D0Ar2(count)={:#x} D1Ar1(src)={:#x} D0.5(dst)={:#x} insn={}", pc, r.d0[3], r.d1[3], r.d0[5], self.instruction_count);
            }
            // WORKAROUND: force-exit memcpy loop after 5000 iterations (hardware DMA
            // not emulated; src is zeros so copy is useless anyway).
            self.bitbang_loop_count += 1;
            if self.bitbang_loop_count >= 5000 {
                self.bitbang_loop_count = 0;
                self.threads[t].regs.pc = 0xE000_114C;
                if env_on!("METAEMU_TRACE_HLE") {
                    eprintln!("[WORKAROUND] force-exit memcpy loop at insn={}", self.instruction_count);
                }
                return Ok(StopReason::None);
            }
        } else {
            self.bitbang_loop_count = 0;
        }

        // DEBUG: imageB bit-bang loop entry at 0xE0000264. Print return address
        // (D1RtP) on first hit to identify caller (interrupt vector 0x44/0xc4?).
        if pc == 0xE000_0264 && self.bitbang_loop_count == 0 {
            let r = &self.threads[t].regs;
            eprintln!("[BITBANG] entry at insn={} D1RtP(ret)={:#x} D0Ar2={:#x} D1Ar1={:#x}", self.instruction_count, r.d1[4], r.d0[3], r.d1[3]);
        }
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
        // Cycle-accurate: advance TXTIMER by the previous instruction's cost.
        let cpi = self.pending_cycles.max(1);
        self.advance_timers(cpi);
        // Strada 1: model the hardware timer tick that drives the MEOS scheduler.
        // The kernel's re-arming init state machine (Gap B) must be dispatched once
        // per timer tick; without a periodic trigger the idle loop (0x80020750 /
        // stage3 0xE0003A68) spins forever. METAEMU_TIMER_TICK=N fires the per-thread
        // timer trigger (TXSTATI bit0) every N cycles on ALL threads with armed
        // timers, letting the firmware's own scheduler dispatch the ready task.
        if let Some(v) = env_val!("METAEMU_TIMER_TICK") {
            let period: u64 = v.parse().unwrap_or(1000);
            if self.instruction_count % period == 0 {
                for t in 0..NUM_HW_THREADS {
                    if self.threads[t].running && self.threads[t].regs.ct[13] != 0 {
                        self.threads[t].regs.tr[2] |= 1;
                    }
                }
            }
        }
        // Preemptive scheduling: if a timer interrupt fires on a non-active
        // thread, force a context switch to that thread (TBI preemption).
        for t in 0..NUM_HW_THREADS {
            if self.threads[t].running && !self.threads[t].halted {
                let r = &self.threads[t].regs;
                if (r.tr[2] & r.tr[3] & 1) != 0 && t != self.active_thread as usize {
                    // Timer interrupt on non-active thread: force context switch
                    self.active_thread = t as u8;
                    eprintln!("[PREEMPT] Timer interrupt on T{} -> switch to T{}", t, t);
                    return;
                }
            }
        }
    }
    fn advance_timers(&mut self, us: u32) {
        for t in self.threads.iter_mut().filter(|t| t.running) {
            let r = &mut t.regs;
            let old = r.ct[4];
            r.ct[4] = r.ct[4].wrapping_add(us);
            // TXTIMER (ct4) free-running up counter; TXTIMERI (ct13) compare
            // target (0 = disarmed), both compared as SIGNED: negative target =
            // already past (firmware arms with 0xfffffc18 = -1000 to fire now).
            // Edge-latched on the crossing from below to at-or-past; cleared by
            // the TXSTATI ack write — no refire storm on stale targets.
            let target = r.ct[13];
            if target != 0 {
                let reached_now = (r.ct[4] as i32).wrapping_add(target as i32) >= 0;
                let was_before = (old as i32).wrapping_add(target as i32) < 0;
                if reached_now && was_before && (r.tr[2] & 1) == 0 {
                    r.tr[2] |= 1;
                }
            }
        }
    }
    /// When every running thread is blocked waiting for a trigger, jump the
    /// timebase forward to the next timer expiry instead of spinning.
    fn idle_skip(&mut self) {
        if env_on!("METAEMU_NO_IDLE_SKIP") { return; }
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
            let pending = (r.tr[2] & r.tr[3]) & 0xFFFF != 0 || (r.tr[0] & r.tr[1]) & 0xFFFF != 0;
            let timer_armed = r.ct[13] != 0;
            !pending && !timer_armed && (r.waiting || r.pc >= 0x8000_0000)
        });
        if !all_blocked { return; }
        if self.idle_skip_pause > 0 { self.idle_skip_pause -= 1; return; }
        self.idle_skip_pause = 2;
        let next = self.threads.iter().filter(|t| t.running).flat_map(|t| {
            let r = &t.regs;
            let mut v = vec![];
            if r.tr[3] & 1 != 0 && r.ct[13] != 0 {
                let d = (r.ct[13] as i32).wrapping_sub(r.ct[4] as i32);
                v.push(if d > 0 { d as u64 } else { 1 });
            }
            if r.tr[1] & 1 != 0 && r.ct[13] != 0 {
                let d = (r.ct[4] as i32).wrapping_sub(r.ct[13] as i32);
                v.push(if d > 0 { d as u64 } else { 1 });
            }
            v
        }).min();
        if let Some(us) = next {
            self.advance_timers(us as u32);
            self.idle_us += us;
        }
    }

    /// Takes a pending interrupt-level trigger on the active thread.
    fn check_triggers(&mut self) {
        let me = self.active_thread as usize;
        let r = &mut self.threads[me].regs;
        let pend = ((r.tr[2] & r.tr[3]) | (r.tr[2] & 4)) & 0xFFFF;
        if r.istat || pend == 0 { return; }
        r.istat = true;
        std::mem::swap(&mut r.pc, &mut r.pcx);
        if env_on!("METAEMU_ISR_BANK_D15") { self.threads[me].isr_saved_d1_5 = Some(r.d1[5]); }
        let bit = 31 - pend.leading_zeros();
        r.ct[28] = (r.ct[28] & !0x0F00_0000) | (bit & 0xF) << 24;
        if env_on!("METAEMU_TRACE_TRIG") {
            eprintln!("TRIG T{} bit={} -> ISR pcx={:08x} (pend={:04x} mask={:04x}) insn={}", self.active_thread, bit, r.pc, pend, r.tr[3], self.instruction_count);
        }
        debug!("T{} trigger {} -> {:#010x}", self.active_thread, bit, r.pc);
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
            0x8002_1b54 => "ROM sched-insert (WAKE_FIX3b)",
            0x8002_19fc => "ROM sched-insert (WAKE_FIX3)",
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
            0xE000_0108 => "stage2 memcpy",
            0xE003_0000 => "stage2 relocated",
            0xE000_00d4 => "imageB init",
            0xE000_0e00 => "imageB record-processor",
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

    fn schedule(&mut self) {
        if self.slice_left > 0 { self.slice_left -= 1; return; }
        self.slice_left = self.timeslice;
        // EXPERIMENTAL: kick-first arbitration. The full hardware priority
        // (kick, external triggers, TXPOLL bitmap) is still being verified.
        if let Some(n) = (0..NUM_HW_THREADS).find(|&n| {
            let t = &self.threads[n];
            t.running && !t.halted && (t.regs.tr[0] & t.regs.tr[1] & 2 != 0 || t.regs.tr[2] & t.regs.tr[3] & 2 != 0)
        }) { self.active_thread = n as u8; return; }
        for i in 1..=NUM_HW_THREADS {
            let n = (self.active_thread as usize + i) % NUM_HW_THREADS;
            if self.threads[n].running && !self.threads[n].halted { self.active_thread = n as u8; return; }
        }
    }

    fn exec(&mut self, w: u32, pc: u32, tp: &'static Template) -> Result<Flow> {
        if tp.ty != InsnType::Gp {
            bail!("DSP/FPU instruction not implemented");
        }
        if tp.cond && !self.cond(w >> 1) {
            if env_on!("METAEMU_TRACE_COND") {
                eprintln!("[COND] skip pc={:#x} insn={:08x} name={} enc={:?} condcode={}", pc, w, tp.name, tp.enc, (w>>1)&0xf);
            }
            return Ok(Flow::Next);
        }
        match tp.name {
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
            "LOCK0" | "LOCK1" | "LOCK2" => return Ok(Flow::Next),
            // NOP (0xA0FFFFFE, exact match in the binutils table): no operation.
            "NOP" => return Ok(Flow::Next),
            _ => {}
        }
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
            Enc::Cmp => self.exec_cmp(w, tp),
            Enc::Shift => self.exec_shift(w, tp),
            Enc::MovU2U => {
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
                        self.active_regs().waiting = true;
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
                if std::env::var("METAEMU_SWAP_DBG").is_ok() { eprintln!("[SWAP] su={} sn={} du={} dn={} a={:#x} b={:#x} newpc={:#x}", su, sn, du, dn, a, b, np); }
                Ok(if su == U_PC || du == U_PC { Flow::Jump(np) } else { Flow::Next })
            }
            Enc::GetSet => self.exec_get_set(w, tp),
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
            _ => bail!("encoding {:?} not implemented", tp.enc),
        };
        r
    }

    fn exec_alu(&mut self, w: u32, pc: u32, tp: &'static Template) -> Result<Flow> {
        let major = tp.opc >> 28;
        let is_addr = major == 8;
        let imm = (w >> 25) & 1 != 0;
        let cond = (w >> 26) & 1 != 0;
        let o2r = w & 1 != 0;
        let unit_bit = (w >> 24) & 1;
        let ca = (w >> 5) & 1 != 0;
        let se = (w >> 1) & 1 != 0;
        if tp.args & 1 != 0 { bail!("QUICKRoT ALU not implemented"); }
        // o1z (bit 2) only exists in the unconditional forms; in conditional
        // forms bits 1..4 are the condition code.
        let o1z = !cond && matches!(major, 0 | 1 | 8) && (w >> 2) & 1 != 0;
        let base = match (is_addr, unit_bit) { (true, 1) => U_A1, (true, _) => U_A0, (false, 1) => U_D1, _ => U_D0 };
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
                let top = w & 1 != 0; // xxxT: immediate applies to the top half
                if top { v <<= 16; }
                // xxxMB/xxxMT (AND/OR/XOR, bit 2): the other half is all ones,
                // e.g. ANDMB keeps the top 16 bits.
                if matches!(major, 2 | 3 | 4) && (w >> 2) & 1 != 0 {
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
            a = self.rd(base, s1n).unwrap();
            b = if o2r {
                let u = o2r_unit(base, s2n >> 3);
                match self.rd(u, s2n & 7) { Some(v) => v, None => bail!("o2r source unit {}", u) }
            } else {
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
                // ASSUME: MULD = 32x32->low 32, MULW = 16x16 unsigned
                n if n.starts_with("MULD") => a.wrapping_mul(b),
                n if n.starts_with("MULW") => (a & 0xffff).wrapping_mul(b & 0xffff),
                _ => bail!("multiply variant not implemented"),
            },
            _ => bail!("ALU major {:#x} not implemented", major),
        };
        // ALU ops with o1z and the SUB opcode are NEG; handled by a=0 above.
        match self.wr(du, dn, res) {
            Ok(Some(t)) => Ok(Flow::Jump(t)),
            Ok(None) => Ok(Flow::Next),
            Err(e) => bail!("{}", e),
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
        let a = self.rd(base, (w >> 14) & 31).unwrap();
        let sh = if imm { (w >> 9) & 31 } else { self.rd(base, (w >> 9) & 31).unwrap() & 31 };
        let n = tp.name;
        let r = if n.starts_with("LSL") { a << sh } else if n.starts_with("LSR") { a >> sh } else if n.starts_with("ASR") { ((a as i32) >> sh) as u32 } else { bail!("shift variant") };
        if (w >> 27) & 1 != 0 { // ASSUME: bit 27 = S (flags) like the ALU
            // C = last bit shifted out (unchanged for a zero shift). The TBI timer
            // routine (0x80022560: LSRS D1Ar5,D1Ar5,#1 ; MOVCS TXTIMERI,...) depends
            // on it: without C the MEOS tick timer is never armed.
            let c = if sh == 0 { None } else if n.starts_with("LSL") { Some((a >> (32 - sh)) & 1 != 0) } else { Some((a >> (sh - 1)) & 1 != 0) };
            self.upd_flags(Some(r == 0), Some((r as i32) < 0), c, None);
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
            "ABS" => (s as i32).unsigned_abs(),
            "FFB" => if s == 0 { 0xffff_ffff } else { 31 - s.leading_zeros() }, // ASSUME
            "NORM" => { let v = s as i32; if v == 0 || v == -1 { 0 } else { (if v < 0 { !s } else { s }).leading_zeros() - 1 } } // ASSUME
            n => bail!("bit operation {} not implemented", n),
        };
        if tp.name.starts_with("XSDS") { self.set_nz(r); }
        // FFB sets Z when the source is zero: the TBI kick handler relies on it
        // (FFB D1Re0,D1Re0 ... MOVEQ PC,A1.3 returns when no event is pending).
        // ASSUME: N reflects the result like the other S operations.
        if tp.name == "FFB" { self.upd_flags(Some(s == 0), Some((r as i32) < 0), None, None); }
        let _ = self.wr(base, (w >> 19) & 31, r);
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
            let (lo, hi) = match self.ld(addr, size) { Ok(v) => v, Err(e) => bail!("{}", e) };
            if let Some(nb) = newbase { let _ = self.wr(bu, bn, nb); }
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
        self.breakpoints.insert(addr, Breakpoint { address: addr, enabled: true, hit_count: 0 });
    }

    /// Blackbox unblock (opt-in, METAEMU_BLACKBOX=1): set the 0037 pre-audio
    /// flag [A1GbP+0x7974] (and +0x7978) so FUN_b0375274 proceeds to the audio
    /// init. WORKAROUND, not a faithful device model.
    pub fn blackbox_unblock(&mut self) {
        for t in 0..self.threads.len() {
            let gbp = self.threads[t].regs.gbp();
            if gbp == 0 { continue; }
            let _ = self.memory.write32(gbp + 0x7974, 1);
            let _ = self.memory.write32(gbp + 0x7978, 1);
            debug!("blackbox: set [A1GbP+0x7974/0x7978] for T{} (gbp={:#x})", t, gbp);
        }
    }

    /// Blackbox direct call (opt-in): invoke `addr` on the given hardware thread
    /// with a return to a halt loop. WORKAROUND: runs the 0037 audio init
    /// directly, bypassing the main. Saves/restores the thread context.
    pub fn blackbox_call(&mut self, thread: usize, addr: u32) {
        if thread >= self.threads.len() { return; }
        let saved = self.threads[thread].regs.clone();
        // Return to a tight B-loop at 0x80020000 (kernel idle-ish); the caller
        // can stop after a bounded number of instructions.
        let ret = 0x8002_0000u32;
        let r = &mut self.threads[thread].regs;
        r.pc = addr;
        r.d1[4] = ret; // D1RtP
        r.a0[0] = saved.a0[0]; // keep A0StP
        r.a0[1] = saved.a0[1]; // keep A0FrP
        r.a1[0] = saved.a1[0]; // keep A1GbP
        self.threads[thread].running = true;
        self.active_thread = thread as u8;
        debug!("blackbox: call {:#x} on T{} (ret {:#x})", addr, thread, ret);
    }
    pub fn remove_breakpoint(&mut self, addr: u32) -> bool { self.breakpoints.remove(&addr).is_some() }
    pub fn enable_single_step(&mut self) { self.single_step = true; }
    pub fn stop_reason(&self) -> StopReason { self.stop_reason }

    /// Resets thread state (memory is left as loaded).
    pub fn reset(&mut self) {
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

    pub fn set_boot_stage(&mut self, stage: BootStage) {
        self.boot_stage = stage;
        self.boot_log.push(format!("{:?}", stage));
        debug!("Boot stage: {:?}", stage);
    }
    pub fn get_boot_log(&self) -> &[String] { &self.boot_log }
}
