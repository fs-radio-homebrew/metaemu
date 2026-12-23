//! SCB (I2C master) ports — minimal model with I2C slave device support.
//!
//! Ports:
//!   SCB0: 0x02045400 (logical IRQ 5 -> line 9) — core I2C
//!   SCB1: 0x02043000 (logical IRQ 4 -> line 8) — audio: PT2314 @0x88, STA333 @0x38
//!   SCB2: 0x02043700 (logical IRQ 14 -> line 18) — 0286 front-panel: AW9523 @0xB0
//!
//! Register use observed in the driver (offsets from the base):
//!   +0x00 control (bit0 enable, bits 1-2 mode, 0x20/0x40 set during setup)
//!   +0x04 slave address, [9:0], **7-bit** (firmware stores `addr8 >> 1`)
//!   +0x10 RX data (popped by the handler while +0x78 & 0xFF != 0), TX byte
//!   +0x14/+0x18 clock dividers (FUN_8003b29c), +0x38/+0x3C clock setup
//!   +0x2C interrupt status, +0x30 interrupt enable (16 bit)
//!   +0x44..+0x68 per-source registers read by the handler for status bits
//!                0,1,3,5,6,7,8,9,10,11 (modelled as clear-on-read)
//!   +0x6C bit0 start / flush, +0x70 bit0 busy, +0x78 RX FIFO level
//!   +0x38 byte count - 1, +0x3C slave address (8-bit, low byte)
//! Model: the data bytes are pushed to +0x10 one at a time by the firmware
//! ISR (FUN_8003af28), pulling from a software buffer. A start / chained start
//! (0->1 of +0x6C bit0, or arming mask bit 0x200 with start armed) only *arms*
//! a transfer; the bytes then arrive via +0x10 and delivery to the addressed
//! slave happens once [pending_count] (from +0x38) bytes have been fed,
//! raising status bit 0x200. A +0x6C flush drop also delivers anything pending.
//! METAEMU_TRACE_SCB=1 logs every access.
//!
//! Slave address (disasm, not runtime guess): the 0286 HAL (FUN_8003b34c /
//! FUN_8003b3a4) programs the slave in +0x3C (8-bit, low byte) and the 7-bit
//! form in +0x08; the older FUN_8003b4b0 address setter stores the **7-bit**
//! address in +0x04 (`regs[1] = regs[1] & ~0x3FF | addr7`). All are accepted.
//! FUN_8003b29c programs the clock dividers in +0x14/+0x18 and clears the
//! control bits [2:1]. The config file still lists slaves with their 8-bit
//! addresses, so the lookup accepts both forms.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use crate::audio::AudioStage;
use crate::peripherals::{Peripheral, SystemIrqController};

pub const SCB0_BASE: u32 = 0x0204_5400;
/// System IRQ controller line (HW line = logical IRQ + 4; logical 5 -> line 9).
pub const SCB0_IRQ: u32 = 9;
/// SCB port 1 (0x02043000, logical IRQ 4) and port 2 (0x02043700, logical
/// IRQ 14; 0286 front-panel GPIO expander 0xB0 sits on it).
pub const SCB1_BASE: u32 = 0x0204_3000;
pub const SCB1_IRQ: u32 = 8;
pub const SCB2_BASE: u32 = 0x0204_3700;
pub const SCB2_IRQ: u32 = 18;

/// Status bit raised when a transfer completes. The master transfer path
/// (0x8003B784) enables 0x58 | 0x200; handler bit 0x200 -> 0x8003AF90(0x200)
/// -> completion callback ctx+12 / ctx+20 (upper layer 0xB00BDB44 posts the
/// waiting semaphore). Bit 0x80 (-> 0x8003AEF0) is a different event.
const ST_DONE: u32 = 0x200;

/// Status bit 0x10: "TX FIFO has room" — raised as soon as a transfer starts so
/// that the firmware ISR (which feeds the bytes to +0x10) gets an interrupt.
const ST_TXROOM: u32 = 0x10;

/// Status bit 0x04: RX data waiting in the FIFO (+0x78 level, popped at +0x10;
/// ISR 0x8003B024, sdk/frontier-silicon/fs1230/scb).
const ST_RXDATA: u32 = 0x04;

// ========================================================================
// I2C Slave Device Models
// ========================================================================

trait I2cSlave: Send + Sync {
    fn address(&self) -> u8;
    fn write(&mut self, data: &[u8]) -> Result<(), String>;
    #[allow(dead_code)]
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, String>;
    #[allow(dead_code)]
    fn name(&self) -> &str;
    /// Downcast helper for introspection (tests / debug).
    fn as_any(&self) -> &dyn std::any::Any;
}

/// PT2314/TDA7313-style Audio Processor at 0x88 (SCB1)
///
/// Command format (from firmware / datasheet):
///   00vvvvvv = volume (0 = 0 dB, 63 = max attenuation)
///   010lggss = input select: ss=input, gg=gain, l=1 loudness OFF
///   0110cccc = bass (cccc: 0..7 = +0..+14dB, 8..15 = -2..-16dB)
///   0111cccc = treble (same encoding)
///   110xxxxx = speaker attenuator left (0x1F = mute)
///   111xxxxx = speaker attenuator right (0x1F = mute)
///
/// When the board declares this chip as its audible output (`audio.output:
/// pt2314`), the model also owns an [`AudioStage`]: the volume, speaker
/// attenuation and input gain registers are applied to the PCM captured from
/// the die serial port, so what the host hears follows the firmware's volume
/// control. Bass/treble are modelled in the register file only (tone is a
/// shelf filter, not a gain).
struct Pt2314 {
    volume: u8,           // 0..63
    input_sel: u8,        // 0..3 (ss bits)
    input_gain: u8,       // 0..3 (gg bits)
    loudness_off: bool,   // l bit
    bass: i8,             // -14..+14 in 2dB steps
    treble: i8,
    spk_att_l: u8,        // 0..31
    spk_att_r: u8,
    stage: Option<AudioStage>,
    /// Apply the speaker-attenuator mute (0x1F) to the host audio.
    honor_mute: bool,
    /// Last speaker attenuation other than the 0x1F mute code (L, R).
    spk_open: (u8, u8),
}

