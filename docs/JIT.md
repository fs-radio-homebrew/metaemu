# JIT a blocchi per metaemu (Cranelift)

Stato: **avviato** (2026-12-13). Toolchain in posizione (feature `jit`, attiva
di default, crate Cranelift 0.138, compila per Linux e `x86_64-pc-windows-gnu`).
Nessun codice generato ancora in uso.

## Perché

Durante la riproduzione MP3 (0037) la CPU emulata esegue circa 163 M
istruzioni per secondo simulato, quasi senza idle. L'interprete fa circa 8–9 M
istruzioni al secondo, quindi è circa 19 volte sotto il tempo reale. Il profilo
host è piatto (voce massima 3,6%): l'overhead è distribuito sul dispatch per
istruzione e non si elimina con ritocchi locali.

## Carico da coprire (`METAEMU_TMPL_STATS=200000000`, 20 M insn di riproduzione)

| Famiglia | Quota |
|---|---|
| Alu/Gp (MOV 8,7 ADD 8,0 SUB 3,4 AND 2,1 OR 1,8 MOVT 1,2 …) | 28,2% |
| GetSet/Gp (GETD 7,2 SETD 3,5 SETB 2,3 GETB 1,2 …) | 16,2% |
| Dtemplate/Dsp (T1 6,7 T0 1,2 T3 1,2 T2 0,9) | 11,0% |
| Branch/Gp (BR, Bcc) | 9,7% |
| MovU2U/Gp | 7,4% |
| Cmp/Gp (CMP 5,7 TST 0,9) | 6,8% |
| GetSetExt/Gp (GETD/GETL/SETD estesi) | 6,7% |
| Dalu/Dsp | 5,4% |
| Shift/Gp | 2,9% |
| Callr, Bitop, MgetMset, Jump, Swap, … | ~5% |

Primo obiettivo: Alu, MovU2U, Cmp, Shift, GetSet(Ext), Branch e Callr GP, circa
il **78%**. DSP (16,5%) e tutto il resto restano all'interprete (ibrido).

## Disegno

- **Blocco** = sequenza di istruzioni GP supportate a partire da un PC, chiusa
  da un salto o da un'istruzione non supportata. Non entra in un blocco un PC
  "speciale": hook (`pc_filter`), breakpoint, voci HLE (`hle.pc_bits`), stub ROM
  `0x80001FFC..0x80002314`, intercettazioni ROM (`0x80002264`, `0x8000227C`,
  `0x800022F4/8`, …), ritorni CALLWATCH/KDUMP.
- **Funzione generata**: `extern "C" fn(regs: *mut RegisterFile, ctx: *mut
  MetaCpu) -> u32`. Opera sui registri in memoria (load/store per campo, offset
  da `memoffset`), con gli accessi a memoria tramite helper `extern "C"` che
  chiamano `Memory::read32/write32`. Così MMIO, DMA e il contatore `code_gen`
  restano esatti. Ritorna il numero di istruzioni eseguite; il PC finale va in
  `regs.pc`.
- **Cache**: per PC, validata come la cache delle istruzioni (`code_gen` della
  pagina e `code_epoch`). Si compila dopo N esecuzioni del blocco (hotness).
- **Tempo e scheduler**: un blocco non supera `slice_left` né il prossimo
  confine dei timer. Dopo il blocco si sommano i cicli (`insn_cycles` per
  istruzione, calcolati alla compilazione) e si eseguono
  `tick_timers`/`check_triggers`/IRQ come dopo un passo. Il timing cambia di
  poche istruzioni (come `METAEMU_IRQ_BATCH`).
- **Fallback**: `METAEMU_NO_JIT=1` disattiva; un blocco con istruzioni non
  supportate ricade sull'interprete istruzione per istruzione.

## Validazione (scelta: solo WAV)

WAV della riproduzione su 700 M–1 G istruzioni: continuo, stessa durata e
contenuto confrontabile con l'interprete. Il byte-per-byte non è garantito,
perché il raggruppamento dei timer sposta l'interleaving dei thread. Più il
tempo simulato e l'elenco `[HLE]`.

## Passi

1. ✅ Toolchain Cranelift (Linux + Windows), istogramma dei template.
2. ✅ Block runner (`step` = `step_prologue` + `step_body`; `fast_run`
   prosegue fino a 64 istruzioni del thread attivo finché i PC non richiedono
   la gestione completa per PC). Default attivo, `METAEMU_NO_JIT=1` lo spegne.
   −21% sul test da 120 M; MP3 25,52 s continui contro 25,56 s
   dell'interprete.
