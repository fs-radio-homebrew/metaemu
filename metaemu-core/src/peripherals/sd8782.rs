//! Marvell 88W8782 SDIO WiFi chip (station-side model of the firmware).
//!
//! The 0286 radio talks to the chip through the DesignWare SDIO host
//! (`dw_mmc`). The host driver is Marvell's MLAN/mwifiex design, so this model
//! implements the *chip firmware* side of that protocol instead of running
//! `sd8782_uapsta.bin`:
//!
//! * SD87xx function-1 register map (`HOST_INT_*`, read/write port bitmaps,
//!   per-port read lengths, card status, firmware status `0xFEDC` = ready,
//!   I/O port base);
//! * SDIO packets `{u16 len, u16 type}` on the I/O port: type 1 = host command
//!   (port 0), 0 = data (ports 1..15), 3 = event;
//! * host commands answered like the real firmware: `GET_HW_SPEC`,
//!   `MAC_ADDRESS`, `SCAN` (one emulated open access point), `ASSOCIATE`,
//!   everything else acknowledged with result 0;
//! * data frames: TxPD + 802.3 frame -> network backend, backend frame ->
//!   RxPD + 802.3 frame on a read port.
//!
//! The access point: SSID `METAEMU_WIFI_SSID` (default `metaemu`), security
//! `METAEMU_WIFI_SECURITY` = `wpa2` (default; any passphrase is accepted, the
//! chip's embedded supplicant reports the port open) or `open`, channel 6,
//! BSSID 02:4D:45:4D:55:01. Behind it is the user-mode NAT
//! of `metaemu-netbridge` (DHCP 10.0.2.15, gateway 10.0.2.2).
//!
//! `METAEMU_TRACE_SD8782=1` logs registers, commands and frames.

/// Host side of the WiFi interface (same trait as Ethernet).
pub use crate::peripherals::ksz8851::EthBackend;

// ---- SD87xx function-1 registers (mwifiex `mwifiex_reg_sd87xx`) ----------
const REG_HOST_INT_RSR: usize = 0x01;
const REG_HOST_INT_MASK: usize = 0x02;
const REG_HOST_INT_STATUS: usize = 0x03;
const REG_RD_BITMAP_L: usize = 0x04;
const REG_RD_BITMAP_U: usize = 0x05;
const REG_WR_BITMAP_L: usize = 0x06;
const REG_WR_BITMAP_U: usize = 0x07;
const REG_RD_LEN_P0: usize = 0x08; // + 2 * port, little endian
const REG_CARD_STATUS: usize = 0x30;
const REG_FW_STATUS_0: usize = 0x60;
const REG_FW_STATUS_1: usize = 0x61;
const REG_IO_PORT_0: usize = 0x78;

/// I/O port base published in 0x78..0x7A (CMD53 address of port 0).
const IO_PORT: u32 = 0x10000;

const UP_LD: u8 = 1 << 0; // card -> host data ready
const DN_LD: u8 = 1 << 1; // card ready for the next host write
const CARD_IO_READY: u8 = 0x08;
const DN_LD_CARD_RDY: u8 = 0x01;
const UP_LD_CARD_RDY: u8 = 0x02;
const FW_READY: u16 = 0xFEDC;

const TYPE_DATA: u16 = 0;
const TYPE_CMD: u16 = 1;
const TYPE_EVENT: u16 = 3;

const CTRL_PORT: usize = 0;
const NUM_PORTS: usize = 16;

/// Emulated access point.
const AP_BSSID: [u8; 6] = [0x02, 0x4D, 0x45, 0x4D, 0x55, 0x01];
const AP_CHANNEL: u8 = 6;
/// MAC address of the radio's WiFi interface.
const STA_MAC: [u8; 6] = [0x00, 0x22, 0x61, 0x4D, 0x45, 0x01];

