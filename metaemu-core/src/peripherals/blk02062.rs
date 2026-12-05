//! Block at 0x02062000 = **Synopsys DesignWare MMC/SD host (dw_mmc)**, identified
//! from the register use (CTRL 0x00, PWREN 0x04, TMOUT 0x14, CTYPE 0x18,
//! BLKSIZ 0x1C, BYTCNT 0x20, INTMASK 0x24, RINTSTS 0x44, FIFOTH 0x4C,
//! DEBNCE 0x64, BMOD 0x80, DBADDR 0x88, IDSTS 0x8C, IDINTEN 0x90) - not the
//! front-panel display as HARDWARE_0037.md assumed. Minimal model from the 0037
//! core init at 0xB04CFED0 / 0xB04CF664:
//!   +0x00 = 0x02000007, +0x04 = 3, +0x64 = 4, +0x18 = 0, +0x24 = 0xBFCE,
//!   +0x44 = 0xFFFFFFFF, +0x00 |= 0x10, +0x14 = (v & 0xFF) | 0x7700 then 0x40;
//!   then +0x00 |= 0x2, +0x00 |= 0x4, +0x80 |= 0x1 and the driver polls until
//!   all three bits read back 0 (with a 1-tick delay per iteration).
//! Those bits are modelled as self-clearing commands that complete at once.
//!
//! ## SDIO command handling
//!
//! The host is also used for the WLAN SDIO card (Marvell 88W8782). The driver
//! sends commands by writing CMDARG (+0x28) and CMD (+0x2C). The command
//! index is in CMD bits [15:8]; CMD bit 0 starts the transfer. Data transfers
//! (CMD53) use the internal DMA (BMOD +0x80, DBADDR +0x88) or the FIFO
//! (+0x200, 32 words deep).
//!
//! SDIO-specific commands modelled:
//!
//! | CMD | Name              | Purpose                        |
//! |-----|-------------------|--------------------------------|
//! |  0  | GO_IDLE_STATE     | Reset the SDIO card            |
//! |  5  | IO_SEND_OP_COND   | Voltage negotiation            |
//! |  3  | SEND_RELATIVE_ADDR| Assign RCA to the card         |
//! |  7  | SELECT_CARD       | Select/deselect by RCA         |
//! | 52  | IO_RW_DIRECT      | Single register read/write     |
//! | 53  | IO_RW_EXTENDED    | Block data transfer (TX/RX)    |
//!
//! The host generates a command-done interrupt (RINTSTS bit 2) on completion.
//! For CMD52 the response goes to RESP0 (+0x30); for CMD53 data is transferred
//! via DMA descriptors or the PIO FIFO.
//!
//! METAEMU_TRACE_BLK02062=1 logs all register accesses and SDIO commands.

use crate::peripherals::Peripheral;
use crate::peripherals::sd8782::Sd8782;

pub const BLK02062_BASE: u32 = 0x0206_2000;

// ---- DesignWare MMC register offsets ----------------------------------

const CTRL: usize = 0x00;
const PWREN: usize = 0x04;
const CLKDIV: usize = 0x08;
const CLKSRC: usize = 0x0C;
const CLKENA: usize = 0x10;
const TMOUT: usize = 0x14;
const CTYPE: usize = 0x18;
const BLKSIZ: usize = 0x1C;
const BYTCNT: usize = 0x20;
const INTMASK: usize = 0x24;
const CMDARG: usize = 0x28;
const CMD: usize = 0x2C;
const RESP0: usize = 0x30;
const RESP1: usize = 0x34;
const RESP2: usize = 0x38;
const RESP3: usize = 0x3C;
const MINTSTS: usize = 0x40;
const RINTSTS: usize = 0x44;
const STATUS: usize = 0x48;
const FIFOTH: usize = 0x4C;
const CDETECT: usize = 0x50;
const _RSTN: usize = 0x78;
const BMOD: usize = 0x80;
const PLDMND: usize = 0x84;
const DBADDR: usize = 0x88;
const IDSTS: usize = 0x8C;
const IDINTEN: usize = 0x90;
const DSCADDR: usize = 0x94;
const BUFADDR: usize = 0x98;
const DATA: usize = 0x200; // FIFO window
const DATA_1: usize = 0x204;
const DATA_2: usize = 0x208;
const DATA_3: usize = 0x20C;

