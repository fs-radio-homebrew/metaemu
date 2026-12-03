//! USB bus + host model for the ChipIdea device controller (full LLE).
//!
//! The host drives the *real* device firmware (imageA Jungo tdi4x + DFU class)
//! through the controller's memory structures, exactly as the silicon would:
//!   * SETUP: 8 bytes into dQH(EP0 OUT)+0x28, ENDPTSETUPSTAT bit0, USBSTS.UI
//!   * data/status stages: executes the dTD lists the firmware primed
//!     (dQH at ENDPTLISTADDR + 64*(2*ep + dir), dTD next/token/buffer pages),
//!     writes the token back, sets ENDPTCOMPLETE and USBSTS.UI
//!   * attach: PORTSC.CCS/PE + USBSTS.PCI, bus reset: USBSTS.URI
//!
//! On top of that it implements the host side of DFU 1.1 (download/upload,
//! GETSTATUS polling with bwPollTimeout, error reporting, CLRSTATUS).
//! The host is synchronous: each transaction steps the CPU until the firmware
//! reacts (bounded by an instruction budget).

use crate::cpu::MetaCpu;
use crate::peripherals::usb_ci::*;
use crate::peripherals::UsbCi;
use anyhow::{anyhow, bail, Result};

const DTD_TERMINATE: u32 = 1;
const TOKEN_ACTIVE: u32 = 1 << 7;
const TOKEN_HALTED: u32 = 1 << 6;
const TOKEN_IOC: u32 = 1 << 15;
/// Default instruction budget for one bus phase.
const PHASE_BUDGET: u64 = 20_000_000;

/// DFU class requests (DFU 1.1).
pub mod dfu {
    pub const DETACH: u8 = 0;
    pub const DNLOAD: u8 = 1;
    pub const UPLOAD: u8 = 2;
    pub const GETSTATUS: u8 = 3;
    pub const CLRSTATUS: u8 = 4;
    pub const GETSTATE: u8 = 5;
    pub const ABORT: u8 = 6;

    pub fn status_name(s: u8) -> &'static str {
        match s {
            0x00 => "OK", 0x01 => "errTARGET", 0x02 => "errFILE", 0x03 => "errWRITE",
            0x04 => "errERASE", 0x05 => "errCHECK_ERASED", 0x06 => "errPROG",
            0x07 => "errVERIFY", 0x08 => "errADDRESS", 0x09 => "errNOTDONE",
            0x0A => "errFIRMWARE", 0x0B => "errVENDOR", 0x0C => "errUSBR",
            0x0D => "errPOR", 0x0E => "errUNKNOWN", 0x0F => "errSTALLEDPKT", _ => "?",
        }
    }
    pub fn state_name(s: u8) -> &'static str {
        match s {
            0 => "appIDLE", 1 => "appDETACH", 2 => "dfuIDLE", 3 => "dfuDNLOAD-SYNC",
            4 => "dfuDNBUSY", 5 => "dfuDNLOAD-IDLE", 6 => "dfuMANIFEST-SYNC",
            7 => "dfuMANIFEST", 8 => "dfuMANIFEST-WAIT-RESET", 9 => "dfuUPLOAD-IDLE",
            10 => "dfuERROR", _ => "?",
        }
    }
}

/// DFU_GETSTATUS reply.
#[derive(Debug, Clone, Copy)]
pub struct DfuStatus { pub status: u8, pub poll_ms: u32, pub state: u8, pub istring: u8 }

impl std::fmt::Display for DfuStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "bStatus={:#04x} ({}) bState={} ({}) poll={}ms iString={}",
            self.status, dfu::status_name(self.status), self.state, dfu::state_name(self.state), self.poll_ms, self.istring)
    }
}

/// Outcome of a control transfer.
#[derive(Debug)]
pub enum Xfer { Data(Vec<u8>), Stall }

pub struct UsbHost {
    pub verbose: bool,
    /// DFU interface number and wTransferSize (from the config descriptor).
    pub dfu_iface: u16,
    pub transfer_size: u16,
    pub log: Vec<String>,
}

impl Default for UsbHost {
    fn default() -> Self { Self { verbose: false, dfu_iface: 0, transfer_size: 0, log: Vec::new() } }
}

