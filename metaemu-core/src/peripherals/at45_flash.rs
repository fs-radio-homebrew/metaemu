//! AT45 DataFlash controller (528-byte page mode, AT45DB521/528) for flash storage reads and status polling.

use crate::peripherals::{trace_mmio, DmaJob, Peripheral, IrqShare};
use log::{debug, trace, warn};
use std::sync::{Arc, Mutex};

/// AT45 DataFlash peripheral (528-byte page mode, AT45DB521/528)
/// MMIO at 0x0200_0000 (BSP window) - SPI DataFlash controller
/// BSP register map (from stage2_loader observation):
///   0x00  Command register (write: 0xE8=continuous read, 0x03=read, 0x02=write, etc.)
///   0x04  Address register (page<<10 | byte)
///   0x08  Control register
///   0x0C  Data register (read/write with auto-increment)
///   0x10  Status register (alt)
///   0x48  Status register (polled by stage2_loader)
///   0x204 SPI control register (bit-banged by firmware for manual CS/CLK)
pub struct At45Flash {
    base: u32,
    /// Raw flash dump data (8192 pages x 528 bytes)
    data: Vec<u8>,
    /// Current command state
    cmd_state: u8,
    /// Current address being read/written (page<<10 | byte)
    addr: u32,
    /// Buffer for page reads
    page_buffer: [u8; 528],
    /// BSP state machine
    bsp_cmd: u8,
    bsp_busy_cycles: u32,
    /// Counter for bit-bang CS toggles on offset 0x48/0x204
    cs_toggle_count: u32,
    /// IrqShare to generate interrupt when CS toggles enough
    irq_share: Option<Arc<Mutex<IrqShare>>>,
    /// Bit-bang SPI state: write to addr_reg (offset 0x04) toggles clock bit 0
    bitbang_clk_count: u32,
    bitbang_byte_buffer: u8,
    bitbang_ready: bool,
    bitbang_clk_high: bool,
}

impl At45Flash {
    pub fn new(base: u32, data: Vec<u8>) -> Self {
        Self {
            base,
            data,
            cmd_state: 0,
            addr: 0,
            page_buffer: [0u8; 528],
            bsp_cmd: 0,
            bsp_busy_cycles: 0,
            cs_toggle_count: 0,
            irq_share: None,
            bitbang_clk_count: 0,
            bitbang_byte_buffer: 0,
            bitbang_ready: false,
            bitbang_clk_high: false,
        }
    }

    pub fn set_irq_share(&mut self, irq: Arc<Mutex<IrqShare>>) {
        self.irq_share = Some(irq);
    }

    fn at45_addr_to_offset(&self, addr: u32) -> usize {
        // AT45 address = page<<10 | byte
        // dump offset = page*528 + byte
        let page = addr >> 10;
        let byte = addr & 0x3FF;
        (page as usize) * 528 + (byte as usize)
    }

    fn bsp_tick(&mut self) {
        if self.bsp_busy_cycles > 0 {
            self.bsp_busy_cycles -= 1;
        }
    }

    fn bsp_is_ready(&self) -> bool {
        self.bsp_busy_cycles == 0
    }

    fn bsp_execute_command(&mut self) {
        match self.bsp_cmd {
            0xE8 => {
                // Continuous read command - set up for data reads at 0x0C
                self.bsp_busy_cycles = 4; // Simulate command latency
            }
            0x03 => {
                // Read command
                self.bsp_busy_cycles = 10;
            }
            0x02 => {
                // Write command
                self.bsp_busy_cycles = 1;
            }
            _ => {
                if trace_mmio() { eprintln!("[AT45] Unknown BSP command: {:#04x}", self.bsp_cmd); }
            }
        }
        self.bsp_tick();
    }

    fn handle_spi_control_write(&mut self, val: u32) {
        // Firmware bit-bangs SPI CS/CLK at offset 0x204 (or 0x48).
        // Count toggles; after N*2 toggles (N bytes), generate IRQ to unblock.
        self.cs_toggle_count += 1;
        if self.cs_toggle_count >= 200 { // ~100 bytes worth of bit-banging
            if let Some(irq) = &self.irq_share {
                if trace_mmio() { eprintln!("[AT45] CS toggle threshold reached, generating IRQ 5"); }
                irq.lock().unwrap().irq_line(5); // Generate timer IRQ
            }
            self.cs_toggle_count = 0;
        }
    }
}

