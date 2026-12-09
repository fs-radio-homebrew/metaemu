//! Front-panel / CD MCU serial link (UART0 @ 0x02043100, 19200 baud).
//!
//! The DigitRadio 580 (0286) talks to a separate MCU over UART0 (device class 12
//! @ 0x02043100), RX IRQ 13. The link is opened at 19200 baud by the firmware
//! at 0xB0435184 (clock word 0x011C1745, flags |3 &~0x1C, RX byte callback =
//! rx_put 0xB04346BC, TX-done callback 0xB0434648).
//!
//! Protocol (firmware 0xB0434600..0xB0435300):
//!   Host -> MCU: FF FF 55 <cmd> <len> <data[len]>
//!   MCU  -> Host: same framing
//!
//! Commands:
//!   cmd 0x02 (MCU->host): event, 2 bytes = u16 big-endian (code<<8 | value).
//!       Queued in 10-slot event queue, handled by fpmcu_event (0xB0434D28).
//!       Events: 0x80 track, 0x81/0x82 time high/low, 0x83/0x84 v83/v84,
//!       0x85/0x86 w85 high/low (sets changed=5), 0x90..0x93 status A..D,
//!       0x95 status E, 0xA2..0xDD parameters.
//!   cmd 0x03 (host->MCU): 16-bit value (big-endian), with retry (0x1E times).
//!       Acked by MCU->host cmd 0x12 (clears retry flag).
//!   cmd 0x12 (MCU->host): ACK for cmd 3.
//!
//! The model acknowledges every cmd-3 and can emit initial status frames
//! configured via `METAEMU_CDMCU_STATUS=code:val,...` (hex).

use crate::peripherals::{Peripheral, SystemIrqController};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

pub const FPMCU_BASE: u32 = 0x0204_3100;
pub const FPMCU_IRQ: u32 = 17; // HW line = logical IRQ 13 + 4

// UART0 register offsets (Frontier Silicon UART class 12)
const RBR: usize = 0x00; // Receiver Buffer Register (read)
const THR: usize = 0x00; // Transmitter Holding Register (write)
const IER: usize = 0x04; // Interrupt Enable Register
const IIR: usize = 0x08; // Interrupt Identification Register (read)
const FCR: usize = 0x08; // FIFO Control Register (write)
const LCR: usize = 0x0C; // Line Control Register
const MCR: usize = 0x10; // Modem Control Register
const LSR: usize = 0x14; // Line Status Register
const MSR: usize = 0x18; // Modem Status Register
const SCR: usize = 0x1C; // Scratch Register
const _DLL: usize = 0x00; // Divisor Latch Low (when LCR[7]=1)
const _DLM: usize = 0x04; // Divisor Latch High (when LCR[7]=1)

const _FPMCU_BAUD: u32 = 19200;
const FPMCU_SYNC0: u8 = 0xFF;
const FPMCU_SYNC1: u8 = 0xFF;
const FPMCU_SYNC2: u8 = 0x55;

/// Frame parser state for MCU -> host direction
#[derive(Clone, Copy)]
struct RxParser {
    state: u8,
    cmd: u8,
    len: u8,
    idx: u8,
    buf: [u8; 0xFA],
    event_queue: [u16; 10],
    evq_head: u8,
    evq_tail: u8,
}

impl Default for RxParser {
    fn default() -> Self {
        Self {
            state: 0,
            cmd: 0,
            len: 0,
            idx: 0,
            buf: [0; 0xFA],
            event_queue: [0; 10],
            evq_head: 0,
            evq_tail: 0,
        }
    }
}

impl RxParser {
    fn push_event(&mut self, ev: u16) {
        let nxt = (self.evq_tail + 1) % 10;
        if nxt != self.evq_head {
            self.event_queue[self.evq_tail as usize] = ev;
            self.evq_tail = nxt;
        }
    }
    fn pop_event(&mut self) -> Option<u16> {
        if self.evq_head == self.evq_tail { return None; }
        let ev = self.event_queue[self.evq_head as usize];
        self.evq_head = (self.evq_head + 1) % 10;
        Some(ev)
    }
}

/// CD MCU state as kept by firmware (0xB067C87A..)
#[derive(Clone)]
pub struct FpmcuCdState {
    pub track: u8,          // code 0x80
    pub time: u16,          // codes 0x81 (high) / 0x82 (low)
    pub v83: u16,           // code 0x83
    pub v84: u16,           // code 0x84
    pub w85: u16,           // codes 0x85 (high) / 0x86 (low)
    pub status: [u8; 4],    // codes 0x90..0x93
    pub status_e: u8,       // code 0x95
    pub changed: u8,        // set to 5 when w85 changes
    pub params: [u8; 36],   // codes 0xA2..0xDD
}

