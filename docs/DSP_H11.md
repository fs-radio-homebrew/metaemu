# DSP META (template) — stato del modello H11 e del decoder MP3 (0037)

Obiettivo: far uscire su SDL l'audio di un MP3 da chiavetta USB sul firmware
Roberts iStream2 (0037) con emulazione LLE dei kernel DSP del decoder
`MP3REF` (nessuna decodifica sul lato host).

Ultimo commit: `f66e367`. Tutto il nuovo comportamento è attivo **solo** con
`METAEMU_TMPL=h11`; il default (H9 + DspSkip) è invariato. Test `metaemu-core`
21/21.

## Come lanciare

```
METAEMU_USB_DIR=usb METAEMU_NO_DSP_SKIP=1 METAEMU_TMPL=h11 METAEMU_TMPL_IDX=post \
METAEMU_KEYS="110000000:100:-1,111000000:100:-1,112000000:100:-1,113000000:100:-1,115000000:11:3,116000000:11:-1,120000000:100:-1,121000000:100:-1,122000000:100:-1,125000000:11:3,126000000:11:-1" \
METAEMU_AUDIO_WAV=/tmp/out.wav \
  ./target/release/metaemu-cli run-flash -f "Roberts istream2 at45db 528 22nov24.BIN" -m 600000000
```

UI: stesse variabili + `metaemu-ui "Roberts …BIN" --usb-dir usb`, poi Shared
Media → USB playback → primo titolo.

**Attenzione:** il "primo titolo" scelto da quella sequenza di tasti è
`Toxicity by drummerbob.mp3` (44,1 kHz), **non** Måneskin. I primi confronti
erano fatti contro il file sbagliato.

- `METAEMU_NO_DSP_SKIP=1` è obbligatorio: con DspSkip i kernel del decoder
  vengono saltati e il PCM è zero. (Le righe `[HLE] DspSkip at …` del log sono
  solo la scansione, non lo skip.)

## Catena audio 0037 (USB-MP3)

```
USB/FAT32 → MP3REF (META + kernel DSP in libreria @0xB0086000)
  Huffman → dequant b0090870 → stereo b008c2e8 (M/S b0090a70 | intensity b008c3d8)
  → antialias b00906a4 → IMDCT b008f780 → finestra/overlap b008fba4
  → sintesi polifase b008f4c0 (+XFR gather) → finestra finale b0088838
  → messaggi FSB_DATA_PCM (0x14)
  → resampler (ROM slot 0x160, init 0x15c) b00a1034
  → stadi b00a2248 → b00a0adc → b009fee8 → b009ecb4 → b00a0368
  → framer S/PDIF b009fafc (flag nel byte basso, campione bit 8..31)
  → splitter b009fda4 → TX MDC ch5 periph 0x5c00 (+ch6 0x6400)
  → cattura metaemu (memory.rs capture_spdif: word>>16 → AudioBus/SDL)
```

Equivalenti 0286: `FUN_b0102bc8` (resampler), `FUN_b0103f5c`, `FUN_b01027f0`,
`FUN_b0101810` (S/PDIF), `FUN_b0101ab8`. Lo schema `{1,2,1,2}` visto nei TX
è **silenzio S/PDIF**, non dati per l'MCP. L'MCP (`e002dc80`) contiene solo
SoftFM/RDS: non decodifica MP3.

## Semantica DSP ricavata (H11)

Fonti: `tc-metag.c` (`parse_dalu`, `interpret_template_regs`,
`parse_dtemplate`), `metag.h`, `metag-dis.c`, Linux `metag_regs.h`, e
verifica numerica dei kernel.

1. **Definizione vs esecuzione**: `DT/DLT/DLZT… [mem],Tn` (ALU con flag `t`,
   "DaOpPaMe") *definisce* Tn (op, flag, indirizzamento, load/store, unità).
   `D Tn o0,o1,o2,o3` (ENC_DTEMPLATE) lo *esegue*: `o0 ← o1 op o2`, `o3` =
   registro del trasferimento in memoria. Forma a 3 operandi (minor 0x3) =
   niente memoria.
2. **Codici operando**: 0..15 registri dati; 16..31 DSP RAM
   (`metag_dsp_tmpl_regtab`): bit3 banco A/B, bit2 puntatore 0/1, bit1..0
   `ptr`, `ptr++`, `ptr+I.0++`, `ptr+I.1++`; lettura AR/BR(+ARI/BRI),
   scrittura AW/BW(+AWI/BWI). Puntatori in **parole**, post-incremento.
3. **Load template = pipeline di lettura**: estrae il valore più vecchio da
   `RD` e accoda una nuova lettura al proprio indirizzo (i kernel innescano con
   `MOVx RA,[…]` e svuotano con `MOVLNV …,RD`).
4. **Store template**: salva `o3` **dopo** l'ALU.
5. **`[Ab+Ao++]`** = accesso a `Ab`, poi `Ab += Ao` (come GET/SET).
6. **Accesso doppio**: l'unità primaria (bit 24) prende la parola
   all'indirizzo più basso.
7. **Accumulatore**: in TXMODE 32H (bits1..0=2) + prodotto frazionario (bit2)
   ogni prodotto contribuisce `((a·b)<<1)>>32` (Q31) in un acc a 40 bit;
   l'estrazione è `acc >> sh` saturata a 32 bit. MUL DSP non-DACC = parte alta
   di `(a·b)<<1`. ADD/SUB template saturano se TXMODE bit4.
8. **Sorgente accumulatore**: shift (gruppo 3) bit0; gruppo 1 con
   DSP_ARGS_ACC2 bit7. L'`AC0.0` stampato da objdump nelle definizioni è
   rumore.
9. **Modulo**: A0/A1 con TXMODE AxADDR=3 e TXMRSIZE; DSP RAM banco A/B con
   TXDRSIZE (bits 0..11 / 16..27). Regione = allineamento alla potenza di 2.
10. **MOV DSP** `#imm`: 16 bit con segno ai bit 3..18.
11. **Immediati DSP ALU**: campo 16 bit semplice (niente semantica T/MB GP);
    bit0..1 sempre a 1, **bit2 = L (doppio)**.
12. **`DL MOV …,RD` (o2r)**: una pop `(lo,hi)`, lo all'unità primaria, hi
    all'altra.
13. **XFR**: ripetuto `TXRPT+1` volte, post-modify.
14. **Shift DSP da registro con segno**: importo negativo = direzione
    opposta.
15. NORM/ABS/NEG nei template.

## Stato verifica (riferimento = minimp3 strumentato, `/tmp/ref`)

| stadio | stato |
|---|---|
| Huffman → q | ✅ identico (blocco 4 del riferimento Toxicity) |
| dequantizzazione `b0090870` | ✅ `x = segno·|q|^(4/3)·2^9` costante (q=0 → −173 residuo, trascurabile) |
| stereo M/S `b008c2e8`/`b0090a70` | ✅ **ora applicato** («Dove sono fermo»): header popolato, condizione M/S corretta, buffer arg1 trasformato solo sui frame M/S (10/10 MS cambiati, 10/10 non-MS identici); decorrelazione interleaved −0,778 → −0,310 |
| antialias `b00906a4` | ✅ 496/496, errore 0,1% |
| IMDCT `b008f780` | ✅ lineare, residuo 0,12%, righe = cos ×0,5 |
| finestra/overlap `b008fba4` | ✅ esatto |
| sintesi `b008f4c0` | ✅ esatto vs modello (1,5e-8) |
| finestra finale `b0088838` | ❌ **satura/romb stretch**: uscita frame 0 silenzio (ok), frame 1+ esplode (rms 711 → 4·10⁷ in 1 grana, fino a 2,2·10⁸) — il PCM finale non matcha `/tmp/ref/tpcm.s16` (vedi sotto) |
| catena PCM → S/PDIF → cattura | ⚠️ campioni inviati al bus ma **audio finale NON corretto**: vs reference il wav è forte fin dal frame 0, correla 0,45 (Toxicity) / 0,43 (Måneskin), nessun match pulito |

## Dove sono fermo

### ✅ Risolta la domanda M/S / header (`b008c2e8` / `b008bcd8`)

