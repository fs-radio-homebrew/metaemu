//! FSB Class-20 and Class-43 ports (DSP ↔ MMI message engine).
//!
//! The FS1230/Chorus 3 has two FSB ports exposed as device classes:
//!   Class 20 @ 0x02017000 (IRQ 33/37) - firmware ISR at 0xB009A8D8
//!   Class 43 @ 0x02019000 (IRQ 34/38) - firmware ISR at 0xB009B338
//!
//! These are "class-20/43 ports" of the system bus (class 24 @ 0x02000000)
//! and provide the physical transport for FSB messages between the MMI core
//! and the DSP/MCP. The wire protocol uses message type codes 0x00..0x26
//! (DATA) and 0x80..0x89 (CMD) as defined in fsb.rs.
//!
//! The hardware channel engine at 0x02001000 (FsbEngine) moves data between
//! memory and these ports. Each port has a register interface similar to the
//! channel engine (DATA, CTRL, CFG, STATUS, AUX).
//!
//! References:
//!   - sdk/frontier-silicon/fs1230/fsb/include/fsb.h
//!   - Firmware RX ISRs: 0xB009A8D8 (class 20), 0xB009B338 (class 43)

use crate::peripherals::{Peripheral, SystemIrqController};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

pub const FSB_PORT20_BASE: u32 = 0x0201_7000;
pub const FSB_PORT43_BASE: u32 = 0x0201_9000;
pub const FSB_PORT_IRQ20: u32 = 37; // HW line 37 -> logical 33
pub const FSB_PORT_IRQ43: u32 = 38; // HW line 38 -> logical 34

// Register offsets (same stride as channel engine: 0x20 per channel, but
// these ports appear to have a single channel interface)
const PORT_DATA: usize = 0x00;
const PORT_CTRL: usize = 0x04;
const PORT_CFG:  usize = 0x08;
const PORT_STAT: usize = 0x0C;
const PORT_AUX:  usize = 0x10;

// CTRL bits
const CTRL_READY:  u32 = 0x0001_0000;
const CTRL_RESET:  u32 = 0x0008_0000;
const CTRL_CONT:   u32 = 0x4000_0000;
const CTRL_ENABLE: u32 = 0x8000_0000;

// STATUS bits
const STAT_RX:      u32 = 0x0002_0000;
const STAT_100000:  u32 = 0x0010_0000;
const STAT_200000:  u32 = 0x0020_0000;
const STAT_MASK:    u32 = 0x0032_0000;
const STAT_ERROR:   u32 = 0x0000_0032;

// FSB wire type codes
const FSB_TYPE_INVALID:          u8 = 0x00;
const FSB_TYPE_CMD_EOC:          u8 = 0x80;
const FSB_TYPE_CMD_DABPHY_RESTART: u8 = 0x81;
const FSB_TYPE_CMD_FLUSH:        u8 = 0x82;
const FSB_TYPE_CMD_DRAIN:        u8 = 0x83;
const FSB_TYPE_CMD_END:          u8 = 0x84;
const FSB_TYPE_CMD_MSG:          u8 = 0x85;
const FSB_TYPE_CMD_STREAM_PARAMS: u8 = 0x86;
const FSB_TYPE_CMD_FLUSH_AU:     u8 = 0x87;
const FSB_TYPE_CMD_DISCONTINUITY: u8 = 0x88;
const FSB_TYPE_CMD_CLOSED:       u8 = 0x89;

/// FSB message header layout (decoded from firmware at +0x14 data, +0x23 stream,
/// +0x24 len, +0x26 type)
#[repr(C)]
#[derive(Default, Clone, Copy, Debug)]
pub struct FsbMsgHdr {
    _pad0: [u8; 0x14],
    pub data: u32,        // +0x14 payload pointer
    _f1c: u32,
    _f20: u16,
    pub stream: u8,       // +0x23 stream / sequence id
    pub len: u16,         // +0x24 payload length in bytes
    pub typ: u8,          // +0x26 wire type
    pub refcnt: u8,       // +0x28
    _f2a: u8,
}

/// FSB port state
#[derive(Default, Clone)]
struct PortState {
    ctrl: u32,
    cfg: u32,
    status: u32,
    aux: u32,
    rx_fifo: VecDeque<FsbMsgHdr>,
    tx_fifo: VecDeque<FsbMsgHdr>,
}

impl PortState {
    fn new() -> Self {
        Self {
            ctrl: CTRL_READY,
            cfg: 0,
            status: 0,
            aux: 0,
            rx_fifo: VecDeque::new(),
            tx_fifo: VecDeque::new(),
        }
    }
}

/// FSB Class-20/43 port peripheral
pub struct FsbPort {
    base: u32,
    name: &'static str,
    irq: Arc<Mutex<SystemIrqController>>,
    irq_num: u32,
    state: PortState,
    trace: bool,
    /// Callback for when a message is received (set by firmware via device table)
    rx_callback: u32,
    rx_thread: u8,
}

