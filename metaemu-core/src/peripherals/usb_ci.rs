//! ChipIdea/TDI "4x" USB device controller register model (0x0200C000, from the imageA board resource
//! table: jos_find_resource -> base 0x0200C000),
//! as driven by imageA's Jungo `tdi4x` DCD (usb_tdi4x.S). Register map from
//! the standard ChipIdea layout and the offsets used by the driver:
//!   0x00C HWDEVICE (bits 5:1 = device endpoints) - read by tdi4x init
//!   0x100 CAPLENGTH/HCIVERSION, 0x120 DCIVERSION, 0x124 DCCPARAMS
//!   0x140 USBCMD (bit0 RS, bit1 RST self-clearing)  0x144 USBSTS (W1C)
//!   0x148 USBINTR  0x14C FRINDEX  0x154 DEVICEADDR  0x158 ENDPTLISTADDR
//!   0x184 PORTSC1  0x1A4 OTGSC  0x1A8 USBMODE (2 = device)
//!   0x1AC ENDPTSETUPSTAT (W1C)  0x1B0 ENDPTPRIME  0x1B4 ENDPTFLUSH (self-clear)
//!   0x1B8 ENDPTSTAT  0x1BC ENDPTCOMPLETE (W1C)  0x1C0.. ENDPTCTRLn
//! The USB bus/host side is modelled by `crate::usb_host` (enumeration +
//! DFU over EP0 through the dQH/dTD structures at ENDPTLISTADDR). Without it
//! the controller stays detached, as on a board without a PC connected.
//! Host mode (EHCI-compatible, offsets from `CAPLENGTH`, i.e. +0x140 here):
//!   0x140 USBCMD (RS/RST/PSE/ASE/IAAD)  0x144 USBSTS (W1C)
//!   0x148 USBINTR  0x14C FRINDEX  0x154 PERIODICLISTBASE  0x158 ASYNCLISTADDR
//!   0x180 CONFIGFLAG  0x184 PORTSC1  (0x1A8 USBMODE: 3 = host)
//! The async schedule walks EHCI 1.0 data structures straight out of guest
//! memory: qHD (link, endpoint characteristics, endpoint capabilities,
//! current qTD, then the 8-word overlay) with a qTD chain behind it
//! (next, altnext, token, buffer[5]). The controller reaches this mode only
//! when software says so: USBMODE = host, exactly as the firmware does
//! (`USBMODE |= 3` during USB init) and as `sdk/.../ehci.c` now does.
//! Assumption: HWDEVICE reports 4 device endpoints (DEVEP=4, DC=1).

use crate::peripherals::{trace_mmio, Peripheral, SystemIrqController};
use std::sync::{Arc, Mutex};

pub const USB_CI_BASE: u32 = 0x0200_C000;
/// imageA registers the tdi4x ISR with irq_register_handler(.., 0x48) -> IRQ 76.
pub const USB_IRQ: u32 = 0x48 + 4;

// Register offsets.
pub const USBCMD: u32 = 0x140;
pub const USBSTS: u32 = 0x144;
pub const USBINTR: u32 = 0x148;
pub const DEVICEADDR: u32 = 0x154;
pub const ENDPTLISTADDR: u32 = 0x158;
pub const PORTSC1: u32 = 0x184;
pub const ENDPTSETUPSTAT: u32 = 0x1AC;
pub const ENDPTPRIME: u32 = 0x1B0;
pub const ENDPTFLUSH: u32 = 0x1B4;
pub const ENDPTSTAT: u32 = 0x1B8;
pub const ENDPTCOMPLETE: u32 = 0x1BC;
pub const ENDPTCTRL0: u32 = 0x1C0;
// USBSTS / USBINTR bits.
pub const STS_UI: u32 = 1 << 0;
pub const STS_PCI: u32 = 1 << 2;
pub const STS_URI: u32 = 1 << 6;

