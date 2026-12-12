# MP3REF 0037 — Huffman e side-info: dove sono nel binario

Posizioni verificate della libreria MP3REF (Roberts/Frotier) nel firmware **0037 EX67604**, fuori dalla zona `0xB0080000…` indicata genericamente: la libreria è scatter-loadata a partire da **`0xB0086000`**. La regione `B0080000–B0085FFF` presente nel dump frontend non è la sede di Huffman/side-info (in EX67604 non risulta caricata come codice MP3REF).

Convenzioni usate qui:

- gli indirizzi sono **VA caricati in RAM**;
- nel dump frontend `metaemu/tools/dsp-h11/frontend_dump/code.b0080000.bin`, l'offset file è `VA − 0xB0080000`;
- gli offset flash si riferiscono a `unpack/cores/0037_EX67604_core_from_flash.bin`;
- i byte ai VA citati coincidono tra immagine EX67604 caricata (`unpack/ram_0037/`) e dump frontend.

## Side-info Layer III

| Elemento | VA | Note |
|---|---:|---|
| Wrapper dispatch | `B008ED10` | veneer `B00860D4 → B008ED10`; dispatch sul byte0 dell'header struct: `== 0` → parser MPEG-1, `!= 0` → parser MPEG-2 LSF |
| Parser MPEG-1 | **`B008ED6C`** | legge dal buffer frame con bitpos locale; vedi sequenza sotto |
| Parser MPEG-2 LSF | **`B008F128`** | variante LSF: `main_data_begin` 8 bit, campi ridotti |
| Bit-reader frame | **`B0088B40`** | veneer `B0086094 → B0088B40`; firma `(buffer, nbit, &bitpos)` |
| Chiamanti noti | `B0086B1C` @ `B008714C`, funzione a `B008B414` @ `B008BA24` | loop principali di decode frame |

Sequenza di lettura del parser MPEG-1 `B008ED6C` (larghezze `getbits` in ordine di esecuzione):

1. `9` bit → `main_data_begin`, salvato a `[out+0]` (word).
2. private bits: `5` bit se mono (`mode==3`), altrimenti `3` bit → `[out+2]`.
3. Per ogni canale: 4×`1` bit `scfsi` → `[out+4 + ch*0x50 + i*2]`.
4. Per ogni grana (`2`) × canale (`1|2`), struct canale stride `0x50`, grana stride `0x24`, base grana a `out+12`:
   - `12` bit → `+12` (overall): `part2_3_length`
   - `9` bit → `+14`: `big_values`
   - `8` bit → `+16`: `global_gain`
   - `4` bit → `+18`
   - `1` bit → `+20`: `window_switching_flag`
   - se `window_switching == 1`:
     - `2` bit → `+22`: `block_type`
     - `1` bit → `+24`: `mixed_block_flag`
     - `5` bit → `+26`; `5` bit → `+28`; `+30 = 0`
     - `3` bit → `+32`; `3` bit → `+34`; `3` bit → `+36`
     - derivati: `+38 = 8` se `block_type==2 && mixed==0`, altrimenti `+38 = 7`; `+40 = 20 − [+38]`
   - se `window_switching == 0`:
     - `5` bit → `+26`; `5` bit → `+28`; `5` bit → `+30`
     - `4` bit → `+38`; `3` bit → `+40`, con clamp `region0+region1 ≤ 20`
     - `+22 = 0`, `+24 = 0`
   - coda comune:
     - `1` bit → `+42`
     - `1` bit → `+44`
     - `1` bit → `+46`: `count1_table_select`

Usi downstream verificati dei campi lato grana (base `out + ch*0x50 + gr*0x24 + 12`):

- `+2` (`big_values`): usato da `B008D1C4`, shiftato/clampato a 576.
- `+14/+16/+18`: `table_select[0..2]` usati da `B008D1C4` (gate `>31` → azzeramento regione).
- `+22` overall / `block_type`: letto da `B008D040` e dai reader scalefactor.
- `+46` overall: `count1_table_select`, letto da `B008D1C4` (`[grana+34]` nella sua base) per scegliere il decoder quadruple.

## Huffman

Catena di decode per grana/canale:

`B008D634` (orchestratore) → scalefactor (`B008D774`, `B008DC1C`, `B008DFFC`) → `B008D040` (wrapper) → `B008D1C4` (driver regioni) → decoder coppie/quadruple → `B008E348` (stage successivo).

| Elemento | VA | Note |
|---|---:|---|
| Orchestratore grana/canale | **`B008D634`** | chiama compute/read scalefactor, poi Huffman, poi `B008E348` |
| Wrapper Huffman | **`B008D040`** | bound regioni da tabelle bande `S + mode*0x4C` (mode = byte `[ctx+1]`, `≤9`) oppure default `0x24/0x240` per blocchi corti; accounting bit-reservoir e memset coda |
| Driver regioni | **`B008D1C4`** | peek 32 bit dal reservoir; gestisce regione0/regione1/count1, gate `table_select>31`, zero-fill via veneer `B0090B94` |
| **Decoder coppie** | **`B0090148`** | Huffman canonico: primary lookup su peek 26 bit (`&0x3E`), walk secondario bit-per-bit, escape linbits se il nibble valore è `0xF`, bit di segno; refill inline dei byte con wrap `0x800` |
| **Decoder quadruple A** | **`B00903EC`** | usato con `count1_table_select == 0`; tabella byte: nibble alto = lunghezza codice, bit bassi = `v,w,x,y` + segni |
| **Decoder quadruple B** | **`B0090558`** | usato con `count1_table_select != 0`; peek complementato a lunghezza fissa, senza tabella esterna |
| Reader reservoir | `B0088B88` | veneer `B0086098 → B0088B88`; usato dai reader scalefactor `B008DC1C`/`B008DFFC` |
| Helper bitpos reservoir | `B008C160` / `B008C168`, `B008C178` | veneer `B00860D8`, `B00860E0`, `B00860DC` |

Nel driver `B008D1C4`:

- il buffer reservoir è `ctx_reservoir+0x10`, con bitpos a `[ctx_reservoir+4]`, indice byte `&0x7FF` e mirror a `+0x800`;
- per ogni regione legge `table_select` da grana `+14/+16/+18`;
- puntatore tabella pair = `[[subctx+96] + table_select*4]`;
- linbits = byte da `[subctx+100]` indicizzato per `table_select`;
- terzo array = `[subctx+104]` (flag/byte per tabella, usato soprattutto nel ramo count1).

## Tabelle Huffman e struct statiche

