use crate::memory::MemError;
use anyhow::Result;
use log::{debug, trace, warn};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Base trait for all memory-mapped peripherals
pub trait Peripheral: Send + Sync {
    fn read32(&mut self, addr: u32) -> Result<u32, String>;
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String>;
    fn name(&self) -> &str;
    fn base_addr(&self) -> u32;
    fn size(&self) -> u32;
    fn irq_line(&self) -> Option<u32> { None }
}

/// Interrupt controller
pub struct IrqController {
    handlers: HashMap<u32, u32>, // irq -> handler address
    pending: u64,                // bitmask of pending IRQs (up to 64)
    enabled: u64,                // bitmask of enabled IRQs
}

impl IrqController {
    pub fn new() -> Self {
        Self {
            handlers: HashMap::new(),
            pending: 0,
            enabled: 0,
        }
    }

    pub fn register_handler(&mut self, irq: u32, handler_addr: u32) {
        self.handlers.insert(irq, handler_addr);
        debug!("IRQ {} handler registered at {:08X}", irq, handler_addr);
    }

    pub fn get_handler(&self, irq: u32) -> u32 {
        self.handlers.get(&irq).copied().unwrap_or(0)
    }

    pub fn trigger(&mut self, irq: u32) {
        if irq < 64 {
            self.pending |= 1u64 << irq;
            trace!("IRQ {} triggered (pending={:016X})", irq, self.pending);
        }
    }

    pub fn acknowledge(&mut self, irq: u32) {
        if irq < 64 {
            self.pending &= !(1u64 << irq);
        }
    }

    pub fn enable(&mut self, irq: u32) {
        if irq < 64 {
            self.enabled |= 1u64 << irq;
        }
    }

    pub fn disable(&mut self, irq: u32) {
        if irq < 64 {
            self.enabled &= !(1u64 << irq);
        }
    }

    pub fn pending_interrupt(&self, txmaski: u32) -> Option<u32> {
        let masked = self.pending & self.enabled & !(txmaski as u64);
        if masked != 0 {
            // Return lowest priority pending interrupt
            Some(masked.trailing_zeros())
        } else {
            None
        }
    }
}

impl Default for IrqController {
    fn default() -> Self {
        Self::new()
    }
}

/// GPIO Controller (0x04820000)
/// Registers:
///   0x10/0x18/0x20 - Set/Clear/Read bits 0-31
///   0x30/0x38/0x40 - Set/Clear/Read bits 32-63
/// All RMW under TXMASKI critical section
pub struct GpioController {
    base: u32,
    pins: u64,        // 64 GPIO pins
    irq_mask: u64,    // which pins can generate interrupts
}

impl GpioController {
    pub fn new(base: u32) -> Self {
        Self {
            base,
            pins: 0,
            irq_mask: 0,
        }
    }

    pub fn set_pin(&mut self, pin: u32, value: bool) {
        if pin < 64 {
            if value {
                self.pins |= 1u64 << pin;
            } else {
                self.pins &= !(1u64 << pin);
            }
        }
    }

    pub fn get_pin(&self, pin: u32) -> bool {
        if pin < 64 {
            (self.pins >> pin) & 1 != 0
        } else {
            false
        }
    }
}