const HWDEVICE: u32 = (4 << 1) | 1;
const DCCPARAMS: u32 = (1 << 7) | 4; // DC, DEN=4
const CAPLENGTH: u32 = 0x0100_0040;  // HCIVERSION 0x0100, CAPLENGTH 0x40
const DCIVERSION: u32 = 0x0001;

// Host-mode (EHCI) registers and bits.
pub const HCSPARAMS: u32 = 0x104;
pub const HCCPARAMS: u32 = 0x108;
pub const FRINDEX: u32 = 0x14C;
pub const PERIODICLISTBASE: u32 = 0x154;
pub const ASYNCLISTADDR: u32 = 0x158;
pub const USBMODE: u32 = 0x1A8;
const CMD_RS: u32 = 1 << 0;
const CMD_RST: u32 = 1 << 1;
const CMD_PSE: u32 = 1 << 4;
const CMD_ASE: u32 = 1 << 5;
const CMD_IAA: u32 = 1 << 6;
pub const STS_USBINT: u32 = 1 << 0;
pub const STS_ERR: u32 = 1 << 1;
pub const STS_AAI: u32 = 1 << 5;
const STS_HCH: u32 = 1 << 12;
const STS_PS: u32 = 1 << 14;
const STS_AS: u32 = 1 << 15;
const PS_CCS: u32 = 1 << 0;
const PS_CSC: u32 = 1 << 1;
const PS_PE: u32 = 1 << 2;
const PS_PEC: u32 = 1 << 3;
const PS_OCC: u32 = 1 << 5;
const PS_PR: u32 = 1 << 8;
const PS_HSP: u32 = 1 << 9;
const PS_PP: u32 = 1 << 12;
const PS_PFSC: u32 = 1 << 24;
const PS_PSPD_SHIFT: u32 = 26;
/// One root port, port power control (ChipIdea host).
const HCSPARAMS_VAL: u32 = 0x0000_0011;
/// Programmable frame list, async park capable.
const HCCPARAMS_VAL: u32 = 0x0000_0006;
/// HWHOST (0x008): host capable, 1 port.
const HWHOST: u32 = 0x0000_0001;
// qTD token bits.
const QTD_ACTIVE: u32 = 1 << 7;
const QTD_HALTED: u32 = 1 << 6;
const QTD_XACT: u32 = 1 << 3;
const QTD_IOC: u32 = 1 << 15;
const QTD_DT: u32 = 1 << 31;
/// Polls (~1024 instructions each) between port power and connect.
const CONNECT_DELAY: u32 = 64;

use super::usb_host_fat32::{MscDevice, UsbResult};

pub struct UsbCi {
    base: u32,
    regs: Vec<u32>, // word-indexed, 0x1000 bytes
    irq: Option<Arc<Mutex<SystemIrqController>>>,
    /// Device plugged into the host root port (USB stick).
    pub device: Option<MscDevice>,
    connect_timer: u32,
    port_reset: u32,
    trace: bool,
}

