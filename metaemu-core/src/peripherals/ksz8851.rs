//! Micrel KSZ8851SNL SPI Ethernet controller (0286 LAN port), minimal model.
//!
//! Wiring (0286 image B): SPIM0 0x02043500, CS = GPIO bank0 pin1 (active low).
//! Driver: init 0xB05CFB60, register read 0xB05CF7A4, write 0xB05CF68C.
//! Without the chip the init bails out ("KSZ8851SNL reset failed") before it
//! initialises its kernel object at A1GbP+0x277E48, but the driver callback
//! still posts to it -> MEOS calls a NULL hook (PC=0). So the chip is modelled.
//!
//! SPI protocol: 2 command bytes per CS assertion,
//!   [op1 op0 BE3 BE2 BE1 BE0 A7 A6][A5 A4 A3 A2 x x x x]
//!   op 00 register read, 01 register write, 10 RXQ DMA read, 11 TXQ DMA write.
//! Register data follows least significant enabled byte first.
//! RXQ/TXQ DMA (op 10/11) use a single command byte.
//! Without a backend the link is down and transmitted frames are dropped;
//! with one (`attach`) the PHY reports 100FD link up, TXQ frames go to the
//! backend and received frames are queued for the driver's RX interrupt path
//! (ISR RXIS, RXFCTR count, RXFHSR/RXFHBCR header, RXQ DMA read).

/// Host side of the Ethernet port (e.g. the user-mode NAT in
/// `metaemu-netbridge`). Frames are plain Ethernet frames without FCS.
pub trait EthBackend: Send + Sync {
    fn send(&self, frame: Vec<u8>);
    fn recv(&self) -> Option<Vec<u8>>;
}

/// INTRN (active low) goes to GPIO bank9 pin12 (driver pin config bytes at
/// GbP+0x277DF8: 0x9C = INTRN bank9/pin12, 0x7E = RSTN bank7/pin14). The
/// interrupt callback 0xB05CF0E0 masks the pin (+0x14) and posts message 0
/// to the driver task, which services ISR and unmasks it again.
/// (Bank0 pin4 is the IR receiver, both edges, handler 0xB045256C.)
pub const INT_GPIO: (usize, u32) = (9, 12);
/// Frames buffered in the chip's 12 KiB RX queue memory.
const RXQ_FRAMES: usize = 16;

#[derive(Clone, Default)]
pub struct Ksz8851 {
    regs: Vec<u8>,
    /// Bytes clocked in during the current CS assertion.
    txn: Vec<u8>,
    /// Response stream for the current register read / RXQ DMA read.
    resp: Vec<u8>,
    resp_pos: usize,
    /// Received frames waiting in the RX queue.
    rxq: std::collections::VecDeque<Vec<u8>>,
    /// Network backend; None = no cable (link down).
    pub backend: Option<std::sync::Arc<dyn EthBackend>>,
    /// GPIO interrupt input wired to INTRN.
    pub int_line: Option<std::sync::Arc<std::sync::Mutex<crate::peripherals::gpio_bank::GpioIrq>>>,
    int_asserted: bool,
    pub tx_frames: u64,
    pub rx_frames: u64,
}

const CCR: usize = 0x08;
const MARL: usize = 0x10;
const MBIR: usize = 0x24;
const GRR: usize = 0x26;
const TXCR: usize = 0x70;
const RXCR: usize = 0x74;
const TXMIR: usize = 0x78;
const RXFHSR: usize = 0x7C;
const RXFHBCR: usize = 0x7E;
const TXQCR: usize = 0x80;
const RXQCR: usize = 0x82;
const IER: usize = 0x90;
const ISR: usize = 0x92;
const RXFCTR: usize = 0x9C;
const CIDER: usize = 0xC0;
const P1MBSR: usize = 0xE6;
const P1ANLPR: usize = 0xEE;
const P1SR: usize = 0xF8;

const ISR_LCIS: u16 = 0x8000;
const ISR_TXIS: u16 = 0x4000;
const ISR_RXIS: u16 = 0x2000;