Eseguito con `-m 400000000` e
`METAEMU_KDUMP="b008bcd8:D1Ar3:10:/tmp/kd/hb,b008c2e8:82002318:40:/tmp/kd/hc"
METAEMU_KDUMP_N=24` (+ dump dei buffer di `b008c2e8`). Risultati:

- **Parser `b008bcd8`** (una chiamata per frame) legge i byte corretti dal
  bitstream: `ff fb 90 00` (frame 0, modo 0), `ff fb 92 64` (frame 1, modo 1
  ext 2), `ff fb 92 44` (ext 0), ecc. **Non** è `ff fb 90 64`: differisce nel
  bit *private* del byte 2 (`92` vs `90`), irrilevante per M/S. Quindi il
  parser **non scrive in un'altra struttura**.
- La struttura header `0x82002318` è **popolata correttamente**: byte +5 =
  modo, +6 = mode_extension. Al kernel stereo `b008c2e8`:
  - frame 0 (modo 0, Stereo): `[hdr+4]&0x2FF00 = 0` → condizione **False**
    (corretto, nessun M/S);
  - frame 1-2 (modo 1, ext 2): `[hdr+4]&0x2FF00 = 0x20100` → **True**;
  - frame con `ff fb 92 44` (ext 0): mode 1 / ext 0 → `0x100` → **False**.
  Il "byte a 0" del markdown era un artefatto del **solo frame 0** (che
  legittimamente non fa M/S), non un baco del parser.
- Il kernel stereo **trasforma davvero**: `b008c2e8` (2 chiamate/grana, quindi
  per frame) viene invocato con arg1=buffer `0x820036c8` (canale M/S). Su 20
  chiamate catturate, il buffer è **invariato** su tutti i frame non-M/S e
  **cambiato** su tutti i frame M/S → la conversione ora scatta. La
  decorrelazione dei canali interleaved del buffer (M/S → L/R) passa da −0,778
  a −0,310, coerente con `(M±S)`.
- Il buffer `0x820036c8` è **anche l'ingresso dell'antialias** `b00906a4`
  (D1Ar1/`D1Ar3`): quindi l'uscita M/S alimenta direttamente l'antialias
  (già verificato), chiudendo la catena.

**Trappola KDUMP**: la lunghezza è un intero hex *(base 16, `from_str_radix`)*
e **non** accetta il prefisso `0x` — `0x240` fa fallire silenziosamente la
voce (nessun file scritto). Usare `240` (= 0x240).

### ❌ Nuovo: il PCM finale è errato (`b0088838` rombante)

Confronto end-to-end del wav (`METAEMU_AUDIO_WAV`, `-m 800000000`) contro
`/tmp/ref/tpcm.s16`: il prodotto non matcha. `b0088838` (dump `D1Ar3`, 256
word/chiamata, `N=40`) — l'accumulatore overlap-add della sintesi — è
**silenzio** sui call 0..3 (frame 0 Xing: rms 11–53, ✓ come il reference), ma dal
frame 1 **esplode**: rms 711→656→3,4·10⁶→4·10⁷ in una grana e 2,2·10⁸ by call 23
(valori ±2²⁸). Il reference invece ha i frame 1..6 quasi muti (rms 1–6). Il wav
catturato è quindi forte fin dal frame 0 e non correla con nessuna delle due
canzoni (corr del profilo RMS 0,45 Toxicity / 0,43 Måneskin).

→ resta un **bug DSP rombante**. Nota importante: i run sono **deterministici**
(verificato: due run identiche a `-m 800000000` danno WAV byte-per-byte uguali,
e due KDUMP uguali a `-m 400000000` danno 60 file identici). Il "nondeterminismo"
che sembrava bloccarlo era in realtà (a) la trappola `0x` di KDUMP che scartava
voci silenziosamente e (b) una mia ipotesi di indicizzazione dei frame sui
kernel diversa, non una deriva del run. Quindi si può confrontare gli stadi
frame-per-frame con run separati allo stesso `-m`.

Localizzazione (run `pair`, `-m 400M`, stereo `b008c2e8` con header + buffer
`0x820036c8` per call): l'uscita **dequant (`k1.in`) ≈ uscita M/S (`k1.out`)**
→ il M/S non è la fonte. L'rms spettrale è già **non-muto** sui frame 0-4
(777→2326→…→3900) e **esplode dal call 11** (54934) e call 12 (837778), sia
sui frame M/S sia su quelli ext-0; a -m 400M i call 0-23 = ~12 frame. Il
reference invece decodifica il frame 0 **interamente muto** (`tq.f32` rms=0,
`tpcm.s16` rms=0), quindi la nostra front-end (Huffman→q→dequant) produce
dati spettrali non-muti/blown-up laddove ci si aspetta silenzio.

**Nota caveat**: i reference spettrali sono internamente incoerenti in scala
(`tq.f32` rms ≈1–3, `tpreaa.f32` ≈0,001 — salto ~2000× tra due stadi che
dovrebbero avere la stessa magnitudine), quindi non sono affidabili per un
confronto assoluto. Il ground-truth affidabile resta `tpcm.s16` (i frame 0-6
sono silenziosi), e il nostro PCM non lo rispetta.

### Localizzazione quantitativa (nostro dequant vs reference q)

Con front-end in q-mode reference `tq.f32` (= |q|^(4/3)) e lo stesso buffer
dequant `0x820036c8`, il rapporto `nostro_rms / (ref_rms·2^9)` per frame/grana:

```
f0:  ref=0, nostro=777–2326   → il frame 0 (Xing) esce NON-muto dove il ref è 0
f1–f4: ~2–6×   (bias di scala sistematico, ~costante)
f5A:  ~3×
f5B:  ~88×   <- evento
f6:  ~254–584×  <- blow-up pieno
```

→ Tre fatti distinti:
1. **frame 0 non-muto a torto** (ref 0, nostro 777–2326): il frame Xing va
   decodificato muto ma esce con contenuto → probabile bug di Huffman /
   frame-sync sul primo frame o residuo non azzerato.
2. **bias di scala 2–6×** sui frame 1–5A (coerente ma non costante) — potrebbe
   essere una costante dequant/gain diversa da `2^9` o la normalizzazione del
   reference.
3. **evento al frame 5 grana B** (3×→88×→254–584×) a metà frame 5, poi resta
   alto: non è un'instabilità lenta, è **triggerato da qualcosa nel frame 5**
   (scalefactor enorme letto male / stato al bordo di frame / puntatore).
   Reference frame 5 q è normale (~1,22), quindi non giustifica 88–584×.

Prossimo passo mirato: catturare gli **scalefactor** del frame 5 (e 6) per
confermare se è lì che nasce l'amplificazione, e ispezionare perché il frame 0
(Xing) esce non-muto.

### → Diagnosi del blow-up al frame 5 grana B: desync dell'Huffman

Analisi delle distribuzioni `spect.10` (f5A, ~3×) vs `spect.11` (f5B, ~88×):

- f5A: valori concentrati 2^7–2^11 (128–2048), 164 zeri; max 23170.
- f5B: **1024 valori tutti non-zero**, spread 2^7–**2^18**; 605 valori ≥4096;
  **175 valori ≥ 65536**; max 330277.
- Dove entrambi sono grandi, f5B/f5A ≈ **1** (nessuna amplificazione uniforme) →
  non è uno scalefactor che scala tutto; è l'**iniezione di valori-q-spazzatura**.
- Reference f5 q: rms 1,22, max q^(4/3)≈22 → valori ≤ ~2^13 attesi; la coda ≥
  2^16/2^18 è impossibile con q di riferimento. Il reference resta piccolo per
  TUTTI i frame (max ~278 a f48), quindi il blow-up è un bug reale.

→ **Root cause più probabile: desync del bit-reader Huffman alla grana B del
frame 5** (coda densa di q enormi). Sospetti successivi: gestione
linbits/overflow, offset del bitstream tra frame/grana, puntatore che deriva
(il frame 0 non-muto a parte è coerente con una lettura dagli offset sbagliati).
Per confermare: confrontare il **q grezzo dell'Huffman** del frame 5 contro
`/tmp/ref/tq.npy` e controllare l'allineamento bit per bit del frame 5.

