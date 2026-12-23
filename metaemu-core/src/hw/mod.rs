//! Data-driven hardware description (`config/<id>.yaml`).
//!
//! Hardware is described in three layers, each an explicit list of MMIO
//! windows:
//!
//! ```text
//! config/fs1230.yaml          the die (META122 + on-chip blocks)
//! config/fs2026-5-<letters>.yaml  the module: W/E/B/F features, `uses:` composes
//! config/<nnnn>.yaml          one product: only its own delta (board + OEM)
//! ```
//!
//! Layers are merged **by address**: a later layer may amend an earlier entry
//! (add flags, irq, I2C slaves, rename it) but two different models can never
//! claim the same window. Every product therefore only lists what makes it
//! different, while the full inventory is still spelled out — in the layer
//! files, which are the single place where silicon knowledge lives.
//!
//! Blocks the emulator cannot model yet are named in `declared`, so nothing
//! silently disappears from the map.
//!
//! Address ownership is checked: two devices overlapping is a hard error unless
//! one window is fully nested inside the other (the region lookup picks the
//! deepest base, so the ADC at 0x02047000 legitimately lives inside the
//! 0x10000-byte front-panel window).
//!
//! The Rust side keeps only the *silicon catalogues* ([`fs1230::BLOCKS`],
//! [`fs2026_5::VARIANTS`]), used by `--autodetect-hw`, the consistency checks
//! and the docs.

pub mod autodetect;
pub mod fs1230;
pub mod fs2026_5;
pub mod keytable;
pub mod skin;
pub mod skinedit;

use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::peripherals::gpio_bank::GpioIrq;
use crate::peripherals::*;

// ---------------------------------------------------------------------------
// Schema
// ---------------------------------------------------------------------------

/// Root of `config/<id>.yaml`.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct HwConfig {
    /// Firmware customisation id ("0286"), also the file stem.
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub product: String,
    pub soc: Soc,
    /// Trailing `skin:` section: front-panel photo/surfaces (formerly a
    /// separate `skin/<id>.json`). Optional; products without a skin have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin: Option<skin::Skin>,
    /// This product's own delta: the board and OEM devices on top of the die
    /// and module layers. Entries whose `base` matches a layer device amend it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<DevCfg>,
    /// Silicon features this product has that the emulator does not model yet
    /// (kept so the file stays a complete inventory).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declared: Vec<String>,
    /// Where this product's audio actually comes out (see [`AudioCfg`]).
    #[serde(default, skip_serializing_if = "is_default_audio")]
    pub audio: AudioCfg,
    /// Board boot straps the firmware samples at power-on (see [`BootCfg`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot: Option<BootCfg>,
    /// Front-panel encoder wiring (see [`PanelCfg`]); absent = 0037 wiring.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel: Option<PanelCfg>,
    /// Directory the file was read from; layer files are searched next to it.
    #[serde(skip)]
    pub dir: Option<PathBuf>,
}

/// Board boot straps: `boot:` in `config/<id>.yaml`.
///
/// The FS1230 boot code reads a key-ladder voltage through the AUX ADC and, if
/// it falls in a window, resets into image A (USB DFU). The window is a
/// property of the board's key ladder, not of the silicon: the range is in the
/// firmware, the voltage that lands in it is the OEM's wiring. A board that
/// has no such combination simply omits the section.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct BootCfg {
    /// Key-ladder voltages (AUX ADC counts) held to select image A at power-on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dfu_keys: Option<DfuKeys>,
}

/// Front panel: `panel:` in `config/<id>.yaml`.
///
/// The kernel keypad driver (`keypad_open`, runtime block `S+154..165`) gets
/// the encoder inputs from the board: encoder 0 is a pair of ladder bits,
/// encoder 1 a pair of GPIO lines. Each phase is `"ladder:<ch>:<idx>"` or
/// `"gpio:<bank>:<pin>"`.
/// An encoder that is not listed gets the wiring the running kernel reports.
///   0037: enc0 ladder:1:4 / ladder:2:4, enc1 gpio:7:8 / gpio:7:9
///   0286: enc0 ladder:1:8 / ladder:2:7, enc1 gpio:7:9 / gpio:7:8
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct PanelCfg {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub encoders: Vec<EncoderCfg>,
}

/// One quadrature encoder: phase A and phase B inputs.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct EncoderCfg {
    pub a: String,
    pub b: String,
    /// Reverse the direction so that a positive step (wheel up / clockwise
    /// in the UI) is "up" for the firmware (louder, next item).
    #[serde(default)]
    pub invert: bool,
}

/// `boot.dfu_keys` — window centres of the DFU key combination.
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
pub struct DfuKeys {
    /// AUX ADC channel 1 (the channel whose window selects the mode).
    pub ch1: u16,
    /// AUX ADC channel 2 (the 219..257 window of imageB `boot_key_mode_detect`).
    pub ch2: u16,
}

fn is_default_audio(a: &AudioCfg) -> bool {
    a.outputs() == [AudioOutput::Audser]
}

/// The audible path of the product: `audio:` in `config/<id>.yaml`.
///
/// `output` names the devices between the die's serial-audio PCM and the
/// speaker, in signal order. That decides what the emulator wires to the host
/// sink (SDL):
///
/// ```yaml
/// audio:
///   output: audser            # serialiser -> external DAC/amp (default)
///   output: sta333            # I2S -> STA333 DDX amplifier
///   output: [pt2314, sta333]  # PT2314 volume/tone, then the DDX amplifier
///   output: none              # nothing modelled: captured PCM is discarded
/// ```
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct AudioCfg {
    #[serde(default)]
    pub output: OutputList,
}

impl AudioCfg {
    pub fn outputs(&self) -> Vec<AudioOutput> {
        self.output.as_vec()
    }
}

/// `output:` accepts one device name or a list of them.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum OutputList {
    One(AudioOutput),
    Many(Vec<AudioOutput>),
}

impl Default for OutputList {
    fn default() -> Self {
        OutputList::One(AudioOutput::Audser)
    }
}

impl OutputList {
    pub fn as_vec(&self) -> Vec<AudioOutput> {
        match self {
            OutputList::One(o) => vec![*o],
            OutputList::Many(v) => v.clone(),
        }
    }
}