// Host command codes (MLAN / mwifiex).
const CMD_GET_HW_SPEC: u16 = 0x0003;
const CMD_802_11_SCAN: u16 = 0x0006;
const CMD_802_11_ASSOCIATE: u16 = 0x0012;
const CMD_802_11_DEAUTHENTICATE: u16 = 0x0024;
const CMD_MAC_ADDRESS: u16 = 0x004D;
const CMD_802_11_RSSI_INFO: u16 = 0x00A4;
const CMD_802_11_SCAN_EXT: u16 = 0x0107;
const CMD_SUPPLICANT_PMK: u16 = 0x00C4;
const CMD_TX_RATE_QUERY: u16 = 0x007F;
const CMD_RECONFIGURE_TX_BUFF: u16 = 0x00D9;

// Events.
const EVENT_LINK_SENSED: u32 = 0x0004; // (0x0003 is LINK_LOST)
/// Embedded supplicant finished the 4-way handshake: data port open.
const EVENT_PORT_RELEASE: u32 = 0x002B;
const EVENT_EXT_SCAN_REPORT: u32 = 0x0058;

/// Card interrupt output to the host controller.
#[derive(Default)]
pub struct SdioIrq {
    /// True when the card is asserting an interrupt on the host.
    pub asserted: bool,
    callback: Option<Box<dyn Fn(bool) + Send + Sync>>,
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
            if let Some(cb) = &self.callback { cb(level); }
        }
    }
}

/// State of an in-progress CMD53 transfer.
struct Cmd53Xfer {
    write: bool,
    func: u8,
    addr: u32,
    op_inc: bool,
    write_buf: Vec<u8>,
}

pub struct Sd8782 {
    f0_regs: Vec<u8>,
    f1_regs: Vec<u8>,
    /// Packets waiting on each read port (complete SDIO packets).
    ports: [std::collections::VecDeque<Vec<u8>>; NUM_PORTS],
    /// Next data read port to use (1..15).
    next_rd_port: usize,
    pub backend: Option<std::sync::Arc<dyn EthBackend>>,
    pub irq: SdioIrq,
    pub rca: u16,
    selected: bool,
    pub fw_ready: bool,
    xfer: Option<Cmd53Xfer>,
    /// Associated with the emulated AP.
    associated: bool,
    ssid: Vec<u8>,
    /// AP advertises WPA2-PSK (RSN IE + privacy) instead of an open network.
    wpa2: bool,
    /// TLVs of the last SUPPLICANT_PMK "set" (SSID, passphrase, ...).
    supp_profile: Vec<u8>,
    /// Emulated time (µs) at which a queued packet raises UP_LD (the chip's
    /// processing latency). Time-based: counting bus polls made every reply
    /// wait ~20M instructions, i.e. seconds once the firmware idles.
    upld_deadline: Option<u64>,
    /// Emulated time of the last host bus poll.
    now_us: u64,
    pub tx_frames: u64,
    pub rx_frames: u64,
}

impl Default for Sd8782 {
    fn default() -> Self { Self::new() }
}

impl Sd8782 {
    pub fn new() -> Self {
        let ssid = std::env::var("METAEMU_WIFI_SSID").unwrap_or_else(|_| "metaemu".into()).into_bytes();
        let mut w = Self {
            f0_regs: vec![0; 256],
            f1_regs: vec![0; 256],
            ports: Default::default(),
            next_rd_port: 1,
            backend: None,
            irq: SdioIrq::new(),
            rca: 0,
            selected: false,
            fw_ready: false,
            xfer: None,
            associated: false,
            ssid: ssid[..ssid.len().min(32)].to_vec(),
            wpa2: !std::env::var("METAEMU_WIFI_SECURITY").map(|v| v.eq_ignore_ascii_case("open")).unwrap_or(false),
            supp_profile: Vec::new(),
            upld_deadline: None,
            now_us: 0,
            tx_frames: 0,
            rx_frames: 0,
        };
        w.init();
        w
    }