Le tabelle dati stanno nello span caricato **`B0090C48–B0094840`**. La struct statica dei puntatori è a **`B0091684`** (raggiunta a runtime tramite `[ctx+44]`; i suoi campi puntatore sono già risolti nell'immagine caricata, nessun writer trovato nei dump `B008/B00A`).

Campi rilevanti della struct a `B0091684`:

| Campo | Valore | Contenuto |
|---|---:|---|
| `+0x28` | `B00942E8` | tabella quadruple A (64 byte, `B00942E8–B0094327`) |
| `+88` (`0x58`) | `B0091048` | tabelle bound di regione/bande, stride `0x4C` per modo |
| `+96` (`0x60`) | `B0094328` | array di 32 puntatori alle tabelle pair |
| `+100` (`0x64`) | `B00943A8` | array `linbits[32]` |
| `+104` (`0x68`) | `B00943C8` | array flag[32] (byte 0/1) |

Array puntatori tabelle pair a `B0094328`:

```text
[0]  NULL        [1]  B0092CB8   [2]  B0092CF8   [3]  B0092D3C
[4]  NULL        [5]  B0092D80   [6]  B0092DE0   [7]  B0092E2C
[8]  B0092ED4    [9]  B0092F7C   [10] B0093008   [11] B0093120
[12] B0093224    [13] B0093314   [14] NULL       [15] B0093724
[16..23] B0093B04 (condivisa)
[24..31] B0093F14 (condivisa)
```

- Dati tabelle pair: **`B0092CB8–B00943A8`** (formato packed tree usato da `B0090148`).
- `linbits[32]` a `B00943A8`:

```text
0,0,0,0, 0,0,0,0, 0,0,0,0, 0,0,0,0,
1,2,3,4, 6,8,10,13, 4,5,6,7, 8,9,11,13
```

- `[ctx+40]` a runtime = puntatore al buffer spettro di uscita per canale (stride `0x900` = 576 word); `[ctx+44]` = puntatore alla struct statica `B0091684`; `[ctx+0x11C]` lato frame decoder = sede di `main_data_begin` nella struct side-info riusata dai path di estrazione (`B008661C`/`B008B154`).

## Offset nel flash EX67604

File: `unpack/cores/0037_EX67604_core_from_flash.bin` (offset calcolati dai load in `unpack/ram_0037/map.json` e verificati con match byte-a-byte col dump frontend).

| VA | Elemento | Offset flash |
|---|---|---:|
| `B0086094` | veneer getbits frame | `0x36932C` |
| `B0088B40` | getbits frame `(buffer,n,&bitpos)` | `0x36BDF8` |
| `B008D040` | wrapper Huffman | `0x36FB44` |
| `B008D1C4` | driver regioni Huffman | `0x36FCC8` |
| `B008ED10` | wrapper side-info | `0x371824` |
| `B008ED6C` | parser side-info MPEG-1 | `0x371880` |
| `B0090148` | decoder coppie Huffman | `0x372C7C` |
| `B00903EC` | decoder quadruple A | `0x372F20` |
| `B0090558` | decoder quadruple B | `0x37308C` |
| `B0091684` | struct statica tabelle/subctx | `0x374214` |
| `B00942E8` | tabella quadruple A | `0x376EA8` |
| `B0094328` | array puntatori tabelle pair | `0x376EE8` |
| `B00943A8` | `linbits[32]` | `0x376F68` |

## Caveat

- L'inizializzazione runtime di `[ctx+44] → B0091684` non è nei disassembly frontend `B008/B00A`: avviene fuori dai dump analizzati (init/kernel). I puntatori dentro la struct statica sono tuttavia già presenti e risolti nell'immagine EX67604 caricata.
- La mappatura semantica campo-per-campo di alcuni word intermedi della struct grana (es. il campo 4 bit a overall `+18`) è descritta per offset di storage e per uso downstream verificato; non si afferma un nome ISO aggiuntivo quando il downstream non lo conferma.

## Presenza cross-versione / cross-core (check rapido, 2026)

Domanda: MP3REF è una peculiarità dei core IR4 `< 2.11`? **No.**

Metodo: i `unpack/archive/*/core.bin` sono il payload core **compresso LZO** (fsapi `isu_core_t`); decompressi con `lzallright.LZOCompressor.decompress` dal venv `/home/eddi/fsapi-venv` (verificato byte-exact vs `unpack/cores/0037_EX67604_core_from_flash.bin`, md5 `1490740cbd66491fb436c9ea96fabaf5`). Sul decompresso cercate 4 firme ricavate dal build 0037 EX67604 (2.10.13): `linbits[32]` @ `B00943A8`, tabella quad-A (32 B) @ `B00942E8`, prologo parser side-info MPEG-1 @ `B008ED6C` (24 B), prologo pair decoder @ `B0090148` (24 B).

Esito su **144/144** core d'archivio, nessuna decompressione fallita — tutte le 4 firme presenti in ogni file:

| Bucket versione SDK | Core totali | con tabelle Huffman (`linbits`+quad-A) | con codice side-info+pair-decoder |
|---|---|---|---|
| `< 2.11` (2.5.15 … 2.10.13) | 67 | 67/67 | 67/67 |
| `2.11.x` | 36 | 36/36 | 36/36 |
| `2.12–2.13` | 20 | 20/20 | 20/20 |
| `>= 2.14` (fino a 2.14.35 / 0513) | 21 | 21/21 | 21/21 |

Esempi positivi al di fuori di 0037: `0015_V2.5.15`, `0289_V2.9.10` (`<2.11`); `0035_V2.11.12`, `0286_V2.11.12` (`2.11.x`); `0388_V2.12.12c`, `0370_V2.13.18c`; `0513_V2.14.35.EX86156-1B28`, `0445_V2.14.20c` (`>=2.14`).

Conclusione: la stessa libreria MP3REF (side-info + Huffman Roberts, tabelle incluse) è linkata in **tutti** i core IR4 dell'archivio, da 2.5 a 2.14.35 — non è una peculiarità `< 2.11` di 0037. Le firme codice coincidono byte-per-byte anche cross-versione, segno di build della libreria invariata; cambiano al più gli indirizzi di load (scatter) del singolo core.