3. 🟡 Codice nativo (Cranelift) per trace lineari di ALU GP coperte
   (`jit::alu_op`: ADD/SUB/AND/OR/XOR/MOV/MOVT/MB/MT, incondizionate, senza
   flag, destinazione D0/D1, sorgenti D0/D1/A0/A1). Compilate dopo 50
   passaggi, da 2 a 32 istruzioni nella stessa pagina, invalidate da
   `code_gen`/`code_epoch`; dopo la trace si aggiornano contatori, cicli e
   fetta e si eseguono i polling periodici saltati. `METAEMU_NO_JIT_NATIVE=1`
   le spegne. Nessun codice nativo finché restano eventi `METAEMU_KEYS`.
   Copertura reale: **8%** (boot, 120 M) e **6,7%** (riproduzione, 1 G): le
   sequenze di sole ALU sono lunghe 2–3 istruzioni, quindi nessun guadagno
   misurabile. WAV MP3 invariato (25,52 s, 0 buchi).
   **Estensione (stessa sera)**: `jit::decode` copre anche le ALU con S (flag
   ZNCV in `ct[2]` come `flags_add/sub/logic`), CMP/TST, shift
   LSL/ASL/LSR/ASR (flag solo nella forma immediata) e un salto finale (`Bcc`
   sui flag, `BR`/`B<cc>R` su TXRPT); la funzione restituisce il PC
   successivo, e i cicli tengono conto di salto preso o no. Copertura: **42%**
   sul boot (120 M, −12% di tempo) e **22%** in riproduzione (1 G), dove però il
   tempo non cambia (143 contro 141 s): il costo fisso per trace (ricerca,
   contatori, polling) pesa quanto il guadagno sulle trace corte. WAV MP3
   25,49 s continui.
   Prossimo: load/store GP (GetSet/GetSetExt, circa 23%, tramite helper
   `extern "C"` su `Memory`), MovU2U; trace oltre i salti non presi
   (superblocchi); meno lavoro fisso per trace.
   **Load/store (14/12)**: `Op::Mem` copre GETx/SETx GP (`Enc::GetSet`,
   registri D0/D1/A0/A1 senza PC né RD) tramite gli helper `jit_ld`/`jit_st`
   (`cpu.rs`). Questi accedono solo a RAM semplice: indirizzo ≥ 0x80000000,
   allineato, senza periferica, senza watch o tracce di scrittura. Altrimenti
   la trace esce *prima* dell'istruzione, ripristinando la base delle GET, e
   restituisce (eseguite << 32) | PC, così l'interprete la esegue. Ordine come
   `exec_get_set`: nelle GET prima la base, poi la destinazione. Cicli
   dell'uscita anticipata da `Trace::prefix`. `METAEMU_JIT_NO_GET` /
   `METAEMU_JIT_NO_SET` per la diagnosi.
   Risultati: boot 120 M **66%** nativo; riproduzione 1 G **37%** nativo,
   **127 s contro 143 s** (−11%), WAV 25,52 s continui.
   Nota timing: senza `METAEMU_KEYS` (quindi codice nativo dal boot) il test
   da 120 M arriva a 1,688 s simulati invece di 0,763 (circa 1 s di attesa in
   più). Bisezione: basta la trace `MOV, MOV, SETD [D1Ar1],D0.4` in
   `0x80038340..48` (driver FSB della ROM). Semantica e scrittura sono
   identiche: anche con la `st()` dell'interprete il risultato non cambia.
   Cambia solo di poche istruzioni il momento in cui si servono gli
   interrupt; lo stesso effetto (1,696 s) si ottiene senza JIT con
   `METAEMU_IRQ_BATCH=64`. È una sensibilità al timing del boot, non un errore
   di traduzione, e non tocca la riproduzione.