impl UsbCi {
    pub fn new(base: u32) -> Self {
        let trace = std::env::var_os("METAEMU_TRACE_EHCI").is_some();
        let mut s = Self { base, regs: vec![0; 0x400], irq: None, device: None, connect_timer: 0, port_reset: 0, trace };
        s.reset_ctrl();
        s
    }
    pub fn with_irq(mut self, irq: Arc<Mutex<SystemIrqController>>) -> Self { self.irq = Some(irq); self }
    /// Plug a mass-storage stick into the host root port.
    pub fn attach_device(&mut self, dev: MscDevice) { self.device = Some(dev); self.connect_timer = 0; }
    /// Register access for the bus-side (host) model.
    pub fn r(&self, o: u32) -> u32 { self.regs[(o / 4) as usize] }
    pub fn w(&mut self, o: u32, v: u32) { self.regs[(o / 4) as usize] = v; }
    /// Set USBSTS bits (bus events) and update the interrupt line.
    pub fn raise(&mut self, sts: u32) { let v = self.r(USBSTS) | sts; self.w(USBSTS, v); self.update_irq(); }
    /// USB interrupt is level: (USBSTS & USBINTR) != 0.
    pub fn update_irq(&mut self) {
        let active = self.r(USBSTS) & self.r(USBINTR) & 0x1FF != 0;
        if let Some(i) = &self.irq { i.lock().unwrap().set_level(USB_IRQ, active); }
    }
    /// Controller reset (USBCMD.RST): operational registers to defaults.
    fn reset_ctrl(&mut self) {
        for o in (0x140..0x200).step_by(4) { self.w(o, 0); }
        self.w(0x140, 0x0008_0000); // USBCMD: ITC = 8 microframes
        // PORTSC1: not connected. HCSPARAMS.PPC = 1, so the root port comes up
        // *powered* (PP=1) even in host mode: software must not have to write
        // PP before a device can appear (EHCI 1.0, PORTSC defaults).
        self.w(0x184, PS_PP);
        self.connect_timer = 0;
        self.port_reset = 0;
        self.update_irq();
    }
    pub fn host_mode(&self) -> bool { self.r(USBMODE) & 3 == 3 }

    fn host_status(&self) -> u32 {
        let cmd = self.r(USBCMD);
        let mut v = self.r(USBSTS) & !(STS_HCH | STS_PS | STS_AS | (1 << 13));
        if cmd & CMD_RS == 0 { v |= STS_HCH; }
        if cmd & CMD_PSE != 0 { v |= STS_PS; }
        if cmd & CMD_ASE != 0 { v |= STS_AS; }
        v
    }

    fn port_write(&mut self, val: u32) {
        let old = self.r(PORTSC1);
        let w1c = val & (PS_CSC | PS_PEC | PS_OCC);
        let ro = PS_CCS | PS_CSC | PS_PEC | PS_OCC | PS_HSP | (3 << PS_PSPD_SHIFT) | (3 << 10);
        let mut v = (old & ro & !w1c) | (val & !ro);
        // PE can only be cleared by software.
        v = if val & PS_PE == 0 { v & !PS_PE } else { v | (old & PS_PE) };
        if v & PS_PP == 0 { v &= !(PS_PE | PS_PR); }
        if val & PS_PR != 0 && old & PS_PR == 0 {
            v &= !PS_PE;
            self.port_reset = 4;
            if self.trace { eprintln!("[EHCI] port reset start"); }
        }
        self.w(PORTSC1, v);
    }

    /// Finish a port reset: the ChipIdea clears PR by itself and enables the port.
    fn port_tick(&mut self) {
        if self.port_reset == 0 { return; }
        self.port_reset -= 1;
        if self.port_reset != 0 { return; }
        let mut v = self.r(PORTSC1) & !PS_PR;
        if v & PS_CCS != 0 {
            let hs = v & PS_PFSC == 0;
            v |= PS_PE;
            v &= !(3 << PS_PSPD_SHIFT | PS_HSP);
            if hs { v |= 2 << PS_PSPD_SHIFT | PS_HSP; }
            if let Some(d) = self.device.as_mut() { d.bus_reset(hs); }
            if self.trace { eprintln!("[EHCI] port reset done: enabled, {} speed", if hs { "high" } else { "full" }); }
        }
        self.w(PORTSC1, v);
    }

    fn host_poll(&mut self, mem: &mut crate::memory::Memory) {
        let cmd = self.r(USBCMD);
        if cmd & CMD_RS == 0 { return; }
        let fr = (self.r(FRINDEX) + 8) & 0x3FFF;
        self.w(FRINDEX, fr);
        self.port_tick();
        // Hot-plug: connect once the port is powered.
        let ps = self.r(PORTSC1);
        if self.device.is_some() && ps & PS_CCS == 0 && ps & PS_PP != 0 {
            self.connect_timer += 1;
            if self.connect_timer >= CONNECT_DELAY {
                if self.trace { eprintln!("[EHCI] device connected"); }
                self.w(PORTSC1, ps | PS_CCS | PS_CSC);
                self.raise(STS_PCI);
            }
        }
        if cmd & CMD_IAA != 0 {
            self.w(USBCMD, cmd & !CMD_IAA);
            self.raise(STS_AAI);
        }
        if cmd & CMD_ASE != 0 { self.run_async(mem); }
    }