/// Which device feeds the host audio sink.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioOutput {
    /// The die serial audio port (class 38 @0x02003000) drives the sink.
    #[default]
    Audser,
    /// PT2314/TDA7313 audio processor on the SCB bus.
    Pt2314,
    /// STA333 (DDX) digital amplifier on the SCB bus.
    Sta333,
    /// No modelled output path.
    None,
}

impl AudioOutput {
    pub fn label(self) -> &'static str {
        match self {
            AudioOutput::Audser => "audser",
            AudioOutput::Pt2314 => "pt2314",
            AudioOutput::Sta333 => "sta333",
            AudioOutput::None => "none",
        }
    }
    /// The I2C device this output sits behind, if any.
    pub fn scb_device(self) -> Option<ScbDevice> {
        match self {
            AudioOutput::Pt2314 => Some(ScbDevice::Pt2314),
            AudioOutput::Sta333 => Some(ScbDevice::Sta333),
            _ => None,
        }
    }
}

/// Which Frontier Silicon parts the product is built from.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Soc {
    /// Die: META core + on-chip blocks. Only `fs1230` (Chorus 3) is modelled.
    #[serde(default = "default_model")]
    pub model: String,
    /// Product module: `fs2026-5-<letters>` with W=Wi-Fi, E=Ethernet,
    /// B=DAB (implies FM), F=FM. See [`fs2026_5::VARIANTS`].
    #[serde(default)]
    pub module: String,
}

fn default_model() -> String {
    fs1230::MODEL.to_string()
}

impl Default for Soc {
    fn default() -> Self {
        Self { model: default_model(), module: String::new() }
    }
}

/// A layer file: the die catalogue (`fs1230.yaml`) or a module composition
/// (`fs2026-5-WEB.yaml`).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Layer {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Layers this one is built from — `fs2026-5-WEB.yaml` uses `W` and `E`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uses: Vec<String>,
    /// MMIO windows this layer owns or amends.
    #[serde(default)]
    pub devices: Vec<DevCfg>,
    /// Silicon features the layer has but the emulator cannot model.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declared: Vec<String>,
}

impl Layer {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| anyhow!("cannot read layer {}: {}", path.display(), e))?;
        serde_yaml_ng::from_str(&text).map_err(|e| anyhow!("{}: {}", path.display(), e))
    }
}

/// Serialize a 32-bit address as `0x%08X`, and accept ints or hex strings.
pub(crate) mod hex32 {
    use serde::{Deserializer, Serializer};
    use std::fmt;

    pub fn serialize<S: Serializer>(v: &u32, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("0x{:08X}", v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
        struct V;
        impl serde::de::Visitor<'_> for V {
            type Value = u32;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a u32, or a hex string such as 0x02040000")
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<u32, E> {
                u32::try_from(v).map_err(|_| E::custom("address does not fit in 32 bits"))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<u32, E> {
                u32::try_from(v).map_err(|_| E::custom("address does not fit in 32 bits"))
            }
            fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<u32, E> {
                let t = s.trim().trim_start_matches("0x").trim_start_matches("0X");
                u32::from_str_radix(t, 16).map_err(|e| E::custom(format!("bad address '{}': {}", s, e)))
            }
        }
        d.deserialize_any(V)
    }
}

/// Same, but formatted as an 8-bit value (`0x88` for an I2C address).
pub(crate) mod hex8 {
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &u32, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("0x{:02X}", v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
        super::hex32::deserialize(d)
    }
}

/// One device on the MMIO map. `kind` selects the emulator model.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DevCfg {
    pub kind: DevKind,
    #[serde(with = "hex32")]
    pub base: u32,
    /// Interrupt line where the model takes one (logical IRQ + 4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub irq: Option<u32>,
    /// Display name (FSB ports take it as `&'static str`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Positional numeric arguments, meaning per `kind`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<u32>,
    /// String options, meaning per `kind` (`at45`, `ksz`, `sd8782`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<String>,
    /// I2C devices behind an SCB port.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slaves: Vec<SlaveCfg>,
}

/// One I2C device behind an SCB port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScbDevice {
    Pt2314,
    Sta333,
    Aw9523b,
    /// SSD1305-class 128x64 OLED on I2C; draws into the `lcd_panel` mirror.
    Ssd1305,
}

impl ScbDevice {
    /// Config name, also the label of the audio stage this chip owns.
    pub fn label(self) -> &'static str {
        match self {
            ScbDevice::Pt2314 => "pt2314",
            ScbDevice::Sta333 => "sta333",
            ScbDevice::Aw9523b => "aw9523b",
            ScbDevice::Ssd1305 => "ssd1305",
        }
    }
}

