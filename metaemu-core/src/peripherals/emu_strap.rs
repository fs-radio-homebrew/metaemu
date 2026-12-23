//! Emulator-only board boot straps (read-only word at 0x03FFF000).
//!
//! The real FS2026 ROM samples boot-mode pins we have not identified; the
//! clean-room ROM (`metaemu/loaders/rom/rom.c`, `EMU_STRAP`) reads this word and hands
//! it verbatim to the stage2 loader in D0Ar2. Stage2 selects image A (USB DFU)
//! when `(flags >> 20) & 3 == 1` (or `(flags >> 18) & 3 == 3`), image B otherwise.
//!
//! `METAEMU_BOOT_IMAGE=A` (or `DFU`) -> `0x0010_0000`; default (image B) -> 0.

use crate::peripherals::Peripheral;

pub const EMU_STRAP_BASE: u32 = 0x03FF_F000;
pub const BOOT_FLAGS_IMAGE_A: u32 = 0x0010_0000;

pub struct EmuStrap {
    pub flags: u32,
}

impl EmuStrap {
    pub fn new(flags: u32) -> Self { Self { flags } }

    /// Boot flags selected by `METAEMU_BOOT_IMAGE` (A/DFU -> image A, else image B).
    pub fn from_env() -> Self {
        Self::new(if boot_image_a_from_env() { BOOT_FLAGS_IMAGE_A } else { 0 })
    }
}

/// True when `METAEMU_BOOT_IMAGE` selects image A (USB DFU recovery).
pub fn boot_image_a_from_env() -> bool {
    std::env::var("METAEMU_BOOT_IMAGE")
        .map(|v| v.eq_ignore_ascii_case("a") || v.eq_ignore_ascii_case("dfu"))
        .unwrap_or(false)
}

impl Peripheral for EmuStrap {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        Ok(if addr == EMU_STRAP_BASE { self.flags } else { 0 })
    }
    fn write32(&mut self, _addr: u32, _val: u32) -> Result<(), String> { Ok(()) }
    fn name(&self) -> &str { "EMU boot straps" }
    fn base_addr(&self) -> u32 { EMU_STRAP_BASE }
    fn size(&self) -> u32 { 0x100 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}

// ---------------------------------------------------------------------------
// Front-panel key ADC (AUX ADC 0x02047048/0x0204704C) and SoC soft reset.
//
// imageB `boot_key_mode_detect` samples AUX ADC channel 1, waits ~1000 ticks,
// samples channel 2 (10-bit, `(r>>1)&0x3FF`):
//   ch1 in the board's window & ch2 219..257 -> mode 1:
//       scratch 0x02000008 = 0x10, then the reset loop at imageB 0x264
//       pulses 0x02000004 -> SoC reset -> ROM boot flags 0x10<<16 = 0x100000
//       -> stage2 `(flags>>20)&3 == 1` -> image A (USB DFU).
//   ch1 3..41 & ch2 219..257 & !(scratch bit6) -> mode 3 (scratch 0x40).
// Which physical keys produce these voltages is NOT in the firmware: only the
// windows are, and the window is a property of the board's key ladder. The
// board config therefore declares the combination (`boot.dfu_keys`), which is
// what [`set_dfu_keys`] installs at boot.
// ---------------------------------------------------------------------------
use std::sync::atomic::{AtomicU32, Ordering};

/// AUX ADC channels.
pub const ADC_CHANNELS: usize = 8;
/// Per-channel forced sample (0 = none, else value + 1).
static ADC_OVERRIDE: [AtomicU32; ADC_CHANNELS] = [const { AtomicU32::new(0) }; ADC_CHANNELS];
/// Pending SoC soft reset: 0 = none, else 0x8000_0000 | boot flags.
static SOFT_RESET_REQ: AtomicU32 = AtomicU32::new(0);

/// DFU key combination of this board (AUX ADC ch1/ch2 window centres), or 0
/// when the board config does not declare one.
static DFU_CH1: AtomicU32 = AtomicU32::new(0);
static DFU_CH2: AtomicU32 = AtomicU32::new(0);