// ---- RINTSTS / MINTSTS bits -------------------------------------------

const INT_CD: u32 = 1 << 0;   // Card detect
const INT_RE: u32 = 1 << 1;   // Response error
const INT_CMD_DONE: u32 = 1 << 2; // Command done
const INT_DTO: u32 = 1 << 3;  // Data transfer over
const INT_TXDR: u32 = 1 << 4; // TX data request (FIFO has room)
const INT_RXDR: u32 = 1 << 5; // RX data request (FIFO has data)
const INT_DCRC: u32 = 1 << 6; // Data CRC error
const INT_RTO: u32 = 1 << 8;  // Response timeout / boot ack received
const INT_SBE: u32 = 1 << 13; // Start bit error
const INT_HLE: u32 = 1 << 14; // Hardware locked write error
const INT_ACD: u32 = 1 << 15; // Auto command done
const INT_SDIO: u32 = 1 << 16; // SDIO interrupt from card

// ---- STATUS bits (read-only) ------------------------------------------

const STATUS_FIFO_COUNT: u32 = 0xFFFF; // bits [15:0] = number of words in FIFO
const STATUS_FIFO_FULL: u32 = 1 << 17;
const STATUS_FIFO_EMPTY: u32 = 1 << 18;
const STATUS_DATA_BUSY: u32 = 1 << 24;
const STATUS_DMA_REQ: u32 = 1 << 31;

/// DesignWare MMC/SD host controller with optional SDIO device.
pub struct Blk02062 {
    base: u32,
    regs: [u32; 0x100], // covers up to offset 0x3FC
    trace: bool,
    /// Attached SDIO card (Marvell WiFi).
    pub sdio_dev: Option<Sd8782>,
    /// FIFO for PIO data transfers (up to 32 words = 128 bytes).
    fifo: std::collections::VecDeque<u32>,
    /// Whether the host is currently in a data transfer (CMD53).
    data_xfer_active: bool,
    /// Total bytes expected in the current data transfer.
    data_byte_count: u32,
    /// Bytes transferred so far.
    data_bytes_done: u32,
    /// Direction of the current transfer: false = read (card->host), true = write.
    data_write: bool,
    /// System interrupt controller (for SDIO card interrupt).
    pub irq: Option<std::sync::Arc<std::sync::Mutex<crate::peripherals::SystemIrqController>>>,
    /// IRQ line number for this host controller.
    pub irq_num: u32,
}

impl Blk02062 {
    pub fn new(base: u32) -> Self {
        Self {
            base,
            regs: [0; 0x100],
            trace: std::env::var_os("METAEMU_TRACE_BLK02062").is_some(),
            sdio_dev: None,
            fifo: std::collections::VecDeque::new(),
            data_xfer_active: false,
            data_byte_count: 0,
            data_bytes_done: 0,
            data_write: false,
            irq: None,
            irq_num: 0,
        }
    }

    /// Attach an SDIO WiFi device to this host.
    pub fn attach_sdio(&mut self, mut dev: Sd8782) {
        // Wire the card's interrupt output to raise RINTSTS SDIO bit.
        dev.irq.set_callback({
            // We can't capture self here, so we use a flag that poll_sdio checks.
            // Instead, the callback is a no-op and we poll in the read path.
            let _ = &self.trace;
            |level| {
                if level && trace_extra() {
                    eprintln!("[MMC] SDIO card interrupt asserted");
                }
            }
        });
        self.sdio_dev = Some(dev);
    }

    /// Pull frames from the network into the SDIO device's RX queue.
    pub fn poll_net(&mut self) {
        if let Some(dev) = self.sdio_dev.as_mut() {
            dev.poll_net();
            // If the card has an interrupt pending, raise the SDIO interrupt
            // on the host.
            if dev.irq.asserted {
                self.regs[RINTSTS / 4] |= INT_SDIO;
                self.update_irq();
            }
        }
    }

    fn update_irq(&mut self) {
        if let Some(irq) = &self.irq {
            let active = self.regs[MINTSTS / 4] & self.regs[INTMASK / 4] != 0;
            irq.lock().unwrap().set_level(self.irq_num, active);
        }
    }

