//! Heuristic hardware config generation (`--autodetect-hw`).
//!
//! Produces `config/<id>.yaml` from what the firmware actually carries: the
//! customisation id in the flash name field plus the driver signatures found by
//! [`crate::hwdetect`] in the decompressed core. Everything is a *candidate*:
//! the file is written with the blocks the emulator can model enabled and the
//! unresolved address conflicts commented out, so a human can settle them.

use super::board::{AudioCfg, Board};
use super::chorus::Chorus;
use super::venice65::Venice65;
use super::window;
use super::{DevCfg, DevKind, HwConfig, ScbDevice, Soc};
use crate::hwdetect;

/// Detect the customisation id from a raw flash image.
pub fn detect_id(flash: &[u8]) -> Option<String> {
    crate::peripherals::customisation_from_flash(flash).map(|id| format!("{:04}", id))
}

/// Build a candidate [`HwConfig`] for `flash` (uses the compressed core when
/// `core` is available, so the feature probes work on decompressed code).
pub fn detect(flash: &[u8], core: Option<&[u8]>) -> HwConfig {
    let id = detect_id(flash).unwrap_or_else(|| "unknown".to_string());
    let feats: Vec<(&'static str, &'static str)> = match core {
        Some(c) => hwdetect::detect(c, Some(&id)),
        None => Vec::new(),
    };
    let has = |f: &str| feats.iter().any(|(n, _)| *n == f);

    // --- FS1230 die: which standard blocks this firmware drives -------------
    // Blocks we always keep (the emulator cannot boot without them).
    let mut omit: Vec<String> = Vec::new();
    for block in ["spdif", "fsfs"] {
        let want = block != "spdif" || has("SPDIF_OUT");
        if !want {
            omit.push(block.to_string());
        }
    }

    // --- FS2026-5 companion: what the product carries ----------------------
    let mut v_omit: Vec<String> = Vec::new();
    for (block, feat) in [
        ("ethernet", "ETHERNET"),
        ("wifi", "WIFI"),
        ("usb_host", "USB_MEDIA"),
        ("dabfm", "DAB"),
        ("bluetooth", "BLUETOOTH"),
    ] {
        if !has(feat) && !(block == "dabfm" && has("FM")) {
            v_omit.push(block.to_string());
        }
    }

    // --- OEM board ---------------------------------------------------------
    let display = if has("OLED_FP_242") {
        Some(DevCfg::new(DevKind::FrontPanel, 0x0204_0000).named("oled 3-lane 128x64"))
    } else if has("OLED_IDX_205") {
        Some(DevCfg::new(DevKind::LcdPanel, 0x03FF_E000).named("oled bit-bang"))
    } else if has("TFT") {
        Some(DevCfg::new(DevKind::DisplayCtrl, 0x0206_2000).named("tft/rgb"))
    } else {
        None
    };
    let keys = Some(DevCfg::new(DevKind::Adc, 0x0204_7000).named("key ladders + audio clock"));
    let cd_mcu = has("CD").then(|| DevCfg::new(DevKind::Fpmcu, 0x0204_3100).with_irq(17).named("CD MCU"));

    let mut audio: Vec<AudioCfg> = Vec::new();
    if has("AUDIO_580") {
        audio.push(AudioCfg { bus: "scb1".into(), addr: 0x88, dev: ScbDevice::Pt2314 });
        audio.push(AudioCfg { bus: "scb1".into(), addr: 0x38, dev: ScbDevice::Sta333 });
        audio.push(AudioCfg { bus: "scb2".into(), addr: 0xB0, dev: ScbDevice::Aw9523b });
    }

    let mut cfg = HwConfig {
        id: id.clone(),
        product: String::new(),
        soc: Soc {
            chorus: Some(Chorus { omit, ..Default::default() }),
            venice65: Some(Venice65 { omit: v_omit, usb_host: has("USB_MEDIA"), ..Default::default() }),
        },
        board: Board { display, keys, cd_mcu, audio, add: Vec::new() },
        devices: Vec::new(),
    };

    cfg.product = format!("customisation {} (autodetected)", id);
    resolve_conflicts(&mut cfg);
    cfg
}

/// Keep the earlier device of every un-nested address clash and drop the later
/// one, so the generated config always builds. Die blocks end up in `omit`,
/// board/extra devices are removed; each drop is reported.
pub fn resolve_conflicts(cfg: &mut HwConfig) {
    let plan = match super::plan_all(cfg) {
        Ok(p) => p,
        Err(_) => return,
    };
    let mut kept: Vec<(u32, u32, &'static str)> = Vec::new();
    let mut dropped: Vec<(String, String)> = Vec::new(); // (name, reason)
    for d in &plan {
        let (a0, a1) = (d.base, d.base + window(d.kind));
        let mut clash = None;
        for &(b0, b1, blabel) in &kept {
            if a0 < b1 && b0 < a1 {
                let nested = (a0 <= b0 && b1 <= a1) || (b0 <= a0 && a1 <= b1);
                if !nested {
                    clash = Some(blabel);
                    break;
                }
            }
            let _ = b0;
        }
        match clash {
            Some(other) => dropped.push((
                d.name.clone().unwrap_or_default(),
                format!("{} 0x{:08X} clashes with {}", d.kind.label(), d.base, other),
            )),
            None => kept.push((a0, a1, d.kind.label())),
        }
    }
    if dropped.is_empty() {
        return;
    }
    for (name, why) in &dropped {
        eprintln!("[HW] autodetect: skip {} ({})", if name.is_empty() { "device" } else { name }, why);
    }
    let is_dropped = |d: &DevCfg| {
        dropped.iter().any(|(n, _)| !n.is_empty() && d.name.as_deref() == Some(n.as_str()))
    };
    if let Some(c) = cfg.soc.chorus.as_mut() {
        let before = c.add.len();
        c.add.retain(|d| !is_dropped(d));
        let _ = before;
        for (name, _) in &dropped {
            if name.is_empty() {
                continue;
            }
            if super::chorus::block_names().contains(&name.as_str()) {
                c.omit.push(name.clone());
            }
        }
    }
    if let Some(v) = cfg.soc.venice65.as_mut() {
        v.add.retain(|d| !is_dropped(d));
    }
    let b = &mut cfg.board;
    if b.display.as_ref().is_some_and(is_dropped) {
        b.display = None;
    }
    if b.keys.as_ref().is_some_and(is_dropped) {
        b.keys = None;
    }
    if b.cd_mcu.as_ref().is_some_and(is_dropped) {
        b.cd_mcu = None;
    }
    b.add.retain(|d| !is_dropped(d));
    cfg.devices.retain(|d| !is_dropped(d));
}

/// Windows of two devices that collide without one being nested in the other.
pub fn conflicts(cfg: &HwConfig) -> Vec<String> {
    let plan = match super::plan_all(cfg) {
        Ok(p) => p,
        Err(e) => return vec![e.to_string()],
    };
    let mut out = Vec::new();
    for (i, a) in plan.iter().enumerate() {
        let (a0, a1) = (a.base, a.base + window(a.kind));
        for b in &plan[i + 1..] {
            let (b0, b1) = (b.base, b.base + window(b.kind));
            if a0 < b1 && b0 < a1 {
                let nested = (a0 <= b0 && b1 <= a1) || (b0 <= a0 && a1 <= b1);
                if !nested {
                    out.push(format!(
                        "0x{:08X}+{:X} {} <-> 0x{:08X} {}",
                        a0, a1 - a0, a.kind.label(), b0, b.kind.label()
                    ));
                }
            }
        }
    }
    out
}