fn with_ci<R>(cpu: &MetaCpu, f: impl FnOnce(&mut UsbCi) -> R) -> Result<R> {
    let p = cpu.memory.get_peripheral(USB_CI_BASE).ok_or_else(|| anyhow!("no USB controller at {:#x}", USB_CI_BASE))?;
    let mut g = p.lock().unwrap();
    let ci = g.as_any_mut().downcast_mut::<UsbCi>().ok_or_else(|| anyhow!("peripheral at {:#x} is not UsbCi", USB_CI_BASE))?;
    Ok(f(ci))
}

/// Step the CPU until `cond` holds (checked every 64 instructions).
/// Progress line on stderr: in-place (`\r`) on a terminal, otherwise one
/// line every ~5% / 256 blocks so it is visible through pipes (grep, tee).
/// `total` = 0 when unknown; the last block (blk+1 == total) ends the line.
fn progress(msg: &str, blk: usize, total: usize) {
    use std::io::{IsTerminal, Write};
    let last = total != 0 && blk + 1 == total;
    let mut e = std::io::stderr();
    if e.is_terminal() {
        if blk % 16 == 0 || last { let _ = write!(e, "\r[DFU] {}   ", msg); let _ = e.flush(); }
        if last { let _ = writeln!(e); }
    } else {
        let step = if total != 0 { (total / 20).max(1) } else { 256 };
        if blk % step == 0 || last { let _ = writeln!(e, "[DFU] {}", msg); }
    }
}

/// `.sap.bin` signature: first record header of the FS2026 application image
/// (also documented by frontier-silicon-firmwares).
pub const SAP_MAGIC: [u8; 4] = [0x05, 0x00, 0x10, 0x00];
/// Image A writes DFU blocks from AT45 page 682 (0x57EA0) and accepts at most
/// 0x1CD6 blocks of 528 bytes (dfu_cb_download_block).
pub const SAP_MAX_LEN: usize = 0x1CD6 * 528;

/// Validate a DFU download image: must be a `.sap.bin` (not an `.isu.bin`,
/// not a raw flash dump) and fit the application area. The bootloader itself
/// checks nothing and would write any bytes to flash.
pub fn check_sap(img: &[u8]) -> Result<()> {
    if img.len() >= 8 {
        let h = u32::from_le_bytes([img[4], img[5], img[6], img[7]]) as usize;
        if (24..0x400).contains(&h) && h + 4 <= img.len() && img[h..h + 4] == SAP_MAGIC {
            bail!("this is an .isu.bin (header {:#x} bytes): convert it first with metaemu-isutool/isu_to_sap", h);
        }
    }
    if img.len() < 4 || img[..4] != SAP_MAGIC {
        let at = img.windows(4).take(0x1000).position(|w| w == SAP_MAGIC);
        bail!("not a .sap.bin: expected signature 05 00 10 00 at offset 0, found {:02x?}{}",
            &img[..img.len().min(4)],
            at.map(|o| format!(" (signature at offset {:#x}: file has {} extra leading bytes)", o, o)).unwrap_or_default());
    }
    if img.len() > SAP_MAX_LEN {
        bail!("image too large: {} bytes > {} (0x1CD6 DFU blocks of 528); a raw flash dump is not a .sap.bin", img.len(), SAP_MAX_LEN);
    }
    Ok(())
}

fn run_until(cpu: &mut MetaCpu, budget: u64, what: &str, mut cond: impl FnMut(&mut MetaCpu) -> bool) -> Result<()> {
    let mut n = 0u64;
    while n < budget {
        if n % 64 == 0 && cond(cpu) { return Ok(()); }
        cpu.step()?;
        n += 1;
    }
    if cond(cpu) { return Ok(()); }
    let regs = with_ci(cpu, |ci| format!("USBSTS={:#x} USBINTR={:#x} SETUPSTAT={:#x} ENDPTSTAT={:#x} COMPLETE={:#x} CTRL0={:#x}",
        ci.r(USBSTS), ci.r(USBINTR), ci.r(ENDPTSETUPSTAT), ci.r(ENDPTSTAT), ci.r(ENDPTCOMPLETE), ci.r(ENDPTCTRL0))).unwrap_or_default();
    let pc = cpu.threads[cpu.active_thread as usize].regs.pc;
    bail!("USB host: timeout waiting for {} ({} insns) pc={:08x} {}", what, budget, pc, regs)
}

