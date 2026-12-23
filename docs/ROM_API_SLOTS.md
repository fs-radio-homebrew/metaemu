# ROM API — mappa slot, copertura attuale e gap `_rom_api_unimpl`

Consolidamento dell'analisi statica (disasm/decompilati dei core 0286 e 0037)
che mappa ogni slot della tabella ROM chiamato dal firmware, confrontandolo
con quanto implementato in `loaders/rom/rom.S` + `rom_api.c`.

**Stato in una riga:** 71 slot chiamati dai core (0286/0037) — 39 implementati
in ROM, 36 ancora su `_rom_api_unimpl` (di cui 3 identificati con evidenza
forte: `0xc0`, `0xd8`, `0xe0`). Nessuno slot è stato ancora implementato da
questo giro di analisi: questo documento è la base per farlo senza indovinare.

---

## 1. Meccanismo di indirizzamento (come si arriva a uno slot)

- Lo stub SRAM a `0x80010000 + off` contiene la parola `0xA0F8FFE0`
  (`B .-0xE004`), scritta da imageA `cache_mmu_init` (`@0xe00010f0`) per
  `off = 0..0x314` step 4. Quindi saltare a `0x80010000+off` atterra in ROM
  nella branch-table a **`0x80001FFC + off`**.
- Le branch non implementate vanno a `_rom_api_unimpl` (`0x80002314`), che
  gira in loop **di proposito**: la trace dell'emulatore nomina lo slot
  colpito. Diagnostica: `METAEMU_ROM_UNIMPL_RET0=1` fa ritornare 0 e logga
  `[ROMAPI] unimplemented slot ... args ...` (`metaemu-core/src/cpu.rs`,
  `rom_unimpl_seen`).
- Forme di chiamata trovate nel firmware:
  1. **Veneer SDRAM**: `MOVT reg,#0x8001 ; JUMP reg,#off` (2 istruzioni),
     chiamato con `CALLR D1RtP,veneer` o tail `B veneer`.
  2. **Chiamata diretta allo stub SRAM**: `CALLR D1RtP,0x800100xx` (tipico del
     kernel SRAM `0x8001xxxx`/`0x8002xxxx` e del codice boot).
  3. Puntatori a funzione in tabelle (non conteggiati dallo scan statico).
- I veneer "canonici" di imageA sono in `dump/boot_0286/src_imageA/asm/rom_veneers.S`
  (e twin `boot_0037`), generati da `tools/gen_asm.py`.
- ABI vista al callwatch (`cpu.rs`): arg1..arg5 in
  `D1Ar1, D0Ar2, D1Ar3, D0Ar4, D1Ar5`, ritorno in `D0Re0` (+`D1Re0` per i
  64 bit), link register `D1RtP`.

## 2. Metodo di scansione (riproducibile)

Gli scan su `.dis` *file-offset* (`unpack/disasm/*_core.dis`) identificano i
veneer ma perdono le call dirette agli stub SRAM e quelle che precedono il
veneer nel file: utili solo come primo passaggio (hanno confermato ~62 slot
con veneer su tutti i core EX65933 + 0513, e `0xe8` presente come veneer su
0379/0513, `0x14c` solo 0513).

Lo scan buono è in spazio VA reale, a due passate:

```bash
mkdir -p /tmp/romva
for d in ram_0286 ram_0037; do
  for f in unpack/$d/*.bin; do b=$(basename $f .bin); \
    /home/eddi/metag-tc/mtc/bin/metag-unknown-linux-uclibc-objdump \
      -D -b binary -m metag -EL --adjust-vma=0x$b "$f" \
      > /tmp/romva/${d}_${b}.dis; done
done
python3 metaemu/tools/rom_slot_scan.py   # -> /tmp/romva_scan.json + tabella
python3 metaemu/tools/rom_slot_ctx.py 0xc0 0xd8 0x124   # finestre di contesto
python3 metaemu/tools/rom_show_range.py ram_0286 b04905e0 b04908a8
```

Risultato: 0286 = 859.924 istruzioni / 118 veneer; 0037 = 808.369 / 119.
Caveat: i siti conteggiati sono `CALLR`/`B` statici verso veneer o stub;
un puntatore a funzione in tabella non emerge. I conteggi **non** implicano
hit a runtime (vedi §6, passo 1).