    fn init(&mut self) {
        // Function 0: CCCR.
        self.f0_regs.iter_mut().for_each(|b| *b = 0);
        self.f0_regs[0x00] = 0x32; // CCCR 3.0 / SDIO 3.0
        self.f0_regs[0x01] = 0x03;
        self.f0_regs[0x03] = 0x02; // function 1 ready
        self.f0_regs[0x08] = 0x13; // SMB | S4MI | LSC... (multi-block)
        // Function 1: firmware already running (no download needed).
        self.f1_regs.iter_mut().for_each(|b| *b = 0);
        self.f1_regs[REG_CARD_STATUS] = CARD_IO_READY | DN_LD_CARD_RDY | UP_LD_CARD_RDY;
        self.f1_regs[REG_FW_STATUS_0] = FW_READY as u8;
        self.f1_regs[REG_FW_STATUS_1] = (FW_READY >> 8) as u8;
        let io = IO_PORT.to_le_bytes();
        self.f1_regs[REG_IO_PORT_0..REG_IO_PORT_0 + 3].copy_from_slice(&io[..3]);
        self.f1_regs[REG_WR_BITMAP_L] = 0xFF;
        self.f1_regs[REG_WR_BITMAP_U] = 0xFF;
        for q in self.ports.iter_mut() { q.clear(); }
        self.next_rd_port = 1;
        self.associated = false;
        self.update_rd_regs();
        if trace() { eprintln!("[SD8782] initialized (fw status 0xFEDC, io port {:#x})", IO_PORT); }
    }

    /// Reset the card to its power-on state (CMD0).
    pub fn reset(&mut self) {
        self.selected = false;
        self.rca = 0;
        self.xfer = None;
        self.init();
        self.update_irq();
        if trace() { eprintln!("[SD8782] card reset"); }
    }

    /// Select or deselect the card (CMD7).
    pub fn select(&mut self, selected: bool) {
        self.selected = selected;
        if trace() { eprintln!("[SD8782] card {}", if selected { "selected" } else { "deselected" }); }
    }

    /// Connect the WiFi to `backend`.
    pub fn attach(&mut self, backend: std::sync::Arc<dyn EthBackend>) {
        self.backend = Some(backend);
    }

    // ---- interrupt / port bookkeeping --------------------------------------

    fn update_irq(&mut self) {
        let level = self.f1_regs[REG_HOST_INT_STATUS] & self.f1_regs[REG_HOST_INT_MASK] != 0;
        self.irq.set_level(level);
    }

    /// Recompute the read bitmap and per-port lengths from the port queues.
    fn update_rd_regs(&mut self) {
        let mut bm: u16 = 0;
        for p in 0..NUM_PORTS {
            let len = self.ports[p].front().map_or(0, |f| f.len()) as u16;
            if len != 0 { bm |= 1 << p; }
            self.f1_regs[REG_RD_LEN_P0 + 2 * p] = len as u8;
            self.f1_regs[REG_RD_LEN_P0 + 2 * p + 1] = (len >> 8) as u8;
        }
        self.f1_regs[REG_RD_BITMAP_L] = bm as u8;
        self.f1_regs[REG_RD_BITMAP_U] = (bm >> 8) as u8;
    }

    /// Queue an SDIO packet for the host on `port` and raise UP_LD.
    fn push_packet(&mut self, port: usize, ty: u16, body: &[u8]) {
        let len = (body.len() + 4) as u16;
        let mut pkt = Vec::with_capacity(len as usize);
        pkt.extend_from_slice(&len.to_le_bytes());
        pkt.extend_from_slice(&ty.to_le_bytes());
        pkt.extend_from_slice(body);
        self.ports[port].push_back(pkt);
        self.update_rd_regs();
        // The real chip answers after its own processing time; asserting the
        // card interrupt inside the host's transfer confuses the driver.
        if self.upld_deadline.is_none() { self.upld_deadline = Some(self.now_us + upld_latency_us()); }
    }

    /// Advance the card's clock by one host bus poll.
    pub fn tick(&mut self, now_us: u64) {
        self.now_us = now_us;
        if self.upld_deadline.is_some_and(|d| now_us >= d) {
            self.upld_deadline = None;
            if self.ports.iter().any(|q| !q.is_empty()) {
                // All write ports are free in this model: report DN_LD with
                // every interrupt so MLAN's data_sent flag is released.
                self.f1_regs[REG_HOST_INT_STATUS] |= UP_LD | DN_LD;
                self.update_irq();
            }
        }
    }

