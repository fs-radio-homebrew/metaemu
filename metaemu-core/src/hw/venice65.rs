//! FS2026-5 "Venice 6.5" companion — product variants around the FS1230 die.
//!
//! Its blocks are mostly *attached* devices rather than MMIO windows of their
//! own: the KSZ8851SNL sits behind SPIM0, the Marvell 88W8782 behind SDIO, the
//! USB stack on the ChipIdea host port. So this module flags the die devices
//! and contributes the few windows that belong to the FS2026-5 side.

use super::DevCfg;
use serde::{Deserialize, Serialize};

/// Blocks known to the FS2026-5 variants, with the emulator's support state.
/// (name, supported, note)
pub const STANDARD: &[(&str, bool, &str)] = &[
    ("ethernet", true, "KSZ8851SNL on SPIM0 (0x02043500), IRQ via GPIO line"),
    ("usb_host", true, "Jungo USB host stack on the ChipIdea controller"),
    ("wifi", true, "Marvell 88W8782 SDIO (sd8782_uapsta.bin)"),
    ("dabfm", false, "DAB/DAB+ + FM/RDS tuner over FSB (metadata only today)"),
    ("bluetooth", false, "BT/A2DP DSP stack (no model)"),
    ("spdif", true, "S/PDIF transmitter (die block, declared here per product)"),
];

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Venice65 {
    #[serde(default = "default_variant")]
    pub variant: String,
    /// Blocks the product does not carry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub omit: Vec<String>,
    /// Extra FS2026-5 windows (none in the current models).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add: Vec<DevCfg>,
    /// USB host stack present (Jungo/EHCI) — declared, the model is the die's.
    #[serde(default)]
    pub usb_host: bool,
}

fn default_variant() -> String {
    "fs2026-5/0500".to_string()
}

impl Default for Venice65 {
    fn default() -> Self {
        Self { variant: default_variant(), omit: Vec::new(), add: Vec::new(), usb_host: false }
    }
}

/// FS2026-5 contributes no MMIO window of its own today; it flags the die
/// devices instead (see [`apply`]) and returns any explicit `add` entries.
/// Apply the companion flags to the die plan produced by [`super::chorus::plan`].
pub fn apply(v: &Venice65, plan: &mut [DevCfg]) {
    let on = |b: &str| !v.omit.iter().any(|o| o == b);
    for d in plan.iter_mut() {
        if d.name.as_deref() == Some("sdio") {
            let want = on("wifi");
            d.flags.retain(|f| f != "sd8782");
            if want {
                d.flags.push("sd8782".to_string());
            }
        }
        if d.name.as_deref() == Some("usb") && v.usb_host {
            d.flags.push("host".to_string());
        }
    }
}

/// Supported blocks, for the docs / autodetect report.
pub fn supported() -> Vec<&'static str> {
    STANDARD.iter().filter(|(_, ok, _)| *ok).map(|(n, _, _)| *n).collect()
}