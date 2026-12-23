# TODO.md — metaemu (Roberts iStream2 / Technisat DigitRadio 580, FS2026-0500 0037)

## Stato architetturale

Emulatore **LLE** (low-level) del core Imagination META (metag) + periferiche 0037.
Boot reale: parte da `stage2_loader` @ `0xE0000000`, esegue imageB → stage3 →
DMA script di boot → EXEC core. **NO HLE** (divieto esplicito utente: la ROM
on-chip non si simula con shortcut Rust; il clean-room ROM è codice META reale
in `metaemu/rom/` eseguito dalla CPU). `hle.rs` e `meos_task.rs` rimossi.

Branch attivo: `main`. Build: `cargo build --release -p metaemu-core -p metaemu-cli`.

---

## 🔴 Riproduzione MP3 USB (0037): fluidità e blocco

1. **Velocità interprete (~10× sotto il tempo reale)**: il WAV catturato in CLI
   è continuo (5,48 s senza buchi dopo l'avvio), ma la riproduzione richiede
   ~38 M insn/s emulate e l'interprete ne fa ~3–4 M/s sulla VM → in UI arriva
   ~10% dell'audio e SDL scatta (verifica: `METAEMU_AUDIO_STATS=1`). Il jitter
   buffer SDL (commit 137102d) non può compensare.
   **Fatto (2026-12-13, perf su VM)**: 150 M insn della riproduzione MP3 da
   41,2 s a 23,8 s (−42%, ~6,3 M insn/s), WAV e tempo simulato identici
   byte per byte. Interventi: variabili d'ambiente in cache nei percorsi critici
   (`env_flag!`/`env_on!`, prima ~10% in getenv/strncmp), bitmap dei PC prima
   delle HashMap SipHash di hook/breakpoint, bitmap esatta dei PC prima delle
   ricerche lineari HLE (`hle.found`, slot ROM), bitmap delle pagine HLE,
   ricerca binaria in `hle_scan`, cursore ordinato per `METAEMU_KEYS`, una sola
   decodifica per istruzione, progresso CLI ogni 1 M.
   **Resta** (~6× sotto il tempo reale): `step()` 29%, `exec` 11%,
   `DecodeCache::get` 9%, `Memory::read32` 6% + BTreeMap 2% (coremem
   0x8000xxxx passa dalla BTreeMap: cache dell'ultima regione), `hle_scan` 4%
   (riscansione periodica di tutta la RAM), `TraceRing::push` 3,5%,
   `idle_skip` 3%. Passi strutturali successivi: blocchi pre-decodificati,
   `schedule/tick_irq_sources/deliver_irqs/tick_timers` non a ogni
   istruzione (cambia il timing: va validato), TraceRing opzionale.
   **Fatto (passo 3, sera 2026-12-13)**: blocchi di debug per istruzione
   (PCSAMPLE, CALLWATCH, KEYS, DUMP_AT, TRACE_REGS/FROM/INSN, KDUMP) saltati
   con un solo flag `dbg_any` letto all'avvio; traccia circolare
   (`TraceRing`) spenta di default nella UI (`METAEMU_TRACE_RING=1` la
   riaccende, `METAEMU_NO_TRACE_RING=1` la spegne anche in CLI); scansione HLE
   lunga (200 M) dopo 10 scansioni invece di 50. Esecuzione tipo-UI (senza
   KEYS) 17,7 → 16,8 s su 120 M insn; WAV identico anche su 700 M
   (riferimento `/tmp/r44100.wav`). Provati e scartati: cache della
   consegna IRQ (nessun guadagno), BTreeMap delle regioni (solo ~1 M accessi
   lenti su 150 M).
   **Passo 2 (parziale)**: consegna IRQ esterni ogni 8 istruzioni
   (`METAEMU_IRQ_BATCH`, 1 = esatto come prima): −3,5% (17,4 → 16,8 s su 120 M),
   WAV identico su 700 M (tempo simulato 96,635 contro 96,607 s). N=64 cambia
   già il comportamento (non usare). `schedule` (slice 64) e `tick_timers`
   (avanza solo ogni µs) costano già poco: raggrupparli non vale il rischio.
   **Passo 1 (inizio, blocchi pre-decodificati)**: cache delle istruzioni
   decodificate per PC (`METAEMU_NO_ICACHE` la disattiva), invalidata da un
   contatore di scritture per pagina da 4 KiB (`Memory::code_gen`) e
   dall'epoca della mappa; solo pagine di memoria semplice (no periferiche).
   Più un'uscita rapida in `idle_skip`. Insieme: 16,7 → 14,1 s su 120 M (−16%),
   WAV identico su 700 M. Scartata la scansione HLE incrementale (più lenta).
   **Misure**: la VM varia del 10–15% tra un'esecuzione e l'altra; usare il
   minimo di 3 esecuzioni alternate (`/tmp/bui.sh`), niente contatori HW.
   Prossimo: eseguire sequenze di istruzioni senza i controlli per-PC (hook,
   HLE, intercettazioni ROM) segnando nella cache le voci che li richiedono.
2. **Blocco dopo ~2–5 s ("LOADING 0:0x" poi stop)**: deadlock mailbox del task
   stream T2 (`0xB03E0344`): a ogni ciclo pompa arriva la terna eventi
   0x108/0x104/0x103 (2 messaggi in mailbox) contro 1 lettura → pool 16 pieno.
   Capire la semantica della terna e perché sull'hardware non satura.
   Dettagli: `docs/DSP_H11.md`.

---

## 🔴 MMIO: collisioni e discrepanze con HARDWARE_0037.md

Vedi `docs/MMIO_AUDIT_0037.md`. In sintesi: Timer e USB entrambi a
`0x02000000` (Timer sovrascritto), IrqShare e GpioController entrambi a
`0x04820000` (IRQ sovrascritto), `0x02000004/08` (strobe/scratch) senza driver,
ADC start su registro sbagliato, `GpioInputStatus` oscurato da `uct_reg`.

### Collisioni residue 0037 ↔ 0286 (bloccano il profilo 0286 completo)

| Base | 0037 (boot) | 0286 |
|---|---|---|
| `0x02050000` | GpioBanks (CS SPI / D-C LCD) | S/PDIF TX |
| `0x02062000` | `dw_mmc::DwMmc` (SDIO) | DisplayController (NE8251) |
| `0x04000000` | coremem RAM bank (16 MB) | MEOS FunctionTable |

**Aggiornamento**: la mappa hardware ora è *dati*, non codice — `config/<id>.yaml`
(vedi `config/README.md`). Il boot da flash carica `config/<id>.yaml` in base al
nome a 0x10800 (`--hw FILE`, `--dump-hw`, `--autodetect-hw`; override
`METAEMU_HW_CONFIG`, `METAEMU_HW_DIR`; `METAEMU_HW_CONFIG=none` = profilo legacy).
I tre conflitti qui sopra sono documentati accanto alla voce in YAML: vince il
dispositivo che la documentazione/firmware supporta (GPIO su 0x02050000, SDIO su
0x02062000, RAM su 0x04000000) e l'altro resta omesso finché non arriva evidenza
MMIO decisiva. Il profilo hardcoded resta come fallback quando manca il file.
Parità verificata: 0037 e 0286 raggiungono lo stesso PC e lo stesso numero di
accessi al blocco audio-clock (`METAEMU_WATCH=0x02047150:0x10`, 591 hit).

---

## ✅ Config hardware a strati (fatto)

- [x] `hw/` in metaemu-core: schema `config/<id>.yaml`, cataloghi `fs1230`
      (die) e `fs2026_5` (varianti del modulo), `autodetect`.
- [x] Tre strati fusi per indirizzo: `config/fs1230.yaml` (die),
      `config/fs2026-5.yaml` + `config/fs2026-5-<lettere>.yaml` (modulo, con
      `uses:` per comporre W/E/B/F), `config/<nnnn>.yaml` (solo delta prodotto).
- [x] Regola di merge: stesso indirizzo + stesso `kind` = amendment (flag in
      unione, slave I2C in append, `irq`/`name`/`args` in override); stesso
      indirizzo + `kind` diverso = errore.
- [x] `soc: {model: fs1230, module: fs2026-5-WEB}`; le lettere del modulo sono
      verificate contro la mappa risolta (W → `sdio`+`sd8782`, E → `spi_master`+`ksz`).
- [x] `declared:` elenca l'hardware senza modello (tuner DAB/FM, Bluetooth, DSP):
      l'inventario resta completo senza finti device.
- [x] `--hw`, `--dump-hw` (mostra la catena di layer), `--autodetect-hw`
      (scrive `config/<id>_autodetect.yaml`, mai sopra il file scritto a mano).
- [x] `Scb::with_devices` prende gli slave dal descrittore; `Scb::new` resta solo
      per il profilo legacy.

## 🔴 BUG STRUTTURALE APERTO: duplicati stale in `peripherals/mod.rs`

`mod.rs` contiene ancora vecchie definizioni `struct`+`impl` che **shadowano**
le versioni per-file (stesso pattern che ha causato i bug CoreMemPort e At45Flash).
Il compilatore emette `warning: struct X is never constructed` sulla versione
per-file (morta) mentre quella in mod.rs resta attiva.

Duplicati da rimuovere da `mod.rs` (hanno già la versione per-file corretta):

- [ ] `Uart`            → `uart.rs`
- [ ] `DisplayController` → `display.rs`
- [ ] `Spi1Master`      → `spi1.rs`
- [ ] `Spi1Bus`         → `spi1.rs`
- [ ] `FsbEngine`       → `fsb.rs`
- [ ] `FsbMsg`          → `fsb_msg.rs`
- [ ] `FsbChannel`, `FsbShare` → `fsb.rs` / `fsb_msg.rs`
- [ ] `At45Slave`       → `at45_slave.rs`
- [ ] `BlackboxDevice`  → `blackbox.rs`

NOTA: `SystemIrqController`, `IrqShare`, `IrqSelfTest`, `DmaJob` in mod.rs sono
le **uniche** definizioni (le per-file `irq*.rs` le referenziano) → NON rimuovere
finché non si spostano. Verificare con `grep -c` prima di ogni rimozione.

---

## 🔴 Boot LLE — catena di avvio (in corso)

- [x] Partenza da `stage2_loader` @ 0xE0000000 (branch offset 19-bit corretto).
- [x] Selezione boot image: `METAEMU_BOOT_IMAGE=A|DFU` (default B, normale).
      Manca ancora un **flag CLI esplicito** in `metaemu-cli`.
- [x] `CoreMemPort` @ 0x04830300: mapping bank→phys_addr, fetch data multi-RAM.
- [x] Rimossa copia stale `CoreMemPort` da mod.rs.
- [x] `At45Flash` BSP window (offset 0x48 status, 0x00 cmd, 0x04 addr, 0x0C data).
- [x] Rimossa copia stale `At45Flash` da mod.rs.
- [x] DMA contiguo script di boot (41 record × 520 B = 21320 B) → SRAM 0x80010000.
      COREMEM ora legge dati reali (type=5 DATA, type=4 ZERO).
- [x] **RISOLVERE**: crash `InvalidInstruction @ 0x8001A444` — sovrapposizione in
      SRAM tra script DMA'd (0x80010000..0x80015348) e vector table/kernel.
      Verificare se bank=0x11 deve mappare a SRAM dedicata allo script (non kernel),
      oppure se lo script va in un altro indirizzo.
- [x] stage3 → EXEC core: caricamento ed esecuzione del core 0037 (61.29M istr., vedi `docs/IMAGEB_FULL_LLE.md`).
- [ ] GPIO, clock/reset, IRQ routing completi per activation display/audio.
- [x] Front Panel Serial Engine 0x02040000 + OledPanel per 0015: framebuffer OLED 128x64
      1bpp esposto all'UI (comandi/dati inoltrati al pannello).
- [ ] DisplayController 0x02062000 + audio DSP/MCP fino a OLED/audio vivi (0286).

### Boot imageB (boot normale) — avanzamento sessione corrente
- [x] imageB completa la copia: patch `.data` relocation (D1.5 = 0xE0001D88,
      A1.2 = D1.5) — prima imageB sovrascriveva il proprio codice e restava
      nel copy-loop (`0xE0000138`).
- [x] imageB processa i record del boot script (`ROM block_check` ogni ~9500
      istruzioni, poi rientro in stage2).
- [x] Registri IRQ non modellati (`0x04820004/08/...`) RAM-backed invece di
      errore periferico (bloccavano il boot).
- [x] T1..T3 entry point: superato. Stage3 avvia solo T2 (`PC=0xB0375000`,
      `A0StP=0xB085F000`) via TXUXXRX + `TXENABLE`; il codice in `0x8001xxxx` è
      scritto dalla porta core-memory (non visibile a `METAEMU_WATCH`, usare
      `METAEMU_DUMP_MEM`).
- [x] Raggiungere stage3/LZO ed il core 0037 nel boot normale.
- [x] ROM `0x8000003C` = delay dello script op 0; `_rom_crc16` reale (CCITT-FALSE).
- [x] SPI1 RX DMA: coda PIO conservata nella FIFO (record AT45 non più troncati).
- [x] `TXTIMER` → `TXSTAT` bit0; porta TXUXXRXDT/RQ; `TXENABLE` (start + id thread).
- [ ] **Modellare SCB/I2C porta 0 `0x02045400`** (IRQ 5 / linea HW 9, handler
      `0x8003B0D8`): completamento trasferimento + stato `+0x2C` + IRQ. Blocco
      attuale del boot B a 61.34M istruzioni.
- [ ] Identificare `0x0603B898..` (lock HW?), `0x02028000`, `0x03000000`.
- [ ] Velocità: lo script di caricamento del core via porta core-memory richiede
      ~50M istruzioni (una word per volta via MMIO).


### Diagnostica boot (opt-in, default-off)
- [x] `tracecall`, `livedump`, `dumpregs`, `probe_record` (examples headless).
- [x] `METAEMU_TRACE_INSN`, `METAEMU_TRACE_MMIO`, `METAEMU_TRACE_OLED`, ecc.
- [ ] Rimuovere preload-script fragile una volta che il DMA hardware è fedele.
- [x] `METAEMU_TRACE_STRINGS=1`: logga i puntatori alle stringhe rodata di imageA
      (`[STR]`, es. "DFU mode", "Test DFU device") e i byte ASCII su MMIO (`[SER]`).
- [x] `METAEMU_BOOT_IMAGE`: default image B; `A`/`DFU` = image A. `--lle` rimosso (LLE unico).
- [x] `METAEMU_PROBE=1` (I/O non modellato), `METAEMU_DUMP_MEM`, `METAEMU_TRACE_FROM`,
      `METAEMU_TRACE_PREEMPT`; profilo PC anche in `run-flash-rom`.

---

## Interrupt controller e boot diagnosis

- [x] Modellato system IRQ controller 0x04820000 (pending/level/enable/vector,
      IRQ n → trigger 4+n). `system_irq.rs`.
- [x] IRQ 0037 identificati: 5, 33, 34, 60, 8, 72. IRQ 33/34 → MCP 0x02001000.
- [ ] Verificare perché il self-test IRQ non sblocca MEOS (cattura PC/TXSTAT/TXPOLL
      del thread target prima/dopo delivery; abilitato? trigger a priorità più alta?).
- [ ] Identificare i device dietro IRQ 8, 60, 72 dai rispettivi handler
      (IRQ 5 = SCB/I2C porta 0 `0x02045400`, vedi `sdk/docs/IRQ_MAP.md`).
      IRQ 37 e 81 NON sono attaccati in questa immagine 0037.
- [ ] Implementare il protocollo MCP solo dopo aver identificato il data format;
      NON sintetizzare serial/panel data per forzare il boot.

## USB DFU (Device Firmware Upgrade) — FATTO

- [x] `UsbDevice` peripheral @ `0x0200_0000`: richieste standard USB
      (GET_DESCRIPTOR, SET_ADDRESS, SET_CONFIGURATION) + classe DFU
      (DNLOAD, UPLOAD, GETSTATUS, CLRSTATUS, GETSTATE, ABORT, DETACH).
- [x] `UsbHost` simulator (`METAEMU_USB_HOST=1`): reset, enumerazione,
      download/upload DFU a blocchi da 2048 B.
- [x] Download (host→radio): firmware salvato in
      `/tmp/metaemu_usb_dfu/firmware.dfu` (~1.1 MB).
- [x] Upload (radio→host): legge la flash de-pagata (record AT45 528 B =
      120 dati + 8 trailer); output `.sap.bin` con trasformazione ISU→SAP
      (come `metaemu-isu-to-sap`).
- [x] ROM: stub `rom_kapi_*` per i thunk `0x8001xxxx` chiamati da imageA
      (vettori in SRAM, non ROM: la tabella `0x80010xxx` non è mai installata).
- [ ] Completare il manifest DFU (il firmware imageA va in fault sul `RTH` a 0
      perché il kernel MEOS non è emulato).

### DFU su hardware reale 0286 (TechniSat DigitRadio 580)

All'accensione, tenere premuti i tasti del front-panel che fanno leggere
all'AUX ADC (`0x02047000`):
- **ch1: 450..488** (centro 469, ladder `ladder:1:4` = tasto Menu, codice `0x00`)
- **ch2: 219..257** (centro 238, ladder `ladder:2:2`, codice `0x29`, tasto non identificato)

Il bootloader (imageB `boot_key_mode_detect` @ `0xE0001994`):
1. `aux_adc_read(1)` → finestra 450..488 → candidata DFU
2. attende 1000 tick del TXTIMER
3. `aux_adc_read(2)` → finestra 219..257 → conferma **mode 1 = USB DFU**
4. scrive `0x10` nello scratch `0x02000008`, pulsa reset SoC su `0x02000004` bit0
5. ROM → stage2 → boot flags `0x100000` → copia image A → **USB DFU** ("Waiting for PC wizard...")

Verifica: `lsusb` sul PC deve mostrare un dispositivo Frontier Silicon "Test DFU device".

> Le finestre ADC dipendono dal partitore resistivo fisico della board: senza lo
> schema elettrico non è certo quali tasti fisici generino esattamente 469/238.
> Contrariamente a liste pubbliche che marcano 0286 come "no DFU", il bootloader
> gestisce il DFU (quelle liste guardano solo l'`.isu.bin`, privo di bootloader).

---

## Implementazione nuovo core (META122)

- [ ] Static analysis del core per estendere l'Architecture Technical Manual
      (`docs/META122_RECONSTRUCTED_ARM.md`).
- [ ] Implementazione fedele in `cpu.rs` / `platform.rs`.
- [ ] CPI/frequency esatti (ora `ct4 += CPI`, CPI default 1 — non è la freq reale).

- [ ] platform devices

# extra

- [x] crare tool per convertire un immagine isu in dump flash (`metaemu-isutool`)
- [x] `metaemu-isu-to-flash` generico: donor bootloader, base app dall'ISU (patch page 0 + CRC), nome a 0x10800, NVRAM auto/keep/erase, raddoppio a 16384 pagine, validazione CRC boot script. 0286 da ISU → core EXEC + MEOS. `fsfs.rs` cerca FSH1 su confini 0x4000, `at45_slave` indirizza 14 bit di pagina.
- [ ] `--isu` senza donatore (verifica fatta in `dump/`): build chain da `boot_0286/` = stage2 (identico a 0037, md5 440ac969…) + **imageA blank 0xFF** + imageB `imageB_init.bin`; pagina 0 identica tra donatore e `backup 580.bin`; crc block-chain = `~CRC16(data[0..126])` BE a 126, residuo 0x1D0F; FSMD solo pagine 8064–8065 (p.8191 = seriale 512..525). Il backup `580.bin` NON condivide il core LZO con l'ISU (stessa FS FSH1, core 2.03 MB diverso) → l'app va sempre presa dal `.sap` dell'ISU. Sintesi senza donatore avviata fino a `LZO decompress complete` + init MEOS (verified). Normal boot non tocca imageA/DFU.
- [x] emulate networking to host (wifi) — SDIO host (`dw_mmc.rs`) + Marvell 88W8782 (`sd8782.rs`), `DevKind::Sdio` a `0x02062000` con flag `sd8782` (config `fs2026-5-W*`).
- [ ] emulate networking to host (eth)

- [x] Autodetect radio/hardware map — `hwdetect.rs` (signature-based feature detection dal core.bin) e `hw/autodetect.rs` (scrittura `config/<id>_autodetect.yaml` senza sovrascrivere i file scritti a mano).
- [x] **Selezione profilo periferiche per core nel boot da flash**: id dal nome
  firmware a 0x10800 (`FS2026-0500-<id>`) → set 0286 (base 0037 + blocchi 0286
  senza collisioni), override `METAEMU_CORE`. Prima era sempre 0037.
- [x] radio.json non serve: la configurazione è già in `config/<id>.yaml` (sistema hardware a strati: die + module + product delta).
- [x] usare yaml per radio.json — superato: i file YAML in `config/` sono già la configurazione radio/hardware.
- [x] Implementare DFU boot mode "just for fun".

---

## UI / skin (script build, SDL)

- [x] Interfaccia SDL che ricalca la radio (`metaemu-ui/` con SDL3: OLED 128x64, TFT, skin, pulsanti, encoder, debug panel).
- [ ] Flag CLI + auto-detection modello radio → skin + rendering periferiche.
- [x] Auto-detect modello per applicare la skin — il modello viene auto-detettato dal nome firmware a `0x10800` (`FS2026-0500-<id>`) → selezione del `config/<id>.yaml` corrispondente, la cui sezione `skin:` contiene `source_file`, `display_region`, pulsanti, LED, encoder. Letto da `metaemu-ui/src/skin.rs` (`SkinView::load_from_config`) e da `metaemu-skinmap`. Non serve più un `<nnnn>.json` standalone.
- [ ] Usare screenshot + manuale 0037 in `doc/roberts_istream2/` per la prima UI.
- [x] Tool `metaemu-skinmap` (map button→surface, genera `<nnnn>.json`).
- [x] `build_windows.sh`, `build_windows_full.sh`.
- [x] `build_linux.sh` (build Linux con SDL3).
- [ ] Tradurre tutti i Markdown e i commenti del codice in inglese.

---

## Audio / output (futuro)

- [x] Route audio output verso Windows/Linux (SDL live in metaemu-ui + WAV sink `--audio-wav` nel CLI headless; vedi docs/AUDIO.md).
- [ ] Leggere un MP3 per emulare radio FM/DAB (template DSP eseguiti via H9: kernel reali, 227 READ; dispatch RX FSB ora raggiunge l'handler via intercetto drain slot 0x268, resta il blocco a valle handler/coda + IMDCT MCP — vedi docs/AUDIO.md).

## Strumenti / CI — FATTO

- [x] `metaemu-isutool`: converte `.isu` → dump flash (`.bin`) e `.isu` → `.sap`.
- [x] Workflow GitHub Actions Windows/Linux corretto (espressioni `.replace()` non
      valide in Actions; sanitizzazione target spostata in bash).

## IR4
- [x] `IrRemote` stub implementato (`metaemu-core/src/peripherals/ir.rs`), `DevKind::IrRemote` in `hw/mod.rs`, dichiarato a `0x04840000` in `config/fs1230.yaml` e `config/0286.yaml` (read32→0, write32→no-op).

## KEYPANEL
- [ ] fix keypanel on some radio
- [x] Tabella statica bit → keycode del pannello trovata nel core.bin (davanti
      alle soglie ladder raddoppiate; prima c'è la tabella IR, stesso enum).
      `tools/keymap/fpkeys.py` la estrae, `tools/keymap/apply_ladders.py` la
      scrive in `config/<id>.yaml` (commento + `panel`/`panel_press`).
      Corretto `sdk/docs/KEYMAP.md` §5b/§7.
- [x] Tutti i 144 core decompressi in `unpack/core/<id>_<ver>/core.bin`
      (`extra-tools/extract_all_versions.py`).
- [x] Ladder applicati a 64 config; corretti 0037, 0286 (Back 1:2 codice 0x02, Info 2:4 codice 0x03 — scambiati perché invertiti, alarm 1:6, standby 1:7, select 1:1) e 0020 (valori copiati da 0037).
- [x] Sezione `panel.encoders` nello YAML (`ladder:<ch>:<idx>` / `gpio:<bank>:<pin>`,
      `invert`), default = cablaggio 0037. 0286: volume ladder 1:8/2:7, scroll
      GPIO 7 pin 9/8 (letti dal blocco keypad del kernel a runtime). Volume 0286
      funzionante; verso degli encoder dalla config, non più fisso nella UI.
- [x] CLI `METAEMU_PANEL`: azioni `v+`/`v-` (encoder 1), `ladder:<ch>:<idx>`, `rel`.
- [ ] Dare un nome ai keycode specifici di prodotto (noti solo 0x00 Menu,
      0x01 Select, 0x02 Standby, 0x03 Back, 0x0D Alarm, 0x0F Mode; 0x26 Preset
      e 0x3C Mode sulla famiglia 0286/0309/0802): un controllo emulatore per famiglia.
- [x] 0286: verificare il verso dello scroll (`invert` encoder 1) nella UI.
- [x] Cablaggio encoder letto dal blocco keypad del kernel a runtime (`scan_encoder_block`),
      se il config non ha `panel.encoders`: 0037/0286 confermati, 0041 = 1:8/2:8 e GPIO 7:9/7:8.
- [x] `ladder_value()` assume le soglie standard 77..967: renderlo per-board
      (0084, 0240, 0203, 0259/0260 a 8 livelli, 0310/0723 a 6).
- [ ] Radio senza tabella: 0015 (nessuna soglia), 0027/0289 (nessun firmware);
      0802 `1RC9B` ha la seconda copia soglie danneggiata (usato `1RC9`).

## DAC
- [ ] implement custom dac

## DAB/FM
- [ ] emulate dab fm (LLE sul DSP: PHY demodulatore, FIC/FIG, DAB PHY driver thread-1)
- [x] RF tuner model (McpHostPort → DabFm): stazione FM {87500,108000,50} kHz,
      tune/seek con consapevolezza RF (signal/level, RDS PS/RT via FMSTAT),
      tabella stazioni vuota di default (nessun database preset nel firmware).

## TFT
- [x] `LcdController` implementato (`metaemu-core/src/peripherals/lcdc.rs`), `DevKind::LcdController` in `hw/mod.rs`, rendering TFT su SDL già presente in `metaemu-ui/src/main.rs` (`self.tft` + conversione RGB565→RGBA).

## lcd / OLED
- [x] OledPanel hardware model per 0015: engine seriale 3-lane (0x02040000),
      comandi SSD1309-like (display on/off, page/column addressing,
      addressing mode horizontal/vertical/page, contrasto), framebuffer
      128x64 1bpp esposto all'UI. Writes su 0x1210 (dati) e 0x1010/0x1300
      (comandi) inoltrati al pannello.
- [x] ST7565/SSD1309 su SPI1 per 0286/0037 (st7565.rs + LcdPanel a 0x03FFE000).
- [ ] TFT LCDC 18-bit RGB su 0x04000000 (ancora da modellare).

## altro

- [ ] creare tabella di riepilogo (HARDWARE_STATUS.md ??)
      radio code | lcd | wifi | eth 
      0286       | OK  |....

- [ ] DFU su hardware reale 0286: procedura documentata nella sezione "USB DFU" (tasti Menu ch1=450..488 + `ladder:2:2` ch2=219..257, codice 0x29 Prev, scratch `0x02000008=0x10`, reset `0x02000004` bit0). Da verificare fisicamente sulla board. Con la correzione Info/Back (Back=1:2 codice 0x02, Info=2:4 codice 0x03), `ladder:2:2` rimane invariato (Prev).

- [x] premendo standby, il display non si oscura → risolto su 0286 (Standby = ladder:1:7, schermo si annerisce)
- [ ] gestire backlight
- [ ] testare port forwarding verso le porte interne (webui)

---

## Note

- Flash: `dump/Roberts istream2 at45db 528 22nov24.BIN` (4.325.504 B, 8192 pag × 528).
- Script boot: AT45 0xAA800 (pagina 682), record 520 B, header `[u16 type,u16 len,u32 next]`,
  tipi 5=DATA, 4=ZERO, 0=LOAD, 3=EXEC; concatenati via `next`.
- Disasm: `~/metag-tc/mtc/bin/metag-unknown-linux-uclibc-objdump -D -b binary -m metag -EL`.
- Ghidra: `/home/eddi/ghra_12.1.4_PUBLIC`, project `ghidra-workspace/fs0037_ram`.