impl Default for FpmcuCdState {
    fn default() -> Self {
        Self { track: 1, time: 0, v83: 0, v84: 0, w85: 0,
               status: [0; 4], status_e: 0, changed: 0, params: [0; 36] }
    }
}

pub struct Fpmcu {
    base: u32,
    regs: [u32; 0x40],
    irq: Arc<Mutex<SystemIrqController>>,
    irq_num: u32,
    trace: bool,

    // UART state
    dlm: u8,
    dll: u8,
    lcr: u8,
    fcr: u8,
    mcr: u8,
    lsr: u8,
    ier: u8,
    rx_fifo: VecDeque<u8>,
    tx_fifo: VecDeque<u8>,

    // CD MCU protocol state
    parser: RxParser,
    pending_u16: u16,
    pending_u16_retry: u8,
    u16_pending: bool,
    cd_state: FpmcuCdState,
    variant: u8, // 0xB067CBC1: selects parameter mapping
    status_sent: bool,
    rx_callback: u32,      // ROM UART rx_byte callback (cfg+4)
    rx_thread: u8,         // thread that runs the RX callback
    #[allow(dead_code)]
    tx_frame_buffer: Vec<u8>, // accumulated TX bytes from host
}

impl Fpmcu {
    #[allow(dead_code)]
    pub fn new(base: u32, irq: Arc<Mutex<SystemIrqController>>, irq_num: u32) -> Self {
        Self {
            base, regs: [0; 0x40], irq, irq_num,
            trace: std::env::var_os("METAEMU_TRACE_FPMCU").is_some(),
            dlm: 0, dll: 0, lcr: 0, fcr: 0, mcr: 0,
            lsr: 0x60, // THRE=1, TEMT=1 (empty)
            ier: 0,
            rx_fifo: VecDeque::new(),
            tx_fifo: VecDeque::new(),
            parser: RxParser::default(),
            pending_u16: 0,
            pending_u16_retry: 0,
            u16_pending: false,
            cd_state: FpmcuCdState::default(),
            variant: 1, // default variant (fw falls through with 0)
            status_sent: false,
            rx_callback: 0,
            rx_thread: 0,
            tx_frame_buffer: Vec::new(),
        }
    }

    fn update_irq(&self) {
        let active = (self.ier & 0x01 != 0 && !self.rx_fifo.is_empty()) ||
                     (self.ier & 0x02 != 0 && self.tx_fifo.is_empty()) ||
                     (self.ier & 0x04 != 0 && (self.lsr & 0x1E) != 0);
        self.irq.lock().unwrap().set_level(self.irq_num, active);
    }

    fn uart_read8(&mut self, off: usize) -> u32 {
        let dlab = self.lcr & 0x80 != 0;
        match off {
            RBR => {
                if dlab {
                    return self.dll as u32;
                }
                self.lsr &= !0x01; // clear DR
                self.rx_fifo.pop_front().unwrap_or(0) as u32
            }
            IER => {
                if dlab {
                    return self.dlm as u32;
                }
                self.ier as u32
            }
            IIR => {
                // IIR: bit0=0 if interrupt pending, bits 1-3 = interrupt ID
                if self.ier & 0x01 != 0 && !self.rx_fifo.is_empty() {
                    self.lsr |= 0x01; // DR
                    0x04 // RX data available
                } else if self.ier & 0x02 != 0 && self.tx_fifo.is_empty() {
                    0x02 // THRE
                } else if self.ier & 0x04 != 0 && (self.lsr & 0x1E) != 0 {
                    0x06 // Line status
                } else {
                    0x01 // No interrupt pending
                }
            }
            LCR => self.lcr as u32,
            MCR => self.mcr as u32,
            LSR => self.lsr as u32,
            MSR => 0x00,
            SCR => 0,
            _ => 0,
        }
    }

    fn uart_write8(&mut self, off: usize, val: u32) {
        let dlab = self.lcr & 0x80 != 0;
        match off {
            THR => {
                if dlab {
                    self.dll = val as u8;
                    return;
                }
                // The boot ROM writes its class-12/word-stride log here (the
                // debug console is UART0; see rom.c debug_uart / uart16550.c).
                // Echo raw TX to stdout so that log stays visible on this,
                // the real 0x02043100 model. Opt-in, off by default.
                if std::env::var_os("METAEMU_DEBUG_UART").is_some() {
                    let ch = val as u8;
                    if ch != 0 {
                        print!("{}", ch as char);
                        use std::io::{self, Write};
                        std::io::stdout().flush().ok();
                    }
                }
                self.tx_fifo.push_back(val as u8);
                self.lsr |= 0x40; // TEMT
                self.lsr |= 0x20; // THRE
                // Parse frames from TX
                self.parse_tx_frames();
            }
            IER => {
                if dlab {
                    self.dlm = val as u8;
                    return;
                }
                self.ier = val as u8;
                self.update_irq();
            }
            FCR => {
                self.fcr = val as u8;
                if val & 0x01 != 0 { self.rx_fifo.clear(); }
                if val & 0x02 != 0 { self.tx_fifo.clear(); }
            }
            LCR => {
                self.lcr = val as u8;
            }
            MCR => self.mcr = val as u8,
            SCR => {},
            _ => {}
        }
        self.update_irq();
    }

