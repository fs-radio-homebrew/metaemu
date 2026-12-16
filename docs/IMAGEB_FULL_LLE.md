# imageB (boot normale) full-LLE — stato e note

Comando: `metaemu-cli run-flash-rom -f "Roberts istream2 at45db 528 22nov24.BIN" -m 150000000`
(`METAEMU_BOOT_IMAGE` è opzionale: default = image B; `A`/`DFU` = image A).
Profilo periferiche: `Boot` (stesso set per image A e B, vedi `PeripheralProfile`;
prima si chiamava `ImageA`).

## Catena verificata (2026-12-04)

| istruzioni (≈) | fase | note |
|---|---|---|
| 0 | ROM clean-room `0x80005000` → chain AT45 → stage2 `0xE0000000` | |
| ~1.3M | imageB: interprete dei record del boot script (pagine 682..724) | DATA op 0 = ritardo (callback ROM `0x80000018`, slot `tab0_delay`) |
| ~1.9M | EXEC → stage3 `0xE0002800` (codice anche a `0x80010000`) | |
| 2–12M | stage3: scansione `"FSH1"`, lettura + CRC, poi LZO1X del core | `[BOOT] LZO decompress complete` a ~12.7M |
| 12–61M | stage3: script di caricamento del core (LOAD/ZERO via porta core-memory) | lento: una word per volta via MMIO |
| 61.29M | EXEC del core: T2 `A0StP=0xB085F000 PC=0xB0375000` via TXUXXRX + `TXENABLE[2]=1`; T0 → crt0 del core | |
| 61.3M→ | MEOS gira su T0 e T2 (kick/scheduler); init driver | |
| 61.34M | driver SCB/I2C porta 0 (`0x02045400`) configurato come slave (indirizzo 2) | modellato (`scb.rs`), non bloccante |
| 61.48M | task applicativi su T2 (mailbox con timeout 1 s, polling ADC) | |
| 61.62M | init host SD **DesignWare MMC** `0x02062000` | modellato (`dw_mmc.rs`); poi in attesa |
| 61.34M | task su T0 avvia trasferimenti I2C (master, maschera `0x258`) e aspetta il semaforo | sbloccato: fine trasferimento = bit di stato `0x200` |
| >61.6M | T0 → `thread_create` → slot ROM `0x280` non implementato | **blocco attuale** |

Dopo 61.5M non vengono più toccati indirizzi hardware nuovi (`METAEMU_PROBE`):
i thread restano nell'idle TBI (`0x80022808`) in attesa di eventi.

## Correzioni emulatore/ROM emerse (in ordine di incontro)

1. **ROM `0x80000018`** — callback dello "script op 0" di imageB (slot `+0x28`
   della tabella di callback, `tab0_delay` a `0xE000003C`), contratto
   `(ctx, handle, 0, 0, 0, 4)` chiamato N=200 volte dopo le scritture PLL.
   La ROM clean-room lo mappa su `rom_delay_unit`. In precedenza sembrava
   `0x8000003C`: era un artefatto del riempimento a zero 0x18..0x38 della ROM
   clean-room, che scivolava fino al branch a 0x3C; ora c'è un branch esplicito
   a 0x18. (Dedotto dal chiamante; la ROM reale non è mai stata dumpata.)
2. **SPI1 RX DMA + coda PIO** (`fsb.rs::dma_complete`) — per un record AT45 di
   526 B il master SPI1 è programmato per 526 byte (`+0x04 = 0x20D`), ma il canale
   RX MDC sposta solo la parte allineata a 8 (`0x208` = 520); i 6 byte restanti
   (ultima word dati + CRC) il firmware li legge via PIO (`+0x24` livello, `+0x60`
   dato). Prima la FIFO veniva svuotata ⇒ ogni record perdeva l'ultima word
   (`0x000000FF`), stage3 corrotto a `E0003C4C`. Ora restano `xfer_left - len` byte.
3. **`_rom_crc16` reale** (`loaders/rom/rom_crc16.S`) — era uno stub che restituiva
   sempre `0x1D0F`. È **CRC-16/CCITT-FALSE** (poly 0x1021, init 0xFFFF, MSB first,
   no xorout). Su un record AT45 intero (CRC incluso) il residuo è `0x1D0F`
   (verificato su tutti i 24 record del dump). Stage3 la usa (slot ROM API
   `0x1B8`) per verificare l'archivio FSH1 ⇒ con lo stub scartava l'archivio e
   finiva nel loop LED.