    /// True once the radio has joined the emulated AP.
    pub fn is_associated(&self) -> bool { self.associated }

    /// Pull frames from the backend into the data read ports.
    pub fn poll_net(&mut self) {
        let Some(b) = self.backend.clone() else { return };
        if !self.associated { while b.recv().is_some() {} return; }
        let queued: usize = self.ports[1..].iter().map(|q| q.len()).sum();
        let mut room = 32usize.saturating_sub(queued);
        while room > 0 {
            let Some(f) = b.recv() else { break };
            if f.len() < 14 { continue; }
            // RxPD (20 bytes) + 802.3 frame.
            let mut body = vec![0u8; 20];
            body[2..4].copy_from_slice(&(f.len() as u16).to_le_bytes()); // rx_pkt_length
            body[4..6].copy_from_slice(&20u16.to_le_bytes());            // rx_pkt_offset
            body[10] = 22;                                               // rx_rate
            body[12] = 40;                                               // snr
            body[13] = (-90i8) as u8;                                    // nf
            body.extend_from_slice(&f);
            let port = self.next_rd_port;
            self.next_rd_port = if port >= NUM_PORTS - 1 { 1 } else { port + 1 };
            if trace() { eprintln!("[SD8782] RX frame {}B -> port {}", f.len(), port); }
            self.push_packet(port, TYPE_DATA, &body);
            room -= 1;
        }
    }

    // ---- CMD52 ---------------------------------------------------------------

    /// SDIO CMD52: read or write one byte. Returns the R5 data byte.
    pub fn cmd52(&mut self, rw: bool, fn_num: u8, addr: u32, data: u8) -> u8 {
        if rw { self.reg_write(fn_num, addr as usize, data); data } else { self.reg_read(fn_num, addr as usize) }
    }

    fn reg_read(&mut self, func: u8, addr: usize) -> u8 {
        let v = match func {
            0 => *self.f0_regs.get(addr).unwrap_or(&0),
            1 => {
                let v = *self.f1_regs.get(addr).unwrap_or(&0xFF);
                // Status is clear-on-read for the bits armed in HOST_INT_RSR.
                if addr == REG_HOST_INT_STATUS {
                    let rsr = self.f1_regs[REG_HOST_INT_RSR];
                    if rsr != 0 { self.f1_regs[addr] &= !(v & rsr); self.update_irq(); }
                }
                v
            }
            _ => 0xFF,
        };
        if trace() && func == 1 && addr != REG_CARD_STATUS { eprintln!("[SD8782] F{} read @{:#04x} = {:#04x}", func, addr, v); }
        v
    }

    fn reg_write(&mut self, func: u8, addr: usize, val: u8) {
        if trace() { eprintln!("[SD8782] F{} write @{:#04x} = {:#04x}", func, addr, val); }
        match func {
            0 => if addr < self.f0_regs.len() { self.f0_regs[addr] = val },
            1 => {
                match addr {
                    // Write-0-to-clear (mwifiex writes ~bits to acknowledge).
                    REG_HOST_INT_STATUS => self.f1_regs[addr] &= val,
                    REG_RD_BITMAP_L..=REG_WR_BITMAP_U | REG_FW_STATUS_0 | REG_FW_STATUS_1 | REG_CARD_STATUS => {}
                    _ if addr < self.f1_regs.len() => self.f1_regs[addr] = val,
                    _ => {}
                }
                self.update_irq();
            }
            _ => {}
        }
    }

    // ---- CMD53 ---------------------------------------------------------------

    /// Begin a CMD53 transfer.
    pub fn cmd53_start(&mut self, rw: bool, func: u8, addr: u32, _count: usize, _block_mode: bool, op_inc: bool) {
        self.xfer = Some(Cmd53Xfer { write: rw, func, addr, op_inc, write_buf: Vec::new() });
    }

    /// Port addressed by a CMD53 to the I/O port window, if any.
    fn port_of(addr: u32) -> Option<usize> {
        (addr & !0xFFF == IO_PORT || addr & 0x1_F000 == IO_PORT).then(|| (addr & 0xF) as usize)
    }

