# imageA (USB DFU) full-LLE boot — stato e note

Comando: `METAEMU_BOOT_IMAGE=A metaemu-cli run-flash -f "Roberts istream2 at45db 528 22nov24.BIN"`
Profilo periferiche: `ImageA` (default, vedi `PeripheralProfile`).

## Catena verificata
ROM clean-room (`0x80005000`) → chain AT45 → stage2 (`0xE0000000`) → dispatch su
boot flags (`EmuStrap` `0x03FFF000`, `D0Ar2=0x00100000`) → copia imageA → `_reset_vector`
→ crt0 → `cache_mmu_init` → `main` → clock/PLL → MeOS (`krn_reset`, `krn_start_os`,
timer task) → `irq_board_init` → `board_usb_irq_setup` → `spim_init` →
`gpio_irq_init` → `dataflash_open` → `at45_read_id` → `spim_read_dma` →
`dma_chan_start` (list mode) → **attesa del completamento DMA (blocco attuale)**.

## ROM API
- Veneer: `MOVT D0FrT,#0x8001 ; JUMP D0FrT,#off` → esegue la word in SRAM `0x80010000+off`.
- imageA (`cache_mmu_init` @`0xe00010f0`) riempie gli slot `0..0x314` via porta
  core-memory (`0x04830300`, bank `0x11`) con `0xA0F8FFE0` = `B .-0xE004`
  ⇒ slot `off` → ROM **`0x80001FFC+off`**. La ROM clean-room ha lì una tabella di `B`.
- Implementati: memset `0x0a8`, strlen `0x12c`, memcpy `0x16c`, vsnprintf `0x184`
  (va_list a pre-decremento), crc16 `0x1b8`, divsi3 `0x270`, udivsi3 `0x274`,
  modsi3 `0x278`, umodsi3 `0x27c`, `__TBICtxRestore` `0x284`, `__TBICtxSave` `0x288`
  (Linux `tbictx.S`), gpio_pin_mode `0x300` / gpio_pin_write `0x314` (**stub**).
- Test: `cargo run --release -p metaemu-core --example romtest -- <flash>`.

## Correzioni emulatore emerse
- AT45: indirizzamento `page<<10|byte` anche per la chain (la mappatura lineare era sbagliata).
- ALU: destinazione sempre bits[23:19] (fix errato di `20e0c39` per AND).
- Timer: `TXTIMERI` è un contatore up; trigger su transizione negativo→≥0.
- `idle_skip`: solo thread realmente in attesa su TXSTAT/TXSTATI (niente euristica `pc>=0x80000000`).

## Stato attuale (raggiunto)
`... dataflash_open → at45 (0x77 security reg, 128 B via DMA) → jos_main_init →
stack Jungo USB → task UI/display (ui_show_waiting) → tdi4x_attach (USBCMD RST,
USBMODE=device, ENDPTLISTADDR, USBINTR, RS=1) → main krn_remove_task`.
imageA è in idle in attesa di un host USB (stato corretto senza PC collegato).

## Modelli aggiunti
- **MDC list mode** (`fsb.rs` + `Memory::run_dma_list`): ctrl `+4` bit18 avvia la
  lista dal descrittore in `+0`. Descrittore 0x20 B: `[0]` ctrl template,
  `[1]` len|`0x80000000` last/IRQ, `[2]` periferica `(addr&0x1fffffc)>>2`,
  `[3]` flag (bit26 = periferica→memoria), `[6]` buffer, `[7]` next (26 bit).
  Fine lista: stato `+0xC` |= `0x20000|0x200000` (W1C), linea IRQ `32+ch`
  asserita finché lo stato non viene pulito.
- **SPIM** (`spi1.rs`, `0x02043300`): `+0x2C` IE, `+0x30` stato (bit `0x40` = DMA
  completo), `+0x48` lettura che azzera `0x40`, IRQ 12 a livello. Dati `+0x60`
  via DMA verso lo slave AT45 (transazione per asserzione CS).
- **GPIO banks** `0x02050000+n*0x1000` (`gpio_bank.rs`): `(mask<<16)|val`, lettura `+8`;
  CS flash = bank1 pin6 → `Spi1Bus::cs_edge()`.