impl Ksz8851 {
    pub fn new() -> Self {
        let mut k = Self { regs: vec![0; 256], ..Default::default() };
        k.reset();
        k
    }
    fn get16(&self, r: usize) -> u16 { u16::from_le_bytes([self.regs[r], self.regs[r + 1]]) }
    fn set16(&mut self, r: usize, v: u16) { self.regs[r] = v as u8; self.regs[r + 1] = (v >> 8) as u8; }
    fn link_up(&self) -> bool { self.backend.is_some() }

    fn reset(&mut self) {
        self.regs = vec![0; 256];
        self.rxq.clear();
        self.set16(CCR, 0x0101);   // init checks (CCR & 0x301) == 0x101
        self.set16(MBIR, 0x1010);  // TX/RX memory BIST finished, no failures
        self.set16(TXMIR, 0x1800); // 6 KiB TX queue memory available
        self.set16(CIDER, 0x8872); // chip family 0x88, chip id 0x7, rev 1
        // MAC address registers MARL/MARM/MARH (0x10..0x15): left 0, the
        // driver programs them.
        if self.link_up() {
            // 100BASE-TX full duplex, auto-negotiation complete, link good.
            self.set16(P1MBSR, 0x782D);
            self.set16(P1ANLPR, 0x01E1); // partner: 10/100 H/F, no pause
            self.set16(P1SR, 0x0660 | 0x000F);
            self.set16(ISR, ISR_LCIS);
        }
    }

    /// Connect the cable to `backend` (link up, link-change interrupt).
    pub fn attach(&mut self, backend: std::sync::Arc<dyn EthBackend>) {
        self.backend = Some(backend);
        let isr = self.get16(ISR);
        let (ier, txcr, rxcr) = (self.get16(IER), self.get16(TXCR), self.get16(RXCR));
        let mac = self.regs[MARL..MARL + 6].to_vec();
        self.reset();
        // Keep the driver's configuration if it already initialised the chip.
        self.set16(IER, ier); self.set16(TXCR, txcr); self.set16(RXCR, rxcr);
        self.regs[MARL..MARL + 6].copy_from_slice(&mac);
        self.set16(ISR, isr | ISR_LCIS);
        self.update_int();
    }

    /// MAC address programmed by the driver (MARH:MARM:MARL).
    pub fn mac(&self) -> [u8; 6] {
        let r = &self.regs;
        [r[0x15], r[0x14], r[0x13], r[0x12], r[0x11], r[0x10]]
    }

    fn rx_enabled(&self) -> bool { self.regs[RXCR] & 1 != 0 }

    /// Effective ISR: RXIS follows the RX queue (level).
    fn isr(&self) -> u16 {
        let mut v = self.get16(ISR) & !ISR_RXIS;
        if !self.rxq.is_empty() { v |= ISR_RXIS; }
        v
    }

    fn reg_read(&self, r: usize) -> u8 {
        match r {
            ISR | 0x93 => self.isr().to_le_bytes()[r - ISR],
            0x9D => self.rxq.len().min(255) as u8, // RXFCTR[15:8] = frame count
            RXFHSR | 0x7D => {
                // Frame status: valid; broadcast/multicast/unicast flags.
                let v: u16 = match self.rxq.front() {
                    Some(f) => 0x8000 | if f[0] == 0xFF && f[1] == 0xFF { 0x80 } else if f[0] & 1 != 0 { 0x40 } else { 0x20 },
                    None => 0,
                };
                v.to_le_bytes()[r - RXFHSR]
            }
            RXFHBCR | 0x7F => {
                let v = self.rxq.front().map(|f| f.len() as u16 + 4).unwrap_or(0);
                v.to_le_bytes()[r - RXFHBCR]
            }
            _ => self.regs[r],
        }
    }

    /// Pull frames from the backend into the RX queue and refresh INTRN.
    /// Called by the network thread when frames arrive.
    pub fn poll_net(&mut self) {
        if let Some(b) = self.backend.clone() {
            while self.rxq.len() < RXQ_FRAMES {
                let Some(mut f) = b.recv() else { break };
                if !self.rx_enabled() { continue; } // receiver off: frame lost
                if f.len() < 60 { f.resize(60, 0); }
                self.rxq.push_back(f);
            }
        }
        self.update_int();
    }

    fn update_int(&mut self) {
        let asserted = self.isr() & self.get16(IER) != 0;
        if asserted != self.int_asserted {
            self.int_asserted = asserted;
            if let Some(g) = &self.int_line { g.lock().unwrap().set_input(INT_GPIO.0, INT_GPIO.1, asserted); }
        }
    }

