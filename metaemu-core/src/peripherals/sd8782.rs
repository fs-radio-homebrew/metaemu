//! Marvell 88W8782 SDIO WiFi device (minimal model).
//!
//! The 0286 radio uses a Marvell SD8782 chip for 802.11b/g/n WiFi, connected
//! via SDIO to the DesignWare MMC/SD host controller at 0x02062000. The firmware
//! loads `sd8782_uapsta.bin` from flash into the chip, then communicates via
//! SDIO function 1 for data and control.
//!
//! This model implements the bare minimum to let the WiFi driver initialize:
//! - SDIO card detect (always present)
//! - Function 0 (CCCR) basic registers
//! - Function 1 scratch pad (firmware status)
//! - Command/response interface (CMD52 / CMD53)
//! - Interrupt signalling to the host
//!
//! Without a network backend the chip reports "link down" and transmitted
//! frames are dropped. With a backend (via `attach`), frames flow through
//! the same user-mode NAT as the Ethernet port.

/// Host side of the WiFi interface (same trait as Ethernet).
pub use crate::peripherals::ksz8851::EthBackend;

/// SDIO function 1 register offsets (Marvell WiFi chip).
const F1_SCRATCH_0: u32 = 0x0000;  // Firmware status: 0xF0F1F2F3 = ready
const F1_HOST_INT_STATUS: u32 = 0x0028;
const F1_HOST_INT_MASK: u32 = 0x002C;
const F1_READ_BASE_0: u32 = 0x0040;
const F1_READ_BASE_1: u32 = 0x0041;
const F1_DATA_PORT: u32 = 0x0050;  // TX/RX data port

/// SDIO card interrupt sources (bit positions in HOST_INT_STATUS).
const INT_DN_LD: u8 = 1 << 0;  // Download complete (CMD52 write acknowledged)
const _INT_UP_LD: u8 = 1 << 1;  // Upload ready (data available to read)

/// Maximum frames buffered in the RX queue.
const RXQ_FRAMES: usize = 16;

/// Card interrupt output to the host controller.
pub struct SdioIrq {
    /// True when the card is asserting an interrupt on the host.
    pub asserted: bool,
    /// Optional callback invoked on level changes (for diagnostics).
    callback: Option<Box<dyn Fn(bool) + Send + Sync>>,
}

impl Default for SdioIrq {
    fn default() -> Self {
        Self { asserted: false, callback: None }
    }
}

impl SdioIrq {
    pub fn new() -> Self { Self::default() }

    /// Install a callback that is invoked whenever the IRQ level changes.
    pub fn set_callback(&mut self, cb: impl Fn(bool) + Send + Sync + 'static) {
        self.callback = Some(Box::new(cb));
    }

    fn set_level(&mut self, level: bool) {
        if self.asserted != level {
            self.asserted = level;
            if let Some(cb) = &self.callback {
                cb(level);
            }
        }
    }

    /// Re-evaluate the interrupt line from the chip's register state.
    fn update(&mut self, int_status: u8, int_mask: u8) {
        self.set_level((int_status & int_mask) != 0);
    }
}

/// State of an in-progress CMD53 multi-byte transfer.
struct Cmd53Xfer {
    /// Read (false) or write (true).
    write: bool,
    /// SDIO function number.
    func: u8,
    /// Starting address.
    addr: u32,
    /// Auto-increment address mode.
    op_inc: bool,
    /// Accumulated write data (host -> card).
    write_buf: Vec<u8>,
    /// Total byte count for the transfer.
    total_bytes: usize,
}

pub struct Sd8782 {
    /// Function 0 registers (CCCR, CIS, etc.) - minimal set.
    f0_regs: Vec<u8>,
    /// Function 1 registers (firmware scratch, interrupt status, etc.).
    f1_regs: Vec<u8>,
    /// Received frames waiting for the driver to read.
    rxq: std::collections::VecDeque<Vec<u8>>,
    /// Network backend; None = no link.
    pub backend: Option<std::sync::Arc<dyn EthBackend>>,
    /// Card interrupt output.
    pub irq: SdioIrq,
    /// Relative Card Address assigned during CMD3.
    pub rca: u16,
    /// Whether the card is selected (CMD7).
    selected: bool,
    /// Firmware ready flag (set by the netbridge attach path).
    pub fw_ready: bool,
    /// In-progress CMD53 transfer state (None when idle).
    xfer: Option<Cmd53Xfer>,
    /// Statistics.
    pub tx_frames: u64,
    pub rx_frames: u64,
}

