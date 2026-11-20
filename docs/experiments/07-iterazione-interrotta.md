# 07 — Accettare il risultato parziale di un'iterazione interrotta

## Passo 0 — lettura del codice (PRIMA del protocollo)

Riferimenti a `src/search.rs` sul commit base `3d49a5b` (`origin/main`).

### Il ciclo delle mosse radice e la gestione dell'interruzione, oggi

`negamax` (dichiarata riga 578) gestisce la radice (`ply == 0`) con lo
stesso corpo di ogni altro nodo — non esiste un ciclo "radice" separato.
Il ciclo sulle mosse è alle righe 702+ (`legal_moves`), con il corpo
rilevante alle righe 808-864:

- Riga 808: `if board.esegui_mossa(&m, ...)`. Riga 817: `let mut val;`.
- Riga 819-820: la PRIMA mossa provata usa sempre finestra piena
  (`-negamax(..., -beta, -alpha, ...)`).
- Righe 821-848: le mosse successive usano **PVS+LMR**: una ricerca a
  finestra nulla (riga 839, `-alpha-1, -alpha`), con riduzione LMR se
  applicabile (righe 828-837); se il risultato supera `alpha` E la
  riduzione era >0, si riesegue a profondità piena ancora a finestra
  nulla (riga 842); se il risultato supera `alpha` e resta sotto
  `beta`, SOLO ALLORA si riesegue a **finestra piena** (righe 845-847,
  `-negamax(..., -beta, -alpha, ...)`).
- Riga 850: `board.annulla_mossa(...)`.
- **Riga 852: `if info.stopped { return 0; }`** — questo è il controllo
  dopo la chiamata ricorsiva che Daniele chiede (non riga ~844: quella
  è dentro il blocco PVS, il controllo di stop che conta per TUTTE le
  mosse, radice compresa, è qui). Se l'interruzione (impostata da
  `check_time()`, riga 323, chiamata a riga 596 all'ingresso di
  `negamax` e a riga 975 in `quiescence`, oppure dal segnale esterno
  `stop_signal`) è scattata in QUALUNQUE punto della ricerca appena
  fatta per la mossa `m` (a qualunque profondità sotto), la funzione
  **ritorna 0 immediatamente**, SALTANDO le righe 854-864 che
  aggiornerebbero `best_val`/`pv_line`/`alpha`.
- Righe 854-858: SOLO se non interrotta, se `val > best_val` si
  aggiorna `pv_line.moves[0] = m` e si copia la PV del figlio.

**Conseguenza per la radice**: dato che il controllo a riga 852 c'è ad
OGNI livello della recursione (radice compresa, essendo la radice
`ply==0` lo stesso codice), se l'interruzione scatta mentre si cerca
la mossa radice N, il ritorno a riga 852 fa uscire dalla chiamata di
`negamax` per quella mossa SENZA toccare `pv_line`/`best_val` di
QUEL livello — e la chiamata appena fatta ritorna 0 al chiamante, che è
a sua volta soggetto allo stesso controllo (riga 852, stesso livello
superiore) e quindi ritorna 0 a sua volta, risalendo fino alla chiamata
di `negamax` fatta da `iterative_deepening` a riga 504. Il risultato:
**l'intera chiamata di `negamax` alla radice per questa iterazione di
profondità ritorna 0**, e il `pv_line` passato da
`iterative_deepening` (righe 489, 504) contiene solo gli aggiornamenti
delle mosse radice PRECEDENTI quella interrotta (quelle completate per
intero prima dell'interruzione) — non quella interrotta, non quelle
successive mai tentate.

`iterative_deepening` (dichiarata riga 455/459):
- Riga 503-525: il ciclo di aspirazione (`loop { ... }`). **Riga 506**:
  `if info.stopped { break; }` — rompe il ciclo di aspirazione (non
  quello delle profondità) appena l'interruzione è vista qui.
- **Riga 527**: `if info.stopped && depth > start_depth.max(1) { break; }`
  — qui è il controllo che Daniele indica come "~519" (la riga esatta è
  527 su questo commit; il contenuto corrisponde). Rompe il ciclo
  `for depth in ...` (riga 488), cioè SCARTA l'intera iterazione di
  questa profondità — ECCETTO quando `depth == start_depth` (la
  primissima iterazione che questo thread esegue, tipicamente
  profondità 1): in quel caso il controllo è `false` e si passa
  comunque a riga 529 `if pv_line.len > 0`, usando quel che c'è anche
  se incompleto. In pratica alla profondità 1 l'esito è quasi sempre
  completo comunque (pochissimi nodi), quindi questo caso limite non
  cambia il comportamento osservabile.
- Righe 529-565: SOLO se non si è rotti al passo precedente, si
  aggiornano `best_move`/`last_completed_depth`/i contatori di
  stabilità e si stampa `info depth ...` (righe 545-565) — **mai** per
  un'iterazione interrotta a `depth > start_depth`.

### Aspirazione, PVS e LMR alla radice: come interagiscono

Tre meccanismi indipendenti, tutti applicati anche alla mossa radice:
1. **Aspirazione** (righe 490, 498-525): la finestra `[alpha, beta]`
   dell'INTERA iterazione di profondità è centrata sul punteggio della
   profondità precedente. Se il punteggio della radice esce da quella
   finestra (fail-low: `score <= alpha` riga 508; fail-high:
   `score >= beta` riga 517), si allarga la finestra e si RIESEGUE
   l'intera chiamata di `negamax` alla radice (stesso `pv_line`,
   sovrascritto da capo). Il punteggio riportato da un tentativo
   fail-high/fail-low NON è un valore validato alla finestra piena:
   è solo un limite (superiore o inferiore).