    fn run_async(&mut self, mem: &mut crate::memory::Memory) {
        let head = self.r(ASYNCLISTADDR) & !0x1F;
        if head == 0 { return; }
        let mut qh = head;
        let mut sts = 0;
        for _ in 0..64 {
            sts |= self.process_qh(mem, qh);
            let Some(link) = rd32(mem, qh) else { break };
            if link & 1 != 0 { break; }
            qh = link & !0x1F;
            if qh == head { break; }
        }
        if sts != 0 { self.raise(sts); }
    }

    /// Execute the qTD chain of one queue head; returns USBSTS bits to raise.
    fn process_qh(&mut self, mem: &mut crate::memory::Memory, qh: u32) -> u32 {
        let mut sts = 0;
        for _ in 0..32 {
            let Some(mut token) = rd32(mem, qh + 0x18) else { return sts };
            if token & QTD_ACTIVE == 0 {
                if token & QTD_HALTED != 0 { return sts; }
                let next = rd32(mem, qh + 0x10).unwrap_or(1);
                if next & 1 != 0 { return sts; }
                let qtd = next & !0x1F;
                let ch = rd32(mem, qh + 4).unwrap_or(0);
                let mut ov = [0u32; 8];
                for (i, w) in ov.iter_mut().enumerate() { *w = rd32(mem, qtd + 4 * i as u32).unwrap_or(0); }
                if ch & (1 << 14) == 0 { // DTC=0: toggle kept in the QH
                    ov[2] = (ov[2] & !QTD_DT) | (token & QTD_DT);
                }
                if ov[2] & QTD_ACTIVE == 0 { return sts; }
                wr32(mem, qh + 0x0C, qtd);
                for (i, w) in ov.iter().enumerate() { wr32(mem, qh + 0x10 + 4 * i as u32, *w); }
                token = ov[2];
            }
            match self.execute(mem, qh, token) {
                None => return sts, // NAK: retry on the next poll
                Some((new_token, short)) => {
                    wr32(mem, qh + 0x18, new_token);
                    let qtd = rd32(mem, qh + 0x0C).unwrap_or(0) & !0x1F;
                    if qtd != 0 { wr32(mem, qtd + 8, new_token); }
                    if new_token & QTD_HALTED != 0 {
                        return sts | STS_ERR | if new_token & QTD_IOC != 0 { STS_USBINT } else { 0 };
                    }
                    if new_token & QTD_IOC != 0 || short { sts |= STS_USBINT; }
                    if short {
                        let alt = rd32(mem, qh + 0x14).unwrap_or(1);
                        if alt & 1 == 0 { wr32(mem, qh + 0x10, alt); }
                    }
                }
            }
        }
        sts
    }