impl Peripheral for At45Flash {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        self.bsp_tick();
        let offset = addr - self.base;
        Ok(match offset {
            0x00 => 0x01, // Status register - ready (legacy)
            0x04 => {
                // Data register (byte-wide in real HW, but stage2_loader reads 32-bit)
                // Return 4 bytes from current address with auto-increment
                let flash_offset = self.at45_addr_to_offset(self.addr);
                if flash_offset + 4 <= self.data.len() {
                    let val = u32::from_le_bytes([
                        self.data[flash_offset],
                        self.data[flash_offset + 1],
                        self.data[flash_offset + 2],
                        self.data[flash_offset + 3],
                    ]);
                    self.addr = self.addr.wrapping_add(4);
                    if trace_mmio() { eprintln!("[AT45] read32 data addr={:#x} at45_addr={:#x} offset={:#x} val={:#010x}", addr, self.addr - 4, flash_offset, val); }
                    val
                } else {
                    if trace_mmio() { eprintln!("[AT45] read32 data OUT OF BOUNDS at45_addr={:#x}", self.addr); }
                    0
                }
            }
            0x08 => 0, // Control (read returns 0)
            0x0C => {
                // Data register (32-bit read with auto-increment) - used by stage2_loader memcpy
                let flash_offset = self.at45_addr_to_offset(self.addr);
                if flash_offset + 4 <= self.data.len() {
                    let val = u32::from_le_bytes([
                        self.data[flash_offset],
                        self.data[flash_offset + 1],
                        self.data[flash_offset + 2],
                        self.data[flash_offset + 3],
                    ]);
                    self.addr = self.addr.wrapping_add(4);
                    val
                } else {
                    0
                }
            }
            0x10 => if self.bsp_is_ready() || self.bitbang_ready { 0x01 } else { 0x00 }, // Status alt
            0x48 => if self.bsp_is_ready() || self.bitbang_ready { 0x01 } else { 0x00 }, // Status (polled by stage2_loader)
            0x204 => 0, // SPI control register (read returns 0)
            _ => {
                if trace_mmio() { eprintln!("[AT45] read32 addr={:#x} offset={:#x} UNKNOWN", addr, offset); }
                0
            },
        })
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        self.bsp_tick();
        let offset = addr - self.base;
        if trace_mmio() { eprintln!("[AT45] write32 addr={:#x} offset={:#x} val={:#x}", addr, offset, val); }
        match offset {
            0x00 => {
                // Command register
                self.bsp_cmd = val as u8;
                self.bsp_execute_command();
            }
            0x04 => {
                // Address register (page<<10 | byte)
                // Firmware bit-bangs SPI clock by writing bit 0 of addr_reg
                // 1 = clock high, 0 = clock low. Count rising edges.
                let clk = (val & 1) != 0;
                if clk && !self.bitbang_clk_high {
                    // Rising edge: shift in bit (assume data on MOSI is bit 0 of val?)
                    // Firmware puts bit 0 of addr_reg as clock. Data bit is elsewhere.
                    // Simplified: count rising edges, after 8 set ready.
                    self.bitbang_clk_count += 1;
                    if self.bitbang_clk_count >= 8 {
                        self.bitbang_ready = true;
                        if trace_mmio() { eprintln!("[AT45] bit-bang SPI byte complete, ready set"); }
                    }
                    self.bitbang_clk_high = true;
                } else if !clk {
                    self.bitbang_clk_high = false;
                }
                // Also update address register if higher bits changed
                self.addr = val & !1;
            }
            0x08 => {
                // Control register
            }
            0x0C => {
                // Data write (for page program)
                let flash_offset = self.at45_addr_to_offset(self.addr);
                if flash_offset + 4 <= self.data.len() {
                    let bytes = val.to_le_bytes();
                    self.data[flash_offset] = bytes[0];
                    self.data[flash_offset + 1] = bytes[1];
                    self.data[flash_offset + 2] = bytes[2];
                    self.data[flash_offset + 3] = bytes[3];
                    self.addr = self.addr.wrapping_add(4);
                }
            }
            0x48 => {
                // Status register write (firmware bit-bangs CS here too)
                self.handle_spi_control_write(val);
            }
            0x204 => {
                // SPI control register (bit-banged by firmware for manual CS/CLK)
                self.handle_spi_control_write(val);
            }
            _ => {
                if trace_mmio() { eprintln!("[AT45] write32 addr={:#x} offset={:#x} val={:#x} UNKNOWN", addr, offset, val); }
            }
        }
        Ok(())
    }
    fn name(&self) -> &str { "AT45 DataFlash" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x1000 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}