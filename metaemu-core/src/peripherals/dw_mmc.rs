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
//! METAEMU_TRACE_DW_MMC=1 logs all register accesses and SDIO commands.

use crate::peripherals::Peripheral;
use crate::peripherals::sd8782::Sd8782;

pub const DW_MMC_BASE: u32 = 0x0206_2000;

// ---- DesignWare MMC register offsets ----------------------------------

const CTRL: usize = 0x00;
const _PWREN: usize = 0x04;
const _CLKDIV: usize = 0x08;
const _CLKSRC: usize = 0x0C;
const _CLKENA: usize = 0x10;
const _TMOUT: usize = 0x14;
const _CTYPE: usize = 0x18;
const _BLKSIZ: usize = 0x1C;
const _BYTCNT: usize = 0x20;
const INTMASK: usize = 0x24;
const CMDARG: usize = 0x28;
const CMD: usize = 0x2C;
const RESP0: usize = 0x30;
const _RESP1: usize = 0x34;
const _RESP2: usize = 0x38;
const _RESP3: usize = 0x3C;
const MINTSTS: usize = 0x40;
const RINTSTS: usize = 0x44;
const STATUS: usize = 0x48;
const _FIFOTH: usize = 0x4C;
const CDETECT: usize = 0x50;
const _RSTN: usize = 0x78;
const BMOD: usize = 0x80;
const _PLDMND: usize = 0x84;
const DBADDR: usize = 0x88;
const IDSTS: usize = 0x8C;
const IDINTEN: usize = 0x90;
const _DSCADDR: usize = 0x94;
const _BUFADDR: usize = 0x98;
const DATA: usize = 0x200; // FIFO window
const DATA_1: usize = 0x204;
const DATA_2: usize = 0x208;
const DATA_3: usize = 0x20C;

// ---- RINTSTS / MINTSTS bits -------------------------------------------

const _INT_CD: u32 = 1 << 0;   // Card detect
const _INT_RE: u32 = 1 << 1;   // Response error
const INT_CMD_DONE: u32 = 1 << 2; // Command done
const INT_DTO: u32 = 1 << 3;  // Data transfer over
const INT_TXDR: u32 = 1 << 4; // TX data request (FIFO has room)
const INT_RXDR: u32 = 1 << 5; // RX data request (FIFO has data)
const _INT_DCRC: u32 = 1 << 6; // Data CRC error
const _INT_RTO: u32 = 1 << 8;  // Response timeout / boot ack received
const _INT_SBE: u32 = 1 << 13; // Start bit error
const _INT_HLE: u32 = 1 << 14; // Hardware locked write error
const _INT_ACD: u32 = 1 << 15; // Auto command done
const INT_SDIO: u32 = 1 << 16; // SDIO interrupt from card

// ---- STATUS bits (read-only) ------------------------------------------

const _STATUS_FIFO_COUNT: u32 = 0xFFFF; // bits [15:0] = number of words in FIFO
const STATUS_FIFO_FULL: u32 = 1 << 3;
const STATUS_FIFO_EMPTY: u32 = 1 << 2;
const STATUS_DATA_BUSY: u32 = 1 << 9;
const _STATUS_DMA_REQ: u32 = 1 << 31;

// ---- IDMAC (internal DMA) status bits ----------------------------------

/// IDSTS[0] = TI, transfer complete.
const IDSTS_TI: u32 = 1 << 0;
const IDSTS_RI: u32 = 1 << 1;
const IDSTS_NIS: u32 = 1 << 8;

/// Upper bound on descriptors walked in a single IDMAC chain (a runaway
/// pointer is treated as the end of the transfer rather than an infinite loop).
const IDMAC_MAX_DESCRIPTORS: u32 = 4096;