    /// One qTD (overlay in the QH) against the device. None = NAK.
    fn execute(&mut self, mem: &mut crate::memory::Memory, qh: u32, token: u32) -> Option<(u32, bool)> {
        let (addr, ep) = (qh_addr(rd32(mem, qh + 4).unwrap_or(0)), qh_ep(rd32(mem, qh + 4).unwrap_or(0)));
        let maxpkt = qh_maxpkt(rd32(mem, qh + 4).unwrap_or(0));
        let pid = (token >> 8) & 3;
        let total = ((token >> 16) & 0x7FFF) as usize;
        let cpage = (token >> 12) & 7;
        let mut pages = [0u32; 5];
        for (i, p) in pages.iter_mut().enumerate() { *p = rd32(mem, qh + 0x1C + 4 * i as u32).unwrap_or(0); }
        let offset = pages[0] & 0xFFF;
        let bus_addr = |k: usize| -> u32 {
            let pos = offset as usize + k;
            let page = (cpage as usize + pos / 4096).min(4);
            (pages[page] & !0xFFF) + (pos % 4096) as u32
        };
        let enabled = self.r(PORTSC1) & PS_PE != 0;
        let fail = |t: u32| Some((((t & !QTD_ACTIVE) | QTD_HALTED | QTD_XACT) & !(3 << 10), false));
        let Some(dev) = self.device.as_mut().filter(|d| enabled && d.address == addr) else {
            if self.trace { eprintln!("[EHCI] qh {:#x}: no device at addr {} (enabled={})", qh, addr, enabled); }
            return fail(token);
        };
        let res = match pid {
            2 | 0 => {
                let mut data = vec![0u8; total];
                for (k, b) in data.iter_mut().enumerate() { *b = rd8(mem, bus_addr(k)); }
                if pid == 2 { dev.setup(&data) } else { dev.transfer(ep, false, &data, total) }
            }
            1 => dev.transfer(ep, true, &[], total),
            _ => return fail(token),
        };
        if self.trace {
            eprintln!("[EHCI] qh {:#x} dev{} ep{} {} len={} -> {}", qh, addr, ep,
                ["OUT", "IN", "SETUP", "?"][pid as usize], total,
                match &res { UsbResult::Ok(d) => format!("ok {}", if pid == 1 { d.len() } else { total }), UsbResult::Nak => "NAK".into(), UsbResult::Stall => "STALL".into() });
            // Bulk-out command block: show where the firmware built it and which CDB
            // opcode it carries, so a stalled BOT state is readable from the log.
            if pid == 0 && ep == crate::peripherals::usb_host_fat32::EP_BULK_OUT && total >= 16 {
                let a = bus_addr(0);
                eprintln!("[EHCI]   cbw buf={:#x} sig={:#010x} tag={} cdb={:#04x}/{:#04x} dlen={}",
                    a, rd32(mem, a).unwrap_or(0), rd32(mem, a + 4).unwrap_or(0),
                    rd8(mem, a + 15), rd8(mem, a + 16), rd32(mem, a + 8).unwrap_or(0));
            }
            if matches!(res, UsbResult::Stall) {
                // A stall is almost always a qHD the model decoded differently
                // from the firmware: show the raw words (addr|ep|speed|mps, S/C-mask).
                let dw: Vec<String> = (0..4).map(|k| format!("{:08x}", rd32(mem, qh + 4 * k as u32).unwrap_or(0))).collect();
                eprintln!("[EHCI] qh {:#x} dwords: {} (addr={} ep={} maxpkt={})", qh, dw.join(" "), addr, ep, maxpkt);
            }
        }
        match res {
            UsbResult::Nak => None,
            UsbResult::Stall => Some(((token & !QTD_ACTIVE) | QTD_HALTED, false)),
            UsbResult::Ok(d) => {
                let moved = if pid == 1 {
                    let n = d.len().min(total);
                    for (k, b) in d[..n].iter().enumerate() { wr8(mem, bus_addr(k), *b); }
                    n
                } else { total };
                let packets = ((moved as u32 + maxpkt - 1) / maxpkt).max(1);
                let mut t = (token & !QTD_ACTIVE & !(0x7FFF << 16)) | (((total - moved) as u32) << 16);
                if pid == 2 { t |= QTD_DT; } else if packets & 1 == 1 { t ^= QTD_DT; }
                Some((t, pid == 1 && moved < total))
            }
        }
    }
}