impl Pt2314 {
    fn new() -> Self {
        Self { volume: 0, input_sel: 0, input_gain: 0, loudness_off: false,
               bass: 0, treble: 0, spk_att_l: 0, spk_att_r: 0, stage: None,
               honor_mute: crate::env_flag!("METAEMU_AMP_MUTE"), spk_open: (0, 0) }
    }

    fn with_stage(stage: AudioStage) -> Self {
        let mut s = Self::new();
        s.stage = Some(stage);
        s.refresh_stage();
        s
    }

    /// Datasheet steps: volume 1.25 dB, speaker attenuator 1.25 dB, input
    /// gain 0/3.75/7.5/11.25 dB. Speaker attenuator 0x1F is mute.
    fn refresh_stage(&self) {
        let Some(stage) = &self.stage else { return };
        // Without the mute, a channel set to 0x1F keeps its last open level.
        let (l, r) = if self.honor_mute { (self.spk_att_l, self.spk_att_r) } else {
            (if self.spk_att_l == 0x1F { self.spk_open.0 } else { self.spk_att_l },
             if self.spk_att_r == 0x1F { self.spk_open.1 } else { self.spk_att_r })
        };
        let spk = (l.min(30) as f32 + r.min(30) as f32) / 2.0;
        let db = self.input_gain as f32 * 3.75
            - self.volume as f32 * 1.25
            - spk * 1.25;
        stage.set_gain_db(db);
        // The firmware keeps the amplifier muted for 30 UI ticks (~1.5 s) after
        // the player enters "playing" (0xB0427370, pop suppression). On the
        // radio the USB read and buffering fill that window; here audio starts
        // at once and the first 1.5 s of every track were lost. The mute is
        // therefore not applied unless METAEMU_AMP_MUTE=1.
        stage.set_muted(self.honor_mute && (self.spk_att_l == 0x1F || self.spk_att_r == 0x1F));
    }

    fn parse_cmd(&mut self, cmd: u8) {
        match cmd >> 5 {
            0b000 => self.volume = cmd & 0x3F,                              // volume
            0b010 => { self.loudness_off = cmd & 0x10 != 0;                // input select
                       self.input_gain = (cmd >> 2) & 3; self.input_sel = cmd & 3; }
            0b011 => {                                                      // tone
                let code = cmd & 0xF;
                let db = if code & 8 != 0 { -(((code & 7) as i8) + 1) * 2 } else { (code & 7) as i8 * 2 };
                if cmd & 0x10 == 0 { self.bass = db; } else { self.treble = db; }
            }
            0b110 => { self.spk_att_l = cmd & 0x1F; if self.spk_att_l != 0x1F { self.spk_open.0 = self.spk_att_l; } } // spk att L
            0b111 => { self.spk_att_r = cmd & 0x1F; if self.spk_att_r != 0x1F { self.spk_open.1 = self.spk_att_r; } } // spk att R
            _ => {}
        }
        self.refresh_stage();
    }
}

impl I2cSlave for Pt2314 {
    fn address(&self) -> u8 { 0x88 }
    fn write(&mut self, data: &[u8]) -> Result<(), String> { for &b in data { self.parse_cmd(b); } Ok(()) }
    fn read(&mut self, _buf: &mut [u8]) -> Result<usize, String> { Ok(0) } // write-only
    fn name(&self) -> &str { "PT2314" }
    fn as_any(&self) -> &dyn std::any::Any { self }
}

/// STA333-class DDX Amplifier at 0x38 (SCB1)
///
/// Register file 0x00..0x3F. Coefficient blocks (18 bytes each) written
/// through register 0x16: first write to 0x16 selects block index (0..7),
/// subsequent 17 bytes fill the block. Firmware init writes 61 register
/// pairs + 8 coefficient blocks.
struct Sta333 {
    regs: [u8; 0x40],
    coef_blocks: [[u8; 18]; 8],
    pending_coef_idx: Option<usize>,
    pending_coef_data: Vec<u8>,
    /// Present when the board declares this amplifier as its audible output.
    /// The register file does not document a volume field we can trust, so the
    /// stage forwards the PCM at unity gain; it is still the point where the
    /// captured stream enters the host sink.
    stage: Option<AudioStage>,
}

impl Sta333 {
    fn new() -> Self {
        let mut s = Self { regs: [0; 0x40], coef_blocks: [[0; 18]; 8],
                           pending_coef_idx: None, pending_coef_data: Vec::new(),
                           stage: None };
        // Reset defaults from firmware init (0xB06C941A)
        s.regs[0x07] = 0xFE; s.regs[0x00] = 0x63; s.regs[0x01] = 0xA0; s.regs[0x02] = 0x9F;
        s.regs[0x03] = 0x50; s.regs[0x04] = 0xC2; s.regs[0x05] = 0xDC; s.regs[0x06] = 0x1F;
        s
    }

