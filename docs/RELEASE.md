# Runbook delle release: niente percorsi personali nei binari

Il compilatore inserisce nei binari i percorsi assoluti dei sorgenti (per esempio nei messaggi di panico delle
librerie in `~/.cargo/registry`). Senza rimappatura, il binario contiene il nome dell'utente della macchina di build.

Le ricette di compilazione restano quelle di [BUILD_PGO.md](BUILD_PGO.md) (Windows), [BUILD_ANDROID.md](BUILD_ANDROID.md)
e `scripts/build_release.ps1`. Qui si aggiunge la rimappatura con `--remap-path-prefix` e il controllo del risultato.

**Stato: NON PROVATO.** Né la procedura (scritta il 2026-11-26) né lo script `scripts/check_release_paths.py` sono
stati eseguiti su una build. Alla prima release vanno verificati, e questo paragrafo aggiornato.

## Regole generali

- Compilare da un `git archive` pulito del commit da pubblicare.
- Rimappare la cartella del profilo (copre `.cargo` e `.rustup`) e la cartella di build, se è fuori dal profilo.
- Le flag **non** vanno scritte con il proprio percorso in nessun file del repository: si usano le variabili
  d'ambiente.
- `RUSTFLAGS` e `CARGO_ENCODED_RUSTFLAGS` sostituiscono le flag di `.cargo/config.toml`;
  `CARGO_ENCODED_RUSTFLAGS`, se presente, ha la precedenza su `RUSTFLAGS`. Dopo la build va tolta dalla sessione.
- La rimappatura cambia l'hash del binario ma non deve cambiare la ricerca: bench a profondità 18, 1 thread,
  identico a quello della build senza rimappatura.

## Windows (senza PGO) e Android

`scripts/build_release.ps1` e la ricetta Android impostano `RUSTFLAGS=""`: per non modificarli si usa la variabile
con precedenza (separatore fra flag: carattere 0x1F, così i percorsi con spazi non si spezzano).

```powershell
$sep = [char]0x1F
$env:CARGO_ENCODED_RUSTFLAGS = "--remap-path-prefix=$($env:USERPROFILE)=~$sep--remap-path-prefix=$($PWD.Path)=."
.\scripts\build_release.ps1        # oppure i comandi di BUILD_ANDROID.md
Remove-Item Env:CARGO_ENCODED_RUSTFLAGS
```

Attenzione: con questa variabile il `RUSTFLAGS=""` dello script non è più l'ultima parola. Il controllo dello script
sulle `target_feature` e sul disassemblato resta obbligatorio e non deve essere saltato.

## Windows con PGO

`cargo-pgo` gestisce da sé `RUSTFLAGS`: **non** usare `CARGO_ENCODED_RUSTFLAGS`, che potrebbe far ignorare le flag
del profilo. Impostare `RUSTFLAGS` con la sola rimappatura prima di `cargo pgo instrument build` e di
`cargo pgo optimize build`:

```powershell
$env:RUSTFLAGS = "--remap-path-prefix=$($env:USERPROFILE)=~ --remap-path-prefix=$($PWD.Path)=."
```

Da verificare alla prima prova: che `cargo-pgo` **aggiunga** le sue flag a queste (resoconto dei file `.profraw`
usati nella fase di ottimizzazione), che i nodi siano identici e che restino valide le verifiche di BUILD_PGO.md.
Richiede percorsi senza spazi.

## Linux aarch64 (sul server di build)

```bash
RUSTFLAGS="--remap-path-prefix=$HOME=~ --remap-path-prefix=$PWD=." cargo build --release
```

Controllare prima che non ci siano flag in `.cargo/config.toml` da conservare per quel target (`RUSTFLAGS` le
sostituisce).

## Verifica obbligatoria, su ogni file da pubblicare

```text
python scripts/check_release_paths.py <file> [<file> ...]
```

Lo script cerca nel binario (testo ASCII e UTF-16) il nome utente e la cartella del profilo della macchina su cui
gira, e qualunque percorso del tipo `Users/<nome>`, `/home/<nome>` o `.cargo/registry` preceduto da una cartella
personale. Esce con codice 1 se trova qualcosa e **non stampa il valore trovato**. Un binario che non passa non si
pubblica.

- Eseguirlo sulla macchina di build; per un binario costruito altrove, passare `--word <nome-utente>`.
- Controprova, per sapere che il controllo funziona: sulla `luna-v4.2.0-windows-x86_64.exe` già pubblicata, con
  `--word` uguale al nome utente di build, **deve fallire**.

## Cosa questa procedura non fa

- Non tocca le release già pubblicate: i loro binari contengono ancora i percorsi.
- Non rimappa percorsi inseriti da strumenti che non sono `rustc` (per esempio un linker o un compilatore C):
  se ce ne sono, li segnala il controllo.
- Non rimuove nulla dalla cronologia git.