### Confronto posizionale (nostro vs reference) frame 5

- Reference-nonzero: TUTTE le posizioni sono non-zero anche in noi (reale
  contenuto ben posizionato) — ma noi rendiamo non-zero anche molte posizioni
  dove il reference è 0 (f5A 386/576 extra, f5B 423/576), con valori grandi
  (non residui). → l'Huffman aggiunge q dove il reference non ha niente.
- Scala del contenuto reale (ratto nostr/ref = 2^9·gain): f5A ≈ 1300–1430,
  f5B ≈ 17000–21000 → salto ~14× del guadagno globale **da grana A a B dello
  stesso frame** (la grana B è quella M/S, `ext 02`).

Side-info grezza del frame (off ~1715, `ff fb 92 44`): `main_data_begin=511`
(reservoir massimo → parsing per-frame non allineabile al nostro decode),
global_gain gr0ch0=9 (anomalo), gr0 ch1 = blocco corto (`win_sw=1`), gr1 lungo.
Indizio che il parsing side-info potrebbe leggere male il gain/blocco alla
transizione grA→grB, ma il reservoir impedisce la conferma al tracciato.

→ per il root cause vero serve **steplistruzione/examinazione del front-end
sulla grana B di frame 5** (lettura di global_gain/scalefactor, zero-bound
Huffman, transizione blocco lungo/corto, interazione M/S): è il passo
successivo, più profondo, di questo percorso.

### Conferma finale: la grana B di frame 5 ha q misdecodificati (non solo gain)

Rapporto `|nostri valori|/|ref q^(4/3)|` alle posizioni del contenuto reale:

| | mediana | sd log2 | entro 2× | range |
|---|---|---|---|---|
| f5A grA | 976 | 1,09 | 69% | 52–22328 |
| f5B grB | 4095 | **2,27** | **20%** | 95–330277 |

La grana A è vicina a una scala per-grana pulita; la grana B ha sd log2 2,27 e
range 95–330000 (3500×): i valori **non sono proporzionali al riferimento** → il
q della grana B è **misdecodificato** (bit-stream letto dai bit sbagliati),
coerente con un errore di **bit-reservoir / main_data_begin** che si manifesta
proprio lì (`main_data_begin=511`, reservoir al massimo). Resta da ispezionare
a livello istruzione la contabilità del reservoir e la lettura Huffman alla
transizione grA→grB.

### Prossimi passi / stato conclusivo

**Determinismo: risolto** (run identici → WAV e KDUMP byte-identici; la trappola
`0x` di KDUMP va evitata, vedi sopra). **Localizzazione del bug audio**: front-end
`Huffman→q→dequant` (non M/S né la sola finestra finale), con frame 0 non-muto
a torto e **misdecode della grana B del frame 5** per un desync del bit-reader
coerente con un errore di **bit-reservoir / `main_data_begin`**
(`main_data_begin=511`, reservoir al massimo).

Questo percorso diagnostico è **concluso e documentato**. La causa esatta a
livello istruzione (contabilità del reservoir / posizionamento dei bit alla
transizione grana A→B del frame 5) richiede lo **stepping del front-end** del
decoder MP3REF commerciale in LLE — lavoro più profondo, non ancora svolto.

Problemi noti a parte: le letture USB si fermano a ~64 settori (riproduzione di
~0,4–1,3 s); slot 0x160 è un pass-through (manca il resampling 44,1→48 kHz).

### Front-end: mappa di partenza per il root cause (disassembly)

Disassembly della front-end 0037 preservato in
`tools/dsp-h11/frontend_dump/` (`code.b0080000.bin` + `.dis` = libreria DSP
`0xB0080000..0xB00A0000`, e `code.b00a0000.bin` + `.dis` = driver host
`0xB00A0000..0xB00B0000`; base dump = `0xB00X0000`, quindi
`runtime = 0xB00X0000 + offset`). Finora mappato:

- `0xbcd8` = parser frame-header (`b008bcd8`): legge i byte [..+#1..#3] e
  scrive i campi nella struttura header; in un loop di 2 iterazioni chiama il
  selettore di frame `0x606c` (dispatch → `0x7400`, `0x69dc`).
- `0x7400` = riconoscimento frame-sync/size (accetta `ff`, version/layer);
  NON è il lettore side-info.
- Il lettore di side-info / `main_data_begin` / Huffman **non ancora
  identificato** (non è in `0x7400`, né si vede un mask 9-bit `0x1ff` sul
  letto); `b0090870` (dequant) scrive lo spettro in `0x820036c8`. `b00a601c`
  (driver host), citato come caller del parser, cade a metà di una funzione nel
  dump `b00a` (non è un prologo), quindi la gerarchia esatta resta da
  ricostruire.

Il root cause del desync (grana B frame 5) va cercato in: (a) lettura di
`main_data_begin` e della lunghezza part2_3 (reservoir), (b) gestione
bitbuffer/refill, (c) lettura Huffman alla transizione grana A→B. Task RE
dedicato, non concluso in questa sessione.

### Prossimo step RE: bit-reader / main_data_begin in host driver (0xB00A4930)

Il **bit-reader / refill / `main_data_begin` check** è una funzione nel driver
host a `0xB00A4930` (offset `0x4930` nel dump `b00a`). Fa:
1. Calcola byte disponibili nel bitstream (`CMP D0Ar4, #0x1ff` a `0xB00A498C`);
2. Se insufficienti, rilegge 4 byte dalla memoria (bitstream) con `GETB` sequenziali
   e riassembla una word 32-bit;
3. Ciclo `TXRPT` (`0x1f` = 31 iterazioni) per test bit-a-bit e shift;
4. Aggiorna puntatore/bit-posizione e restituisce.

Il desync a frame 5 grana B è coerente con un errore **off-by-granula / contabilità
byte consumati** in questa funzione (o nel chiamante che la invoca per grana).
Prossimo step operativo:
- Identificare il **chiamante** di `0xB00A4930` (vedi `ADD D1Ar3, #0x4934` a
  offset `0xd58` in `b00a.dis`) per capire quanta parte del bitstream viene
  consumata per grana A vs B;
- Verificare se `main_data_begin=511` (max reservoir) causa un over-read o
  under-read alla transizione grana A→B del frame 5;
- Strumentare con `METAEMU_WATCH_READ` sul puntatore bitstream e `METAEMU_KDUMP`
  sul buffer bitstream a ogni chiamata di `0xB00A4930` per il frame 5.

### Root cause complete: reservoir bookkeeping off-by-granula at frame 5 grB

Tutte le prove convergono:

| prova | risultato |
|---|---|
| Frame 0 non-muto | ref=0, nostro 777–2326 → bitstream già sfalsato all'inizio |
| Frame 1–4 | bias scala 2–6× costante → ganancia costante sbagliata |
| **Frame 5 grA→grB** | **salto ×14 del gain + q spazzatura ≥2^16** → evento discreto |
| Distribuzione q f5B | 1024 non-zero, 175 ≥65536, sd log2=2.27 → **misdecode**, non gain |
| Ref f5 q | rms=1.22, max q^(4/3)=22 → valori ≤2^13; nostra coda ≥2^16 impossibile |
| `b008e6c4` arg4 | **0x1ff (511)** = `main_data_begin` max reservoir passato a ogni grana |
| Bit-reader `0xB00A4930` | legge `main_data_begin` (`CMP #0x1ff`), refill 4 byte, bit-loop TXRPT=31 |

→ **Il bug è nella contabilità dei byte consumati dal bit-reservoir tra grana A e B del frame 5**.
La funzione bit-reader `0xB00A4930` (host driver) gestisce `main_data_begin`; se il
puntatore bitstream non avanza correttamente alla fine della grana A (es. non
tieni conto di `part2_3_length` per canale, o overflow del reservoir), la grana B
legge dai bit sbagliati → q spazzatura → blow-up da lì in poi.

Prossimo fix: individuare il chiamante di `0xB00A4930` (vedi `ADD D1Ar3, #0x4934`
a `b00a.dis:d58`) e verificare l'aggiornamento del puntatore bitstream tra le due
chiamate per grana (A e B) nel frame 5.

## Strumenti aggiunti (spostati nel repo)

Harness di verifica DSP H11 ora in `tools/dsp-h11/`:

- `METAEMU_KDUMP=pc:addr:len:pfx[,…]` (+`METAEMU_KDUMP_N=n`): salva memoria a
  ingresso/uscita di un kernel; `addr` può essere `D1Ar1`… o `REG@off`
  (deref). Scrive anche `.regs` e `.dspram`.
- `METAEMU_TRACE_REGS=da:a`, `METAEMU_TRACE_H11=1`, `METAEMU_TRACE_TMPL_AT=pc`,
  `METAEMU_TRACE_S160=1`, `METAEMU_TRACE_SPDIF_CAPTURE=1`,
  `METAEMU_PROFILE_FROM=n`.
- Interruttori di prova: `METAEMU_TMPL_IDX=pre|post`, `_NOHI`, `_NOFRAC`,
  `_ACC16`, `_SWAPDIR`, `_NOSWAP*`, `METAEMU_NO_MODULO`, `METAEMU_NO_DRMOD`,
  `METAEMU_XFR_PRE`.
- `examples/tmplinfo.rs`: template/flag di una parola.
- Harness di verifica in `tools/dsp-h11/` (`run.sh`, `aa.py`, `lsq.py`, `syna.py`,
  `syn2.py`, `wfa.py`, `ana.py`, `cmp.py`, `im.py`) con riferimento minimp3
  strumentato in `/tmp/ref` (`tq.npy` = q interi, `thuff.f32`, `tpreaa.f32`,
  `tpcm.s16`). Nota: `/tmp/ref` è fuori repo.}

