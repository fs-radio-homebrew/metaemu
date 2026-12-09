//! Standard 16550 UART (DEBUG_UART) for firmware debug output
//!
//! This is a standard 16550-compatible UART with standard register layout.
//! Enabled via METAEMU_DEBUG_UART=1 environment variable.
//! Provides debug output from rom.S/rom.c firmware code.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// The debug console is the class-12 16550 UART0 at 0x02043100 (device-table
/// clock 20 MHz, 115200 baud default). It is accessed with **32-bit word-stride
/// MMIO (low byte used)**, mirroring sdk/frontier-silicon/fs1230/uart/src/
/// uart16550.c and the ram_0286 Fpmcu (CD-MCU) model of the same device.
mod reg_du {
    pub const THR_RBR: u32 = 0x00; // THR (W) / RBR (R) / DLL when DLAB
    pub const IER:      u32 = 0x04; // IER            / DLM when DLAB
    pub const IIR_FCR:  u32 = 0x08; // IIR (R) / FCR (W)
    pub const LCR:      u32 = 0x0C; // Line Control Register
    pub const MCR:      u32 = 0x10; // Modem Control Register
    pub const LSR:      u32 = 0x14; // Line Status Register
    pub const MSR:      u32 = 0x18; // Modem Status Register
    pub const SCR:      u32 = 0x1C; // Scratch Register
}

/// Class-12 device-table clock and default baud (same as uart16550.h).
pub const UART16550_CLOCK_HZ: u32 = 20_000_000;


/// Line Status Register (LSR) bits
mod lsr_d {
    pub const DR: u8 = 0x01;   // Data Ready
    pub const OE: u8 = 0x02;   // Overrun Error
    pub const PE: u8 = 0x04;   // Parity Error
    pub const FE: u8 = 0x08;   // Framing Error
    pub const BI: u8 = 0x10;   // Break Interrupt
    pub const THRE: u8 = 0x20; // Transmitter Holding Register Empty
    pub const TEMT: u8 = 0x40; // Transmitter Empty
    pub const FIFOE: u8 = 0x80; // FIFO Error
}

/// Interrupt Enable Register (IER) bits
mod ier_d {
    pub const ERBFI: u8 = 0x01; // Enable Received Data Available Interrupt
    pub const ETBEI: u8 = 0x02; // Enable Transmitter Holding Register Empty Interrupt
    pub const ELSI: u8 = 0x04;  // Enable Receiver Line Status Interrupt
    pub const EDSSI: u8 = 0x08; // Enable Modem Status Interrupt
}

/// FIFO Control Register (FCR) bits
mod fcr_d {
    pub const FIFO_EN: u8 = 0x01;     // FIFO Enable
    pub const RCV_RST: u8 = 0x02;     // Clear Receiver FIFO
    pub const XMIT_RST: u8 = 0x04;    // Clear Transmitter FIFO
    pub const DMA_MODE: u8 = 0x08;    // DMA Mode Select
    pub const RX_TRIG_L: u8 = 0x40;   // RX Trigger Level (bit 6)
    pub const RX_TRIG_H: u8 = 0x80;   // RX Trigger Level (bit 7)
}

/// Line Control Register (LCR) bits
mod lcr_m {
    pub const WLS0: u8 = 0x01; // Word Length Select bit 0
    pub const WLS1: u8 = 0x02; // Word Length Select bit 1
    pub const STB: u8 = 0x04;  // Stop Bits
    pub const PEN: u8 = 0x08;  // Parity Enable
    pub const EPS: u8 = 0x10;  // Even Parity Select
    pub const SP: u8 = 0x20;   // Stick Parity
    pub const BC: u8 = 0x40;   // Break Control
    pub const DLAB: u8 = 0x80; // Divisor Latch Access Bit
}

/// Standard 16550 UART (DEBUG_UART) for firmware debug output
pub struct DebugUart {
    base: u32,
    rbr: u8,          // Receiver Buffer Register
    thr: u8,          // Transmitter Holding Register
    ier: u8,          // Interrupt Enable Register
    iir: u8,          // Interrupt Identification Register
    fcr: u8,          // FIFO Control Register
    lcr: u8,          // Line Control Register
    mcr: u8,          // Modem Control Register
    lsr: u8,          // Line Status Register
    msr: u8,          // Modem Status Register
    scr: u8,          // Scratch Register
    dll: u8,          // Divisor Latch Low
    dlm: u8,          // Divisor Latch High
    /// Line buffer for METAEMU_TRACE_PRINTF (firmware printf output)
    pf_buf: String,
    enabled: bool,
}

impl DebugUart {
    pub fn new(base: u32) -> Self {
        let enabled = std::env::var("METAEMU_DEBUG_UART").is_ok();
        
        let mut uart = Self {
            base,
            rbr: 0,
            thr: 0,
            ier: 0,
            iir: 0x01, // No interrupt pending
            fcr: 0,
            lcr: 0x03, // 8N1 default
            mcr: 0,
            lsr: 0x60, // THRE + TEMT set (transmitter ready)
            msr: 0,
            scr: 0,
            dll: 0x01, // Default divisor for 115200 @ common clock
            dlm: 0x00,
            pf_buf: String::new(),
            enabled: std::env::var("METAEMU_DEBUG_UART").is_ok(),
        };
        
        if enabled {
            eprintln!("[DEBUG_UART] Enabled at base {:#010x}", base);
        }
        
        uart
    }
    