    fn raise_int(&mut self, bits: u32) {
        self.regs[RINTSTS / 4] |= bits;
        self.regs[MINTSTS / 4] |= bits;
        self.update_irq();
    }

    /// Execute an SDIO/MMC command.
    fn execute_cmd(&mut self) {
        let cmd_reg = self.regs[CMD / 4];
        let cmdarg = self.regs[CMDARG / 4];
        let cmd_idx = ((cmd_reg >> 8) & 0x3F) as u8;
        let data_expected = cmd_reg & 0x80 != 0;
        let rw = cmd_reg & 0x40 != 0; // 0 = read, 1 = write
        let resp_type = (cmd_reg >> 21) & 0x7;

        if self.trace {
            eprintln!(
                "[MMC] CMD{} arg={:#010x} data={} rw={} resp={}",
                cmd_idx, cmdarg, data_expected, if rw { "W" } else { "R" }, resp_type
            );
        }

        match cmd_idx {
            0 => self.cmd_go_idle(),
            5 => self.cmd_io_send_op_cond(cmdarg),
            3 => self.cmd_send_rca(cmdarg),
            7 => self.cmd_select_card(cmdarg),
            52 => self.cmd52(cmdarg),
            53 => self.cmd53(cmdarg, rw),
            _ => {
                if self.trace {
                    eprintln!("[MMC] CMD{} not modelled", cmd_idx);
                }
                // Unknown command: respond with success anyway to avoid
                // the driver getting stuck in a retry loop.
                self.regs[RESP0 / 4] = 0;
            }
        }

        // Command done interrupt.
        self.raise_int(INT_CMD_DONE);
    }

    fn cmd_go_idle(&mut self) {
        if let Some(dev) = self.sdio_dev.as_mut() {
            dev.reset();
        }
        self.regs[RESP0 / 4] = 0;
    }

    fn cmd_io_send_op_cond(&mut self, arg: u32) {
        // CMD5: IO_SEND_OP_COND
        // Response R4: [31]=busy (card ready), [30:24]=voltage window,
        // [19:8]=I/O OCR, [3]=I/O present, [2:0]=number of I/O functions.
        // The Marvell 88W8782 supports 3.3V (bit 20: 0x00100000).
        let ocr = 0x80FF_8000u32; // busy + full voltage range + I/O present + 1 function
        self.regs[RESP0 / 4] = ocr;
        if self.trace {
            eprintln!("[MMC] CMD5 arg={:#010x} -> OCR={:#010x}", arg, ocr);
        }
    }

    fn cmd_send_rca(&mut self, _arg: u32) {
        // CMD3: SEND_RELATIVE_ADDR (for SDIO, publishes RCA).
        let rca: u16 = 0x0001;
        if let Some(dev) = self.sdio_dev.as_mut() {
            dev.rca = rca;
        }
        // Response R6: RCA in upper 16 bits, status in lower 16.
        self.regs[RESP0 / 4] = (rca as u32) << 16;
        if self.trace {
            eprintln!("[MMC] CMD3 -> RCA={:#06x}", rca);
        }
    }

    fn cmd_select_card(&mut self, arg: u32) {
        // CMD7: SELECT_CARD. arg = RCA << 16.
        let rca = (arg >> 16) as u16;
        let selected = if let Some(dev) = self.sdio_dev.as_ref() {
            dev.rca == rca
        } else {
            false
        };
        if let Some(dev) = self.sdio_dev.as_mut() {
            dev.select(selected);
        }
        self.regs[RESP0 / 4] = if selected { 0x0100 } else { 0 };
        if self.trace {
            eprintln!("[MMC] CMD7 RCA={:#06x} selected={}", rca, selected);
        }
    }

    fn cmd52(&mut self, arg: u32) {
        // CMD52: IO_RW_DIRECT
        // arg format: [31]=R/W [30:28]=function [27]=raw [25:9]=address [7:0]=data
        let rw = arg & 0x8000_0000 != 0;
        let func = ((arg >> 28) & 0x7) as u8;
        let addr = (arg >> 9) & 0x1FFFF;
        let data = (arg & 0xFF) as u8;

        let resp_data = if let Some(dev) = self.sdio_dev.as_mut() {
            dev.cmd52(rw, func, addr, data)
        } else {
            0xFF
        };

        // Response R5: upper bits = flags, byte 0 = read data.
        self.regs[RESP0 / 4] = resp_data as u32;
    }

