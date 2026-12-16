//! metaemu configuration — shared between CLI and UI

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MetaemuConfig {
    #[serde(default)]
    pub usb: UsbConfig,
    #[serde(default)]
    pub wifi: WifiConfig,
    #[serde(default)]
    pub eth: EthConfig,
    #[serde(default)]
    pub flash: FlashConfig,
    #[serde(default)]
    pub network: NetworkConfig,
    #[serde(default)]
    pub audio: AudioConfig,
    #[serde(default)]
    pub emu: EmuConfig,
}

impl Default for MetaemuConfig {
    fn default() -> Self {
        Self {
            usb: UsbConfig::default(),
            wifi: WifiConfig::default(),
            eth: EthConfig::default(),
            flash: FlashConfig::default(),
            network: NetworkConfig::default(),
            audio: AudioConfig::default(),
            emu: EmuConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct UsbConfig {
    #[serde(default = "default_true")]
    pub enable: bool,
    #[serde(default = "default_usb_dir")]
    pub dir: PathBuf,
}

fn default_true() -> bool { true }
fn default_usb_dir() -> PathBuf { PathBuf::from("usb") }

impl Default for UsbConfig {
    fn default() -> Self {
        Self { enable: true, dir: PathBuf::from("usb") }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WifiConfig {
    #[serde(default = "default_true")]
    pub enable: bool,
}

impl Default for WifiConfig {
    fn default() -> Self {
        Self { enable: true }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct EthConfig {
    #[serde(default)]
    pub enable: bool,
}

impl Default for EthConfig {
    fn default() -> Self {
        Self { enable: false }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FlashConfig {
    #[serde(default = "default_flash_dir")]
    pub dir: PathBuf,
}

fn default_flash_dir() -> PathBuf { PathBuf::from("flash") }

impl Default for FlashConfig {
    fn default() -> Self {
        Self { dir: PathBuf::from("flash") }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct NetworkConfig {
    #[serde(default)]
    pub forwards: Vec<String>,
    #[serde(default)]
    pub listen_addr: String,
    #[serde(default)]
    pub verbose: bool,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self { forwards: Vec::new(), listen_addr: String::new(), verbose: false }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AudioConfig {
    #[serde(default = "default_true")]
    pub enable: bool,
    #[serde(default = "default_sample_rate")]
    pub sample_rate: u32,
    #[serde(default = "default_channels")]
    pub channels: u16,
}

fn default_sample_rate() -> u32 { 48000 }
fn default_channels() -> u16 { 2 }

impl Default for AudioConfig {
    fn default() -> Self {
        Self { enable: true, sample_rate: 48000, channels: 2 }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct EmuConfig {
    #[serde(default)]
    pub max_instr: u64,
    #[serde(default)]
    pub step: bool,
    #[serde(default)]
    pub breakpoints: Vec<u32>,
    #[serde(default)]
    pub dump_regs: bool,
}

impl Default for EmuConfig {
    fn default() -> Self {
        Self { max_instr: 0, step: false, breakpoints: Vec::new(), dump_regs: false }
    }
}

impl MetaemuConfig {
    /// Load config from file, with fallback to defaults
    pub fn load(path: Option<&PathBuf>) -> anyhow::Result<Self> {
        if let Some(p) = path {
            if p.exists() {
                let content = std::fs::read_to_string(p)?;
                let mut config: MetaemuConfig = serde_yaml_ng::from_str(&content)?;
                config.apply_env_overrides();
                return Ok(config);
            }
        }
        // Try default locations
        let default_paths = [
            PathBuf::from("config/metaemu.yaml"),
            PathBuf::from("metaemu.yaml"),
            std::env::current_dir()?.join("metaemu.yaml"),
            std::env::current_exe()?.parent().unwrap_or(&PathBuf::from(".")).join("metaemu.yaml"),
        ];
        for p in &default_paths {
            if p.exists() {
                let content = std::fs::read_to_string(p)?;
                let mut config: MetaemuConfig = serde_yaml_ng::from_str(&content)?;
                config.apply_env_overrides();
                return Ok(config);
            }
        }
        Ok(Self::default())
    }

    /// Apply environment variable overrides (highest priority after CLI)
    fn apply_env_overrides(&mut self) {
        if let Ok(v) = std::env::var("METAEMU_USB_DIR") {
            self.usb.dir = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("METAEMU_USB_ENABLE") {
            self.usb.enable = v.parse().unwrap_or(true);
        }
        if let Ok(v) = std::env::var("METAEMU_WIFI_ENABLE") {
            self.wifi.enable = v.parse().unwrap_or(true);
        }
        if let Ok(v) = std::env::var("METAEMU_ETH_ENABLE") {
            self.eth.enable = v.parse().unwrap_or(false);
        }
        if let Ok(v) = std::env::var("METAEMU_FLASH_DIR") {
            self.flash.dir = PathBuf::from(v);
        }
    }

    /// Merge CLI arguments (highest priority)
    pub fn merge_cli(&mut self, cli: &CliArgs) {
        if let Some(ref v) = cli.usb_dir { self.usb.dir = v.clone(); }
        if let Some(v) = cli.usb_enable { self.usb.enable = v; }
        if let Some(v) = cli.wifi_enable { self.wifi.enable = v; }
        if let Some(v) = cli.eth_enable { self.eth.enable = v; }
        if let Some(ref v) = cli.flash_dir { self.flash.dir = v.clone(); }
        if let Some(ref v) = cli.network_forwards { self.network.forwards = v.clone(); }
        if let Some(ref v) = cli.network_listen_addr { self.network.listen_addr = v.clone(); }
        if let Some(v) = cli.network_verbose { self.network.verbose = v; }
        if let Some(v) = cli.audio_enable { self.audio.enable = v; }
        if let Some(v) = cli.audio_sample_rate { self.audio.sample_rate = v; }
        if let Some(v) = cli.audio_channels { self.audio.channels = v; }
        if let Some(v) = cli.max_instr { self.emu.max_instr = v; }
        if let Some(v) = cli.step { self.emu.step = v; }
        if let Some(ref v) = cli.breakpoints { self.emu.breakpoints = v.clone(); }
        if let Some(v) = cli.dump_regs { self.emu.dump_regs = v; }
    }
}

/// CLI arguments that can override config (subset of all CLI flags)
#[derive(Debug, Default)]
pub struct CliArgs {
    pub usb_dir: Option<PathBuf>,
    pub usb_enable: Option<bool>,
    pub wifi_enable: Option<bool>,
    pub eth_enable: Option<bool>,
    pub flash_dir: Option<PathBuf>,
    pub network_forwards: Option<Vec<String>>,
    pub network_listen_addr: Option<String>,
    pub network_verbose: Option<bool>,
    pub audio_enable: Option<bool>,
    pub audio_sample_rate: Option<u32>,
    pub audio_channels: Option<u16>,
    pub max_instr: Option<u64>,
    pub step: Option<bool>,
    pub breakpoints: Option<Vec<u32>>,
    pub dump_regs: Option<bool>,
}