/// Install the board's DFU key combination (`boot.dfu_keys`). Called when the
/// machine is built from its config.
pub fn set_dfu_keys(ch1: u16, ch2: u16) {
    DFU_CH1.store(ch1 as u32, Ordering::Relaxed);
    DFU_CH2.store(ch2 as u32, Ordering::Relaxed);
}

/// Firmware customisation id from the flash name field (page 128, 0x10800):
/// `ir-mmi-FS2026-0500-0286_V2.11.12...` -> `286`. This is how the boot finds
/// `config/<id>.yaml`. Returns `None` when the field is blank (donor dumps that
/// never held an ISU name).
pub fn customisation_from_flash(flash: &[u8]) -> Option<u32> {
    let name = flash.get(0x10800..0x10880)?;
    let name = &name[..name.iter().position(|&c| c == 0).unwrap_or(name.len())];
    let s = std::str::from_utf8(name).ok()?;
    let rest = s.split("FS2026-0500-").nth(1)?;
    rest.get(..4)?.parse().ok()
}
/// The board's DFU key combination, `None` when the board declares none (the
/// firmware window is then never met and the combo cannot select image A).
pub fn dfu_keys() -> Option<(u16, u16)> {
    let ch1 = DFU_CH1.load(Ordering::Relaxed) as u16;
    if ch1 == 0 {
        return None;
    }
    Some((ch1, DFU_CH2.load(Ordering::Relaxed) as u16))
}

/// Force (Some) or release (None) the key voltage seen on an AUX ADC channel.
pub fn set_adc_key(ch: usize, v: Option<u16>) {
    if ch < ADC_CHANNELS { ADC_OVERRIDE[ch].store(v.map_or(0, |v| v as u32 + 1), Ordering::Relaxed); }
}
/// Forced sample for `ch`, if any.
pub fn adc_key(ch: usize) -> Option<u16> {
    let v = ADC_OVERRIDE.get(ch)?.load(Ordering::Relaxed);
    (v != 0).then(|| (v - 1) as u16)
}
/// Hold / release the DFU key combination (ch1 + ch2). No-op on a board whose
/// config declares no combination.
pub fn hold_dfu_keys(on: bool) {
    let keys = if on { dfu_keys() } else { None };
    set_adc_key(1, keys.map(|k| k.0));
    set_adc_key(2, keys.map(|k| k.1));
}
/// True when the DFU combo should be held at power-on (`METAEMU_BOOT_KEYS=dfu`).
pub fn boot_keys_dfu_from_env() -> bool {
    std::env::var("METAEMU_BOOT_KEYS").map(|v| v.eq_ignore_ascii_case("dfu")).unwrap_or(false)
}

pub fn request_soft_reset(boot_flags: u32) { SOFT_RESET_REQ.store(0x8000_0000 | boot_flags, Ordering::Release); }
/// Take a pending soft reset request (returns the boot flags).
#[inline]
/// A soft reset is requested (not consumed).
pub fn soft_reset_pending() -> bool { SOFT_RESET_REQ.load(Ordering::Relaxed) != 0 }

pub fn take_soft_reset() -> Option<u32> {
    if SOFT_RESET_REQ.load(Ordering::Relaxed) == 0 { return None; }
    let v = SOFT_RESET_REQ.swap(0, Ordering::AcqRel);
    (v != 0).then_some(v & 0x7FFF_FFFF)
}

// ---------------------------------------------------------------------------
// Runtime front panel (0037 kernel key scanner 0x8003DB6C, see
// sdk/docs/INPUT_SEARCH.md): two AUX ADC resistor ladders (ch1, ch2), each
// decoded into 9 positions (index 0..8, windows of 111 counts from 77;
// >= 967 = no key), plus two quadrature encoders:
//   encoder 0: phase A = ladder ch1 index 4, phase B = ladder ch2 index 4
//   encoder 1: GPIO bank 7 pins 8 (A) and 9 (B)
// Which physical button each ladder index is remains to be mapped.
// ---------------------------------------------------------------------------
use std::sync::atomic::AtomicI32;

