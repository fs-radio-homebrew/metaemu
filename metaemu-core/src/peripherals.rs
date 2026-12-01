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
    /// Optional shared handle to the system IRQ controller.
    fn irq_controller(&self) -> Option<Arc<Mutex<SystemIrqController>>> { None }
    /// Optional shared handle to the FSB channel/message engine.
    fn fsb(&self) -> Option<Arc<Mutex<FsbEngine>>> { None }
    /// Downcast support for accessing concrete peripheral types
    fn as_any(&self) -> &dyn std::any::Any;
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any;
    /// Optional framebuffer for display peripherals
    fn framebuffer(&self) -> Option<&[u8]> { None }
    fn framebuffer_mut(&mut self) -> Option<&mut [u8]> { None }
    /// Bus-master hook: a DMA transfer armed by the last register write.
    /// The bus (Memory) executes it: reads `tx_len` bytes at `tx_addr`, calls
    /// `dma_exchange`, writes the result at `rx_addr`, then `dma_complete`.
    fn take_dma(&mut self) -> Option<DmaJob> { None }
    /// Bus-master word writes produced by the last register access.
    fn take_bus_writes(&mut self) -> Vec<(u32, u32)> { Vec::new() }
    fn dma_exchange(&mut self, _job: &DmaJob, _tx: &[u8]) -> Vec<u8> { Vec::new() }
    fn dma_complete(&mut self, _job: &DmaJob) {}
}

/// One DMA channel transfer. `to_periph`: memory -> peripheral (the bus reads
/// `len` bytes at `addr` and hands them over); otherwise peripheral -> memory
/// (the peripheral returns `len` bytes the bus writes at `addr`).
#[derive(Debug, Clone, Copy)]
pub struct DmaJob {
    pub ch: usize,
    pub addr: u32,
    pub len: u32,
    pub to_periph: bool,
    /// Peripheral select word written to channel +0x08 (e.g. 0x01010CD8 = SPI1).
    pub periph: u32,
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
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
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
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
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
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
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
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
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
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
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
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}

/// Chip ID / Revision (0x04830000)
/// Read by KRN_startOS to check core revision
pub struct ChipId {
    base: u32,
    id: u32,
    revision: u32,
    /// Core-memory access port (+0x308 data, +0x310 control, +0x318 status),
    /// used by image B (0xE0000280) to load code into the META core SRAM:
    ///   ctrl bit1 = write, bits[27:20] = bank (0x10+k -> 0x80000000+k*64K),
    ///   bits[15:2] = word address; each data write stores one word and
    ///   auto-increments; status bit0 = ready.
    port_ctrl: u32,
    port_addr: u32,
    bus_writes: Vec<(u32, u32)>,
}

impl ChipId {
    pub fn new(base: u32, id: u32, revision: u32) -> Self {
        Self { base, id, revision, port_ctrl: 0, port_addr: 0, bus_writes: Vec::new() }
    }
    fn port_target(ctrl: u32) -> u32 {
        let bank = (ctrl >> 20) & 0xFF;
        0x8000_0000u32.wrapping_add(bank.wrapping_sub(0x10) << 16) | (ctrl & 0xFFFC)
    }
}

impl Peripheral for ChipId {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        match offset {
            0x00 => Ok(self.id),
            0x30 => Ok(self.revision), // 0x04830030 - clock/subsystem enable
            0x310 => Ok(self.port_ctrl),
            0x318 => Ok(1), // core-memory port ready (transfers complete immediately)
            _ => Ok(0),
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        match offset {
            0x310 => { self.port_ctrl = val; self.port_addr = Self::port_target(val); }
            0x308 if self.port_ctrl & 2 != 0 => {
                self.bus_writes.push((self.port_addr, val));
                // Auto-increment inside the 64 KiB bank window.
                self.port_addr = (self.port_addr & !0xFFFF) | (self.port_addr.wrapping_add(4) & 0xFFFF);
            }
            _ => {}
        }
        if offset == 0x30 {
            // Clock enable write
            trace!("ChipID: Clock enable write {:08X}", val);
        }
        Ok(())
    }

    fn take_bus_writes(&mut self) -> Vec<(u32, u32)> { std::mem::take(&mut self.bus_writes) }
    fn name(&self) -> &str { "Chip ID / Revision" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x1000 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}

/// Function pointer table at 0x04000000.
/// The firmware writes the base address 0x04000000 to register 0x02047150
/// and then populates/reads function pointers at 0x04000004, 0x04000008, etc.
/// Workaround: firmware writes all entries to offset 0; auto-increment write pointer.
pub struct FunctionTable {
    base: u32,
    data: Vec<u32>,
    write_idx: usize,
}

impl FunctionTable {
    pub fn new(base: u32, size: u32) -> Self {
        Self { base, data: vec![0u32; (size / 4) as usize], write_idx: 0 }
    }
}

impl Peripheral for FunctionTable {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = (addr - self.base) / 4;
        if (offset as usize) < self.data.len() {
            let val = self.data[offset as usize];
            if offset >= 15 && offset <= 24 {
                eprintln!("[FunctionTable] Read display idx={} (addr={:#x}) = {:#x}", offset, addr, val);
            }
            Ok(val)
        } else {
            eprintln!("[FunctionTable] Read offset={} (addr={:#x}) = 0 (out of bounds)", offset, addr);
            Ok(0)
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = (addr - self.base) / 4;
        if (offset as usize) < self.data.len() {
            // Workaround: firmware writes all entries to base address (offset 0).
            // Auto-increment write index to populate sequential slots.
            let idx = if offset == 0 && self.write_idx > 0 {
                self.write_idx
            } else {
                offset as usize
            };
            if idx < self.data.len() {
                self.data[idx] = val;
                if offset == 0 {
                    self.write_idx = (self.write_idx + 1).min(self.data.len() - 1);
                }
            }
            eprintln!("[FunctionTable] Write offset={} -> idx={} (addr={:#x}) = {:#x}", offset, idx, addr, val);
        }
        Ok(())
    }