// ---- EHCI queue-head field decoding -----------------------------------
// Layout (EHCI 1.0 §3.6.1, as Linux' HCD programs it in ehci-q.c:
//   info1 |= epnum << 8; info1 |= devaddr << 0; info1 |= maxp << 16):
//   dword1 Endpoint Characteristics: Addr bits 6:0, C bit 7, Endpt bits 11:8,
//          EPS bits 13:12, DTC bit 14, H bit 15, MaxPacketLength bits 26:16,
//          NakCnt bits 31:28
//   dword2 Endpoint Capabilities:    S-mask bits 7:0, C-mask bits 15:8,
//          hub addr bits 22:16, port bits 29:23
//   dword3 Current qTD pointer
//   dword4..11 overlay: Next/AltNext qTD, Token, Buffer[5]
//
// The 0037 firmware's own qHD for the MSC bulk-out pipe reads
// 0x80404202: addr 2, endpoint 2, full speed, DTC, MaxPacketLength 64 —
// i.e. exactly the fields above (dword2 is 0x40810800, the split/CMASK
// word, so no packet size lives there).

/// Device address of a qHD (Endpoint Characteristics, bits 6:0).
pub fn qh_addr(info1: u32) -> u8 { (info1 & 0x7F) as u8 }

/// Endpoint number of a qHD (Endpoint Characteristics, bits 11:8).
pub fn qh_ep(info1: u32) -> u8 { ((info1 >> 8) & 0xF) as u8 }

/// Max packet size of a qHD (Endpoint Characteristics, bits 26:16).
pub fn qh_maxpkt(info1: u32) -> u32 { ((info1 >> 16) & 0x7FF).max(1) }

fn rd32(mem: &crate::memory::Memory, a: u32) -> Option<u32> {
    mem.get_slice(a, 4).ok().map(|s| u32::from_le_bytes(s.try_into().unwrap()))
}
fn wr32(mem: &mut crate::memory::Memory, a: u32, v: u32) {
    if let Ok(s) = mem.get_slice_mut(a, 4) { s.copy_from_slice(&v.to_le_bytes()); }
}
fn rd8(mem: &crate::memory::Memory, a: u32) -> u8 { mem.get_slice(a, 1).map(|s| s[0]).unwrap_or(0) }
fn wr8(mem: &mut crate::memory::Memory, a: u32, v: u8) {
    if let Ok(s) = mem.get_slice_mut(a, 1) { s[0] = v; }
}