impl Peripheral for GpioController {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        match offset {
            0x00..=0x0F => Ok(0), // Config registers (not modeled yet)
            0x10 => Ok(self.pins as u32),      // Read low 32
            0x18 => Ok(self.pins as u32),      // Read low 32 (alias)
            0x20 => Ok(self.pins as u32),      // Read low 32 (alias)
            0x30 => Ok((self.pins >> 32) as u32), // Read high 32
            0x38 => Ok((self.pins >> 32) as u32), // Read high 32 (alias)
            0x40 => Ok((self.pins >> 32) as u32), // Read high 32 (alias)
            _ => {
                warn!("GPIO read from unmapped offset {:04X}", offset);
                Ok(0)
            }
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        match offset {
            0x10 => { // Set low 32
                self.pins |= val as u64;
                trace!("GPIO SET low: {:08X} -> pins={:016X}", val, self.pins);
            }
            0x18 => { // Clear low 32
                self.pins &= !(val as u64);
                trace!("GPIO CLR low: {:08X} -> pins={:016X}", val, self.pins);
            }
            0x30 => { // Set high 32
                self.pins |= (val as u64) << 32;
                trace!("GPIO SET high: {:08X} -> pins={:016X}", val, self.pins);
            }
            0x38 => { // Clear high 32
                self.pins &= !((val as u64) << 32);
                trace!("GPIO CLR high: {:08X} -> pins={:016X}", val, self.pins);
            }
            _ => {
                warn!("GPIO write to unmapped offset {:04X} = {:08X}", offset, val);
            }
        }
        Ok(())
    }

    fn name(&self) -> &str { "GPIO Controller" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x1000 }
}

/// Status/Input Registers (0x04800000..0x04803000)
/// 4 lines × 0x1000 stride, bit 0 polled
pub struct InputStatus {
    base: u32,
    lines: [u32; 4],
}

impl InputStatus {
    pub fn new(base: u32) -> Self {
        Self {
            base,
            lines: [0; 4],
        }
    }

    pub fn set_line(&mut self, line: usize, value: u32) {
        if line < 4 {
            self.lines[line] = value;
        }
    }
}

impl Peripheral for InputStatus {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        let line = (offset >> 12) & 3;
        let reg = offset & 0xFFF;

        if reg == 0 {
            Ok(self.lines[line as usize])
        } else {
            Ok(0)
        }
    }

    fn write32(&mut self, _addr: u32, _val: u32) -> Result<(), String> {
        // Read-only
        Ok(())
    }

    fn name(&self) -> &str { "Input Status" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x3000 }
}

/// Front Panel Serial Engine (0x02040000 / 0x02041200)
/// Handles OLED display (3 data lanes) and key readback
pub struct FrontPanelSerial {
    base: u32,
    // Display
    framebuffer: [u8; 128 * 64 / 8], // 128x64 1bpp
    fb_dirty: bool,
    // Key readback
    key_queue: Vec<u8>,
    key_shift_reg: u32,
    key_bits_remaining: u32,
    // Registers
    ctrl: u32,
    status: u32,
    config: u32,
    count: u32,
    lane_data: [u32; 3], // 0x1204, 0x1208, 0x120C
}

impl FrontPanelSerial {
    pub fn new(base: u32) -> Self {
        Self {
            base,
            framebuffer: [0; 128 * 64 / 8],
            fb_dirty: false,
            key_queue: Vec::new(),
            key_shift_reg: 0,
            key_bits_remaining: 0,
            ctrl: 0,
            status: 0,
            config: 0,
            count: 0,
            lane_data: [0; 3],
        }
    }

    pub fn framebuffer(&self) -> &[u8] {
        &self.framebuffer
    }

    pub fn framebuffer_mut(&mut self) -> &mut [u8] {
        self.fb_dirty = true;
        &mut self.framebuffer
    }

    pub fn is_dirty(&self) -> bool {
        self.fb_dirty
    }

    pub fn clear_dirty(&mut self) {
        self.fb_dirty = false;
    }

    pub fn push_key(&mut self, key: u8) {
        self.key_queue.push(key);
    }

    pub fn push_encoder(&mut self, delta: i8) {
        // Encode as two key events for CW/CCW
        if delta > 0 {
            self.key_queue.push(0x80); // Encoder CW
        } else {
            self.key_queue.push(0x81); // Encoder CCW
        }
    }

    pub fn push_volume(&mut self, delta: i8) {
        if delta > 0 {
            self.key_queue.push(0x82); // Volume up
        } else {
            self.key_queue.push(0x83); // Volume down
        }
    }
}