4. **Trigger del timer di background** (`cpu.rs::advance_timers`) — `TXTIMER`
   (CT.4) che passa da negativo a ≥0 imposta `TXSTAT` bit 0 (come
   `TXTIMERI`→`TXSTATI`). Stage3 fa `TXTIMER=-8192; TXMASK|=1; MOV Dx,TXSTAT`
   (lettura bloccante). L'idle-skip considera anche questo timer.
5. **Porta TXUXXRX** (`0x0480FFF0` dato / `0x0480FFF8` richiesta) — formato
   `DREADY(31) | RDnWR(16) | thread<<12 | reg<<4 | unit` (unit: CT 0, D0 1, D1 2,
   A0 3, A1 4, PC 5, TR 7). Completamento immediato. Usata dall'EXEC di stage3.
6. **`TXENABLE`** — bit 0 avvia un thread fermo; in lettura i bit 10:8 riportano
   il numero del thread (read-only). MEOS (`KRN_threadId` `0x80022458`) ricava da
   lì l'indirizzo del proprio `T<n>KICKI` (`0x04800808 + n<<12`): con 0 fisso T2
   faceva il kick a T0 e restava per sempre in attesa della propria chiamata kernel.

## Strumenti aggiunti

- `METAEMU_PROBE=1` — riga `[PROBE] new R/W` al primo accesso a ogni indirizzo
  I/O non modellato + report per blocco 4 KiB a fine run (CLI e UI);
  logga anche `[TXENABLE]`.
- `METAEMU_DUMP_MEM=addr:len:file[,...]` — dump memoria a fine run (hex).
  Utile per il codice in core memory `0x8001xxxx` (scritto dalla porta
  core-memory, invisibile a `METAEMU_WATCH`) e per il core in DDR.
- `METAEMU_TRACE_FROM=<n>` — trace istruzioni solo dall'istruzione n.
- `METAEMU_PROFILE=1` ora anche con `run-flash-rom`.
- `METAEMU_TRACE_PREEMPT=1` — riattiva il log `[PREEMPT]` (prima sempre attivo,
  inondava la console della UI).
- Il dump finale stampa i registri di tutti i thread in esecuzione.

## Blocco attuale: SCB/I2C porta 0 (`0x02045400`)

Da `sdk/docs/IRQ_MAP.md`: IRQ logico 5 = linea HW 9, handler `0x8003B0D8`,
descrittore `0xB00CC398 = {base 0x02045400, idx 0, rx_byte 0xB00BDAB0,
nack 0xB00BDB18, done 0xB00BDB44}` (done = sblocco semaforo `0xB00CA8F0`).
Registri osservati (offset da `0x02045400`):