    /// Data for a CMD53 read of `total` bytes.
    pub fn cmd53_read(&mut self, total: usize) -> Vec<u8> {
        let Some(x) = self.xfer.as_ref() else { return vec![0xFF; total] };
        if x.write { return vec![0xFF; total]; }
        let (func, addr, op_inc) = (x.func, x.addr, x.op_inc);
        if func == 1 {
            if let Some(port) = Self::port_of(addr) {
                let mut out = match self.ports[port].pop_front() {
                    Some(p) => {
                        if port != CTRL_PORT { self.rx_frames += 1; }
                        if trace() { eprintln!("[SD8782] host read port {} ({}B of {})", port, p.len(), total); }
                        p
                    }
                    None => {
                        if trace() { eprintln!("[SD8782] host read empty port {} ({}B)", port, total); }
                        Vec::new()
                    }
                };
                out.resize(total, 0);
                self.update_rd_regs();
                if self.ports.iter().all(|q| q.is_empty()) {
                    self.f1_regs[REG_HOST_INT_STATUS] &= !UP_LD;
                } else if self.upld_deadline.is_none() {
                    // More packets queued: interrupt again for the next one.
                    self.upld_deadline = Some(self.now_us + upld_latency_us());
                }
                self.update_irq();
                return out;
            }
        }
        // Register-file block reads walk the registers even in fixed-address
        // mode (mwifiex reads the 64-byte MP register block that way).
        let op_inc = op_inc || func == 1;
        (0..total).map(|i| {
            let a = if op_inc { addr as usize + i } else { addr as usize };
            match func {
                0 => *self.f0_regs.get(a).unwrap_or(&0),
                1 => *self.f1_regs.get(a).unwrap_or(&0xFF),
                _ => 0xFF,
            }
        }).collect::<Vec<u8>>().tap(|_| {
            // A block read of the register file reads HOST_INT_STATUS too.
            if func == 1 && op_inc && (addr as usize) <= REG_HOST_INT_STATUS && addr as usize + total > REG_HOST_INT_STATUS {
                let rsr = self.f1_regs[REG_HOST_INT_RSR];
                if rsr != 0 { self.f1_regs[REG_HOST_INT_STATUS] &= !rsr; self.update_irq(); }
            }
        })
    }

    /// Feed CMD53 write data.
    pub fn cmd53_feed(&mut self, buf: &[u8]) {
        if let Some(x) = self.xfer.as_mut() { x.write_buf.extend_from_slice(buf); }
    }

    /// Finish a CMD53 write: deliver the data to the port or register file.
    pub fn cmd53_finish(&mut self, write: bool, func: u8, addr: u32, op_inc: bool) {
        let Some(x) = self.xfer.take() else { return };
        if !write || !x.write { return; }
        let data = x.write_buf;
        if func == 1 {
            if let Some(port) = Self::port_of(addr) {
                self.host_packet(port, &data);
                self.f1_regs[REG_HOST_INT_STATUS] |= DN_LD;
                self.update_irq();
                return;
            }
        }
        for (i, &b) in data.iter().enumerate() {
            let a = if op_inc { addr as usize + i } else { addr as usize };
            self.reg_write(func, a, b);
        }
    }

    /// Called by the host after a read transfer completes.
    pub fn rx_frame_consumed(&mut self) {}

    /// Interrupt pending (status & mask).
    pub fn interrupt_pending(&self) -> bool {
        self.f1_regs[REG_HOST_INT_STATUS] & self.f1_regs[REG_HOST_INT_MASK] != 0
    }

    // ---- packets from the host -------------------------------------------------

    fn host_packet(&mut self, port: usize, data: &[u8]) {
        if data.len() < 4 { return; }
        let len = (u16::from_le_bytes([data[0], data[1]]) as usize).min(data.len());
        let ty = u16::from_le_bytes([data[2], data[3]]);
        let body = &data[4..len.max(4)];
        match ty {
            TYPE_CMD => self.host_command(body),
            TYPE_DATA => self.host_data(body),
            _ => if trace() { eprintln!("[SD8782] host packet type {} on port {} ({}B)", ty, port, len); },
        }
    }

