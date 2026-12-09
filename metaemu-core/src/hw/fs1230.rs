//! FS1230 "Chorus 3" die — catalogue of the blocks the silicon has.
//!
//! This is silicon knowledge, not product knowledge, so it lives in Rust. It is
//! used by `--autodetect-hw` to emit a complete `devices:` list and by the
//! documentation; the emulator itself only ever instantiates what the product
//! file lists.

use super::{DevCfg, DevKind, ScbDevice};

/// Die name as written in `soc.model`.
pub const MODEL: &str = "fs1230";

/// Every block of the die: (name, kind, base, irq, flags, doc).
///
/// `irq` is the system interrupt line (logical IRQ + 4). Nothing here is
/// optional: a product file lists the ones it populates.
pub const BLOCKS: &[(&str, DevKind, u32, Option<u32>, &[&str], &str)] = &[
    ("sys_ctrl", DevKind::SysCtrl, 0x0200_0000, None, &[], "system control: strobe/scratch/pinmux"),
    ("fsb", DevKind::Fsb, 0x0200_1000, None, &[], "Frontier Silicon Bus + MDC DMA"),
    ("spi1", DevKind::SpiMaster, 0x0204_3300, None, &["at45"], "SPI1 master (AT45 dataflash)"),
    ("spim0", DevKind::SpiMaster, 0x0204_3500, None, &["ksz"], "SPIM0 master (KSZ8851SNL Ethernet)"),
    ("gpio_banks", DevKind::GpioBanks, 0x0205_0000, None, &[], "GPIO banks 0..7 (SPI CS, LCD D/C)"),
    ("irq", DevKind::IrqController, 0x0482_0000, None, &[], "interrupt controller / share"),
    ("chip_id", DevKind::ChipId, 0x0483_0000, None, &[], "chip id + revision"),
    ("core_mem", DevKind::CoreMemPort, 0x0483_0300, None, &[], "core-memory port (DDR/SRAM window)"),
    ("scb0", DevKind::Scb, 0x0204_5400, Some(9), &[], "SCB/I2C port 0"),
    ("scb1", DevKind::Scb, 0x0204_3000, Some(8), &[], "SCB/I2C port 1 (audio codecs)"),
    ("scb2", DevKind::Scb, 0x0204_3700, Some(18), &[], "SCB/I2C port 2"),
    ("sdio", DevKind::Sdio, 0x0206_2000, Some(38), &[], "SDIO/SD host (DesignWare MMC)"),
    ("spdif", DevKind::Spdif, 0x0205_0000, Some(55), &[], "S/PDIF transmitter (0x02050000 collides with GPIO)"),
    ("usb", DevKind::UsbCi, 0x0200_C000, None, &[], "ChipIdea USB OTG/host controller"),
    ("fsfs", DevKind::Fsfs, 0x0600_0000, None, &[], "flash filesystem window"),
    ("emu_strap", DevKind::EmuStrap, 0x03FF_F000, None, &[], "emulator boot straps (stand-in for the BOOT pins)"),
    ("debug_uart", DevKind::DebugUart, 0x0204_3100, None, &[], "debug UART (class-12 UART0, ROM log)"),
];

/// The blocks a bare die exposes, as complete [`DevCfg`] entries.
pub fn standard() -> Vec<DevCfg> {
    BLOCKS
        .iter()
        .map(|&(name, kind, base, irq, flags, _doc)| {
            let mut d = DevCfg::new(kind, base).named(name);
            d.flags = flags.iter().map(|s| s.to_string()).collect();
            d.irq = irq;
            if name == "chip_id" {
                d.args = vec![0x20103, 0x20103]; // Chorus 3 revision
            }
            d
        })
        .collect()
}

/// The die's I2C buses, for the docs / autodetect hints.
pub fn audio_buses() -> &'static [&'static str] {
    &["scb0", "scb1", "scb2"]
}

/// Default I2C slaves the SDK drivers talk to on the audio ports.
pub fn audio_slaves() -> &'static [(&'static str, u32, ScbDevice)] {
    &[
        ("scb1", 0x88, ScbDevice::Pt2314),
        ("scb1", 0x38, ScbDevice::Sta333),
        ("scb2", 0xB0, ScbDevice::Aw9523b),
    ]
}

/// Base address of a named block, for tooling and layer lookups.
pub fn base_of(name: &str) -> Option<u32> {
    BLOCKS.iter().find(|b| b.0 == name).map(|b| b.2)
}

/// Block name → kind, for tooling.
pub fn block(name: &str) -> Option<DevKind> {
    BLOCKS.iter().find(|b| b.0 == name).map(|b| b.1)
}

/// All block names, for the `--autodetect-hw` template.
pub fn block_names() -> Vec<&'static str> {
    BLOCKS.iter().map(|b| b.0).collect()
}