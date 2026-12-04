# metaemu-isutool

Compilati da `build_linux.sh` / `build_windows.sh` (o `cargo build --release -p metaemu-isutool`):
`metaemu-isu-to-flash`, `metaemu-isu-to-sap`.

## metaemu-isu-to-flash — flash AT45 sintetica da `.isu.bin` (radio senza dump completo)

    metaemu-isu-to-flash <in.isu.bin> <out.bin> [--donor dump.bin] [--nvram auto|keep|erase] [--pages N]

1. **Donor**: dal dump donatore copia page 0 (header 16 B, CRC residuo 0x1D0F) e le
   pagine della block chain da AT45 0x60000 (stage2 + imageA + imageB). Usare un
   donor FS2026-0500 (il bootloader dipende dal SoC, non dalla customisation).
2. **App**: la `.sap` (isu[H..], MD5 verificato) va scritta lineare alla pagina del
   boot script, ricavata dall'ISU (`next` del primo record − len; 682 = 0xAA800,
   3370 = 0x34A800 per 0203/0259/0260/0289). Se diversa dal donor, page 0 u32@8 +
   CRC vengono ripatchati. Nessuno shift dell'FSH1: l'FS sta già sul confine
   0x4000 successivo al core (0x230000 per l'ISU 0037, 0x234000 nel dump reale
   perché il core del dump è più lungo).
3. **Config**: pagina 128 (0x10800) = `<module>_V<version>.bin`; NVRAM utente (pagine
   < app non usate dal bootloader) tenuta dal donor solo se la customisation coincide
   (`auto`), altrimenti 0xFF. La **FSMD** (ultime 128 pagine, magic `FSMD`: dati di
   fabbrica/calibrazione del modulo, mai presenti nell'ISU) è **sempre** copiata dal
   donor: senza, il core 0286 va in overflow dello stack (loop di interrupt) a ~99M istr.
4. **Geometria**: 528 B × 8192 pagine; se la sap non entra (app + sap + 128 FSMD)
   le pagine raddoppiano (16384, l'emulatore riporta allora AT45DB642: status 0xBC).
5. **Validazione**: catena boot script fino a EXEC con CRC di record e payload,
   magic LZO, FSH1 allineato 0x4000. Se fallisce, non scrive l'output.

Testato: tutti i 145 `.isu` FS2026-0500 in `frontier-silicon-firmwares` (0289 →
16384 pagine). FS2026-0200 / FS2028 / FS2340 vengono rifiutati (altro layout).
0286 V2.11.12 avviato in metaemu fino a core EXEC + MEOS.

## metaemu-isu-to-sap — `.isu.bin` → `.sap.bin` (DFU/web upload)