## 3. Copertura attuale

### 3.1 Implementati in ROM (39 slot, branch in `rom.S` → `rom_api.c`)

| off | nome | off | nome |
|---|---|---|---|
| 0x0a8 | memset | 0x1a4 | get_le16 |
| 0x0ac | strchr | 0x1a8 | get_le32 |
| 0x0b0 | strcmp | 0x1ac | put_le16 |
| 0x0b8 | strcpy | 0x1b0 | put_le32 |
| 0x0bc | isalnum | 0x1b8 | crc16 |
| 0x118 | memcmp | 0x268 | bus_addr ⚠ v. §5 |
| 0x120 | strcasecmp | 0x26c | cache_range ⚠ v. §5 |
| 0x12c | strlen | 0x270 | divsi3 |
| 0x134 | strncasecmp | 0x274 | udivsi3 |
| 0x13c | strncmp | 0x278 | modsi3 |
| 0x140 | strncpy | 0x27c | umodsi3 |
| 0x148 | strrchr | 0x280 | host_req (HLE anche in cpu.rs) |
| 0x15c | audio_init_stub | 0x284 | TBICtxRestore |
| 0x160 | dsp_mbox_write | 0x288 | TBICtxSave |
| 0x16c | memcpy | 0x2dc | bitmap_op |
| 0x178 | snprintf | 0x300 | gpio_pin_mode |
| 0x180 | sprintf | 0x314 | gpio_pin_write |
| 0x184 | vsnprintf | 0x194–0x1a0 | get/put_be16/be32 |

Gli slot `0x1034`/`0x1038` sono fuori tabella (spin separati in `rom.S`,
lasciati così di proposito).

### 3.2 HLE in `cpu.rs` (non implementare in ROM senza un modello MMIO)

- **0x2f8 / 0x2fc — UART del CDMCU**: intercettati su PC
  `0x800022F4`/`0x800022F8` in `cpu.rs` → `cdmcu.rs` (`cdmcu_open` legge
  callback RX da `cfg+4` e baud da `cfg+16`; `cdmcu_write` gestisce il
  comando `0x03` con ack/retry; protocollo in `sdk/docs/INPUT_SEARCH.md`).
  La branch ROM resta `_rom_api_unimpl`: una versione ROM vera dovrebbe
  programmare i registri MMIO UART, che l'emulatore non modella come device.
- **0x280**: doppio percorso — stub ROM `_rom_host_req` + HLE
  `itc_request` in `cpu.rs` (trasporto canali inter-thread MEOS).

### 3.3 Implementati ma con 0 call nello scan VA

`0x16c` memcpy, `0x1a8` get_le32, `0x300`/`0x314` gpio: evidenza da
imageA/altri contesti (o inlining del compilatore nei callsite). Da tenere.

## 4. Il gap: 36 slot chiamati ma `_rom_api_unimpl`

Conteggi = call site statici `CALLR`/`B` (0286 / 0037).

### 4.1 Identificati (evidenza forte, implementabili)

| off | identificazione | call 0286/0037 | evidenza (§5) |
|---|---|---|---|
| 0xc0 | **isalpha** | 2 / 2 | parser identificatori @0xb049074c |
| 0xd8 | **isxdigit** | 1 / 1 | loop `#x` esadecimale @0xb0490670 |
| 0xe0 | **tolower** | 3 / 3 | confronto con letterali minuscoli |

### 4.2 Ipotesi forti, da confermare prima di implementare

| off | ipotesi | call | note |
|---|---|---|---|
| 0x124 | **strcat** | 84 / 86 | pattern: buffer azzerato (`*p=0`), poi `f(buf, glob1); f(buf, glob2)` @0xb04d8e14 — 2 argomenti ⇒ append senza limite. È il gap a più alta priorità statica |
| 0xe8 | **toupper**? | 0 / 6 | trasformazione carattere (byte da `[obj+0x40]`, risultato `&0xff` passato come arg5) @0xb056a304 (0037, area ID3/UTF). Direzione **non** provata: serve un caller con letterale di caso noto |

### 4.3 Contesti parziali (identificazione aperta)