impl From<ScbDevice> for scb::ScbSlave {
    fn from(d: ScbDevice) -> Self {
        match d {
            ScbDevice::Pt2314 => scb::ScbSlave::Pt2314,
            ScbDevice::Sta333 => scb::ScbSlave::Sta333,
            ScbDevice::Aw9523b => scb::ScbSlave::Aw9523b,
            ScbDevice::Ssd1305 => scb::ScbSlave::Ssd1305,
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
pub struct SlaveCfg {
    #[serde(with = "hex8")]
    pub addr: u32,
    pub dev: ScbDevice,
}

impl DevCfg {
    pub fn new(kind: DevKind, base: u32) -> Self {
        Self { kind, base, irq: None, name: None, args: Vec::new(), flags: Vec::new(), slaves: Vec::new() }
    }
    pub fn with_irq(mut self, irq: u32) -> Self {
        self.irq = Some(irq);
        self
    }
    pub fn with_args(mut self, args: &[u32]) -> Self {
        self.args = args.to_vec();
        self
    }
    pub fn with_flags(mut self, flags: &[&str]) -> Self {
        self.flags = flags.iter().map(|s| s.to_string()).collect();
        self
    }
    pub fn named(mut self, name: &str) -> Self {
        self.name = Some(name.to_string());
        self
    }
    pub fn with_slaves(mut self, slaves: &[(u32, ScbDevice)]) -> Self {
        self.slaves = slaves.iter().map(|&(addr, dev)| SlaveCfg { addr, dev }).collect();
        self
    }
    pub fn arg(&self, i: usize, default: u32) -> u32 {
        self.args.get(i).copied().unwrap_or(default)
    }
    pub fn has(&self, flag: &str) -> bool {
        self.flags.iter().any(|f| f == flag)
    }
}

/// Device models the emulator can build. Adding a model means one variant here
/// plus one arm in [`make`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DevKind {
    // --- FS1230 die ---
    SysCtrl,
    IrqController,
    EmuStrap,
    DebugUart,
    ChipId,
    CoreMemPort,
    Fsb,
    SpiMaster,
    GpioBanks,
    GpioInputStatus,
    Scb,
    Sdio,
    Spdif,
    UsbCi,
    Fsfs,
    // --- MEOS / scheduler hooks ---
    FunctionTable,
    MeosThreadControl,
    SchedulerKick,
    // --- product / board ---
    FrontPanel,
    LcdPanel,
    TftPanel,
    DisplayCtrl,
    LcdController,
    Adc,
    Fpmcu,
    FsbPort,
    Audser,
    McpHostPort,
    IrRemote,
    IrqSelfTest,
}

impl DevKind {
    /// Human name used in the conflict diagnostics.
    pub fn label(self) -> &'static str {
        match self {
            DevKind::SysCtrl => "system control",
            DevKind::IrqController => "IRQ controller",
            DevKind::EmuStrap => "EMU boot straps",
            DevKind::DebugUart => "debug UART",
            DevKind::ChipId => "chip id",
            DevKind::CoreMemPort => "core-memory port",
            DevKind::Fsb => "FSB engine",
            DevKind::SpiMaster => "SPI master",
            DevKind::GpioBanks => "GPIO banks",
            DevKind::GpioInputStatus => "GPIO input status",
            DevKind::Scb => "SCB/I2C port",
            DevKind::Sdio => "SDIO/MMC host",
            DevKind::Spdif => "S/PDIF transmitter",
            DevKind::UsbCi => "USB controller",
            DevKind::Fsfs => "FS filesystem",
            DevKind::FunctionTable => "MEOS function table",
            DevKind::MeosThreadControl => "MEOS thread control",
            DevKind::SchedulerKick => "scheduler kick",
            DevKind::FrontPanel => "front panel serial engine",
            DevKind::LcdPanel => "LCD panel mirror",
            DevKind::TftPanel => "TFT panel mirror (GPIO bit-bang SPI)",
            DevKind::DisplayCtrl => "display controller (OLED stub)",
            DevKind::LcdController => "LCD controller (colour TFT)",
            DevKind::Adc => "ADC/aux inputs",
            DevKind::Audser => "serial audio port (class 38)",
            DevKind::Fpmcu => "front MCU UART",
            DevKind::FsbPort => "FSB port",
            DevKind::McpHostPort => "MCP host access port (DAB/FM DSP)",
            DevKind::IrRemote => "IR remote receiver",
            DevKind::IrqSelfTest => "IRQ self test",
        }
    }
}

pub fn load(path: &Path) -> Result<HwConfig> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| anyhow!("cannot read hardware config {}: {}", path.display(), e))?;
    let mut cfg: HwConfig = serde_yaml_ng::from_str(&text)
        .map_err(|e| anyhow!("{}: {}", path.display(), e))?;
    cfg.dir = path.parent().map(|p| p.to_path_buf());
    Ok(cfg)
}

/// `config/<id>.yaml` next to the `metaemu/` workspace root.
pub fn config_path(dir: &Path, id: &str) -> PathBuf {
    dir.join("config").join(format!("{}.yaml", id))
}

/// Path of the `--autodetect-hw` suggestion: `config/<id>_autodetect.yaml`, so
/// it never collides with (or overwrites) the hand-written `config/<id>.yaml`.
pub fn autodetect_path(dir: &Path, id: &str) -> PathBuf {
    dir.join("config").join(format!("{}_autodetect.yaml", id))
}

/// Look for the hardware config of customisation `core_id`.
///
/// Search order:
/// 1. `METAEMU_HW_CONFIG=<path>`
/// 2. `config/<id>.yaml` under `METAEMU_HW_DIR`, the cwd, `..`, the crate root
///    and the directory of the running executable
///
/// Returns `None` when nothing is found: the caller reports it, there is no
/// hardcoded machine to fall back to.
pub fn resolve(core_id: u32) -> Option<(PathBuf, HwConfig)> {
    resolve_id(&format!("{:04}", core_id))
}

