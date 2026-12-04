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
//! Only the registers the init/ISR poll are given values; the link is down,
//! no frames are ever received and transmitted frames are dropped.

#[derive(Clone)]
pub struct Ksz8851 {
    regs: [u8; 256],
    /// Bytes clocked in during the current CS assertion.
    txn: Vec<u8>,
    /// Response stream for the current register read.
    resp: Vec<u8>,
    resp_pos: usize,
}

const CCR: usize = 0x08;
const MBIR: usize = 0x24;
const GRR: usize = 0x26;
const TXMIR: usize = 0x78;
const ISR: usize = 0x92;
const TXCR: usize = 0x70;
const RXCR: usize = 0x74;
const CIDER: usize = 0xC0;

impl Default for Ksz8851 {
    fn default() -> Self {
        let mut k = Self { regs: [0; 256], txn: Vec::new(), resp: Vec::new(), resp_pos: 0 };
        k.reset();
        k
    }
}

impl Ksz8851 {
    fn set16(&mut self, r: usize, v: u16) { self.regs[r] = v as u8; self.regs[r + 1] = (v >> 8) as u8; }

    fn reset(&mut self) {
        self.regs = [0; 256];
        self.set16(CCR, 0x0101);   // init checks (CCR & 0x301) == 0x101
        self.set16(MBIR, 0x1010);  // TX/RX memory BIST finished, no failures
        self.set16(TXMIR, 0x1800); // 6 KiB TX queue memory available
        self.set16(CIDER, 0x8872); // chip family 0x88, chip id 0x7, rev 1
        // MAC address registers MARL/MARM/MARH (0x10..0x15): left 0, the
        // driver programs them.
    }

    /// Chip select edge (`active` = CS asserted). Ends the previous command.
    pub fn cs(&mut self, active: bool) {
        if !active { self.finish(); }
        self.txn.clear();
        self.resp.clear();
        self.resp_pos = 0;
    }

    fn cmd(&self) -> Option<(u8, u8, usize)> {
        if self.txn.len() < 2 { return None; }
        let c = u16::from_be_bytes([self.txn[0], self.txn[1]]);
        Some(((c >> 14) as u8, ((c >> 10) & 0xF) as u8, (((c >> 4) & 0x3F) as usize) << 2))
    }

    /// Byte lanes enabled by `be`, in transfer order.
    fn lanes(be: u8, base: usize) -> impl Iterator<Item = usize> {
        (0..4).filter(move |i| be & (1 << i) != 0).map(move |i| base + i)
    }

    /// Commit a register write when the command ends.
    fn finish(&mut self) {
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
                _ => self.regs[r] = v,
            }
        }
        if soft_reset { self.reset(); }
        // Disabling the TX/RX engine (TXCR/RXCR bit0 = 0) stops the process at
        // once: ISR bit9 TXPSIS / bit8 RXPSIS. The driver's stop path
        // (0xB05D0630) busy-polls ISR for 0x300 on T2.
        if Self::lanes(be, base).any(|r| r == TXCR) && self.regs[TXCR] & 1 == 0 { self.regs[ISR + 1] |= 0x02; }
        if Self::lanes(be, base).any(|r| r == RXCR) && self.regs[RXCR] & 1 == 0 { self.regs[ISR + 1] |= 0x01; }
    }

    /// Full-duplex byte: shift `b` out to the chip, return the byte it drives.
    pub fn xfer(&mut self, b: u8) -> u8 {
        self.txn.push(b);
        if self.txn.len() == 2 {
            if let Some((op, be, base)) = self.cmd() {
                if op == 0 {
                    self.resp = Self::lanes(be, base).map(|r| self.regs[r]).collect();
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
    pub fn read(&mut self) -> u8 {
        if self.txn.len() < 2 { self.txn.push(0); return 0xFF; }
        self.txn.push(0);
        self.next_out()
    }

    fn next_out(&mut self) -> u8 {
        match self.cmd() {
            Some((0, ..)) => {
                let v = self.resp.get(self.resp_pos).copied().unwrap_or(0);
                self.resp_pos += 1;
                v
            }
            Some((2, ..)) => 0, // RXQ DMA read: no frames
            _ => 0xFF,
        }
    }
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
        let mut k = Ksz8851::default();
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