impl UsbHost {
    fn note(&mut self, s: String) {
        if self.verbose { eprintln!("[USB HOST] {}", s); }
        self.log.push(s);
    }

    fn dqh(cpu: &MetaCpu, ep: u32, dir_in: bool) -> Result<u32> {
        let list = with_ci(cpu, |ci| ci.r(ENDPTLISTADDR))? & !0x7FF;
        Ok(list + 64 * (2 * ep + dir_in as u32))
    }

    /// Wait until the firmware is running the controller (USBCMD.RS) - i.e.
    /// the DFU stack has attached - then plug the cable and reset the bus.
    pub fn attach(&mut self, cpu: &mut MetaCpu) -> Result<()> {
        run_until(cpu, 400_000_000, "USBCMD.RS (device stack attached)", |c| with_ci(c, |ci| ci.r(USBCMD) & 1 != 0).unwrap_or(false))?;
        self.note("device running (USBCMD.RS=1): connect".into());
        with_ci(cpu, |ci| {
            let p = ci.r(PORTSC1) | 1 | (1 << 2); // CCS | PE, full speed (PSPD=0)
            ci.w(PORTSC1, p);
            ci.raise(STS_PCI);
        })?;
        // PCI is only an interrupt if USBINTR.PCE is set (imageA enables URE|SLE): give it a moment.
        for _ in 0..200_000 { cpu.step()?; }
        self.note("bus reset".into());
        with_ci(cpu, |ci| ci.raise(STS_URI))?;
        run_until(cpu, PHASE_BUDGET, "bus reset handled", |c| with_ci(c, |ci| ci.r(USBSTS) & STS_URI == 0).unwrap_or(false))?;
        Ok(())
    }

    /// Execute the primed dTD list of (ep, dir). IN: returns the bytes the
    /// device sent (up to `max`). OUT: feeds `data`. Returns bytes moved.
    fn run_dtds(&mut self, cpu: &mut MetaCpu, ep: u32, dir_in: bool, data: &[u8], max: usize) -> Result<Vec<u8>> {
        let bit = if dir_in { 1 << (16 + ep) } else { 1 << ep };
        // Wait until the firmware primes the endpoint (or stalls it).
        let mut stalled = false;
        run_until(cpu, PHASE_BUDGET, if dir_in { "IN prime" } else { "OUT prime" }, |c| {
            with_ci(c, |ci| {
                let ctrl = ci.r(ENDPTCTRL0 + 4 * ep);
                stalled = ctrl & if dir_in { 1 << 16 } else { 1 } != 0;
                stalled || ci.r(ENDPTSTAT) & bit != 0
            }).unwrap_or(false)
        })?;
        if stalled { bail!("STALL"); }
        let qh = Self::dqh(cpu, ep, dir_in)?;
        let mut dtd = cpu.memory.read32(qh + 8)?;
        let mut out = Vec::new();
        let mut fed = 0usize;
        let mut ioc = false;
        while dtd & DTD_TERMINATE == 0 && dtd != 0 {
            let token = cpu.memory.read32(dtd + 4)?;
            if token & TOKEN_ACTIVE == 0 { break; }
            let total = ((token >> 16) & 0x7FFF) as usize;
            let pages: Vec<u32> = (0..5).map(|i| cpu.memory.read32(dtd + 8 + 4 * i).unwrap_or(0)).collect();
            let addr_of = |i: usize| -> u32 {
                let off = (pages[0] & 0xFFF) as usize + i;
                if off < 0x1000 { pages[0] + i as u32 } else { (pages[off / 0x1000] & !0xFFF) + (off % 0x1000) as u32 }
            };
            let n = if dir_in { total.min(max.saturating_sub(out.len())) } else { total.min(data.len() - fed) };
            for i in 0..n {
                let a = addr_of(i);
                if dir_in { out.push(cpu.memory.read8(a)?); } else { cpu.memory.write8(a, data[fed + i])?; }
            }
            fed += if dir_in { 0 } else { n };
            let remain = (total - n) as u32;
            cpu.memory.write32(dtd + 4, (token & !(TOKEN_ACTIVE | TOKEN_HALTED | (0x7FFF << 16))) | (remain << 16))?;
            ioc |= token & TOKEN_IOC != 0;
            let next = cpu.memory.read32(dtd)?;
            cpu.memory.write32(qh + 4, dtd)?;  // current dTD
            cpu.memory.write32(qh + 8, next)?; // overlay next
            dtd = next;
            // Short packet / buffer filled: transfer ends here.
            if n < total || (dir_in && out.len() >= max) || (!dir_in && fed >= data.len()) { break; }
        }
        with_ci(cpu, |ci| {
            let st = ci.r(ENDPTSTAT) & !bit;
            ci.w(ENDPTSTAT, st);
            let c = ci.r(ENDPTCOMPLETE) | bit;
            ci.w(ENDPTCOMPLETE, c);
            let _ = ioc;
            ci.raise(STS_UI);
        })?;
        // Let the firmware retire the transfer (W1C of ENDPTCOMPLETE in its
        // ISR) before the host moves on, as a real host would only see the
        // next stage after the device processed this one.
        run_until(cpu, PHASE_BUDGET, "transfer completion handled", |c| with_ci(c, |ci| ci.r(ENDPTCOMPLETE) & bit == 0).unwrap_or(false))?;
        Ok(out)
    }