| off | call | contesto osservato |
|---|---|---|
| 0xf4 | 4 / 4 | solo caller nel kernel SRAM (@0x80026ae0/0x80026b2c): arg1=ptr, arg2=`0xc`/`0x18`; **ritorna coppia 64 bit** (`D0Re0/D1Re0` salvata su stack, poi `MGETD`) |
| 0x100 | 5 / 6 | 4 argomenti: `(dst, src+4, len=8/0xc/0x10, ptr_globale)`; un sito 0037 ritorna 0/0x80 come valore della funzione chiamante |
| 0x138 | 3 / 4 | dopo una call che ritorna un conteggio consumato: `(dst+consumed, globale, remaining)` poi `OR [ctl],#8` — memcpy-like da buffer, da verificare @0xb041f0c4 |
| 0x150 | 7 / 19 | contesto non ancora estratto |
| 0x170 | 1 / 1 | contesto non ancora estratto |
| 0x1bc | 8 / 8 | blocco ignoto 0x1bc–0x250, non estratto |
| 0x1c0 | 3 / 3 | idem |
| 0x1f0 | 1 / 1 | idem |
| 0x1fc–0x20c | 1 cad. | 5 slot consecutivi con 1 call ciascuno: probabilmente famiglia omogenea |
| 0x210/0x214/0x218 | 6 cad. | fattore comune da estrarre |
| 0x220/0x224 | 1 cad. | da estrarre |
| 0x22c | 2 / 2 | da estrarre |
| 0x234 | 1 / 1 | da estrarre |
| 0x23c | 6 / 6 | da estrarre |
| 0x240/0x244 | 3 cad. | da estrarre |
| 0x248 | 30 / 30 | il più chiamato del blocco: priorità alta |
| 0x24c | 16 / 16 | secondo del blocco |
| 0x250 | 2 / 2 | da estrarre |
| 0x2d0 | 6 / 6 | vicino a TBICtx (0x284/288) e bitmap_op (0x2dc) |
| 0x2d8 | 1 / 1 | idem |
| 0x2e8 | 2 / 2 | idem |

### 4.4 Già identificati funzionalmente ma HLE (§3.2)

`0x2f8`, `0x2fc` (UART CDMCU, 1 call in 0286 / 0 in 0037).

## 5. Evidenze in dettaglio

### 5.1 Il parser @0xb04905e0 (0286): 0xc0 = isalpha, 0xd8 = isxdigit

La funzione usa gli helper oggetto-testo (`0xb0454d88` = charAt(ctx, idx),
ritorno in `D0Re0`; contesto in `D1.5`, indice in `D0.6`/`D0.5`). Struttura:

1. Carattere `'#'` (0x23) ⇒ il successivo deve essere `'x'` (0x78), poi un
   **loop esadecimale**: `val=0`; a ogni giro carica il carattere e chiama il
   veneer `0xb058ef20` (slot **0xd8**); `CMP D0Re0,#0 / BEQ exit` — uscita
   quando ritorna 0; altrimenti `val = (val<<4) + conv(c)` con
   `conv = FUN_b0490574`. Uscita su 0 ⇒ predicato "è una cifra hex"
   ⇒ **isxdigit**. (Il loop decimale gemello usa invece `SUB #'0' / CMP #9`
   inline.)
2. Dopo il numero: atteso `';'` (0x3b), altrimenti errore.
3. Percorso normale (niente `#`): primo carattere → veneer `0xb058ef18`
   (slot **0xc0**); se `!= 0` entra nel loop di continuazione; se `== 0` sono
   accettati anche `'_'` (0x5f) e `':'` (0x3a), altrimenti errore.
   Loop di continuazione: accettati slot **0xbc** (isalnum, provato) oppure
   `'.'`, `'-'`, `'_'`, `':'`; qualsiasi altro carattere chiude l'identificatore.
   Primo carattere = alpha (più `'_'`/`':'` gestiti dal chiamante) ⇒
   **0xc0 = isalpha**. I chiamanti testano solo `==0` / `!=0`: ritorno 0/1
   è sicuro, coerente con `rom_isalnum`.

### 5.2 0xe0 = tolower

- `FUN_b0455544` trasforma in-place ogni carattere di un oggetto-testo con
  lo slot 0xe0 (`GETB c; CALL; SETB [p++],ret`): nel decompilato 0286 la
  call è `thunk_EXT_FUN_800020dc` = `0x80001FFC + 0xe0` ✓.