| off | uso osservato |
|---|---|
| `+0x00` | controllo: bit0 enable, bit1/2 modo, `|= 0x20/0x40` in setup (valori 0x40, 0x60, 0x62) |
| `+0x04` | bit 12 / bit 3 (pulizia in `0x8003B5D8..`) |
| `+0x14`, `+0x18` | divisori clock (`0xB8`, `0xBF`) |
| `+0x2C` | stato interrupt (da IRQ_MAP, non ancora letto: l'IRQ non arriva mai) |
| `+0x30` | abilitazione interrupt (16 bit; maschere `0xFE`, `0x58`, `0x5E`, `|0x200`) |
| `+0x38` | byte basso = numero byte − 1 |
| `+0x3C` | byte basso = indirizzo slave |
| `+0x6C` | bit0 = start/flush |
| `+0x70` | bit0 = busy (polling) |

Sequenza osservata a 61.34M: reset `+0x6C`, maschera `+0x30`, `+0x00` 0x40→0x60,
`+0x38=0`, `+0x3C=2`, `+0x6C=1`, poi `+0x00=0x62`, divisori, `+0x6C=1` e
riabilitazione di IRQ 5 nel controller di sistema (`0x02000070 |= 0x20`).
Serve un modello minimo del controller che completi il trasferimento (ACK),
imposti lo stato in `+0x2C` e alzi la linea HW 9.

## Altri indirizzi non modellati visti (METAEMU_PROBE, 150M istr.)
`0x02047000..0x02047308` (ADC/pad, stage3+kernel), `0x02045000..0x0204504C`
(pinmux, solo stage3), `0x0603B898/8A1/8B8/8DC` (kernel `0x8003187C`, R poi W 1:
sembra un lock hardware), `0x02028000..28` (stage3, solo scritture: clock?),
`0x03000000..18` (stage3, `0x33FF`), `0x02002000` (ROM).

## Aggiornamento: oltre MEOS (2026-12-04, sessione 2)

7. **Scorciatoia `0x04000100` rimossa** (ora solo con `METAEMU_WAKEUP_HLE=1`):
   impostava subito il flag di completamento delle chiamate kernel. Con
   `TXENABLE[10:8]` corretto non serve più e falsava lo scheduling (i task con
   timeout non venivano mai risvegliati). Image A invariato.
8. **Linee IRQ**: nel controller di sistema `0x04820000` la linea hardware è
   **IRQ logico + 4** (logico 5 = linea 9, 33 = 37, 34 = 38, 77 = 81). Linee
   abilitate dal core 0037: 9, 12, 36, 37, 38, 73, 78, 81, 88, 91, 92.
9. **SCB/I2C porta 0** (`scb.rs`, linea 9): il driver lo configura come
   **slave** (`+0x3C` = indirizzo proprio 2, `ctrl` 0x63, maschera IRQ 0x258):
   aspetta un master esterno, non blocca il boot.
10. **ROM API**: slot `0x140` = `strncpy`, `0x178` = `snprintf` (wrapper di
    `vsnprintf`), `0x268` = indirizzo bus di un buffer (ipotesi; identità).
11. **`0x02062000` = host SD DesignWare MMC** (`dw_mmc`), non il display:
    CTRL/PWREN/TMOUT/CTYPE/BLKSIZ/BYTCNT/INTMASK/RINTSTS/FIFOTH/DEBNCE/BMOD/
    DBADDR/IDSTS/IDINTEN agli offset standard. I bit di reset di CTRL (1, 2) e
    BMOD.SWR (0) sono modellati come auto-azzeranti.

Strumento aggiunto: `METAEMU_CALLWATCH=addr[,addr]` logga gli ingressi a quegli
indirizzi con chiamante e argomenti (utile per le primitive di attesa MEOS:
0037 `0x80020D68` = attesa su coda/mailbox).

## Attese MEOS (METAEMU_CALLWATCH con ritorni)

Primitive bloccanti del kernel 0037 (tutte con il controllo `TXMASKI & 0xFFFB`
"non in ISR" e il timer di timeout `0x80021BB4`, callback `0x80021B38`):
`0x8001FD78`, `0x8001FF04` (pausa/hibernate, timeout in tick), `0x80020D68` e
`0x8002100C` (attesa su coda/mailbox: obj, timeout), `0x80021358`,
`0x80021768` (semaforo: obj, n, timeout).

```
METAEMU_CALLWATCH_QUIET=1 \
METAEMU_CALLWATCH=8001fd78,8001ff04,80020d68,8002100c,80021358,80021768 \
  metaemu-cli run-flash-rom -f <dump> -m 300000000
```
A fine run `=== CALLWATCH: N calls not returned ===` elenca le attese aperte
(thread, chiamante, stack, argomenti, da quale istruzione). Il ritorno è
riconosciuto quando il thread torna all'indirizzo di ritorno con lo stesso
stack pointer (distingue i task software sullo stesso thread hardware).

Risultato che ha individuato il blocco I2C: `T0 0x80021768 from 0xB00BDFFC
args 0xB0277BD0 1 -1` = il driver I2C di livello superiore (`0xB00BDE8C`)
aspetta il semaforo di fine trasferimento. Nel modello SCB il completamento è
il bit `0x200` (handler → `0x8003AF90(0x200)` → callback `ctx+12/+20` →
`0xB00BDB44` sblocca il semaforo); i trasferimenti concatenati non riscrivono
`+0x6C` ma riabilitano `0x200` nella maschera `+0x30`.

## Prossimo: slot ROM `0x280` (creazione contesto thread)

Chiamato da `0x80024700` (← `0x800344DC`, che nel 0286 corrisponde a
`thread_create + 0x724`) e da altri 9 punti in `0x80023xxx..0x80024xxx`.
Argomenti: `D1Ar1 = 0`, `D0Ar2 = [ctx+16]`, `D1Ar3 = [ctx+12]`,
`D0Ar4 = (x & 0xFD000100) + 0x1201` (`0x1201` = TBICTX XEXT|XAXX|CRIT), `D1Ar5 = 0`,
più 4 word sullo stack. Ritorna un puntatore `r` (0 = errore); il chiamante
salva `r-0x20` oppure `r-0x90` in `ctx+20`. Ruolo probabile simile a
`__TBISwitchInit` (contesto iniziale di un soft thread), firma da ricostruire.
Altri slot ROM già vicini: `0x284` `__TBICtxRestore`, `0x288` `__TBICtxSave`.

## Attesa T0 a `0x8003440C` = server RPC inter-thread (non è il blocco)

`0x8003440C` è il ritorno di `0x80021768(obj+4, 1, -1)` dentro `0x800343E8`
= **receive su mailbox inter-thread** (attende il semaforo `obj+4`, poi copia
il messaggio `[h+32]/[h+36]` con `0x8002D2F4` e riarma con `0x80023EE4`).
Infrastruttura (kernel 0037):
- `0x80033F44(ctx, …)` setup canali: per ogni peer crea un blocco di 0x90 byte
  (`[ctx+8] + i*0x90`; byte `+28` = thread peer): `+0x20`/`+0x34` mailbox di
  ricezione (`0x800344F8`, chiave `self<<16 | peer<<8 | 0/1`, via `0x80023C74`),
  `+0x48`/`+0x5C` mailbox di invio (`0x8003444C`, chiave `peer<<16 | self<<8 | 0/1`);
  scrive `T<peer>KICK` (`0x04800800 + peer<<12`) = 1 e attende con
  `TXMASK=2` + poll `TXSTAT` bit 1 il kick del peer (handshake).
- `0x800340CC(peer)` = loop server: receive su `+0x20`, dispatch su handler,
  risposta con `0x80034340` (send). `0x80034174` = RPC client (send `+0x48`,
  receive `+0x34`).
Il task T0 (sp `0xB0282050`, canale `0xB00CED00`, peer = T2) aspetta quindi
**una richiesta RPC da T2**: è idle legittimo.

Blocco reale: T2 entrava in `0x80033F44` e, al `CALLR 0x8003444C`
(`0x80034084`), veniva interrotto dal kick di T0 → ISR → `0x80021E88`, e non
avanzava più. Causa = **bug dello scheduler dell'emulatore**: l'arbitraggio
"kick-first" sceglieva sempre T0, che aveva un kick *background* pendente
(TXSTAT=3, TXMASK=2) ma era bloccato in una lettura `TXSTATI` a livello
interrupt (`0x80022808`), che quel kick non sblocca → T0 rieseguiva la lettura
all'infinito e T2 era affamato. Fix in `Cpu::schedule()`: un thread in attesa
su `TXSTATI` (`waiting && istat`) è candidato solo con un kick interrupt-level.
Dopo il fix `0x80033F44` su T2 ritorna e T2 prosegue (vivo fino a 150M istr.).
Nuova attesa aperta da indagare: `T2 0x80021768 from 0xB04CDBA0`, semaforo
`0xB05BF2F4` (dall'insn ~61.73M).
Strumento: `examples/kickwait.rs` (traccia PC di T2 dopo `0x80034084`).

## Attesa T2 `0xB04CDBA0` (SPIM) → MMU virt->phys; slot ROM mancanti

- `T2 0x80021768 from 0xB04CDBA0` (sem `0xB05BF2F4` = ctx+0x14): driver SPIM
  (`0xB04CD8E0`, porta `0x02043300`, CS su GPIO `0x02051000` bit 6) attende la
  callback di fine DMA `0xB04CD854`. Il DMA non partiva: `0xB04CEC38` esce
  subito se il buffer è in core memory (`(addr & 0x82000000) == 0x82000000`).
  Il buffer era il bounce buffer statico `0x8200BFBC`, scelto dal chiamante
  `0xB04C3E44` perché `0x80031254` (virt->phys) restituiva 0 per il buffer
  utente in DDR.
- `0x80031254` → `0x80023464` → walk software `0x8002322C`: PTE letta dalla
  **finestra tabelle MMU META** `0x05000000 + (global ? 0x800000 :
  thread*0x200000) + ((va & 0x7FFFFFFF) >> 12) * 4`, bit 0 = valido. Nessuno
  scrive le PTE (le prepara il boot reale), l'emulatore restituiva 0.
  Fix: `mmio_read` sintetizza PTE identità (`va | 1`) per pagine mappate
  (scritture esplicite hanno precedenza).
- Slot ROM aggiunti (`loaders/rom/rom_api.c`): `0x0B0` strcmp, `0x0B8` strcpy, `0x118`
  memcmp, `0x134` copia stringa limitata (ipotesi), `0x13C` strncmp, `0x180`
  sprintf, `0x194`/`0x198` get_be16/get_be32 (`p = f(p, &out)`), `0x19C`/`0x1A0`
  put_be16/put_be32, `0x26C` manutenzione cache (no-op), `0x2DC` bitmap
  test/scrittura (ipotesi, ordine bit LSB-first).
- Con `METAEMU_ROM_UNIMPL_RET0=1` non resta nessuno slot mancante fino a 150M.
  A 150M ci sono ~29 task MEOS vivi; T2 passa molto tempo in `_rom_udivmod`
  (divisione bit a bit, chiamata da `0xB0411008`), non un blocco.
  Display/UI non ancora pilotati. Strumenti: `examples/pcregs.rs` (registri
  al primo passaggio su un PC), `examples/pchist.rs` (istogramma PC).

## Slot ROM `0x280` = trasporto dei canali inter-thread (HLE) → UI attiva

Blocco: la prima RPC T2→T0 (insn ~77.3M, `0x80034174` → send `0x80034340`)
non arrivava mai: `0x8002407C` chiama lo slot ROM `0x280` (prima uno stub che
rispondeva "non servito") e il server T0 restava in `0x800343E8`.

Protocollo ricostruito dal kernel:
- handle (40 B) in pool `[GbP-64]` (n = `[GbP-60]`): +4 stato (-1 libero/
  chiuso, -2 open in corso, -3 pronto/armato, -4 completato, -5 ack, -6
  close), +8 Id peer, +12 chiave canale (`self<<16|peer<<8|n` lato ricezione
  = `peer<<16|self<<8|n` lato invio), +16 token (indice | gen<<12), +20 route
  ROM, +24 token del peer, +28 dim buffer, +32 conteggio, +36 buffer.
- richiesta: D0Ar4 = Id = `thread<<26 | 0x01000000 | 0x100 | op<<10 | 1`,
  D1Ar3 = token di destinazione (+ chunk<<20, bit 19 ultimo, bit 18 parziale),
  D1Ar1:D0Ar2 = 8 byte di dati, D1Ar5 = route.
  op 4 open, 5 open-reply, 6 dati, 7 read/ack, 8 close, 9 close-reply, 11 nack.
- op 5..11 = handler `fnSigs[op-4]` della tabella `[GbP-324]` del thread
  destinatario (`0x80024664`, `0x80024510`, `0x8002448C`, `0x80024390`,
  `0x800242D0`, -, `0x80023DB0`). Gli handler accodano gli handle completati
  in `[GbP-320]`; l'ISR `0x800345EC` (hook `[MEOS+488]`, chiamato da
  `0x80020404` per ogni record del ring pCCB) posta i semafori `obj+4`.

HLE (`MetaCpu::itc_request`, intercetto su `0x8000227C`; disattivabile con
`METAEMU_NO_ITC=1`, traccia con `METAEMU_ITC_TRACE=1`):
- op 4: cerca nel pool del destinatario l'handle di ricezione con la stessa
  chiave, lo lega (Id di ritorno, token peer, stato -3), invia l'open-reply
  all'handler del mittente e restituisce una route (`0x8000F020`, area ROM a
  zero).
