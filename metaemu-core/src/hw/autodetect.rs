//! Heuristic product delta generation (`--autodetect-hw`).
//!
//! The die and module layers are facts of the silicon and live in
//! `config/fs1230.yaml` / `config/fs2026-5-<letters>.yaml`; what a firmware
//! reveals is the *product* layer — which display transport the OEM wired, which
//! key/audio blocks are touched, which attachments the module has. That delta is
//! what this module writes.

use super::fs1230;
use super::fs2026_5;
use super::window;
use super::{AudioCfg, DevCfg, DevKind, HwConfig, ScbDevice, SlaveCfg, Soc};
use std::path::Path;

/// Detect the customisation id from a raw flash image.
pub fn detect_id(flash: &[u8]) -> Option<String> {
    crate::peripherals::customisation_from_flash(flash).map(|id| format!("{:04}", id))
}

/// Build a candidate product delta for `flash` (uses the decompressed core when
/// available, so the feature probes work on real code).
pub fn detect(flash: &[u8], core: Option<&[u8]>) -> HwConfig {
    let id = detect_id(flash).unwrap_or_else(|| "unknown".to_string());
    let feats: Vec<(&'static str, &'static str)> = match core {
        Some(c) => crate::hwdetect::detect(c, Some(&id)),
        None => Vec::new(),
    };
    let has = |f: &str| feats.iter().any(|(n, _)| *n == f);

    let mut devices: Vec<DevCfg> = Vec::new();
    let mut declared: Vec<String> = Vec::new();

    // --- display transport: the OEM choice the firmware spells out ----------
    // A recognised controller init (stack-built or rodata table) plus an SPI
    // master beats the
    // `OLED_FP_242` byte pattern, which also fires on SPI SSD1309 builds
    // (0286, 0513). See `hwdetect::transport`.
    let ctrl = core.and_then(crate::hwdetect::controller);
    match crate::hwdetect::transport(&feats, ctrl.is_some()) {
        crate::hwdetect::PanelTransport::ThreeLane => {
            devices.push(DevCfg::new(DevKind::FrontPanel, 0x0204_0000).named("front_panel"));
            declared.push("NE8251 OLED module (SSD1309-compatible, 128x64) on the front-panel engine".into());
        }
        crate::hwdetect::PanelTransport::Spi => {
            devices.push(DevCfg::new(DevKind::LcdPanel, 0x03FF_E000).named("lcd_panel").with_flags(&ctrl.as_deref().and_then(crate::hwdetect::controller_flag).into_iter().collect::<Vec<_>>()));
            declared.push(format!(
                "{} on the SPI1 master (GPIO chip-select + D/C)",
                ctrl.as_deref().unwrap_or("SSD1309-compatible 128x64 OLED")
            ));
        }
        crate::hwdetect::PanelTransport::I2c => {
            // 0052/0035 (Argon): bus 2 = SCB 0x02043700 (FUN_b03f006c opens
            // bus 2 for the panel; observed in metaemu at 0x02043700).
            let addr = core.and_then(crate::hwdetect::oled_i2c_addr).unwrap_or(0x7A) as u32;
            devices.push(DevCfg::new(DevKind::LcdPanel, 0x03FF_E000).named("lcd_panel").with_flags(&ctrl.as_deref().and_then(crate::hwdetect::controller_flag).into_iter().collect::<Vec<_>>()));
            devices.push(DevCfg::new(DevKind::Scb, 0x0204_3700).with_slaves(&[(addr, ScbDevice::Ssd1305)]));
            declared.push(format!(
                "{} on I2C (SCB 0x02043700, address {:#04x})",
                ctrl.as_deref().unwrap_or("SSD1305-compatible 128x64 OLED"),
                addr
            ));
        }
        crate::hwdetect::PanelTransport::BitBang => {
            devices.push(DevCfg::new(DevKind::LcdPanel, 0x03FF_E000).named("lcd_panel").with_flags(&ctrl.as_deref().and_then(crate::hwdetect::controller_flag).into_iter().collect::<Vec<_>>()));
            declared.push("graphic OLED on the bit-bang cmd/data registers at 0x02058000".into());
        }
        crate::hwdetect::PanelTransport::TftGpio => {
            devices.push(DevCfg::new(DevKind::TftPanel, 0x03FF_D000).named("tft_panel"));
            declared.push("320x240 RGB565 colour TFT (HX8347) on bit-banged GPIO SPI".into());
        }
        _ => {}
    }

    // --- keys / audio clock ------------------------------------------------
    devices.push(DevCfg::new(DevKind::Adc, 0x0204_7000).named("adc"));

    // --- CD mechanism ------------------------------------------------------
    if has("CD") {
        devices.push(DevCfg::new(DevKind::Fpmcu, 0x0204_3100).with_irq(17).named("fpmcu"));
    }

    // --- audio codecs on the die's I2C ports -------------------------------
    if has("AUDIO_580") {
        // One amendment per bus: the die entry is amended, not duplicated.
        let mut buses: Vec<(u32, Vec<(u32, ScbDevice)>)> = Vec::new();
        for &(bus, addr, dev) in fs1230::audio_slaves() {
            let Some(base) = fs1230::base_of(bus) else { continue };
            match buses.iter_mut().find(|(b, _)| *b == base) {
                Some((_, list)) => list.push((addr, dev)),
                None => buses.push((base, vec![(addr, dev)])),
            }
        }
        for (base, list) in buses {
            devices.push(DevCfg::new(DevKind::Scb, base).with_slaves(&list));
        }
        devices.push(DevCfg::new(DevKind::FsbPort, 0x0201_7000).with_irq(37).named("FSB port 20"));
        devices.push(DevCfg::new(DevKind::FsbPort, 0x0201_9000).with_irq(43).named("FSB port 43"));
    }

    // --- module attachments: flags the die devices gain ---------------------
    if has("WIFI") {
        if let Some(base) = fs1230::base_of("sdio") {
            devices.push(DevCfg::new(DevKind::Sdio, base).with_flags(&["sd8782"]));
        }
    }
    // The module letter 'E' is about the chip on the board, not about the SDK's
    // net layer: `saveEthConfig`/`eth0` ship in every build, `KSZ8851SNL` only
    // when the KSZ is actually wired.
    if has("ETH_KSZ8851") {
        if let Some(base) = fs1230::base_of("spim0") {
            devices.push(DevCfg::new(DevKind::SpiMaster, base).with_flags(&["ksz"]));
        }
    }
    if has("SPDIF_OUT") {
        declared.push(
            "S/PDIF transmitter at 0x02050000 (shares the window with the GPIO chip-select banks)"
                .into(),
        );
    }

    // --- silicon features without a model yet ------------------------------
    if has("DAB") || has("FM") {
        declared.push("DAB/DAB+ and FM/RDS tuner front-end (FSB)".into());
    }
    if has("BLUETOOTH") {
        declared.push("Bluetooth A2DP stack".into());
    }
    if has("SPOTIFY") || has("DLNA_UPNP") || has("MULTIROOM") {
        declared.push("streaming services (Spotify/DLNA/multiroom)".into());
    }

    let module = fs2026_5::detect_module(&devices, has("DAB"), has("FM"));

    let mut cfg = HwConfig {
        id: id.clone(),
        product: format!("customisation {} (autodetected)", id),
        soc: Soc { model: fs1230::MODEL.to_string(), module },
        devices,
        declared,
        audio: AudioCfg::default(),
        // Board strap voltages cannot be read out of the firmware: the boot
        // key ladder is left for the product file to declare.
        boot: None,
        panel: None,
        dir: None,
        skin: None,
    };
    resolve_conflicts(&mut cfg);
    cfg
}

