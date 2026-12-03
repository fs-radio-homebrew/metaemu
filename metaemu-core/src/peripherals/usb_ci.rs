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

pub struct UsbCi {
    base: u32,
    regs: Vec<u32>, // word-indexed, 0x1000 bytes
    irq: Option<Arc<Mutex<SystemIrqController>>>,
}

impl UsbCi {
    pub fn new(base: u32) -> Self {
        let mut s = Self { base, regs: vec![0; 0x400], irq: None };
        s.reset_ctrl();
        s
    }
    pub fn with_irq(mut self, irq: Arc<Mutex<SystemIrqController>>) -> Self { self.irq = Some(irq); self }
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
        self.w(0x184, 0x0000_0000); // PORTSC1: not connected
    }
}

impl Peripheral for UsbCi {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let o = (addr - self.base) & !3;
        let v = match o {
            0x00C => HWDEVICE,
            0x100 => CAPLENGTH,
            0x120 => DCIVERSION,
            0x124 => DCCPARAMS,
            _ => self.r(o),
        };
        if trace_mmio() { eprintln!("[USBCI] R {:#05x} -> {:#x}", o, v); }
        Ok(v)
    }
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let o = (addr - self.base) & !3;
        if trace_mmio() { eprintln!("[USBCI] W {:#05x} <- {:#x}", o, val); }
        match o {
            0x00C | 0x100 | 0x120 | 0x124 => {} // read-only
            0x140 => {
                if val & 2 != 0 { self.reset_ctrl(); self.w(0x140, val & !2); } // RST completes at once
                else { self.w(0x140, val); }
            }
            0x144 | 0x1AC | 0x1BC => { let v = self.r(o) & !val; self.w(o, v); self.update_irq(); } // W1C
            0x148 => { self.w(o, val); self.update_irq(); }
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
}
