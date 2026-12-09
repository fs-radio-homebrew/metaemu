//! Data-driven hardware description (`config/<id>.yaml`).
//!
//! Instead of a Rust function per core, a product is described by a YAML file
//! that names the two Frontier Silicon parts (`soc.chorus` = FS1230 "Chorus 3"
//! die, `soc.venice65` = FS2026-5 companion) and the OEM board devices. The
//! SoC modules own the *standard* block set of the silicon; the product file
//! only says which blocks are populated, where, and what the OEM added.
//!
//! Address ownership is explicit: every device in the final plan claims a
//! window, and overlapping windows are a hard error unless one window is
//! nested inside another (region lookup picks the deepest base, so the ADC at
//! 0x02047000 legitimately lives inside the 0x10000-byte front-panel window).

pub mod autodetect;
pub mod board;
pub mod chorus;
pub mod venice65;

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
    #[serde(default)]
    pub product: String,
    #[serde(default)]
    pub soc: Soc,
    #[serde(default)]
    pub board: board::Board,
    /// Extra devices, appended after SoC + board plans.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<DevCfg>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Soc {
    /// FS1230 "Chorus 3" die (META122 core + its on-chip blocks).
    #[serde(default)]
    pub chorus: Option<chorus::Chorus>,
    /// FS2026-5 product variants (tuners, USB, WiFi, Ethernet, Bluetooth).
    #[serde(default)]
    pub venice65: Option<venice65::Venice65>,
}

/// Serialize a 32-bit address as `0x%08X`, and accept ints or hex strings.
pub(crate) mod hex32 {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &u32, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("0x{:08X}", v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Num(u32),
            Str(String),
        }
        match Repr::deserialize(d)? {
            Repr::Num(n) => Ok(n),
            Repr::Str(s) => {
                let t = s.trim().trim_start_matches("0x").trim_start_matches("0X");
                u32::from_str_radix(t, 16).map_err(serde::de::Error::custom)
            }
        }
    }
}

/// Same, but formatted as an 8-bit value (`0x88` for an I2C address).
pub(crate) mod hex8 {
    use serde::{Deserialize, Deserializer, Serializer};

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
    /// Display name override (used by FSB ports, which take it as `&'static str`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Positional numeric arguments, meaning per `kind`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<u32>,
    /// String options, meaning per `kind` (e.g. `at45`, `sd8782`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<String>,
    /// I2C slaves on an SCB port (board layer).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slaves: Vec<SlaveCfg>,
}

/// One I2C device behind an SCB port. Which devices exist is an OEM choice,
/// not a property of the die.
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScbDevice {
    Pt2314,
    Sta333,
    Aw9523b,
}

impl From<ScbDevice> for scb::ScbSlave {
    fn from(d: ScbDevice) -> Self {
        match d {
            ScbDevice::Pt2314 => scb::ScbSlave::Pt2314,
            ScbDevice::Sta333 => scb::ScbSlave::Sta333,
            ScbDevice::Aw9523b => scb::ScbSlave::Aw9523b,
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
    // --- OEM board ---
    FrontPanel,
    LcdPanel,
    DisplayCtrl,
    Adc,
    Fpmcu,
    FsbPort,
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
            DevKind::DisplayCtrl => "display controller",
            DevKind::Adc => "ADC/aux inputs",
            DevKind::Fpmcu => "front MCU UART",
            DevKind::FsbPort => "FSB port",
            DevKind::IrqSelfTest => "IRQ self test",
        }
    }
}

pub fn load(path: &Path) -> Result<HwConfig> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| anyhow!("cannot read hardware config {}: {}", path.display(), e))?;
    let cfg: HwConfig = serde_yaml_ng::from_str(&text)
        .map_err(|e| anyhow!("{}: {}", path.display(), e))?;
    Ok(cfg)
}

