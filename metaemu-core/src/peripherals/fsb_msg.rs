//! FSB message framing helper and shared-engine wrapper exposing FSB bus access to the peripheral bus.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral, fsb_type_name, FsbEngine};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

pub struct FsbMsg {
    pub wire_type: u8,
    pub stream: u8,
    pub len: u16,
    pub payload: [u8; 12],
}

impl FsbMsg {
    pub fn name(&self) -> &'static str { fsb_type_name(self.wire_type) }
    /// Decode one message from its header word plus three payload words.
    pub fn decode(hdr: u32, w1: u32, w2: u32, w3: u32) -> Self {
        let len = ((hdr >> 16) & 0xFFFF) as u16;
        let mut payload = [0u8; 12];
        payload[0..4].copy_from_slice(&w1.to_le_bytes());
        payload[4..8].copy_from_slice(&w2.to_le_bytes());
        payload[8..12].copy_from_slice(&w3.to_le_bytes());
        Self { wire_type: (hdr & 0xFF) as u8, stream: ((hdr >> 8) & 0xFF) as u8, len, payload }
    }
}

/// MMIO mapping of the FSB engine at 0x02001000; forwards to the shared engine.
struct FsbShare(Arc<Mutex<FsbEngine>>);
impl Peripheral for FsbShare {
    fn read32(&mut self, a: u32) -> Result<u32, String> { self.0.lock().unwrap().read32(a) }
    fn write32(&mut self, a: u32, v: u32) -> Result<(), String> { self.0.lock().unwrap().write32(a, v) }
    fn name(&self) -> &str { "FSB channel engine" }
    fn base_addr(&self) -> u32 { 0x0200_1000 }
    fn size(&self) -> u32 { 0x200 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn fsb(&self) -> Option<Arc<Mutex<FsbEngine>>> { Some(self.0.clone()) }
    fn take_dma(&mut self) -> Option<DmaJob> { self.0.lock().unwrap().pending_dma() }
    fn dma_exchange(&mut self, job: &DmaJob, tx: &[u8]) -> Vec<u8> { self.0.lock().unwrap().spi_exchange(job, tx) }
    fn dma_complete(&mut self, job: &DmaJob) {
        let mut e = self.0.lock().unwrap();
        let c = &mut e.chans[job.ch as usize];
        c.ctrl_raw &= !0x1_0000;
        c.dma_done = true;
    }
}