    fn with_stage(stage: AudioStage) -> Self {
        let mut s = Self::new();
        s.stage = Some(stage);
        s
    }
}

impl I2cSlave for Sta333 {
    fn address(&self) -> u8 { 0x38 }
    fn write(&mut self, data: &[u8]) -> Result<(), String> {
        if data.len() < 2 { return Ok(()); }
        let reg = data[0]; let val = data[1];
        if (reg as usize) < self.regs.len() { self.regs[reg as usize] = val; }
        // Coefficient block write via reg 0x16: selector byte first,
        // then the 17 payload bytes (one 18-byte I2C write, or split).
        if reg == 0x16 {
            self.pending_coef_idx = Some((val as usize) & 7);
            self.pending_coef_data.clear();
        } else if let Some(idx) = self.pending_coef_idx {
            self.pending_coef_data.extend_from_slice(&data[1..]);
            if self.pending_coef_data.len() >= 17 {
                let mut block = [0u8; 18];
                block[0] = 0x16; block[1] = self.pending_coef_data[0];
                let n = 16.min(self.pending_coef_data.len() - 1);
                block[2..2 + n].copy_from_slice(&self.pending_coef_data[1..1 + n]);
                self.coef_blocks[idx] = block;
                self.pending_coef_idx = None;
                self.pending_coef_data.clear();
            }
        }
        Ok(())
    }
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, String> {
        if buf.is_empty() { return Ok(0); }
        let reg = buf[0];
        if (reg as usize) < self.regs.len() { buf[0] = self.regs[reg as usize]; Ok(1) } else { Ok(0) }
    }
    fn name(&self) -> &str { "STA333" }
    fn as_any(&self) -> &dyn std::any::Any { self }
}

/// Awinic AW9523 GPIO Expander / LED Driver at 0xB0 (7-bit 0x58) on SCB2
///
/// Firmware init sequence (0xB0453248):
///   7F/00 (retried up to 50× until ACK)      -> SW_RSTN (Software Reset)
///   11/10                                     -> CTL (Global Control): bit 4 = P0 Push-Pull
///   12/FF                                     -> P0_LED_MODE: all 8 pins = GPIO mode (1=GPIO, 0=LED)
///   13/FF                                     -> P1_LED_MODE: all 8 pins = GPIO mode
///   04/00                                     -> P0_CONFIG: all 8 pins = Output (0=out, 1=in)
///   05/00                                     -> P1_CONFIG: all 8 pins = Output
///
/// AW9523 Register Map (original, non-B):
///   0x00: P0_INPUT          0x01: P1_INPUT
///   0x02: P0_OUTPUT         0x03: P1_OUTPUT
///   0x04: P0_CONFIG         0x05: P1_CONFIG
///   0x06: P0_PULLUP         0x07: P1_PULLUP
///   0x08: P0_OPENDRAIN      0x09: P1_OPENDRAIN
///   0x0A: P0_INTMASK        0x0B: P1_INTMASK
///   0x0C: P0_INTSTAT        0x0D: P1_INTSTAT
///   0x0E: P0_LED_MODE       0x0F: P1_LED_MODE
///   0x10: CTL (Global Ctrl) 0x11: GLOBAL_DIM
///   0x12: P0_BLINK          0x13: P1_BLINK
///   ...
///   0x7F: SW_RSTN
///
/// Note: Firmware uses 0x11=CTL, 0x12=P0_LED_MODE, 0x13=P1_LED_MODE
/// (offset by +1 vs some datasheets, but matches AW9523 behavior)
struct Aw9523 {
    regs: [u8; 0x80],  // 0x00..0x7F
    reset_retries: u32,
}

impl Aw9523 {
    fn new() -> Self {
        let mut r = [0u8; 0x80];
        // Power-on defaults
        r[0x04] = 0xFF; // P0_CONFIG = all inputs
        r[0x05] = 0xFF; // P1_CONFIG = all inputs
        r[0x06] = 0x00; r[0x07] = 0x00; // Pullups disabled
        r[0x08] = 0x00; r[0x09] = 0x00; // Open-drain disabled
        r[0x0E] = 0x00; r[0x0F] = 0x00; // LED mode = all LED (default)
        r[0x10] = 0x00; // CTL = default
        r[0x7F] = 0x00; // SW_RSTN = 0 (reset state)
        Self { regs: r, reset_retries: 0 }
    }
}