/// `config/<id>.yaml` next to the `metaemu/` workspace root.
pub fn config_path(dir: &Path, id: &str) -> PathBuf {
    dir.join("config").join(format!("{}.yaml", id))
}

/// Look for the hardware config of customisation `core_id`.
///
/// Search order:
/// 1. `METAEMU_HW_CONFIG=<path>` (set it to `none` to force the legacy profile)
/// 2. `config/<id>.yaml` under `METAEMU_HW_DIR`, the cwd, `..`, the crate root
///    and the directory of the running executable
///
/// Returns `None` when nothing is found, so the caller can fall back to the
/// hardcoded per-core profile.
pub fn resolve(core_id: u32) -> Option<(PathBuf, HwConfig)> {
    let id = format!("{:04}", core_id);
    if let Some(v) = std::env::var_os("METAEMU_HW_CONFIG") {
        let v = v.to_string_lossy().to_string();
        if v.eq_ignore_ascii_case("none") || v.eq_ignore_ascii_case("legacy") {
            return None;
        }
        let p = PathBuf::from(&v);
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
        let p = config_path(&d, &id);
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
}

impl Ctx {
    pub fn new(flash: Vec<u8>, usb_dir: Option<PathBuf>) -> Self {
        let irq = Arc::new(Mutex::new(SystemIrqController::new()));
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

    /// SPI0 bus: KSZ8851SNL Ethernet controller with its interrupt wired to a
    /// GPIO line (the 0286 driver polls +0x28 and takes the IRQ on GPIO).
    pub fn spim0(&mut self) -> Arc<Mutex<Spi1Bus>> {
        self.spim0
            .get_or_insert_with(|| {
                let mut b = Spi1Bus::new();
                b.irq = Some(self.irq.clone());
                b.irq_num = SPIM0_IRQ;
                let mut k = ksz8851::Ksz8851::new();
                k.int_line = Some(self.gpio_irq.clone());
                b.ksz = Some(k);
                Arc::new(Mutex::new(b))
            })
            .clone()
    }
}

// ---------------------------------------------------------------------------
// Plan + build
// ---------------------------------------------------------------------------

/// A built machine: peripherals plus the handles the CPU needs.
pub struct Hardware {
    pub peripherals: Vec<Arc<Mutex<dyn Peripheral>>>,
    pub irq: Arc<Mutex<SystemIrqController>>,
    pub fsb: Option<Arc<Mutex<FsbEngine>>>,
    /// True when the USB host stick was attached here (so the caller does not
    /// attach a second one).
    pub usb_attached: bool,
}

/// Compose the full device plan: die blocks + companion flags + board + extras.
pub fn plan_all(cfg: &HwConfig) -> Result<Vec<DevCfg>> {
    let mut plan = Vec::new();
    if let Some(c) = &cfg.soc.chorus {
        plan.extend(chorus::plan(c));
    }
    if let Some(v) = &cfg.soc.venice65 {
        venice65::apply(v, &mut plan);
        plan.extend(v.add.iter().cloned());
    }
    plan.extend(board::plan(&cfg.board));
    board::apply_audio(&cfg.board, &mut plan).map_err(|e| anyhow!("board audio: {}", e))?;
    plan.extend(cfg.devices.iter().cloned());
    Ok(plan)
}

/// Build the device set described by `cfg`.
pub fn build(cfg: &HwConfig, flash: Vec<u8>, usb_dir: Option<PathBuf>) -> Result<Hardware> {
    let mut ctx = Ctx::new(flash, usb_dir);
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

    eprintln!(
        "[HW] {} ({}): {} devices [chorus={} venice65={}]",
        cfg.id,
        if cfg.product.is_empty() { "product" } else { cfg.product.as_str() },
        peripherals.len(),
        cfg.soc.chorus.as_ref().map(|c| c.variant.as_str()).unwrap_or("-"),
        cfg.soc.venice65.as_ref().map(|v| v.variant.as_str()).unwrap_or("-"),
    );
    Ok(Hardware { peripherals, irq: ctx.irq.clone(), fsb: ctx.fsb, usb_attached })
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
        DevKind::Fsb | DevKind::Fsfs | DevKind::LcdPanel => 0x1000,
        DevKind::DebugUart => 0x8,
        DevKind::EmuStrap => 0x4,
        _ => 0x100,
    }
}

/// Reject address maps where two devices claim overlapping windows, except when
/// one window is fully nested inside the other (the deeper base wins the lookup,
/// e.g. the ADC window inside the front-panel window).
fn check_conflicts(plan: &[DevCfg]) -> Result<()> {
    for (i, a) in plan.iter().enumerate() {
        let (a0, a1) = (a.base, a.base + window(a.kind));
        for b in &plan[i + 1..] {
            let (b0, b1) = (b.base, b.base + window(b.kind));
            if a0 >= b1 || b0 >= a1 {
                continue;
            }
            let nested = (a0 <= b0 && b1 <= a1) || (b0 <= a0 && a1 <= b1);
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
            let bus = if d.has("at45") { ctx.spi1(0x0200_1000) } else { ctx.spim0() };
            Arc::new(Mutex::new(Spi1Master::new(base, bus)))
        }
        DevKind::GpioBanks => {
            let spi = ctx.spi1(0x0200_1000);
            let spim0 = ctx.spim0();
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
            Arc::new(Mutex::new(scb::Scb::with_devices(base, ctx.irq.clone(), irq, &slaves)))
        }
        DevKind::Sdio => {
            let mut mmc = dw_mmc::Blk02062::new(base);
            mmc.irq = Some(ctx.irq.clone());
            mmc.irq_num = irq;
            if d.has("sd8782") {
                mmc.attach_sdio(sd8782::Sd8782::new());
            }
            Arc::new(Mutex::new(mmc))
        }
        DevKind::Spdif => Arc::new(Mutex::new(SpdifTx::new(base, ctx.irq.clone(), irq))),
        DevKind::UsbCi => {
            let ci = UsbCi::new(base).with_irq(ctx.irq.clone());
            Arc::new(Mutex::new(ci))
        }
        DevKind::Fsfs => Arc::new(Mutex::new(FsfsController::new(base, ctx.flash.clone()))),
        DevKind::FunctionTable => Arc::new(Mutex::new(FunctionTable::new(base, d.arg(0, 0x400)))),
        DevKind::MeosThreadControl => Arc::new(Mutex::new(MeosThreadControl::new(base))),
        DevKind::SchedulerKick => Arc::new(Mutex::new(SchedulerKick::new(base))),
        DevKind::FrontPanel => Arc::new(Mutex::new(FrontPanelSerial::new(base))),
        DevKind::LcdPanel => {
            let spi = ctx.spi1(0x0200_1000);
            let lcd = spi.lock().unwrap().lcd.clone();
            Arc::new(Mutex::new(st7565::LcdPanel(lcd)))
        }
        DevKind::DisplayCtrl => Arc::new(Mutex::new(DisplayController::new(base))),
        DevKind::Adc => Arc::new(Mutex::new(AdcController::new(base))),
        DevKind::Fpmcu => Arc::new(Mutex::new(Fpmcu::new(base, ctx.irq.clone(), irq))),
        DevKind::FsbPort => {
            let name: &'static str = Box::leak(
                d.name.clone().unwrap_or_else(|| format!("FSB port 0x{:08X}", base)).into_boxed_str(),
            );
            Arc::new(Mutex::new(FsbPort::new(base, name, ctx.irq.clone(), irq)))
        }
        DevKind::IrqSelfTest => Arc::new(Mutex::new(IrqSelfTest::new())),
    };
    Ok(Some(dev))
}

