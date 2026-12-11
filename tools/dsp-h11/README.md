# DSP H11 — harness di verifica (0037 USB-MP3)

Script per verificare i kernel DSP della front-end MP3 del firmware Roberts
iStream2 (0037) emulati con il modello H11 (`METAEMU_TMPL=h11`). Tutta la
documentazione di fondo: `docs/DSP_H11.md`.

Spostati qui da `/tmp/kd` (dove erano stati generati) per non perderli.

## Uso

Lancia un run del firmware con KDUMP/strumentazione, poi elabora i dump.

```bash
# 1) run con KDUMP (es. stereo b008c2e8 su 0x820036c8, header, ecc.)
KD="b008c2e8:82002318:40:/tmp/kd/hc,b008c2e8:820036c8:1000:/tmp/kd/spect" \
  tools/dsp-h11/run.sh pair METAEMU_KDUMP_N=24
```

`run.sh` imposta USB/keys/default e accetta varlabili (`TMPL`, `M`, `KD`). I file
vanno in `/tmp/kd/`.

## Script

| script | verifica / usa |
|---|---|
| `aa.py`   | antialias `b00906a4`: boundary-samples vs modello cos |
| `lsq.py`  | fit lineare (lstsq) + match righe cos — es. IMDCT `b008f780` |
| `syna.py` | sintesi `b008f4c0`: fit lineare + righe N |
| `wfa.py`  | finestra/overlap `b008fba4`: pesi tmp|ovl |
| `syn2.py` | altra vista sintesi |
| `ana.py`, `cmp.py`, `im.py` | utilità indicatori/confronti |
| `run.sh`  | wrapper del run-flash con USB+keys |

## Note

- `METAEMU_KDUMP` lunghezza = hex base-16 **senza** prefisso `0x` (es. `240`),
  altrimenti la voce viene scartata in silenzio.
- Il reference minimp3 strumentato e i file (`tpreaa.f32`, `tq.npy`, `tpcm.s16`)
  stanno in `/tmp/ref` (fuori repo).