    fn cmd53(&mut self, arg: u32, rw: bool) {
        // CMD53: IO_RW_EXTENDED
        // arg: [31]=R/W [30:28]=function [27]=block_mode [26]=op_code
        //      [25:9]=address [8:0]=count
        let func = ((arg >> 28) & 0x7) as u8;
        let block_mode = arg & 0x0800_0000 != 0;
        let op_inc = arg & 0x0400_0000 != 0;
        let addr = (arg >> 9) & 0x1FFFF;
        let count = (arg & 0x1FF) as usize;

        let block_size = if func == 1 { 256usize } else { 1 };
        let total_bytes = if block_mode { count * block_size } else { count };

        if self.trace {
            eprintln!(
                "[MMC] CMD53 {} func{} addr={:#06x} count={} ({}B) blk={} inc={}",
                if rw { "W" } else { "R" }, func, addr, count, total_bytes, block_mode, op_inc
            );
        }

        // Set up the data transfer state.
        self.data_xfer_active = true;
        self.data_byte_count = total_bytes as u32;
        self.data_bytes_done = 0;
        self.data_write = rw;

        if let Some(dev) = self.sdio_dev.as_mut() {
            dev.cmd53_start(rw, func, addr, count, block_mode, op_inc);
        }

        if rw {
            // Write (host -> card): the host will write data to the FIFO or
            // DMA will feed it. We signal TXDR (FIFO needs data).
            self.fifo.clear();
            self.raise_int(INT_TXDR);
        } else {
            // Read (card -> host): prepare the FIFO with the response data.
            self.fifo.clear();
            self.fill_read_fifo(func, addr as usize, total_bytes, op_inc);
            if !self.fifo.is_empty() {
                self.raise_int(INT_RXDR);
            }
        }
    }

    /// Fill the PIO FIFO with data from a CMD53 read.
    fn fill_read_fifo(&mut self, _func: u8, _addr: usize, total: usize, _op_inc: bool) {
        if let Some(dev) = self.sdio_dev.as_mut() {
            let data = dev.cmd53_read(total);
            for chunk in data.chunks(4) {
                let mut word = [0u8; 4];
                word[..chunk.len()].copy_from_slice(chunk);
                self.fifo.push_back(u32::from_le_bytes(word));
            }
        }
    }

    /// Process data written to the FIFO during a CMD53 write transfer.
    fn drain_write_fifo(&mut self) {
        let pending = self.data_byte_count.saturating_sub(self.data_bytes_done) as usize;
        if pending == 0 { return; }
        let mut buf = Vec::with_capacity(pending);
        while let Some(w) = self.fifo.pop_front() {
            buf.extend_from_slice(&w.to_le_bytes());
            if buf.len() >= pending { break; }
        }
        buf.truncate(pending);
        self.data_bytes_done += buf.len() as u32;

        if let Some(dev) = self.sdio_dev.as_mut() {
            dev.cmd53_feed(&buf);
        }

        if self.data_bytes_done >= self.data_byte_count {
            // Transfer complete.
            self.finish_data_xfer();
        } else {
            // Need more data: request it.
            self.raise_int(INT_TXDR);
        }
    }

    /// Finalize a CMD53 data transfer.
    fn finish_data_xfer(&mut self) {
        if self.data_write {
            // Deliver the write data to the SDIO device.
            if let Some(dev) = self.sdio_dev.as_mut() {
                // Re-derive the address/op from the saved CMDARG.
                let arg = self.regs[CMDARG / 4];
                let func = ((arg >> 28) & 0x7) as u8;
                let op_inc = arg & 0x0400_0000 != 0;
                let addr = (arg >> 9) & 0x1FFFF;
                dev.cmd53_finish(true, func, addr, op_inc);
            }
        } else {
            // Read complete: signal the device that the frame was consumed.
            if let Some(dev) = self.sdio_dev.as_mut() {
                dev.rx_frame_consumed();
            }
        }
        self.data_xfer_active = false;
        self.data_bytes_done = 0;
        self.raise_int(INT_DTO);
    }