impl Peripheral for FrontPanelSerial {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        match offset {
            0x1010 => Ok(self.ctrl),      // Control
            0x101C => Ok(self.ctrl),      // Control alias
            0x1024 => Ok(self.status),    // Enable/status
            0x1200 => Ok(self.count),     // Count
            0x1204 => Ok(self.lane_data[0]), // Lane 0 data
            0x1208 => Ok(self.lane_data[1]), // Lane 1 data
            0x120C => Ok(self.lane_data[2]), // Lane 2 data
            0x1210 => { // Read data (key readback)
                if self.key_bits_remaining > 0 {
                    let bit = (self.key_shift_reg >> 31) & 1;
                    self.key_shift_reg <<= 1;
                    self.key_bits_remaining -= 1;
                    Ok(bit)
                } else if let Some(key) = self.key_queue.pop() {
                    // Load 7-bit key code (MSB first)
                    self.key_shift_reg = (key as u32) << 25; // 7 bits at top
                    self.key_bits_remaining = 7;
                    let bit = (self.key_shift_reg >> 31) & 1;
                    self.key_shift_reg <<= 1;
                    self.key_bits_remaining -= 1;
                    Ok(bit)
                } else {
                    Ok(0) // No key pending
                }
            }
            0x1214 => Ok(self.status),    // Read status
            0x1300 => Ok(self.config),    // Config
            0x1340 => Ok(self.config),    // Config alias
            0x1344 => Ok(0x01),           // Wait/status - bit 0 = ready
            _ => {
                trace!("FrontPanel read unmapped offset {:04X}", offset);
                Ok(0)
            }
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        match offset {
            0x1010 | 0x101C => { // Control
                self.ctrl = val;
                trace!("FrontPanel CTRL = {:08X}", val);
            }
            0x1024 => { // Enable
                self.status = val;
                trace!("FrontPanel ENABLE = {:08X}", val);
            }
            0x1200 => { // Count
                self.count = val;
            }
            0x1204 => { self.lane_data[0] = val; }
            0x1208 => { self.lane_data[1] = val; }
            0x120C => { self.lane_data[2] = val; }
            0x1300 | 0x1340 => { // Config
                self.config = val;
            }
            0x1210 => { // Write data (display shift-out)
                // In real HW, this shifts data out to OLED
                // For emulation, we could accumulate into framebuffer
                trace!("FrontPanel TX data: {:08X}", val);
            }
            _ => {
                trace!("FrontPanel write unmapped offset {:04X} = {:08X}", offset, val);
            }
        }
        Ok(())
    }

    fn name(&self) -> &str { "Front Panel Serial Engine" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x10000 }
}

/// Timer peripheral (for krn_udelay and scheduler tick)
pub struct Timer {
    base: u32,
    counter: u32,
    reload: u32,
    control: u32,
    irq: u32,
}

impl Timer {
    pub fn new(base: u32, irq: u32) -> Self {
        Self {
            base,
            counter: 0,
            reload: 0,
            control: 0,
            irq,
        }
    }

    pub fn tick(&mut self, cycles: u32) -> bool {
        if self.control & 1 != 0 { // enabled
            if self.counter >= cycles {
                self.counter -= cycles;
            } else {
                self.counter = self.reload;
                return true; // Interrupt
            }
        }
        false
    }
}

impl Peripheral for Timer {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        match offset {
            0x00 => Ok(self.counter),
            0x04 => Ok(self.reload),
            0x08 => Ok(self.control),
            _ => Ok(0),
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        match offset {
            0x00 => self.counter = val,
            0x04 => self.reload = val,
            0x08 => self.control = val,
            _ => {}
        }
        Ok(())
    }

    fn name(&self) -> &str { "Timer" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
    fn irq_line(&self) -> Option<u32> { Some(self.irq) }
}

/// MEOS Thread Control (0x04000040)
/// SETD [0x400040], D1RtP seen in critical sections
pub struct MeosThreadControl {
    base: u32,
    rtps: [u32; 4], // Return address per thread
}

impl MeosThreadControl {
    pub fn new(base: u32) -> Self {
        Self {
            base,
            rtps: [0; 4],
        }
    }
}

impl Peripheral for MeosThreadControl {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        if offset == 0x40 {
            // Return current thread's RTP (simplified)
            Ok(0)
        } else {
            Ok(0)
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        if offset == 0x40 {
            // SETD [0x400040], D1RtP - save return address for current thread
            trace!("MEOS Thread Control: SETD [0x400040] = {:08X}", val);
        }
        Ok(())
    }