/// Human summary of the plan (used by `--dump-hw`).
pub fn describe(cfg: &HwConfig) -> String {
    let mut out = String::new();
    out.push_str(&format!("id      : {}\nproduct : {}\n", cfg.id, cfg.product));
    if let Some(c) = &cfg.soc.chorus {
        out.push_str(&format!("chorus  : {}\n", c.variant));
    }
    if let Some(v) = &cfg.soc.venice65 {
        out.push_str(&format!("venice65: {}\n", v.variant));
    }
    let plan = plan_all(cfg).unwrap_or_default();
    for d in plan {
        out.push_str(&format!(
            "  {:08X} {:<24} {}{}\n",
            d.base,
            d.kind.label(),
            d.name.clone().unwrap_or_default(),
            if let Some(irq) = d.irq { format!(" irq {}", irq) } else { String::new() }
        ));
    }
    out
}

/// Map a device name to the kind used in YAML (`--autodetect-hw` output).
pub const KNOWN_KINDS: &[(&str, DevKind)] = &[
    ("sys_ctl", DevKind::SysCtrl),
    ("irq_controller", DevKind::IrqController),
    ("emu_strap", DevKind::EmuStrap),
    ("debug_uart", DevKind::DebugUart),
    ("chip_id", DevKind::ChipId),
    ("core_mem_port", DevKind::CoreMemPort),
    ("fsb", DevKind::Fsb),
    ("spi_master", DevKind::SpiMaster),
    ("gpio_banks", DevKind::GpioBanks),
    ("gpio_input_status", DevKind::GpioInputStatus),
    ("scb", DevKind::Scb),
    ("sdio", DevKind::Sdio),
    ("spdif", DevKind::Spdif),
    ("usb_ci", DevKind::UsbCi),
    ("fsfs", DevKind::Fsfs),
    ("function_table", DevKind::FunctionTable),
    ("meos_thread_control", DevKind::MeosThreadControl),
    ("scheduler_kick", DevKind::SchedulerKick),
    ("front_panel", DevKind::FrontPanel),
    ("lcd_panel", DevKind::LcdPanel),
    ("display_ctrl", DevKind::DisplayCtrl),
    ("adc", DevKind::Adc),
    ("fpmcu", DevKind::Fpmcu),
    ("fsb_port", DevKind::FsbPort),
    ("irq_self_test", DevKind::IrqSelfTest),
];