/// Read one 16-byte IDMAC descriptor at `addr`, returning
/// `(des0, is_last, buffer_size, buffer_addr, next_addr)`.
/// Layout: DES0 = flags, DES1 = length, DES2 = buffer, DES3 = next.
fn idmac_desc(
    mem: &crate::memory::Memory,
    addr: u32,
) -> Option<(u32, bool, usize, u32, u32)> {
    let des0 = mem.read32(addr.wrapping_add(0x0)).ok()?;
    let size = mem.read32(addr.wrapping_add(0x4)).ok()? as usize;
    let buf = mem.read32(addr.wrapping_add(0x8)).ok()?;
    let next = mem.read32(addr.wrapping_add(0xC)).ok()?;
    // Last descriptor: LD bit in the ring format (bit 20) or the
    // single-shot format (bit 5).
    let last = (des0 & (1 << 20)) != 0 || (des0 & (1 << 5)) != 0;
    Some((des0, last, size, buf, next))
}

/// Clear the OWN bit(s) on a consumed descriptor so the driver can reuse it.
fn idmac_clear_own(mem: &mut crate::memory::Memory, addr: u32, des0: u32) {
    let cleared = des0 & !(1u32 << 31) & !(1u32 << 0);
    let _ = mem.write32(addr.wrapping_add(0x0), cleared);
}