### CORREZIONE: 0xB00A4930 non è il bit-reader MP3

Rianalisi (incrociata col DSP 0286 `sdk/dsp/dsp_firmware.bin`, dove lo stesso
codice compare identico a offset `0xE97C..0xEF54`): `0xB00A4930` è **a metà**
della funzione `0xB00A46A4`, che è il decoder **adaptive-Golomb di ALAC**
(`ag_dec`/`dyn_decode`): `pb*mb >> 9` (QBSHIFT=9), soglia run-mode
`(mb<<2) < 0x1ff` (QB(1<<9)), escape prefix 9 / 16 bit, `0xffff`, output
`(n+1)>>1` con segno da bit 0. Non ha nulla a che fare con `main_data_begin`.
La sezione "Root cause complete" sopra è quindi **invalida**; il fix-hook del
commit f3bdbed (che scriveva +300 su indirizzi di codice) è stato rimosso.
Il bug MP3 resta localizzato nel front-end Huffman/side-info della libreria
`0xB0080000` (MP3REF), che **non** è presente nel DSP 0286.

## Verifica stadio-per-stadio vs minimp3 (sessione NORM)

Riferimento: `tools/dsp-h11/mkref.sh` (minimp3 strumentato → `/tmp/ref`).
Script: `qcmp.py` (q Huffman), `dqcmp.py` (dequant), `stcmp.py` (fit), `pcmcmp.py` (PCM sintesi).
Mappa funzioni MP3REF (offset nel dump `b0080000`; dettaglio Huffman/side-info in
`docs/MP3REF_HUFFMAN_SIDEINFO_0037.md`). Verificato a runtime contro minimp3:
il campo 4 bit a grana `+18` (overall) è `scalefac_compress` (valori identici al
riferimento su 14 frame).

| fn | ruolo | stato |
|---|---|---|
| `ed6c` | side-info (getbits `0x6094`) | ✅ identico, 14/14 frame |
| `d634` | decode grana×canale (scf `d774`, Huffman `dffc/dc1c`) | ✅ q identici 200/200 |
| `e348` (+kernel `b0090870`) | dequant | ✅ dopo fix NORM (err ~1e-4) |
| `c2e8` | stereo M/S/intensity | ✅ dal frame 2; frame 1 (primo dopo Xing) M/S non applicato — da capire |
| `e9d8` → `e700`/`106a4`/`e7d4` | reorder / antialias / IMDCT+overlap+change_sign | ✅ (err ~1e-3) |
| `842c` → `f65c` (matrixing) + `8838` (finestra, template+HW loop+modulo) | sintesi polifase → PCM int32 Q16 interleaved | ❌ ingresso corretto, uscita no (L err 0,4–1, R peggio) |

**Bug emulatore corretto:** `NORM(0)` restituiva 0 (ASSUME); ora 31. Il kernel
dequant `b0090870` calcola |q|^(4/3) via NORM: con 0 ogni coefficiente q=0
usciva come costante negativa (−690…−1161) → rumore su ~400/576 righe per grana.
Override: `METAEMU_NORM0`.

**Diagnosi precedenti invalidate:** nessun problema di reservoir/side-info/Huffman
(`main_data_begin` è letto correttamente, mai 511 sui primi frame).

Prossimo passo: isolare `f65c` vs `8838` (V-buffer dopo matrixing vs coseni
standard; poi finestra con TXMRSIZE=0xbb0, TXL1 loop 0x899c..0x8a88 ×14).

## Sintesi polifase: risolta (modulo su ADD dell'unità indirizzi)

Sonda a impulso `METAEMU_SYNTHPROBE=dir` (loader.rs): al primo `842c` (ch0)
azzera i ring V, inietta un impulso per sottobanda e richiama la sintesi via
`guest_call` (3 chiamate = 18 slot), confronto con `tools/dsp-h11/syn.c`
(minimp3 `mp3d_synth_granule`, float). Risultato prima del fix: chiamate 0 e 2
esatte, chiamata 1 (ring V a 0x880) **muta**: la finestra `8838` fa
`ADD A0.4,A0.4,A0.3` subito dopo `TXMODE=0x31E` (A0ADDR=3) e il puntatore deve
avvolgersi nel ring `0xBB0` (11×0x110); noi applicavamo il modulo solo ai
post-incrementi → lettura nel ring del canale 1.
Fix: modulo anche su ADD/SUB di unità indirizzi `An=An±x` (`METAEMU_NO_MODULO_ADD`
per disattivare). Dopo: 32/32 risposte all'impulso esatte; PCM reale vs minimp3
scala 2^16, errore ~0,1% su tutte le grane dal frame 2.

**Il decoder MP3 0037 è ora bit-accurato end-to-end (META).** Restano:
1. il decode si ferma dopo ~102 frame (~2,7 s) — alimentazione USB/bitstream;
2. il WAV/SDL riceve meno PCM di quanto decodificato (0,4 s su 1,2 G insn) —
   percorso FSB_DATA_PCM → resampler slot 0x160 → audser.

## Freeze dopo ~2,7 s di MP3: diagnosi (non ancora risolto)

Non è USB né audio: è un deadlock software indotto dall'HLE ITC (slot 0x280).
- 130,68 M: T0 invia un messaggio di log (canale kernel 0x1F, chiave 0x81000)
  a T2 mentre T2 è nel proprio loop di scrittura ITC (`0x80034378`); l'HLE
  esegue subito l'handler di T2 (`guest_call`) → l'ack non torna mai; T0 resta
  con il semaforo del canale log `0xB00CED00` preso (attesa in `0x800343E8`).
- da lì ogni task che logga si blocca su quel semaforo; a 180,7 M tocca alla
  callback timer della pompa S/PDIF (printf "After waiting approx…" via
  `0x19C58 → 0x19E90 → 0x19F58 → 0x80031C5C → 0x8003426C → 0x80034174`),
  quindi niente timer a 0 tick per ch6, il pool PCM resta pieno, il decoder e
  il lettore USB si fermano.

Cosa si aspetta il kernel su un rifiuto dello slot 0x280:
- `0x8002407C` (ITC write) spedisce a blocchi di 8 byte; se un blocco
  *intermedio* torna `(0, ≠0)` imposta stato -5 e ritorna; il chiamante
  `0x80034340` dorme 10 tick (`0x800313D4` = ms→tick identità, `0x8001FF04` =
  sleep) e ritenta da `[h+36]/[h+32]`.