    /// Parse complete frames from host TX: FF FF 55 cmd len data
    fn parse_tx_frames(&mut self) {
        while self.tx_fifo.len() >= 3 {
            // Find 0x55 (third sync byte)
            let mut found = false;
            for i in 0..self.tx_fifo.len().saturating_sub(2) {
                let b0 = self.tx_fifo[i];
                let b1 = self.tx_fifo[i+1];
                let b2 = self.tx_fifo[i+2];
                if b0 == FPMCU_SYNC0 && b1 == FPMCU_SYNC1 && b2 == FPMCU_SYNC2 {
                    // Found frame header at position i
                    if self.tx_fifo.len() < i + 5 { return; }
                    let cmd = self.tx_fifo[i+3];
                    let len = self.tx_fifo[i+4] as usize;
                    if self.tx_fifo.len() < i + 5 + len { return; }
                    let data: Vec<u8> = self.tx_fifo.iter().skip(i+5).take(len).cloned().collect();
                    // Drain up to end of frame
                    for _ in 0..i + 5 + len { self.tx_fifo.pop_front(); }
                    self.handle_host_cmd(cmd, &data);
                    found = true;
                    break;
                }
            }
            if !found {
                // Check if we have leading FF FF that might be start of sync
                if self.tx_fifo.len() > 2 {
                    // Keep potential sync bytes, discard others
                    let first = self.tx_fifo[0];
                    if first != FPMCU_SYNC0 {
                        self.tx_fifo.pop_front();
                    }
                }
                break;
            }
        }
    }

    fn handle_host_cmd(&mut self, cmd: u8, data: &[u8]) {
        if self.trace {
            eprintln!("[FPMCU] host->MCU cmd {:02x} data {:02x?}", cmd, data);
        }
        match cmd {
            0x03 => {
                // 16-bit value (big-endian), with retry
                if data.len() >= 2 {
                    self.pending_u16 = ((data[0] as u16) << 8) | data[1] as u16;
                    self.u16_pending = true;
                    self.pending_u16_retry = 0x1E;
                    // Send ACK (cmd 0x12)
                    self.queue_mcu_frame(0x12, &[0x00]);
                }
            }
            0x12 => {
                // ACK for cmd 3
                self.u16_pending = false;
            }
            _ => {}
        }
    }

    fn queue_mcu_frame(&mut self, cmd: u8, data: &[u8]) {
        let mut frame = vec![FPMCU_SYNC0, FPMCU_SYNC1, FPMCU_SYNC2, cmd, data.len() as u8];
        frame.extend_from_slice(data);
        for b in frame { self.rx_fifo.push_back(b); }
        self.lsr |= 0x01; // DR
        self.update_irq();
    }

    /// Process one byte received by the frame parser (MCU -> host direction)
    #[allow(dead_code)]
    fn rx_byte(&mut self, c: u8) {
        match self.parser.state {
            0 => if c == 0xFF { self.parser.state = 1; }
            1 => if c == 0x55 { self.parser.state = 2; }
                else if c != 0xFF { self.parser.state = 0; }
            2 => { self.parser.cmd = c; self.parser.state = 3; }
            3 => {
                self.parser.len = c;
                self.parser.idx = 0;
                self.parser.state = if c == 0 { 0 }
                    else if c > 0xF9 { 0 }
                    else { 4 };
            }
            4 => {
                if self.parser.idx > 0xF9 { self.parser.state = 0; return; }
                self.parser.buf[self.parser.idx as usize] = c;
                self.parser.idx += 1;
                if self.parser.idx == self.parser.len {
                    let cmd = self.parser.cmd;
                    let len = self.parser.len as usize;
                    let buf: Vec<u8> = self.parser.buf[..len].to_vec();
                    self.parser.state = 0;
                    self.handle_mcu_cmd(cmd, &buf);
                }
            }
            _ => { self.parser.state = 0; }
        }
    }

    #[allow(dead_code)]
    fn handle_mcu_cmd(&mut self, cmd: u8, data: &[u8]) {
        if self.trace {
            eprintln!("[FPMCU] MCU->host cmd {:02x} data {:02x?}", cmd, data);
        }
        match cmd {
            0x02 => {
                // Event: 2 bytes = u16 big-endian (code<<8 | value)
                if data.len() >= 2 {
                    let ev = ((data[0] as u16) << 8) | data[1] as u16;
                    self.parser.push_event(ev);
                }
            }
            0x12 => {
                // ACK for cmd 3
                self.u16_pending = false;
            }
            _ => {}
        }
    }