/// Write a config back to YAML (used by `--autodetect-hw`).
pub fn save(cfg: &HwConfig, path: &Path) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = header(&cfg.id) + &serde_yaml_ng::to_string(cfg)?;
    std::fs::write(path, text)?;
    Ok(())
}

fn header(id: &str) -> String {
    format!(
        "# config/{}.yaml — hardware description for customisation {}\n\
         #\n\
         # Generated by `metaemu-cli run-flash-rom --autodetect-hw`; edit freely.\n\
         # soc.chorus   = FS1230 \"Chorus 3\" die (META122 + on-chip blocks)\n\
         # soc.venice65 = FS2026-5 companion (tuners, USB, WiFi, Ethernet, BT)\n\
         # board.*      = OEM layer (display transport, keys, audio, CD MCU)\n\
         #\n\
         # Every device claims an MMIO window; two devices at the same base is a\n\
         # hard error. A window nested inside another is allowed (the deeper base\n\
         # wins the lookup, e.g. the ADC inside the front-panel window).\n\n",
        id, id
    )
}

// Re-export the block tables so the configs and the CLI can enumerate them.
pub use chorus::STANDARD as CHORUS_BLOCKS;
pub use venice65::STANDARD as VENICE65_BLOCKS;

/// Convenience: the address map of a config, for docs/tests.
pub fn map_of(cfg: &HwConfig) -> BTreeMap<u32, String> {
    let mut m = BTreeMap::new();
    let plan = plan_all(cfg).unwrap_or_default();
    for d in plan {
        m.insert(d.base, d.kind.label().to_string());
    }
    m
}