    /// One control transfer on EP0. `data_out` for host->device, `len_in`
    /// for device->host (bmRequestType bit7 decides).
    pub fn control(&mut self, cpu: &mut MetaCpu, bm: u8, req: u8, value: u16, index: u16, data_out: &[u8], len_in: u16) -> Result<Xfer> {
        let dir_in = bm & 0x80 != 0;
        let len = if dir_in { len_in } else { data_out.len() as u16 };
        let setup = [bm, req, value as u8, (value >> 8) as u8, index as u8, (index >> 8) as u8, len as u8, (len >> 8) as u8];
        // A SETUP clears an EP0 stall (hardware behaviour).
        with_ci(cpu, |ci| { let c = ci.r(ENDPTCTRL0) & !((1 << 16) | 1); ci.w(ENDPTCTRL0, c); })?;
        let qh0 = Self::dqh(cpu, 0, false)?;
        cpu.memory.write_bytes(qh0 + 0x28, &setup)?;
        with_ci(cpu, |ci| { let v = ci.r(ENDPTSETUPSTAT) | 1; ci.w(ENDPTSETUPSTAT, v); ci.raise(STS_UI); })?;
        run_until(cpu, PHASE_BUDGET, "SETUP consumed (ENDPTSETUPSTAT)", |c| with_ci(c, |ci| ci.r(ENDPTSETUPSTAT) & 1 == 0).unwrap_or(false))?;
        let res = (|| -> Result<Vec<u8>> {
            let mut got = Vec::new();
            if len > 0 {
                got = self.run_dtds(cpu, 0, dir_in, data_out, len as usize)?;
            }
            // Status stage: opposite direction, zero length.
            self.run_dtds(cpu, 0, !dir_in, &[], 0)?;
            Ok(got)
        })();
        match res {
            Ok(v) => Ok(Xfer::Data(v)),
            Err(e) if e.to_string() == "STALL" => { self.note(format!("STALL on req {:#04x}/{:#04x}", bm, req)); Ok(Xfer::Stall) }
            Err(e) => Err(e),
        }
    }

    fn control_ok(&mut self, cpu: &mut MetaCpu, bm: u8, req: u8, value: u16, index: u16, out: &[u8], len_in: u16) -> Result<Vec<u8>> {
        match self.control(cpu, bm, req, value, index, out, len_in)? {
            Xfer::Data(d) => Ok(d),
            Xfer::Stall => bail!("request bm={:#04x} req={:#04x} wValue={:#06x} stalled", bm, req, value),
        }
    }