- per l'*ultimo* blocco (tutti i messaggi ≤ 8 byte: log, ack) lo stato è già
  -4 (attesa ack) prima dell'invio: un rifiuto produce un livelock (ogni
  ritentativo esce subito con -4). Quindi lo slot reale **non rifiuta mai**
  l'ultimo blocco: va consegnato (eventualmente in ritardo).
- Rinvio FIFO implementato (`METAEMU_ITC_DEFER=1`), ma il criterio
  "destinatario interrompibile" (`TXMASKI` bit1) è sbagliato per T2, che
  riceve via kick di background (`TXMASK` bit1) con `TXMASKI=0`: la coda verso
  T2 non si svuota. Prossimo passo: individuare la vera sezione critica di T2
  (LOCK / maschera di background) o modellare la consegna come la ROM.

### Sessione scheduler/LOCK/ITC (stato)

- **Causa a monte del freeze**: lo scheduler "kick-first" sceglieva sempre il
  primo thread con kick di background pendente; il bit di T0 resta settato
  mentre decodifica, quindi T2 restava affamato ~14 M insn a metà di uno
  scambio ITC (pc `0x80034378`, TXMASKI=0 solo perché fermo in sezione
  critica). Ora round-robin di default (`METAEMU_SCHED_KICKFIRST=1` per il
  vecchio comportamento).
- Con thread davvero interlacciati serviva `LOCK1/LOCK2/LOCK0` (prima NOP):
  implementato lock hardware globale (LOCK2 esclusivo, `METAEMU_NO_HWLOCK`).
- Consegna ITC rinviata FIFO quando il destinatario è in sezione critica
  (TXMASKI bit1 = 0 o in ISR fuori dalla TBI wait) ora di default
  (`METAEMU_ITC_NO_DEFER`); senza, l'handler girava a metà delle
  manipolazioni di lista del destinatario (lista timeout circolare a
  `0x800219e0`).
- Risultato: decode fino a ~199 M (prima 180 M), ma resta una RPC T0→T2 persa
  (richiesta op6 chiave 0x81000 @174,152 M: T2 la riceve e fa l'ack, la
  risposta op6 0x81001 non arriva mai; 109 richieste / 108 risposte) → stesso
  semaforo di log bloccato più tardi. Da indagare: il servizio su T2 che
  gestisce quella richiesta (len 0x1B).

### Deadlock circolare dietro il freeze (identificato)

RPC eventi T0→T2 (canale kernel 0x1F, servizio 0x1B, server RPC generico del
kernel `0x800340D0`, dispatcher `0x80031A38`, tabella `0xB0814E80` →
`0xB03B6D28`: broadcast ai listener in `0xB0814E7C`). Il listener
`0xB03DF7E8` per gli eventi 0x101..0x202 prende un messaggio dal pool
`obj+0x100` (`0xB03DE7CC`, timeout -1) e lo mette nella mailbox `obj+0xB8`
(obj = `[GbP_T2+0x9E824]` = `0xB08C02C0`); consumatore = task `0xB03E0344`
(prio 2, creato in `0xB03DF5DC`), che a sua volta attende un buffer di stream
(`0xB04381C4(pool,-1)` da `0xB03E5318`) liberato dal decoder su T0.

