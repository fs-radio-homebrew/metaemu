//! CD-drive MCU on the 0286 UART0 link (19200 baud, TechniSat framing),
//! reached through the ROM UART API slots 0x2F8 (open) / 0x2FC (write).
//!
//! Protocol (sdk/docs/INPUT_SEARCH.md, firmware 0xB0434600..0xB0435300):
//! * frames in both directions: `FF FF 55 cmd len data[len]`;
//! * host -> MCU cmd 0x03 = 16-bit value with retry, acknowledged by an
//!   MCU -> host cmd 0x12 frame (clears the host's ack-pending flag);
//! * MCU -> host cmd 0x02 = 2-byte event `<code><value>` (0x80 track,
//!   0x81/0x82 time, 0x90..0x95 status bytes, 0xA2..0xDD parameters).
//!
//! The model acknowledges every cmd-3 frame and answers the first one with
//! an initial status set (`METAEMU_CDMCU_STATUS=code:val,...` overrides,
//! hex). RX bytes are handed to the receive callback registered at open
//! (cfg+4, `rx_put(byte)`; cfg+16 = baud), a few at a time from the step loop.
//! `METAEMU_TRACE_UART=1` logs TX/RX frames.

use super::MetaCpu;
use std::collections::VecDeque;

#[derive(Default, Clone)]
pub struct CdMcu {
    rx_cb: u32,
    rx_thread: u8,
    tx: Vec<u8>,
    rxq: VecDeque<u8>,
    status_sent: bool,
}

fn frame(cmd: u8, data: &[u8]) -> Vec<u8> {
    let mut f = vec![0xFF, 0xFF, 0x55, cmd, data.len() as u8];
    f.extend_from_slice(data);
    f
}

impl MetaCpu {
    pub(super) fn cdmcu_open(&mut self, t: usize, cfg: u32) {
        self.cdmcu.rx_cb = self.memory.read32(cfg.wrapping_add(4)).unwrap_or(0);
        self.cdmcu.rx_thread = t as u8;
        self.cdmcu.tx.clear();
        if env_on!("METAEMU_TRACE_UART") { eprintln!("[CDMCU] open cfg {:08x} rx_cb {:08x} baud {} (T{})", cfg, self.cdmcu.rx_cb, self.memory.read32(cfg + 16).unwrap_or(0), t); }
    }

    pub(super) fn cdmcu_write(&mut self, buf: u32, len: u32) {
        for i in 0..len.min(512) {
            let b = self.memory.read8(buf.wrapping_add(i)).unwrap_or(0);
            self.cdmcu.tx.push(b);
        }
        // Parse complete frames: FF.. 55 cmd len data.
        loop {
            let tx = &mut self.cdmcu.tx;
            let Some(p) = tx.iter().position(|&b| b == 0x55) else {
                if tx.len() > 8 && tx.iter().all(|&b| b == 0xFF) { tx.clear(); }
                break;
            };
            if tx.len() < p + 3 { break; }
            let (cmd, n) = (tx[p + 1], tx[p + 2] as usize);
            if tx.len() < p + 3 + n { break; }
            let data: Vec<u8> = tx[p + 3..p + 3 + n].to_vec();
            tx.drain(..p + 3 + n);
            self.cdmcu_frame(cmd, &data);
        }
    }

    fn cdmcu_frame(&mut self, cmd: u8, data: &[u8]) {
        if env_on!("METAEMU_TRACE_UART") { eprintln!("[CDMCU] rx<-host cmd {:02x} data {:02x?} insn={}", cmd, data, self.instruction_count); }
        let mut out = Vec::new();
        if cmd == 0x03 {
            out.extend(frame(0x12, &[0x00]));
            if !self.cdmcu.status_sent {
                self.cdmcu.status_sent = true;
                let spec = env_val!("METAEMU_CDMCU_STATUS").cloned().unwrap_or_default();
                for e in spec.split(',').filter(|e| !e.is_empty()) {
                    let mut it = e.split(':');
                    let (Some(c), Some(v)) = (it.next(), it.next()) else { continue };
                    let (Ok(c), Ok(v)) = (u8::from_str_radix(c, 16), u8::from_str_radix(v, 16)) else { continue };
                    out.extend(frame(0x02, &[c, v]));
                }
            }
        }
        if env_on!("METAEMU_TRACE_UART") && !out.is_empty() { eprintln!("[CDMCU] host<-tx {:02x?}", out); }
        self.cdmcu.rxq.extend(out);
    }

    /// Deliver pending RX bytes (called from the step loop).
    pub(super) fn cdmcu_poll(&mut self) -> anyhow::Result<()> {
        if self.cdmcu.rxq.is_empty() || self.cdmcu.rx_cb < 0x8000_0000 || self.pinned.is_some() { return Ok(()); }
        let t = self.cdmcu.rx_thread as usize;
        for _ in 0..8 {
            let Some(b) = self.cdmcu.rxq.pop_front() else { break };
            self.guest_call(t, self.cdmcu.rx_cb, [b as u32, 0, 0, 0, 0])?;
        }
        Ok(())
    }
}