    fn host_data(&mut self, pd: &[u8]) {
        // TxPD: bss_type, bss_num, tx_pkt_length u16, tx_pkt_offset u16, ...
        if pd.len() < 8 { return; }
        let plen = u16::from_le_bytes([pd[2], pd[3]]) as usize;
        let poff = u16::from_le_bytes([pd[4], pd[5]]) as usize;
        if poff + plen > pd.len() || plen < 14 { return; }
        let frame = pd[poff..poff + plen].to_vec();
        if trace() { eprintln!("[SD8782] TX frame {}B (assoc={})", plen, self.associated); }
        if self.associated {
            if let Some(b) = &self.backend { b.send(frame); self.tx_frames += 1; }
        }
    }

    fn push_event(&mut self, ev: u32, data: &[u8]) {
        let mut e = ev.to_le_bytes().to_vec();
        e.extend_from_slice(data);
        if trace() { eprintln!("[SD8782] EVENT {:#06x}", ev); }
        self.push_packet(CTRL_PORT, TYPE_EVENT, &e);
    }

    fn host_command(&mut self, c: &[u8]) {
        if c.len() < 8 { return; }
        let cmd = u16::from_le_bytes([c[0], c[1]]);
        let seq = u16::from_le_bytes([c[4], c[5]]);
        let payload = &c[8..c.len().min(u16::from_le_bytes([c[2], c[3]]) as usize).max(8)];
        if trace() {
            eprintln!("[SD8782] CMD {:#06x} seq {} ({}B)", cmd, seq, c.len());
            if crate::env_flag!("METAEMU_TRACE_SD8782_HEX") {
                let h: Vec<String> = c.iter().map(|b| format!("{:02x}", b)).collect();
                eprintln!("[SD8782]   {}", h.join(" "));
            }
        }
        let (resp, after): (Vec<u8>, Option<(u32, Vec<u8>)>) = match cmd {
            CMD_GET_HW_SPEC => (self.hw_spec(), None),
            CMD_MAC_ADDRESS => {
                let mut r = payload.to_vec();
                r.resize(8, 0);
                r[2..8].copy_from_slice(&STA_MAC);
                (r, None)
            }
            CMD_802_11_SCAN => (self.scan_response(), None),
            CMD_802_11_SCAN_EXT => (payload.to_vec(), Some((EVENT_EXT_SCAN_REPORT, self.ext_scan_report()))),
            CMD_802_11_ASSOCIATE => {
                self.associated = true;
                // ieee_types_assoc_rsp: capability, status 0, AID, then IEs.
                let cap: u16 = 0x0401 | if self.wpa2 { 0x0010 } else { 0 };
                let mut r = cap.to_le_bytes().to_vec();
                r.extend_from_slice(&[0, 0, 0x01, 0xC0]);
                r.extend_from_slice(&[1, 8, 0x82, 0x84, 0x8B, 0x96, 0x0C, 0x12, 0x18, 0x24]);
                eprintln!("[WIFI] associated with '{}'", String::from_utf8_lossy(&self.ssid));
                (r, Some((EVENT_LINK_SENSED, Vec::new())))
            }
            CMD_SUPPLICANT_PMK => {
                // action u16, cache_result u16, TLVs. Set (1) stores the
                // profile, get (0) returns it, clear (2) drops it.
                let action = payload.get(..2).map_or(0, |a| u16::from_le_bytes([a[0], a[1]]));
                match action {
                    1 => { self.supp_profile = payload.get(4..).unwrap_or(&[]).to_vec(); (payload.to_vec(), None) }
                    2 => { self.supp_profile.clear(); (payload.to_vec(), None) }
                    _ => {
                        let mut r = payload.get(..4).unwrap_or(&[0, 0, 0, 0]).to_vec();
                        r.extend_from_slice(&self.supp_profile);
                        (r, None)
                    }
                }
            }
            // HostCmd_DS_TXBUF_CFG {action, buff_size, mp_end_port, reserved}:
            // MLAN derives its SDIO data-port mask from mp_end_port; echoing
            // the request's 0 there leaves it with no data port at all.
            CMD_RECONFIGURE_TX_BUFF => {
                let mut r = payload.to_vec();
                r.resize(8, 0);
                if u16::from_le_bytes([r[2], r[3]]) == 0 { r[2..4].copy_from_slice(&2048u16.to_le_bytes()); }
                r[4..6].copy_from_slice(&15u16.to_le_bytes());
                (r, None)
            }
            // tx_rate (rate index: 11 = 54 Mbit/s OFDM), ht_info.
            CMD_TX_RATE_QUERY => (if self.associated { vec![11, 0] } else { vec![0, 0] }, None),
            CMD_802_11_DEAUTHENTICATE => { self.associated = false; (payload.to_vec(), None) }
            CMD_802_11_RSSI_INFO => {
                let mut r = payload.to_vec();
                r.resize(26, 0);
                for i in (6..26).step_by(2) { r[i] = if (i / 2) % 2 == 1 { 0xD8 } else { 0xA6 }; r[i + 1] = 0xFF; }
                (r, None)
            }
            _ => (payload.to_vec(), None),
        };
        let mut body = Vec::with_capacity(8 + resp.len());
        body.extend_from_slice(&(cmd | 0x8000).to_le_bytes());
        body.extend_from_slice(&((8 + resp.len()) as u16).to_le_bytes());
        body.extend_from_slice(&seq.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes()); // result: OK
        body.extend_from_slice(&resp);
        self.push_packet(CTRL_PORT, TYPE_CMD, &body);
        if let Some((ev, data)) = after {
            self.push_event(ev, &data);
            // Any security (WPA/WPA2 via the firmware supplicant) or none:
            // the emulated AP accepts the key, so the port opens at once.
            if ev == EVENT_LINK_SENSED { self.push_event(EVENT_PORT_RELEASE, &[]); }
        }
    }

