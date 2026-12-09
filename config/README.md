# `config/<id>.yaml` — hardware description per firmware customisation

The emulator no longer hardcodes "the 0037 machine" and "the 0286 machine" in
Rust. A product is a data file: which Frontier Silicon parts it uses, which of
their blocks are populated and where, and what the OEM put around them.

```
config/
  0037.yaml   Roberts iStream2    (LCD, no WiFi/Ethernet/S-PDIF)
  0286.yaml   TechniSat 580       (OLED 3-lane, CD MCU, WiFi+Ethernet)
```

`metaemu-cli run-flash-rom` picks `config/<id>.yaml` automatically, where `<id>`
is the customisation read from the flash name field (`FS2026-0500-<id>_` at
`0x10800`). Override with:

| flag / env | effect |
|---|---|
| `--hw FILE` | use this YAML |
| `METAEMU_HW_CONFIG=FILE` | same, for the UI and the examples |
| `METAEMU_HW_CONFIG=none` | force the legacy hardcoded profile |
| `--autodetect-hw` | derive `config/<id>.yaml` from the firmware signatures, save it, boot with it |
| `--dump-hw` | print the resulting MMIO map and exit |
| `METAEMU_HW_DIR=DIR` | look for `config/<id>.yaml` under `DIR` |

## Layout

```yaml
id: "0286"
product: "TechniSat DigitRadio 580"

soc:
  chorus:               # FS1230 "Chorus 3" die — the standard block set
    variant: fs1230
    omit: [spdif, fsfs] # die blocks this product does not populate
    base:               # optional address overrides per block name
      scb1: 0x02043000
    irq:                # optional interrupt overrides (logical IRQ + 4)
      sdio: 38
    add:                # extra windows on the die side
      - { kind: fsb_port, base: 0x02017000, irq: 37, name: "FSB port 20" }

  venice65:             # FS2026-5 companion — mostly *attached* devices
    variant: fs2026-5/0500
    omit: []            # ethernet / wifi / usb_host / dabfm / bluetooth / spdif
    usb_host: true

board:                  # OEM layer
  display: { kind: front_panel, base: 0x02040000, name: "NE8251 OLED 128x64" }
  keys:    { kind: adc,         base: 0x02047000 }
  cd_mcu:  { kind: fpmcu,       base: 0x02043100, irq: 17 }
  audio:                          # I2C devices on the die's SCB ports
    - { bus: scb1, addr: 0x88, dev: pt2314 }
    - { bus: scb1, addr: 0x38, dev: sta333 }
    - { bus: scb2, addr: 0xB0, dev: aw9523b }
  add: []
```

Lower-level devices can also be listed explicitly under `devices:`; they are
appended after the SoC and board plans.

## Standard FS1230 blocks (chorus)

`sys_ctrl` `0x02000000`, `fsb` `0x02001000`, `spi1` `0x02043300`,
`spim0` `0x02043500`, `gpio_banks` `0x02050000`, `irq` `0x04820000`,
`chip_id` `0x04830000`, `core_mem` `0x04830300`, `scb0` `0x02045400`,
`scb1` `0x02043000`, `scb2` `0x02043700`, `sdio` `0x02062000`,
`spdif` `0x02050000`, `usb` `0x0200C000`, `fsfs` `0x06000000`,
`emu_strap` `0x03FFF000`, `debug_uart` `0x000003F8`.

## `kind` values

| kind | model | window |
|---|---|---|
| `sys_ctrl` | system control (strobe/scratch/pinmux) | `0x100` |
| `irq_controller` | interrupt controller / share | `0x10000` |
| `emu_strap` | emulator boot straps (stand-in for BOOT pins) | `0x4` |
| `debug_uart` | 16550 console | `0x8` |
| `chip_id` | chip id + revision | `0x300` |
| `core_mem_port` | core-memory port | `0x100` |
| `fsb` | Frontier Silicon Bus + MDC DMA | `0x1000` |
| `spi_master` | SPI master (`flags: [at45]` → SPI1 bus, else SPIM0) | `0x100` |
| `gpio_banks` | GPIO 0..7 (SPI CS, LCD D/C) | `0x8000` |
| `gpio_input_status` | GPIO input status window | `0x1000` |
| `scb` | SCB/I2C port (`slaves:` from `board.audio`) | `0x100` |
| `sdio` | DesignWare MMC/SD host (`flags: [sd8782]`) | `0x100` |
| `spdif` | S/PDIF transmitter | `0x100` |
| `usb_ci` | ChipIdea USB OTG/host | `0x1000` |
| `fsfs` | flash filesystem window | `0x1000` |
| `function_table` | MEOS function table (`args: [size]`) | — |
| `meos_thread_control` | MEOS thread control | `0x100` |
| `scheduler_kick` | scheduler kick register | `0x100` |
| `front_panel` | 3-lane front-panel serial engine | `0x10000` |
| `lcd_panel` | bit-bang/SPI LCD mirror (`st7565`) | `0x1000` |
| `display_ctrl` | NE8251-style controller window | `0x1000` |
| `adc` | key ladders + FS1230 audio clock/PLL | `0x1000` |
| `fpmcu` | front MCU / CD mechanism UART | `0x100` |
| `fsb_port` | FSB class-20/43 port | `0x100` |

## Address conflicts

Every device claims a window (`hw::window`). Two devices at the same base is a
hard error, and so is a *partial* overlap; a window fully nested inside another
is allowed because the region lookup picks the deepest base — that is how the
ADC (`0x02047000`) lives inside the 0286 front-panel window (`0x02040000`).

Three clashes are still unresolved because the firmware evidence is
contradictory; each config documents the decision next to the entry:

| base | 0037 | 0286 | current decision |
|---|---|---|---|
| `0x02050000` | `gpio_banks` (SPI CS) | `spdif` | GPIO wins; `spdif` omitted on both |
| `0x02062000` | `sdio` | `display_ctrl` (NE8251) | SDIO wins; the 0286 display runs on `front_panel` |
| `0x04000000` | coremem RAM bank | MEOS `function_table` | RAM bank wins; table not mapped |

`--autodetect-hw` applies the same rule mechanically: it keeps the earlier
device, drops the later one and reports what it skipped (die blocks go into
`omit`), so the generated file always builds and boots.