impl I2cSlave for Aw9523 {
    fn address(&self) -> u8 { 0xB0 } // 7-bit 0x58 + write bit
    fn write(&mut self, data: &[u8]) -> Result<(), String> {
        if data.len() < 2 { return Ok(()); }
        let reg = data[0];
        let val = data[1];
        if self.trace_enabled() {
            eprintln!("[AW9523@{:#04x}] Write reg {:#04x} <- {:#04x}", self.address(), reg, val);
        }
        match reg {
            0x7F => { // SW_RSTN - Software Reset
                if val == 0x00 {
                    *self = Self::new(); // Full reset
                    self.reset_retries = 0;
                }
            }
            0x04 => self.regs[0x04] = val, // P0_CONFIG
            0x05 => self.regs[0x05] = val, // P1_CONFIG
            0x06 => self.regs[0x06] = val, // P0_PULLUP
            0x07 => self.regs[0x07] = val, // P1_PULLUP
            0x08 => self.regs[0x08] = val, // P0_OPENDRAIN
            0x09 => self.regs[0x09] = val, // P1_OPENDRAIN
            0x0A => self.regs[0x0A] = val, // P0_INTMASK
            0x0B => self.regs[0x0B] = val, // P1_INTMASK
            0x0E => self.regs[0x0E] = val, // P0_LED_MODE (datasheet)
            0x0F => self.regs[0x0F] = val, // P1_LED_MODE (datasheet)
            0x10 => self.regs[0x10] = val, // CTL (datasheet)
            0x11 => self.regs[0x11] = val, // GLOBAL_DIM / CTL (firmware uses 0x11 as CTL)
            0x12 => self.regs[0x12] = val, // P0_BLINK / P0_LED_MODE (firmware uses 0x12 as P0_LED_MODE)
            0x13 => self.regs[0x13] = val, // P1_BLINK / P1_LED_MODE (firmware uses 0x13 as P1_LED_MODE)
            _ => { self.regs[reg as usize] = val; }
        }
        Ok(())
    }
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, String> {
        if buf.is_empty() { return Ok(0); }
        let reg = buf[0];
        if (reg as usize) < self.regs.len() {
            buf[0] = self.regs[reg as usize];
            if self.trace_enabled() {
                eprintln!("[AW9523@{:#04x}] Read reg {:#04x} -> {:#04x}", self.address(), reg, buf[0]);
            }
            Ok(1)
        } else { Ok(0) }
    }
    fn name(&self) -> &str { "AW9523" }
    fn as_any(&self) -> &dyn std::any::Any { self }
}

impl Aw9523 {
    fn trace_enabled(&self) -> bool {
        crate::env_flag!("METAEMU_TRACE_SCB")
    }
}

// ========================================================================
// SCB Controller with I2C Slave Registry
// ========================================================================

/// The I2C devices the emulator can model. Which ones a bus carries is an
/// OEM/board choice (see `config/<id>.yaml`, `board.audio`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScbSlave {
    Pt2314,
    Sta333,
    Aw9523b,
    /// SSD1305-class 128x64 OLED on I2C (attached with [`Scb::attach_oled`]:
    /// it needs the shared panel controller, so `with_devices` skips it).
    Ssd1305,
}

/// SSD1305-class OLED controller on I2C (0052 Argon iNet3+: SCB2 0x02043700,
/// address 0x3D / 0x7A).
///
/// Every write starts with a control byte: bit 6 (D/C#) selects data (1) or
/// commands (0); bit 7 (Co) = 1 means "one byte follows, then another control
/// byte", Co = 0 means "all remaining bytes are of this kind". The bytes go
/// to the same [`St7565`] model the UI mirrors through `lcd_panel`.
///
/// Driver evidence (fs0052_ram): init FUN_b04310e8 sends
/// `00 D5 A0 A8 3F D3 00 40 AD 8E D8 05 20 02 A1 C8 DA 12 91 3F 3F 3F 3F
/// 81 6F 82 6F D9 D2 DB 34 A4 A6 ..`, then `00 AF`; page writes
/// FUN_b0430f84 send `00 B0+p 1x 0x` (column + 2: 132-column RAM, 128-pixel
/// glass) and `40` + 0x30-byte chunks.
struct Ssd1305 {
    lcd: Arc<Mutex<crate::peripherals::st7565::St7565>>,
}

impl I2cSlave for Ssd1305 {
    fn address(&self) -> u8 { 0x7A }
    fn write(&mut self, data: &[u8]) -> Result<(), String> {
        let mut lcd = self.lcd.lock().unwrap();
        let mut i = 0;
        while i < data.len() {
            let ctrl = data[i];
            i += 1;
            let is_data = ctrl & 0x40 != 0;
            let single = ctrl & 0x80 != 0;
            let end = if single { (i + 1).min(data.len()) } else { data.len() };
            for &b in &data[i..end] {
                if is_data { lcd.data(b); } else { lcd.command(b); }
            }
            i = end;
        }
        Ok(())
    }
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, String> {
        // Status byte: bit 6 = display off.
        let off = !self.lcd.lock().unwrap().on;
        for b in buf.iter_mut() { *b = if off { 0x40 } else { 0 }; }
        Ok(buf.len())
    }
    fn name(&self) -> &str { "SSD1305 OLED (I2C)" }
    fn as_any(&self) -> &dyn std::any::Any { self }
}

pub struct Scb {
    base: u32,
    regs: [u32; 0x40],
    status: u32,
    rx: VecDeque<u8>,
    irq: Arc<Mutex<SystemIrqController>>,
    irq_num: u32,
    trace: bool,
    /// Registered I2C slaves on this bus (by 8-bit address).
    slaves: HashMap<u8, Box<dyn I2cSlave>>,
    /// Pending TX data for the current transfer (written to +0x10? actually
    /// the firmware writes TX data to a buffer; we model it as the bytes
    /// written since the last start). The driver writes the slave address
    /// to +0x3C and byte count to +0x38, then triggers via +0x6C.
    tx_buffer: Vec<u8>,
    /// Currently addressed slave (7-bit, from +0x04/+0x08; +0x3C fallback).
    current_slave_addr: u8,
    /// True once a transfer has been armed (+0x6C start / mask bit 0x200) but
    /// the TX bytes have not yet all arrived via +0x10.
    armed: bool,
    /// Expected number of TX bytes (register +0x38 holds count - 1).
    pending_count: usize,
    /// Bytes already clocked in by the current master read.
    rx_got: usize,
    /// Register pointer: the last 1-byte write (write-pointer, then read).
    reg_ptr: u8,
    /// Gain stages of the chips this board declares in its audible path.
    stages: Vec<AudioStage>,
}

