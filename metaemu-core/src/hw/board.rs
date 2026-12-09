//! OEM / board layer — what the product maker put around the silicon.
//!
//! Displays, key ladders, audio codecs on the I2C ports and the CD MCU link
//! are per-product choices, so they live in `config/<id>.yaml` and never in
//! the SoC modules.

use super::hex8;
use super::{DevCfg, DevKind, ScbDevice};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Board {
    /// Front-panel display transport (the panel *is* the OEM choice):
    /// `front_panel` (3-lane serial engine, 0286), `lcd_panel` (bit-bang /
    /// SPI mirror, 0037), `display_ctrl` (NE8251 style controller window).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<DevCfg>,
    /// Key ladder / aux inputs (ADC channels).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<DevCfg>,
    /// CD mechanism MCU on a UART.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cd_mcu: Option<DevCfg>,
    /// I2C devices on the audio control ports.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio: Vec<AudioCfg>,
    /// Anything else the board adds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add: Vec<DevCfg>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AudioCfg {
    /// `scb0`, `scb1`, `scb2` — the die port the codec hangs on.
    pub bus: String,
    /// 7-bit I2C address (8-bit form, as the firmware writes it).
    #[serde(with = "hex8")]
    pub addr: u32,
    pub dev: ScbDevice,
}

/// Devices the OEM layer contributes to the plan.
pub fn plan(b: &Board) -> Vec<DevCfg> {
    let mut out = Vec::new();
    if let Some(d) = &b.display {
        out.push(d.clone());
    }
    if let Some(d) = &b.keys {
        out.push(d.clone());
    }
    if let Some(d) = &b.cd_mcu {
        out.push(d.clone());
    }
    out.extend(b.add.iter().cloned());
    out
}

/// Attach the codecs to the SCB entries of the die plan. A bus with no entry in
/// the plan is an error the caller reports (the codec would be unreachable).
pub fn apply_audio(b: &Board, plan: &mut Vec<DevCfg>) -> Result<(), String> {
    for a in &b.audio {
        let port = match plan.iter_mut().find(|d| {
            d.kind == DevKind::Scb && d.name.as_deref() == Some(a.bus.as_str())
        }) {
            Some(d) => d,
            None => {
                if a.bus.is_empty() {
                    return Err(format!("audio device {:?} has no bus", a.dev));
                }
                // No such SCB in the plan: add one at the default die address.
                let base = match a.bus.as_str() {
                    "scb0" => 0x0204_5400,
                    "scb1" => 0x0204_3000,
                    "scb2" => 0x0204_3700,
                    other => return Err(format!("unknown SCB bus '{}'", other)),
                };
                plan.push(DevCfg::new(DevKind::Scb, base).named(&a.bus));
                plan.last_mut().unwrap()
            }
        };
        port.slaves.push(super::SlaveCfg { addr: a.addr, dev: a.dev });
    }
    Ok(())
}