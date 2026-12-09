//! FS2026-5 product modules — `fs2026-5-<letters>`.
//!
//! The letters are the SDK's feature selection (`sdk/config/variant-FS2026-5-*.mk`):
//!
//! ```text
//! W  Wi-Fi      (CONFIG_WIFI)       Marvell 88W8782 behind SDIO
//! E  Ethernet   (CONFIG_ETHERNET)   KSZ8851SNL behind SPIM0
//! B  DAB        (CONFIG_DAB)        DAB always implies FM
//! F  FM         (CONFIG_FM)         FM/RDS front-end
//! ```
//!
//! The module adds no MMIO window of its own: it decides which *attached*
//! devices exist, so a config claiming a module must carry the matching
//! devices — that is what [`validate`] checks.

use super::DevCfg;

/// Prefix used in `soc.module`.
pub const PREFIX: &str = "fs2026-5";

/// Known variants, exactly as in `sdk/config/variant-FS2026-5-*.mk`.
pub const VARIANTS: &[(&str, &str)] = &[
    ("fs2026-5-W", "Wi-Fi only"),
    ("fs2026-5-E", "Ethernet only"),
    ("fs2026-5-WB", "Wi-Fi + DAB + FM"),
    ("fs2026-5-WF", "Wi-Fi + FM"),
    ("fs2026-5-WE", "Wi-Fi + Ethernet"),
    ("fs2026-5-WEB", "Wi-Fi + Ethernet + DAB + FM"),
    ("fs2026-5-WEF", "Wi-Fi + Ethernet + FM"),
];

/// Feature letters of a module in canonical order (W, E, B, F).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Features {
    pub wifi: bool,
    pub ethernet: bool,
    pub dab: bool,
    pub fm: bool,
}

impl Features {
    /// Letters in canonical order, e.g. `"WEB"`. `B` already means FM, so the
    /// `F` letter is only spelled out for FM-only modules.
    pub fn letters(&self) -> String {
        let mut s = String::new();
        if self.wifi {
            s.push('W');
        }
        if self.ethernet {
            s.push('E');
        }
        if self.dab {
            s.push('B');
        } else if self.fm {
            s.push('F');
        }
        s
    }

    /// `fs2026-5-WEB` style name.
    pub fn module(&self) -> String {
        format!("{}-{}", PREFIX, self.letters())
    }
}

/// Parse `fs2026-5-WEB` (case-insensitive suffix) into its features.
pub fn features(module: &str) -> Result<Features, String> {
    let letters = module
        .trim()
        .strip_prefix(PREFIX)
        .ok_or_else(|| format!("'{}' does not start with '{}'", module, PREFIX))?
        .trim_start_matches('-')
        .to_ascii_uppercase();
    let mut f = Features::default();
    for c in letters.chars() {
        match c {
            'W' => f.wifi = true,
            'E' => f.ethernet = true,
            'B' => f.dab = true,
            'F' => f.fm = true,
            other => return Err(format!("unknown feature letter '{}' in '{}'", other, module)),
        }
    }
    // DAB always comes with an FM front-end (see the .mk variants): 'B' sets
    // both, and "WB"/"WEF" are therefore equivalent to "WBF"/"WEF".
    f.fm |= f.dab;
    Ok(f)
}

/// Check that the module is a known variant and that its features are backed by
/// the device list.
pub fn validate(module: &str, devices: &[DevCfg]) -> Result<(), String> {
    if module.trim().is_empty() {
        return Err("missing: every product is an FS2026-5 module (see fs2026_5::VARIANTS)".into());
    }
    let f = features(module)?;
    // A module outside the seven shipping variants is legal YAML (autodetect can
    // land there), but worth saying out loud.
    if !VARIANTS.iter().any(|(n, _)| n.eq_ignore_ascii_case(module.trim())) {
        let known: Vec<&str> = VARIANTS.iter().map(|(n, _)| *n).collect();
        eprintln!(
            "[HW] soc.module: '{}' is not a shipping variant (known: {})",
            module,
            known.join(", ")
        );
    }
    let has_flag = |flag: &str| devices.iter().any(|d| d.has(flag));
    if f.wifi && !has_flag("sd8782") {
        return Err(format!(
            "'{}' has Wi-Fi but no SDIO host with the 88W8782 ({}flag 'sd8782')",
            module, "add it to the sdio entry: "
        ));
    }
    if f.ethernet && !has_flag("ksz") {
        return Err(format!(
            "'{}' has Ethernet but no SPI master with the KSZ8851SNL ({})",
            module, "add flag 'ksz' to the spim0 entry"
        ));
    }
    Ok(())
}

/// Features a device list actually provides (used by `--autodetect-hw` to name
/// the module).
pub fn detect_module(devices: &[DevCfg], dab: bool, fm: bool) -> String {
    let f = Features {
        wifi: devices.iter().any(|d| d.has("sd8782")),
        ethernet: devices.iter().any(|d| d.has("ksz")),
        dab,
        fm: fm || dab,
    };
    f.module()
}

/// Variant list, for the docs.
pub fn variants() -> &'static [(&'static str, &'static str)] {
    VARIANTS
}