    /// Chip select edge (`active` = CS asserted). Ends the previous command.
    pub fn cs(&mut self, active: bool) {
        if !active { self.finish(); }
        self.txn.clear();
        self.resp.clear();
        self.resp_pos = 0;
    }

    /// Opcode of the current command: 0 reg read, 1 reg write, 2 RXQ, 3 TXQ.
    fn op(&self) -> Option<u8> { self.txn.first().map(|b| b >> 6) }

    /// Register command: (op, byte enables, dword base). Two command bytes.
    fn cmd(&self) -> Option<(u8, u8, usize)> {
        if self.txn.len() < 2 || self.op()? >= 2 { return None; }
        let c = u16::from_be_bytes([self.txn[0], self.txn[1]]);
        Some(((c >> 14) as u8, ((c >> 10) & 0xF) as u8, (((c >> 4) & 0x3F) as usize) << 2))
    }

    /// Byte lanes enabled by `be`, in transfer order.
    fn lanes(be: u8, base: usize) -> impl Iterator<Item = usize> {
        (0..4).filter(move |i| be & (1 << i) != 0).map(move |i| base + i)
    }

    /// Commit the command when CS is deasserted.
    fn finish(&mut self) {
        match self.op() {
            Some(2) => {
                // RXQ DMA read: the frame is consumed once its data was read.
                if self.resp_pos > 8 && self.rxq.pop_front().is_some() { self.rx_frames += 1; }
                self.poll_net();
                return;
            }
            Some(3) => { self.transmit(); return; }
            _ => {}
        }
        let Some((op, be, base)) = self.cmd() else { return };
        if op != 1 { return; }
        let data: Vec<u8> = self.txn[2..].to_vec();
        if trace() { eprintln!("[KSZ] write reg {:#04x} be={:x} {:02x?}", base, be, data); }
        let mut soft_reset = false;
        for (r, v) in Self::lanes(be, base).zip(data) {
            match r {
                // GRR bit0 = global soft reset; the register reads back 0.
                GRR => soft_reset |= v & 1 != 0,
                0x27 => {}
                // ISR: write 1 to clear.
                ISR | 0x93 => self.regs[r] &= !v,
                // TXQCR bit0 METFE: the (already sent) frame is enqueued at once.
                TXQCR => self.regs[r] = v & !1,
                // RXQCR bit0 RRXEF: release (drop) the current RX frame.
                RXQCR => { if v & 1 != 0 { self.rxq.pop_front(); } self.regs[r] = v & !1; }
                0x9D | RXFHSR | 0x7D | RXFHBCR | 0x7F => {}
                _ => self.regs[r] = v,
            }
        }
        if soft_reset { self.reset(); }
        // Disabling the TX/RX engine (TXCR/RXCR bit0 = 0) stops the process at
        // once: ISR bit9 TXPSIS / bit8 RXPSIS. The driver's stop path
        // (0xB05D0630) busy-polls ISR for 0x300 on T2.
        if Self::lanes(be, base).any(|r| r == TXCR) && self.regs[TXCR] & 1 == 0 { self.regs[ISR + 1] |= 0x02; }
        if Self::lanes(be, base).any(|r| r == RXCR) && self.regs[RXCR] & 1 == 0 { self.regs[ISR + 1] |= 0x01; self.rxq.clear(); }
        self.poll_net();
    }

    /// TXQ DMA write: [control word][byte count][frame][pad to dword].
    fn transmit(&mut self) {
        let d = &self.txn[1..];
        if d.len() < 4 { return; }
        let bc = (u16::from_le_bytes([d[2], d[3]]) & 0x7FF) as usize;
        if bc < 14 || d.len() < 4 + bc { return; }
        let frame = d[4..4 + bc].to_vec();
        if trace() { eprintln!("[KSZ] TX {} bytes", bc); }
        if self.regs[TXCR] & 1 != 0 {
            if let Some(b) = &self.backend { b.send(frame); }
            self.tx_frames += 1;
        }
        let isr = self.get16(ISR) | ISR_TXIS;
        self.set16(ISR, isr);
        self.update_int();
    }