4. GetSet/GetSetExt via helper di memoria; Branch/Callr come uscita del blocco.
5. Attivazione di default dopo la validazione sul WAV; poi DSP se serve.

   **Superblocchi e copertura (14/12 mattina)**: salti condizionati interni come
   uscite laterali (tabella `Trace::taken` per i cicli); `MOV` tra unità
   semplici con codice condizione (`select`); ALU sulle unità indirizzi
   (ADD/SUB/MOV/MOVT, incluso CPC) fuori dal caso con modulo di
   `exec_alu`; `GetSetExt` (base n 0/1, offset a 12 bit scalato, senza
   aggiornamento della base) su `Op::Mem`. `METAEMU_JIT_MISS_STATS=1` mostra
   cosa resta interpretato nei blocchi.
   **Costo di compilazione**: con soglia 50 la riproduzione compilava 20.669
   trace in 300 M istruzioni, e il nativo era *più lento* (41 contro 36 s).
   Soglia portata a 1000 (`METAEMU_JIT_HOT`): 3.665 trace, 33–34 s contro
   36–37 s. Aggiunta la rivalidazione per parole dopo una scrittura nella
   pagina (0 casi osservati, costo nullo).
   Risultato su 1 G istruzioni di riproduzione: 48% nativo, 9.290 trace,
   **113 s** (solo block runner 141–143 s), WAV 25,52 s continui.
   Misure: la VM varia del 10–15%; confrontare acceso e spento alternati
   (`/tmp/pb.sh`, 300 M) e usare il minimo.
   Interpretato restante in riproduzione (prima di `GetSetExt`): template DSP
   ~17%, DSP ALU ~8%, CALLR/JUMP/MSETL/SWAP ~8%.
   **Chiamate e blocchi multipli (14/12)**: `Call` (CALLR), `Jump`
   (JUMP/CALL a registro), `Swap` (tra registri dentro la trace; con il PC è
   chiamata o ritorno e chiude la trace con il PC calcolato come in `exec`),
   `Multi` (MGETx/MSETx: `jit_range` verifica prima che tutto il blocco sia RAM
   semplice, quindi niente esecuzioni parziali; escluso MGET che sovrascrive
   la base). Riproduzione 1 G: **109 s**, 50,5% nativo, 69.000 rivalidazioni
   per parole, che evitano altrettante ricompilazioni. 300 M alternati: nativo
   32,6 s contro 36,2 s senza (il nativo parte dopo lultimo
   **Chiamate e blocchi multipli (14/12)**: `Call` (CALLR), `Jump`
   (JUMP/CALL a registro), `Swap` (tra registri dentro la trace; con il PC è
   chiamata o ritorno e chiude la trace con il PC calcolato come in `exec`),
   `Multi` (MGETx/MSETx: `jit_range` verifica prima che tutto il blocco sia RAM
   semplice, quindi niente esecuzioni parziali; escluso MGET che sovrascrive
   la base). Riproduzione 1 G: **109 s**, 50,5% nativo, 69.000 rivalidazioni
   per parole, che evitano altrettante ricompilazioni. 300 M alternati: nativo
   32,6 s contro 36,2 s senza (il nativo parte dopo l'ultimo
   `METAEMU_KEYS`, 126 M).
   **DSP e chiamate all'interprete (14/12)**: ALU/shift DSP semplici in
   codice nativo (H11, D0–15, forme duali; WAV identico al 100% campione per
   campione). Le istruzioni template/DSP/bitop non tradotte entrano nella
   trace come `Op::Interp`, chiamata a `jit_exec` che esegue esattamente
   `exec()`; un redirect o un errore esce dalla trace con lo stato corretto
   (`METAEMU_JIT_NO_INTERP=1` le esclude). WAV identico al 100%; in velocità è
   neutro (il costo è dentro `exec` per i DSP).
   Profilo in riproduzione con il JIT attivo: `fast_run` 20%, `step_prologue`
   12%, `exec` e funzioni DSP circa 25%, `hle_scan` 3,8%, codice generato
   trascurabile. Tolta una `std::env::var("METAEMU_TMPL_IDX")` letta a ogni
   template: 300 M in 31,25 s (prima 33,2).
   Nota operativa: sulla VM `/tmp` è un tmpfs da 1,7 GB; le build di prova in
   `/tmp/t*` lo riempiono (build fallita per "spazio esaurito").

## 2026-12-14 — cache negativa + loop hardware TXL nelle trace
- `jit_fail`: cache negativa dei PC non compilabili (guadagno non misurabile da sola).
- Le trace possono ora chiudersi sulla fine di un loop TXL1/TXL2: il loop-back (decremento
  contatore, salto a inizio) è applicato in `jit_try_native` come in `step_body`.
  La build taglia la trace allistruzione di fine loop.

## 2026-12-14 — cache negativa + loop hardware TXL nelle trace
- `jit_fail`: cache negativa dei PC non compilabili (da sola non dà un guadagno misurabile).
- Le trace possono chiudersi sulla fine di un loop TXL1/TXL2. Il loop-back (decremento del contatore e salto all'inizio) è applicato in `jit_try_native` come in `step_body`; la build taglia la trace sull'istruzione di fine loop.
- Lo slice dello scheduler può essere superato di n-1 istruzioni (`METAEMU_JIT_STRICT_SLICE=1` lo vieta).
- 300 M: 31,25 s → 28,7–29,8 s. 1 G: 95 s (prima ~109–114 s). WAV identico al 100% (25,59 s, nessun buco).

## 2026-12-14 — ALU GP condizionate native
- `Op::Alu` ha il campo `cc`: ADDNE/SUBEQ/ANDcc... (bit26) compilate con `select` sul registro di destinazione.
  Coperte la forma immediata a 8 bit (senza `ca`) e quella a registri (unità di destinazione nei bit 8..5); escluse quelle con setf e major 8/6. `METAEMU_JIT_NO_CALU=1` le disattiva.
- 300 M: 28,7 → 28,35 s. 1 G: 95 → 85 s. WAV identico al 100%.

## 2026-12-14 — diagnostica e limite non legato alla CPU
- Allocazione per esecuzione eliminata in `exec_tmpl_h11` (Vec → slice) e `crossed()` senza divisioni per le potenze di due: 300 M 28,35 → 27,6 s.
- Nuove variabili diagnostiche: `METAEMU_JIT_MISS_PC` (PC interpretati più frequenti, con stato trace/hot/fail), `METAEMU_JIT_BUILD_DBG` (motivo del rifiuto alla compilazione), `METAEMU_JIT_WHY` (motivi per cui `jit_try_native` non esegue codice nativo).
- Il boot (fino all'ultimo evento KEYS, ~126 M) resta tutto interpretato per via di `keys_until` (119 M insn). Senza KEYS (UI) il boot usa il JIT.
- Dopo il boot è interpretato solo ~14% (83 M su 573 M); i miss residui sono codice freddo e il codice ROM di context switch 0x80022778.. (RTH/RTI, MOV di registri di controllo).
- **Limite non di CPU**: su 1 G istruzioni il tempo simulato è 56,6 s, di cui 50,5 s saltati in idle, ma il WAV contiene solo 25,7 s di musica (11 s a 620 M). Il firmware produce audio a ~45% del tempo reale *anche con CPU host infinita*: passa la maggior parte del tempo simulato in idle in attesa di qualcosa (lettura USB / ritmo DMA / MDC). Nella UI, dove l'idle è tempo reale, questo da solo basta a causare gli skip.

## 2026-12-14 — divisione a 64 bit nel prologo
- `step_prologue` eseguiva `instruction_count % irq_batch` (divisione u64 a runtime) a ogni istruzione: 41% del tempo del prologo. Con `irq_batch` potenza di due (default 8) ora è una maschera.
- 300 M: 27,6 → 26,3–26,9 s. 1 G: 79 s. WAV identico al 100%.
- `DspSkip`: gli ingressi HLE sono registrati solo se lo skip può scattare (non con H11, default).

## 2026-12-14 — concatenamento delle trace (`jit_chain`)
- Misura preliminare (`METAEMU_JIT_WHY`, 1 G): 98 M chiamate native con media ~7,3 istruzioni per trace; 69 M tentativi su PC nella cache negativa, 13 M su PC freddi.
- Dopo una trace nativa, `jit_chain` esegue direttamente le trace successive dello stesso thread senza prologo, entro la finestra di 64 istruzioni. Lo slice è consumato come farebbe il prologo, i cicli dell'intera catena vanno in `pending_cycles` (il TXTIMER li vede al prologo successivo). La catena si ferma su redirect/errore, trigger pendente su qualsiasi thread, lock hardware, soft reset, PC che richiede il percorso completo o PC senza trace valida. `METAEMU_JIT_NO_CHAIN=1` la disattiva.
- 1 G: 80 M trace concatenate su ~98 M; 79 → 77 s. 300 M: 26,3 → 26,2 s. WAV identico al 100%.
- Il guadagno è piccolo perché ogni anello paga ancora i controlli di `jit_try_native`; il resto del tempo è nel percorso interpretato (243 M istruzioni, di cui 119 M nel boot con KEYS).

## 2026-12-15 — Interp generico nelle trace (opt-in)
- `METAEMU_JIT_INTERP_WIDE=1`: le istruzioni non coperte di tipo Shift, Cmp, GetSet,
  GetSetExt e ALU (non condizionate, major != 8) entrano nella trace come chiamata a
  `exec()` invece di spezzarla. Contenuto del WAV identico (1 G insn).
- Escluse: le forme condizionate (la condizione è valutata in `step_body`, non in
  `exec`: eseguirle in trace le rende incondizionate) e le ADD/SUB dellunità

## 2026-12-15 — Interp generico nelle trace (opt-in)
- `METAEMU_JIT_INTERP_WIDE=1`: le istruzioni non coperte di tipo Shift, Cmp, GetSet,
  GetSetExt e ALU (non condizionate, major != 8) entrano nella trace come chiamata a
  `exec()` invece di spezzarla. Contenuto del WAV identico (1 G insn).
- Escluse: le forme condizionate (la condizione è valutata in `step_body`, non in
  `exec`: in trace diventerebbero incondizionate) e le ADD/SUB dell'unità indirizzi
  (major 8): con queste il PCM diverge da 0,33 s, causa ancora da capire.
- Velocità non misurabile (VM condivisa con un'altra compilazione): resta opt-in.
- Riproduzione dopo il keygen: interpretato ~13%; PC caldi non compilabili nel decoder
  (`0xB008F8E8`, `0xB03B2DF8`) e collisione dell'indice diretto a 16 bit della cache
  trace tra `0xB008F848` e `0xB040F848`.

## 2026-12-15 — fase di riproduzione: dove va il tempo
Misura: `/tmp/pc.sh` (tempo emulato / tempo reale tra 650 M e 990 M insn, dopo il keygen).
- Base 0,55× → ADD/SUB unità indirizzi native (`AddrMod` + helper `jit_mod` per il wrap
  modulo, forme condizionate dell'unità A) 0,58× → trace prese per riferimento invece
  che copiate 0,59× → self-loop nativi (`METAEMU_JIT_LOOP_BUDGET`, default 256 insn)
  0,59×. Il PCM resta identico.
- `METAEMU_JIT_TOP=1` (+`_DIS`): trace più chiamate dopo 650 M. In cima ci sono cicli
  di 2–4 istruzioni: `0xB008F618..1C` (TXL2 di due template DSP `T1`, 16% delle
  chiamate), `0x8000542C..38` (memset ROM con BR, 14%), `0xB008F51C` (T0/T1).
- Profilo `perf` della sola riproduzione: `exec_tmpl_h11` 16% + `dsp_ram_addr_h11`,
  `h11_read`, `h11_write` ~8%: l'esecuzione dei **template DSP** (interpretati dentro
  le trace via `jit_exec`) è ora il costo principale; il resto è distribuito
  (`jit_try_native`/`fast_run` ~22%, accessi memoria/registri ~15%).
- Ridurre ancora i costi per chiamata non sposta la velocità: per il tempo reale
  servirebbe compilare i template DSP (specializzando sulla definizione `tdef`
  corrente, con guardia a runtime).

## 2026-12-15 — template DSP: misura e micro-ottimizzazioni
- `METAEMU_TMPL_DEF_STATS=1` (dopo 650 M): 66 definizioni distinte; l'~80% delle
  esecuzioni è `MUL` duale con caricamento dalla pipeline di lettura (RD), un operando
  nei registri D (8/9), uno nella DSP RAM (codici 18/26) e accumulo nell'accumulatore
  (definizioni `60a16392`, `60a92392`, `31346312`, `30342112`, ...): è il MAC del filtro
  di sintesi MP3.
- Accessi alla DSP RAM a parola (`dram_rd`/`dram_wr`, niente modulo per byte), lettura
  diretta dei registri D in `h11_read`, `jit_exec` chiama `exec_tmpl_h11` direttamente:
  riproduzione 0,59× → 0,60×. PCM identico.
- Build con LTO fat + codegen-units=1: nessun guadagno (0,59×).
- Conclusione: il costo è il volume di MAC del filtro di sintesi eseguito istruzione
  per istruzione. Le strade con margine reale: (a) HLE nativo del kernel di sintesi
  (come `DspGain`), validato sul PCM identico; (b) compilare i template MUL/MAC in
  Cranelift specializzando sulla definizione.

## 2026-12-15 — tentativo di togliere l'HLE
- `hle_fast_ok`: senza scansione HLE (`METAEMU_NO_HLE`) il percorso veloce/JIT era
  sempre spento (bitmap vuota): corretto.
- Gli slot ROM di divisione (`0x8000226C..78`) restano sempre nativi: dietro non c'è
  codice nella ROM clean-room (sono funzionalità ROM, non una scorciatoia).
- `METAEMU_KEYS_US=us:ch:val,...`: tasti a tempo emulato (µs) invece che a numero di
  istruzioni; nessun blocco del JIT durante il boot. Script di prova `/tmp/r3.sh`
  (stessa sequenza a 3,05–3,77 s). Nuovo riferimento WAV `/tmp/ref2.wav` (26,16 s in
  1 G insn; volume diverso dai vecchi riferimenti a istruzioni).
- `METAEMU_HLE_KINDS=Bn,UModDi3,...` limita l'HLE ai tipi elencati. Esito (1 G insn):
  - senza `Udelay`: riproduzione regolare → **udelay non è più sostituito** (default;
    `METAEMU_HLE_UDELAY=1` lo ripristina);
  - senza `DspGain`: nessun PCM, sistema in idle → il kernel DSP reale del guadagno non
    gira correttamente nel modello H11;
  - senza `Bn*`: il keygen finisce molto prima (≈10 s) e la riproduzione non parte,
    anche con l'interprete puro (`METAEMU_NO_JIT_NATIVE`) e con i tasti dopo il keygen
    → il codice bignum reale non viene emulato correttamente (non è un errore del JIT);
  - senza `UModDi3/MulDi3`: a 8 s emulati ancora al 100%, nessun audio.
- Quindi per ora restano attivi DspGain, Bn*, UModDi3/MulDi3: toglierli richiede di
  trovare gli errori di emulazione che l'HLE nasconde.

## 2026-12-15 — HLE: verifica e vero motivo dei fallimenti
- Correzione: il filtro `METAEMU_HLE_KINDS` escludeva anche gli slot ROM di divisione;
  i fallimenti "senza DspGain" erano dovuti a quello. `DspGain` non viene mai chiamato
  nella riproduzione 0037 (0 chiamate a 400 M insn).
- `METAEMU_HLE_VERIFY=1 METAEMU_HLE_VERIFY_KINDS=Bn,UModDi3,MulDi3` (nuovo filtro):
  il codice reale dà **gli stessi risultati** dell'HLE (0 differenze su ~690 k chiamate
  verificate in 150 M insn). L'emulazione del bignum e dell'aritmetica a 64 bit è corretta.
- Senza HLE il firmware si comporta diversamente per **tempistica**, non per errori:
  - l'encoder avanzava di una fase ogni 1 M istruzioni: con la CPU emulata in idle una
    rotazione impiegava secondi emulati e la "select" arrivava prima dello scorrimento
    (menu sbagliato: "Network settings"). Ora l'encoder è a tempo emulato
    (`panel_tick_at`, `METAEMU_ENC_PHASE_US`, default 10 ms/fase). È anche la causa dei
    tasti che "non rispondono" nella UI quando la CPU è scarica.
  - senza HLE, dopo "USB playback" la lista dei file compare dopo ~37 s emulati
    (stesso ordine di grandezza dello stallo di ~38 s già visto): da capire.
- Default invariato (HLE attivo tranne udelay) finché il ritardo non è chiarito.

## 2026-12-15 — HLE spento di default
- Il "ritardo di ~37 s" senza HLE non dipende dall'HLE: dopo l'enumerazione USB il
  firmware manda TEST UNIT READY ogni ~1,8 s e monta il disco (READ LBA 0) solo dopo
  una trentina di tentativi, a meno che l'utente non scelga "USB playback" presto.
  Con la selezione a ~3,3 s la lettura parte subito, con o senza HLE.
- La nuova gestione a tempo dell'encoder ha cambiato l'effetto della vecchia sequenza
  di tasti. Nuova sequenza di prova (`/tmp/r6.sh`, `METAEMU_KEYS_US`):
  `3053000:100:-1,3304000:11:3,3354000:11:-1,3732000:11:3,3768000:11:-1`
  (una tacca, select su "USB playback", select sul primo file).
- Senza HLE (codice reale per bignum/64 bit, JIT): riproduzione da ~4,3 s emulati, PCM
  identico a quello con HLE.
- Default: **HLE spento**; `METAEMU_HLE=1` lo riattiva (`METAEMU_HLE_UDELAY=1` per
  udelay). Gli slot ROM di divisione restano sempre nativi.

## 2026-12-15 — percorso veloce MAC dei template, regressione KEYS_US
- Regressione: il controllo `METAEMU_KEYS_US` leggeva la variabile d'ambiente a ogni
  passo (prologo) → riproduzione da 0,60× a 0,43×. Ora è in cache (`env_on!`).
- `tmpl_mac_fast`: percorso dedicato per la forma dominante dei template (MUL con
  accumulo + caricamento dalla pipeline RD da buffer indirizzato da registri), scelto
  alla definizione (`tdef_mac`), stesse operazioni nello stesso ordine del percorso
  generico; `METAEMU_TMPL_NO_FAST=1` lo disattiva. PCM identico; 0,60× → 0,62×.
- Misura standard ora: `/tmp/r6.sh METAEMU_HLE=1 METAEMU_TIMELINE=1 ...` e finestra
  790–990 M insn (`/tmp/win.py log 79 99`), riproduzione a regime dopo il keygen.

## 2026-12-15 — template MAC compilato in Cranelift (`Op::TmplMac`)
- In `jit_build`, un template `Tn` la cui definizione corrente ha la forma MAC
  (`tdef_mac`) diventa `Op::TmplMac`, specializzato sulla definizione `dw` vista alla
  compilazione. Guardia a runtime: `tdef_w[n] == dw && tdef_mac[n]`, altrimenti
  passa da `jit_exec` (percorso generico).
- Nel codice nativo: scrittura di `tmpl[n]`, letture degli operandi (registri D in
  linea; DSP RAM con `jit_drd`), lato memoria con `jit_tmem` (pipeline RD +
  post-modifica, `tmpl_mac_mem`), moltiplicazione 32×32→64 con frac/32H letti da
  TXMODE, accumulo nell'accumulatore, scrittura del dato letto in `o3` (in linea o
  `jit_dwr`). `METAEMU_JIT_NO_TMAC=1` lo disattiva.
- PCM identico; riproduzione a regime 0,62× → 0,65×.

## 2026-12-15 — DSP RAM in linea nel RegisterFile
- `RegisterFile::dsp_ram` da `[Vec<u8>; 2]` a `[[u8; 0x1_0000]; 2]`: la RAM sta a un
  offset fisso dal puntatore ai registri che il codice JIT riceve già.
- `Op::TmplMac`: la lettura degli operandi in DSP RAM (codici >= 16) è ora in linea:
  aggiornamento del puntatore (`dsp_ram_regs`, incremento 1 / ARI / BRI, modulo con
  TXDRSIZE e regione allineata alla potenza di due) e lettura della parola; solo la
  lettura che scavalca la fine della RAM passa da `jit_drd`. `METAEMU_JIT_NO_DRAM=1`
  torna all'helper.
- PCM identico; riproduzione a regime 0,65× → 0,68×.
- Nota: ogni RegisterFile pesa ora ~128 KB in più (4 thread → ~512 KB nella MetaCpu).

## 2026-12-15 — pipeline di lettura RD a dimensione fissa, lato memoria del MAC in linea
- `rd_fifo`: da `RefCell<VecDeque>` a `RdCell` (`UnsafeCell<RdFifo>`, anello fisso da 64
  coppie, layout `repr(C)`); se si riempie scarta la coppia più vecchia (avviso unico).
- `Op::TmplMac`: lato memoria in linea: caricamento 4/8 byte con `jit_ld` (se
  l'indirizzo non è RAM semplice si torna a `jit_tmem`), pop/push dell'anello RD,
  post-modifica della base (`jit_mod` solo per il wrap modulo).
- PCM identico; riproduzione a regime 0,68× → 0,70×.

- Correzione: la DSP RAM in linea (128 KB per thread) faceva traboccare lo stack da 1 MB del thread principale su Windows (metaemu-ui). Ora è un `Box` allocato direttamente sull'heap (`new_dsp_ram`); il JIT legge il puntatore dal campo. Verificato con `ulimit -s 512`; riproduzione 0,71×.

## 2026-12-15 — più istruzioni native nel decoder
- Caricamenti in linea dalle due finestre RAM principali (DDR `0xB0000000` e core
  memory `0xE0000000`, `Memory::ram_windows`, aggiornate al cambio di `code_epoch`);
  il resto passa da `jit_ld`. `METAEMU_JIT_NO_RAMLD=1` le disattiva. 0,69× → 0,71×.
- Copertura nuova (statistiche `METAEMU_JIT_MISS_DETAIL` in riproduzione):
  - ALU con bit 26 ma template non condizionato (formato con immediato a 8 bit /
    unità di destinazione, eseguito sempre, anche con setf), anche per l'unità A;
    corretto il codice di condizione delle forme A-unit (0 se il template non è
    condizionato);
  - `MULD`/`MUL` (32 bit bassi) e `MULW` (16×16) in forma registro (`METAEMU_JIT_NO_MUL`);
  - `MOV PC,Rx` (ritorno via D1RtP) come salto a registro (`METAEMU_JIT_NO_MOVPC`).
- PCM identico; riproduzione a regime 0,71× → 0,75×.

- SWAP: compilate anche le forme con template condizionato e cc=0 (sempre), es. `SWAP PC,D1RtP` e tra registri D. Restano interpretate quelle con TXMASKI (unità TR, sezioni critiche). Velocità invariata (0,75×), PCM identico. `METAEMU_JIT_NO_SWAPAL=1` le esclude.

## 2026-12-15 — tentativi senza guadagno (da non ripetere)
- `SWAP` con TXMASKI eseguita via `jit_exec` come ultima operazione della trace: 0,75× → 0,76×.
  Lo stesso per `MOV` da/verso l'unità TR cambia il PCM (lettura dei timer a metà
  trace): escluso.
- Chiavi compatte delle trace (`jit_keys`), finestra di concatenamento più ampia
  (`METAEMU_JIT_CHAIN_WIN` 256/1024), build con `-C target-cpu=native`: nessuna variazione
  misurabile (0,75–0,76×).
- Profilo attuale (riproduzione): codice JIT 13%, `jit_try_native` 13%, `fast_run` 10%,
  interprete (`exec*`, `rd`/`wr`, prologo) ~20%, accessi memoria ~10%, template ~7%.
  Il prossimo salto richiede il collegamento diretto tra trace nel codice nativo
  (block chaining alla QEMU), per non tornare in Rust a ogni trace.

## 2026-12-15 — collegamento tra trace (trace linking)
- `jit_try_native` non torna più al block runner dopo ogni trace: se la trace al PC
  successivo è già compilata e valida (`jit_keys`, `fast_pc_ok`, nessuna fine di loop
  TXL interna) la esegue subito, entro un budget di istruzioni
  (`METAEMU_JIT_LOOP_BUDGET`, default 512) e alle stesse condizioni del concatenamento:
  niente errori, slice residua, nessun lock hardware / soft reset / trigger pendente, e
  thread attivo non in attesa bloccante (altrimenti lidle skip non scatterebbe e il

## 2026-12-15 — collegamento tra trace (trace linking)
- `jit_try_native` non torna più al block runner dopo ogni trace: se la trace al PC
  successivo è già compilata e valida (`jit_keys`, `fast_pc_ok`, nessuna fine di loop
  TXL interna) la esegue subito, entro un budget di istruzioni
  (`METAEMU_JIT_LOOP_BUDGET`, default 512) e alle stesse condizioni del concatenamento:
  niente errori, slice residua, nessun lock hardware / soft reset / trigger pendente, e
  thread attivo non in attesa bloccante (senza questa condizione l'idle skip non scatta
  e il ciclo di idle gira in nativo: 0,57×). `METAEMU_JIT_NO_LINK=1` lo disattiva.
- PCM identico; riproduzione a regime 0,76× → 0,79–0,80× (VM).

## 2026-12-20 — trace linking diretto nel codice generato (`jit_trace_lookup`)
- Il linking tra trace si sposta dal block runner Rust al codice Cranelift
  generato. `TraceFn` accetta ora un terzo argomento `lookup_fn`:
  `jit_trace_lookup(cpu, pc) -> *const u8` restituisce il function pointer
  della trace compilata a `pc`, o 0 se nessuna / non valida.
- Alla fine di ogni trace con fallthrough naturale (nessun branch taken,
  nessun redirect), il codice generato chiama `lookup_fn` con il PC di uscita.
  Se restituisce un pointer non-nullo, fa un `call_indirect` diretto a quella
  trace invece di tornare in Rust, accumulando il conteggio istruzioni
  (`k_totale = k_trace1 + k_trace2 + ...`).
- `METAEMU_JIT_NO_LINK=1` disabilita il linking (il codice generato non chiama
  mai `lookup_fn`). `METAEMU_JIT_NO_TMPL=1` esclude i template DSP.
- Stesse condizioni di validità del linking a livello Rust: `jit_keys` match,
  `fast_pc_ok`, nessuna fine di loop TXL interna, nessun hardware lock / soft
  reset / trigger pendente.
- PCM identico; atteso guadagno modesto perché elimina il ritorno in Rust tra
  trace consecutive (overhead di `jit_try_native` ~23% del profilo).

## 2026-12-15 — template DSP generici compilati in Cranelift (`Op::Tmpl`)
- I template H11 `D Tn o0,o1,o2[,o3]` non-MAC diventano `Op::Tmpl`, compilati
  nativamente per la definizione `dw` corrente. Guardia a runtime:
  `tdef_w[n] == dw`, altrimenti si passa da `jit_exec` (`exec_tmpl_h11`).
- Il percorso nativo copre: ALU (ADD/SUB/AND/OR/XOR/MUL/SHIFT/ABS, major 0–7)
  su registri D con target accumulatore (DACC) o D-register; accesso memoria
  principale tramite read pipeline (load) o indirizzo diretto (store) con
  post-modify del registro base (modulo wrap via `jit_mod`). Lettura operandi
  da registri D in linea; DSP RAM read via `jit_drd`; DSP RAM write via
  `jit_dwr`. TXMODE `hi32`/`frac` per MUL; forme duali supportate.
- Restano interpretate (fallback via jit_exec): operandi DSPRAM, forme acc2
  (ACC → data register shift), store di o3 in DSPRAM. `METAEMU_JIT_NO_TMPL=1`
  esclude tutti i template dal percorso nativo (fallback a `Op::Interp`).
- PCM identico; atteso guadagno modesto perché i template ALU-only sono già
  gestiti velocemente come `Op::Interp` (chiamata a `exec()` dentro la trace
  senza spezzarla). Il vero salto richiede di estendere `TmplMac` oltre la
  forma MAC dominante o il trace linking diretto.

## 2026-12-20 — correzione regressioni di 6599da8 (audio USB-MP3)
- Ripristinato il `tail_exec` dei SWAP su TXMASKI/TR/CT (sezioni critiche), rimosso per errore.
- `Op::Bitop` allineato a `exec_bitop`: flag solo per XSDS*/RTDSW, duale = stesso risultato
  (ABS ricalcolato), FFB/NORM e forme SWAP interpretate. `METAEMU_JIT_NO_BITOP=1` lo spegne.
- `Op::Tmpl` nativo incompleto (niente scrittura `tmpl[n]`, forme memoria/DSPRAM non
  escluse dalla guardia): solo con `METAEMU_JIT_TMPL=1`; di default `Op::Interp`.
- TmplMac usa di nuovo `tdef_w[n]` come `dw`.
- Verifica: `/tmp/r6.sh`, 1,2 G insn, WAV e LCD identici byte per byte a b15ecb8.

## 2026-12-23 — copertura completa: ogni istruzione entra in una trace

Prima: ~20% delle istruzioni in riproduzione passava dall'interprete (7% fuori dalle
trace, 12% via `jit_exec`, il resto da `step_body`). Ora fuori dalle trace resta solo
il codice freddo (sotto `METAEMU_JIT_HOT`, default 300) e gli ingressi HLE/slot ROM.

- **`jit/ext.rs`**: seconda metà del traduttore. Nativi: template H11 in tutte le forme
  (ALU, shift, NORM/ABS/NEG, MUL, accumulatori, DSP RAM, load via RD, store) e loro
  definizioni; ALU/shift/MOV DSP con DSP RAM e accumulatori; pipeline RD (MOVx RA, pop,
  MDRD, SET da RD, RD come sorgente ALU); forme condizionate di shift, CMP, ALU, SWAP,
  MOV PC, SETcc; MOV da/verso CT, TXMASK/TXMASKI. `Op::TmplMac` e il vecchio `Op::Tmpl`
  incompleto non esistono più.
- **`JitClass`** (`cpu.rs`): cosa succede a una forma senza traduzione. `Call` =
  chiamata all'interprete dentro la trace; `CallMem` = idem se la memoria è RAM semplice
  (XFR, accessi non allineati); `Tail` = ultima della trace; `Sync` = trace a sé.
- **Trace di sincronizzazione** (`Op::Sync`, `jit_sync`): MMIO, TXSTAT/TXSTATI,
  TXTIMER/TXTIMERI, LOCK, RTI/RTH, PC come operando. Vengono eseguite solo subito dopo
  `step_prologue` (mai in una trace collegata), quindi con lo stesso stato e la stessa
  temporizzazione dell'interprete. È il motivo per cui la vecchia prova di mettere i MOV
  TR a metà trace cambiava il PCM. Per queste non c'è guadagno di velocità: è voluto.
- **Loop TXL**: una trace che contiene la fine di un loop viene ricompilata tagliata lì
  (`jit_loop_ends`); prima restava interpretata per tutto il loop.
- **Memoria in linea**: load e store sulle finestre DDR, core memory `0xE0000000` e
  `0x82000000`; gli store aggiornano `code_gen`. `METAEMU_JIT_NO_RAMST=1` torna
  all'helper. Modulo TXMODE in linea.
- **Collegamento**: ogni trace ricorda il successore (`Trace::link`, validato da
  `jit_stamp`). Cache a 256 K slot più lo slot vicino in caso di collisione.
- Il primo passo di ogni finestra e le sezioni sotto LOCK passano ora dal JIT.

**Verifica.** `jit_test.rs` confronta codice nativo e `exec` su operandi e stato casuali
(registri, CT, accumulatori, DSP RAM, pipeline RD, memoria):
`cargo test --release -p metaemu-core --lib jit_fuzz` (`METAEMU_FUZZ_N`,
`METAEMU_FUZZ_SEED`). Con N=4000 / 8000: 152 K istruzioni singole e 40 K sequenze da 10,
0 differenze. PCM identico campione per campione (cambia solo il punto in cui il limite
di istruzioni taglia il file) su 0037 e 0286 in riproduzione USB-MP3.

| Prova (VM, da sola) | prima | dopo |
|---|---|---|
| 0037, 1,2 G istruzioni | 71,9 s | 41,2 s |
| 0037, a regime (800 M–1,2 G) | 0,64× | 1,44× |

Diagnostica: `METAEMU_JIT_CALL_STATS=1` (istruzioni eseguite via `jit_exec` dentro le
trace), `METAEMU_JIT_NO_EXT=1` (esclude `ext.rs`). Non hanno più effetto:
`METAEMU_JIT_NO_TMAC`, `_NO_DRAM`, `_TMPL`, `_INTERP_WIDE`, `_NO_INTERP`,
`_NO_TAILEXEC`, `_NO_BITOP`. `METAEMU_JIT_NO_RAMLD=1` toglie ora le finestre sia ai
load sia agli store.