    /// Standard enumeration; finds the DFU interface and wTransferSize.
    pub fn enumerate(&mut self, cpu: &mut MetaCpu) -> Result<()> {
        let dev = self.control_ok(cpu, 0x80, 6, 0x0100, 0, &[], 18)?;
        if dev.len() >= 18 {
            let vid = u16::from_le_bytes([dev[8], dev[9]]);
            let pid = u16::from_le_bytes([dev[10], dev[11]]);
            self.note(format!("device descriptor: VID {:04x} PID {:04x} bcdDevice {:04x}", vid, pid, u16::from_le_bytes([dev[12], dev[13]])));
        } else {
            self.note(format!("short device descriptor: {:02x?}", dev));
        }
        self.control_ok(cpu, 0x00, 5, 5, 0, &[], 0)?; // SET_ADDRESS 5
        self.note("SET_ADDRESS 5".into());
        let head = self.control_ok(cpu, 0x80, 6, 0x0200, 0, &[], 9)?;
        let total = if head.len() >= 4 { u16::from_le_bytes([head[2], head[3]]) } else { 9 };
        let cfg = self.control_ok(cpu, 0x80, 6, 0x0200, 0, &[], total)?;
        // Walk descriptors: interface (4) class 0xFE subclass 1 = DFU; functional (0x21).
        let mut i = 0;
        let mut iface = None;
        while i + 1 < cfg.len() {
            let (l, t) = (cfg[i] as usize, cfg[i + 1]);
            if l == 0 { break; }
            if t == 4 && i + 7 < cfg.len() && cfg[i + 5] == 0xFE && cfg[i + 6] == 0x01 { iface = Some(cfg[i + 2] as u16); }
            if t == 0x21 && i + 6 < cfg.len() {
                self.transfer_size = u16::from_le_bytes([cfg[i + 5], cfg[i + 6]]);
                self.note(format!("DFU functional: bmAttributes={:#04x} wDetachTimeOut={} wTransferSize={}",
                    cfg[i + 2], u16::from_le_bytes([cfg[i + 3], cfg[i + 4]]), self.transfer_size));
            }
            i += l;
        }
        self.dfu_iface = iface.ok_or_else(|| anyhow!("no DFU interface in configuration descriptor ({} bytes)", cfg.len()))?;
        if self.transfer_size == 0 { self.transfer_size = 64; }
        self.control_ok(cpu, 0x00, 9, cfg.get(5).copied().unwrap_or(1) as u16, 0, &[], 0)?; // SET_CONFIGURATION
        self.note(format!("configured, DFU interface {}", self.dfu_iface));
        Ok(())
    }

    pub fn string(&mut self, cpu: &mut MetaCpu, idx: u8) -> Result<String> {
        let d = self.control_ok(cpu, 0x80, 6, 0x0300 | idx as u16, 0x0409, &[], 255)?;
        Ok(d.get(2..).unwrap_or(&[]).chunks(2).map(|c| c[0] as char).collect())
    }

    pub fn get_status(&mut self, cpu: &mut MetaCpu) -> Result<DfuStatus> {
        let d = self.control_ok(cpu, 0xA1, dfu::GETSTATUS, 0, self.dfu_iface, &[], 6)?;
        if d.len() < 6 { bail!("short GETSTATUS reply {:02x?}", d); }
        Ok(DfuStatus { status: d[0], poll_ms: u32::from_le_bytes([d[1], d[2], d[3], 0]), state: d[4], istring: d[5] })
    }

    /// Report a DFU error (with the iString text if any) and clear it.
    fn dfu_error(&mut self, cpu: &mut MetaCpu, st: DfuStatus, ctx: &str) -> anyhow::Error {
        let text = if st.istring != 0 { self.string(cpu, st.istring).unwrap_or_default() } else { String::new() };
        let _ = self.control(cpu, 0x21, dfu::CLRSTATUS, 0, self.dfu_iface, &[], 0);
        anyhow!("DFU error during {}: {}{}", ctx, st, if text.is_empty() { String::new() } else { format!(" \"{}\"", text) })
    }