/// DesignWare MMC/SD host controller with optional SDIO device.
pub struct DwMmc {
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
    /// IDMAC descriptor list address (DBADDR). A non-zero value arms the
    /// internal-DMA path: CMD53 data transfers then walk the descriptors from
    /// this address on the guest bus instead of using the PIO FIFO.
    dbaddr: u32,
    /// IDMAC interrupt enable register (IDINTEN).
    idinten: u32,
    /// IDMAC status register (IDSTS), write-1-to-clear.
    idsts: u32,
    /// True when a command done interrupt is pending auto-clear.
    cmd_done_pending: bool,
    /// True while an IDMAC descriptor walk is pending (performed in
    /// [`DwMmc::bus_poll`]).
    dma_active: bool,
    /// Direction of the active IDMAC transfer: false = card->host (read).
    dma_write: bool,
    /// Set by the network thread when frames are waiting; consumed on the
    /// emulation thread in `bus_poll` (the network thread never takes this
    /// peripheral's lock: that inverted the MMC/IRQ lock order and froze the
    /// UI under traffic).
    pub net_pending: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl DwMmc {
    pub fn new(base: u32) -> Self {
        Self {
            base,
            regs: [0; 0x100],
            trace: crate::env_flag!("METAEMU_TRACE_DW_MMC"),
            sdio_dev: None,
            fifo: std::collections::VecDeque::new(),
            data_xfer_active: false,
            data_byte_count: 0,
            data_bytes_done: 0,
            data_write: false,
            irq: None,
            irq_num: 0,
            dbaddr: 0,
            idinten: 0,
            idsts: 0,
            dma_active: false,
            dma_write: false,
            cmd_done_pending: false,
            net_pending: Default::default(),
        }
    }

    /// Whether the controller is in IDMAC (internal-DMA) mode: true once the
    /// driver has programmed a descriptor list base (DBADDR != 0). In this
    /// mode CMD53 bulk data flows through the DMA engine instead of the FIFO.
    fn dma_mode(&self) -> bool {
        self.dbaddr != 0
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
        if let Some(dev) = self.sdio_dev.as_mut() { dev.poll_net(); }
        self.sync_sdio_irq();
    }

    /// Level-sensitive card interrupt: while the card asserts it (and the
    /// function-1 interrupt is enabled in CCCR 0x04), RINTSTS.SDIO is set;
    /// a driver clear only sticks once the card has dropped the line.
    fn sync_sdio_irq(&mut self) {
        let on = self.sdio_dev.as_ref().is_some_and(|d| d.interrupt_pending());
        if on && self.regs[RINTSTS / 4] & INT_SDIO == 0 {
            if trace_extra() { eprintln!("[MMC] SDIO card interrupt"); }
            self.raise_int(INT_SDIO);
        }
    }

    fn update_irq(&mut self) {
        if let Some(irq) = &self.irq {
            let active = self.regs[MINTSTS / 4] & self.regs[INTMASK / 4] != 0;
            irq.lock().unwrap().set_level(self.irq_num, active);
            if mmc_irq_trace() {
                eprintln!("[MMC] IRQ line {} <- {} (MINTSTS={:#x} INTMASK={:#x})",
                    self.irq_num, active, self.regs[MINTSTS / 4], self.regs[INTMASK / 4]);
            }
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
        // DesignWare CMD register: command index in bits [5:0] (not [13:8]).
        let cmd_idx = (cmd_reg & 0x3F) as u8;
        if self.trace {
            eprintln!("[MMC] execute_cmd: cmd_reg={:#010x} cmd_idx={} arg={:#010x}",
                cmd_reg, cmd_idx, cmdarg);
        }
        // DesignWare CMD: [6] response_expect, [7] response_length,
        // [9] data_expected, [10] read/write (1 = write), [15] send_init.
        let data_expected = cmd_reg & (1 << 9) != 0;
        let rw = cmd_reg & (1 << 10) != 0;
        let resp_type = (cmd_reg >> 6) & 0x3;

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
            53 => self.cmd53(cmdarg, rw || cmdarg & 0x8000_0000 != 0),
            _ => {
                if self.trace {
                    eprintln!("[MMC] CMD{} not modelled", cmd_idx);
                }
                // Unknown command: respond with success anyway to avoid
                // the driver getting stuck in a retry loop.
                self.regs[RESP0 / 4] = 0;
            }
        }

        // Command done interrupt; the driver clears it (RINTSTS write-1).
        let _ = data_expected;
        self.raise_int(INT_CMD_DONE);
        self.sync_sdio_irq();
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

        // Block size from BLKSIZ, byte count as programmed in BYTCNT when set.
        let blksiz = (self.regs[0x1C / 4] & 0xFFFF) as usize;
        let block_size = if blksiz != 0 { blksiz } else { 256 };
        let count = if count == 0 { if block_mode { 0 } else { 512 } } else { count };
        let bytcnt = self.regs[0x20 / 4] as usize;
        let total_bytes = if bytcnt != 0 { bytcnt } else if block_mode { count * block_size } else { count };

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

        // IDMAC path: when the driver armed a descriptor list (DBADDR != 0)
        // the bulk data moves through the internal DMA controller, walked in
        // [`DwMmc::bus_poll`], and *not* through the PIO FIFO.
        if self.dma_mode() && total_bytes > 0 {
            self.dma_active = true;
            self.dma_write = rw;
            if self.trace {
                eprintln!(
                    "[MMC] CMD53 IDMAC {} {}B via descriptor list @{:#010x}",
                    if rw { "TX(host->card)" } else { "RX(card->host)" },
                    total_bytes, self.dbaddr
                );
            }
            // Completion (INT_DTO) is raised by bus_poll once the walk is done.
            return;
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
        self.sync_sdio_irq();
    }

    /// Walk one IDMAC descriptor chain, moving up to `data_byte_count` bytes
    /// between guest RAM (descriptors rooted at `dbaddr`) and the SDIO card.
    /// Only called from [`DwMmc::bus_poll`] while a DMA transfer is pending.
    fn dma_walk(&mut self, mem: &mut crate::memory::Memory) {
        if !self.dma_active {
            return;
        }
        let total = self.data_byte_count as usize;

        // Card->host (read): pull the whole transfer from the chip once, then
        // scatter it across the descriptor buffers in RAM.
        let mut whole: Vec<u8> = Vec::new();
        if !self.dma_write {
            if let Some(dev) = self.sdio_dev.as_mut() {
                whole = dev.cmd53_read(total);
            }
            whole.truncate(total);
        }

        let mut desc = self.dbaddr;
        let mut done = 0usize;
        let mut guard = 0u32;
        while done < total && guard < IDMAC_MAX_DESCRIPTORS {
            guard += 1;
            let (des0, last, size, buf, next) = match idmac_desc(mem, desc) {
                Some(v) => v,
                None => break,
            };
            if size == 0 {
                break;
            }
            let take = size.min(total - done);
            if self.dma_write {
                // host->card: feed the RAM buffer into the chip.
                match mem.get_slice(buf, take) {
                    Ok(s) => {
                        if let Some(dev) = self.sdio_dev.as_mut() {
                            dev.cmd53_feed(s);
                        }
                    }
                    Err(_) => break,
                }
            } else {
                // card->host: write the chip bytes into the RAM buffer.
                let part = &whole[done..done + take];
                if mem.write_bytes(buf, part).is_err() {
                    break;
                }
            }
            self.data_bytes_done += take as u32;
            done += take;
            // The DMA engine clears OWN on each consumed descriptor.
            idmac_clear_own(mem, desc, des0);
            if last || next == 0 || done >= total {
                break;
            }
            desc = next;
        }

        if done >= total {
            // TI (transmit) or RI (receive), plus NIS (normal interrupt
            // summary, bit 8) which the 0286 MMC ISR requires before it
            // completes a data command.
            self.idsts |= if self.dma_write { IDSTS_TI } else { IDSTS_RI } | IDSTS_NIS;
            self.dma_active = false;
            // Raises INT_DTO and (for a write) delivers the TX data to the
            // chip, or (for a read) consumes the RX frame.
            self.finish_data_xfer();
            if self.trace {
                eprintln!("[MMC] IDMAC transfer complete ({}B, IDSTS={:#x})", total, self.idsts);
            }
        } else if self.trace {
            eprintln!("[MMC] IDMAC partial transfer {}/{}B (guard={}, desc={:#010x})", done, total, guard, desc);
        }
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
                // DesignWare STATUS: [2] fifo_empty, [3] fifo_full,
                // [9] data_busy, [29:17] fifo_count.
                let fifo_words = self.fifo.len() as u32;
                let mut s = (fifo_words & 0x1FFF) << 17;
                if fifo_words >= 32 { s |= STATUS_FIFO_FULL; }
                if fifo_words == 0 { s |= STATUS_FIFO_EMPTY; }
                if self.data_xfer_active || self.dma_active { s |= STATUS_DATA_BUSY; }
                s
            }
            DBADDR => self.dbaddr,
            IDINTEN => self.idinten,
            IDSTS => self.idsts,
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
                if val & 0x8000_0000 != 0 && val & (1 << 21) != 0 {
                    // update_clock_registers_only: no bus command, no
                    // CMD_DONE; start_cmd (read back as 0) completes at once.
                } else if val & 0x8000_0000 != 0 {
                    // The DesignWare host starts a command on the CMD write
                    // itself. The model's original start bit (bit 0) is one
                    // trigger; but real commands also set the response-interrupt
                    // flag (bit 31), observed on the very first SDIO command
                    // the WLAN driver sends (e.g. CMD0 reset + CMDARG=0).
                    // Without this the command never executes and the driver
                    // blocks before DMA/scan.
                    self.execute_cmd();
                }
            }
            RINTSTS => {
                // Write 1 to clear.
                self.regs[idx] &= !val;
                self.regs[MINTSTS / 4] &= !val;
                self.update_irq();
                if val & INT_SDIO != 0 { self.sync_sdio_irq(); }
            }
            DBADDR => {
                self.dbaddr = val;
                self.regs[idx] = val;
            }
            IDINTEN => {
                self.idinten = val;
                self.regs[idx] = val;
            }
            IDSTS => {
                // Write 1 to clear.
                self.idsts &= !val;
                self.regs[idx] = self.idsts;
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

impl Peripheral for DwMmc {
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
    /// The dw_mmc internal DMA controller masters the bus when a descriptor
    /// list is armed, so it is polled for pending IDMAC walks.
    fn is_bus_master(&self) -> bool { true }

    fn bus_poll(&mut self, mem: &mut crate::memory::Memory) {
        let now = mem.now_us;
        if let Some(dev) = self.sdio_dev.as_mut() { dev.tick(now); }
        if self.net_pending.swap(false, std::sync::atomic::Ordering::AcqRel) {
            if let Some(dev) = self.sdio_dev.as_mut() { dev.poll_net(); }
        }
        self.sync_sdio_irq();
        if !self.dma_active {
            return;
        }
        self.dma_walk(mem);
    }
}

fn trace_extra() -> bool {
    static T: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *T.get_or_init(|| crate::env_flag!("METAEMU_TRACE_SDIO"))
}

/// `METAEMU_TRACE_MMCIRQ=1`: log MMC interrupt line assertions.
fn mmc_irq_trace() -> bool {
    static T: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *T.get_or_init(|| crate::env_flag!("METAEMU_TRACE_MMCIRQ"))
}