/// Pressed ladder index per channel (index 0 = ch1, 1 = ch2), -1 = none.
static LADDER: [AtomicI32; 2] = [AtomicI32::new(-1), AtomicI32::new(-1)];
/// Quadrature phase (0..3, Gray order 00,10,11,01) and pending steps.
static ENC_PHASE: [AtomicI32; 2] = [AtomicI32::new(0), AtomicI32::new(0)];
static ENC_PENDING: [AtomicI32; 2] = [AtomicI32::new(0), AtomicI32::new(0)];
/// Encoder phase hold time in instructions (several scanner periods).
pub const ENC_PHASE_INSNS: u64 = 1_000_000;

/// Sample of a ladder window centre, from the thresholds of the running core.
pub use crate::hw::keytable::ladder_value;
/// Press (Some(index 0..8)) or release (None) a key on ladder `ch` (1 or 2).
pub fn panel_ladder(ch: usize, idx: Option<i32>) {
    if (1..=2).contains(&ch) { LADDER[ch - 1].store(idx.unwrap_or(-1), Ordering::Relaxed); }
}
/// Queue `steps` detents (+ = one direction) on encoder 0 or 1.
pub fn panel_encoder(enc: usize, steps: i32) {
    if enc < 2 {
        let s = if ENC_INVERT[enc].load(Ordering::Relaxed) { -steps } else { steps };
        ENC_PENDING[enc].fetch_add(s, Ordering::Relaxed);
    }
}
fn phase_ab(p: i32) -> (bool, bool) { match p & 3 { 0 => (false, false), 1 => (true, false), 2 => (true, true), _ => (false, true) } }
/// Advance the encoders by one phase toward their pending steps (one detent
/// = 4 phases). Called by the CPU every ENC_PHASE_INSNS instructions.
/// Time-based encoder clock: one quadrature phase every METAEMU_ENC_PHASE_US
/// µs of emulated time (default 10 ms, i.e. 40 ms per detent). It used to be
/// every ENC_PHASE_INSNS instructions, which stalled the encoder while the
/// emulated CPU idled (few instructions per second): keys and detents then
/// arrived out of order (a select before the scroll).
pub fn panel_tick_at(now_us: u64) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static PERIOD: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let p = *PERIOD.get_or_init(|| std::env::var("METAEMU_ENC_PHASE_US").ok().and_then(|v| v.parse().ok()).unwrap_or(10_000));
    let n = NEXT.load(Ordering::Relaxed);
    if now_us < n { return; }
    NEXT.store(now_us + p, Ordering::Relaxed);
    panel_tick();
}
pub fn panel_tick() {
    for e in 0..2 {
        let pend = ENC_PENDING[e].load(Ordering::Relaxed);
        if pend == 0 { continue; }
        let d = pend.signum();
        let p = ENC_PHASE[e].load(Ordering::Relaxed) + d;
        ENC_PHASE[e].store(p & 3, Ordering::Relaxed);
        if p & 3 == 0 { ENC_PENDING[e].fetch_sub(d, Ordering::Relaxed); }
    }
}
/// Input that carries one encoder phase (board wiring, `panel.encoders`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PhaseSrc { Ladder(usize, i32), Gpio(usize, u32) }
impl PhaseSrc {
    /// "ladder:<ch>:<idx>" or "gpio:<bank>:<pin>".
    pub fn parse(s: &str) -> Option<Self> {
        let p: Vec<&str> = s.split(':').collect();
        if p.len() != 3 { return None; }
        let (x, y) = (p[1].trim().parse().ok()?, p[2].trim().parse().ok()?);
        match p[0].trim() { "ladder" => Some(Self::Ladder(x, y as i32)), "gpio" if y < 32 => Some(Self::Gpio(x, y)), _ => None }
    }
}
impl std::fmt::Display for PhaseSrc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self { Self::Ladder(c, i) => write!(f, "ladder:{c}:{i}"), Self::Gpio(b, p) => write!(f, "gpio:{b}:{p}") }
    }
}
/// Reverse the direction of encoder `enc` at run time.
pub fn toggle_encoder_invert(enc: usize) { if enc < 2 { ENC_INVERT[enc].fetch_xor(true, Ordering::Relaxed); } }
/// The encoders as they are now, in the form of `panel.encoders`.
pub fn encoder_config() -> [crate::hw::EncoderCfg; 2] {
    let w = *ENC_WIRING.read().unwrap();
    [0, 1].map(|e| crate::hw::EncoderCfg { a: w[e][0].to_string(), b: w[e][1].to_string(), invert: ENC_INVERT[e].load(Ordering::Relaxed) })
}
static ENC_WIRING: std::sync::RwLock<[[PhaseSrc; 2]; 2]> = std::sync::RwLock::new([
    [PhaseSrc::Ladder(1, 4), PhaseSrc::Ladder(2, 4)],
    [PhaseSrc::Gpio(7, 8), PhaseSrc::Gpio(7, 9)],
]);
/// Set the phase inputs of encoder `enc` (0/1).
pub fn set_encoder(enc: usize, a: PhaseSrc, b: PhaseSrc, invert: bool) {
    if enc < 2 {
        ENC_WIRING.write().unwrap()[enc] = [a, b];
        ENC_INVERT[enc].store(invert, Ordering::Relaxed);
    }
}
static ENC_INVERT: [std::sync::atomic::AtomicBool; 2] =
    [std::sync::atomic::AtomicBool::new(false), std::sync::atomic::AtomicBool::new(true)];