    /// Wait the device's bwPollTimeout in emulated TXTIMER time,
    /// then poll GETSTATUS until it leaves the busy states.
    fn poll_until_idle(&mut self, cpu: &mut MetaCpu, ctx: &str) -> Result<DfuStatus> {
        for _ in 0..10_000 {
            let st = self.get_status(cpu)?;
            if self.verbose { self.note(format!("{}: {}", ctx, st)); }
            if st.status != 0 { return Err(self.dfu_error(cpu, st, ctx)); }
            match st.state {
                3 | 4 | 6 | 7 => {
                    // Honour bwPollTimeout in emulated time (TXTIMER, 1 MHz,
                    // advanced by idle-skip too) plus 2 kernel ticks (1 ms): the
                    // firmware leaves dfuDNBUSY from a tick-driven task, and a
                    // GETSTATUS while still busy is a protocol error (STALL).
                    let us = (st.poll_ms as u32 + 2) * 1000;
                    let t0 = cpu.threads[0].regs.ct[4];
                    run_until(cpu, PHASE_BUDGET, "bwPollTimeout", |c| c.threads[0].regs.ct[4].wrapping_sub(t0) >= us)?;
                }
                _ => return Ok(st),
            }
        }
        bail!("DFU: device stuck busy during {}", ctx)
    }

    /// DFU download (host -> device) of `image`.
    pub fn download(&mut self, cpu: &mut MetaCpu, image: &[u8]) -> Result<DfuStatus> {
        let st = self.get_status(cpu)?;
        self.note(format!("initial status: {}", st));
        if st.status != 0 { return Err(self.dfu_error(cpu, st, "initial GETSTATUS")); }
        let ts = self.transfer_size as usize;
        let blocks = image.len().div_ceil(ts);
        for (blk, chunk) in image.chunks(ts).enumerate() {
            if let Xfer::Stall = self.control(cpu, 0x21, dfu::DNLOAD, blk as u16, self.dfu_iface, chunk, 0)? {
                let st = self.get_status(cpu)?;
                return Err(self.dfu_error(cpu, st, &format!("DNLOAD block {}", blk)));
            }
            let st = self.poll_until_idle(cpu, &format!("DNLOAD block {}", blk))?;
            if blk % 64 == 0 || blk + 1 == blocks { self.note(format!("DNLOAD block {}/{} -> {}", blk + 1, blocks, st)); }
            if !self.verbose { progress(&format!("DNLOAD {}/{} blocks ({}%)", blk + 1, blocks, (blk + 1) * 100 / blocks), blk, blocks); }
        }
        // Zero-length DNLOAD: end of transfer -> manifestation.
        if let Xfer::Stall = self.control(cpu, 0x21, dfu::DNLOAD, blocks as u16, self.dfu_iface, &[], 0)? {
            let st = self.get_status(cpu)?;
            return Err(self.dfu_error(cpu, st, "final DNLOAD"));
        }
        let st = self.poll_until_idle(cpu, "manifestation")?;
        self.note(format!("download complete: {}", st));
        Ok(st)
    }

    /// DFU upload (device -> host) until a short block or `max_len`.
    pub fn upload(&mut self, cpu: &mut MetaCpu, max_len: usize) -> Result<Vec<u8>> {
        let st = self.get_status(cpu)?;
        if st.status != 0 { return Err(self.dfu_error(cpu, st, "initial GETSTATUS")); }
        let ts = self.transfer_size as usize;
        let mut img = Vec::new();
        let mut blk = 0u16;
        loop {
            let d = match self.control(cpu, 0xA1, dfu::UPLOAD, blk, self.dfu_iface, &[], ts as u16)? {
                Xfer::Data(d) => d,
                Xfer::Stall => { let st = self.get_status(cpu)?; return Err(self.dfu_error(cpu, st, &format!("UPLOAD block {}", blk))); }
            };
            let short = d.len() < ts;
            img.extend_from_slice(&d);
            if blk % 64 == 0 || short { self.note(format!("UPLOAD block {} ({} bytes, total {})", blk, d.len(), img.len())); }
            if !self.verbose { progress(&format!("UPLOAD block {} ({} KiB)", blk, img.len() / 1024), blk as usize, if short { blk as usize + 1 } else { 0 }); }
            if short || img.len() >= max_len { break; }
            blk = blk.wrapping_add(1);
        }
        let _ = self.control(cpu, 0x21, dfu::ABORT, 0, self.dfu_iface, &[], 0);
        let st = self.get_status(cpu)?;
        if st.status != 0 { return Err(self.dfu_error(cpu, st, "after UPLOAD")); }
        Ok(img)
    }
}