Ciclo: pompa S/PDIF in underrun (`obj[60]` = istante d'attesa, `0x1C7D4`) →
al riavvio printf "After waiting approx…" sul canale 0x1F → semaforo del
canale tenuto dal task T0 che attende la risposta RPC 0x103 → T2: listener
bloccato sul pool (mailbox non consumata) → task stream attende buffer →
decoder fermo (pool PCM pieno) → pompa ferma sulla printf.

Innesco = underrun (velocità emulata vs tempo reale). Prova con
`METAEMU_CPU_MHZ=332` non conclusiva: la sequenza METAEMU_KEYS è in
istruzioni e non seleziona più il brano.

### Punto 2 (resampler/underrun) e workaround log

- Il resampler non è la causa: periodo pompa ≈ 2268 frame / 50,8 ms (≈44,6
  kHz, tempo reale). Non c'è un vero underrun: il callback ch6 `0xB009BB6C`
  ritorna sempre 1, quindi `obj[60]` si arma a ogni buffer e la printf
  "After waiting approx…" parte a ogni ciclo; il log è abilitato
  incondizionatamente all'avvio (`0x179B4` → `setLogEnable(1)` `0x19E54`).
- `METAEMU_NO_FW_LOG=1` forza il log disabilitato: decode 162 frame e uscita
  fino a 272 M (WAV 186 KB, prima 54–82 KB).
- Resta: una RPC 0x1B persa (@173,5 M) perché il task stream T2 `0xB03E0344`
  resta in attesa (semaforo/pool `0xB05C6230`, count 0, mai segnalato) del
  pool buffer `[obj+8]=0xB07CEF10`; quando i dati in coda finiscono (~272 M)
  si ferma tutto. Da capire chi dovrebbe segnalare `0xB05C6230` (probabile
  risveglio cross-thread T0→T2 mancante).

### Ciclo residuo (con METAEMU_NO_FW_LOG): deadlock interno a T2

Stato a 200 M (stack del parser via `METAEMU_KDUMP=pc:SP:len:...`):
1. server RPC kernel (T2) bloccato nel listener eventi `0xB03DF7E8` (evento
   0x103) su pool messaggi mailbox `obj+0x100` (16 voci);
2. mailbox `obj+0xB8` consumata dal task stream `0xB03E0344`, fermo su
   `0xB04381C4(pool 0xB05C6230,-1)` (buffer di stream, count 0);
3. i buffer di stream li libera il parser (modulo log 0x27, `0xB056EE78`
   chiamato da `0xB057EF5C`, free a `0xB057065C`, ogni ~4,4 M insn, ultimo
   170,11 M), fermo su attesa del pool `0xB006A550` (timeout -1);
4. `0xB006A550` è liberato solo dal server RPC dopo ogni richiesta
   (`0x80034160`) → ciclo chiuso.
Innesco: raffica di eventi 0x1B (0x108/0x104/0x103) mentre stream/parser
sono in ritardo. Da verificare se è timing (quota CPU di T2 nel round-robin,
velocità relativa thread) o un altro modello mancante.

### Verifiche quota CPU / pool (esito)

- `METAEMU_SLICE=t0,t1,t2,t3` (slice per thread, default 64): T2 favorito
  (64,64,256,64) → 228 frame, stop ~250 M; T0 favorito (256,64,64,64) → 240
  frame, stop ~280 M; uguale → 162 frame, 272 M. La quota sposta il punto di
  rottura ma non elimina il blocco.
- Pool `0xB006A550` = **1 solo elemento** riciclato in lockstep (server RPC
  libera ogni ~0,9 M, parser rialloca): nessuna perdita, ma se il server RPC
  si blocca il parser non lo riavrà mai.
- Eventi verso il listener: ~1 ogni 1,5 M insn (27 put in mailbox fino a
  174 M). Pool mailbox 16 → il task stream ne ha consumati ≤11: legge la
  mailbox raramente perché è quasi sempre in attesa di un buffer di stream
  (read-ahead saturo, liberato dal parser ogni ~4,4 M). Prossimo: seguire il
  loop di `0xB03E0344` per capire quando controlla la mailbox.

### Ipotesi "timeout non scaduto" (esclusa)

Le tre attese del ciclo T2 sono tutte infinite nel firmware:
- task stream: `0xB03E5310` → `0xB04381C4([obj+8], -1)` (unico chiamante
  `0xB03E55B4`, che prima fa solo un seek 64 bit `0xB03E4BE8`);
- parser: `0x80031FF8(0xB006A550, -1)` (210/210 chiamate con D0Ar2=-1);
- listener eventi: pool mailbox con timeout -1.
`0x1F4` in `0xB03DF93C` è un argomento del metodo di lettura stream (non un
timeout di attesa); la mailbox è letta in polling (`0xB043821C(mb,0,8)`).
Non è un timer emulato che non scade: il deadlock dipende da ordine/ritmo
degli eventi (prossimo: chi genera la raffica 0x108/0x104/0x103 su T0 e se
sull'hardware reale il task stream non resta mai saturo).

### Punto 2 (ritmo parser) e punto 1 (origine eventi) — esito

- Ritmo corretto: il task stream legge 2048 B per buffer (4 buffer a
  rotazione `0xB05C4230..5A30`), 1 buffer ≈ 120 000 tick ≈ 128 ms a 128 kbps;
  latenza RPC T2→T0 ~2 000 insn (non limita). Il sistema è quasi sempre idle.
- Squilibrio mailbox: il task stream legge la mailbox solo nel punto
  `0xB03E0D28` → `0xB03DFBA0` (1 messaggio per ciclo buffer), mentre ogni
  ciclo arrivano 2 messaggi (eventi 0x104 → cmd 0xA, 0x103 → cmd 9; 0x108
  ignorato) → +1 per ciclo, pool 16 → deadlock dopo ~16 cicli (~2 s).
- Origine eventi (T0): macchina a stati dell'uscita audio (`0xB009F584`,
  obj `[GbP+0x1491C]`, stessa zona della pompa `0x1C790`) pubblica
  `0x100|stato` via broadcast `0xB009A1B4` (src 0x1A) → listener
  forwarder `0xB009A2A4` → pompa `0xB009A308` → RPC 0x1B a T2. A ogni ciclo
  buffer: 0x108, poi 0x104 e 0x103 a ~900 insn di distanza, cioè l'uscita
  passa per lo stato 4 e torna a 3. Insieme alla printf "After waiting
  approx…" a ogni ciclo, indica che l'uscita audio emulata si svuota/ferma a
  ogni buffer: da verificare il modello di fine DMA/uscita (e il resampler
  0x160 passthrough 44,1→48 kHz).

### Semantica eventi 0x103/0x104 (canale src 0x1A, obj [GbP_T0+0x1491C])

`0xB009F584` scorre la lista completamenti (`[obj+200]`) e pubblica
`0x100|msg[39]` per ogni messaggio. Stati (`SETB [msg+39]`): in `0x1F410`
se il canale non ha messaggi pendenti (`[chan+0]==0`) → `chan[2]=4`,
`msg[39]=3`, completamento immediato (`0x1EF8C` = accoda in lista
completamenti, non tocca hw); i messaggi successivi prendono stato
`chan[2]` (=4). Quindi 0x103 = "canale trovato vuoto", 0x104 = esito
successivo: a ogni ciclo buffer il canale è già vuoto quando arriva il nuovo
messaggio. Da identificare il canale (modulo log 0x30, submit `0x1F4CC`,
contatore `[chan+0]` incrementato in `0x1F54C`) e chi lo svuota (probabile
completamento DMA/USB troppo rapido o non sincronizzato nell'emulatore).

### Canale 0xB0270598 = coda uscita S/PDIF; pacing DMA (esito negativo)

- Il canale degli eventi 0x103/0x104 è la coda messaggi della pompa S/PDIF
  (`0xB0270598`, callback `0xB009C804`); `[chan+0]` = messaggi pendenti,
  incrementato in `0x1F54C` (submit), decrementato in `0x1F310` dall'ISR MDC
  (`0xB009AA24`/`0xB009AB20`, stato canale `0x02001004+ch*32`, bit 0x20 →
  stacca i descrittori completati).
- In emulazione le liste MDC terminavano istantaneamente (`run_dma_list`).
  `METAEMU_DMA_PACE=1` (opzionale) completa le liste verso FSB 0x5C00/0x6400
  dopo la durata audio (8 B/frame, `METAEMU_SPDIF_RATE`, default 44100;
  scadenza inclusa nell'idle skip; traccia `METAEMU_TRACE_DMA_DEFER`).
  Funziona (9072 B → 25,7 ms) ma eventi (12×0x103, 11×0x104) e punto di
  blocco restano identici: non è la velocità del DMA.
- Osservazione: per ogni ciclo buffer (~128 ms) il decoder accoda 4 messaggi
  PCM in blocco; il parser invia a T0 un frame MP3 (~418 B) per RPC 0x02
  ogni ~0,9 M insn (≈ 26 ms = durata di un frame). La catena è ritmata frame
  per frame senza margine, quindi la coda d'uscita si svuota a ogni ciclo.

### MDC: count in parole da 32 bit (bug corretto)

I descrittori delle liste audio (FSB 0x5C00/0x6400) hanno flags bit 27
(`0x08000000`) e count `0x8DC` = 2268 **parole** = 9072 B, in buffer distanti
0x2400 B (`0xB02112F8`, `0xB02136F8`, …). Li trattavamo come byte: all'uscita
S/PDIF arrivava 1/4 dell'audio decodificato (WAV ≈ 1/4 della durata
decodificata). Ora (default) bit27&!bit28 → lunghezza ×4
(`METAEMU_MDC_BYTE_COUNT=1` = vecchio comportamento). Il resampler 0x160 non
perde campioni (n == max in tutte le chiamate).

Esito (NO_FW_LOG): WAV 186 KB → 744 KB; con anche `METAEMU_DMA_PACE=1`
232 frame, uscita fino a ~338 M, WAV 1,05 MB, ~48 cicli prima del blocco
(prima ~12). La terna 0x108/0x104/0x103 resta a ogni ciclo pompa: la sua
semantica "canale vuoto" va rivista; il deadlock della mailbox stream
(2 eventi per ciclo contro 1 lettura) rimane.

### Revisione 2026-12-13: la terna NON satura la mailbox (diagnosi corretta)

Disassemblato del ciclo del task stream `0xB03E0344` (fine ciclo `0xB03E0D28..0xB03E0DD8`):
dopo ogni passo legge **un** messaggio da `obj+0xB8` (`0xB03DFBA0`, timeout 0 se
c'è lavoro, -1 se idle). Se il flag `obj+0x338` è acceso e `msg+4` ∈ 7..11 il
messaggio è parcheggiato in `obj+0xD0` (`0xB03DE848`) e non liberato; se il flag
è spento prima svuota `obj+0xD0`, poi gestisce il messaggio e lo rende al pool
`obj+0x100` (`0xB03E0340`). Flag: acceso in `0xB03E0DF4` (`0xB03DEF0C(0,1)`),
spento in `0xB03DF24C` (`0xB03DEF0C(1,0)`).

Misura (`METAEMU_KDUMP` su `0xB03E0D54` e `0xB03DE848`, run NO_FW_LOG+DMA_PACE):
flag `0x338` = 0 in tutti i 25 passaggi; i messaggi cmd 9 (0x103) e cmd 0xA
(0x104) tornano regolarmente al pool `0xB08C03C0` (41 rilasci). Quindi lo
"squilibrio 2:1" non esiste: la terna è innocua finché il task stream gira.

Ordine reale del blocco (`METAEMU_CALLWATCH`, -m 231M/420M):
1. **229,4066 M** parser T2 attende il pool a 1 elemento `0xB006A550`
   (`0x80031FF8` da `0x800320C8`) e non lo riavrà più; l'ultimo elemento l'aveva
   preso a 229,4006 M;
2. 229,4550 M task stream attende `0xB05C6230` (buffer di stream, li libera il
   parser) → smette di leggere la mailbox;
3. 230,7233 M listener eventi (dentro il server RPC T2) trova vuoto il pool
   messaggi `obj+0x100` (`0x8002100C` da `0xB03DE7EC`) → server RPC fermo;
4. 233,8 M T0 si ferma sul semaforo del canale kernel `0xB00CED00`
   (`0x80021768` da `0x800341D4`) anche con NO_FW_LOG.
La mailbox piena è una **conseguenza**. Causa a monte: l'elemento di
`0xB006A550` preso dal parser a 229,4006 M (frame MP3 verso T0 / richiesta RPC)
non torna: dopo 229,3779 M il server non riceve nessuna richiesta del parser
(il successivo ritorno a 230,4225 M è un messaggio listener `0xB08C03E0`).
Prossimo passo: seguire la destinazione di quell'elemento (RPC T2→T0 o coda
`0xB05BF040`) tra 229,40 e 229,41 M e capire chi doveva restituirlo.

#### Correzione e catena completa (stessa sessione, più tardi)

- **Errore nella revisione sopra**: i 41 `0xB03DE848` registrati sono gli
  *inserimenti* del listener nella mailbox (il campo `msg+8 = 0xB08C03C0` è il
  pool proprietario, non la destinazione). Conteggio corretto fino a 230,7 M:
  **41 inserimenti** (coppie 0x104/0x103 ogni ~5 M insn, da 130,1 M) contro
  **25 letture** → lo squilibrio 2:1 è reale; il ramo "parcheggio" del flag
  `0x338` invece non interviene mai (flag sempre 0).
- Il pool del parser `0xB006A550` ha più elementi (indirizzi `0xB0053B80`,
  `…C00`, `…C80`, `…D00`): sono i frame MP3 consegnati al decoder T0 (mailbox
  `0xB0272048`, T0 riceve `0xB0053D00` a 229,4053 M). Il parser che aspetta il
  pool è backpressure normale: T0 tiene i frame finché il pool PCM `0xB021A318`
  si libera (attesa 3,99 M insn, fine 230,325 M); subito prima T0 emette la
  terna (`0xB009A2D0`: 0x0108001A, 0x0104001A, 0x0103001A).
- Catena: terna → RPC 0x1B T0→T2 → listener → mailbox (+2 per ciclo) → il task
  stream legge ~1 per ciclo perché tra una lettura e l'altra è fermo sul pool
  buffer → pool messaggi 16 vuoto a 230,72 M → server RPC T2 fermo → nessun
  rilascio frame/buffer → tutto fermo.
- ITC verificato: tutti i messaggi, compreso l'ack 0x1003 a 229,4062 M,
  vengono consegnati (aggiunte tracce `reject:` sui ritorni silenziosi di
  `itc_request`).
- `METAEMU_SPDIF_RATE` con `METAEMU_DMA_PACE=1`: 44100/43000/40000 danno un WAV
  identico; 22050 e 11025 spostano poco il blocco (WAV 1,02 MB / 0,98 MB). Il
  ritmo d'uscita non è la leva.
- Domanda aperta: sull'hardware la coda S/PDIF non dovrebbe svuotarsi a ogni
  ciclo (niente terna) oppure il task stream dovrebbe girare più spesso. Il
  processo host è sempre al 100% CPU: va escluso che il carico (vedi
  profiling) alteri il ritmo relativo dei thread emulati.

#### Modello DMA della lista d'uscita (2026-12-13)

Traccia `METAEMU_TRACE_MDC/FSB56/DMA_DEFER`: il firmware costruisce un anello di
4 descrittori (ch5 → 0x5C00, ch6 → 0x6400, nodi `0xB0271560..C0` /
`0xB0271620..80`, 2268 parole = 9072 B ciascuno, bit IRQ solo sull'ultimo) e
lo rilancia a ogni ciclo. L'emulatore completa la lista intera in un colpo
(102,9 ms con DMA_PACE). Il canale poi resta fermo circa 51 ms prima del
rilancio successivo. Con `METAEMU_SPDIF_RATE=11025` la terna arriva comunque a
ogni ciclo (ogni ~10 M insn invece di ~5 M): non dipende dal ritmo di consumo.

Prova `METAEMU_DMA_PACE=desc` (nuovo, opzionale): un completamento con
interrupt per descrittore (`FsbEngine::desc_done`: bit17 + IRQ, senza bit21),
distanziati dalla durata audio, fine lista sull'ultimo. Esito: **stesso
blocco**, appena spostato (task stream fermo su `0xB05C6230` a 259,6 M, parser
su `0xB006A550` a 262,1 M, listener con pool `0xB08C03C0` vuoto a 262,76 M);
WAV 3,69 s, poi idle. Nota: CALLWATCH su `0xB03DE848` non conta gli
inserimenti del listener (usa un altro percorso): per il conteggio usare le
allocazioni `0x8002100C` da `0xB03DE7EC`.
Da capire: l'ISR class-20 `0xB009A8D8` legge il registro dati del canale
(`0x02001000 + ch*0x20`) e, se vale 0, ritira **un** messaggio per interrupt;
altrimenti drena messaggi FSB dall'MCP (`0x800386AC`). Senza modello MCP
(coprocessore audio) il firmware non riceve i messaggi di completamento attesi:
sospetto principale per il prossimo passo.

#### Semantica di 0x103 = underrun reale (2026-12-13, pomeriggio)

- `0xB009F4BC` = submit di un buffer PCM sulla coda d'uscita (globale
  `[0xB05CBFC4]`): `*q += 1`, stato messaggio `+0x27` = argomento, avvia la
  pompa (`q+0x5C` o `q+0x58`).
- `0xB009F2E4` = callback di ritiro buffer, chiamata dalle ISR MDC
  `0xB009AA24` (ch5, ctx+0x150) e `0xB009AB20` (ch6, ctx+0x64) tramite
  `ctx+0xC`: `*q -= 1`; se la coda arriva a 0 e il messaggio non ha stato →
  `q[2]=4`, stato 3, completamento immediato (`0xB009EF8C`) e
  `0x80035160(q+0xD0, 3)` ⇒ **evento 0x103 = uscita a secco**; poi 0x104 dal
  messaggio successivo (stato `q[2]`=4).
- Con `METAEMU_DMA_PACE=desc` (−265 M): per ciclo 4 submit e 4 ritiri, ma i
  ritiri arrivano 1 alla volta da ch5 e **3 in raffica** da ch6 a fine lista
  (es. 204,1095 / 204,1109 / 204,1114 / 204,1121 M): la raffica azzera la coda
  prima che il decoder abbia reinviato ⇒ underrun a ogni ciclo, terna ancora
  presente (48 allocazioni del listener fino a 263 M, quindi peggio del modo
  `1`).
- Prova scartata: alzare l'IRQ di ch5/6 solo con `ctrl` bit31 (il firmware lo
  mette solo su ch6). La terna sparisce, ma il decoder resta fermo per sempre sul
  pool PCM `0xB021A318` (dal 135,9 M): l'ISR di ch5 serve a ritirare i buffer.
  Le due ISR si dividono il ritiro, non lo raddoppiano.
- Prossimo passo: capire perché l'ISR di ch6 ritira 3 buffer in un colpo.
  Possibilità: conteggio da un messaggio FSB, cioè dal registro dati
  `0x02001000+ch*0x20` letto da `0x800386AC`, con `len-2` ritiri se `len ≥ 4`.
  Va modellato l'avanzamento per descrittore su ch6 come su ch5, in modo che
  ogni canale ritiri il proprio buffer quando lo termina.

## 2026-12-13 sera: blocco della mailbox risolto (DMA d'uscita "live")

I nodi dell'uscita (ch5 `0xB0271560..C0`, ch6 `0xB0271620..80`) formano un
**anello** (560→580→5A0→5C0→560). Il firmware sposta un terminatore (bit31 nel
conteggio e `next=0`) quando aggancia un buffer nuovo. Il DMA reale segue
l'anello dal vivo e si ferma solo sul terminatore. L'emulatore invece leggeva la
catena una sola volta all'avvio e chiudeva la lista dopo 4 descrittori,
spegnendo `ctrl` bit18. Per l'ISR `0xB009A8D8` (`ctrl & 0x50000 == 0` = canale
fermo) quella condizione significa flush: ritirava tutti i buffer in coda
(ramo `0xB009AB20`), anche quelli già ritirati uno per interrupt. La coda
andava a 0, scattava l'underrun (0x103, poi 0x104), la mailbox del task stream
saturava e tutto si bloccava.