/// Encoders whose wiring still has to be read from the running kernel.
static ENC_PENDING_WIRING: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// Read the wiring of the encoders in `mask` (bit 0/1) from the kernel once it
/// is up: the product config does not list them.
pub fn detect_encoders(mask: u8) { ENC_PENDING_WIRING.store(mask, Ordering::Relaxed); }
pub fn encoders_pending() -> bool { ENC_PENDING_WIRING.load(Ordering::Relaxed) != 0 }

/// Kernel RAM searched by [`scan_encoder_block`].
pub const ENC_RAM: std::ops::Range<u32> = 0x8200_8000..0x8200_C000;
/// Look for the keypad driver's encoder block in a dump of kernel RAM (words)
/// and take the wiring from it.
///
/// `keypad_open` copies the board's description into its runtime block `S`:
/// `S+0x9A/0x9B` = key bits of the two phases of encoder 0 (one per ladder),
/// `S+0x9C/0xA0` = GPIO bank bases and `S+0xA4/0xA5` = pins of encoder 1 (zero
/// when it is not fitted). `S+0x64` = number of encoders.
pub fn scan_encoder_block(ram: &[u32]) {
    let Some((l, g)) = find_encoder_block(ram, crate::hw::keytable::levels()) else { return };
    let mask = ENC_PENDING_WIRING.swap(0, Ordering::Relaxed);
    for (e, w) in [Some(l), g].into_iter().enumerate() {
        let Some(w) = w else { continue };
        if mask >> e & 1 == 0 { continue; }
        ENC_WIRING.write().unwrap()[e] = w;
        // Products list the two GPIO lines in either order, but the knob turns
        // the same way: wheel up = louder with the higher pin first (0037, 0041).
        if let [PhaseSrc::Gpio(_, a), PhaseSrc::Gpio(_, b)] = w { ENC_INVERT[e].store(a < b, Ordering::Relaxed); }
    }
    let c = encoder_config();
    let e1 = if g.is_some() { format!("{} / {}", c[1].a, c[1].b) } else { "not fitted".into() };
    eprintln!("[KEYS] encoder 0: {} / {}, encoder 1: {e1} (kernel keypad block)", c[0].a, c[0].b);
}