    /// Write a character to the UART output
    fn put_char(&mut self, ch: u8) {
        if ch == 0 {
            return;
        }
        
        // Output to stdout
        print!("{}", ch as char);
        use std::io::{self, Write};
        std::io::stdout().flush().ok();
        
        // METAEMU_TRACE_PRINTF: buffer the firmware's printf output
        if std::env::var("METAEMU_TRACE_PRINTF").is_ok() {
            if ch == b'\n' {
                eprintln!("[DEBUG_UART PRINTF] {}", self.pf_buf);
                self.pf_buf.clear();
            } else if ch == b'\r' {
                // ignore CR
            } else {
                self.pf_buf.push(ch as char);
                if self.pf_buf.len() >= 200 {
                    eprintln!("[DEBUG_UART PRINTF] {}", self.pf_buf);
                    self.pf_buf.clear();
                }
            }
        }
        
        // Update LSR - transmitter ready
        self.lsr &= !0x20; // Clear THRE
        self.lsr |= 0x20 | 0x40; // THRE | TEMT (transmitter ready)
    }
}

impl Peripheral for DebugUart {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        if !self.enabled {
            return Ok(0);
        }
        let off = addr - self.base;
        // DLAB (LCR[7]) redirects the two DLM/DLL registers.
        let dlab = self.lcr & 0x80 != 0;
        let val: u32 = match off {
            reg_du::THR_RBR => if dlab { self.dll as u32 } else {
                self.lsr &= !lsr_d::DR;
                self.rbr as u32
            },
            reg_du::IER => if dlab { self.dlm as u32 } else { self.ier as u32 },
            reg_du::IIR_FCR => self.iir as u32,
            reg_du::LCR => self.lcr as u32,
            reg_du::MCR => self.mcr as u32,
            reg_du::LSR => (self.lsr | 0x20) as u32, // THRE always set
            reg_du::MSR => self.msr as u32,
            reg_du::SCR => self.scr as u32,
            _ => 0,
        };
        if trace_mmio() {
            eprintln!("[DEBUG_UART] R +{:#04x} -> {:#04x}", off, val);
        }
        Ok(val)
    }
    
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        let off = addr - self.base;
        if trace_mmio() {
            eprintln!("[DEBUG_UART] W +{:#04x} <- {:#04x}", off, val);
        }
        let dlab = self.lcr & 0x80 != 0;
        match off {
            reg_du::THR_RBR => if dlab { self.dll = (val & 0xFF) as u8 } else {
                self.thr = (val & 0xFF) as u8;
                self.put_char(self.thr);
            },
            reg_du::IER => if dlab { self.dlm = (val & 0xFF) as u8 } else {
                self.ier = (val & 0x0F) as u8;
            },
            reg_du::IIR_FCR => self.fcr = (val & 0xCF) as u8, // FIFO control
            reg_du::LCR => self.lcr = (val & 0xFF) as u8,
            reg_du::MCR => self.mcr = (val & 0x1F) as u8,
            reg_du::MSR => self.msr = (val & 0xFF) as u8,
            reg_du::SCR => self.scr = (val & 0xFF) as u8,
            _ => {}
        }
        Ok(())
    }
    
    fn name(&self) -> &str { "DEBUG_UART (16550)" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn take_bus_writes(&mut self) -> Vec<(u32, u32)> { Vec::new() }
    fn dma_complete(&mut self, _job: &crate::peripherals::DmaJob) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use reg_du::*;

    #[test]
    fn word_stride_dlab_init_matches_uart16550() {
        // Mirror uart16550_init(): IER=0, LCR=0x80, DLL=11 (20MHz/115200),
        // DLM=0, LCR=0x03, FCR=0x07, MCR=0x03 -- all 32-bit word-stride.
        let mut u = DebugUart::new(0x02043100);
        u.enabled = true;

        u.write32(u.base + IER, 0).unwrap();
        u.write32(u.base + LCR, 0x80).unwrap();
        // 20 MHz / (16 * 115200) rounds to 11.
        let div = (UART16550_CLOCK_HZ + 8u32 * 115200) / (16u32 * 115200);
        u.write32(u.base + THR_RBR, div).unwrap();
        u.write32(u.base + IER, div >> 8).unwrap();
        u.write32(u.base + LCR, 0x03).unwrap();
        u.write32(u.base + IIR_FCR, 0x07).unwrap();
        u.write32(u.base + MCR, 0x03).unwrap();

        assert_eq!(div, 11, "class-12 divisor for 20MHz @ 115200");
        assert_eq!(u.dll, 11);
        assert_eq!(u.dlm, 0);
        assert_eq!(u.lcr, 0x03);
        assert_eq!(u.fcr, 0x07);
        assert_eq!(u.mcr, 0x03);

        // LSR reads back THRE (0x20) set; the rest of the map is word-stride.
        let lsr = u.read32(u.base + LSR).unwrap();
        assert_ne!(lsr & 0x20, 0);

        // DLAB restores DLL reads; still 0x0B, proving the +0x00/+0x04 latches.
        u.write32(u.base + LCR, 0x80).unwrap();
        assert_eq!(u.read32(u.base + THR_RBR).unwrap(), 11);
        assert_eq!(u.read32(u.base + IER).unwrap(), 0);
        // 8N1 again.
        u.write32(u.base + LCR, 0x03).unwrap();
        assert_eq!(u.read32(u.base + LCR).unwrap(), 0x03);
    }
}