    fn hw_spec(&self) -> Vec<u8> {
        let mut r = Vec::new();
        r.extend_from_slice(&2u16.to_le_bytes());      // hw_if_version
        r.extend_from_slice(&0x8782u16.to_le_bytes()); // version
        r.extend_from_slice(&0u16.to_le_bytes());
        r.extend_from_slice(&32u16.to_le_bytes());     // num_of_mcast_adr
        r.extend_from_slice(&STA_MAC);                 // permanent_addr
        r.extend_from_slice(&0x30u16.to_le_bytes());   // region_code (ETSI)
        r.extend_from_slice(&1u16.to_le_bytes());      // number_of_antenna
        r.extend_from_slice(&0x0E0B_4B0Eu32.to_le_bytes()); // fw_release_number 14.75.11.14
        r.extend_from_slice(&[0u8; 12]);               // reserved_1..3
        r.extend_from_slice(&0x0000_0B03u32.to_le_bytes()); // fw_cap_info: bg + n
        r.extend_from_slice(&0x0042_0000u32.to_le_bytes()); // dot_11n_dev_cap
        r.push(0x11);                                  // dev_mcs_support 1x1
        r.extend_from_slice(&15u16.to_le_bytes());     // mp_end_port
        r.extend_from_slice(&0u16.to_le_bytes());
        r.extend_from_slice(&[0u8; 8]);
        r
    }

