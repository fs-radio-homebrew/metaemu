# Prompt per riprendere il lavoro su immagini e skin

Copia da qui in giù in una nuova chat, con la cartella `metaemu` collegata.

---

Riprendi il lavoro sulle radio FS2026-0500 in `metaemu`.
Prima leggi `skin\LIST.md` (ID -> modello), `skin\STATO_IMMAGINI.md` (stato e dubbi) e `skin\URL.md` (link miei), poi guarda i file presenti: fa fede la cartella.

## Regole
- Non toccare `config\0037.yaml` e `config\0286.yaml`.
- Non sovrascrivere le immagini già presenti; se serve sostituirne una, chiedimelo prima.
- Salva sul disco ogni radio appena è pronta.
- Nel dubbio sul modello segnalalo, non indovinare.

## 1. Immagini `skin\xxxx.png`
Foto reale del prodotto, non generata con AI: "Straight-on flat front studio product photo, even studio lighting, no angle or perspective."
PNG ritagliato sul prodotto, massimo 1200 px di lato.
- Mancano: `0069` (modello sconosciuto), `0150` (variante SIRD 14 incerta), `0364` Roberts RS1, `0452` ALDI LIFE IWR 271 (marchio Terris), `0528` Hama IR350, `0841` Kathrein DAB+ 10 tower. Le ultime cinque hanno solo una foto angolata in `_angolate\`.
- Da verificare: `0144` (modello in foto non confermato), `0178` (lista AE800, foto AE8000), `0020` e `0027` (forse generate).
- Angolate: `0015`, `0052`, `0072`, `0074`, `0213`. Piccole: `0212`, `0237`, `0310`, `0388`, `0487`, `0605` (anche tagliata a destra).
- Se una foto cambia dimensioni o ritaglio, la sua skin va rimisurata.

Metodo: ricerca immagini di DuckDuckGo nel browser integrato; `_strumenti\salva.py` scarica e ritaglia senza sovrascrivere; `_strumenti\raddrizza.py` corregge la prospettiva.

## 2. Config `config\xxxx.yaml`
- `product:` contiene il nome esatto; resta `(autodetected)` finché la descrizione hardware non è stata sistemata a mano.
- La sezione `skin:` è in coda al file, sul modello di `0037`. La genera `_strumenti\genera_skin.py [id ...]`: coordinate in percentuale misurate sulla foto, rieseguibile. Attenzione: riscrive la sezione, quindi perde le modifiche fatte a mano nello YAML.

Da fare:
- Mappare i tasti sul firmware: `panel: "ladder:<ch>:<index>"`, `panel_press`, `panel_encoder`. Senza, un clic stampa solo "not mapped yet". In `0020` e `0027` i valori sono copiati da `0037`, non verificati.
- Tasti con etichetta illeggibile, chiamati `keyN`: `0039`, `0127`, `0310`, `0605`, `0723`, `0724`.
- `0082`: da confermare quale manopola laterale è il volume.
- `0379`: il firmware si dichiara "MEDION P85035", la lista dice P85105.
- Aggiungere la skin quando arriva la foto: `0150`, `0364`, `0528`, `0841`.
- Nome prodotto ignoto: `0036 0093 0099 0100 0125 0152 0154 0186 0284 0289 0296 0338 0370 0462 0474 0521 0563 0650 0651 0748 0793`.

Nota: `0052` è Argon Audio iNet3+, NON DigitRadio 580 (`URL.md` e il `CLAUDE.md` del progetto hanno ancora il nome vecchio).