impl Peripheral for UsbCi {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let o = (addr - self.base) & !3;
        let host = self.host_mode();
        let v = match o {
            0x008 => HWHOST,
            0x00C => HWDEVICE,
            0x100 => CAPLENGTH,
            HCSPARAMS => HCSPARAMS_VAL,
            HCCPARAMS => HCCPARAMS_VAL,
            0x120 => DCIVERSION,
            0x124 => DCCPARAMS,
            USBSTS if host => self.host_status(),
            FRINDEX if host && self.r(USBCMD) & CMD_RS != 0 => {
                // The frame counter runs while the controller runs.
                let v = self.r(FRINDEX);
                self.w(FRINDEX, (v + 1) & 0x3FFF);
                v
            }
            PORTSC1 if host => { self.port_tick(); self.r(PORTSC1) }
            _ => self.r(o),
        };
        if trace_mmio() { eprintln!("[USBCI] R {:#05x} -> {:#x}", o, v); }
        Ok(v)
    }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let o = (addr - self.base) & !3;
        if trace_mmio() { eprintln!("[USBCI] W {:#05x} <- {:#x}", o, val); }
        if self.trace && self.host_mode() && matches!(o, 0x140 | 0x148 | 0x158 | 0x184) {
            eprintln!("[EHCI] W {:#05x} <- {:#x}", o, val);
        }
        match o {
            0x008 | 0x00C | 0x100 | HCSPARAMS | HCCPARAMS | 0x120 | 0x124 => {} // read-only
            0x140 => {
                if val & CMD_RST != 0 { self.reset_ctrl(); self.w(0x140, val & !CMD_RST); } // RST completes at once
                else { self.w(0x140, val); }
            }
            0x144 | 0x1AC | 0x1BC => { let v = self.r(o) & !val; self.w(o, v); self.update_irq(); } // W1C
            0x148 => { self.w(o, val); self.update_irq(); }
            PORTSC1 if self.host_mode() => self.port_write(val),
            // ENDPTPRIME: priming completes at once -> ENDPTSTAT (the bus model
            // then executes the endpoint's dTD list). Reads back 0.
            // Without a connected host (PORTSC.CCS=0) nothing is primed.
            0x1B0 => if self.r(PORTSC1) & 1 != 0 { let v = self.r(ENDPTSTAT) | val; self.w(ENDPTSTAT, v); },
            0x1B4 => { let v = self.r(ENDPTSTAT) & !val; self.w(ENDPTSTAT, v); } // ENDPTFLUSH
            _ => self.w(o, val),
        }
        Ok(())
    }
    fn name(&self) -> &str { "USB ChipIdea device controller" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x1000 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn is_bus_master(&self) -> bool { true }
    fn bus_poll(&mut self, mem: &mut crate::memory::Memory) {
        if self.host_mode() { self.host_poll(mem); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{MemRegion, Memory};

    /// A private, empty directory so the mass-storage model has a blank volume
    /// (pointing it at /tmp would make it scan unrelated entries).
    fn empty_dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("metaemu-usbci-{}-{}", std::process::id(), tag));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// qHD fields as `sdk/frontier-silicon/fs1230/ehci/src/ehci.c` builds them
    /// (addr 1, ep 2, high speed, 512-byte packets).
    fn qh_info(addr: u32, ep: u32, speed: u32, maxpkt: u32) -> (u32, u32) {
        let info1 = addr | (ep << 8) | (speed << 12) | (1 << 14) | (1 << 15) | ((maxpkt & 0x7FF) << 16);
        (info1, 0x4081_0800) // dword2: S-mask 0x00, C-mask 0x08, hub 0x4081 — no packet size
    }

    #[test]
    fn qh_fields_decode_per_ehci_layout() {
        let (info1, info2) = qh_info(1, 2, 2, 512);
        assert_eq!((qh_addr(info1), qh_ep(info1), qh_maxpkt(info1)), (1, 2, 512));
        // Same numbers as the firmware's own qHD for the MSC bulk-out pipe.
        let fw = 0x8040_4202u32;
        assert_eq!((qh_addr(fw), qh_ep(fw), qh_maxpkt(fw)), (2, 2, 64));
        // dword2 carries the split/hub fields, never the packet size.
        assert_ne!(qh_maxpkt(info2), 512);
    }

    /// A controller reset leaves the root port powered (HCSPARAMS.PPC=1), so a
    /// driver that only sets CONFIGFLAG + USBCMD.RS still sees its device.
    #[test]
    fn port_is_powered_after_reset_and_sees_a_device() {
        let mut ci = UsbCi::new(USB_CI_BASE);
        assert_ne!(ci.r(PORTSC1) & PS_PP, 0, "PP must be set after reset");
        assert_eq!(ci.r(PORTSC1) & PS_CCS, 0, "nothing connected yet");

        ci.attach_device(MscDevice::new(empty_dir("port")));
        ci.w(USBMODE, 3); // host mode, as the firmware programs it
        ci.w(USBCMD, CMD_RS | CMD_ASE);
        let mut mem = Memory::new();
        let mut seen = 0;
        for _ in 0..CONNECT_DELAY + 4 {
            ci.bus_poll(&mut mem);
            if ci.r(PORTSC1) & PS_CCS != 0 { seen = 1; break; }
        }
        assert_eq!(seen, 1, "device must connect on the powered, running port");
        assert_ne!(ci.r(PORTSC1) & PS_CSC, 0, "connect must also flag the change");
        assert_ne!(ci.r(USBSTS) & STS_PCI, 0, "connect must raise port change detect");
    }

    /// End-to-end: SETUP + IN qTD chain through the async schedule, exactly as
    /// the SDK driver queues it, must read the device descriptor.
    #[test]
    fn async_setup_then_in_transfers_descriptor() {
        let mut ci = UsbCi::new(USB_CI_BASE);
        ci.attach_device(MscDevice::new(empty_dir("async")));
        ci.device.as_mut().unwrap().address = 1; // enumerated (SET_ADDRESS done)
        ci.w(USBMODE, 3);
        ci.w(USBCMD, CMD_RS | CMD_ASE);
        // A port reset enables the port; force the end state instead of
        // walking the reset handshake (covered by the hot-plug test).
        ci.w(PORTSC1, ci.r(PORTSC1) | PS_PE);

        const QH: u32 = 0x8001_0000;
        const QTD_SETUP: u32 = 0x8001_0100;
        const QTD_IN: u32 = 0x8001_0140;
        const SETUP_BUF: u32 = 0x8001_0200;
        const DATA_BUF: u32 = 0x8001_0300;

        let mut mem = Memory::new();
        mem.add_region(MemRegion::ram(0x8001_0000, 0x1000, "ehci".into()));

        // GET_DESCRIPTOR(DEVICE) 18 bytes, on EP0.
        let setup = [0x80u8, 0x06, 0x00, 0x01, 0x00, 0x00, 18, 0x00];
        for (i, b) in setup.iter().enumerate() {
            mem.write8(SETUP_BUF + i as u32, *b).unwrap();
        }
        let (info1, info2) = qh_info(1, 0, 2, 64);
        let wr = |mem: &mut Memory, a: u32, v: u32| mem.write32(a, v).unwrap();
        // qHD.
        wr(&mut mem, QH, 1); // next = terminate
        wr(&mut mem, QH + 4, info1);
        wr(&mut mem, QH + 8, info2);
        wr(&mut mem, QH + 0x0C, 0); // current qTD
        wr(&mut mem, QH + 0x10, QTD_SETUP); // overlay next qTD
        wr(&mut mem, QH + 0x14, 1); // alt next = terminate
        wr(&mut mem, QH + 0x18, 0); // overlay token: no active qTD
        // qTD SETUP -> qTD IN.
        wr(&mut mem, QTD_SETUP, QTD_IN);
        wr(&mut mem, QTD_SETUP + 4, 1);
        wr(&mut mem, QTD_SETUP + 8, (1 << 7) | (8 << 16) | (2 << 8) | (1 << 15));
        wr(&mut mem, QTD_SETUP + 0x0C, SETUP_BUF);
        // qTD IN 18 bytes.
        wr(&mut mem, QTD_IN, 1);
        wr(&mut mem, QTD_IN + 4, 1);
        wr(&mut mem, QTD_IN + 8, (1 << 7) | (18 << 16) | (1 << 8) | (1 << 15));
        wr(&mut mem, QTD_IN + 0x0C, DATA_BUF);

        ci.w(ASYNCLISTADDR, QH);
        ci.bus_poll(&mut mem);

        let tok = |mem: &Memory, a: u32| {
            let s = mem.get_slice(a + 8, 4).unwrap();
            u32::from_le_bytes(s.try_into().unwrap())
        };
        assert_eq!(tok(&mem, QTD_SETUP) & (1 << 7), 0, "SETUP qTD must complete");
        assert_eq!(tok(&mem, QTD_IN) & (1 << 7), 0, "IN qTD must complete");
        let desc = mem.get_slice(DATA_BUF, 18).unwrap();
        assert_eq!(desc[0], 18, "bLength of the device descriptor");
        assert_eq!(desc[1], 1, "bDescriptorType = DEVICE");
        assert_eq!(u16::from_le_bytes([desc[2], desc[3]]), 0x0200, "bcdUSB");
    }
}