- `FUN_b0455640` confronta due oggetti-testo applicando 0xe0 a entrambi i
  caratteri (uguaglianza case-insensitive manuale).
- La direzione si fissa dai caller: dopo la trasformazione, il valore viene
  confrontato con `FUN_b0454034` — che è `(FUN_b0453fc8(...) == 0)`, e
  `FUN_b0453fc8` è un strcmp **case-sensitive** sugli oggetti — contro
  letterali **minuscoli** letti dai segmenti RAM:
  - `"chunked"` @0xb0711e90 (valore di `Transfer-Encoding`, gestione HTTP chunked);
  - i primi 4 caratteri contro `"file"` @0xb0712a44 (scheme URL);
  - il token metodo contro `"http"` @0xb0717738 e `"/"` @0xb0717740.
  Con un strcmp case-sensitive, solo **tolower** può produrre uguaglianza
  con letterali minuscoli a partire da input HTTP arbitrario (`Chunked`,
  `FILE`, …) ⇒ **0xe0 = tolower**: `'A'..'Z' → +32`, altro invariato.
  I caller mascherano con `&0xff` prima/dopo, quindi semantica su `(unsigned char)c`.

### 5.3 0xe8: trasformazione carattere, direzione ignota

Solo 0037 (6 call; veneer presente anche in 0379/0513 nello scan file-offset).
Sito tipo @0xb056a304: `b = *(u8*)(*(obj+20) + 64); r = slot_e8(b) & 0xff;`
poi `r` è il 5° argomento di `FUN_b0567c04(dst, 0x40, src, ..., r)` in codice
di conversione testo/ID3. È una trasformazione (come 0xe0), ma nessun
letterale di caso noto è ancora stato trovato a valle ⇒ **non implementare**
finché la direzione non è provata; plausibile toupper come gemello di 0xe0.

### 5.4 0x124: pattern da strcat

@0xb04d8e14 (0286): `s` = risultato di getter `+0x2e`; `*s = 0`
(`SETB [D0Re0],#0`); `slot124(s, A1GbP+0x92dc+0xc)`; `slot124(s, A1GbP+0x3628)`;
poi `s` riusata come sorgente. Due argomenti, destinazione azzerata e
riempita per append successivi ⇒ **strcat** (da confermare su un secondo
sito che usi il valore di ritorno come `dst`).

## 6. Rischi / punti aperti sulla copertura esistente

- **0x268/0x26c**: implementati come `bus_addr`/`cache_range` (ipotesi), ma
  `docs/AUDIO_RX_LOADBASE.md` identifica 0x268 come il *word reader* del
  parser frame RX FSB usato da ISR/drain @0x800384FC. Le due letture vanno
  riconciliate prima di toccare quegli slot.