impl Scb {
    /// Port with the default slave set derived from the base address. Kept for
    /// the legacy hardcoded profiles; new code goes through [`Scb::with_devices`]
    /// so the OEM slave list comes from `config/<id>.yaml`.
    pub fn new(base: u32, irq: Arc<Mutex<SystemIrqController>>, irq_num: u32) -> Self {
        let mut sl = HashMap::new();
        // Populate default slaves per port
        match base {
            SCB1_BASE => {
                sl.insert(0x88, Box::new(Pt2314::new()) as Box<dyn I2cSlave>);
                sl.insert(0x38, Box::new(Sta333::new()) as Box<dyn I2cSlave>);
            }
            SCB2_BASE => {
                sl.insert(0xB0, Box::new(Aw9523::new()) as Box<dyn I2cSlave>);
            }
            _ => {}
        }
        Self { base, regs: [0; 0x40], status: 0, rx: VecDeque::new(), irq, irq_num,
               trace: crate::env_flag!("METAEMU_TRACE_SCB"),
               slaves: sl, tx_buffer: Vec::new(), current_slave_addr: 0,
               armed: false, pending_count: 0, rx_got: 0, reg_ptr: 0, stages: Vec::new() }
    }

    /// Port with exactly the slaves the board declares.
    ///
    /// `audio` names the slaves that carry the product's audible path (their
    /// [`AudioStage`] is shared with the memory controller, which feeds them
    /// the PCM captured from the die serial port, in signal order).
    pub fn with_devices(
        base: u32,
        irq: Arc<Mutex<SystemIrqController>>,
        irq_num: u32,
        devices: &[(u8, ScbSlave)],
        audio: &[(u8, AudioStage)],
    ) -> Self {
        let mut sl: HashMap<u8, Box<dyn I2cSlave>> = HashMap::new();
        let mut stages: Vec<AudioStage> = Vec::new();
        for &(addr, dev) in devices {
            let stage = audio.iter().find(|(a, _)| *a == addr).map(|(_, s)| s.clone());
            if let Some(s) = &stage {
                stages.push(s.clone());
            }
            let slave: Box<dyn I2cSlave> = match dev {
                ScbSlave::Pt2314 => match stage {
                    Some(st) => Box::new(Pt2314::with_stage(st)),
                    None => Box::new(Pt2314::new()),
                },
                ScbSlave::Sta333 => match stage {
                    Some(st) => Box::new(Sta333::with_stage(st)),
                    None => Box::new(Sta333::new()),
                },
                ScbSlave::Aw9523b => Box::new(Aw9523::new()),
                ScbSlave::Ssd1305 => continue, // needs the panel: attach_oled
            };
            sl.insert(addr, slave);
        }
        if crate::env_flag!("METAEMU_TRACE_SCB") {
            eprintln!("[SCB] 0x{:08X}: {} slave(s) from the board config", base, devices.len());
        }
        Self { base, regs: [0; 0x40], status: 0, rx: VecDeque::new(), irq, irq_num,
               trace: crate::env_flag!("METAEMU_TRACE_SCB"),
               slaves: sl, tx_buffer: Vec::new(), current_slave_addr: 0,
               armed: false, pending_count: 0, rx_got: 0, reg_ptr: 0, stages }
    }

    /// Attach an I2C OLED (SSD1305 class) at the 8-bit address `addr`, drawing
    /// into the shared panel controller (the one `lcd_panel` mirrors).
    pub fn attach_oled(&mut self, addr: u8, lcd: Arc<Mutex<crate::peripherals::st7565::St7565>>) {
        lcd.lock().unwrap().col_offset = 2; // 132-column RAM, 128-pixel glass
        self.slaves.insert(addr, Box::new(Ssd1305 { lcd }));
    }

    /// The gain stage of the audio processor with this model name, when the
    /// board declares it in the audible path.
    pub fn audio_stage_for(&self, name: &str) -> Option<AudioStage> {
        self.stages.iter().find(|s| s.name() == name).cloned()
    }

    fn update_irq(&self) {
        let active = self.status & self.regs[0x30 / 4] & 0xFFFF != 0;
        self.irq.lock().unwrap().set_level(self.irq_num, active);
    }

    /// Status bit for the per-source register at `off` (+0x44..+0x68).
    fn src_bit(off: u32) -> Option<u32> {
        Some(match off { 0x44 => 0, 0x48 => 1, 0x4C => 3, 0x50 => 5, 0x54 => 6,
                         0x58 => 7, 0x5C => 8, 0x60 => 9, 0x64 => 10, 0x68 => 11, _ => return None })
    }

    /// Address the current transfer targets: the 0286 HAL writes the 7-bit
    /// address in +0x08 (FUN_8003b3a4) or +0x04 (older FUN_8003b4b0); the
    /// 8-bit form goes in +0x3C. Try the 7-bit registers first, then +0x3C.
    fn slave_addr(&self) -> u8 {
        for off in [0x04, 0x08] {
            let a7 = (self.regs[off / 4] & 0x3FF) as u8;
            if a7 != 0 { return a7; }
        }
        (self.regs[0x3C / 4] & 0xFF) as u8
    }

    /// Resolve the register key: the config lists 8-bit addresses, +0x04 is
    /// 7-bit, so try the shifted form first and then the raw value.
    fn slave_key(&self, addr: u8) -> Option<u8> {
        if self.slaves.contains_key(&addr) { return Some(addr); }
        let a8 = addr << 1;
        if self.slaves.contains_key(&a8) { return Some(a8); }
        let a8 = addr >> 1;
        if self.slaves.contains_key(&a8) { return Some(a8); }
        None
    }

