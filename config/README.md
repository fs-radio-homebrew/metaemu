# `config/` — the machine as data

The emulated hardware is not wired in Rust. It is described in three layers of
YAML files, and the emulator merges them at boot:

```
config/fs1230.yaml            the die: META122 + on-chip blocks (silicon fact)
config/fs2026-5.yaml          the module assembly: die + AT45 dataflash (silicon fact)
config/fs2026-5-<letters>.yaml  one SKU: W / E / B / F feature letters (`uses:` composes)
config/<nnnn>.yaml            one product: only its own delta (board + OEM wiring)
```

A product file says which die and which module it is built from:

```yaml
id: "0286"
product: "TechniSat DigitRadio 580"
soc:
  model: fs1230
  module: fs2026-5-WEB
devices: [...]
declared: [...]
```

At boot the emulator loads `config/fs1230.yaml`, then the module chain
(`fs2026-5-WEB.yaml` → `fs2026-5-W.yaml` + `fs2026-5-E.yaml` → `fs2026-5.yaml`),
then the product's own `devices`. `--dump-hw` prints the resolved chain:

```
id      : 0286
product : TechniSat DigitRadio 580
soc     : model fs1230, module fs2026-5-WEB
layers  : fs1230, fs2026-5, fs2026-5-W, fs2026-5-E, fs2026-5-WEB
```

## Merge rule: by address

Every device entry claims an MMIO window with `kind` + `base`. Layers are merged
**by `base`**:

- a **new** base adds a device;
- the **same base with the same kind** amends the existing entry — `flags` are
  unioned, `slaves` appended (by address), `irq`/`name`/`args` overridden when
  the layer sets them;
- the **same base with a different kind** is a hard error: the address lookup can
  only answer with one model.

That is what lets the module say "the SDIO host carries a 88W8782" without
repeating the host, and lets a product say "SCB1 has a PT2314 and a STA333".

Nothing is inherited implicitly and nothing is expressed by exclusion: each file
lists what it owns. The only way a device is absent is that nobody listed it —
and the files spell that out in comments and in `declared`.

## `kind` → window

| kind | model | window |
|---|---|---|
| `sys_ctrl` | system control (strobe/scratch/pinmux) | `0x100` |
| `fsb` | FSB engine + MDC DMA | `0x1000` |
| `spi_master` | SPI master (`flags: [at45]` = AT45 dataflash, `[ksz]` = KSZ8851SNL) | `0x100` |
| `gpio_banks` | 8 GPIO banks, SPI chip selects + LCD D/C | `0x8000` |
| `gpio_input_status` | GPIO input status mirror | `0x1000` |
| `irq_controller` | interrupt controller + share | `0x10000` |
| `chip_id` | chip id/revision (`args: [id, rev]`) | `0x300` |
| `core_mem_port` | core-memory port | `0x100` |
| `scb` | SCB/I2C port (`slaves: [{addr, dev}]`) | `0x100` |
| `sdio` | SDIO/MMC host (`flags: [sd8782]`) | `0x100` |
| `spdif` | S/PDIF transmitter | `0x100` |
| `usb_ci` | ChipIdea USB OTG/host | `0x1000` |
| `fsfs` | flash filesystem window | `0x1000` |
| `emu_strap` | boot straps (stand-in for the BOOT pins) | `0x4` |
| `debug_uart` | ROM/debug UART | `0x8` |
| `front_panel` | front-panel serial engine (3 lanes) | `0x10000` |
| `lcd_panel` | bit-bang/SPI LCD mirror | `0x1000` |
| `display_ctrl` | display controller | `0x100` |
| `adc` | ADC/aux inputs + FS1230 audio clock/PLL | `0x1000` |
| `audser` | serial audio port (class 38, PCM out) | `0x1000` |
| `fpmcu` | front MCU UART (CD mechanism) | `0x100` |
| `fsb_port` | one FSB port | `0x100` |
| `function_table` / `meos_thread_control` / `scheduler_kick` | MEOS hooks | `0x100` |

I2C slaves (`slaves[].dev`): `pt2314`, `sta333`, `aw9523b`.

The **deeper base wins** the lookup, so a small window may legitimately live
inside a bigger one (the ADC at `0x02047000` sits inside the front-panel window
`0x02040000+0x10000`). Two devices on the *same* base are always rejected.

## Modules and their feature letters

`soc.module` is `fs2026-5-<letters>`, exactly the SDK's
`sdk/config/variant-FS2026-5-*.mk`:

| module | features | file |
|---|---|---|
| `fs2026-5-W` | Wi-Fi | `fs2026-5-W.yaml` |
| `fs2026-5-E` | Ethernet | `fs2026-5-E.yaml` |
| `fs2026-5-WB` | Wi-Fi + DAB + FM | `fs2026-5-WB.yaml` |
| `fs2026-5-WF` | Wi-Fi + FM | `fs2026-5-WF.yaml` |
| `fs2026-5-WE` | Wi-Fi + Ethernet | `fs2026-5-WE.yaml` |
| `fs2026-5-WEB` | Wi-Fi + Ethernet + DAB + FM | `fs2026-5-WEB.yaml` |
| `fs2026-5-WEF` | Wi-Fi + Ethernet + FM | `fs2026-5-WEF.yaml` |

`W` = Wi-Fi (`CONFIG_WIFI`), `E` = Ethernet (`CONFIG_ETHERNET`), `B` = DAB
(`CONFIG_DAB`, always with FM), `F` = FM (`CONFIG_FM`). `B` implies `F`, so the
letter is only used alone for FM-only modules.

The letters are checked against the merged map: `W` needs an `sdio` device with
the `sd8782` flag, `E` needs an `spi_master` with `ksz`. A module outside the
seven shipping variants is accepted but reported — `--autodetect-hw` can land
there.

Ethernet is about the **chip**, not about the SDK net layer: `saveEthConfig` and
`eth0` ship in every build, `KSZ8851SNL` only when the part is wired. That is why
`hwdetect` reports `ETHERNET` for the Roberts iStream2 while `ETH_KSZ8851` does
not, and why 0037 is `fs2026-5-WB`.

## `declared`: silicon without a model

`declared` is a free-form list of hardware the product has that the emulator does
not model yet (tuners, Bluetooth stack, audio DSP). It keeps the file an honest
inventory instead of silently dropping hardware. `--dump-hw` prints it.

## `audio`: what feeds the host sink

`audio.output` names the devices between the die's serial-audio PCM and the
speaker, **in signal order**. It decides what the emulator wires to the host
sound card (SDL) and is the only place a product states its audible path:

```yaml
audio:
  output: [pt2314, sta333]     # PCM -> PT2314 -> STA333 -> speaker
```

| value | meaning |
|---|---|
| `audser` (default) | nothing modelled in between; the serialiser drives the sink |
| `pt2314` | through the PT2314 model: its volume/attenuation/gain registers act on the host audio |
| `sta333` | through the STA333 DDX amplifier model (no documented volume yet: unity gain) |
| `none` | no modelled audio path, captured PCM is discarded |

A list chains the stages in order (`crate::audio::AudioPath::Stages`); the same
stage object is shared by the I2C chip model and the memory controller, so the
firmware's volume control changes what is played. `--dump-hw` shows the chain as
`audio   : pt2314 -> sta333`.

## Products

| id | product | module | board | audio |
|---|---|---|---|---|
| `0037` | Roberts iStream2 | `fs2026-5-WB` | LCD `0x03FFE000`, ADC, I2C codecs | `audser` (I2S out) |
| `0286` | TechniSat DigitRadio 580 | `fs2026-5-WEB` | NE8251 OLED `0x02040000`, ADC, FPM CU, 2 FSB ports, I2C codecs | `pt2314 -> sta333` |

Address decisions that are still open (kept here instead of hidden in code):

| base | candidates | current decision |
|---|---|---|
| `0x02050000` | `gpio_banks` / `spdif` | GPIO banks; `spdif` stays declared until there is MMIO evidence |
| `0x02062000` | `sdio` / `display_ctrl` | SDIO (module `W` always has it); the 0286 panel is driven through `0x02041200` |
| `0x04000000` | `core_mem` RAM / `function_table` | RAM |

## Tools

```sh
# what the emulator will build, and from which files
metaemu-cli run-flash-rom --flash flash.bin --dump-hw

# heuristic suggestion from the firmware, written to config/<id>_autodetect.yaml
# (config/<id>.yaml is never touched — you decide whether to adopt it)
metaemu-cli run-flash-rom --flash flash.bin --autodetect-hw

# try a hardware file without adopting it
metaemu-cli run-flash-rom --flash flash.bin --hw config/0286_autodetect.yaml

# ditto by environment
METAEMU_HW_CONFIG=config/0286_autodetect.yaml metaemu-cli ...
METAEMU_HW_CONFIG=none metaemu-cli ...        # legacy hardcoded profile
METAEMU_HW_DIR=/path/to/emulator metaemu-cli ...
```

Layer files are searched next to the product file, then `METAEMU_HW_DIR`, the
cwd, `..`, the crate root and the executable's directory, in `config/`.