    /// Drain event queue (called periodically like fpmcu_poll at 0xB0435134)
    #[allow(dead_code)]
    fn poll_events(&mut self) {
        while let Some(ev) = self.parser.pop_event() {
            let code = (ev >> 8) as u8;
            let value = ev as u8;
            self.handle_event(code, value);
        }
        // Retry pending u16 if retries exhausted
        if self.u16_pending {
            if self.pending_u16_retry == 0 {
                self.queue_mcu_frame(0x03, &[
                    (self.pending_u16 >> 8) as u8,
                    self.pending_u16 as u8
                ]);
                self.pending_u16_retry = 0x1E;
            } else {
                self.pending_u16_retry = self.pending_u16_retry.saturating_sub(1);
            }
        }
    }

    #[allow(dead_code)]
    fn handle_event(&mut self, code: u8, value: u8) {
        if self.trace {
            eprintln!("[FPMCU] event code {:02x} value {:02x}", code, value);
        }
        match code {
            0x80 => self.cd_state.track = value.min(0x63), // clamped to 99
            0x81 => self.cd_state.time = (self.cd_state.time & 0x00FF) | ((value as u16) << 8),
            0x82 => self.cd_state.time = (self.cd_state.time & 0xFF00) | value as u16,
            0x83 => self.cd_state.v83 = value as u16,
            0x84 => self.cd_state.v84 = value as u16,
            0x85 => {
                let o = self.cd_state.w85;
                if (o >> 8) != value as u16 {
                    self.cd_state.w85 = (o & 0xFF) | ((value as u16) << 8);
                    self.cd_state.changed = 5;
                }
            }
            0x86 => {
                let o = self.cd_state.w85;
                if (o & 0xFF) != value as u16 {
                    self.cd_state.w85 = (o & 0xFF00) | value as u16;
                    self.cd_state.changed = 5;
                }
            }
            0x90..=0x93 => self.cd_state.status[(code - 0x90) as usize] = value,
            0x95 => self.cd_state.status_e = value,
            0xA2..=0xDD => {
                // Parameter table mapping depends on variant (0xB067CBC1)
                let idx = match self.variant {
                    2 => code.wrapping_add(0x6A),
                    4 => code.wrapping_add(0x68),
                    1 | 3 | 5 => code.wrapping_add(0x64),
                    _ => 0,
                };
                if idx <= 0x23 {
                    self.cd_state.params[idx as usize] = value;
                }
            }
            _ => {}
        }
    }

    /// Send initial status frames (when first cmd 3 received)
    #[allow(dead_code)]
    fn send_initial_status(&mut self) {
        let spec = std::env::var("METAEMU_CDMCU_STATUS").ok().unwrap_or_default();
        for e in spec.split(',').filter(|e| !e.is_empty()) {
            let mut it = e.split(':');
            if let (Some(c), Some(v)) = (it.next(), it.next()) {
                if let (Ok(c), Ok(v)) = (u8::from_str_radix(c, 16), u8::from_str_radix(v, 16)) {
                    self.queue_mcu_frame(0x02, &[c, v]);
                }
            }
        }
        self.status_sent = true;
    }

    /// Public: called from CPU step loop to deliver RX bytes to the registered callback
    pub fn deliver_rx(&mut self, cpu: &mut crate::MetaCpu) -> anyhow::Result<()> {
        if self.rx_fifo.is_empty() || self.rx_callback < 0x8000_0000 || cpu.pinned.is_some() {
            return Ok(());
        }
        let t = self.rx_thread as usize;
        for _ in 0..8 {
            let b = match self.rx_fifo.pop_front() {
                Some(b) => b,
                None => break,
            };
            self.lsr &= !0x01; // clear DR if empty
            cpu.guest_call(t, self.rx_callback, [b as u32, 0, 0, 0, 0])?;
        }
        self.update_irq();
        Ok(())
    }
}

impl Peripheral for Fpmcu {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let off = (addr - self.base) as usize;
        if off < 0x20 {
            let v = self.uart_read8(off);
            if self.trace { eprintln!("[FPMCU] R +{:#04x} -> {:#x}", off, v); }
            return Ok(v);
        }
        Ok(self.regs.get(off / 4).copied().unwrap_or(0))
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let off = (addr - self.base) as usize;
        if self.trace { eprintln!("[FPMCU] W +{:#04x} <- {:#x}", off, val); }
        if off < 0x20 {
            self.uart_write8(off, val);
        } else if off < self.regs.len() * 4 {
            self.regs[off / 4] = val;
        }
        Ok(())
    }

    fn name(&self) -> &str { "CD MCU UART (UART0)" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn irq_line(&mut self, _irq: u32) { self.update_irq(); }
}

use std::str::FromStr;