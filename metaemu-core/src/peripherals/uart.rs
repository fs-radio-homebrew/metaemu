//! UART serial peripheral modeling transmit/receive data, status, baud, and control registers.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// UART peripheral for serial debug output
pub struct Uart {
    base: u32,
    tx_data: u32,
    rx_data: u32,
    status: u32,
    control: u32,
    baud: u32,
    /// Line buffer for METAEMU_TRACE_PRINTF (firmware printf output in LLE).
    pf_buf: String,
}

impl Uart {
    pub fn new(base: u32) -> Self {
        Self {
            base,
            tx_data: 0,
            rx_data: 0,
            status: 0x02, // TX ready
            control: 0,
            baud: 115200,
            pf_buf: String::new(),
        }
    }
}

impl Peripheral for Uart {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        match offset {
            0x00 => Ok(self.rx_data), // RX data
            0x04 => Ok(self.status),  // Status
            0x08 => Ok(self.control), // Control
            0x0C => Ok(self.baud),    // Baud rate
            _ => Ok(0),
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        match offset {
            0x00 => {
                // TX data - output character
                let ch = (val & 0xFF) as u8;
                if ch != 0 {
                    print!("{}", ch as char);
                    use std::io::{self, Write};
                    io::stdout().flush().ok();
                }
                // METAEMU_TRACE_PRINTF: buffer the firmware's printf output and
                // emit whole lines with a tag (LLE equivalent of the old HLE
                // printf tracer). Flushes on newline or when the buffer fills.
                if std::env::var("METAEMU_TRACE_PRINTF").is_ok() && ch != 0 {
                    if ch == b'\n' {
                        eprintln!("[PRINTF] {}", self.pf_buf);
                        self.pf_buf.clear();
                    } else if ch == b'\r' {
                        // ignore CR
                    } else {
                        self.pf_buf.push(ch as char);
                        if self.pf_buf.len() >= 200 {
                            eprintln!("[PRINTF] {}", self.pf_buf);
                            self.pf_buf.clear();
                        }
                    }
                }
                self.tx_data = val;
            }
            0x04 => self.status = val,
            0x08 => self.control = val,
            0x0C => self.baud = val,
            _ => {}
        }
        Ok(())
    }

    fn name(&self) -> &str { "UART" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}
