//! 128-source system interrupt controller managing pending, level-triggered, enabled, and routed IRQs.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use std::collections::HashMap;
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct SystemIrqController {
    /// Pending external triggers: IRQ n is bit n (128 sources).
    pending: u128,
    /// Level source state, indexed by IRQ number.
    level: u128,
    level_sense: u128,
    enabled: u128,
    /// HWVECnEXT: trigger vector (low 4 bits) and target thread (bits 31:16).
    vector: Vec<u32>,
    meta_status: [u32; 4],
    /// 0x0482_0004: global IRQ enable (RAM-backed).
    global_enable: u32,
    /// RAM backing for unmodelled registers in the IRQ window.
    scratch: std::collections::HashMap<u32, u32>,
    /// Lock-free summary for the CPU hot path (see `IRQ_ST_*`), refreshed on
    /// every state change so the CPU only takes the mutex when needed.
    status: Arc<std::sync::atomic::AtomicU8>,
    /// Shared audio output bus (connected to host SDL audio)
    audio: Option<Arc<crate::audio::AudioBus>>,
}

/// Some enabled IRQ is active (pending or asserted level-sensitive).
pub const IRQ_ST_ACTIVE: u8 = 1;
/// IRQ 33 is enabled and routed (self-test precondition).
pub const IRQ_ST_SELFTEST: u8 = 2;

impl SystemIrqController {
    pub fn new() -> Self {
        Self { vector: vec![0; 128], ..Default::default() }
    }

    /// Get the shared audio output bus (if set)
    pub fn audio(&self) -> Option<Arc<crate::audio::AudioBus>> {
        self.audio.clone()
    }

    /// Set the shared audio output bus
    pub fn set_audio(&mut self, audio: Arc<crate::audio::AudioBus>) {
        self.audio = Some(audio);
    }

    /// Shared handle to the lock-free status summary.
    pub fn status_handle(&self) -> Arc<std::sync::atomic::AtomicU8> { self.status.clone() }
    fn sync(&self) {
        let mut st = 0;
        if (self.pending | (self.level & self.level_sense)) & self.enabled != 0 { st |= IRQ_ST_ACTIVE; }
        if self.selftest_ready() { st |= IRQ_ST_SELFTEST; }
        self.status.store(st, std::sync::atomic::Ordering::Release);
    }

    /// Assert an external IRQ from a device. `level` holds the source active
    /// until `set_level(irq, false)`; edge sources pulse it.
    pub fn trigger(&mut self, irq: u32) { self.set_level(irq, true); }
    /// Pulse an IRQ line: deassert then assert, so edge-sensitive sources
    /// re-latch their pending bit even if the line was left asserted.
    pub fn pulse(&mut self, irq: u32) { self.set_level(irq, false); self.set_level(irq, true); }
    pub fn is_enabled(&self, irq: u32) -> bool { irq < 128 && self.enabled & (1u128 << irq) != 0 }
    pub fn set_level(&mut self, irq: u32, active: bool) {
        if irq >= 128 { return; }
        // Edge-sensitive sources latch a pending bit (cleared by the W1C to
        // HWSTATEXT); level-sensitive ones (HWLEVELEXT bit set) follow the
        // device line and are not latched - the firmware does not clear them.
        if active && self.level_sense & (1u128 << irq) == 0 && !self.level & (1u128 << irq) != 0 {
            self.pending |= 1u128 << irq;
        }
        self.level = (self.level & !(1u128 << irq)) | ((active as u128) << irq);
        self.sync();
    }
    fn bank_mask(&self, bank: usize) -> u32 {
        let lo = (bank * 32) as u128;
        ((self.pending | self.level) >> lo) as u32
    }
    fn set_bank(&mut self, bank: usize, v: u32, is_pending: bool) {
        let lo = (bank * 32) as u128;
        let mask = (v as u128) << lo;
        if is_pending { self.pending &= !mask; } // write-1-to-clear
        else { self.level = (self.level & !mask) | mask; }
        self.sync();
    }

    /// Enabled lines that are active now: (irq, latched pending, level asserted,
    /// level-sensitive, target trigger). For diagnostics (UI key P).
    pub fn active_lines(&self) -> Vec<(u32, bool, bool, bool, u32)> {
        let m = (self.pending | self.level) & self.enabled;
        (0..128u32).filter(|i| m >> i & 1 != 0).map(|i| (i, self.pending >> i & 1 != 0,
            self.level >> i & 1 != 0, self.level_sense >> i & 1 != 0, self.vector[i as usize] & 0xF)).collect()
    }