impl FsbPort {
    pub fn new(base: u32, name: &'static str, irq: Arc<Mutex<SystemIrqController>>, irq_num: u32) -> Self {
        Self {
            base, name, irq, irq_num,
            state: PortState::new(),
            trace: std::env::var_os("METAEMU_TRACE_FSB_PORT").is_some(),
            rx_callback: 0,
            rx_thread: 0,
        }
    }

    fn update_irq(&self) {
        let active = (self.state.ctrl & CTRL_ENABLE != 0) &&
                     (self.state.status & STAT_RX != 0 || self.state.status & STAT_ERROR != 0);
        self.irq.lock().unwrap().set_level(self.irq_num, active);
    }

    /// Called by the FSB engine / channel DMA to deliver a message to this port
    pub fn rx_message(&mut self, msg: FsbMsgHdr) {
        self.state.rx_fifo.push_back(msg);
        self.state.status |= STAT_RX;
        self.update_irq();
    }

    /// Called by firmware to transmit a message (host -> DSP)
    pub fn tx_message(&mut self, msg: FsbMsgHdr) {
        self.state.tx_fifo.push_back(msg);
        // In real hardware this would trigger DMA/engine to move it
        // For emulation we just queue it
    }

    /// Deliver pending RX messages to the firmware callback
    pub fn deliver_rx(&mut self, cpu: &mut crate::MetaCpu) -> anyhow::Result<()> {
        if self.state.rx_fifo.is_empty() || self.rx_callback < 0x8000_0000 || cpu.pinned.is_some() {
            return Ok(());
        }
        let t = self.rx_thread as usize;
        // Deliver one message per call (firmware ISR processes one)
        if let Some(msg) = self.state.rx_fifo.pop_front() {
            // Pass message pointer via callback
            let msg_ptr = self.base + 0x100; // dummy address for now
            cpu.guest_call(t, self.rx_callback, [msg_ptr, 0, 0, 0, 0])?;
            if self.state.rx_fifo.is_empty() {
                self.state.status &= !STAT_RX;
            }
        }
        self.update_irq();
        Ok(())
    }

    fn read_reg(&mut self, off: usize) -> u32 {
        match off {
            PORT_DATA => {
                // Read next RX message header pointer (or data word)
                if let Some(msg) = self.state.rx_fifo.front() {
                    msg.data
                } else { 0 }
            }
            PORT_CTRL => self.state.ctrl,
            PORT_CFG  => self.state.cfg,
            PORT_STAT => self.state.status,
            PORT_AUX  => self.state.aux,
            _ => 0,
        }
    }

    fn write_reg(&mut self, off: usize, val: u32) {
        match off {
            PORT_DATA => {
                // TX data write - firmware writes message header/data
                // For now, just log
                if self.trace { eprintln!("[FSB {}] TX data <- {:#x}", self.name, val); }
            }
            PORT_CTRL => {
                let was_enabled = self.state.ctrl & CTRL_ENABLE != 0;
                self.state.ctrl = val;
                if !was_enabled && (val & CTRL_ENABLE) != 0 {
                    // Port enabled
                    if self.trace { eprintln!("[FSB {}] ENABLED", self.name); }
                }
                if val & CTRL_RESET != 0 {
                    self.state.rx_fifo.clear();
                    self.state.tx_fifo.clear();
                    self.state.status = 0;
                    if self.trace { eprintln!("[FSB {}] RESET", self.name); }
                }
            }
            PORT_CFG => { self.state.cfg = val; }
            PORT_STAT => {
                // Write-1-to-clear for status bits
                self.state.status &= !val;
            }
            PORT_AUX => { self.state.aux = val; }
            _ => {}
        }
        self.update_irq();
    }
}

impl Peripheral for FsbPort {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let off = (addr - self.base) as usize;
        let v = self.read_reg(off);
        if self.trace { eprintln!("[FSB {}] R +{:#04x} -> {:#x}", self.name, off, v); }
        Ok(v)
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let off = (addr - self.base) as usize;
        if self.trace { eprintln!("[FSB {}] W +{:#04x} <- {:#x}", self.name, off, val); }
        self.write_reg(off, val);
        Ok(())
    }

    fn name(&self) -> &str { self.name }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 } // 256 bytes per port
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn irq_line(&mut self, _irq: u32) { self.update_irq(); }
}

/// Convenience: FSB wire type names (matches fsb_type_name in fsb.rs)
pub fn fsb_port_type_name(wire: u8) -> &'static str {
    match wire {
        0x00..=0x26 => "DATA",
        0x80 => "CMD_EOC",
        0x81 => "CMD_DABPHY_RESTART",
        0x82 => "CMD_FLUSH",
        0x83 => "CMD_DRAIN",
        0x84 => "CMD_END",
        0x85 => "CMD_MSG",
        0x86 => "CMD_STREAM_PARAMS",
        0x87 => "CMD_FLUSH_AU",
        0x88 => "CMD_DISCONTINUITY",
        0x89 => "CMD_CLOSED",
        _ => "UNKNOWN",
    }
}