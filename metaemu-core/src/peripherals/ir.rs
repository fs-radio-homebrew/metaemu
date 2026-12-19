//! Infrared (remote-control) receiver peripheral — minimal LLE stub.
//!
//! The DigitRadio 580 / FS2026-5 family typically reads an IR demodulator
//! through a memory window or a GPIO pin sampled by the keypad/IR decoder.
//! No dedicated IR driver was found in the SDK, so for now the peripheral is
//! a *silent* model: every read returns `0` (no key available, no error),
//! every write is accepted and discarded, and polling never produces an
//! MMIO error. This keeps the boot chain and any FW that polls the IR window
//! from stalling while the real protocol (NEC / RC5 / pulse train) stays
//! unimplemented (see TODO "emulate dab fm / IR").

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use std::sync::{Arc, Mutex};

/// Window base of the IR receiver window. Chosen outside every die/MMIO
/// block currently mapped so `check_conflicts()` never complains.
pub const IR_BASE: u32 = 0x0484_0000;

pub struct IrRemote {
    base: u32,
}

impl IrRemote {
    pub fn new(base: u32) -> Self { Self { base } }
}

impl Peripheral for IrRemote {
    fn read32(&mut self, _addr: u32) -> Result<u32, String> {
        // No IR key pending / demodulator not modelled: read as idle (0).
        // Never an error, so polling the IR window is always safe.
        if trace_mmio() {
            // value logged only when tracing is on; reading 0 is the
            // "no key" state.
        }
        Ok(0)
    }

    fn write32(&mut self, _addr: u32, _val: u32) -> Result<(), String> {
        // Nothing to program yet: discard silently.
        Ok(())
    }

    fn name(&self) -> &str { "IR remote receiver (stub)" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x1000 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}