- altri op: esegue l'handler sul thread destinatario (`guest_call`: contesto
  salvato/ripristinato, thread "pinned", nessuno scheduling/IRQ).
- risveglio (`itc_notify`): record a zero nel ring pCCB del TBI interrupt
  (pTBI = `[GbP+4]`, ring = `[pTBI+8]`: +4 head, +8 mask, +12 tail, record da
  16 B a +0x10) e scrittura del kick `[pTBI+4]` (KICKI).

Risultato: RPC T2↔T0 complete; a 600M istruzioni il display mostra il menu
"Music player" (non più la schermata STARTING).

## Regressione 0286 (580) dopo le PTE sintetiche: SPIM in sola trasmissione

Con le PTE identità la 580 legge il flash direttamente nel buffer sullo stack
(niente più bounce buffer) e andava in crash (`Invalid instruction at
0xB0581FFF`): l'ISR SPIM PIO (`0xB058FE4C`) scaricava la RX FIFO nel buffer
RX *stantio* della richiesta precedente (`[ctx+36]`, lunghezza `[ctx+40]` = 0
→ l'indice non torna mai uguale al limite) sovrascrivendo l'indirizzo di
ritorno salvato. La richiesta corrente era in sola trasmissione (cfg
`0x02043300` bit[9:8] = 1, impostato da `0xB058FAC0`): l'hardware non cattura
dati RX, il modello invece accodava un byte per ogni byte trasmesso.
Fix (`spi1.rs`): in modalità sola trasmissione la PIO non riempie la RX FIFO.
580 arriva a 150M istruzioni senza errori; 0037 invariato (menu Music player).
`METAEMU_NO_MMU_PTE=1` resta come opzione diagnostica.