impl Default for Sd8782 {
    fn default() -> Self { Self::new() }
}

impl Sd8782 {
    pub fn new() -> Self {
        let mut w = Self {
            f0_regs: vec![0; 256],
            f1_regs: vec![0; 4096],
            rxq: std::collections::VecDeque::new(),
            backend: None,
            irq: SdioIrq::new(),
            rca: 0,
            selected: false,
            fw_ready: false,
            xfer: None,
            tx_frames: 0,
            rx_frames: 0,
        };
        w.init();
        w
    }

    fn init(&mut self) {
        // Function 0: CCCR (Card Common Control Registers).
        self.f0_regs[0x00] = 0x32;  // CCCR version 3.20
        self.f0_regs[0x01] = 0x03;  // SDIO spec 3.00
        self.f0_regs[0x02] = 0x03;  // I/O enable: functions 0 and 1
        self.f0_regs[0x03] = 0x02;  // I/O ready: function 1 ready
        self.f0_regs[0x04] = 0x02;  // Interrupt enable: function 1
        self.f0_regs[0x07] = 0x02;  // Bus interface control: 4-bit bus
        self.f0_regs[0x08] = 0x00;  // Card capability: not high-speed
        // CIS pointer (zeroed = no CIS)
        for i in 0x09..=0x0F { self.f0_regs[i] = 0x00; }
        self.f0_regs[0x10] = 0x00;  // Function 0 block size (low)
        self.f0_regs[0x11] = 0x00;  // Function 0 block size (high)

        // Function 1: Marvell WiFi registers.
        self.write_f1_scratch(0xF0F1F2F3);
        self.f1_regs[F1_HOST_INT_STATUS as usize] = 0x00;
        self.f1_regs[F1_HOST_INT_MASK as usize] = 0x00;
        self.f1_regs[F1_READ_BASE_0 as usize] = 0x00;
        self.f1_regs[F1_READ_BASE_1 as usize] = 0x00;

        if trace() {
            eprintln!("[SD8782] initialized (firmware ready signature at scratch_0)");
        }
    }

    /// Write the 4-byte firmware-ready signature into the scratch register.
    fn write_f1_scratch(&mut self, val: u32) {
        let b = val.to_le_bytes();
        self.f1_regs[F1_SCRATCH_0 as usize] = b[0];
        self.f1_regs[(F1_SCRATCH_0 + 1) as usize] = b[1];
        self.f1_regs[(F1_SCRATCH_0 + 2) as usize] = b[2];
        self.f1_regs[(F1_SCRATCH_0 + 3) as usize] = b[3];
    }

    /// Reset the card to its power-on state (CMD0).
    pub fn reset(&mut self) {
        self.selected = false;
        self.rca = 0;
        self.xfer = None;
        self.rxq.clear();
        self.init();
        if trace() {
            eprintln!("[SD8782] card reset");
        }
    }

    /// Select or deselect the card (CMD7).
    pub fn select(&mut self, selected: bool) {
        self.selected = selected;
        if trace() {
            eprintln!("[SD8782] card {}", if selected { "selected" } else { "deselected" });
        }
    }

    /// Connect the WiFi to `backend` (link up).
    pub fn attach(&mut self, backend: std::sync::Arc<dyn EthBackend>) {
        self.backend = Some(backend);
        if trace() {
            eprintln!("[SD8782] WiFi attached to network backend");
        }
    }

    /// Pull frames from the backend into the RX queue.
    pub fn poll_net(&mut self) {
        if let Some(b) = self.backend.clone() {
            while self.rxq.len() < RXQ_FRAMES {
                let Some(f) = b.recv() else { break };
                if f.len() < 60 { continue; }  // drop runt frames
                let flen = f.len();
                self.rxq.push_back(f);
                if trace() {
                    eprintln!("[SD8782] RX frame queued ({} bytes)", flen);
                }
                // Raise the upload-ready interrupt so the host reads the frame.
                self.f1_regs[F1_HOST_INT_STATUS as usize] |= _INT_UP_LD;
                self.irq.update(
                    self.f1_regs[F1_HOST_INT_STATUS as usize],
                    self.f1_regs[F1_HOST_INT_MASK as usize],
                );
            }
        }
    }

