//! Serial audio port (class 38) — the die's I2S/SPI serialiser at 0x02003000.
//!
//! Mirror of `sdk/frontier-silicon/fs1230/audser/src/audser.c` (firmware
//! cluster 0xB00FE384 / 0xB009CC58, identical in 0037 and 0286):
//!   +0x00 CTRL  bit 0x80 = reset pulse (set by config), bit0 = enable (set
//!               by start). +0x08 mirrors CTRL (firmware idiom `[+8]=[+0]`).
//!   +0x0C low byte replaced in config (arg 0x78 observed)
//!   +0x10 low nibble replaced in config (arg 5 observed)
//!   +0x14 CFG   = cfg_a | cfg_b (config only proceeds while it stays 0)
//!   logical IRQ 0x3C (60); device class 38.
//!
//! Audio DATA does not go through these registers: the firmware feeds the
//! serialiser through two MDC channels of the FSB engine (0x02001000), and the
//! PCM streams are DMA'd from RAM (mem->periph) to the audser block. The
//! memory layer (see [`crate::Memory::run_dma`]) captures those DMA buffers and
//! pushes them to the host `AudioBus` (which the SDL frontend drains).

use crate::audio::AudioBus;
use crate::peripherals::{trace_mmio, Peripheral, SystemIrqController};
use std::sync::{Arc, Mutex};

/// Serial audio port base (class 38) and logical IRQ 60 (audser.h).
pub const AUDSER_BASE: u32 = 0x0200_3000;
pub const AUDSER_IRQ: u32 = 0x3C;

/// MDC periph-select word that a TX (mem->periph) audio DMA uses. Encoding is
/// `(feature-register address & 0x01ff_fffc) >> 2`, the same idiom as
/// `MDC_PERIPH_SPIM_DATA` in fsb.rs.
///
/// Which audser register is the serialiser's data port is not observable yet
/// (the class-38 driver in `sdk/fs1230/audser` only touches the control
/// registers above), so instead of guessing one register the predicate accepts
/// *any* select word that decodes into the audser window. The encoding drops the
/// top address bits, so the reverse map restores the 0x02xxxxxx segment every
/// FSB target lives in.
pub const AUDSER_WINDOW: u32 = 0x1000;

/// True when an MDC periph-select word addresses the serial audio port.
pub fn is_audser_select(sel: u32) -> bool {
    let addr = ((sel & 0x01ff_ffff) << 2) | 0x0200_0000;
    (AUDSER_BASE..AUDSER_BASE + AUDSER_WINDOW).contains(&addr)
}

/// CTRL flags from audser.h.
const CTRL_RESET: u32 = 0x80;
const CTRL_ENABLE: u32 = 0x01;

pub struct Audser {
    base: u32,
    ctrl: u32,
    reg0c: u32,
    reg10: u32,
    cfg: u32,
    /// The block owns logical IRQ 60. Nothing raises it yet: the serialiser
    /// simply consumes the DMA buffers, and no core seen so far enables the
    /// port's completion interrupt (the driver polls). Kept wired so a core
    /// that does enable it can be serviced without redesigning the model.
    #[allow(dead_code)]
    irq: Arc<Mutex<SystemIrqController>>,
    #[allow(dead_code)]
    irq_num: u32,
    /// Audio output bus — the same bus `Memory.audio` exposes to the SDL sink.
    audio_bus: Arc<AudioBus>,
}

impl Audser {
    pub fn new(
        base: u32,
        irq: Arc<Mutex<SystemIrqController>>,
        irq_num: u32,
        audio_bus: Arc<AudioBus>,
    ) -> Self {
        Self {
            base,
            ctrl: 0,
            reg0c: 0,
            reg10: 0,
            cfg: 0,
            irq,
            irq_num,
            audio_bus,
        }
    }

    /// CTRL bit0: the serialiser has been started by the firmware.
    pub fn is_enabled(&self) -> bool {
        self.ctrl & CTRL_ENABLE != 0
    }

    /// Push raw PCM samples to the audio output (called by DMA layer when
    /// an audser TX channel completes).
    pub fn push_pcm(&self, samples: &[i16]) {
        if !samples.is_empty() {
            self.audio_bus.push(samples);
        }
    }
}

impl Peripheral for Audser {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let off = addr - self.base;
        let v = match off {
            0x00 | 0x08 => self.ctrl,       // +0x08 mirrors CTRL
            0x0C => self.reg0c,
            0x10 => self.reg10,
            0x14 => self.cfg,
            _ => 0,
        };
        if trace_mmio() { eprintln!("[AUDSER] R +{:#04x} -> {:#x}", off, v); }
        Ok(v)
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let off = addr - self.base;
        if trace_mmio() { eprintln!("[AUDSER] W +{:#04x} <- {:#x}", off, val); }
        match off {
            // CTRL: config does `CTRL |= 0x80` (reset pulse, may also clear on
            // a later write), start does `CTRL |= 0x01`.
            0x00 => self.ctrl = val,
            0x08 => self.ctrl = val,        // firmware mirrors CTRL here too
            0x0C => self.reg0c = val,
            0x10 => self.reg10 = val,
            0x14 => self.cfg = val,
            _ => {}
        }
        Ok(())
    }

    fn name(&self) -> &str { "serial audio port (audser)" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x20 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_and_start_reflect_ctrl_and_cfg() {
        let irq = Arc::new(Mutex::new(SystemIrqController::new()));
        let audio_bus = Arc::new(AudioBus::new());
        let mut a = Audser::new(AUDSER_BASE, irq, AUDSER_IRQ, audio_bus);

        // audser_config: reset pulse (CTRL|=0x80), then +0x0C/+0x10, +0x14=0.
        let ctrl = a.read32(a.base + 0x00).unwrap();
        a.write32(a.base + 0x00, ctrl | CTRL_RESET).unwrap();
        a.write32(a.base + 0x0C, 0x78).unwrap();
        a.write32(a.base + 0x10, 0x05).unwrap();
        a.write32(a.base + 0x14, 0).unwrap();
        // firmware mirrors CTRL into +0x08
        let ctrl = a.read32(a.base + 0x00).unwrap();
        a.write32(a.base + 0x08, ctrl).unwrap();

        assert_eq!(a.read32(a.base + 0x08).unwrap() & CTRL_RESET, CTRL_RESET);
        assert_eq!(a.read32(a.base + 0x0C).unwrap() & 0xFF, 0x78);
        assert_eq!(a.read32(a.base + 0x10).unwrap() & 0xF, 0x05);

        // audser_start: CTRL |= 0x01
        let ctrl = a.read32(a.base + 0x00).unwrap();
        a.write32(a.base + 0x00, ctrl | CTRL_ENABLE).unwrap();
        assert_ne!(a.read32(a.base + 0x00).unwrap() & CTRL_ENABLE, 0);

        // Every select word that decodes into the audser window is accepted.
        assert!(is_audser_select((0x0200_3018 & 0x01ff_fffc) >> 2));
        assert!(is_audser_select((0x0200_3000 & 0x01ff_fffc) >> 2));
        // The neighbouring FSB block (0x02001000) is not audio.
        assert!(!is_audser_select((0x0200_1018 & 0x01ff_fffc) >> 2));
    }
}