    fn reg_read(&self, off: usize) -> u32 {
        let idx = off / 4;
        match off {
            CTRL => {
                // Self-clearing bits (1, 2) read back as 0.
                self.regs[idx] & !0x6
            }
            CMD | 0x08 => 0, // start register / command reads as 0
            BMOD => self.regs[idx] & !0x1, // bit 0 (SWR) self-clears
            RINTSTS | MINTSTS => self.regs[idx],
            STATUS => {
                let fifo_words = self.fifo.len() as u32;
                let mut s = fifo_words & 0xFFFF;
                if fifo_words >= 32 { s |= STATUS_FIFO_FULL; }
                if fifo_words == 0 { s |= STATUS_FIFO_EMPTY; }
                if self.data_xfer_active { s |= STATUS_DATA_BUSY; }
                s
            }
            CDETECT => {
                // Card detect: 0 = card present (active low on the pin).
                if self.sdio_dev.is_some() { 0 } else { 1 }
            }
            DATA | DATA_1 | DATA_2 | DATA_3 => {
                // FIFO read (4 bytes per read).
                // Note: we handle this in the MMIO read path since we need &mut.
                0
            }
            _ => self.regs.get(idx).copied().unwrap_or(0),
        }
    }

    fn reg_write(&mut self, off: usize, val: u32) {
        let idx = off / 4;
        match off {
            CTRL => {
                // Bits 1 (reset FIFO), 2 (DMA reset): self-clearing, complete instantly.
                let v = val & !0x6;
                if val & 0x2 != 0 { self.fifo.clear(); }
                self.regs[idx] = v;
            }
            BMOD => {
                // Bit 0 (SWR = software reset): self-clearing.
                self.regs[idx] = val & !0x1;
            }
            CMD => {
                self.regs[idx] = val;
                if val & 0x01 != 0 {
                    // Bit 0 = start command.
                    self.execute_cmd();
                }
                if val & 0x02 != 0 {
                    // Bit 1 = update clock registers only (no command).
                    self.raise_int(INT_CMD_DONE);
                }
            }
            RINTSTS => {
                // Write 1 to clear.
                self.regs[idx] &= !val;
                self.regs[MINTSTS / 4] &= !val;
                self.update_irq();
            }
            IDSTS => {
                // Write 1 to clear (same pattern).
                self.regs[idx] &= !val;
            }
            DATA | DATA_1 | DATA_2 | DATA_3 => {
                // FIFO write: push a word.
                self.fifo.push_back(val);
                if self.data_write && self.data_xfer_active {
                    self.drain_write_fifo();
                }
            }
            _ => {
                if idx < self.regs.len() {
                    self.regs[idx] = val;
                }
            }
        }
    }
}

impl Peripheral for Blk02062 {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let off = (addr - self.base) as usize;
        // FIFO read: pop a word from the queue.
        if off == DATA || off == DATA_1 || off == DATA_2 || off == DATA_3 {
            let v = self.fifo.pop_front().unwrap_or(0);
            self.data_bytes_done += 4;
            if self.data_xfer_active && self.data_bytes_done >= self.data_byte_count {
                self.finish_data_xfer();
            } else if self.data_xfer_active && !self.fifo.is_empty() {
                self.raise_int(INT_RXDR);
            }
            if self.trace { eprintln!("[MMC] FIFO R -> {:#010x}", v); }
            return Ok(v);
        }
        let v = self.reg_read(off);
        if self.trace { eprintln!("[MMC] R +{:#04x} -> {:#x}", off, v); }
        Ok(v)
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let off = (addr - self.base) as usize;
        if self.trace { eprintln!("[MMC] W +{:#04x} <- {:#x}", off, val); }
        self.reg_write(off, val);
        Ok(())
    }

    fn name(&self) -> &str { "DesignWare MMC/SD host (0x02062000)" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x300 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}

fn trace_extra() -> bool {
    static T: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var_os("METAEMU_TRACE_SDIO").is_some())
}