    // ---- CMD52 (single register read/write) ------------------------------

    /// SDIO CMD52: read or write a single byte.
    ///
    /// `rw`: true = write, false = read.
    /// Returns the read data byte (for writes this is the write-data echo).
    pub fn cmd52(&mut self, rw: bool, fn_num: u8, addr: u32, data: u8) -> u8 {
        if rw {
            self.cmd52_write(fn_num, addr, data);
            data
        } else {
            self.cmd52_read(fn_num, addr)
        }
    }

    /// Read a single byte from function `fn_num` at `addr`.
    fn cmd52_read(&mut self, fn_num: u8, addr: u32) -> u8 {
        match fn_num {
            0 => {
                if (addr as usize) < self.f0_regs.len() {
                    self.f0_regs[addr as usize]
                } else {
                    0xFF
                }
            }
            1 => {
                if (addr as usize) < self.f1_regs.len() {
                    let val = self.f1_regs[addr as usize];
                    if trace() && addr != F1_READ_BASE_0 && addr != F1_READ_BASE_1 {
                        eprintln!("[SD8782] F1 read @{:#06x} = {:#04x}", addr, val);
                    }
                    val
                } else {
                    0xFF
                }
            }
            _ => 0xFF,
        }
    }

    /// Write a single byte to function `fn_num` at `addr`.
    fn cmd52_write(&mut self, fn_num: u8, addr: u32, val: u8) {
        match fn_num {
            0 => {
                if (addr as usize) < self.f0_regs.len() {
                    self.f0_regs[addr as usize] = val;
                    if trace() {
                        eprintln!("[SD8782] F0 write @{:#06x} = {:#04x}", addr, val);
                    }
                }
            }
            1 => {
                if (addr as usize) < self.f1_regs.len() {
                    match addr {
                        F1_HOST_INT_STATUS => {
                            // Writing 1 clears the interrupt bit.
                            self.f1_regs[addr as usize] &= !val;
                            if trace() {
                                eprintln!("[SD8782] F1 interrupt clear: {:#04x}", val);
                            }
                        }
                        F1_HOST_INT_MASK => {
                            self.f1_regs[addr as usize] = val;
                            if trace() {
                                eprintln!("[SD8782] F1 interrupt mask: {:#04x}", val);
                            }
                        }
                        _ => {
                            self.f1_regs[addr as usize] = val;
                            if trace() && addr != F1_READ_BASE_0 && addr != F1_READ_BASE_1 {
                                eprintln!("[SD8782] F1 write @{:#06x} = {:#04x}", addr, val);
                            }
                        }
                    }
                    // Re-evaluate the IRQ line after every F1 write.
                    self.irq.update(
                        self.f1_regs[F1_HOST_INT_STATUS as usize],
                        self.f1_regs[F1_HOST_INT_MASK as usize],
                    );
                }
            }
            _ => {}
        }
    }

    // ---- CMD53 (block data transfer) -------------------------------------

    /// Begin a CMD53 multi-byte transfer. The host will then feed data via
    /// `cmd53_feed` (write) or read it via `cmd53_read` (read).
    pub fn cmd53_start(&mut self, rw: bool, func: u8, addr: u32, _count: usize, _block_mode: bool, op_inc: bool) {
        if trace() {
            eprintln!(
                "[SD8782] CMD53 start {} func{} addr={:#06x} inc={}",
                if rw { "W" } else { "R" }, func, addr, op_inc
            );
        }
        // Compute the total byte count from the caller's perspective.
        // The blk02062 host already computed `total_bytes`; we just need to
        // know whether this is a read or write and where.
        self.xfer = Some(Cmd53Xfer {
            write: rw,
            func,
            addr,
            op_inc,
            write_buf: Vec::new(),
            total_bytes: 0, // filled by the host via cmd53_feed / cmd53_read
        });
    }