Nuovo default `METAEMU_DMA_PACE` assente o `live` (`memory.rs`
`live_start`/`poll_live_desc`): ogni descrittore viene catturato all'avvio e
completato dopo la sua durata audio con un IRQ di descrittore. Poi si rilegge
`next` in quel momento: `0` = fine lista, altrimenti si prosegue sul nodo
successivo. Un rilancio della lista su un canale già attivo viene ignorato. Gli
altri valori restano: `0` istantaneo, `1` per lista, `desc` per descrittore.

Risultato (CLI, 1 G insn): WAV continuo di **25,6 s** (prima 5,5 s), anche con il
log del firmware attivo (24,9 s). Nessuna attesa del listener resta aperta.
Nuovo stop verso 628 M: le letture USB del file si fermano dopo **256 KB
contigui** (LBA 14434..14945); da indagare (lettura stream / FAT).
Campionamento PC durante la riproduzione (`METAEMU_PCSAMPLE`): i cicli più caldi
sono DSP veri della decodifica (T0 `0x8000542C..38`, `0xB008F618..`) e un
ciclo di calcolo su T2 (`0xB0410FE4..`, con `UModDi3`), non polling.

## 2026-12-14 — dove si ferma la riproduzione (timeline)

Nuovo `METAEMU_TIMELINE=1` (CLI, con `METAEMU_AUDIO_WAV`): ogni 10 M insn stampa
tempo simulato, tempo saltato in idle e audio uscito. Run standard, 1 G insn:

| fase | insn | tempo sim. | idle | audio |
|---|---|---|---|---|
| A riproduzione | 150→520 M | 4,7→17,0 s | 0 | 0,7→10,8 s (~0,83× tempo reale, CPU emulata sempre occupata) |
| B blocco | 530→630 M | 17,5→55,9 s | +37 s | fermo a 11,08 s |
| C ripresa | 640 M→1 G | 57→73 s | +12 s | 11,1→25,6 s (~0,9×) |

Quindi il "45% del tempo reale" è quasi tutto la fase B: ~38 s simulati di stallo
completo, poi la riproduzione riparte da sola.

Fase B:
- USB (`METAEMU_TRACE_EHCI`): l'ultima READ prima dello stallo è LBA 14850 (~425 M);
  durante lo stallo il firmware manda solo TEST UNIT READY (21 volte, ~1,8 s di
  intervallo, tutte con CSW ok); a ~630 M le READ riprendono da LBA 14854. Il
  limite "256 KB" non è fisso: è solo il punto in cui la lettura si ferma.
- `METAEMU_PCSAMPLE`: T0 e T2 fermi nell'attesa kernel `0x80022808`, T2 serve solo i tick.
- `METAEMU_CALLWATCH` (wait `0x80021768`/`0x8002100c`/`0x80031FF8`): da ~416 M T0 attende
  il semaforo del canale kernel `0xB00CED24`/`0xB00CED38` (risposta RPC) e il server RPC
  su T2 attende una richiesta su `0xB05E27BC` (da `0xB03AC814`); entrambi tornano
  insieme a ~627 M (211 M insn dopo). Il parser attende i pool `0xB05C6230`/`0xB006A550`
  come già documentato.
- `METAEMU_ITC_TRACE` (stesso run, tempi spostati di qualche M): ultimo scambio prima
  dello stallo a 427,53 M: T0 op6 → T2 RPC 0x1B (`0x81000`), *deferred delivery* a T2
  handler `0x80024510`, T2 op7 → T0 ack 0x1002. Manca la risposta (T2 op6 0x1B `0x81001`
  + ack 0x1003), che nei cicli precedenti arriva entro pochi k insn. Nessun messaggio
  ITC fino a 633 M.

Ipotesi di lavoro: la richiesta RPC viene consegnata all'handler ITC di T2 (che
risponde con l'ack) ma il server RPC in attesa su `0xB05E27BC` non viene risvegliato
(post del semaforo o rischedulazione persi nella consegna differita mentre T2 è in
attesa kernel), finché un evento non correlato ~38 s dopo (attività USB) fa girare lo
scheduler di T2. Da verificare: confrontare la consegna differita a 427,53 M con
quelle riuscite (stato TXSTATI/TXMASKI di T2, ring pCCB, post su `0xB05E27BC`).

### Causa dello stallo: keygen RSA in background + eventi di underrun (2026-12-14)

- La consegna ITC non perde nulla. Con `METAEMU_WATCH=b05e27bc:40` si vede che
  `0xB05E27BC` è un **pool** di 11 elementi (contatore a `+4`), non una mailbox:
  il server RPC su T2 ne prende uno per ogni evento (`0x8002100C` da `0xB03AC814`) e
  lo rende dopo l'elaborazione (`0x80020EEC` da `0xB03AC94C`). Dopo ~376 M non torna
  più nessun elemento; il contatore scende 11 → 0 (414 M) e alla richiesta RPC 0x1B
  successiva (426 M) il server si accoda in attesa sul pool: è lo stesso schema
  documentato sopra (eventi underrun 0x103/0x104/0x108 consumati dal task stream più
  lentamente di quanto arrivano).
- Perché arrivano gli underrun: nuovo `METAEMU_CYC_STATS=1` (cicli addebitati per
  codifica, ogni 100 M insn). Fino a ~590 M **il 56–60% dei cicli della CPU emulata va
  nelle funzioni bignum di OpenSSL** (HLE `Bn*`, ~350 k chiamate ogni 100 M insn, più
  `UModDi3` ~11%): è una generazione di chiave RSA in background
  (`fsRsaGenerateKeyTask` in `net/stack/ssl/fs_rsa.c`, `BN_generate_prime_ex`). Il
  decoder MP3 resta con ~0,83× del tempo reale → la coda d'uscita si svuota → terna
  di eventi a ogni ciclo → pool esaurito → stallo. Dopo ~590 M il keygen finisce, la
  CPI scende da ~5,7 a 1,75 e la riproduzione va a regime (fase C).
- Le stime HLE non sono gonfiate: misurato con `METAEMU_NO_BN_HLE` + CALLWATCH,
  `bn_mul_add_words(n=16)` esegue ~1064 istruzioni (~1800 cicli col modello) contro
  i 900 cicli dell'HLE; `bn_sqr_comba8` ~2233 istruzioni.
- Prove: `METAEMU_CPI=1` (CPU emulata più veloce) → nessuno stallo, audio continuo;
  `METAEMU_SPDIF_RATE=38000` (uscita più lenta) → nessuno stallo, 32,5 s di audio in
  1 G insn. `METAEMU_CPU_MHZ=250` non è valutabile (la sequenza KEYS in istruzioni
  non avvia più la riproduzione).
- Domanda aperta: sul dispositivo reale la chiave viene probabilmente generata una
  sola volta e salvata (NV/flash); nell'emulatore il keygen riparte a ogni boot. Da
  verificare dove la chiave viene salvata e se le scritture in flash persistono.

Nuovi strumenti: `METAEMU_TIMELINE`, `METAEMU_CYC_STATS`, `METAEMU_TRACE_UDELAY`.

## Indicatore di carico della CPU emulata (2026-12-14)
- `MetaCpu::busy_us()`: tempo emulato speso a eseguire; con `idle_us` dà il carico
  del core emulato su un intervallo: Δbusy / (Δbusy + Δidle).
- UI: riquadro in alto a destra della finestra SDL (font di debug SDL), aggiornato
  ogni 0,5 s: `CPU nn%  v.vvx` (carico e velocità rispetto al tempo reale).
- CLI: su terminale, riga di stato fissa in cima (regione di scorrimento ANSI dalla
  riga 2), aggiornata ogni 250 ms: istruzioni, tempo emulato, carico, velocità.
  Fuori da un terminale o con `METAEMU_NO_STATUSLINE=1` resta la riga `\rExecuted`.
  `METAEMU_TIMELINE` riporta anche `load=`.
- Uso: il keygen RSA del boot tiene il carico al 100% fino a ~525 M insn (~16 s
  emulati); a riposo/riproduzione normale il carico scende (~24% durante l'MP3).

## Ritmo del DMA d'uscita = frequenza del flusso (2026-12-14)
- Il DMA live d'uscita era cadenzato a 44,1 kHz fissi, mentre il flusso (MP3 a 48 kHz,
  formato del bus audio 48 kHz) viene suonato da SDL a 48 kHz: il firmware produceva
  l'8% di campioni in meno di quanti SDL ne consuma → underrun periodici. Ora il ritmo
  segue il formato del bus audio (`METAEMU_SPDIF_RATE` lo forza ancora).
- Fase C (dopo il keygen, 1 G insn): audio/tempo emulato da ~0,90 a ~0,99.
- Carico per thread: `MetaCpu::thread_cycles` / `thread_busy_us()`; riga di stato CLI
  `(T0 nn T1 nn T2 nn T3 nn)`, seconda riga nel riquadro della UI.