/// [`resolve`] for an id that is already a string (e.g. from `--id`).
pub fn resolve_id(id: &str) -> Option<(PathBuf, HwConfig)> {
    let id = id.trim();
    if let Some(v) = std::env::var_os("METAEMU_HW_CONFIG") {
        let p = PathBuf::from(v);
        return match load(&p) {
            Ok(c) => Some((p, c)),
            Err(e) => {
                eprintln!("[HW] {}", e);
                None
            }
        };
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(d) = std::env::var_os("METAEMU_HW_DIR") {
        dirs.push(PathBuf::from(d));
    }
    dirs.push(PathBuf::from("."));
    dirs.push(PathBuf::from(".."));
    dirs.push(PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/..")));
    if let Ok(exe) = std::env::current_exe() {
        for a in exe.ancestors().skip(1).take(3) {
            dirs.push(a.to_path_buf());
        }
    }
    for d in dirs {
        let p = config_path(&d, id);
        if p.is_file() {
            return match load(&p) {
                Ok(c) => Some((p, c)),
                Err(e) => {
                    eprintln!("[HW] {}", e);
                    None
                }
            };
        }
    }
    None
}

/// The machine a caller selected explicitly, for runs where no flash image can
/// name the product (a RAM image): `--hw FILE` first, then `--id`, then
/// `METAEMU_HW_CONFIG` / `METAEMU_CORE`. There is no built-in default.
pub fn select(hw: Option<&Path>, id: Option<&str>) -> Result<(PathBuf, HwConfig)> {
    if let Some(p) = hw {
        return Ok((p.to_path_buf(), load(p)?));
    }
    if let Some(id) = id {
        if let Some(c) = resolve_id(id) {
            return Ok(c);
        }
        bail!("no hardware config for id '{}' (looked for config/{}.yaml)", id, id);
    }
    if std::env::var_os("METAEMU_HW_CONFIG").is_some() {
        if let Some(c) = resolve_id("") {
            return Ok(c);
        }
    }
    if let Ok(v) = std::env::var("METAEMU_CORE") {
        if let Ok(n) = v.trim().parse::<u32>() {
            if let Some(c) = resolve(n) {
                return Ok(c);
            }
        }
    }
    bail!("no machine selected: pass --id <ID> (config/<ID>.yaml) or --hw <FILE>, or set METAEMU_HW_CONFIG")
}

/// Product id the flash image claims: the 4-digit customisation in the name
/// field (page 128, 0x10800, `ir-mmi-FS2026-0500-0286_...`), overridable with
/// `METAEMU_CORE` for donor dumps whose name field is blank.
pub fn product_id_from_flash(flash: &[u8]) -> Option<u32> {
    if let Ok(v) = std::env::var("METAEMU_CORE") {
        if let Ok(n) = v.trim().parse::<u32>() {
            return Some(n);
        }
    }
    customisation_from_flash(flash)
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

/// Check that the declared silicon identity matches the device list: the die
/// must be known and the FS2026-5 module's feature letters must be backed by
/// the devices that implement them (Wi-Fi → SDIO with `sd8782`, Ethernet →
/// SPI master with `ksz`).
pub fn validate(cfg: &HwConfig) -> Result<()> {
    if cfg.soc.model != fs1230::MODEL {
        bail!(
            "soc.model '{}' is not modelled (supported: {})",
            cfg.soc.model,
            fs1230::MODEL
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Layers
// ---------------------------------------------------------------------------

/// Where to look for layer files: the product file's directory first, then the
/// same places [`resolve`] uses.
fn layer_dirs(cfg: &HwConfig) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(d) = &cfg.dir {
        dirs.push(d.clone());
    }
    if let Some(d) = std::env::var_os("METAEMU_HW_DIR") {
        dirs.push(PathBuf::from(d));
    }
    dirs.push(PathBuf::from("."));
    dirs.push(PathBuf::from(".."));
    dirs.push(PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/..")));
    if let Ok(exe) = std::env::current_exe() {
        for a in exe.ancestors().skip(1).take(3) {
            dirs.push(a.to_path_buf());
        }
    }
    dirs
}

/// `<dir>/config/<id>.yaml`, or `<dir>/<id>.yaml` when `dir` is already the
/// config directory.
fn layer_path(dir: &Path, id: &str) -> PathBuf {
    let p = dir.join(format!("{}.yaml", id));
    if dir.file_name().map(|n| n == "config").unwrap_or(false) {
        p
    } else {
        dir.join("config").join(format!("{}.yaml", id))
    }
}

fn find_layer(id: &str, dirs: &[PathBuf]) -> Option<(PathBuf, Layer)> {
    for d in dirs {
        let p = layer_path(d, id);
        if p.is_file() {
            return match Layer::load(&p) {
                Ok(l) => Some((p, l)),
                Err(e) => {
                    eprintln!("[HW] {}", e);
                    None
                }
            };
        }
    }
    None
}

fn resolve_layer(
    id: &str,
    dirs: &[PathBuf],
    stack: &mut Vec<String>,
    out: &mut Vec<(PathBuf, Layer)>,
) -> Result<()> {
    if stack.iter().any(|s| s == id) {
        bail!("layer cycle: {} -> {}", stack.join(" -> "), id);
    }
    let Some((path, layer)) = find_layer(id, dirs) else {
        bail!(
            "layer '{}' not found (expected config/{}.yaml next to the product file)",
            id,
            id
        );
    };
    stack.push(id.to_string());
    for u in &layer.uses {
        resolve_layer(u, dirs, stack, out)?;
    }
    stack.pop();
    out.push((path, layer));
    Ok(())
}

/// Amend `plan` with `d`, matching on the base address.
///
/// Same base and same kind means "add to it": flags are unioned, I2C slaves are
/// appended (by address), and irq/name/args override when the layer sets them.
/// Same base with a different model is a hard error — the region lookup can only
/// answer with one of them.
fn merge_one(plan: &mut Vec<DevCfg>, d: &DevCfg, origin: &str) -> Result<()> {
    let Some(e) = plan.iter_mut().find(|e| e.base == d.base) else {
        plan.push(d.clone());
        return Ok(());
    };
    if e.kind != d.kind {
        bail!(
            "0x{:08X}: {} ({}) conflicts with {} ({})",
            d.base,
            e.kind.label(),
            e.name.clone().unwrap_or_else(|| origin.to_string()),
            d.kind.label(),
            origin
        );
    }
    for f in &d.flags {
        if !e.flags.contains(f) {
            e.flags.push(f.clone());
        }
    }
    for sl in &d.slaves {
        if !e.slaves.iter().any(|x| x.addr == sl.addr) {
            e.slaves.push(*sl);
        }
    }
    if d.irq.is_some() {
        e.irq = d.irq;
    }
    if d.name.is_some() {
        e.name = d.name.clone();
    }
    if !d.args.is_empty() {
        e.args = d.args.clone();
    }
    Ok(())
}

fn merge_all(plan: &mut Vec<DevCfg>, devices: &[DevCfg], origin: &str) -> Result<()> {
    for d in devices {
        merge_one(plan, d, origin)?;
    }
    Ok(())
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// The fully resolved machine: die + module + product delta.
pub struct Resolved {
    pub devices: Vec<DevCfg>,
    /// Layer files that contributed, in merge order.
    pub layers: Vec<PathBuf>,
    /// Everything the layers and the product say they cannot model.
    pub declared: Vec<String>,
}

/// The layers alone (die + module), without the product delta.
pub fn layer_plan(cfg: &HwConfig) -> Result<Vec<DevCfg>> {
    let mut probe = cfg.clone();
    probe.devices.clear();
    resolve_plan(&probe).map(|r| r.devices)
}

/// Merge the layers named by `soc` with the product delta.
pub fn resolve_plan(cfg: &HwConfig) -> Result<Resolved> {
    validate(cfg)?;
    let dirs = layer_dirs(cfg);
    let mut found: Vec<(PathBuf, Layer)> = Vec::new();
    for id in [cfg.soc.model.trim(), cfg.soc.module.trim()] {
        if id.is_empty() {
            continue;
        }
        resolve_layer(id, &dirs, &mut Vec::new(), &mut found)?;
    }

    let mut plan: Vec<DevCfg> = Vec::new();
    let mut layers: Vec<PathBuf> = Vec::new();
    let mut declared: Vec<String> = Vec::new();
    for (path, layer) in &found {
        // The model chain usually reaches the same files as the module chain
        // (fs2026-5-* uses fs2026-5 uses fs1230); merge each file once.
        if layers.iter().any(|l| same_file(l, path)) {
            continue;
        }
        merge_all(&mut plan, &layer.devices, &path.display().to_string())?;
        declared.extend(layer.declared.iter().cloned());
        layers.push(path.clone());
    }
    merge_all(&mut plan, &cfg.devices, &format!("config/{}.yaml", cfg.id))?;
    declared.extend(cfg.declared.iter().cloned());
    {
        let mut seen: Vec<String> = Vec::new();
        declared.retain(|d| {
            if seen.contains(d) {
                false
            } else {
                seen.push(d.clone());
                true
            }
        });
    }

    // The module's feature letters have to be backed by the merged map.
    fs2026_5::validate(&cfg.soc.module, &plan).map_err(|e| anyhow!("soc.module: {}", e))?;
    Ok(Resolved { devices: plan, layers, declared })
}

// ---------------------------------------------------------------------------
// Build context: shared buses and back-ends the device models talk to
// ---------------------------------------------------------------------------

pub struct Ctx {
    pub irq: Arc<Mutex<SystemIrqController>>,
    pub irq_share: Arc<Mutex<IrqShare>>,
    pub flash: Arc<Vec<u8>>,
    pub usb_dir: Option<PathBuf>,
    pub image_a: bool,
    fsb: Option<Arc<Mutex<FsbEngine>>>,
    spi1: Option<Arc<Mutex<Spi1Bus>>>,
    spim0: Option<Arc<Mutex<Spi1Bus>>>,
    pub gpio_irq: Arc<Mutex<GpioIrq>>,
    /// Shared audio output bus (connected to host SDL audio)
    pub audio: Arc<crate::audio::AudioBus>,
    /// Devices the board config declares between PCM and the speaker, in
    /// signal order (`audio.output`).
    pub audio_outputs: Vec<AudioOutput>,
}

impl Ctx {
    pub fn new(flash: Vec<u8>, usb_dir: Option<PathBuf>) -> Self {
        let irq = Arc::new(Mutex::new(SystemIrqController::new()));
        let audio = Arc::new(crate::audio::AudioBus::new());
        irq.lock().unwrap().set_audio(audio.clone());
        let irq_share = Arc::new(Mutex::new(IrqShare(irq.clone())));
        let gpio_irq = Arc::new(Mutex::new(GpioIrq::new(Some(irq.clone()))));
        Self {
            irq,
            irq_share,
            flash: Arc::new(flash),
            usb_dir,
            image_a: boot_image_a_from_env(),
            fsb: None,
            spi1: None,
            spim0: None,
            gpio_irq,
            audio,
            audio_outputs: vec![AudioOutput::default()],
        }
    }

    pub fn fsb(&mut self, base: u32) -> Arc<Mutex<FsbEngine>> {
        self.fsb
            .get_or_insert_with(|| Arc::new(Mutex::new(FsbEngine::new(base, self.irq.clone()))))
            .clone()
    }

    /// SPI1 bus with the AT45 dataflash behind it (the FSB DMA exchange
    /// returns real flash bytes).
    pub fn spi1(&mut self, fsb_base: u32) -> Arc<Mutex<Spi1Bus>> {
        if self.spi1.is_none() {
            let fsb = self.fsb(fsb_base);
            let bus = fsb.lock().unwrap().spi1_bus();
            bus.lock().unwrap().irq = Some(self.irq.clone());
            fsb.lock().unwrap().attach_at45((*self.flash).clone());
            self.spi1 = Some(bus);
        }
        self.spi1.clone().unwrap()
    }

    /// SPI0 bus. With `ksz` the KSZ8851SNL Ethernet controller answers on it,
    /// with its interrupt routed through a GPIO line (the 0286 driver polls
    /// +0x28 and takes the IRQ on GPIO).
    pub fn spim0(&mut self, ksz: bool) -> Arc<Mutex<Spi1Bus>> {
        let bus = self
            .spim0
            .get_or_insert_with(|| {
                let mut b = Spi1Bus::new();
                b.irq = Some(self.irq.clone());
                b.irq_num = SPIM0_IRQ;
                Arc::new(Mutex::new(b))
            })
            .clone();
        if ksz {
            let mut b = bus.lock().unwrap();
            if b.ksz.is_none() {
                let mut k = ksz8851::Ksz8851::new();
                k.int_line = Some(self.gpio_irq.clone());
                b.ksz = Some(k);
            }
        }
        bus
    }
}

// ---------------------------------------------------------------------------
// Build
// ---------------------------------------------------------------------------

/// A built machine: peripherals plus the handles the CPU needs.
pub struct Hardware {
    pub peripherals: Vec<Arc<Mutex<dyn Peripheral>>>,
    pub irq: Arc<Mutex<SystemIrqController>>,
    pub fsb: Option<Arc<Mutex<FsbEngine>>>,
    /// Where captured PCM goes (bus, an audio-processor stage, or nowhere).
    pub audio_path: crate::audio::AudioPath,
    /// True when the USB host stick was attached here (so the caller does not
    /// attach a second one).
    pub usb_attached: bool,
}

/// The device list the config resolves to (die + module + product delta).
pub fn plan_all(cfg: &HwConfig) -> Result<Vec<DevCfg>> {
    Ok(resolve_plan(cfg)?.devices)
}

/// Build the device set described by `cfg`.
pub fn build(cfg: &HwConfig, flash: Vec<u8>, usb_dir: Option<PathBuf>) -> Result<Hardware> {
    let mut ctx = Ctx::new(flash, usb_dir);
    ctx.audio_outputs = cfg.audio.outputs();
    let plan = plan_all(cfg)?;
    check_conflicts(&plan)?;

    let mut peripherals: Vec<Arc<Mutex<dyn Peripheral>>> = Vec::new();
    for d in &plan {
        if let Some(p) = make(d, &mut ctx)? {
            peripherals.push(p);
        }
    }
    if std::env::var_os("METAEMU_IRQ_SELFTEST").is_some() {
        peripherals.push(Arc::new(Mutex::new(IrqSelfTest::new())));
    }
    let usb_attached = ctx.usb_dir.is_some();
    if let Some(dir) = &ctx.usb_dir {
        attach_usb_stick(&peripherals, dir);
    }

    // Boot-mode pin for the models that mirror it (informational today).
    for p in &peripherals {
        let mut pl = p.lock().unwrap();
        if let Some(s) = pl.as_any_mut().downcast_mut::<EmuStrap>() {
            s.flags = if ctx.image_a { BOOT_FLAGS_IMAGE_A } else { 0 };
        }
    }

    // The board says which key-ladder voltages select image A (USB DFU).
    match cfg.boot.as_ref().and_then(|b| b.dfu_keys) {
        Some(keys) => set_dfu_keys(keys.ch1, keys.ch2),
        None => set_dfu_keys(0, 0),
    }
    // Encoder wiring of the front panel: the config, else what the kernel's
    // keypad driver says once it runs (0037 until then).
    {
        use crate::peripherals::emu_strap::{detect_encoders, set_encoder, PhaseSrc};
        let mut detect = 0b11u8;
        set_encoder(0, PhaseSrc::Ladder(1, 4), PhaseSrc::Ladder(2, 4), false);
        set_encoder(1, PhaseSrc::Gpio(7, 8), PhaseSrc::Gpio(7, 9), true);
        if let Some(p) = cfg.panel.as_ref() {
            for (i, e) in p.encoders.iter().enumerate().take(2) {
                match (PhaseSrc::parse(&e.a), PhaseSrc::parse(&e.b)) {
                    (Some(a), Some(b)) => { set_encoder(i, a, b, e.invert); detect &= !(1 << i); }
                    _ => eprintln!("[HW] {}: bad panel.encoders[{}] {:?}", cfg.id, i, e),
                }
            }
        }
        detect_encoders(detect);
    }

    eprintln!(
        "[HW] {} ({}): {} devices, {} declared [soc {} / {}]",
        cfg.id,
        if cfg.product.is_empty() { "product" } else { cfg.product.as_str() },
        peripherals.len(),
        cfg.declared.len(),
        cfg.soc.model,
        cfg.soc.module,
    );

    // Audio: the board says which devices sit between the PCM and the speaker.
    let outputs = ctx.audio_outputs.clone();
    let audio_path = if outputs.iter().any(|o| *o == AudioOutput::None) {
        crate::audio::AudioPath::Off
    } else {
        let mut stages: Vec<crate::audio::AudioStage> = Vec::new();
        for out in &outputs {
            match out.scb_device() {
                None => {}
                Some(_) => {
                    let stage = peripherals.iter().find_map(|p| {
                        let mut pl = p.lock().unwrap();
                        pl.as_any_mut()
                            .downcast_mut::<scb::Scb>()
                            .and_then(|s| s.audio_stage_for(out.label()))
                    });
                    match stage {
                        Some(stage) => stages.push(stage),
                        None => eprintln!(
                            "[HW] audio.output: {} is declared but not present on an SCB bus",
                            out.label()
                        ),
                    }
                }
            }
        }
        if stages.is_empty() {
            crate::audio::AudioPath::Bus((*ctx.audio).clone())
        } else {
            crate::audio::AudioPath::Stages(stages)
        }
    };
    eprintln!("[HW] audio path: {}", audio_path.describe());

    Ok(Hardware {
        peripherals,
        irq: ctx.irq.clone(),
        fsb: ctx.fsb,
        audio_path,
        usb_attached,
    })
}

/// MMIO window size per model (mirrors each `Peripheral::size()`), used to
/// detect address conflicts without constructing the devices.
pub fn window(kind: DevKind) -> u32 {
    match kind {
        DevKind::SysCtrl => 0x100,
        DevKind::ChipId => 0x300,
        DevKind::CoreMemPort => 0x100,
        DevKind::IrqController => 0x10000,
        DevKind::FrontPanel => 0x10000,
        DevKind::GpioBanks => 0x8000,
        DevKind::GpioInputStatus => 0x1000,
        DevKind::Adc => 0x1000,
        DevKind::Audser => 0x1000,
        DevKind::Fsb | DevKind::Fsfs | DevKind::LcdPanel | DevKind::TftPanel => 0x1000,
        DevKind::DisplayCtrl => 0x100,
        DevKind::LcdController => 0x1000,
        DevKind::McpHostPort => 0x1000,
        DevKind::DebugUart => 0x8,
        DevKind::EmuStrap => 0x4,
        _ => 0x100,
    }
}

/// Reject address maps where two devices claim overlapping windows, except when
/// one window is fully nested inside the other (the deeper base wins the lookup,
/// e.g. the ADC window inside the front-panel window).
pub fn check_conflicts(plan: &[DevCfg]) -> Result<()> {
    for (i, a) in plan.iter().enumerate() {
        let (a0, a1) = (a.base, a.base + window(a.kind));
        for b in &plan[i + 1..] {
            let (b0, b1) = (b.base, b.base + window(b.kind));
            if a0 >= b1 || b0 >= a1 {
                continue;
            }
            // The same base is always ambiguous: the region lookup has to pick
            // one model, so nesting does not help.
            let nested = a0 != b0 && ((a0 <= b0 && b1 <= a1) || (b0 <= a0 && a1 <= b1));
            if nested {
                continue;
            }
            bail!(
                "address conflict: {} 0x{:08X}+{:X} and {} 0x{:08X}+{:X} overlap",
                a.kind.label(),
                a0,
                a1 - a0,
                b.kind.label(),
                b0,
                b1 - b0
            );
        }
    }
    Ok(())
}

/// Instantiate one planned device.
fn make(d: &DevCfg, ctx: &mut Ctx) -> Result<Option<Arc<Mutex<dyn Peripheral>>>> {
    let base = d.base;
    let irq = d.irq.unwrap_or(0);
    let dev: Arc<Mutex<dyn Peripheral>> = match d.kind {
        DevKind::SysCtrl => Arc::new(Mutex::new(SysCtrl::new(base))),
        DevKind::IrqController => ctx.irq_share.clone(),
        DevKind::EmuStrap => Arc::new(Mutex::new(EmuStrap::new(d.arg(0, 0)))),
        DevKind::DebugUart => Arc::new(Mutex::new(DebugUart::new(base))),
        DevKind::ChipId => Arc::new(Mutex::new(ChipId::new(base, d.arg(0, 0x20103), d.arg(1, 0x20103)))),
        DevKind::CoreMemPort => Arc::new(Mutex::new(CoreMemPort::new(base))),
        DevKind::Fsb => {
            let fsb = ctx.fsb(base);
            Arc::new(Mutex::new(FsbShare(fsb)))
        }
        DevKind::SpiMaster => {
            let bus = if d.has("at45") {
                ctx.spi1(0x0200_1000)
            } else {
                ctx.spim0(d.has("ksz"))
            };
            let mut m = Spi1Master::new(base, bus);
            if !d.has("at45") { m = m.with_boot_flash(ctx.spi1(0x0200_1000)); }
            Arc::new(Mutex::new(m))
        }
        DevKind::GpioBanks => {
            let spi = ctx.spi1(0x0200_1000);
            let spim0 = ctx.spim0(false);
            ctx.fsb(0x0200_1000).lock().unwrap().spim0 = Some(spim0.clone());
            let banks = gpio_bank::GpioBanks::new(spi)
                .with_spim0(spim0)
                .with_irq(ctx.gpio_irq.clone());
            Arc::new(Mutex::new(banks))
        }
        DevKind::GpioInputStatus => Arc::new(Mutex::new(GpioInputStatus::new(base))),
        DevKind::Scb => {
            let slaves: Vec<(u8, scb::ScbSlave)> = d
                .slaves
                .iter()
                .map(|s| (s.addr as u8, s.dev.into()))
                .collect();
            // The board's audible path may run through one or more of these
            // chips: give each of them a gain stage the memory controller can
            // feed with the PCM captured from the die serial port.
            let audio: Vec<(u8, crate::audio::AudioStage)> = ctx
                .audio_outputs
                .iter()
                .filter_map(|out| out.scb_device())
                .filter_map(|dev| {
                    d.slaves.iter().find(|s| s.dev == dev).map(|s| {
                        let stage = crate::audio::AudioStage::new((*ctx.audio).clone(), dev.label());
                        eprintln!(
                            "[HW] audio: 0x{:08X} slave 0x{:02X} ({}) is in the audible path",
                            base, s.addr, stage.name()
                        );
                        (s.addr as u8, stage)
                    })
                })
                .collect();
            let mut port = scb::Scb::with_devices(base, ctx.irq.clone(), irq, &slaves, &audio);
            // An I2C OLED draws into the panel controller that `lcd_panel`
            // mirrors (the SPI1 model owns it), so the UI shows it unchanged.
            for s in d.slaves.iter().filter(|s| s.dev == ScbDevice::Ssd1305) {
                let lcd = ctx.spi1(0x0200_1000).lock().unwrap().lcd.clone();
                port.attach_oled(s.addr as u8, lcd);
            }
            Arc::new(Mutex::new(port))
        }
        DevKind::Sdio => {
            let mut mmc = dw_mmc::DwMmc::new(base);
            mmc.irq = Some(ctx.irq.clone());
            mmc.irq_num = irq;
            if d.has("sd8782") {
                mmc.attach_sdio(sd8782::Sd8782::new());
            }
            Arc::new(Mutex::new(mmc))
        }
        DevKind::Spdif => Arc::new(Mutex::new(SpdifTx::new(base, ctx.irq.clone(), irq))),
        DevKind::UsbCi => Arc::new(Mutex::new(UsbCi::new(base).with_irq(ctx.irq.clone()))),
        DevKind::Fsfs => Arc::new(Mutex::new(FsfsController::new(base, ctx.flash.clone()))),
        DevKind::FunctionTable => Arc::new(Mutex::new(FunctionTable::new(base, d.arg(0, 0x400)))),
        DevKind::MeosThreadControl => Arc::new(Mutex::new(MeosThreadControl::new(base))),
        DevKind::SchedulerKick => Arc::new(Mutex::new(SchedulerKick::new(base))),
        DevKind::FrontPanel => Arc::new(Mutex::new(FrontPanelSerial::new(base))),
        DevKind::LcdPanel => {
            let spi = ctx.spi1(0x0200_1000);
            let lcd = spi.lock().unwrap().lcd.clone();
            {
                // `flags: [st7565]` fixes the ST7565 command set; an SSD130x /
                // SH1106 flag fixes the SSD one. Without a flag it is detected.
                let mut l = lcd.lock().unwrap();
                if d.has("st7565") { l.ssd = false; l.fixed = true; }
                if ["ssd1309", "ssd1305", "ssd1306", "sh1106", "ssd1322"].iter().any(|f| d.has(f)) { l.ssd = true; l.fixed = true; }
            }
            Arc::new(Mutex::new(st7565::LcdPanel(lcd)))
        }
        DevKind::TftPanel => {
            let spi = ctx.spi1(0x0200_1000);
            let tft = spi.lock().unwrap().tft.clone();
            {
                // `flags: [hx8347]` / `[st7789]` fix the controller; without a
                // flag the dialect is detected from the command stream.
                let mut t = tft.lock().unwrap();
                t.enabled = true;
                if d.has("st7789") { t.st7789 = true; t.fixed = true; }
                if d.has("hx8347") { t.st7789 = false; t.fixed = true; }
            }
            Arc::new(Mutex::new(crate::peripherals::tft_gpio::TftPanel(tft)))
        }
        DevKind::DisplayCtrl => Arc::new(Mutex::new(DisplayController::new(base))),
        DevKind::LcdController => Arc::new(Mutex::new(lcdc::LcdController::new(base))),
        DevKind::Adc => Arc::new(Mutex::new(AdcController::new(base))),
        DevKind::Fpmcu => Arc::new(Mutex::new(Fpmcu::new(base, ctx.irq.clone(), irq))),
        DevKind::Audser => Arc::new(Mutex::new(Audser::new(base, ctx.irq.clone(), irq, ctx.audio.clone()))),
        DevKind::FsbPort => {
            let name: &'static str = Box::leak(
                d.name.clone().unwrap_or_else(|| format!("FSB port 0x{:08X}", base)).into_boxed_str(),
            );
            Arc::new(Mutex::new(FsbPort::new(base, name, ctx.irq.clone(), irq)))
        }
        DevKind::McpHostPort => Arc::new(Mutex::new(McpHostPort::new(base))),
        DevKind::IrRemote => Arc::new(Mutex::new(IrRemote::new(base))),
        DevKind::IrqSelfTest => Arc::new(Mutex::new(IrqSelfTest::new())),
    };
    Ok(Some(dev))
}

/// Human summary of the plan (used by `--dump-hw`).
pub fn describe(cfg: &HwConfig) -> String {
    let mut text = String::new();
    text.push_str(&format!(
        "id      : {}\nproduct : {}\nsoc     : model {}, module {}\n",
        cfg.id,
        if cfg.product.is_empty() { "-" } else { &cfg.product },
        cfg.soc.model,
        if cfg.soc.module.is_empty() { "-" } else { &cfg.soc.module },
    ));
    let out: Vec<&str> = cfg.audio.outputs().iter().map(|o| o.label()).collect();
    text.push_str(&format!("audio   : {}\n", out.join(" -> ")));
    text.push_str(&format!(
        "boot    : {}\n",
        match cfg.boot.as_ref().and_then(|b| b.dfu_keys) {
            Some(k) => format!("DFU keys ch1 {} / ch2 {}", k.ch1, k.ch2),
            None => "no DFU key combination declared".to_string(),
        }
    ));
    match resolve_plan(cfg) {
        Ok(r) => {
            text.push_str("layers  :");
            for l in &r.layers {
                text.push_str(&format!(" {}{}", l.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(), if l == r.layers.last().unwrap() { "\n" } else { "," }));
            }
            if r.layers.is_empty() {
                text.push_str(" (none)\n");
            }
        }
        Err(e) => text.push_str(&format!("!! {}\n", e)),
    }
    let plan = plan_all(cfg).unwrap_or_else(|_| cfg.devices.clone());
    for d in &plan {
        text.push_str(&format!(
            "  {:08X} {:<24} {}{}{}\n",
            d.base,
            d.kind.label(),
            d.name.clone().unwrap_or_default(),
            if let Some(irq) = d.irq { format!(" irq {}", irq) } else { String::new() },
            if d.flags.is_empty() { String::new() } else { format!(" [{}]", d.flags.join(" ")) },
        ));
    }
    let declared = resolve_plan(cfg).map(|r| r.declared).unwrap_or_else(|_| cfg.declared.clone());
    if !declared.is_empty() {
        text.push_str("declared (no model yet):\n");
        for d in &declared {
            text.push_str(&format!("  - {}\n", d));
        }
    }
    text
}

/// Write a config back to YAML (used by `--autodetect-hw`).
pub fn save(cfg: &HwConfig, path: &Path) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let text = header(&name, &cfg.id) + &serde_yaml_ng::to_string(cfg)?;
    std::fs::write(path, text)?;
    Ok(())
}

fn header(file: &str, id: &str) -> String {
    format!(
        "# config/{} — hardware description for customisation {}\n\
         #\n\
         # Generated by `metaemu-cli run-flash-rom --autodetect-hw`; edit freely.\n\
         #\n\
         # soc.model  = die layer:   config/fs1230.yaml\n\
         # soc.module = module layer: config/<module>.yaml\n\
         #              W = Wi-Fi, E = Ethernet, B = DAB (implies FM), F = FM\n\
         #\n\
         # `devices` is only this product's delta. An entry whose `base` matches a\n\
         # layer device amends it (flags are unioned, slaves appended, irq/name\n\
         # overridden); a new base adds a device. Two different models on one\n\
         # window is a hard error. `declared` names silicon features without a\n\
         # model yet.\n\n",
        file, id
    )
}

/// Convenience: the address map of a config, for docs/tests.
pub fn map_of(cfg: &HwConfig) -> BTreeMap<u32, String> {
    let mut m = BTreeMap::new();
    for d in plan_all(cfg).unwrap_or_default() {
        m.insert(d.base, d.kind.label().to_string());
    }
    m
}
#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_from(yaml: &str) -> HwConfig {
        serde_yaml_ng::from_str(yaml).expect("config parses")
    }

    /// `audio.output` must accept one device name, a list (signal chain), and
    /// default to the bare serialiser when the product says nothing.
    #[test]
    fn audio_output_accepts_scalar_and_list() {
        let none = cfg_from("id: \"0000\"\nsoc: { model: fs1230 }\n");
        assert_eq!(none.audio.outputs(), vec![AudioOutput::Audser], "default: serialiser to the sink");

        let one = cfg_from("id: \"0000\"\nsoc: { model: fs1230 }\naudio: { output: pt2314 }\n");
        assert_eq!(one.audio.outputs(), vec![AudioOutput::Pt2314]);

        let chain = cfg_from("id: \"0000\"\nsoc: { model: fs1230 }\naudio: { output: [pt2314, sta333] }\n");
        assert_eq!(chain.audio.outputs(), vec![AudioOutput::Pt2314, AudioOutput::Sta333]);

        let off = cfg_from("id: \"0000\"\nsoc: { model: fs1230 }\naudio: { output: none }\n");
        assert_eq!(off.audio.outputs(), vec![AudioOutput::None]);
    }

    /// Every shipped product declares an audible path whose stages are backed
    /// by chips the board actually carries on a bus, and a DFU key ladder whose
    /// combo is explicit rather than implied by its id.
    #[test]
    fn shipped_products_describe_only_hardware_they_carry() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("config");
        let mut checked = 0;
        for entry in std::fs::read_dir(&dir).expect("config dir") {
            let path = entry.expect("entry").path();
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
            // Products are the 4-digit customisation ids; layers have names.
            if path.extension().and_then(|e| e.to_str()) != Some("yaml") || stem.len() != 4 {
                continue;
            }
            checked += 1;
            let cfg = load(&path).expect("product config loads");
            let plan = plan_all(&cfg).expect("device map resolves");
            for out in cfg.audio.outputs() {
                // Every audio processor in the path must be a chip the board
                // really carries on an SCB bus (`audser` needs no slave).
                if let Some(dev) = out.scb_device() {
                    let present = plan.iter().any(|d| {
                        d.kind == DevKind::Scb && d.slaves.iter().any(|s| s.dev == dev)
                    });
                    assert!(present, "{}: {} is in the audio path but not on any SCB bus", cfg.id, out.label());
                }
            }
            if let Some(keys) = cfg.boot.as_ref().and_then(|b| b.dfu_keys) {
                assert!(keys.ch1 != 0, "{}: boot.dfu_keys.ch1 must be a real voltage", cfg.id);
                assert!((219..=257).contains(&keys.ch2), "{}: boot.dfu_keys.ch2 outside the firmware window", cfg.id);
            }
        }
        assert!(checked >= 2, "expected the shipped product files in {}", dir.display());
    }
}