    /// Read data from the card for a CMD53 read transfer.
    /// Returns up to `total` bytes from the current data port.
    pub fn cmd53_read(&mut self, total: usize) -> Vec<u8> {
        let Some(xfer) = self.xfer.as_ref() else {
            return vec![0xFF; total];
        };
        if xfer.write {
            // Host is reading but the transfer is a write — should not happen.
            return vec![0xFF; total];
        }
        let func = xfer.func;
        let addr = xfer.addr;

        if func == 1 && addr == F1_DATA_PORT {
            // Data port read: return the next queued RX frame.
            if let Some(frame) = self.rxq.pop_front() {
                self.rx_frames += 1;
                if trace() {
                    eprintln!("[SD8782] RX frame read ({} bytes, requested {})", frame.len(), total);
                }
                let mut data = frame;
                data.resize(total, 0);
                return data;
            } else {
                if trace() {
                    eprintln!("[SD8782] RX queue empty (requested {} bytes)", total);
                }
                return vec![0xFF; total];
            }
        }

        // Otherwise, read from the register file.
        let mut data = Vec::with_capacity(total);
        for i in 0..total {
            let reg_addr = if xfer.op_inc { addr.wrapping_add(i as u32) } else { addr };
            match func {
                0 => {
                    if (reg_addr as usize) < self.f0_regs.len() {
                        data.push(self.f0_regs[reg_addr as usize]);
                    } else {
                        data.push(0xFF);
                    }
                }
                1 => {
                    if (reg_addr as usize) < self.f1_regs.len() {
                        data.push(self.f1_regs[reg_addr as usize]);
                    } else {
                        data.push(0xFF);
                    }
                }
                _ => data.push(0xFF),
            }
        }
        data
    }

    /// Feed write data from the host into the current CMD53 transfer.
    pub fn cmd53_feed(&mut self, buf: &[u8]) {
        if let Some(xfer) = self.xfer.as_mut() {
            xfer.write_buf.extend_from_slice(buf);
            xfer.total_bytes += buf.len();
        }
    }

    /// Finalize a CMD53 write transfer: deliver the accumulated data to the
    /// device's data port or register file.
    pub fn cmd53_finish(&mut self, write: bool, func: u8, addr: u32, op_inc: bool) {
        let Some(xfer) = self.xfer.take() else { return };
        if !write || !xfer.write { return; }

        let data = &xfer.write_buf;

        // Data port write: TX frame.
        if func == 1 && addr == F1_DATA_PORT {
            if trace() {
                eprintln!("[SD8782] TX frame ({} bytes)", data.len());
            }
            if let Some(b) = &self.backend {
                b.send(data.to_vec());
                self.tx_frames += 1;
            }
            // Set the download-complete interrupt.
            self.f1_regs[F1_HOST_INT_STATUS as usize] |= INT_DN_LD;
            self.irq.update(
                self.f1_regs[F1_HOST_INT_STATUS as usize],
                self.f1_regs[F1_HOST_INT_MASK as usize],
            );
            return;
        }

        // Otherwise, write to the register file.
        for (i, &byte) in data.iter().enumerate() {
            let reg_addr = if op_inc { addr.wrapping_add(i as u32) } else { addr };
            match func {
                0 => {
                    if (reg_addr as usize) < self.f0_regs.len() {
                        self.f0_regs[reg_addr as usize] = byte;
                    }
                }
                1 => {
                    if (reg_addr as usize) < self.f1_regs.len() {
                        self.f1_regs[reg_addr as usize] = byte;
                    }
                }
                _ => {}
            }
        }
    }

    /// Notify the device that the host has consumed an RX frame.
    /// Called after a CMD53 read transfer completes on the data port.
    pub fn rx_frame_consumed(&mut self) {
        // Clear the upload-ready interrupt bit if the queue is now empty.
        if self.rxq.is_empty() {
            self.f1_regs[F1_HOST_INT_STATUS as usize] &= !_INT_UP_LD;
            self.irq.update(
                self.f1_regs[F1_HOST_INT_STATUS as usize],
                self.f1_regs[F1_HOST_INT_MASK as usize],
            );
        }
    }

    /// Check if an interrupt is pending (legacy convenience method).
    pub fn interrupt_pending(&self) -> bool {
        let status = self.f1_regs[F1_HOST_INT_STATUS as usize];
        let mask = self.f1_regs[F1_HOST_INT_MASK as usize];
        (status & mask) != 0
    }
}

fn trace() -> bool {
    static T: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var_os("METAEMU_TRACE_SD8782").is_some())
}