    /// Execute (deliver) the currently buffered I2C write to the addressed
    /// slave and raise the DONE status bit. If no bytes have been fed to +0x10
    /// and no transfer is armed, this is a no-op (e.g. pure-RX slave mode on
    /// SCB0 where an external master talks to us).
    fn execute_transfer(&mut self) {
        if self.tx_buffer.is_empty() && !self.armed {
            return;
        }
        self.armed = false;
        let addr = self.current_slave_addr;
        let data = std::mem::take(&mut self.tx_buffer);
        if let Some(&p) = data.first() { self.reg_ptr = p; }
        if !data.is_empty() {
            if self.trace {
                eprintln!("[SCB@{:#010x}] I2C write to {:#04x} (7-bit): {:02x?}", self.base, addr, data);
            }
            match self.slave_key(addr) {
                Some(key) => {
                    if let Some(slave) = self.slaves.get_mut(&key) {
                        let _ = slave.write(&data);
                    }
                }
                None => {
                    if self.trace {
                        eprintln!("[SCB@{:#010x}] No slave at address {:#04x} (7-bit)", self.base, addr);
                    }
                }
            }
        }
        self.status &= !ST_TXROOM;
        self.status |= ST_DONE;
        self.update_irq();
    }

    /// Begin a master transfer: latch the target slave and byte count from the
    /// registers (+0x04/+0x08/+0x3C address, +0x38 count - 1) and start a fresh
    /// TX buffer. The data bytes are subsequently pushed to +0x10 by the ISR, so
    /// actual delivery is deferred to [Self::execute_transfer].
    fn arm_transfer(&mut self) {
        self.armed = true;
        self.current_slave_addr = self.slave_addr();
        self.pending_count = (self.regs[0x38 / 4] & 0xFF) as usize + 1;
        self.tx_buffer.clear();
        self.rx_got = 0;
        // A real SCB asserts "TX FIFO has room" after the start so that the
        // firmware ISR can push the data bytes to +0x10. Without it the driver
        // waits for an interrupt that never comes and the transfer deadlocks.
        self.status |= ST_TXROOM;
        if self.trace {
            eprintln!("[SCB] arm: addr={:#04x} count={}", self.current_slave_addr, self.pending_count);
        }
    }
}

impl Scb {
    /// Master read: clock `n` bytes in from the addressed slave into the RX
    /// FIFO and raise RX data (0x04); DONE (0x200) once the programmed count
    /// (+0x38 + 1) has been received. The driver (ISR TX-room path, 0041
    /// V2.10.13c, and the polled sdk HAL) writes 0x100 to +0x10 per byte.
    /// Register-file slaves get the pointer of the last 1-byte write in buf[0].
    fn master_read(&mut self, n: usize) {
        let addr = self.current_slave_addr;
        let mut buf = vec![0u8; n];
        buf[0] = self.reg_ptr.wrapping_add(self.rx_got as u8);
        let got = match self.slave_key(addr).and_then(|k| self.slaves.get_mut(&k)) {
            Some(slave) => slave.read(&mut buf).unwrap_or(0).min(n),
            None => 0,
        };
        if got == 0 && self.slave_key(addr).is_none() {
            if self.trace { eprintln!("[SCB@{:#010x}] I2C read from {:#04x}: no slave (NACK)", self.base, addr); }
            self.armed = false;
            self.status &= !ST_TXROOM;
            self.status |= 0x40 | ST_DONE;
            return;
        }
        // A slave that returns fewer bytes reads back as 0xFF (released bus).
        for b in buf.iter_mut().skip(got) { *b = 0xFF; }
        if self.trace { eprintln!("[SCB@{:#010x}] I2C read from {:#04x} (7-bit): {:02x?}", self.base, addr, buf); }
        self.rx.extend(buf.iter().copied());
        self.rx_got += n;
        self.status &= !ST_TXROOM;
        self.status |= ST_RXDATA;
        if self.rx_got >= self.pending_count.max(1) {
            self.armed = false;
            self.status |= ST_DONE;
        }
    }
}