2. **PVS** (righe 817-848): per le mosse radice dopo la prima, il
   valore iniziale è da una ricerca a **finestra nulla** (righe 820 e
   839), che risponde solo alla domanda "supera `alpha` o no" — non è
   un punteggio esatto. Solo se supera `alpha` e resta sotto `beta` si
   fa la ricerca a finestra piena (846) che produce un valore
   affidabile.
3. **LMR** (righe 828-837): applicata PRIMA della ricerca a finestra
   nulla per le mosse tarde e quiete — una riduzione di profondità, non
   di finestra. Se il risultato ridotto supera `alpha`, si rifà a
   profondità piena (842) ma ANCORA a finestra nulla; solo dopo,
   eventualmente, a finestra piena (846).

### Condizioni in cui il risultato parziale di una mossa radice NON è affidabile

1. **Interruzione durante la ricerca di quella mossa** (a qualunque
   profondità del suo sottoalbero): oggi scartata per costruzione
   (riga 852), null'altro da aggiungere — rimane il caso base da NON
   accettare in nessuna versione nuova della regola.
2. **Fail-high/fail-low di aspirazione**: un punteggio `<= alpha` o
   `>= beta` al livello dell'intera iterazione di profondità (righe
   508/517) è un limite, non un valore — non affidabile come punteggio
   esatto della mossa, anche se la ricerca per quella specifica mossa
   si fosse "completata" nel senso di non essere stata interrotta dal
   tempo.
3. **Ricerca a finestra nulla non ripetuta a finestra piena**: se
   `val > alpha` ma la condizione di riga 845 (`val < beta`) non è mai
   stata valutata perché l'iterazione si è fermata prima (interruzione
   subito dopo la finestra nulla, righe 820/839/842), il valore `val`
   di quella mossa è solo "supera `alpha`", non un punteggio preciso —
   non affidabile come nuovo miglior punteggio, anche se si volesse
   accettare la mossa come nuova migliore.
4. **Ricerca interrotta** (caso generale di 1): qualunque chiamata che
   abbia visto `info.stopped` diventare vero in un punto qualsiasi del
   proprio sottoalbero.

### Regola di accettazione proposta (minima e corretta)