- **0x134 = strncasecmp** (2026-12-20, corretto: prima era l'ipotesi "strlcpy").
  Verificato con `METAEMU_ROM_STRTRACE=@134`: il parser ICY @0xB0571680 cerca
  `f(buf+i, "StreamTitle=", 12) == 0` scorrendo il buffer, e il comparatore di
  ordinamento delle liste @0xB04C6A40 chiama `f(nomeA, nomeB, 0x31)`. La copia
  sovrascriveva i dati (display "SSSS...StreamUrl", nomi corrotti nel sort).
- Slot con veneer ma **0 call** in 0286/0037 (es. 0x0b4, 0x0c4–0xd4, 0x11c,
  0x128, 0x130, 0x144, 0x14c*, 0x154, 0x158, 0x164, 0x168, 0x174, 0x17c,
  0x188–0x190, 0x1b4, 0x1c4–0x1ec, 0x254–0x264, 0x28c–0x2d4 ecc.):
  potrebbero essere chiamati solo da imageA/imageB, da altri core
  (*0x14c solo 0513), o mai. Restano `_rom_api_unimpl` finché non c'è evidenza.

## 7. Prossimi passi (ordinati)

1. **Hit a runtime prima che statici**: lanciare 0037/0286 in metaemu e
   raccogliere gli hit reali su `_rom_api_unimpl` (`rom_unimpl_seen` di
   `cpu.rs`; il repro MP3 USB 0037 colpiva solo 0x160, già risolto). Gli
   84 siti statici di 0x124 sono in codice HTTP: verificare se il runtime
   li tocca davvero.
2. **Implementare 0xc0 / 0xd8 / 0xe0** in `rom_api.c` nello stile di
   `rom_isalnum` (ASCII, ritorni 0/1; tolower con maschera unsigned char),
   branch in `rom.S`, rebuild via `loaders/rom/Makefile`.
3. **Estrarre i contesti** con `rom_slot_ctx.py` per: 0x124 (conferma
   strcat), 0x150, 0x170, 0x248, 0x24c, 0x210–0x218, 0x23c, 0x1bc, 0x1c0,
   0x2d0 — e per 0xe8 cercare su 0379/0513 un caller con letterale noto.
4. **Sync SDK** per ogni slot nuovo: trampoline in
   `sdk/frontier-silicon/fs1230/rom/src/rom_tramp.S` + dichiarazioni in
   `rom.h` + fallback host in `rom_fallback.c` + conteggio in `rom/README.md`
   (pattern già usato per 0xbc/0x15c/0x160/0x280; metodo di verifica:
   `grep -o 'JUMP D0FrT,#0x[0-9a-f]*' rom_tramp.S` vs branch-table di
   `loaders/rom/rom.S`, orfani zero in entrambe le direzioni).
5. Riconciliare 0x268/0x26c (§6) con `AUDIO_RX_LOADBASE.md`.

## Soft-float slots of the SDK <= 2.6 cores (2026-12-20, completed 2026-12-23)

The 2.5/2.6 cores call the libgcc soft-float helpers through the ROM table.
Unimplemented, the calling thread spins in `_rom_api_unimpl` for ever: 0020
V2.5.15 lost T3 in libm `floor()` (slot 0x028) as soon as WiFi was associated,
which looked like a saturated CPU (0.3x). Serviced natively by
`rom_soft_float` in `metaemu-core/src/cpu.rs` (`METAEMU_NO_ROM_DF=1` disables).

A double travels in a register pair, **high word in D1** (`D1Ar1`/`D1Ar3`/
`D1Re0`), **low word in D0** (`D0Ar2`/`D0Ar4`/`D0Re0`). A float takes one
register: `D1Ar1`, `D0Ar2` -> `D0Re0`. The slots follow the alphabetical order
of the libgcc names. Evidence: call sites of 0020 V2.5.15 (28 slots used).

| slot | function | slot | function |
|---|---|---|---|
| 0x004 / 0x008 | `__adddf3` / `__addsf3` | 0x050 | `__extendsfdf2` |
| 0x018 / 0x01c | `__divdf3` / `__divsf3` | 0x058 / 0x060 | `__fixdfsi` / `__fixsfsi` |
| 0x020 / 0x038 * | `__eqdf2` / `__eqsf2` | 0x068 / 0x070 | `__fixunsdfsi` / `__fixunssfsi` |
| 0x024 / 0x03c | `__gedf2` / `__gesf2` | 0x07c / 0x080 | `__floatsidf` / `__floatsisf` (signed) |
| 0x028 / 0x040 * | `__gtdf2` / `__gtsf2` | 0x084 / 0x088 | `__muldf3` / `__mulsf3` |
| 0x02c / 0x044 | `__ledf2` / `__lesf2` | 0x08c / 0x090 | `__negdf2` / `__negsf2` |
| 0x030 / 0x048 | `__ltdf2` / `__ltsf2` | 0x094 / 0x098 | `__subdf3` / `__subsf3` |
| 0x034 / 0x04c * | `__nedf2` / `__nesf2` | 0x09c | `__truncdfsf2` |

(*) float slots 0x038, 0x040, 0x04c: from the position only, no caller seen.
Not implemented, no caller seen: 0x00c, 0x010, 0x014 and the 64-bit integer
conversions expected at 0x054, 0x05c, 0x064, 0x06c, 0x074, 0x078.
0x0a4 is `memmove(dst, src, n)` (ring-buffer shift, 0015 V2.6.17 `@0x403027FC`).

A thread entering the trap is reported once per slot:
`[ROM] T3 stuck: ROM API slot 0x028 not implemented, called from 8001e45c`.