/// `ram` starts at `ENC_RAM`.
fn find_encoder_block(ram: &[u32], levels: usize) -> Option<([PhaseSrc; 2], Option<[PhaseSrc; 2]>)> {
    // Encoder 0 has one phase on each ladder.
    let ladder = |w: u32| {
        let [.., a, b] = w.to_le_bytes().map(usize::from);
        (a < levels && (levels..2 * levels).contains(&b)).then(|| [PhaseSrc::Ladder(1, a as i32), PhaseSrc::Ladder(2, (b - levels) as i32)])
    };
    let bank = |v: u32| (v & 0xFFF == 0 && (0x0205_0000..0x0205_C000).contains(&v)).then(|| (v >> 12 & 0xF) as usize);
    let two = ram.windows(4).find_map(|w| {
        let (ba, bb) = (bank(w[1])?, bank(w[2])?);
        let [pa, pb, ..] = w[3].to_le_bytes();
        if pa >= 32 || pb >= 32 || (ba, pa) == (bb, pb) { return None; }
        Some((ladder(w[0])?, Some([PhaseSrc::Gpio(ba, pa as u32), PhaseSrc::Gpio(bb, pb as u32)])))
    });
    // Without GPIO bases there is little to recognise: only where the block is
    // known to be in some kernel version (2.5 .. 2.14).
    two.or_else(|| [0x8D24usize, 0x8D34, 0x8D3C, 0x91D4, 0x9334, 0x95D4, 0x9734].iter().find_map(|s| {
        let w = |o: usize| ram.get((s + o - 0x8000) / 4).copied();
        let empty = [0x90, 0x94, 0x9C, 0xA0, 0xA4].iter().all(|&o| w(o) == Some(0));
        if !empty || !(1..=3).contains(&(w(0x64)? & 0xFFFF)) || w(0x98)? & 0xFFFF != 0 { return None; }
        Some((ladder(w(0x98)?)?, None))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encoder_block() {
        // 0041: bits 8/17, GPIO bank 7 pins 9/8.
        let ram = [0, 0x0205_7000, 0, 0x1108_0000, 0x0205_7000, 0x0205_7000, 0x0000_0809, 0];
        let (l, g) = find_encoder_block(&ram, 9).unwrap();
        assert_eq!(l, [PhaseSrc::Ladder(1, 8), PhaseSrc::Ladder(2, 8)]);
        assert_eq!(g, Some([PhaseSrc::Gpio(7, 9), PhaseSrc::Gpio(7, 8)]));
        // The bases are written before the key bits.
        assert!(find_encoder_block(&[0, 0x0205_7000, 0x0205_7000, 0x0809], 9).is_none());
        // 0442: one encoder, block at 0x82009334.
        let mut ram = vec![0u32; 0x1000];
        ram[(0x1334 + 0x64) / 4] = 1;
        assert!(find_encoder_block(&ram, 9).is_none());
        ram[(0x1334 + 0x98) / 4] = 0x1108_0000;
        assert_eq!(find_encoder_block(&ram, 9).unwrap(), ([PhaseSrc::Ladder(1, 8), PhaseSrc::Ladder(2, 8)], None));
    }
}

/// Active encoder phases as (source, level) pairs.
fn enc_phases() -> [(PhaseSrc, bool); 4] {
    let w = *ENC_WIRING.read().unwrap();
    let mut o = [(PhaseSrc::Gpio(99, 0), false); 4];
    for e in 0..2 {
        let (a, b) = phase_ab(ENC_PHASE[e].load(Ordering::Relaxed));
        o[e * 2] = (w[e][0], a);
        o[e * 2 + 1] = (w[e][1], b);
    }
    o
}
/// Panel-driven sample for AUX ADC `ch` (None = idle / not a panel channel).
pub fn panel_adc(ch: usize) -> Option<u16> {
    if !(1..=2).contains(&ch) { return None; }
    let k = LADDER[ch - 1].load(Ordering::Relaxed);
    if k >= 0 { return Some(ladder_value(k)); }
    for (src, on) in enc_phases() {
        if let (PhaseSrc::Ladder(c, i), true) = (src, on) { if c == ch { return Some(ladder_value(i)); } }
    }
    None
}
/// GPIO input override for encoder lines on `bank`. Returns (mask, value).
pub fn panel_gpio(bank: usize) -> (u32, u32) {
    let (mut m, mut v) = (0u32, 0u32);
    for (src, on) in enc_phases() {
        if let PhaseSrc::Gpio(b, pin) = src { if b == bank { m |= 1 << pin; if on { v |= 1 << pin; } } }
    }
    (m, v)
}