impl Peripheral for Scb {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let off = addr - self.base;
        let v = match off {
            0x10 => {
                let v = self.rx.pop_front().unwrap_or(0) as u32;
                if self.rx.is_empty() { self.status &= !ST_RXDATA; }
                v
            }
            0x2C => self.status,
            // bit0 busy, bit1 TX FIFO has room: while a transfer is armed the
            // FIFO accepts bytes, so the ISR keeps feeding +0x10.
            0x70 => if self.armed { 0x2 } else { 0 },
            0x78 => self.rx.len() as u32,
            o => match Self::src_bit(o) {
                Some(b) => { let s = (self.status >> b) & 1; self.status &= !(1 << b); s }
                None => self.regs.get(o as usize / 4).copied().unwrap_or(0),
            },
        };
        if self.trace { eprintln!("[SCB@{:#010x}] R +{:#04x} -> {:#x}", self.base, off, v); }
        if off != 0x2C { self.update_irq(); }
        Ok(v)
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let off = addr - self.base;
        if self.trace { eprintln!("[SCB@{:#010x}] W +{:#04x} <- {:#x}", self.base, off, val); }
        let old = self.regs.get(off as usize / 4).copied().unwrap_or(0);
        if let Some(r) = self.regs.get_mut(off as usize / 4) { *r = val; }
        match off {
            0x2C => self.status &= !val, // write-1-to-clear
            // The 0052 HAL (FUN_80037870 -> FUN_8003b048) keeps the length in
            // its own driver struct and leaves +0x38 at 0: its ISR feeds +0x10
            // on every "TX room" interrupt and, after the last byte, drops the
            // TX-room bit from the mask and waits for DONE. That is the end of
            // the write: deliver it now (multi-byte OLED commands/data).
            0x30 if self.armed && !self.tx_buffer.is_empty()
                && old & ST_TXROOM != 0 && val & ST_TXROOM == 0 => {
                self.execute_transfer();
            }
            // Arming the DONE (0x200) mask with the start armed (+0x6C bit0)
            // begins a (fresh or chained) master transfer. Delivery is deferred
            // until the bytes arrive via +0x10.
            0x30 if val & ST_DONE != 0 && self.regs[0x6C / 4] & 1 != 0 && !self.armed => {
                self.arm_transfer();
            }
            0x6C => {
                if old & 1 == 0 && val & 1 != 0 {
                    // Start: latch slave address / byte count, expect +0x10 bytes
                    self.arm_transfer();
                } else if val & 1 == 0 {
                    self.status = 0; // end of a flush
                    self.rx.clear();
                    // deliver anything still pending, then raise DONE again
                    self.execute_transfer();
                }
            }
            // TX data register: the ISR (FUN_8003af28) feeds the buffer bytes here
            // one at a time. Deliver once the expected count has been reached.
            // 0x100 = clock in one byte of a master read (polled HAL).
            0x10 if val & 0x100 != 0 && self.armed => self.master_read(1),
            0x10 => {
                self.tx_buffer.push(val as u8);
                // The FIFO still has room: the ISR may push the next byte.
                if self.armed { self.status |= ST_TXROOM; }
                // Some drivers program the length in +0x38 (count - 1) and
                // expect the end-of-transfer as soon as the last byte is in.
                // Only when +0x38 programmed an explicit multi-byte length; a
                // count of 1 (+0x38 = 0) is also what the 0052 HAL leaves
                // there for any length, so that case ends on the mask write.
                if self.armed && self.pending_count > 1 && self.tx_buffer.len() >= self.pending_count {
                    self.execute_transfer();
                }
            }
            _ => {}
        }
        self.update_irq();
        Ok(())
    }

    fn name(&self) -> &str { "SCB (I2C)" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn irq() -> Arc<Mutex<SystemIrqController>> {
        Arc::new(Mutex::new(SystemIrqController::new()))
    }

    fn addr_bytes(scb: &mut Scb, val: u32) {
        scb.write32(scb.base + 0x3C, val).unwrap();
    }

    #[test]
    fn deferred_tx_delivers_bytes_to_7bit_slave() {
        // SCB1 bus with a PT2314 at 8-bit 0x88 (7-bit 0x44).
        let irq = irq();
        let mut scb = Scb::with_devices(SCB1_BASE, irq.clone(), SCB1_IRQ, &[(0x88, ScbSlave::Pt2314)], &[]);

        // Slave address written 7-bit (0x44 for the 0x88 device) into +0x04.
        scb.write32(scb.base + 0x04, 0x44).unwrap();
        // Byte count - 1 = 0, so a single TX byte.
        scb.write32(scb.base + 0x38, 0).unwrap();
        // Start: +0x6C bit0 0->1 arms the transfer (delivery deferred).
        scb.write32(scb.base + 0x6C, 1).unwrap();
        assert_eq!(scb.status & ST_DONE, 0, "must not complete before TX data arrives");

        // ISR (FUN_8003af28) enables "TX room", feeds the single TX byte to
        // +0x10 (00vvvvvv volume command, value 0x14 = 20), then drops "TX
        // room" from the mask and waits for DONE.
        scb.write32(scb.base + 0x30, ST_DONE | ST_TXROOM).unwrap();
        scb.write32(scb.base + 0x10, 0x14).unwrap();
        scb.write32(scb.base + 0x30, ST_DONE).unwrap();

        // End of the write -> delivered to the 0x88 slave + DONE.
        assert_ne!(scb.status & ST_DONE, 0, "transfer must complete after all TX bytes");
        let pt = scb.slaves.get(&0x88).unwrap().as_any().downcast_ref::<Pt2314>().unwrap();
        assert_eq!(pt.volume, 0x14, "TX data must reach the addressed slave");
    }

    #[test]
    fn oled_multibyte_write_ends_on_mask_and_draws() {
        // 0052 HAL: +0x38 stays 0 whatever the length; the write ends when the
        // ISR drops "TX room" from the mask. Commands then data to 0x7A.
        let lcd = Arc::new(Mutex::new(crate::peripherals::st7565::St7565::default()));
        let mut scb = Scb::with_devices(SCB2_BASE, irq(), 18, &[], &[]);
        scb.attach_oled(0x7A, lcd.clone());
        let mut xfer = |scb: &mut Scb, bytes: &[u8]| {
            scb.write32(scb.base + 0x04, 0x3D).unwrap();
            scb.write32(scb.base + 0x38, 0).unwrap();
            scb.write32(scb.base + 0x6C, 0).unwrap();
            scb.write32(scb.base + 0x6C, 1).unwrap();
            scb.write32(scb.base + 0x30, ST_DONE | ST_TXROOM).unwrap();
            for &b in bytes {
                scb.write32(scb.base + 0x10, b as u32).unwrap();
                assert_eq!(scb.status & ST_DONE, 0, "no DONE before the ISR finishes");
            }
            scb.write32(scb.base + 0x30, ST_DONE).unwrap();
            assert_ne!(scb.status & ST_DONE, 0);
        };
        xfer(&mut scb, &[0x00, 0xD5, 0xA0, 0x91, 0x3F, 0x3F, 0x3F, 0x3F, 0xAF]);
        xfer(&mut scb, &[0x00, 0xB3, 0x12, 0x02]); // page 3, column 0x22
        xfer(&mut scb, &[0x40, 0xAA, 0x55]);
        let l = lcd.lock().unwrap();
        assert!(l.on, "AF after the 4-argument 0x91 command");
        // RAM column 0x22 is glass column 0x20 (offset 2).
        assert_eq!(&l.fb[3 * 128 + 0x20..3 * 128 + 0x22], &[0xAA, 0x55]);
    }

    #[test]
    fn deferred_tx_flush_delivers_pending_bytes() {
        let irq = irq();
        let mut scb = Scb::with_devices(SCB1_BASE, irq.clone(), SCB1_IRQ, &[(0x38, ScbSlave::Sta333)], &[]);
        // 8-bit address via +0x3C (STA333 = 0x38); count - 1 = 3 -> 4 bytes.
        addr_bytes(&mut scb, 0x38);
        scb.write32(scb.base + 0x38, 3).unwrap();
        // Start via the mask-0x200 trigger (+0x30) with +0x6C already armed.
        scb.write32(scb.base + 0x6C, 1).unwrap();
        scb.write32(scb.base + 0x30, 0x200).unwrap();
        // Only 2 of the 4 bytes arrive -> not done yet.
        scb.write32(scb.base + 0x10, 0x00).unwrap();
        scb.write32(scb.base + 0x10, 0x63).unwrap();
        assert_eq!(scb.status & ST_DONE, 0);
        // +0x6C flush drop delivers the pending pair.
        scb.write32(scb.base + 0x6C, 0).unwrap();
        assert_ne!(scb.status & ST_DONE, 0);
        let st = scb.slaves.get(&0x38).unwrap().as_any().downcast_ref::<Sta333>().unwrap();
        assert_eq!(st.regs[0x00], 0x63, "flushed bytes must reach the slave");
    }

    /// `audio.output: pt2314` puts the chip in the PCM path: the volume and
    /// speaker-attenuation registers the firmware writes must change what the
    /// host sink receives.
    #[test]
    fn pt2314_stage_applies_firmware_volume_to_captured_pcm() {
        use crate::audio::{AudioBus, AudioPath, AudioStage};

        let irq = irq();
        let bus = AudioBus::new();
        let stage = AudioStage::new(bus.clone(), "pt2314");
        let mut scb = Scb::with_devices(
            SCB1_BASE,
            irq.clone(),
            SCB1_IRQ,
            &[(0x88, ScbSlave::Pt2314)],
            &[(0x88, stage.clone())],
        );
        assert!(scb.audio_stage_for("pt2314").is_some(), "the board declared this chip as its output");
        let path = AudioPath::Stages(vec![scb.audio_stage_for("pt2314").unwrap()]);

        // Volume 0 is 0 dB: the captured samples pass untouched.
        path.push(&[1000, -1000]);
        assert_eq!(bus.drain(8), vec![1000, -1000]);

        // The driver drops start (flush) and raises it again for each transfer.
        fn send(scb: &mut Scb, cmd: u32) {
            scb.write32(scb.base + 0x04, 0x44).unwrap();
            scb.write32(scb.base + 0x6C, 0).unwrap();
            scb.write32(scb.base + 0x38, 0).unwrap();
            scb.write32(scb.base + 0x6C, 1).unwrap();
            // ISR: enable "TX room", feed the byte, then drop "TX room" and
            // wait for DONE (the end of the write, as the firmware HAL does).
            scb.write32(scb.base + 0x30, ST_DONE | ST_TXROOM).unwrap();
            scb.write32(scb.base + 0x10, cmd).unwrap();
            scb.write32(scb.base + 0x30, ST_DONE).unwrap();
        }

        // Volume command 0x0C: 12 steps x 1.25 dB = -15 dB.
        send(&mut scb, 0x0C);
        assert!((stage.gain() - 0.1778).abs() < 0.001, "gain = {}", stage.gain());

        // Speaker attenuator 0x1F on both channels (0b110xxxxx / 0b111xxxxx).
        send(&mut scb, 0xDF);
        send(&mut scb, 0xFF);
        // The mute is not applied by default (see refresh_stage /
        // METAEMU_AMP_MUTE): the level stays the one before the mute.
        assert!(!stage.is_muted(), "the 0x1F mute is honoured only with METAEMU_AMP_MUTE=1");
        assert!((stage.gain() - 0.1778).abs() < 0.001, "gain = {}", stage.gain());
        path.push(&[1000, -1000]);
        assert_eq!(bus.drain(8).len(), 2, "the chain keeps the sink fed");
        let _ = irq;
    }

    /// A bus whose chip is not in the board's audible path still models the
    /// registers, but has no stage (so PCM never leaks into the host sink).
    #[test]
    fn chip_outside_the_audio_path_has_no_stage() {
        use crate::audio::AudioBus;

        let irq = irq();
        let stage = crate::audio::AudioStage::new(AudioBus::new(), "pt2314");
        let scb = Scb::with_devices(SCB1_BASE, irq, SCB1_IRQ, &[(0x88, ScbSlave::Pt2314)], &[]);
        assert!(scb.audio_stage_for("pt2314").is_none());
        let _ = stage;
    }
}