Accettare una NUOVA mossa radice migliore **SOLO SE TUTTE** le
condizioni seguenti sono vere per quella mossa, in questa iterazione
di profondità:
- la sua ricerca a **finestra piena** (non a finestra nulla, non
  un'iterazione di aspirazione fail-high/fail-low) è **COMPLETATA**
  (nessuna interruzione vista durante o immediatamente dopo la
  chiamata che l'ha prodotta);
- il punteggio risultante è **strettamente dentro la finestra**
  corrente (`alpha < val < beta`, non `<=`/`>=` su nessuno dei due
  lati — un punteggio che tocca un bordo è di nuovo un limite, non un
  valore esatto, per lo stesso motivo del punto 2 sopra);
- la PV copiata (`pv_line`) è valida (lunghezza > 0, prima mossa =
  `m`).

**Altrimenti** (qualunque di queste non valga) resta la migliore mossa
dell'iterazione di profondità PRECEDENTE — esattamente il
comportamento di oggi, nessun cambiamento in quel caso.

### Punteggio e PV riportati in `info`

Nessun cambiamento alle righe 545-565 (`info depth ...`): quelle
restano stampate SOLO per un'iterazione di profondità completata per
intero, come oggi. Il cambiamento proposto riguarda **solo** quale
mossa/punteggio finiscono nel `bestmove` finale quando l'iterazione in
corso viene interrotta: oggi si usa sempre l'iterazione di profondità
precedente per intero; con la regola sopra, se ALMENO UNA mossa
radice della profondità CORRENTE ha superato la mossa precedente con
un completamento di finestra piena valido, si userebbe quella —
altrimenti, invariato, quella della profondità precedente. Nessuna
riga "info depth N" aggiuntiva o diversa viene stampata per
un'iterazione che non si è completata per intero.

## Stato dell'arte

Cercato il 2026-11-20 (memoria da letture precedenti per questo
progetto, non riletto oggi riga per riga — **etichetta: memoria**):
sorgenti pubblici di Stockfish e di altri motori open-source separano
tipicamente il controllo del tempo "fra una mossa radice e la
successiva" da quello "dentro" la ricerca di una mossa radice, e
tengono la miglior mossa radice GIÀ completata quando il tempo scade a
metà della mossa radice successiva — variante della stessa idea qui
proposta. **Variante di tecnica nota** (riferimento: pagina CPW "Time
Management" — distinzione fra interruzione a grana di iterazione e a
grana di mossa radice, pratica comune — etichetta: memoria, non
riletta oggi). Non trovata una fonte pubblica che discuta
specificamente la condizione "finestra piena completata E punteggio
strettamente dentro la finestra" come qui enunciata: è la
formalizzazione minima corretta per QUESTO motore (aspirazione+PVS),
non necessariamente descritta così altrove.

## Ipotesi

Accettando il risultato di una mossa radice della profondità in corso
quando la sua ricerca a finestra piena è completata (anche se
l'iterazione nel suo complesso viene poi interrotta su una mossa
radice successiva), il motore smette di scartare per intero il lavoro
già fatto e validato in quell'iterazione — a parità di tempo di
calcolo, potrebbe giocare la mossa trovata un po' più spesso rispetto
a scartarla sempre, specialmente nei controlli brevi dove le
interruzioni a metà iterazione sono più frequenti.

## Una sola variabile

Nessun'altra modifica. In particolare: **non** si tocca il limite
soft (esperimento 06, già integrato), **non** si tocca la guardia (ii)
(esperimento 05, esclusa), **non** si cambia la formula di allocazione
del tempo (`main.rs`), **non** si tocca la TT (letture/scritture,
`tt.rs`) — solo la logica di accettazione del risultato di una mossa
radice descritta sopra.

## Tipo: funzionale (fasi B/C, non pre-registrate ora) / Fase A: non funzionale per costruzione

La Fase A di questo protocollo usa SOLO contatori che non cambiano il
comportamento (vedi "Cambiamento esatto" sotto) — il gate per la Fase
A è quindi l'identità dei nodi, non un SPRT. Una eventuale Fase B/C
(modifica reale del comportamento, SPRT) NON è pre-registrata in
questo documento: lo sarà solo dopo l'esito della Fase A, se
l'esposizione supera la soglia (vedi "Regola di decisione").

## Cambiamento esatto (Fase A, Passo 2)

Contatori aggiunti in `SearchInfo`/`negamax`/`iterative_deepening`,
tutti dietro un flag disattivabile (default: disattivato), che NON
cambiano alcuna decisione di ricerca: incrementati in lettura dei
valori già esistenti (`info.stopped`, `alpha`/`beta`/`val` al momento
del controllo di riga 852, `depth`, `elapsed`/`info.soft_limit` alla
riga 541). Nessuna riga di logica di ricerca modificata.

## Metrica offline e soglia (Fase A)

Prima di qualunque SPRT: **esposizione** = frazione di mosse GIOCATE
(non di iterazioni) in cui la regola di accettazione sopra avrebbe
scelto una mossa radice diversa da quella effettivamente giocata
oggi — misurata su partite vere (non su una singola posizione), con
IC bootstrap per partita.

- **Esposizione >= 2%**: si prosegue con le Fasi B (implementazione
  reale) e C (SPRT) — da pre-registrare separatamente, dopo questo
  esito.
- **Esposizione < 0,5%**: NESSUN SPRT. Esito registrato: "esposizione
  troppo bassa" — non un giudizio sulla forza, un fatto sulla
  frequenza con cui la regola potrebbe mai intervenire.
- **Fra 0,5% e 2%**: decide Daniele, con i dati della Fase A davanti.

**Nessun giudizio sulla forza è tratto dalla Fase A**: la frazione di
mosse in cui la regola cambierebbe scelta non dice nulla, da sola, su
se quella scelta sarebbe stata migliore o peggiore — è una misura di
quanto spesso il meccanismo anche potrebbe attivarsi, non del suo
effetto.

## Valore di conoscenza

La tecnica (accettare una mossa radice da un'iterazione parzialmente
completata) è comune nella letteratura dei motori (vedi "Stato
dell'arte"); il valore qui non è "è una buona idea in generale" (già
noto che lo sia altrove) ma **locale**: quanto spesso si applicherebbe
in QUESTO motore, con QUESTA architettura di aspirazione/PVS/LMR, a
QUESTI controlli di tempo — un dato che nessuna fonte esterna può dare.
Anche con esposizione sotto soglia, resta utile sapere il tempo medio
rimasto non usato nelle iterazioni scartate (misura (d) sotto): se
alto, potrebbe indicare un margine di tempo sistematicamente sprecato
anche a parità di questa specifica proposta. Da registrare in
`docs/PERF_NOTES.md` indipendentemente dall'esito. Possibile nota
pubblica se il dato sull'esposizione è interessante anche sotto
soglia: da confermare con Daniele prima di pubblicare.

## Regola di decisione

Vedi "Metrica offline e soglia" sopra — è la regola di decisione di
QUESTA fase (A). Nessuna regola SPRT è pre-registrata qui: lo sarà,
separatamente, solo se la Fase A supera la soglia.

## Zona grigia

Esposizione fra 0,5% e 2%: decide Daniele (vedi sopra) — non una
regola automatica.

## Condizione di stop

Qualunque differenza nei nodi del gate di identità (bench depth 18 o
100 posizioni) durante la Fase A significherebbe che i contatori NON
sono davvero senza effetto collaterale — fermarsi e riportare,
indipendentemente da cosa mostrano i contatori stessi.

## Effetto atteso e numero di partite previsto (Fase A)

Non applicabile nel senso SPRT (nessun elo0/elo1 qui): il "numero di
partite previsto" per la Fase A è quello richiesto da Daniele, **almeno
100 partite** locali, a prescindere da quando l'IC bootstrap si
stabilizza — non c'è un calcolo di potenza statistica per una stima di
frazione come questo (a differenza di un SPRT trinomiale/pentanomiale).

## Limiti SPRT

Non applicabile alla Fase A. Se si procede a Fase B/C: pre-registrazione
separata, dopo l'esito di Fase A.

## Controllo del tempo

tc = **10+0,1**, IDENTICO per entrambi i lati (strumentato vs
strumentato — stesso identico binario sui due lati, la
strumentazione non introduce asimmetrie). Misura **a tempo vero**
(obbligatorio: la Fase A misura proprio la frequenza delle
interruzioni a metà iterazione, un fenomeno del tempo reale).

## Thread

Threads=1 (convenzione di progetto).

## Hash dei binari

Stesso binario strumentato sui due lati (vedi sopra) — hash da
registrare al momento della build (Passo 2), prima di qualunque dato.

## Book e suo sha256

`UHO_4060_v4.epd`, sha256
`3f499996ff0b674a04f85f2634811d102dd53b5115841e8f11d18e1f550ba2ca`.

## Macchina e carico

**PC locale** (x86-64, NON Oracle — esplicitamente richiesto da
Daniele), carico registrato prima/durante la misura (stesso stile
delle verifiche di stabilità dell'esperimento 05).

## Seed e versioni degli script

Bootstrap per partita: seme **20261201**, 10.000 ricampionamenti (lo
stesso schema già usato per l'esperimento 06).

## Dati e licenze

Non applicabile: nessun dato esterno generato o usato oltre alle
partite di questa stessa misura.

## Numero di test previsti sullo stesso tema

Uno (questa Fase A). Se procede a B/C, resta lo stesso tema, non un
test indipendente — nessuna correzione per test multipli applicata
(coerente con le lezioni già registrate in `docs/METHOD.md` §7).

## Hash del commit del protocollo

Da riempire dopo il commit di questo file, prima di qualunque dato.

---

## Esito

(Da compilare dopo la Fase A, in un commit successivo.)

### Cosa è stato provato

### Risultati misurati

### Esito (positivo / negativo / non concludente) e perché, se noto

### Cosa abbiamo imparato (anche se negativo)