    fn name(&self) -> &str { "Function Pointer Table" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { (self.data.len() * 4) as u32 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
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
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}

/// Factory to create all peripherals for 0037/0286
/// Peripherals for the 0037 flash boot. Only blocks whose behaviour is known are
/// modelled; every other MMIO access goes to the CPU's generic register store
/// (logged on first access). The 0286 front-panel model is not used here.
pub fn create_peripherals_0037(irq_share: Option<Arc<Mutex<SystemIrqController>>>) -> Vec<Arc<Mutex<dyn Peripheral>>> {
    use std::sync::Arc;
    use std::sync::Mutex;

    let irq = irq_share.unwrap_or_else(|| Arc::new(Mutex::new(SystemIrqController::new())));
    let fsb = Arc::new(Mutex::new(FsbEngine::new(irq.clone())));
    
    // Load AT45 flash dump - try multiple paths for Windows compatibility
    let flash_path = std::env::var("METAEMU_FLASH_PATH").unwrap_or_else(|_| {
        // Try current directory first (Windows), then relative path (Linux)
        let candidates = [
            "Roberts istream2 at45db 528 22nov24.BIN",
            "../dump/Roberts istream2 at45db 528 22nov24.BIN",
            "dump/Roberts istream2 at45db 528 22nov24.BIN",
        ];
        for candidate in &candidates {
            if std::path::Path::new(candidate).exists() {
                return candidate.to_string();
            }
        }
        // Fallback to original path
        "../dump/Roberts istream2 at45db 528 22nov24.BIN".to_string()
    });
    let flash_data = std::fs::read(&flash_path).unwrap_or_else(|e| {
        panic!("Failed to read flash dump from {}: {}", flash_path, e);
    });
    
    fsb.lock().unwrap().attach_at45(flash_data.clone());
    let spi1_bus = fsb.lock().unwrap().spi1_bus();
    let mut peripherals: Vec<Arc<Mutex<dyn Peripheral>>> = vec![
        Arc::new(Mutex::new(CoreMemPort::new(0x0483_0000))),
        Arc::new(Mutex::new(Spi1Master::new(0x0204_3300, spi1_bus))),
        Arc::new(Mutex::new(FunctionTable::new(0x0400_0000, 0x400))), // Function pointer table at 0x04000000 (set via 0x02047150)
        Arc::new(Mutex::new(ChipId::new(0x0483_0000, 0x20103, 0x20103))), // Chorus 3
        Arc::new(Mutex::new(IrqShare(irq.clone()))),
        Arc::new(Mutex::new(FsbShare(fsb))),
        Arc::new(Mutex::new(MeosThreadControl::new(0x0400_0040))),
        Arc::new(Mutex::new(SchedulerKick::new(0x0400_0100))),
        Arc::new(Mutex::new(Uart::new(0x0204_0000))), // serial debug (0037)
        Arc::new(Mutex::new(DisplayController::new(0x0206_2000))), // front panel display
        Arc::new(Mutex::new(At45Flash::new(0x0200_0000, flash_data))), // AT45 DataFlash at 0x02000000
    ];
    if std::env::var_os("METAEMU_IRQ_SELFTEST").is_some() {
        peripherals.push(Arc::new(Mutex::new(IrqSelfTest::new())));
    }
    if std::env::var_os("METAEMU_BLACKBOX").is_some() {
        peripherals.push(Arc::new(Mutex::new(BlackboxDevice::new())));
    }
    peripherals
}

/// AT45 DataFlash peripheral (528-byte page mode, AT45DB521/528)
/// MMIO at 0x0200_0000 (BSP window) - SPI DataFlash controller
pub struct At45Flash {
    base: u32,
    /// Raw flash dump data (8192 pages x 528 bytes)
    data: Vec<u8>,
    /// Current command state
    cmd_state: u8,
    /// Current address being read/written
    addr: u32,
    /// Buffer for page reads
    page_buffer: [u8; 528],
}

impl At45Flash {
    pub fn new(base: u32, data: Vec<u8>) -> Self {
        Self {
            base,
            data,
            cmd_state: 0,
            addr: 0,
            page_buffer: [0u8; 528],
        }
    }

    fn at45_addr_to_offset(&self, addr: u32) -> usize {
        // AT45 address = page<<10 | byte
        // dump offset = page*528 + byte
        let page = addr >> 10;
        let byte = addr & 0x3FF;
        (page as usize) * 528 + (byte as usize)
    }
}

impl Peripheral for At45Flash {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        match offset {
            0x00 => Ok(0x01), // Status register - ready
            0x04 => {
                // Data register - return byte at current address
                let offset = self.at45_addr_to_offset(self.addr);
                if offset < self.data.len() {
                    let val = self.data[offset] as u32;
                    self.addr = self.addr.wrapping_add(1);
                    eprintln!("[AT45] read32 addr={:#x} at45_addr={:#x} offset={:#x} val={:#04x}", addr, self.addr, offset, val);
                    Ok(val)
                } else {
                    eprintln!("[AT45] read32 addr={:#x} at45_addr={:#x} offset={:#x} OUT OF BOUNDS", addr, self.addr, offset);
                    Ok(0)
                }
            }
            0x08 => Ok(0), // Status
            _ => {
                eprintln!("[AT45] read32 addr={:#x} offset={:#x} UNKNOWN", addr, offset);
                Ok(0)
            },
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        match offset {
            0x00 => { /* Command register */ }
            0x04 => { self.addr = val; } // Address register
            0x08 => { } // Control
            _ => {}
        }
        Ok(())
    }

    fn name(&self) -> &str { "AT45 DataFlash" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x1000 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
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
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}

/// Front-panel OLED display controller at 0x02062000 (Chorus 3).
/// The firmware initializes it by writing a sequence of commands to registers
/// and then writes a vector of function pointers (interrupt handlers) to
/// 0x04000000. We model a minimal state machine that accepts the init sequence.
/// Includes a 128x64 1bpp framebuffer for rendering.
pub struct DisplayController {
    base: u32,
    /// 1bpp framebuffer: 128x64 = 1024 bytes
    framebuffer: Vec<u8>,
    /// Command register
    cmd_reg: u32,
    /// Data register
    data_reg: u32,
    /// Status register
    status_reg: u32,
}

impl DisplayController {
    pub fn new(base: u32) -> Self {
        Self {
            base,
            framebuffer: vec![0u8; 1024], // 128x64/8
            cmd_reg: 0,
            data_reg: 0,
            status_reg: 0x01, // Ready
        }
    }
}

impl Peripheral for DisplayController {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = addr - self.base;
        match offset {
            0x00 => Ok(self.status_reg),
            0x04 => Ok(self.cmd_reg),
            0x08 => Ok(self.data_reg),
            0x0C => Ok(self.framebuffer.len() as u32),
            _ => Ok(0),
        }
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = addr - self.base;
        match offset {
            0x00 => { self.status_reg = val; }
            0x04 => {
                self.cmd_reg = val;
                // Simple command handling (SSD1309-like)
                match val {
                    0xAE => { self.status_reg &= !0x01; } // Display off
                    0xAF => { self.status_reg |= 0x01; }  // Display on
                    0x20 => { } // Memory mode
                    0xA0..=0xA1 => { } // Segment remap
                    0xC0..=0xC8 => { } // COM scan direction
                    0xDA => { } // COM pins
                    0x81 => { } // Contrast
                    0xD5 => { } // Clock divide
                    0xD9 => { } // Pre-charge
                    0xDB => { } // VCOM detect
                    0x2E => { } // Stop scroll
                    0x2F => { } // Start scroll
                    _ => { }
                }
            }
            0x08 => { self.data_reg = val; }
            _ => {}
        }
        Ok(())
    }

    fn name(&self) -> &str { "Display Controller (NE8251 OLED)" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn framebuffer(&self) -> Option<&[u8]> { Some(&self.framebuffer) }
    fn framebuffer_mut(&mut self) -> Option<&mut [u8]> { Some(&mut self.framebuffer) }
}

impl DisplayController {
    /// Render framebuffer as ASCII art (128x64 1bpp)
    pub fn render_ascii(&self) -> String {
        let mut out = String::new();
        out.push_str("+----------------------------------------------------------------+
");
        for page in 0..8 {
            out.push_str("|");
            for col in 0..128 {
                let byte_idx = page * 16 + col;
                let bit = 7; // MSB = top pixel in page
                let on = (self.framebuffer[byte_idx] >> bit) & 1 != 0;
                out.push(if on { '#' } else { ' ' });
            }
            out.push_str("|
");
        }
        out.push_str("+----------------------------------------------------------------+
");
        out
    }
}

pub fn create_peripherals_0286(irq_share: Option<Arc<Mutex<SystemIrqController>>>) -> Vec<Arc<Mutex<dyn Peripheral>>> {
    create_peripherals_0037(irq_share)
}
/// System interrupt/trigger controller at 0x04820000.
///
/// Layout as used by the 0037 firmware (IRQ_ATTACH at 0x8003BD70, verified
/// from its MMIO accesses):
/// - `HWSTATEXT`  0x04820010 + bank*8: pending, write-1-to-clear;
/// - 0x04820030 + bank*8: per-IRQ enable set by IRQ_ATTACH (IRQ 9 -> 0x30
///   bit 9, IRQ 37/38 -> 0x38 bits 5/6, IRQ 81 -> 0x40 bit 17). Linux names
///   this HWLEVELEXT; the firmware never touches 0x50 (HWMASKEXT), so both are
///   treated as enables. ASSUME until the level/edge sense is identified;
/// - `HWVECnEXT`  0x04820700 + bank*0x1000 + (irq%32)*8: the META trigger
///   number on the owning thread. The firmware writes 4 from thread 0 and
///   unmasks TXMASKI bit 4 on T0 / bit 6 on T2, so trigger 4+t belongs to
///   hardware thread t.
/// Level sources stay pending until released; edge sources latch until
/// acknowledged. Without a device source nothing fires on its own.
#[derive(Default)]
pub struct SystemIrqController {
    /// Pending external triggers: IRQ n is bit n (128 sources).
    pending: u128,
    /// Level source state, indexed by IRQ number.
    level: u128,
    level_sense: u128,
    enabled: u128,
    /// HWVECnEXT: trigger vector (low 4 bits) and target thread (bits 31:16).
    vector: Vec<u32>,
    meta_status: [u32; 4],
}

impl SystemIrqController {
    pub fn new() -> Self {
        Self { vector: vec![0; 128], ..Default::default() }
    }

    /// Assert an external IRQ from a device. `level` holds the source active
    /// until `set_level(irq, false)`; edge sources pulse it.
    pub fn trigger(&mut self, irq: u32) { self.set_level(irq, true); }
    pub fn set_level(&mut self, irq: u32, active: bool) {
        if irq >= 128 { return; }
        if active && (!self.level & (1u128 << irq) != 0 || self.level_sense & (1u128 << irq) == 0) {
            self.pending |= 1u128 << irq;
        }
        self.level = (self.level & !(1u128 << irq)) | ((active as u128) << irq);
    }
    fn bank_mask(&self, bank: usize) -> u32 {
        let lo = (bank * 32) as u128;
        ((self.pending | self.level) >> lo) as u32
    }
    fn set_bank(&mut self, bank: usize, v: u32, is_pending: bool) {
        let lo = (bank * 32) as u128;
        let mask = (v as u128) << lo;
        if is_pending { self.pending &= !mask; } // write-1-to-clear
        else { self.level = (self.level & !mask) | mask; }
    }

    pub fn selftest_ready(&self) -> bool {
        self.enabled & (1u128 << 33) != 0 && self.vector[33] & 0xF != 0
    }
    /// IRQ number for a HWVECnEXT address (banked: +0x1000 per 32 IRQs).
    fn vec_irq(addr: u32) -> Option<usize> {
        if !(0x0482_0700..0x0482_3800).contains(&addr) { return None; }
        let off = addr - 0x0482_0700;
        let (bank, within) = (off / 0x1000, off % 0x1000);
        (within < 0x100 && within % 8 == 0).then(|| (bank * 32 + within / 8) as usize)
    }
    /// Deliver enabled, pending triggers to their META threads.
    pub fn deliver(&self, threads: &mut [crate::ThreadContext]) -> usize {
        let mut delivered = 0;
        for irq in 0..128u32 {
            if self.pending & (1u128 << irq) == 0 || self.enabled & (1u128 << irq) == 0 { continue; }
            let trig = self.vector[irq as usize] & 0xF;
            if !(4..8).contains(&trig) { continue; }
            let thread = (trig - 4) as usize;
            if thread >= threads.len() || !threads[thread].running { continue; }
            // External triggers are interrupt-level triggers (TXSTATI).
            threads[thread].regs.tr[2] |= 1u32 << trig;
            delivered += 1;
        }
        delivered
    }
}

impl Peripheral for SystemIrqController {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let v = match addr {
            0x0482_0000 => self.meta_status.iter().enumerate().fold(0, |v, (i, &s)| v | s << (i * 4)),
            0x0482_0010..=0x0482_0028 => self.bank_mask(((addr - 0x0482_0010) / 8) as usize),
            0x0482_0030..=0x0482_0048 => (self.level_sense >> (((addr - 0x0482_0030) / 8) * 32)) as u32,
            0x0482_0050..=0x0482_0068 => (self.enabled >> (((addr - 0x0482_0050) / 8) * 32)) as u32,
            a if Self::vec_irq(a).is_some() => self.vector[Self::vec_irq(a).unwrap()],
            _ => return Err(format!("unmodelled system IRQ register {:#x}", addr)),
        };
        trace!("system IRQ read [{:#x}] -> {:#x}", addr, v);
        Ok(v)
    }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        match addr {
            0x0482_0000 => {
                for t in 0..4 { self.meta_status[t] = (self.meta_status[t] & !(0xF << (t * 4))) | ((val >> (t * 4)) & 0xF); }
            }
            0x0482_0010..=0x0482_0028 => self.set_bank(((addr - 0x0482_0010) / 8) as usize, val, true),
            0x0482_0030..=0x0482_0048 => {
                let bank = ((addr - 0x0482_0030) / 8) as usize;
                self.level_sense = (self.level_sense & !(0xFFFFFFFFu128 << (bank * 32))) | ((val as u128) << (bank * 32));
                self.enabled = (self.enabled & !(0xFFFFFFFFu128 << (bank * 32))) | ((val as u128) << (bank * 32));
            }
            0x0482_0050..=0x0482_0068 => {
                let bank = ((addr - 0x0482_0050) / 8) as usize;
                self.enabled = (self.enabled & !(0xFFFFFFFFu128 << (bank * 32))) | ((val as u128) << (bank * 32));
            }
            a if Self::vec_irq(a).is_some() => {
                let irq = Self::vec_irq(a).unwrap();
                self.vector[irq] = val;
                debug!("IRQ {} routed to trigger {} (thread {})", irq, val & 0xF, (val & 0xF).wrapping_sub(4));
            }
            _ => return Err(format!("unmodelled system IRQ register {:#x}", addr)),
        }
        Ok(())
    }
    fn name(&self) -> &str { "System interrupt controller" }
    fn irq_controller(&self) -> Option<Arc<Mutex<SystemIrqController>>> { None }
    fn base_addr(&self) -> u32 { 0x0482_0000 }
    fn size(&self) -> u32 { 0x3800 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}

/// FSB (Frontier Streaming Bus) channel/message engine at 0x02001000.
///
/// The META core and the audio DSP/MCP exchange FSB frames through this engine;
/// the class-20/43 ports (0x02017000/0x02019000) are endpoints on it. Layout
/// (per channel, stride 0x20), recovered from the 0286 decompile (see
/// docs/FSB.md):
///   +0x00  data word    (RX: read pops the FIFO; TX: write captured)
///   +0x04  config/ctrl  (status bit 0x10000 = ready/idle)
///   +0x08  extra ctrl
///   +0x0C  status       (0x20000 = RX data pending; 0x100000/0x200000 flags;
///                        read-masked to those three bits; value 0x32 = error)
///   +0x10  cleared at init
/// A received frame is a run of data words terminated as the firmware's frame
/// parser (FUN_800384fc) expects. `inject` pushes a frame onto a channel, sets
/// the RX-pending status and raises the owning IRQ; nothing is synthesised on
/// its own.
pub const FSB_CH_STAT_RX: u32 = 0x00020000;
pub const FSB_CH_STAT_100000: u32 = 0x00100000;
pub const FSB_CH_STAT_200000: u32 = 0x00200000;
pub const FSB_CH_STAT_MASK: u32 = 0x00320000;
pub const FSB_CH_STAT_ERROR: u32 = 0x00000032;
pub const FSB_CH_CTRL_READY: u32 = 0x0001_0000;
pub const FSB_CH_CTRL_RESET: u32 = 0x0008_0000;
pub const FSB_CH_CTRL_ENABLE: u32 = 0x8000_0000;
// Back-compat aliases (unused after refactor).
pub const FSB_RX_PENDING: u32 = FSB_CH_STAT_RX;
pub const FSB_READY: u32 = FSB_CH_CTRL_READY;

#[derive(Default, Clone)]
struct FsbChannel {
    config: u32,
    ctrl: u32,
    status: u32,
    reg10: u32,
    rx: std::collections::VecDeque<u32>,
    tx_last: u32,
    /// DMA view of the same channel: +0x00 memory address, raw +0x04 word
    /// (len[15:0], start bit16, direction bits[27:24]: 0x0 mem->periph,
    /// 0x4 periph->mem), completion latched as status 0x20000.
    addr: u32,
    ctrl_raw: u32,
    dma_done: bool,
}

pub struct FsbEngine {
    chans: Vec<FsbChannel>,
    irq: Arc<Mutex<SystemIrqController>>,
    /// SPI1 slave: AT45 DataFlash (raw 528-byte-page dump), reached by DMA.
    at45: Option<Vec<u8>>,
    /// SPI1 bus state shared with the SPI1 master registers.
    spi1: Arc<Mutex<Spi1Bus>>,
}

/// SPI1 shared state: programmed receive count (master +0x04 = count-1) and
/// the RX FIFO filled by the slave while CS is low; drained by RX DMA and by
/// PIO reads of master +0x60.
#[derive(Default)]
pub struct Spi1Bus {
    pub count: u32,
    pub rx: std::collections::VecDeque<u8>,
}

/// DMA peripheral-select word for the SPI1 master (0x02043300), observed in
/// image B's AT45 read path.
pub const DMA_PERIPH_SPI1: u32 = 0x0101_0CD8;

impl FsbEngine {
    pub fn new(irq: Arc<Mutex<SystemIrqController>>) -> Self {
        // 0x02001000..0x02001200 spans 16 channels of 0x20 bytes.
        Self { chans: vec![FsbChannel::default(); 16], irq, at45: None, spi1: Arc::new(Mutex::new(Spi1Bus::default())) }
    }

    fn index(addr: u32) -> Option<(usize, usize)> {
        if !(0x0200_1000..0x0200_1200).contains(&addr) { return None; }
        let o = (addr - 0x0200_1000) as usize;
        (o % 4 == 0).then(|| (o / 0x20, (o % 0x20) / 4))
    }

    /// Live status: the stored sticky bits plus RX-pending while the FIFO holds
    /// data. The firmware masks this to {0x20000, 0x100000, 0x200000}.
    fn status(&self, ch: usize) -> u32 {
        let c = &self.chans[ch];
        let mut s = c.status;
        if c.rx.is_empty() && !c.dma_done { s &= !FSB_CH_STAT_RX; } else { s |= FSB_CH_STAT_RX; }
        s
    }

    pub fn attach_at45(&mut self, data: Vec<u8>) { self.at45 = Some(data); }
    pub fn spi1_bus(&self) -> Arc<Mutex<Spi1Bus>> { self.spi1.clone() }

    /// The first started, not yet completed channel (start = ctrl bit16).
    fn pending_dma(&self) -> Option<DmaJob> {
        let ch = (0..self.chans.len()).find(|&i| { let c = &self.chans[i]; c.ctrl_raw & 0x1_0000 != 0 && !c.dma_done })?;
        let c = &self.chans[ch];
        Some(DmaJob { ch, addr: c.addr, len: c.ctrl_raw & 0xFFFF, to_periph: c.ctrl_raw & 0x0400_0000 == 0, periph: c.config })
    }

    /// SPI1 + AT45. TX: the command phase; the slave answers with the
    /// programmed count (master +0x04 + 1) of bytes into the RX FIFO.
    /// RX: drain `len` bytes from the FIFO.
    fn spi_exchange(&self, job: &DmaJob, tx: &[u8]) -> Vec<u8> {
        if job.periph != DMA_PERIPH_SPI1 { return if job.to_periph { Vec::new() } else { vec![0xFF; job.len as usize] }; }
        let mut bus = self.spi1.lock().unwrap();
        if job.to_periph {
            if let (Some(f), false) = (&self.at45, tx.is_empty()) {
                let n = bus.count as usize + 1;
                bus.rx = At45Slave::respond(f, tx, n).into();
            }
            Vec::new()
        } else {
            (0..job.len).map(|_| bus.rx.pop_front().unwrap_or(0xFF)).collect()
        }
    }

    pub fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let Some((ch, reg)) = Self::index(addr) else { return Err(format!("invalid FSB register {:#x}", addr)); };
        Ok(match reg {
            0 => self.chans[ch].rx.pop_front().unwrap_or(self.chans[ch].addr), // RX data word / DMA address (+0x00)
            1 => if self.chans[ch].ctrl_raw != 0 { self.chans[ch].ctrl_raw } else { self.chans[ch].ctrl }, // ctrl (+0x04)
            2 => self.chans[ch].config,                      // cfg/width (+0x08)
            3 => self.status(ch) & FSB_CH_STAT_MASK,         // status (+0x0C)
            4 => self.chans[ch].reg10,                       // aux (+0x10)
            _ => 0,
        })
    }

    pub fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let Some((ch, reg)) = Self::index(addr) else { return Err(format!("invalid FSB register {:#x}", addr)); };
        let c = &mut self.chans[ch];
        match reg {
            0 => { c.tx_last = val; c.addr = val; } // TX data word / DMA memory address
            // +0x04 config/control; 0x80000 resets the channel.
            1 if val & FSB_CH_CTRL_RESET != 0 => { c.ctrl = 0; c.config = 0; c.status = 0; c.reg10 = 0; c.rx.clear(); c.ctrl_raw = 0; c.dma_done = false; }
            1 => {
                c.ctrl = (c.ctrl & 0x8000_0000) | (val & 0xFFFF) | (val & FSB_CH_CTRL_ENABLE);
                // Re-programming the length (start bit clear) re-arms the channel.
                if val & 0x1_0000 == 0 { c.dma_done = false; }
                c.ctrl_raw = val;
            }
            2 => c.config = val,
            // +0x0C status: write clears the latched completion; RX/FSB bits are W1C.
            3 => { c.status &= !(val & FSB_CH_STAT_MASK); c.dma_done = false; }
            4 => c.reg10 = val,
            _ => {}
        }
        Ok(())
    }

    /// Push an FSB frame (`words`) onto channel `ch`, mark RX data pending and
    /// raise external IRQ `irq`. Returns the number of words queued.
    pub fn inject(&mut self, ch: usize, irq: u32, words: &[u32]) -> usize {
        if ch >= self.chans.len() { return 0; }
        let c = &mut self.chans[ch];
        c.rx.extend(words.iter().copied());
        c.status |= FSB_CH_STAT_RX;
        self.irq.lock().unwrap().trigger(irq);
        debug!("FSB inject ch{} irq{} ({} words)", ch, irq, words.len());
        words.len()
    }

    /// Channels with data still queued (for diagnostics/tests).
    pub fn pending(&self) -> Vec<usize> {
        (0..self.chans.len()).filter(|&c| !self.chans[c].rx.is_empty()).collect()
    }
}

/// FSB wire type codes (0x00..0x26 DATA, 0x80..0x89 CMD), verbatim from the
/// 0286 table at 0xB065D2C0 (FUN_80031a60). Source: sdk modules/fsb/include/fsb.h.
pub fn fsb_type_name(wire: u8) -> &'static str {
    match wire {
        0x00 => "FSB_TYPE_INVALID",
        0x01 => "FSB_TYPE_DATA_DD", 0x02 => "FSB_TYPE_DATA_FIC", 0x03 => "FSB_TYPE_DATA_DLS",
        0x04 => "FSB_TYPE_DATA_RDS", 0x05 => "FSB_TYPE_DATA_MCI", 0x06 => "FSB_TYPE_DATA_PAD",
        0x07 => "FSB_TYPE_DATA_SSIS", 0x08 => "FSB_TYPE_DATA_ASF_CMD", 0x09 => "FSB_TYPE_DATA_PADDING",
        0x0A => "FSB_TYPE_DATA_FMSTAT", 0x0B => "FSB_TYPE_DATA_TS", 0x0C => "FSB_TYPE_DATA_DAB_PACKET",
        0x0D => "FSB_TYPE_DATA_DAB_DG", 0x0E => "FSB_TYPE_DATA_DAB_FIG", 0x0F => "FSB_TYPE_DATA_DAB_FIG_0_13",
        0x10 => "FSB_TYPE_DATA_XPAD", 0x11 => "FSB_TYPE_DATA_AST", 0x12 => "FSB_TYPE_DATA_DABMP2",
        0x13 => "FSB_TYPE_DATA_MP3", 0x14 => "FSB_TYPE_DATA_PCM", 0x15 => "FSB_TYPE_DATA_ADPCM",
        0x16 => "FSB_TYPE_DATA_LPCM", 0x17 => "FSB_TYPE_DATA_WPCM", 0x18 => "FSB_TYPE_DATA_WMA",
        0x19 => "FSB_TYPE_DATA_REAL", 0x1A => "FSB_TYPE_DATA_WAVE", 0x1B => "FSB_TYPE_DATA_ASF",
        0x1C => "FSB_TYPE_DATA_RM", 0x1D => "FSB_TYPE_DATA_RAD", 0x1E => "FSB_TYPE_DATA_EA",
        0x1F => "FSB_TYPE_DATA_AACSUP", 0x20 => "FSB_TYPE_DATA_AAC", 0x21 => "FSB_TYPE_DATA_MP4",
        0x22 => "FSB_TYPE_DATA_AAC_ADTS", 0x23 => "FSB_TYPE_DATA_FLAC", 0x24 => "FSB_TYPE_DATA_ICY",
        0x25 => "FSB_TYPE_DATA_ALAC", 0x26 => "FSB_TYPE_DATA_SILENCE",
        0x80 => "FSB_TYPE_CMD_EOC", 0x81 => "FSB_TYPE_CMD_DABPHY_RESTART", 0x82 => "FSB_TYPE_CMD_FLUSH",
        0x83 => "FSB_TYPE_CMD_DRAIN", 0x84 => "FSB_TYPE_CMD_END", 0x85 => "FSB_TYPE_CMD_MSG",
        0x86 => "FSB_TYPE_CMD_STREAM_PARAMS", 0x87 => "FSB_TYPE_CMD_FLUSH_AU",
        0x88 => "FSB_TYPE_CMD_DISCONTINUITY", 0x89 => "FSB_TYPE_CMD_CLOSED",
        _ => "FSB_TYPE_UNKNOWN",
    }
}

/// A decoded FSB message from a frame header word (see fsb_fw.c fsb_hw_rx_isr):
/// type = low byte, stream = next byte, len = high 16 bits; payload follows in
/// the next 3 words.
#[derive(Debug, Clone, PartialEq)]
pub struct FsbMsg {
    pub wire_type: u8,
    pub stream: u8,
    pub len: u16,
    pub payload: [u8; 12],
}

impl FsbMsg {
    pub fn name(&self) -> &'static str { fsb_type_name(self.wire_type) }
    /// Decode one message from its header word plus three payload words.
    pub fn decode(hdr: u32, w1: u32, w2: u32, w3: u32) -> Self {
        let len = ((hdr >> 16) & 0xFFFF) as u16;
        let mut payload = [0u8; 12];
        payload[0..4].copy_from_slice(&w1.to_le_bytes());
        payload[4..8].copy_from_slice(&w2.to_le_bytes());
        payload[8..12].copy_from_slice(&w3.to_le_bytes());
        Self { wire_type: (hdr & 0xFF) as u8, stream: ((hdr >> 8) & 0xFF) as u8, len, payload }
    }
}

/// MMIO mapping of the FSB engine at 0x02001000; forwards to the shared engine.
struct FsbShare(Arc<Mutex<FsbEngine>>);
impl Peripheral for FsbShare {
    fn read32(&mut self, a: u32) -> Result<u32, String> { self.0.lock().unwrap().read32(a) }
    fn write32(&mut self, a: u32, v: u32) -> Result<(), String> { self.0.lock().unwrap().write32(a, v) }
    fn name(&self) -> &str { "FSB channel engine" }
    fn base_addr(&self) -> u32 { 0x0200_1000 }
    fn size(&self) -> u32 { 0x200 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn fsb(&self) -> Option<Arc<Mutex<FsbEngine>>> { Some(self.0.clone()) }
    fn take_dma(&mut self) -> Option<DmaJob> { self.0.lock().unwrap().pending_dma() }
    fn dma_exchange(&mut self, job: &DmaJob, tx: &[u8]) -> Vec<u8> { self.0.lock().unwrap().spi_exchange(job, tx) }
    fn dma_complete(&mut self, job: &DmaJob) {
        let mut e = self.0.lock().unwrap();
        let c = &mut e.chans[job.ch];
        c.ctrl_raw &= !0x1_0000;
        c.dma_done = true;
    }
}

/// On-chip core-memory access port (0x04830300, mirrored from the boot
/// descriptor at 0xE00F0000/0x04830000). Image B's copy loop (0xE0000280)
/// programs it to move `D0Ar2` words:
///   +0x00..+0x07  descriptor (mirror of the ROM boot descriptor)
///   +0x08  data window, auto-incrementing (read/write)
///   +0x10  control: bit1 = write, bits[27:20] = bank, bits[15:2] = word addr
///   +0x18  status: bit0 = ready (the loop waits for it before each access)
/// Note: no descriptor is synthesized by this model - the loader places it.
pub struct CoreMemPort {
    base: u32,
    ctrl: u32,
    addr: u32,
    data: u32,
}
impl CoreMemPort {
    pub fn new(base: u32) -> Self { Self { base, ctrl: 0, addr: 0, data: 0 } }
    fn window(&self) -> u32 { 0x8000_0000 + (((self.ctrl >> 20) & 0xFF).wrapping_sub(0x10) << 16) + self.addr }
}
impl Peripheral for CoreMemPort {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let o = (addr - self.base) as usize;
        Ok(match o {
            0x08 => { let v = self.data; self.addr = (self.addr + 4) & 0x3FFFC; self.data = 0; v }
            0x18 => 1, // ready
            0x10 => self.ctrl,
            _ => 0,
        })
    }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let o = (addr - self.base) as usize;
        match o {
            0x08 => { self.data = val; self.addr = (self.addr + 4) & 0x3FFFC; }
            0x10 => { if trace_mmio() { eprintln!("[MMIO] coremem ctrl <- {val:08x}"); } self.ctrl = val; self.addr = val & 0x3FFFC; }
            _ => {}
        }
        Ok(())
    }
    fn name(&self) -> &str { "core-memory port" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 } // 0x04830000..0x048300FF only: +0x100.. is RAM
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn take_bus_writes(&mut self) -> Vec<(u32, u32)> { Vec::new() }
    fn dma_complete(&mut self, _job: &DmaJob) {}
}

fn trace_mmio() -> bool {
    static T: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var_os("METAEMU_TRACE_MMIO").is_some())
}

/// SPI1 master (0x02043300), PIO side. Image B programs it (cfg +0x00,
/// count-1 +0x04, start +0x08 bit0, timing +0x10..+0x1C, +0x4C..+0x54) and,
/// after a DMA transfer, reads the `len & 7` remaining bytes by PIO:
///   +0x24  RX FIFO level (polled until non-zero)
///   +0x60  RX data (one byte per read)
///   +0x28  status: bit2 complete, bit3/bit0 busy
pub struct Spi1Master {
    base: u32,
    regs: [u32; 64],
    bus: Arc<Mutex<Spi1Bus>>,
}
impl Spi1Master {
    pub fn new(base: u32, bus: Arc<Mutex<Spi1Bus>>) -> Self { Self { base, regs: [0; 64], bus } }
}
impl Peripheral for Spi1Master {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let o = (addr - self.base) as usize;
        Ok(match o {
            0x24 => self.bus.lock().unwrap().rx.len() as u32,
            0x60 => self.bus.lock().unwrap().rx.pop_front().map(|b| b as u32).unwrap_or(0xFF),
            // Transfer status: bit2 = complete, bit3/bit0 = busy. Transfers
            // finish instantly here. Derived from two independent drivers:
            // stage3 (0x80010338: wait bit2, then !bit3, then !bit0) and
            // image B (0xE0000B44: wait (v|1)!=1, then !bit3).
            0x28 => 0x4,
            _ => self.regs[(o / 4) & 63],
        })
    }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let o = (addr - self.base) as usize;
        self.regs[(o / 4) & 63] = val;
        if o == 0x04 { self.bus.lock().unwrap().count = val & 0xFFF; }
        Ok(())
    }
    fn name(&self) -> &str { "SPI1 master" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}