    /// One BSS descriptor (legacy SCAN response format).
    fn bss_entry(&self) -> Vec<u8> {
        let mut ies = Vec::new();
        ies.push(0); ies.push(self.ssid.len() as u8); ies.extend_from_slice(&self.ssid);
        ies.extend_from_slice(&[1, 8, 0x82, 0x84, 0x8B, 0x96, 0x0C, 0x12, 0x18, 0x24]);
        ies.extend_from_slice(&[3, 1, AP_CHANNEL]);
        ies.extend_from_slice(&[50, 4, 0x30, 0x48, 0x60, 0x6C]);
        if self.wpa2 {
            // RSN IE: version 1, group CCMP, 1 pairwise CCMP, 1 AKM PSK, caps 0.
            ies.extend_from_slice(&[48, 20, 1, 0, 0x00, 0x0F, 0xAC, 4, 1, 0, 0x00, 0x0F, 0xAC, 4,
                                    1, 0, 0x00, 0x0F, 0xAC, 2, 0, 0]);
        }
        let mut e = Vec::new();
        let fixed = 6 + 1 + 8 + 2 + 2;
        e.extend_from_slice(&((fixed + ies.len()) as u16).to_le_bytes());
        e.extend_from_slice(&AP_BSSID);
        e.push(40);                                    // rssi (-40 dBm)
        e.extend_from_slice(&0u64.to_le_bytes());      // timestamp
        e.extend_from_slice(&100u16.to_le_bytes());    // beacon interval
        // ESS | short slot (| privacy for WPA2).
        e.extend_from_slice(&(0x0401u16 | if self.wpa2 { 0x0010 } else { 0 }).to_le_bytes());
        e.extend_from_slice(&ies);
        e
    }

    fn scan_response(&self) -> Vec<u8> {
        let bss = self.bss_entry();
        let mut r = Vec::new();
        r.extend_from_slice(&(bss.len() as u16).to_le_bytes()); // bss_descript_size
        r.push(1);                                               // number_of_sets
        r.extend_from_slice(&bss);
        // TSF TLV (0x0113): 8 bytes per BSS.
        r.extend_from_slice(&0x0113u16.to_le_bytes());
        r.extend_from_slice(&8u16.to_le_bytes());
        r.extend_from_slice(&0u64.to_le_bytes());
        // ChanBand TLV (0x012A): radio_type, chan_num.
        r.extend_from_slice(&0x012Au16.to_le_bytes());
        r.extend_from_slice(&2u16.to_le_bytes());
        r.extend_from_slice(&[0, AP_CHANNEL]);
        r
    }

    fn ext_scan_report(&self) -> Vec<u8> {
        // mwifiex_event_scan_result: event_id u16, bss_index u8, bss_type u8,
        // more_event u8, reserved[3], buf_size u16, num_of_set u8, then
        // {TLV 0x0101 BSS_SCAN_RSP(ies...)} + {TLV 0x0102 BSS_SCAN_INFO}.
        let bss = self.bss_entry();
        let mut body = Vec::new();
        body.extend_from_slice(&0x0101u16.to_le_bytes());
        body.extend_from_slice(&((bss.len() - 2) as u16).to_le_bytes());
        body.extend_from_slice(&bss[2..]);
        body.extend_from_slice(&0x0102u16.to_le_bytes());
        body.extend_from_slice(&14u16.to_le_bytes());
        body.extend_from_slice(&(-40i16).to_le_bytes()); // rssi
        body.extend_from_slice(&(-90i16).to_le_bytes()); // anpi
        body.push(AP_CHANNEL); body.push(0);             // cca busy fraction, radio type
        body.extend_from_slice(&[0, AP_CHANNEL]);        // band, channel
        body.extend_from_slice(&0u64.to_le_bytes()[..6]); // tsf (partial)
        let mut r = vec![0, 0, 0, 0, 0, 0];
        r.extend_from_slice(&(body.len() as u16).to_le_bytes());
        r.push(1);
        r.extend_from_slice(&body);
        r
    }
}

/// Tiny helper to run a closure on a value and return it.
trait Tap: Sized { fn tap(self, f: impl FnOnce(&Self)) -> Self { f(&self); self } }
impl<T> Tap for T {}

/// Card reply latency in emulated µs (METAEMU_SD8782_LATENCY_US, default 200).
fn upld_latency_us() -> u64 {
    static L: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *L.get_or_init(|| std::env::var("METAEMU_SD8782_LATENCY_US").ok().and_then(|v| v.parse().ok()).unwrap_or(200).max(1))
}

fn trace() -> bool {
    static T: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *T.get_or_init(|| crate::env_flag!("METAEMU_TRACE_SD8782"))
}