    pub fn selftest_ready(&self) -> bool {
        self.enabled & (1u128 << 33) != 0 && self.vector[33] & 0xF != 0
    }
    /// IRQ number for a HWVECnEXT address (banked: +0x1000 per 32 IRQs).
    fn vec_irq(addr: u32) -> Option<usize> {
        if !(0x0482_0700..0x0482_3800).contains(&addr) { return None; }
        let off = addr - 0x0482_0700;
        let (bank, within) = (off / 0x1000, off % 0x1000);
        (within < 0x100 && within % 8 == 0).then(|| (bank * 32 + within / 8) as usize)
    }
    /// Deliver enabled, pending triggers to their META threads.
    pub fn deliver(&self, threads: &mut [crate::ThreadContext]) -> usize {
        let mut delivered = 0;
        // Called every instruction: only visit enabled, active IRQ bits.
        let mut mask = (self.pending | (self.level & self.level_sense)) & self.enabled;
        while mask != 0 {
            let irq = mask.trailing_zeros();
            mask &= mask - 1;
            let trig = self.vector[irq as usize] & 0xF;
            if sysirq_trace() {
                eprintln!("[SYSIRQ] deliver IRQ {} (level={} pending={} trig={} routed={})", irq,
                    (self.level >> irq) & 1 != 0, (self.pending >> irq) & 1 != 0, trig,
                    (self.vector[irq as usize] & 0xF), );
            }
            if !(4..8).contains(&trig) { continue; }
            let thread = (trig - 4) as usize;
            if thread >= threads.len() { continue; }
            // NOTE: do not skip parked (scheduler-blocked) threads. On HW the
            // HWVEC trigger interrupts the target thread's context wherever
            // it is (the MEOS idle/ISR context runs even while the thread is
            // parked on a semaphore); dropping the trigger here meant the
            // class-20 FSB RX ISR (IRQ37 -> trig4/thread0) never ran while
            // thread0 was parked, deadlocking MP3 decode (no MCP return
            // message was ever consumed). Latch the TXSTATI bit regardless;
            // the thread takes the interrupt when next scheduled.
            if sysirq_trace() && !threads[thread].running {
                eprintln!("[SYSIRQ]   -> to trigger {} on PARKED thread {}", trig, thread);
            }
            if sysirq_trace() {
                eprintln!("[SYSIRQ]   -> to trigger {} on thread {}", trig, thread);
            }
            // External triggers are interrupt-level triggers (TXSTATI).
            threads[thread].regs.tr[2] |= 1u32 << trig;
            delivered += 1;
        }
        delivered
    }
}

impl Peripheral for SystemIrqController {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let v = match addr {
            0x0482_0000 => self.meta_status.iter().enumerate().fold(0, |v, (i, &s)| v | s << (i * 4)),
            0x0482_0004 => self.global_enable,
            0x0482_0010..=0x0482_0028 => self.bank_mask(((addr - 0x0482_0010) / 8) as usize),
            0x0482_0030..=0x0482_0048 => (self.level_sense >> (((addr - 0x0482_0030) / 8) * 32)) as u32,
            0x0482_0050..=0x0482_0068 => (self.enabled >> (((addr - 0x0482_0050) / 8) * 32)) as u32,
            a if Self::vec_irq(a).is_some() => self.vector[Self::vec_irq(a).unwrap()],
            a => *self.scratch.entry(a).or_insert(0),
        };
        trace!("system IRQ read [{:#x}] -> {:#x}", addr, v);
        Ok(v)
    }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        match addr {
            0x0482_0000 => {
                for t in 0..4 { self.meta_status[t] = (self.meta_status[t] & !(0xF << (t * 4))) | ((val >> (t * 4)) & 0xF); }
            }
            0x0482_0004 => { self.global_enable = val; }
            0x0482_0010..=0x0482_0028 => self.set_bank(((addr - 0x0482_0010) / 8) as usize, val, true),
            0x0482_0030..=0x0482_0048 => {
                let bank = ((addr - 0x0482_0030) / 8) as usize;
                self.level_sense = (self.level_sense & !(0xFFFFFFFFu128 << (bank * 32))) | ((val as u128) << (bank * 32));
                self.enabled = (self.enabled & !(0xFFFFFFFFu128 << (bank * 32))) | ((val as u128) << (bank * 32));
                if sysirq_trace() { eprintln!("[SYSIRQ] bank{} lvl/en <- {:#010x} (en {:#034x})", bank, val, self.enabled); }
            }
            0x0482_0050..=0x0482_0068 => {
                let bank = ((addr - 0x0482_0050) / 8) as usize;
                self.enabled = (self.enabled & !(0xFFFFFFFFu128 << (bank * 32))) | ((val as u128) << (bank * 32));
                if sysirq_trace() { eprintln!("[SYSIRQ] bank{} en <- {:#010x} (en {:#034x})", bank, val, self.enabled); }
            }
            a if Self::vec_irq(a).is_some() => {
                let irq = Self::vec_irq(a).unwrap();
                self.vector[irq] = val;
                if sysirq_trace() { eprintln!("[SYSIRQ] IRQ {} routed to trig {} (thr {})", irq, val & 0xF, (val & 0xF).wrapping_sub(4)); }
                debug!("IRQ {} routed to trigger {} (thread {})", irq, val & 0xF, (val & 0xF).wrapping_sub(4));
            }
            a => { self.scratch.insert(a, val); }
        }
        self.sync();
        Ok(())
    }
    fn name(&self) -> &str { "System interrupt controller" }
    fn irq_controller(&self) -> Option<Arc<Mutex<crate::peripherals::SystemIrqController>>> { None }
    fn base_addr(&self) -> u32 { 0x0482_0000 }
    fn size(&self) -> u32 { 0x3800 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}

/// `METAEMU_TRACE_SYSIRQ=1`: log IRQ enable / route writes and deliveries.
fn sysirq_trace() -> bool {
    static T: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *T.get_or_init(|| crate::env_flag!("METAEMU_TRACE_SYSIRQ"))
}