/// AT45 DataFlash slave (binary 528-byte pages), addressed as the firmware
/// does: addr = page << 10 | byte. Responds to the read commands image B uses.
pub struct At45Slave;
impl At45Slave {
    pub const PAGE: usize = 528;
    fn byte(f: &[u8], page: usize, b: usize) -> u8 { *f.get(page * Self::PAGE + b).unwrap_or(&0xFF) }
    pub fn respond(f: &[u8], tx: &[u8], n: usize) -> Vec<u8> {
        let addr = |i: usize| -> u32 { ((tx.get(i).copied().unwrap_or(0) as u32) << 16) | ((tx.get(i + 1).copied().unwrap_or(0) as u32) << 8) | tx.get(i + 2).copied().unwrap_or(0) as u32 };
        let pages = f.len() / Self::PAGE;
        let read_from = |a: u32| -> Vec<u8> {
            // Continuous array read: wraps byte 527 -> next page byte 0.
            let (mut p, mut b) = (((a >> 10) as usize) % pages.max(1), (a & 0x3FF) as usize);
            (0..n).map(|_| { let v = Self::byte(f, p, b); b += 1; if b >= Self::PAGE { b = 0; p = (p + 1) % pages.max(1); } v }).collect()
        };
        match tx[0] {
            0xE8 | 0x0B | 0x03 | 0x1B | 0x68 | 0xD2 | 0x52 => read_from(addr(1)),
            0xD7 | 0x57 => vec![0xB4; n],               // status: ready, 32 Mbit, 528-B pages
            0x9F => [0x1F, 0x27, 0x01, 0x00].iter().copied().cycle().take(n).collect(), // AT45DB321
            _ => vec![0xFF; n],
        }
    }
}