/// Drop the delta entries that the die and module layers already provide, so the
/// suggestion contains only what makes this product different. The file stays
/// complete because `soc.model` / `soc.module` pull the rest in.
///
/// `dir` is the directory holding `config/` (the layers are looked up there).
pub fn prune(cfg: &mut HwConfig, dir: &Path) {
    cfg.dir = Some(dir.to_path_buf());
    let layers = match super::layer_plan(cfg) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[HW] autodetect: cannot resolve the layers ({})", e);
            return;
        }
    };
    let mut kept: Vec<DevCfg> = Vec::new();
    for d in &cfg.devices {
        match layers.iter().find(|l| l.base == d.base) {
            Some(l) if covered_by(d, l) => {
                eprintln!(
                    "[HW] autodetect: {} 0x{:08X} already in {} / {}",
                    d.kind.label(),
                    d.base,
                    cfg.soc.model,
                    cfg.soc.module
                );
            }
            _ => kept.push(d.clone()),
        }
    }
    cfg.devices = kept;
}

/// True when every field the delta sets is already what the layer provides.
fn covered_by(delta: &DevCfg, layer: &DevCfg) -> bool {
    if delta.kind != layer.kind {
        return false;
    }
    delta.flags.iter().all(|f| layer.flags.contains(f))
        && delta.slaves.iter().all(|s| {
            layer.slaves.iter().any(|l| l.addr == s.addr && std::mem::discriminant(&l.dev) == std::mem::discriminant(&s.dev))
        })
        && delta.irq.map(|i| Some(i) == layer.irq).unwrap_or(true)
        && delta.name.as_ref().map(|n| Some(n) == layer.name.as_ref()).unwrap_or(true)
        && (delta.args.is_empty() || delta.args == layer.args)
}