- **IRQ controller**: le linee level-sensitive (`HWLEVELEXT` `0x30..`) non vengono
  latchate (il firmware non le pulisce); solo le edge usano il W1C di `HWSTATEXT`.
- **USB ChipIdea** (`usb_ci.rs`) a **`0x0200C000`** (dalla tabella risorse di imageA,
  non `0x02000000` come in HARDWARE_0037.md); `0x02000000` è `SysCtrl` (scratch/strobe/pinmux).

- **Display ST7565-class 128x64** (`st7565.rs`): CS = GPIO bank1 pin7 (`0x02051004`,
  attivo basso), D/C = bank8 pin10 (`0x02058004`, 0 = comando). Comandi B0+page,
  10/00 colonna, AE/AF, A6/A7, A4/A5, 40+, 81/F8 (+arg). Framebuffer 8 pagine x 128,
  bit0 = riga alta; esposto alla UI via `LcdPanel` (`0x03FFE000`, `framebuffer_copy`).
  Verifica: `examples/lcddump` mostra "Waiting for / PC wizard..".
- GPIO: `+0` output-enable, `+4` livello (entrambi `(mask<<16)|val`), `+8` lettura.

## Limiti / TODO
- Nessun host USB: serve un modello host (enumerazione EP0 via dQH/dTD in
  `ENDPTLISTADDR`) per pilotare il DFU.
- `rom_gpio_pin_mode/write` sono stub.
- Registri pad/clock `0x02047xxx` e `0x02002000` non modellati (letti come 0).
- AT45: comando `0x77` (security register) risponde `0xFF`.

## Note storiche: analisi SPIM + DMA MDC
Osservato durante `at45_read_id` (0x9F):

- SPI master usato: **`0x02043300`** (stesso di ROM/imageB). Registri toccati:
  `+0x00` cfg (`0x7007`), `+0x04` (`0x10000`), `+0x08` start, `+0x0C`, `+0x10`,
  `+0x14` (`0x1f`), `+0x18` (`1`), `+0x1C` buffer (`0xe0019380`), `+0x28`, `+0x2C`
  (IRQ enable/status? scritto `0x42`), `+0x48`, `+0x4C`, `+0x50` (`0x60`),
  dati a **`+0x60`** (`spim_tx_reg`/`spim_rx_reg`).
- CS manuale: GPIO `0x02051000` = `0x00400040` (bit6), lettura `0x02051008`.
- DMA MDC `0x02001000 + ch*0x20`, canali **3 (RX)** e **4 (TX)**:
  `+0` primo descrittore (list) / indirizzo, `+4` ctrl (`0x10000` start singolo,
  `0x40000` start lista, `0x80000` reset, `0x80000000` IRQ enable),
  `+8` config, `+0xC` stato (`0x20000`, `0x100000`, `0x200000`), `+0x10`.
- Descrittore (0x20 B, es. `0xe00148d0`):
  `[0]=0x20000000` (larghezza/flag), `[1]=0x80000004` (len 4 | last/IRQ),
  `[2]=0x00010cd8` = `(0x02043360 & 0x1fffffc)>>2` (registro periferica = SPIM `+0x60`),
  `[3]=0x10000000`, `[6]=0xe00190c0` buffer, `[7]` next (26 bit fisici, flag nei 6 alti).
- IRQ: `irq_register_handler(res, 0x1c+ch, 0xe000b734)` → linea **`32+ch`** (ch4 → IRQ 36,
  vettore `0x04821720`). Linee abilitate da imageA: 12 (USB), 36, 78, 88, 91, 92.
- ISR `spim_dma_isr` (`0xe000b764`): ack stato `0x20000`/`0x200000`, reset canali,
  callback → `krn_set_semaphore` che sblocca `spim_transfer`.

### Da fare
1. Modello MDC list mode (walk descrittori, trasferimento periferica↔memoria,
   stato `0x20000`/`0x200000`, IRQ `32+ch` se abilitato).
2. Modello SPIM `+0x60` FIFO + generazione clock/byte verso lo slave AT45 con CS da GPIO.
3. GPIO `0x02050000/0x02051000` (mask<<16|value, lettura `+8`).
