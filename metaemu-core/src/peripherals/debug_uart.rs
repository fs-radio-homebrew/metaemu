//! Standard 16550 UART (DEBUG_UART) for firmware debug output
//!
//! This is a standard 16550-compatible UART with standard register layout.
//! Enabled via METAEMU_DEBUG_UART=1 environment variable.
//! Provides debug output from rom.S/rom.c firmware code.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// Standard 16550 UART register offsets (from base)
mod reg_du {
    pub const RBR: u32 = 0x00; // Receiver Buffer Register (read)
    pub const THR: u32 = 0x00; // Transmitter Holding Register (write)
    pub const IER: u32 = 0x01; // Interrupt Enable Register
    pub const IIR: u32 = 0x02; // Interrupt Identification Register (read)
    pub const FCR: u32 = 0x02; // FIFO Control Register (write)
    pub const LCR: u32 = 0x03; // Line Control Register
    pub const MCR: u32 = 0x04; // Modem Control Register
    pub const LSR: u32 = 0x05; // Line Status Register
    pub const MSR: u32 = 0x06; // Modem Status Register
    pub const SCR: u32 = 0x07; // Scratch Register
    pub const DLL: u32 = 0x00; // Divisor Latch Low (when LCR[7]=1)
    pub const DLM: u32 = 0x01; // Divisor Latch High (when LCR[7]=1)
}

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
        let offset = addr - self.base;
        if !self.enabled {
            return Ok(0);
        }
        
        let val = match (addr - self.base) {
            0x00 => {
                // RBR - Reading clears DR bit
                let val = self.rbr as u32;
                self.lsr &= !0x01; // Clear DR
                val as u32
            }
            0x01 => self.ier as u32,
            0x02 => self.iir as u32,
            0x02 => self.fcr as u32, // Same offset as IIR
            0x03 => self.lcr as u32,
            0x04 => self.mcr as u32,
            0x05 => {
                /* LSR: bit 5 (THRE) always set = transmitter ready */
                (self.lsr | 0x20) as u32
            }
            0x06 => self.msr as u32,
            0x07 => self.scr as u32,
            0x00 => {
                if self.lcr & 0x80 != 0 {
                    self.dll as u32
                } else {
                    self.rbr as u32
                }
            }
            0x01 => {
                if self.lcr & 0x80 != 0 {
                    self.dlm as u32
                } else {
                    self.ier as u32
                }
            }
            _ => 0,
        };
        
        if trace_mmio() {
            eprintln!("[DEBUG_UART] R {:#x} -> {:#04x}", addr, val);
        }
        Ok(val as u32)
    }
    
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let _offset = addr - self.base;
        if !self.enabled {
            return Ok(());
        }
        
        if trace_mmio() {
            eprintln!("[DEBUG_UART] W {:#x} <- {:#04x}", addr, val);
        }
        
        let offset = addr - self.base;
        match offset {
            0x00 => { // THR (when LCR[7]=0)
                if self.lcr & 0x80 == 0 {
                    let ch = (val & 0xFF) as u8;
                    if ch != 0 {
                        print!("{}", ch as char);
                        use std::io::{self, Write};
                        std::io::stdout().flush().ok();
                    }
                    self.thr = ch;
                }
            }
            0x01 => { // IER
                if self.lcr & 0x80 == 0 {
                    self.ier = (val & 0x0F) as u8;
                }
            }
            0x02 => { // FCR
                self.fcr = (val & 0xCF) as u8;
            }
            0x03 => { // LCR
                self.lcr = (val & 0xFF) as u8;
            }
            0x04 => { // MCR
                self.mcr = (val & 0x1F) as u8;
            }
            0x07 => { // SCR
                self.scr = (val & 0xFF) as u8;
            }
            0x00 => { // DLL (when DLAB=1)
                if self.lcr & 0x80 != 0 {
                    self.dll = (val & 0xFF) as u8;
                } else {
                    // Writing to THR when DLAB=0
                    let ch = (val & 0xFF) as u8;
                    if ch != 0 {
                        print!("{}", ch as char);
                        use std::io::{self, Write};
                        std::io::stdout().flush().ok();
                    }
                }
            }
            0x01 => { // DLM (when DLAB=1)
                if self.lcr & 0x80 != 0 {
                    self.dlm = (val & 0xFF) as u8;
                }
            }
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