/// Keep the earlier device of every un-nested address clash and drop the later
/// one, so the generated delta always merges. Each drop is reported and noted in
/// `declared`, keeping the file a complete inventory.
pub fn resolve_conflicts(cfg: &mut HwConfig) {
    let mut kept: Vec<(u32, u32, String)> = Vec::new();
    let mut dropped: Vec<(String, String)> = Vec::new();
    for d in &cfg.devices {
        let (a0, a1) = (d.base, d.base + window(d.kind));
        let mut clash = None;
        for (b0, b1, blabel) in &kept {
            if a0 < *b1 && *b0 < a1 {
                let nested = a0 != *b0
                    && ((a0 <= *b0 && *b1 <= a1) || (*b0 <= a0 && a1 <= *b1));
                if !nested {
                    clash = Some(blabel.clone());
                    break;
                }
            }
        }
        match clash {
            Some(other) => {
                let name = d.name.clone().unwrap_or_else(|| d.kind.label().to_string());
                dropped.push((
                    name.clone(),
                    format!("{} 0x{:08X} clashes with {}", name, d.base, other),
                ));
            }
            None => kept.push((a0, a1, d.name.clone().unwrap_or_else(|| d.kind.label().to_string()))),
        }
    }
    if dropped.is_empty() {
        return;
    }
    for (name, why) in &dropped {
        eprintln!("[HW] autodetect: skip {} ({})", name, why);
        cfg.declared.push(format!("{} — dropped: address clash in the same window", why));
    }
    let names: Vec<String> = dropped.into_iter().map(|(n, _)| n).collect();
    cfg.devices.retain(|d| {
        let name = d.name.clone().unwrap_or_else(|| d.kind.label().to_string());
        !names.contains(&name)
    });
}

/// Un-nested window clashes in a config delta, for the report.
pub fn conflicts(cfg: &HwConfig) -> Vec<String> {
    let mut out = Vec::new();
    let plan = &cfg.devices;
    for (i, a) in plan.iter().enumerate() {
        let (a0, a1) = (a.base, a.base + window(a.kind));
        for b in &plan[i + 1..] {
            let (b0, b1) = (b.base, b.base + window(b.kind));
            if a0 < b1 && b0 < a1 {
                let nested =
                    a0 != b0 && ((a0 <= b0 && b1 <= a1) || (b0 <= a0 && a1 <= b1));
                if !nested {
                    out.push(format!(
                        "0x{:08X}+{:X} {} <-> 0x{:08X} {}",
                        a0,
                        a1 - a0,
                        a.kind.label(),
                        b0,
                        b.kind.label()
                    ));
                }
            }
        }
    }
    out
}

/// Suggested I2C slave list for a detected product (used by the docs).
pub fn audio_slaves() -> &'static [(&'static str, u32, ScbDevice)] {
    fs1230::audio_slaves()
}

/// Re-exported so callers can build a slave entry.
pub fn slave(addr: u32, dev: ScbDevice) -> SlaveCfg {
    SlaveCfg { addr, dev }
}