    /// RXQ DMA read stream: 4 dummy bytes, status, byte count, frame, FCS, pad.
    fn rx_stream(&self) -> Vec<u8> {
        let Some(f) = self.rxq.front() else { return Vec::new() };
        let bc = f.len() as u16 + 4;
        let mut v = vec![0u8; 4];
        v.extend_from_slice(&[self.reg_read(RXFHSR), self.reg_read(RXFHSR + 1)]);
        v.extend_from_slice(&bc.to_le_bytes());
        v.extend_from_slice(f);
        v.extend_from_slice(&crc32(f).to_le_bytes());
        while v.len() % 4 != 0 { v.push(0); }
        v
    }

    /// Full-duplex byte: shift `b` out to the chip, return the byte it drives.
    pub fn xfer(&mut self, b: u8) -> u8 {
        self.txn.push(b);
        if self.txn.len() == 1 {
            if b >> 6 == 2 { self.resp = self.rx_stream(); self.resp_pos = 0; }
            if b >> 6 >= 2 && trace() { eprintln!("[KSZ] {} DMA", if b >> 6 == 2 { "RXQ" } else { "TXQ" }); }
            return 0xFF;
        }
        if self.op() == Some(3) { return 0xFF; }
        if self.txn.len() == 2 && self.op() != Some(2) {
            if let Some((op, be, base)) = self.cmd() {
                if op == 0 {
                    self.resp = Self::lanes(be, base).map(|r| self.reg_read(r)).collect();
                    self.resp_pos = 0;
                    if trace() { eprintln!("[KSZ] read reg {:#04x} be={:x} -> {:02x?}", base, be, self.resp); }
                } else if trace() {
                    eprintln!("[KSZ] op{} reg {:#04x} be={:x}", op, base, be);
                }
            }
            return 0xFF;
        }
        self.next_out()
    }

    /// Byte clocked in by a receive-only transfer (master sends dummies).
    pub fn read(&mut self) -> u8 { self.xfer(0) }

    fn next_out(&mut self) -> u8 {
        match self.op() {
            Some(0) | Some(2) => {
                let v = self.resp.get(self.resp_pos).copied().unwrap_or(0);
                self.resp_pos += 1;
                v
            }
            _ => 0xFF,
        }
    }
}

fn crc32(d: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in d {
        c ^= b as u32;
        for _ in 0..8 { c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 }; }
    }
    !c
}

fn trace() -> bool {
    static T: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var_os("METAEMU_TRACE_KSZ").is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rd(k: &mut Ksz8851, reg: usize) -> u16 {
        let be: u16 = if reg & 2 != 0 { 0xC } else { 0x3 };
        let c = (be << 10) | (((reg as u16) << 2) & 0x3F0);
        k.cs(true);
        k.xfer((c >> 8) as u8); k.xfer(c as u8);
        let lo = k.read() as u16; let hi = k.read() as u16;
        k.cs(false);
        lo | hi << 8
    }
    #[test]
    fn init_registers() {
        let mut k = Ksz8851::new();
        assert_eq!(rd(&mut k, CIDER) & 0xFFF0, 0x8870);
        assert_eq!(rd(&mut k, CCR) & 0x301, 0x101);
        let m = rd(&mut k, MBIR);
        assert_eq!(m & 0x1010, 0x1010);
        assert_eq!(m & 0x808, 0);
        // Write MARL (0x10) and read it back.
        k.cs(true);
        let c: u16 = 0x4000 | (0x3 << 10) | ((0x10 << 2) & 0x3F0);
        k.xfer((c >> 8) as u8); k.xfer(c as u8); k.xfer(0x34); k.xfer(0x12);
        k.cs(false);
        assert_eq!(rd(&mut k, 0x10), 0x1234);
        // Stop TX and RX -> ISR TXPSIS|RXPSIS.
        for reg in [TXCR, RXCR] {
            k.cs(true);
            let c: u16 = 0x4000 | (0x3 << 10) | (((reg as u16) << 2) & 0x3F0);
            k.xfer((c >> 8) as u8); k.xfer(c as u8); k.xfer(0); k.xfer(0);
            k.cs(false);
        }
        assert_eq!(rd(&mut k, ISR) & 0x300, 0x300);
    }
}
