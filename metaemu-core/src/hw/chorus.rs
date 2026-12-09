//! FS1230 "Chorus 3" die — the standard on-chip block set.
//!
//! This is silicon knowledge, not product knowledge: the die always has these
//! blocks. Which of them a product populates at which address is decided by
//! `config/<id>.yaml` (`omit`, `base` overrides, `add`).

use super::{DevCfg, DevKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Standard blocks: (name used in YAML, default device, comment for the docs).
pub const STANDARD: &[(&str, DevKind, u32, &str)] = &[
    ("sys_ctrl",   DevKind::SysCtrl,       0x0200_0000, "system control: strobe/scratch/pinmux"),
    ("fsb",        DevKind::Fsb,           0x0200_1000, "Frontier Silicon Bus + MDC DMA (AT45 behind SPI1)"),
    ("spi1",       DevKind::SpiMaster,     0x0204_3300, "SPI1 master (AT45 dataflash)"),
    ("spim0",      DevKind::SpiMaster,     0x0204_3500, "SPIM0 master (KSZ8851SNL Ethernet)"),
    ("gpio_banks", DevKind::GpioBanks,     0x0205_0000, "GPIO banks 0..7 (SPI CS, LCD D/C)"),
    ("irq",        DevKind::IrqController, 0x0482_0000, "interrupt controller / share"),
    ("chip_id",    DevKind::ChipId,        0x0483_0000, "chip id + revision"),
    ("core_mem",   DevKind::CoreMemPort,   0x0483_0300, "core-memory port (DDR/SRAM window)"),
    ("scb0",       DevKind::Scb,           0x0204_5400, "SCB/I2C port 0"),
    ("scb1",       DevKind::Scb,           0x0204_3000, "SCB/I2C port 1 (audio codecs)"),
    ("scb2",       DevKind::Scb,           0x0204_3700, "SCB/I2C port 2"),
    ("sdio",       DevKind::Sdio,          0x0206_2000, "SDIO/SD host (dw_mmc)"),
    ("spdif",      DevKind::Spdif,         0x0205_0000, "S/PDIF transmitter (shares 0x02050000 with GPIO)"),
    ("usb",        DevKind::UsbCi,         0x0200_C000, "ChipIdea USB OTG/host controller"),
    ("fsfs",       DevKind::Fsfs,          0x0600_0000, "flash filesystem window"),
    ("emu_strap",  DevKind::EmuStrap,      0x03FF_F000, "emulator boot straps (stand-in for the BOOT pins)"),
    ("debug_uart", DevKind::DebugUart,     0x0000_03F8, "debug UART (ROM log)"),
];

/// FS1230 die description for one product.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Chorus {
    #[serde(default = "default_variant")]
    pub variant: String,

    /// Standard blocks the product does not populate ("spdif", "fsfs", ...).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub omit: Vec<String>,
    /// Address overrides per standard block name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub base: BTreeMap<String, u32>,
    /// Interrupt overrides per standard block name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub irq: BTreeMap<String, u32>,
    /// Extra blocks appended after the standard set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add: Vec<DevCfg>,
}

fn default_variant() -> String {
    "fs1230".to_string()
}

impl Default for Chorus {
    fn default() -> Self {
        Self { variant: default_variant(), omit: Vec::new(), base: BTreeMap::new(), irq: BTreeMap::new(), add: Vec::new() }
    }
}

/// Default interrupt line per standard block (logical IRQ + 4).
fn default_irq(name: &str) -> Option<u32> {
    match name {
        "scb0" => Some(9),
        "scb1" => Some(8),
        "scb2" => Some(18),
        "sdio" => Some(38), // override with METAEMU_MMC_IRQ semantics removed: now data
        "spdif" => Some(55),
        _ => None,
    }
}

fn default_flags(name: &str) -> &'static [&'static str] {
    match name {
        "spi1" => &["at45"],
        "sdio" => &["sd8782"],
        _ => &[],
    }
}

/// Expand a [`Chorus`] description into the plan for the given product.
pub fn plan(c: &Chorus) -> Vec<DevCfg> {
    let mut out = Vec::new();
    for &(name, kind, base, _doc) in STANDARD {
        if c.omit.iter().any(|o| o == name) {
            continue;
        }
        let mut d = DevCfg::new(kind, c.base.get(name).copied().unwrap_or(base));
        d.name = Some(name.to_string());
        d.flags = default_flags(name).iter().map(|s| s.to_string()).collect();
        if let Some(irq) = c.irq.get(name).copied().or_else(|| default_irq(name)) {
            d.irq = Some(irq);
        }
        if name == "chip_id" {
            d.args = vec![0x20103, 0x20103]; // Chorus 3
        }
        if let Some(extra) = std::env::var_os("METAEMU_MMC_IRQ") {
            // Emergency override kept from the hardcoded set: the firmware
            // enables line 38, but 37/81 are plausible on other boards.
            if name == "sdio" {
                if let Some(v) = extra.to_str().and_then(|v| v.parse().ok()) {
                    d.irq = Some(v);
                }
            }
        }
        out.push(d);
    }
    out.extend(c.add.iter().cloned());
    out
}

/// Standard block names, for the `--autodetect-hw` template.
pub fn block_names() -> Vec<&'static str> {
    STANDARD.iter().map(|(n, _, _, _)| *n).collect()
}