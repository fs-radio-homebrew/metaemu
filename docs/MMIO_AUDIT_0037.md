# MMIO audit 0037: driver emulatore vs `sdk/docs/HARDWARE_0037.md`

Confronto tra la mappa MMIO documentata (`sdk/docs/HARDWARE_0037.md`,
`sdk/docs/IMAGEB_0037.md`) e i driver istanziati da
`metaemu-core/src/peripherals/mod.rs::create_peripherals_0037`.
Solo analisi statica: nessuna modifica al codice. Stato: **aperto**.

## Meccanismo che rende silenziose le collisioni

`loader.rs` registra ogni periferica con
`memory.add_region(MemRegion::mmio(base_addr(), size(), ...))`.
`Memory::regions` è una `BTreeMap<u32 /*base*/, MemRegion>`: due periferiche
con la **stessa base** → la seconda sovrascrive la prima, senza warning.
Il dispatch (`regions.range(..=addr).next_back()`) guarda solo la regione con
base più alta ≤ addr, quindi anche le sovrapposizioni parziali sono ambigue.

> Proposta trasversale: in `add_region` fare `panic!`/`warn!` se la base
> esiste già o se il range si sovrappone a una regione MMIO esistente.

## Discrepanze nell'emulatore

| # | Indirizzo | Documentazione | Codice | Effetto | Priorità |
|---|-----------|----------------|--------|---------|----------|
| 1 | `0x0200_0000` | USB device 64 KB; Timer/TBI (`TIMER_CTRL=0x02000000`, `TBI_CTRL=0x02002000`) | `Timer::new(0x02000000)` **e** `UsbDevice::new(0x02000000)` | Timer sovrascritto da USB → irraggiungibile. USB size 0x1000 invece di 64 KB. TBI `0x02002000` non mappato. | 🔴 |
| 2 | `0x0482_0000` | GPIO / IRQ controller (set/clear/read bits 0-63) | `IrqShare` (size 0x3800) **e** `GpioController` (size 0x1000) | IRQ di sistema sovrascritto da GPIO; `0x04821000–0x048237FF` non mappato. Ruolo reale del blocco da chiarire. | 🔴 |
| 3 | `0x0200_0004` / `0x0200_0008` / `0x0200_0048` | reset/LED strobe, boot-mode scratch (0x10/0x30/0x40), SPI pin-mux | nessun driver; finiscono nei registri USB custom (`+04` STATUS, `+08` INTR) | Scratch boot-mode non persistente; strobe di `panic_blink_loop` non modellato (oggi coperto da `Memory::led_watches`). | 🔴 |
| 4 | ADC `0x0204_7048` / `+0x4C` | CTRL=`ch<<3\|0xC002`, bit6 pulse=reset, **bit0=start**; RESULT azzerato, poll bit0, `(r>>1)&0x3FF` | `adc.rs`: conversione avviata da **write su `+0x4C`**; canale ignorato | Start invertito (funziona per caso); impossibile simulare tasti di boot su ch1/ch2. | 🟠 |
| 5 | pad `0x0204_7150/0x160` | bit10 / bits[11:10] | gestiti solo `154/158/164` | scritture perse | 🟢 |
| 6 | SPI0 `0x0204_3500`; CS GPIO `0x0205_0000/04`, `0x0205_1000/04`; pad `0x0204_5000/08` | documentati (mask<<16\|value) | nessun driver | accessi su "unmapped I/O" (`cpu.rs::mmio_read`); CS SPI non modellato | 🟠 |
| 7 | `0x0480_0000` | TXENABLE / T<n>UCTREG (`+t*0x1000`), `+0x20` = TXTIMER, `0x0480FFF0/F8` TXUXXRX | `GpioInputStatus::new(0x04800000)` (pin boot-mode all'offset 0) | `cpu.rs::uct_reg` intercetta `0x0480t0xx` prima del bus → il pin DFU di `GpioInputStatus` non viene mai letto. Aggiornamento 2026-12-04: `cpu.rs` modella anche `TXENABLE` (bit0 avvia il thread, bit 10:8 = numero thread in lettura) e la porta `TXUXXRXDT/RQ` `0x0480FFF0/F8` (vedi `IMAGEB_FULL_LLE.md`). | 🟠 |
| 8 | Display `0x0206_2000` | 64 KB | `DisplayController` size 0x100 | offset > 0xFF non mappati | 🟢 |

## Incoerenze interne alla documentazione

- **USB**: tabella registri EHCI/ChipIdea (`0x140` USBCMD, `0x1A8` USBMODE, …)
  vs. mappa custom in `usb.rs` (`0x00` CTRL, `0x04` STATUS, `0x50–0x5C` DFU);
  il commento in `usb.rs` dice ancora "base 0x02040000".
- **`0x0200_0000`** descritto sia come USB sia come `TIMER_CTRL`;
  `0x0200_0004` sia HCSPARAMS sia reset strobe.
- **`0x0480_0000`** descritto come "GPIO Input Status", "free-running timer" e
  TXENABLE; `IMAGEB_0037.md` (da asm) conferma TXENABLE / TXTIMER.
- **`0x0482_0000`**: tabella MMIO = GPIO controller, sezione IRQ = GPIO IRQ
  controller, `system_irq.rs` = system IRQ controller.
- Sezione "Not Yet Implemented" obsoleta: front panel, display, GPIO, ADC, FSFS
  hanno già driver (parziali).

## Domande aperte da risolvere prima di correggere

1. Cosa c'è davvero a `0x0200_0000`? USB (imageA usa offset EHCI?) o un blocco
   "system control" (strobe/scratch/pinmux) con l'USB altrove? Verificare gli
   offset effettivamente usati da imageA vs imageB/stage3.
2. Il Timer emulato serve? Il tick reale è TXTIMER (CT.4) già in `cpu.rs`;
   `TIMER_CTRL=0xC001` potrebbe essere solo un write di init.
3. `0x0482_0000`: verificare negli accessi di MEOS/kernel quali offset sono
   GPIO e quali IRQ (TBI/HWSTATMETA?), poi dividere in due regioni.
4. Pin boot-mode DFU: su quale indirizzo/ADC lo legge davvero imageB
   (`boot_mode` @ 0x1910-0x1A44 usa ADC + scratch, non `0x04800000`)?

## Bozza di piano di correzione

1. Guardia anti-collisione in `Memory::add_region`.
2. Nuovo driver `SysCtrl` `0x0200_0000–0x0200_00FF`: `+04` strobe (livello +
   contatore toggle, sorgente per i LED skin), `+08` scratch, `+48` pinmux.
   USB spostato/ridotto agli offset reali; Timer rimosso o spostato su TBI.
3. Split `0x0482_0000` in IRQ e GPIO secondo gli offset verificati.
4. ADC: start su `+0x48` bit0, canale da bits[5:3], valori per canale
   configurabili (tasti di boot).
5. Driver CS GPIO `0x0205_0000/1000` + SPI0 `0x0204_3500` (stub con trace).
6. Rimuovere `GpioInputStatus` da `0x0480_0000`; boot-mode via ADC/scratch.
7. Allineare `HARDWARE_0037.md` (sezioni USB, Timer, Not Yet Implemented).

## Aggiornamento 2026-12-04 (boot image B fino a MEOS)

Inventario degli accessi a I/O **non modellato** raccolto con `METAEMU_PROBE=1`
(150M istruzioni, image B). Dettagli e significato in `IMAGEB_FULL_LLE.md`.

| blocco | chi | accessi | ipotesi |
|---|---|---|---|
| `0x0204_7000..0x0204_7308` | stage3 + kernel (`0x80038f..`, `0x8003a4..`) | ~2400 | ADC / pad / clock (noto) |
| `0x0204_5000..0x0204_504C` | stage3 (solo scritture, pattern `0x11111111`/`0x33333333`) | ~780 | pinmux |
| `0x0204_5400..0x0204_5470` | kernel `0x8003ae..`/`0x8003b4..` | ~50 | **SCB/I2C porta 0** (IRQ 5 / HW 9): blocco attuale |
| `0x0603_B898..8DC` | kernel `0x8003187C`/`0x800318C8` | pochi | lock hardware? (R, poi W 1 / W 0) |
| `0x0202_8000..28` | stage3, solo scritture | 4 | clock/PLL? |
| `0x0300_0000..18` | stage3 (`0x33FF`) | 4 | ? |
| `0x0200_2000` | ROM | 1 | ? |

Risposta parziale alla domanda 1: `0x0200_0004` bit 0 è il **LED** del pannello
(verificato con la skin), non uno strobe di reset.