/// Opt-in blackbox device to unblock the 0037 boot for exploration.
///
/// This is a WORKAROUND, not a faithful model: it lets the boot proceed past
/// the pre-audio main (FUN_b0375274) by setting the flag [A1GbP+0x7974] that
/// the main reads, so the audio init path runs. It does not model any real
/// hardware. Enable with METAEMU_BLACKBOX=1.
///
/// MMIO window (write triggers the action):
///   0x0209_0000 + 0: write 1 -> set [A1GbP+0x7974] = 1 (unblock main)
///   0x0209_0000 + 4: write 1 -> set [A1GbP+0x7978] = 1
pub struct BlackboxDevice {
    base: u32,
}

impl BlackboxDevice {
    pub fn new() -> Self { Self { base: 0x0209_0000 } }
}

impl Peripheral for BlackboxDevice {
    fn read32(&mut self, _addr: u32) -> Result<u32, String> { Ok(0) }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        // The actual RAM write is done by the loader/CPU via the shared memory;
        // here we just acknowledge. The hook is in loader.rs (METAEMU_BLACKBOX).
        let _ = (addr, val);
        Ok(())
    }
    fn name(&self) -> &str { "Blackbox device (opt-in)" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}

/// Shared handle used by the loader and the optional IRQ test source.
/// It is also the MMIO mapping of the controller: accesses are forwarded.
struct IrqShare(Arc<Mutex<SystemIrqController>>);
impl Peripheral for IrqShare {
    fn read32(&mut self, a: u32) -> Result<u32, String> { self.0.lock().unwrap().read32(a) }
    fn write32(&mut self, a: u32, v: u32) -> Result<(), String> { self.0.lock().unwrap().write32(a, v) }
    fn name(&self) -> &str { "System interrupt controller" }
    fn base_addr(&self) -> u32 { 0x0482_0000 }
    fn size(&self) -> u32 { 0x3800 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn irq_controller(&self) -> Option<Arc<Mutex<SystemIrqController>>> { Some(self.0.clone()) }
}

/// Opt-in test source; the CPU pulses IRQ 33 once after routing is enabled.
pub struct IrqSelfTest;
impl IrqSelfTest { pub fn new() -> Self { Self } }
impl Peripheral for IrqSelfTest {
    fn read32(&mut self, _: u32) -> Result<u32, String> { Ok(0) }
    fn write32(&mut self, _: u32, _: u32) -> Result<(), String> { Ok(()) }
    fn name(&self) -> &str { "IRQ self-test" }
    fn base_addr(&self) -> u32 { 0 }
    fn size(&self) -> u32 { 0 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}