    fn name(&self) -> &str { "MEOS Thread Control" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
}

/// Scheduler Kick (0x04000100)
/// Written at every context switch
pub struct SchedulerKick {
    base: u32,
}

impl SchedulerKick {
    pub fn new(base: u32) -> Self {
        Self { base }
    }
}

impl Peripheral for SchedulerKick {
    fn read32(&mut self, _addr: u32) -> Result<u32, String> {
        Ok(0)
    }

    fn write32(&mut self, _addr: u32, _val: u32) -> Result<(), String> {
        // Scheduler kick - no-op in emulation
        trace!("Scheduler kick");
        Ok(())
    }

    fn name(&self) -> &str { "Scheduler Kick" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
}

/// Chip ID / Revision (0x04830000)
/// Read by KRN_startOS to check core revision
pub struct ChipId {
    base: u32,
    id: u32,
    revision: u32,
}

impl ChipId {
    pub fn new(base: u32, id: u32, revision: u32) -> Self {
        Self { base, id, revision }
    }
}

impl Peripheral for ChipId {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        match offset {
            0x00 => Ok(self.id),
            0x30 => Ok(self.revision), // 0x04830030 - clock/subsystem enable
            _ => Ok(0),
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        if offset == 0x30 {
            // Clock enable write
            trace!("ChipID: Clock enable write {:08X}", val);
        }
        Ok(())
    }

    fn name(&self) -> &str { "Chip ID / Revision" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x1000 }
}

/// MCP/DSP Host Port (0x02041000)
/// Indirect memory access to DSP/MCP
pub struct McpHostPort {
    base: u32,
    addr_reg: u32,
    data_reg: u32,
    config: u32,
}

impl McpHostPort {
    pub fn new(base: u32) -> Self {
        Self {
            base,
            addr_reg: 0,
            data_reg: 0,
            config: 0,
        }
    }
}

impl Peripheral for McpHostPort {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        match offset {
            0x00 => Ok(self.addr_reg),
            0x04 => Ok(self.data_reg),
            0x10 => Ok(self.config),
            0x1300 => Ok(self.config),
            0x1344 => Ok(0x01), // Status ready
            _ => Ok(0),
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        match offset {
            0x00 => self.addr_reg = val,
            0x04 => self.data_reg = val,
            0x10 | 0x1300 => self.config = val,
            _ => {}
        }
        Ok(())
    }

    fn name(&self) -> &str { "MCP/DSP Host Port" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x10000 }
}

/// Factory to create all peripherals for 0037/0286
/// Peripherals for the 0037 flash boot. Only blocks whose behaviour is known are
/// modelled; every other MMIO access goes to the CPU's generic register store
/// (logged on first access). The 0286 front-panel model is not used here.
pub fn create_peripherals_0037() -> Vec<Arc<Mutex<dyn Peripheral>>> {
    use std::sync::Arc;
    use std::sync::Mutex;

    vec![
        Arc::new(Mutex::new(ChipId::new(0x04830000, 0x20103, 0x20103))), // Chorus 3
        Arc::new(Mutex::new(MeosThreadControl::new(0x04000040))),
        Arc::new(Mutex::new(SchedulerKick::new(0x04000100))),
    ]
}

/// UART peripheral for serial debug output
pub struct Uart {
    base: u32,
    tx_data: u32,
    rx_data: u32,
    status: u32,
    control: u32,
    baud: u32,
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
}

pub fn create_peripherals_0286() -> Vec<Arc<Mutex<dyn Peripheral>>> {
    create_peripherals_0037() // Same for now
}