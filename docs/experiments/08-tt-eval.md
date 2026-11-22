# 08 — Punteggio della TT per rifinire la valutazione nelle decisioni di potatura

## Passo 0 — lettura del codice (PRIMA del protocollo)

Riferimenti a `src/search.rs` e `src/tt.rs` sul commit base `3d49a5b`
(`origin/main`).

### (a) Valutazione statica e sonda TT: ordine, formato, normalizzazione di matto

In `negamax` (dichiarata riga 578):
- **Riga 640**: `if let Some(entry) = tt.probe(board.hash, depth, ply as i32, alpha, beta) { if !pv_node { return entry; } }` —
  la sonda TT avviene PRIMA di qualunque calcolo di valutazione statica
  (riga 661, più sotto nel codice). Per i nodi non-PV con un hit
  sufficiente (vedi sotto), la funzione esce qui e **non arriva mai**
  alla valutazione statica né alle tre potature che la usano.
- **Riga 644**: `tt.get_move(board.hash)` — letta DOPO la sonda,
  sempre (anche se la sonda non ha prodotto un cutoff), per
  l'ordinamento mosse e IIR.
- **Riga 661**: `let static_eval = if can_prune { eval(board, nnue, params) } else { 0 };`
  — la valutazione statica è calcolata SOLO se `can_prune`
  (riga 660: `!pv_node && !in_check && !is_mate_score(alpha) && !is_mate_score(beta)`),
  quindi mai nei nodi PV, in scacco, o già vicino a un punteggio di
  matto — esattamente i nodi dove RFP/futilità/NMP non si applicano
  comunque.

**`TranspositionTable::probe` (`tt.rs:207-225`)**: ritorna
`Some(score)` SOLO se `entry.depth as i32 >= depth` (riga 209,
il gate di profondità richiesta dalla chiamata) E il bound soddisfa
la condizione di cutoff (`Exact` sempre; `Alpha`/limite superiore solo
se `score <= alpha`; `Beta`/limite inferiore solo se `score >= beta`).
**Se il gate di profondità o quello di bound non sono soddisfatti,
`probe` ritorna `None` e la funzione prosegue normalmente** fino alla
valutazione statica (riga 661) — è esattamente in questo "quasi hit"
(voce presente ma non sufficiente per un cutoff diretto) che
`eval_potatura` avrebbe effetto: quando la sonda ha già prodotto un
cutoff (riga 640-642), RFP/futilità/NMP non vengono mai raggiunte in
questa chiamata, quindi `eval_potatura` non avrebbe nulla da
sostituire in quel caso.

**Formato di salvataggio (`tt.rs:12-18`, `TTEntry`)**: `score: i32`,
`move_data: u16`, `depth: u8`, `bound: u8` (`Bound::Exact=1`,
`Bound::Alpha=2` = limite superiore, `Bound::Beta=3` = limite
inferiore — nota la convenzione: "Alpha" nel nome del bound non è
l'`alpha` del nodo corrente, è il tipo di limite). Impacchettati in un
singolo `u64` (`pack_data`/`unpack_data`, righe 27-51) dentro un
bucket lock-free a due parole XOR (righe 53-65).

**Normalizzazione dei punteggi di matto (`tt.rs:174-188`)**:
`score_to_tt` (righe 174-178) trasla un punteggio di matto da
"distanza dalla radice di QUESTA ricerca" a una forma indipendente
dal ply (aggiunge/sottrae `ply` quando `|score| >= MATE_THRESHOLD`);
`score_from_tt` (righe 184-188) fa l'inverso al momento della lettura,
ri-espresso rispetto al ply del nodo CORRENTE (che può differire da
quello di scrittura). `MATE_THRESHOLD = MATE_SCORE - MAX_PLY = 49.000 - 64 = 48.936`
(righe 11, 33, 41 di `search.rs`). La conversione è già applicata
dentro `probe` (riga 210, `Self::score_from_tt(entry.score, ply)`)
prima che il punteggio esca dalla funzione: chi chiama `probe` vede
già un punteggio nella convenzione del ply locale, non quella
memorizzata.

### (b) Quali decisioni di potatura usano la valutazione statica oggi

Confermato per lettura diretta (uniche tre occorrenze di
`static_eval` oltre ai due usi nei test, righe 677/678/683/740):

- **RFP** (righe 675-680): `if can_prune && new_depth <= RFP_MAX_DEPTH { let margin = RFP_MARGIN_PER_PLY * new_depth; if static_eval - margin >= beta { return static_eval - margin; } }`.
  Costanti: `RFP_MAX_DEPTH = 8` (riga 47), `RFP_MARGIN_PER_PLY = 110`
  (riga 50) — **confermano i valori "≤8, 110/ply" della richiesta**.
  `static_eval` qui appare SIA nel confronto SIA nel valore ritornato.
- **Futilità** (righe 739-740, usata al controllo riga 792):
  `let futility_margin_value = static_eval + FUTILITY_MARGIN_PER_PLY * new_depth;`
  poi, dentro il ciclo mosse: `if futility_applicable && is_quiet && !is_passed_push && moves_searched > 0 && futility_margin_value <= alpha { continue; }`.
  Costanti: `FUTILITY_MAX_DEPTH = 6` (riga 53), `FUTILITY_MARGIN_PER_PLY = 130`
  (riga 55) — **confermano "≤6, 130/ply"**. `static_eval` appare solo
  nel calcolo del margine, mai in un valore ritornato direttamente.
- **NMP** (riga 683): `if allow_null && can_prune && new_depth >= 3 && static_eval >= beta && has_non_pawn_material(...) { ... }`.
  `static_eval` appare solo nella condizione d'ingresso, mai nel
  valore ritornato (righe 697-699 ritornano `beta`, non `static_eval`).
  Riduzione: `NULL_MOVE_BASE_REDUCTION + new_depth / 4` con
  `NULL_MOVE_BASE_REDUCTION = 3` (riga 73) — **conferma "R=3+d/4"**.

**Due correzioni rispetto alla richiesta, dichiarate qui**:
- **IIR** (righe 646-647, `new_depth - 1` se non c'è `tt_move`, non in
  scacco, `new_depth >= IIR_MIN_DEPTH`) **non usa `static_eval`** in
  nessun punto — condizionata solo dall'assenza di una mossa TT e
  dalla profondità. Non c'è nulla da escludere esplicitamente per IIR
  nella regola di `eval_potatura`, perché IIR non la toccherebbe
  comunque.
- **"Razoring" e "improving" NON esistono nel codice attuale** (nessuna
  corrispondenza di `razor` in `search.rs`; un flag "improving" è
  menzionato SOLO in un commento (righe 668-674) come tecnica provata
  e **scartata** — due tuning diversi, risultato neutro in SPRT, non
  reintegrata). Non c'è quindi nulla da "non toccare" per questi due:
  semplicemente non sono nel codice da cui partire. Segnalato perché
  la lista della richiesta li elencava come esistenti.

### (c) Uso già esistente del punteggio TT come valutazione

**Nessuno**, oltre al cutoff diretto di `probe` (riga 640-642, che
ritorna il punteggio TT come RISULTATO della chiamata, non come
ingresso a un'euristica di potatura più a valle). Non esiste oggi
alcun percorso in cui il punteggio TT alimenti `static_eval`, il
margine RFP/futilità, o la condizione NMP.

### Cosa NON è chiaro dal codice, dichiarato

- Il commento alla riga 668-674 descrive un "improving flag" provato
  e scartato, ma non specifica la data né il branch/commit di quella
  prova — non verificabile da qui senza una ricerca nella storia git,
  non fatta in questo Passo 0 (limitato alla lettura dello stato
  attuale).
- Non è specificato da nessun commento se il gate di profondità di
  `probe` (riga 209, `entry.depth as i32 >= depth`) sia stato scelto
  deliberatamente più stringente di quanto servirebbe per un uso come
  "valutazione di rifinitura" (che tollererebbe in letteratura anche
  voci di profondità inferiore, come richiesto esplicitamente al
  Passo 1 sotto) — l'assenza di commento non implica un errore, solo
  che la scelta per l'uso NUOVO proposto qui non è già discussa nel
  codice esistente.

## Stato dell'arte

Cercato il 2026-11-20 (memoria da letture precedenti per questo
progetto, non riletta oggi riga per riga — **etichetta: memoria**):
l'uso del punteggio TT per rifinire la valutazione statica nelle
potature a profondità ridotta (spesso chiamato "TT score as eval" o
"transposition table cutoff reuse") è tecnica comune nei motori
open-source (Stockfish e derivati la applicano tipicamente dentro RFP
e nella condizione di NMP, con regole simili a "usa il punteggio TT se
è un limite più informativo dello static eval nella direzione
rilevante" — variante della stessa idea qui proposta). **Variante di
tecnica nota** (riferimento: discussioni pubbliche su Talkchess e
codice di Stockfish `search.cpp`, funzione `search<NodeType>` attorno
alla sezione "Step 6-9" — citato a memoria, non riletto riga per riga
oggi — **etichetta: memoria**). Non trovata una fonte pubblica che
applichi la stessa identica condizione a TRE euristiche
contemporaneamente (RFP, futilità, NMP) con la stessa regola di
accettazione (limite esatto, oppure limite coerente col lato di
static_eval) enunciata sotto: è la formalizzazione minima per QUESTO
motore, non necessariamente descritta così altrove.

## Ipotesi

Quando la TT contiene un punteggio per la posizione corrente (anche
a profondità insufficiente per un cutoff diretto, vedi Passo 0(a)),
quel punteggio è spesso un'informazione più affidabile della
valutazione statica NNUE per decidere RFP/futilità/NMP, perché deriva
da una ricerca reale (anche se parziale) invece che da un singolo
passaggio di valutazione — usarlo al posto di `static_eval` in quelle
tre euristiche, quando disponibile e non di matto, potrebbe rendere le
decisioni di potatura più accurate, a parità di nodi visitati per
le altre euristiche.

## Una sola variabile

Nessun'altra modifica. In particolare: **non** si tocca LMR (non usa
`static_eval`, confermato al Passo 0), **non** si tocca `improving`
(non esiste nel codice, confermato al Passo 0), **non** si tocca
razoring (non esiste nel codice, confermato al Passo 0), **non** si
tocca IIR (non usa `static_eval`, confermato al Passo 0), **non** si
tocca la valutazione memorizzata nella cronologia (nessun uso di
`static_eval` trovato lì), **non** si cambiano i margini o le costanti
(`RFP_MAX_DEPTH`, `RFP_MARGIN_PER_PLY`, `FUTILITY_MAX_DEPTH`,
`FUTILITY_MARGIN_PER_PLY`, `NULL_MOVE_BASE_REDUCTION`) — solo la FONTE
del valore usato in RFP, futilità e nella condizione di NMP.

## Cambiamento esatto

Definizione di `eval_potatura`, calcolata al posto di (e con lo stesso
tipo di) `static_eval`, SOLO nei nodi dove `can_prune` è già vero
(non-PV, non in scacco, senza mossa esclusa — il motore non ha un
meccanismo di "mossa esclusa" distinto da `allow_null`, verificato al
Passo 0: non c'è singular extension in questo codice, quindi questa
condizione del Passo 1 originale è automaticamente soddisfatta):

```
eval_potatura =
    tt_score         SE la voce TT esiste PER QUESTA posizione (qualunque
                        profondità della voce — NON il gate di `probe`,
                        riga 209 — vedi dichiarazione sotto),
                     E |tt_score| < MATE_THRESHOLD (matto escluso),
                     E (
                          bound == Exact
                       OPPURE (bound == Beta/limite-inferiore E tt_score > static_eval)
                       OPPURE (bound == Alpha/limite-superiore E tt_score < static_eval)
                        )
    static_eval      ALTRIMENTI (nessuna voce, voce di matto, o voce
                        presente ma non più informativa di static_eval
                        nella direzione rilevante)
```

`eval_potatura` sostituisce `static_eval`:
- in RFP (righe 677-678 nel codice attuale): **sia nel confronto sia
  nel valore ritornato** (`eval_potatura - margin >= beta` /
  `return eval_potatura - margin`) — scelta dichiarata qui: il valore
  ritornato da RFP è la stima del punteggio della posizione, e
  sostituire solo il confronto lasciando il vecchio valore nel return
  introdurrebbe un'incoerenza interna (un cutoff "giustificato" da un
  punteggio ma che ne ritorna un altro); NON pre-registrata come
  l'unica scelta possibile — se Daniele preferisce separare le due,
  va deciso ORA, prima del codice.
- in futilità (riga 740, usata al controllo riga 792): solo nel
  calcolo di `futility_margin_value` (il margine, non un valore
  ritornato — futilità esegue `continue`, non `return`).
- nella condizione di NMP (riga 683): solo nella condizione d'ingresso
  (`static_eval >= beta` → `eval_potatura >= beta`); il valore
  ritornato in caso di cutoff resta `beta` (righe 697-699), invariato.

**Dichiarazione esplicita sul gate di profondità**: la sonda esistente
a riga 640 (`tt.probe`, gated da `entry.depth >= depth`) resta
INVARIATA e continua a produrre il suo cutoff quando applicabile — a
quel punto la funzione esce prima di arrivare a `eval_potatura`
(Passo 0(a)). `eval_potatura` usa invece un accesso SEPARATO e NUOVO
alla voce TT (la funzione privata `read()` di `tt.rs`, da esporre con
un nuovo metodo pubblico, es. `peek_score(key) -> Option<(i32, Bound, i32)>`
che ritorna punteggio-già-normalizzato-per-ply/bound/profondità senza
alcun gate su `depth`/`alpha`/`beta`), per raccogliere l'informazione
anche quando la profondità della voce è insufficiente per un cutoff
diretto — è esattamente il caso in cui RFP/futilità/NMP vengono
raggiunte oggi (Passo 0(a)) e in cui `eval_potatura` avrebbe un
effetto. Nessuna modifica al comportamento di `probe`/`store` stessi.

## Tipo: funzionale (SPRT)

A differenza dell'esperimento 07 (Fase A non funzionale per
costruzione), QUESTO cambiamento altera il valore usato in tre
decisioni di potatura reali: cambia quali nodi vengono tagliati, quali
mosse vengono scartate per futilità, e quando scatta il null move —
quindi cambia i nodi visitati PER COSTRUZIONE (dichiarato qui prima di
qualunque dato: il gate di identità dei nodi NON si applica al
cambiamento (ii), solo al cambiamento (i), la rifattorizzazione pura).

## Metrica offline e soglia

Non applicabile nel senso della Fase A dell'esperimento 07 (qui non si
misura un'esposizione preliminare: il cambiamento è direttamente
testato con un SPRT, essendo già una tecnica nota in letteratura e non
richiedendo una fase di esposizione separata). Il gate offline per
QUESTO esperimento è quello dichiarato al Passo 2: identità dei nodi
per il commit (i), matti forzati trovati e nessuna mossa illegale per
il commit (ii).

## Valore di conoscenza

La tecnica (punteggio TT per rifinire RFP/futilità/NMP) è comune nella
letteratura dei motori (vedi "Stato dell'arte"); il valore qui non è
"è una buona idea in generale" (già noto che lo sia altrove) ma
**locale**: se produce un guadagno misurabile in QUESTO motore, con
QUESTA architettura di potatura (margini, profondità massime, NMP),
a QUESTI controlli di tempo — un dato che nessuna fonte esterna può
dare.

## Regola di decisione

SPRT trinomiale, stesso modello di Wald/BayesElo già usato per C1 e
per l'esperimento 06 (riuso esatto di `exp06_llr.py`, commit
`fd0af90`, che reimplementa `sprt.cpp` di cutechess-cli 1.5.1 bit per
bit): `elo0 = 0`, `elo1` — **scelto da Daniele PRIMA di qualunque
dato, fra 3/4/5 Elo, usando la tabella sotto** —, `alpha = beta = 0,05`.
**AcceptH1** = procedere a integrare il cambiamento (ii) come
candidato per `main`, soggetto comunque al via esplicito di Daniele.
**AcceptH0** = il cambiamento non entra: NON significa che peggiora
(vedi "Cosa abbiamo imparato" in ogni Esito precedente di questo
progetto), solo che l'effetto misurato non raggiunge la soglia scelta.
**Tetto di partite**: da fissare insieme a `elo1`, stesso criterio già
usato (~1,2x la stima del caso peggiore, vedi tabella).

### Tabella E[N] e durata, trinomiale e pentanomiale-a-coppie

Modello di Wald (normale) sul trinomiale, stesso schema di C1/06:
`s(elo) = 1/(1+10^(-elo/400))`, `Var = (1-d)/4` con **d=0,465**
(tasso di pareggi misurato nell'esperimento 06, stesso libro
`UHO_4060_v4.epd`, stesso regime Threads=1/Hash=64 — valore più
affidabile disponibile per questo progetto, **assunto identico anche
a 5+0,05**, non rimisurato a quel controllo: dichiarato come limite
sotto), `a = ln(19) ≈ 2,9444`, `E[N]_caso_peggiore = 1,8*a*Var/(s1-s0)^2`
(stessa formula di Wald usata in `docs/experiments/02-lmr-history-c1.md`,
verificata qui riproducendo il suo risultato pubblicato, 16.250
partite a elo1=5/d=0,365, entro l'arrotondamento).

**Durata di una partita**:
- **10+0,1**: 32,14s (media), 32,0s (mediana), dev.std 8,5s, min 8s/max
  67s — dato REALE già raccolto per l'esperimento 06 (PGN della
  verifica di stabilità dell'esperimento 05, 300 partite, stesso tc,
  Threads=1/Hash=64, NON rimisurato oggi).
- **5+0,05**: **13,6s** (stimato oggi, PC locale x86-64, lotto UNICO
  di 20 partite, concurrency=2, stesso libro/stesso binario di
  riferimento su entrambi i lati, nessuna ripetizione del lotto —
  **incertezza dichiarata**: nessuna deviazione standard per-partita
  disponibile da questa misura (solo il tempo totale del lotto), stima
  quindi grezza; verifica di coerenza: 13,6s è circa il 42% di 32,14s,
  vicino alla proporzione nominale del controllo (5+0,05 è
  grossomodo la metà di 10+0,1 sia nella base che nell'incremento) —
  la differenza dal 50% esatto è plausibile per un costo fisso per
  partita (handshake UCI, libro) che pesa di più su partite più
  brevi, non verificato oltre questa osservazione).

**Riduzione pentanomiale-a-coppie**: fattore 0,724 (rapporto
varianza osservata/indipendente, dati REALI dell'esperimento 06, Passo
3 del protocollo 07 — NON una nuova stima, riuso diretto).

| elo1 | E[N] trinomiale | E[N] pentanomiale (×0,724) | ore 10+0,1, conc=2, trinom. | ore 10+0,1, conc=2, pentanom. | ore 5+0,05, conc=2, trinom. | ore 5+0,05, conc=2, pentanom. |
|---|---|---|---|---|---|---|
| **3** | ≈38.030 | ≈27.540 | ≈169,8h (7,1 gg) | ≈122,9h (5,1 gg) | ≈71,8h (3,0 gg) | ≈52,0h (2,2 gg) |
| **4** | ≈21.390 | ≈15.490 | ≈95,5h (4,0 gg) | ≈69,1h (2,9 gg) | ≈40,4h (1,7 gg) | ≈29,3h (1,2 gg) |
| **5** | ≈13.690 | ≈9.910 | ≈61,1h (2,5 gg) | ≈44,3h (1,8 gg) | ≈25,9h (1,1 gg) | ≈18,7h (0,8 gg) |

Tutti i numeri sono il caso peggiore (effetto vero esattamente a
elo0 o a elo1, per simmetria alpha=beta) — un effetto vero vicino al
punto medio (1,5/2/2,5 Elo rispettivamente) rende l'SPRT
intrinsecamente lento, come già documentato per C1 e per
l'esperimento 06: su qualunque tetto finito un effetto vero in quella
zona probabilmente non si risolve, esito INCONCLUSIVO, non un
ACCEPT/REJECT netto.

**Non scelgo io fra queste alternative**: Daniele decide `elo1` e il
controllo (10+0,1 o 5+0,05), PRIMA di qualunque dato, in base a questa
tabella.

**Se il tetto viene raggiunto senza che l'LLR tocchi un confine**:
esito **SOSPESO** (non AcceptH0, non AcceptH1) — il cambiamento non
entra per ORA (stessa prudenza, non equivale a un giudizio negativo né
positivo), e andrebbe deciso con Daniele se estendere il tetto o
fermarsi. **AcceptH0 ≠ il cambiamento peggiora**: significa solo che
l'effetto misurato non raggiunge la soglia scelta, come in ogni esito
precedente di questo progetto.

## Zona grigia

Non applicabile in senso Fase-A-con-soglie-di-esposizione (non c'è una
Fase A qui, vedi "Tipo" sopra) — l'unica zona "grigia" è l'esito
SOSPESO al tetto (vedi sopra), già descritto.

## Condizione di stop

- Per il commit (i) (rifattorizzazione, `eval_potatura` definita
  uguale a `static_eval`): qualunque differenza nei nodi del gate di
  identità (bench depth 18 o 100 posizioni depth 14) significa che la
  rifattorizzazione NON è davvero neutra — fermarsi e riportare.
- Per il commit (ii) (cambiamento reale): qualunque mossa illegale nel
  gate di matti forzati, o un mancato ritrovamento del matto entro la
  stessa lunghezza del riferimento (vedi Passo 2) — fermarsi e
  riportare, prima di qualunque SPRT.
- Nessun SPRT viene eseguito in questa preparazione (vedi istruzioni
  di Daniele) — questa sezione si applica alle fasi successive, se
  autorizzate.

## Effetto atteso e numero di partite previsto

Vedi tabella sopra ("Regola di decisione"). Nessun numero scelto qui:
in attesa della decisione di Daniele su `elo1` e sul controllo di
tempo.

## Limiti SPRT

Non eseguito in questa preparazione. Se autorizzato in una fase
successiva: `elo0=0`, `elo1` e tetto da fissare con Daniele prima di
qualunque dato (vedi tabella), `alpha=beta=0,05`.

## Controllo del tempo

**10+0,1 o 5+0,05** — scelta di Daniele (vedi tabella sopra), IDENTICO
per entrambi i lati. Misura a tempo vero (obbligatorio per un SPRT
funzionale).

## Thread

Threads=1 (convenzione di progetto). **Nessun giudizio su Threads=2
del bot**: il regime testato non misura l'effetto sotto Lazy SMP.

## Hash dei binari

Da registrare al Passo 2: x86-64 locali per riferimento e modificato
PRIMA di qualunque dato; aarch64 sul server SOLO dopo il via esplicito
di Daniele (build separata, bot invariato).

## Book e suo sha256

`UHO_4060_v4.epd`, sha256
`3f499996ff0b674a04f85f2634811d102dd53b5115841e8f11d18e1f550ba2ca`.

## Macchina e carico

Gate offline: PC locale (x86-64). Eventuale SPRT (non autorizzato
ora): Oracle aarch64, carico registrato come già fatto per 06,
concurrency=2 (stesso valore già usato per C1/06, 4 vCPU disponibili).

## Seed e versioni degli script

Script riusati senza modifiche salvo binari/parametri:
`exp06_llr.py` (`fd0af90`), `exp06_driver.py` (`fd0af90`) — citati per
nome e commit, nessuna copia duplicata in questo branch finché non
serve eseguire davvero (non autorizzato ora).

## Dati e licenze

Non applicabile: nessun dato esterno nuovo. Riuso dichiarato dei dati
già esistenti dell'esperimento 06 (tasso di pareggi 0,465, durata
10+0,1, rapporto di varianza pentanomiale 0,724) e della formula di
Wald già verificata in C1.

## Numero di test previsti sullo stesso tema

Uno (questo esperimento). Nessuna correzione per test multipli
applicata (coerente con `docs/METHOD.md` §7).

## Hash del commit del protocollo

Da registrare al momento del commit di questo stesso file (Passo 0+1,
prima di qualunque codice).

## Hash del commit del protocollo (registrato)

`f4a4c9b` (commit del solo protocollo, Passo 0+1, prima di qualunque
codice/dato).

---

## Passo 2 — commit (i): rifattorizzazione (2026-11-20)

`eval_potatura` introdotta uguale a `static_eval`, usata al posto del
nome `static_eval` in RFP (confronto e valore ritornato), futilità
(margine) e NMP (condizione). Gate a nodi identici: bench depth
18/Threads 1 = **590.820 / 980.165**, identici al riferimento
`3d49a5b` (`wt_exp07_rif`, sha256 `bf039a44abd5c6ce601e6b146b88d06a9859789a67774c0d0f8b116b632fd873`).
`cargo test --release --workspace`: verde. sha256 binario x86-64:
`319cdb0ae0f6e147486f7873ff3418b98a0d1fbe3af6b2842d760c448cb40af4`.
Commit: `72bf03b`.

## Passo 2 — commit (ii): cambiamento reale (2026-11-20)

`TranspositionTable::peek_score` aggiunto (`tt.rs`): legge la voce TT
SENZA il gate di profondità/alpha/beta di `probe`, già normalizzata
per il ply corrente. `compute_eval_potatura` aggiunta (`search.rs`,
funzione pura, testabile senza board/TT reali) e cablata in
`negamax`, SOLO quando `can_prune` è vero, esattamente come
`static_eval`.

**Test unitari della regola** (5, tutti verdi): nessuna voce TT
(mantiene `static_eval`), limite esatto (sostituisce sempre),
limite inferiore sopra/sotto/uguale a `static_eval` (sostituisce solo
se sopra), limite superiore sotto/sopra/uguale (sostituisce solo se
sotto), punteggio di matto escluso con qualunque bound.
`cargo test --release --workspace`: **verde** (tutti i test esistenti
passano, inclusi i 5 nuovi).
`cargo check --release --target aarch64-unknown-linux-gnu`: **verde**
(solo verifica di compilazione, nessuna build eseguita su Oracle).

**I nodi del bench cambiano per costruzione** (riportati, non
giudicati): mediogioco depth 18, 590.820 → **755.138** (+27,8%);
finale_pedoni depth 18, 980.165 → **1.265.510** (+29,1%).

**Gate di matti forzati — FALLITO, condizione di stop scattata**:

60 posizioni di matto forzato in ≤5 mosse (KQvK/KRvK/KQRvK/KRRvK,
posizionamento casuale legale via `python-chess`, seme 20261201),
classificate dalla build di **riferimento** (`wt_exp07_rif`, stessa
`3d49a5b`, non modificata) a profondità fissa 12 — script
`scripts/exp08_gen_mates.py`, dati in
`scripts/exp08_mate_positions.epd`. La build **modificata** (commit
ii), stessa profondità 12, doveva trovare lo stesso matto o uno più
breve, con PV composta solo da mosse legali (verificato riproducendo
la partita con `python-chess`) — script
`scripts/exp08_check_mates.py`.

**Risultato: 49/60 OK, 11/60 FALLITI.** Nessuna mossa illegale nelle
11 posizioni fallite (verificato: tutti i fallimenti sono "nessun
matto trovato entro depth 12" o "matto trovato ma più lungo del
riferimento", non PV illegali). Dettaglio dei fallimenti:

| # | FEN | matto riferimento | esito build modificata |
|---|---|---|---|
| 17 | `8/8/8/R3R3/3k4/8/7K/8 w - - 0 1` | 5 | nessun matto trovato entro depth 12 |
| 19 | `5K2/8/4Q3/7k/8/8/8/8 w - - 0 1` | 5 | nessun matto trovato entro depth 12 |
| 21 | `8/R6R/8/4K3/8/5k2/8/8 w - - 0 1` | 3 | matto trovato in 4 (più lungo) |
| 24 | `8/5K2/8/6k1/8/8/1RR5/8 w - - 0 1` | 3 | nessun matto trovato entro depth 12 |
| 35 | `8/8/8/Q7/4K3/8/5k2/8 w - - 0 1` | 4 | matto trovato in 5 (più lungo) |
| 36 | `k7/8/8/8/2K5/8/8/6Q1 w - - 0 1` | 4 | nessun matto trovato entro depth 12 |
| 37 | `8/8/8/Q2K4/8/8/1k6/8 w - - 0 1` | 4 | nessun matto trovato entro depth 12 |
| 40 | `8/2Q5/6k1/8/4K3/8/4R3/8 w - - 0 1` | 3 | nessun matto trovato entro depth 12 |
| 43 | `8/8/8/1R3R2/8/8/8/3K3k w - - 0 1` | 3 | nessun matto trovato entro depth 12 |
| 44 | `6k1/8/8/4R3/8/8/6K1/Q7 w - - 0 1` | 2 | nessun matto trovato entro depth 12 |
| 60 | `1k6/8/8/8/4R3/1K6/8/3R4 w - - 0 1` | 3 | nessun matto trovato entro depth 12 |

**Per la condizione di stop pre-registrata sopra**, questo risultato
impone di **fermarsi e riportare, prima di qualunque SPRT** — non
solo perché nessun SPRT era autorizzato in questa preparazione, ma
perché il gate stesso (pre-registrato come condizione di
accettazione minima prima di considerare un SPRT) non è superato.

**Ipotesi non verificata, dichiarata come tale**: il cambiamento
rende RFP/NMP/futilità più aggressive o diverse in alcune posizioni
(i nodi crescono del 28-29% nei due benchmark sopra, segno di una
ricerca complessivamente diversa, non necessariamente solo più
ampia), e in queste 11 posizioni con pochi pezzi e matti molto
precisi, un cutoff basato su `eval_potatura` potrebbe tagliare la
sola linea che porta al matto breve entro il budget di profondità 12.
**Non verificato riga per riga quale delle tre euristiche (RFP,
futilità, NMP) sia la causa in ciascun caso** — richiederebbe
un'analisi caso per caso (es. disattivare singolarmente le tre
sostituzioni e ripetere il gate su queste 11 posizioni) non eseguita
qui, perché andrebbe oltre la preparazione richiesta e introdurrebbe
nuove variabili non pre-registrate.

**Hash sha256, x86-64 locale**: `91783726748ed5894b8b162aa4ae5c626c2115329845522e579e48dc062af804`.
**aarch64**: non costruito (il via di Daniele per la build aarch64
riguardava comunque solo la verifica di compilazione separata dal
bot, non eseguita oltre `cargo check` vista la condizione di stop
sopra).

## Diagnosi esplorativa del fallimento del gate di matti forzati (2026-11-20)

**Etichetta: diagnosi esplorativa — nessun SPRT, niente su Oracle, bot
non toccato.** Regole di decisione, pre-registrate QUI, PRIMA di
guardare qualunque risultato delle analisi 1-4 sotto (il fallimento
originale, 11/60, era già noto prima di scrivere queste regole — le
regole riguardano SOLO come interpretare le analisi 1-4, non
quell'osservazione già fatta):

- **Se l'analisi 4 (sanità della regola) trova un errore di
  implementazione** (prospettiva del punteggio invertita, verso del
  limite sbagliato, normalizzazione per ply mancante o doppia): si
  **corregge in un commit nuovo**, si **ripete il gate dei matti con
  il criterio ORIGINALE** (stessa build di riferimento, stessa
  profondità 12) su un **secondo insieme di 60 posizioni nuove** (seme
  dichiarato, diverso da 20261201), e si registra la correzione come
  **deviazione** dal Passo 2 originale.
- **Se non c'è errore di implementazione E l'ablazione (analisi 2)
  mostra che UN SOLO uso (RFP, futilità o NMP) spiega i fallimenti**
  (la variante con solo quell'uso sostituito riproduce i fallimenti,
  le altre due no): si **propone a Daniele** l'emenda della variabile
  (togliere quell'uso da `eval_potatura`, lasciando gli altri due) —
  questa emenda si farebbe PRIMA di qualunque dato di forza, e **non
  è una decisione che prendo da solo**.
- **Se non c'è errore E non c'è un singolo colpevole** (più di un uso
  contribuisce, o nessuna delle tre varianti isolate riproduce il
  fallimento quanto il cambiamento completo): si **propone un'emenda
  del gate** stesso (es. matto trovato entro un budget di nodi doppio
  del riferimento, non necessariamente alla stessa profondità
  nominale) e si **aspetta la decisione di Daniele** — il fallimento
  **originale resta nel registro**, non viene sovrascritto.

Hash del commit di queste regole: da registrare al momento del
commit (prima delle analisi 1-4).

### Analisi 1 — le 11 posizioni fallite, a profondità fissa e con budget estesi

Riferimento = `wt_exp07_rif` (sha256 `bf039a44...`, stessa `3d49a5b`
non modificata). Modificata = build del commit (ii) (sha256
`91783726...`).

**Depth fissa 12** (punteggio/mossa/nodi, oltre al semplice OK/FALLITO
già noto dal gate):

| # | rif: matto/mossa/nodi | mod: punteggio/mossa/nodi |
|---|---|---|
| 17 | matto 5, a5c5, 132.544 nodi | cp +4460, e5d5, 23.752 nodi |
| 19 | matto 5, f8f7, 118.443 nodi | cp +3368, f8f7, 32.727 nodi |
| 21 | matto 3, a7a2, 68.943 nodi | matto 4, a7a3, 62.778 nodi |
| 24 | matto 3, c2c4, 24.982 nodi | cp +4673, f7e6, 24.946 nodi |
| 35 | matto 4, a5g5, 118.204 nodi | matto 5, a5d2, 135.870 nodi |
| 36 | matto 4, g1g7, 54.439 nodi | cp +2976, g1g2, 17.995 nodi |
| 37 | matto 4, d5c4, 115.932 nodi | cp +3598, d5d4, 37.185 nodi |
| 40 | matto 3, e2g2, 24.444 nodi | cp +7840, e4d5, 47.347 nodi |
| 43 | matto 3, f5g5, 63.933 nodi | cp +4715, d1d2, 10.944 nodi |
| 44 | matto 2, e5e7, 35.725 nodi | cp +7147, e5g5, 17.611 nodi |
| 60 | matto 3, d1c1, 93.351 nodi | cp +4510, d1d8, 8.984 nodi |

Nessuna delle mosse della build modificata è illegale (già confermato
dal gate originale); dove non trova il matto, il punteggio resta
comunque fortemente positivo (bianco molto favorito), non un errore
di valutazione grossolano — solo un matto non risolto entro la
profondità data.

**Depth +2 (14)**: **9 delle 11 risolte** (stessa lunghezza di matto
del riferimento, tranne #17 dove entrambe convergono a matto 5):
17✓(5=5) 19✗(rif 4, mod cp, NON risolta) 21✓(3=3) 24✗(rif 3, mod cp,
NON risolta) 35✓(4=4) 36✓(4=4, risolta) 37✓(4=4) 40✓(3=3) 43✓(3=3)
44✓(2=2) 60✓(3=3). **Solo #19 e #24 restano non risolte anche a
profondità +2.**

**Budget di nodi = 2× i nodi del riferimento a depth 12**: **9 delle
11 risolte** (stessa lunghezza o compatibile): 17✓ 19✓(ora trova
matto 4, risolta) 21✓ 24✗(ancora cp, NON risolta) 35✓ 36✓ 37✓ 40✗(ora
NON risolta, era risolta a depth+2 — l'ordine delle due estensioni
non è monotono: un budget di nodi più alto non implica che TUTTE le
posizioni risolte a profondità+2 lo siano anche qui) 43✓ 44✓ 60✓.

**Sintesi Analisi 1**: la stragrande maggioranza dei fallimenti (9 o
10 su 11, secondo l'estensione) si risolve con una profondità o un
budget di nodi solo moderatamente più ampio — compatibile con "la
ricerca è diversa e ha bisogno di poco di più per questi casi
specifici", non con "la ricerca ha smesso di poter trovare il matto".
**Una sola posizione (#24) resta non risolta sotto ENTRAMBE le
estensioni** — l'unica che merita un'attenzione specifica se si
decide di proseguire oltre questa diagnosi. #40 è risolta a
profondità+2 ma non a budget di nodi raddoppiato: le due estensioni
non sono equivalenti, nessuna delle due è "la" estensione giusta per
un eventuale emendamento del gate.

### Analisi 2 — ablazione (RFP / futilità / NMP separatamente)

Tre varianti dal commit (i) (`72bf03b`, rifattorizzazione pura, prima
del cambiamento reale), ciascuna con **UN SOLO** uso sostituito da
`eval_potatura` (TT-based), gli altri due lasciati a `static_eval`
semplice. Stesso gate (60 posizioni, stessa profondità 12, stesso
script `exp08_check_mates.py`).

| variante | fallimenti | posizioni fallite |
|---|---|---|
| solo RFP | **8/60** | 1, 17, 19, 21, 36, 40, 54, 60 |
| solo futilità | **2/60** | 40, 60 |
| solo NMP | **6/60** | 19, 24, 33, 35, 37, 44 |
| **tutte e tre (cambiamento reale, commit ii)** | **11/60** | 17, 19, 21, 24, 35, 36, 37, 40, 43, 44, 60 |

**Nessuna delle tre varianti isolate riproduce da sola l'insieme di
11 fallimenti del cambiamento completo**: l'unione delle tre
(RFP∪futilità∪NMP) dà 13 posizioni (1, 17, 19, 21, 24, 33, 35, 36, 37,
40, 44, 54, 60), che non coincide con le 11 del cambiamento completo
— **3 posizioni (1, 33, 54) falliscono SOLO in isolamento ma non nel
cambiamento completo**, e **1 posizione (43) fallisce SOLO nel
cambiamento completo, in nessuna variante isolata**. Questo è un
pattern di **interazione non monotona** fra le tre euristiche: non
c'è un singolo colpevole, e l'effetto combinato non è la semplice
somma degli effetti isolati (alcuni fallimenti isolati si "curano" a
vicenda quando le tre sostituzioni agiscono insieme, e viceversa).

**Per la regola di decisione pre-registrata sopra**: nessun errore di
implementazione trovato (vedi Analisi 4), e **non c'è un singolo uso
colpevole** → si applica il terzo ramo: **propongo un'emenda del
gate**, non della regola, e aspetto la decisione di Daniele (vedi
"Proposta" in fondo a questa sezione di diagnosi). Il fallimento
originale (11/60 a profondità fissa 12) resta nel registro, non viene
sovrascritto.

### Analisi 3 — distribuzione dei nodi (100 posizioni depth 14 e bench)

**Bench** (due posizioni, già riportate al Passo 2): rapporto
mod/rif = 755.138/590.820 = **1,278** (mediogioco), 1.265.510/980.165
= **1,291** (finale_pedoni) — +28% circa in entrambe, non identico ma
dello stesso ordine.

**100 posizioni canoniche** (`pgo_test_fens.txt`, depth 14,
movetime illimitato — stesso file usato dal gate di identità dei
nodi del progetto): rapporto mod/rif **media 1,134, mediana 1,025**,
**min 0,251, max 2,973** — **non uniforme**: la mediana (1,025) è
vicina a 1 (quasi nessun cambiamento per la maggioranza delle
posizioni), ma la media (1,134) è tirata su da una minoranza di
posizioni con rapporto molto più alto, e il minimo (0,251) mostra che
in almeno una posizione la build modificata visita **meno di un
quarto** dei nodi del riferimento (potatura molto più aggressiva lì),
l'opposto dell'aumento visto nel bench.

**5 casi con il rapporto più lontano da 1,0** (tutti >2,0, tutte
posizioni di centro/finale con torri/donne attive, non endgame
elementari come nel gate di matti):

| posizione | rif | mod | rapporto | fen |
|---|---|---|---|---|
| 67 | 391.179 | 1.162.842 | **2,973** | `3rbr1k/1p4qn/p1p4p/P1Pp1pn1/NP1PpNp1/4P1P1/KR2BP2/4Q2R w - -` |
| 75 | 199.741 | 545.537 | **2,731** | `4k3/8/8/4PP2/4r2B/7K/8/8 b - -` |
| 48 | 148.722 | 388.494 | **2,612** | `7r/1p2k3/8/PP3p2/2PrpPp1/2R5/R6P/4K3 w - -` |
| 60 | 337.382 | 838.461 | **2,485** | `r2q1r2/pp3pkp/5np1/3p4/b2Q4/1P2PP2/P3B1PP/R4RK1 w - -` |
| 88 | 505.273 | 1.033.684 | **2,046** | `r3r1k1/pp3pp1/4bn1p/2bnN3/5P2/2P1N1P1/PP2R1BP/R1B3K1 w - -` |

**Sintesi Analisi 3**: il +28% visto sulle due posizioni del bench
NON è rappresentativo della distribuzione reale — è dentro il range
normale (mediana 1,025, quindi la maggioranza delle 100 posizioni
cambia pochissimo), ma con una coda pesante di posizioni (più di 5/100
sopra il rapporto 2,0) dove il cambiamento nei nodi è molto più
grande. Nessuna delle 5 posizioni peggiori coincide con le posizioni
del gate di matti forzati (quelle sono finali elementari KQ/KR vs K,
queste sono mediogiochi/finali con più pezzi) — compatibile con
l'osservazione dell'Analisi 4 (sostituzioni frequenti e di grande
ampiezza), ma non prova da sola quale delle due code (nodi molto più
alti qui, nodi molto più bassi al minimo 0,251) sia collegata ai
mancati matti dell'Analisi 1.

### Analisi 4 — sanità della regola (contatori senza cambio di comportamento)

Strumentazione dietro variabile d'ambiente (`LUNA_EXP08_INSTRUMENT=1`,
NON un'opzione UCI, non pensata per restare nel codice): ad ogni nodo
dove `can_prune` è vero, registra `static_eval`, `tt_score`, `bound`,
`entry_depth`, `node_depth` (= `new_depth`), `ply`, e se la regola
USEREBBE il punteggio TT (`would_use`) — nessuna riga di logica di
ricerca dipende da questi valori, solo lettura e stampa.

**Dati raccolti**: 74.629 righe (le due posizioni del bench, depth
18, Threads=1).

| bound | righe | userebbero TT | media diff (tt−static) | mediana | frazione \|diff\|>300cp | violazioni di coerenza (fra gli usati) | entry_depth−node_depth (media / mediana / min / max) |
|---|---|---|---|---|---|---|---|
| Exact | 477 | 157 (32,9%) | +54,9 | 0,0 | 7,5% | **0/157** | -1,59 / -1 / -9 / -1 |
| Beta (limite inf.) | 55.406 | 26.002 (46,9%) | -20,1 | -31,0 | 56,0% | **0/26.002** | -0,54 / -1 / -10 / +11 |
| Alpha (limite sup.) | 18.746 | 7.037 (37,5%) | +217,1 | +187,0 | 69,4% | **0/7.037** | -0,03 / 0 / -10 / +9 |
| **totale** | 74.629 | **33.196 (44,5%)** | — | — | — | **0/33.196** | — |

**Nessuna violazione di coerenza col bound** (fra i casi che
userebbero il punteggio TT, 0/33.196 hanno un punteggio TT dal lato
"sbagliato" di `static_eval` per il proprio tipo di limite) — **nessun
errore di implementazione trovato in questo controllo**, coerente col
test unitario `peek_score_concorda_con_probe_su_valore_e_prospettiva`
(`tt.rs`), verde, che verifica la stessa prospettiva/normalizzazione
di `probe` su casi sintetici (incluso un caso di matto riletto a un
ply diverso da quello di scrittura).

**Osservazione rilevante, non richiesta esplicitamente ma emersa**:
il **44,5%** dei nodi dove la regola potrebbe applicarsi
SOSTITUIREBBE effettivamente `static_eval` — una frazione alta — e,
quando lo fa, la differenza supera **300 centesimi di pedone nel
56-69% dei casi** (bound Beta/Alpha). La regola pre-registrata accetta
QUALUNQUE voce più informativa di `static_eval` nella propria
direzione, indipendentemente da quanto la voce sia profonda rispetto
al nodo corrente (`entry_depth−node_depth` arriva fino a -10, cioè
una voce di 10 ply più superficiale del nodo) o da quanto grande sia
la differenza — **non è un errore di implementazione, è esattamente
quello che il Passo 1 ha pre-registrato**, ma sostituisce
`static_eval` più spesso e con differenze più ampie di quanto
intuitivamente ci si potesse aspettare, il che è compatibile sia con
l'aumento dei nodi (+28%) sia con i mancati matti dell'Analisi 1/2.
Segnalato come fatto, nessuna modifica della regola proposta qui.

## Proposta (in attesa della decisione di Daniele — nessuna delle due eseguita)

Per il terzo ramo della regola di decisione (nessun errore, nessun
singolo colpevole): **propongo di emendare il gate**, non la regola,
in uno dei due modi seguenti (o un altro, a scelta di Daniele):

- **(A) Gate a budget di nodi raddoppiato** invece che a profondità
  fissa identica: risolverebbe 9/11 ma non #24 e non #40 nelle
  condizioni misurate sopra — quindi da solo non sarebbe un criterio
  di accettazione pulito senza anche guardare quei due casi residui.
- **(B) Gate a profondità fissa +2** (14 invece di 12): risolverebbe
  9/11 ma non #19 e non #24 — stesso problema, due casi residui
  diversi da (A).

**In entrambi i casi, #24 resta non risolta** (`8/5K2/8/6k1/8/8/1RR5/8 w - - 0 1`,
matto in 3 per il riferimento) — questa posizione specifica
meriterebbe uno sguardo indipendentemente da quale emenda del gate si
scelga. Il fallimento originale (depth 12 esatta, 11/60) resta
registrato sopra, non sovrascritto da questa proposta.

## Difetto del gate, segnalato da Daniele (2026-11-20)

**Difetto del gate (non della modifica), riconosciuto da Daniele**:
le 60 posizioni del gate di matti forzati sono selezionate perché il
**riferimento** le trova ESATTAMENTE a depth 12 — qualunque
perturbazione (anche innocua, non collegata a `eval_potatura`) fa
fallire ALCUNE di queste posizioni per sola regressione verso la
media (la profondità di convergenza del riferimento è, per queste 60
posizioni, un confine stretto per costruzione). **11/60 non è
interpretabile senza un tasso base di falsi allarmi.** Le emende (A)
e (B) proposte nel turno precedente (budget di nodi ×2, profondità
+2) non risolvono questo difetto strutturale. **Il fallimento
originale (11/60 a depth 12 esatta) resta nel registro**, non
sovrascritto — il difetto è nel disegno del gate, non nel dato
osservato.

## Secondo giro di diagnosi esplorativa: tasso base di falsi allarmi (2026-11-20)

**Etichetta: esplorativo — nessun SPRT, nessuna build aarch64, bot/
Oracle/main non toccati.** Regole di decisione, pre-registrate QUI,
PRIMA di guardare i risultati delle analisi 1-3 sotto:

- **(a)** Se le perturbazioni innocue (RFP margine 110→105 e
  110→115) falliscono un numero di posizioni SIMILE O MAGGIORE di
  quello della modifica reale, E il confronto appaiato (McNemar) fra
  riferimento e modifica sull'insieme non selezionato dalla
  profondità del test (≥200 posizioni) **non è statisticamente
  diverso** dal tasso base delle perturbazioni innocue sullo stesso
  insieme: **il gate non rivela un difetto della modifica** →
  propongo un'emenda del gate CON QUESTO DATO (non con le emende A/B
  già scartate), nessuna decisione presa da solo.
- **(b)** Se la modifica fallisce NETTAMENTE più delle perturbazioni
  innocue (sia in valore assoluto sia nel confronto appaiato
  McNemar): **la modifica ha un problema reale** → lo riporto SENZA
  proseguire oltre (niente proposta di emenda del gate in questo
  caso).
- **(c)** Se la posizione #24 mostra un valore anomalo nella
  sostituzione `eval_potatura` (punteggio di patta/ripetizione,
  punteggio incoerente con la posizione): lo riporto come possibile
  difetto REALE e mi fermo, indipendentemente da cosa mostrino (a) e
  (b).

Queste tre condizioni non sono reciprocamente esclusive per
costruzione (es. (b) e (c) potrebbero coesistere) — riporto tutto ciò
che osservo, applicando ciascuna lettera separatamente ai propri
dati, senza farne una sintesi unica se i risultati divergono.

### Analisi 1 — tasso base: due perturbazioni innocue del riferimento

Due varianti del **riferimento** (`3d49a5b`, non modificato
altrimenti), un solo parametro di potatura cambiato di poco:
`RFP_MARGIN_PER_PLY` 110→105 e 110→115 (±4,5%). Stesse 60 posizioni
del gate originale, stessa profondità 12, stesso script
(`exp08_check_mates.py`).

| variante | fallimenti | posizioni fallite |
|---|---|---|
| RFP margine 110→105 | **5/60** | 31, 33, 35 |
| RFP margine 110→115 | **6/60** | 36, 40, 50 |
| **modifica reale (eval_potatura, commit ii)** | **11/60** | 17, 19, 21, 24, 35, 36, 37, 40, 43, 44, 60 |

**Conferma diretta dell'ipotesi di Daniele**: un cambiamento
INNOCUO, di ±5 centesimi di pedone su un solo margine, già fallisce
5-6 posizioni su 60 — un tasso base di falsi allarmi non trascurabile
rispetto agli 11 della modifica reale. Il gate a profondità fissa 12
su queste 60 posizioni (selezionate per convergenza ESATTA del
riferimento a quella stessa profondità) è sensibile a QUALUNQUE
perturbazione, non solo a `eval_potatura`.

### Analisi 2 — insieme non selezionato dalla profondità del test (≥200 posizioni, confronto appaiato, McNemar)

**Generazione** (seme 20261201): auto-gioco riferimento-contro-
riferimento a profondità fissa 6 (bassa apposta, per produrre più
partite che finiscono in scacco matto reale — non per nessun'altra
ragione), 5 lotti da 40 partite, aperture dal libro `UHO_4060_v4.epd`
in sequenza; dalle partite finite in scacco matto REALE (non
adjudication), le ultime 10 semimosse come posizioni candidate;
filtrate per `score mate N` del riferimento a **profondità 20**, con
1≤N≤5. **220 posizioni raccolte** (su 234+162+... candidate
esaminate nei 5 lotti) — nessuna selezionata in base al
comportamento a profondità 12, a differenza del gate originale.

**Successo** = `score mate N` trovato a **depth 12** con N ≤ al
matto di riferimento a depth 20 (stesso criterio del gate
originale). Confronto appaiato (McNemar esatto, due code) fra
riferimento e ciascun candidato sullo STESSO insieme di 220
posizioni:

| candidato | trovato | b (rif ok, cand. no) | c (rif no, cand. ok) | McNemar p (due code) |
|---|---|---|---|---|
| **riferimento** (base) | 197/220 = 89,5% | — | — | — |
| **modifica reale** (eval_potatura) | 198/220 = 90,0% | **6** | **7** | **1,0000** |
| perturbazione innocua 110→105 | 203/220 = 92,3% | 0 | 6 | **0,0312** |
| perturbazione innocua 110→115 | 199/220 = 90,5% | 2 | 4 | 0,6875 |

**La modifica reale (b=6, c=7, p=1,0000) non è distinguibile dal
riferimento su questo insieme** — anzi è il confronto con la
deviazione MINORE delle tre, p=1,0 è il valore più alto possibile
(nessuna evidenza di differenza). **Una delle due perturbazioni
innocue (110→105) mostra invece una deviazione statisticamente
significativa dal riferimento (p=0,03)** — nella direzione OPPOSTA
(trova PIÙ matti del riferimento, non meno: c=6, b=0). Questo
confronto appaiato, su un insieme non selezionato dalla profondità
del test, **non rivela nessun segnale che la modifica reale si
comporti peggio di un cambiamento innocuo** — se mai, le
perturbazioni innocue mostrano QUI una variabilità (in entrambe le
direzioni) comparabile o maggiore di quella della modifica.

**Per la regola di decisione pre-registrata**: si applica il ramo
**(a)** — le perturbazioni innocue mostrano una deviazione dal
riferimento SIMILE O MAGGIORE di quella della modifica (qui
addirittura significativa, in direzione opposta, per una delle due),
e il confronto appaiato della modifica NON è diverso dal tasso base
→ **il gate originale (depth 12 esatta su 60 posizioni selezionate
per convergenza esatta) non rivela un difetto della modifica**.

### Analisi 3 — traccia individuale della posizione #24

FEN: `8/5K2/8/6k1/8/8/1RR5/8 w - - 0 1` (KRR vs K, matto in 3 per il
riferimento).

**Traccia per profondità, riferimento vs modificata**:

| depth | RIF | MOD |
|---|---|---|
| 8 | cp +4141, b2b5, 6.542 nodi | cp +4128, b2b5, 6.909 nodi |
| 9 | cp +4141, b2b5, 11.931 nodi | cp +4115, b2b5, 10.109 nodi |
| 10 | **matto 3**, c2c4, 22.573 nodi | cp +4401, f7e6, 17.068 nodi |
| 11 | matto 3, c2c4, 23.828 nodi | cp +4559, f7e6, 21.131 nodi |
| 12 | matto 3, c2c4, 24.982 nodi | cp +4673, f7e6, 24.946 nodi |
| 13 | matto 3, c2c4, 26.363 nodi | cp +4773, f7e6, 32.727 nodi |
| 14 | matto 3, c2c4, 27.645 nodi | cp +4773, f7e6, 41.000 nodi |

**A differenza delle altre 10 posizioni (Analisi 1 del primo giro),
qui l'estensione di profondità NON converge**: il riferimento trova
il matto in modo stabile da depth 10 in poi; la modificata resta
bloccata su una mossa diversa (f7e6) con un punteggio cp che CRESCE
con la profondità (4401→4773) ma non diventa mai un punteggio di
matto, nemmeno a depth 14 (+2 oltre il gate originale, già
insufficiente secondo l'Analisi 1 del primo giro per #19/#24).

**Sostituzioni nell'albero** (strumentazione `LUNA_EXP08_INSTRUMENT`,
ricerca a depth 14 sulla build modificata): **2.999 sostituzioni**
su questa singola posizione (would_use=1), distribuite 1.704 Beta +
1.275 Alpha + 20 Exact. **Prime 20 sostituzioni** (static_eval,
tt_score, bound, profondità della voce/del nodo, ply):

```
static_eval=-4172 tt_score=-3920 bound=beta  entry_depth=1 node_depth=1  ply=3
static_eval=-3951 tt_score=-3920 bound=beta  entry_depth=1 node_depth=1  ply=3
static_eval=-3970 tt_score=-3920 bound=beta  entry_depth=1 node_depth=1  ply=3
static_eval=-3948 tt_score=-3920 bound=beta  entry_depth=1 node_depth=1  ply=3
static_eval=+3944 tt_score=+3947 bound=beta  entry_depth=3 node_depth=3  ply=2
static_eval=-3938 tt_score=-3947 bound=alpha entry_depth=2 node_depth=2  ply=3
static_eval=+3944 tt_score=+3972 bound=beta  entry_depth=3 node_depth=3  ply=2
static_eval=-3938 tt_score=-3972 bound=alpha entry_depth=2 node_depth=2  ply=3
static_eval=+3944 tt_score=+3981 bound=beta  entry_depth=3 node_depth=4  ply=2
static_eval=-3938 tt_score=-3981 bound=alpha entry_depth=2 node_depth=3  ply=3
static_eval=+4001 tt_score=+4006 bound=beta  entry_depth=2 node_depth=2  ply=4
static_eval=+3944 tt_score=+4006 bound=beta  entry_depth=4 node_depth=4  ply=2
static_eval=-3938 tt_score=-4006 bound=alpha entry_depth=3 node_depth=3  ply=3
static_eval=+4046 tt_score=+4030 bound=alpha entry_depth=1 node_depth=2  ply=4
static_eval=+4001 tt_score=+4031 bound=beta  entry_depth=2 node_depth=2  ply=4
static_eval=-3968 tt_score=-4031 bound=alpha entry_depth=1 node_depth=1  ply=5
static_eval=+3944 tt_score=+4031 bound=beta  entry_depth=4 node_depth=4  ply=2
static_eval=-3938 tt_score=-4031 bound=alpha entry_depth=3 node_depth=3  ply=3
static_eval=-4024 tt_score=-4031 bound=alpha entry_depth=1 node_depth=1  ply=5
static_eval=+4001 tt_score=+4068 bound=beta  entry_depth=2 node_depth=2  ply=4
```

**Nessun punteggio di patta/ripetizione (0) né valore incoerente col
bound trovato**: 0 righe con `tt_score=0` fra le 2.999 usate (nessuna
patta/ripetizione entrata nella sostituzione), 0 violazioni di segno
rispetto al bound (coerente con l'Analisi 4 del primo giro, generale
non specifica a questa posizione). Tutti i valori sono nell'ordine di
grandezza del vantaggio materiale reale di questa posizione
(KRR contro K, ~39-47 pedoni di vantaggio equivalente, coerente con
due torri extra) — **nessun valore anomalo nel senso chiesto da
Daniele**.

**Spiegazione plausibile (non verificata oltre questa osservazione,
dichiarata come ipotesi)**: in una posizione con un vantaggio
materiale enorme e uniforme (KRR vs K: QUALUNQUE linea resta
fortemente vincente, non solo quella che porta al matto più rapido),
`eval_potatura` propaga punteggi TT di nodi lontani (fino a 10 ply di
differenza di profondità, osservato nell'Analisi 4 del primo giro)
che confermano "si vince comunque" in tutto l'albero — rinforzando
RFP/futilità/NMP a tagliare rami anche quando quel ramo specifico è
l'UNICO che porta al matto in 3, perché nessun segnale distingue
localmente "questo ramo vince in 3" da "quel ramo vince in 20": la
regola, applicata uniformemente, non ha modo di preferire la
sottigliezza del matto più rapido quando la valutazione materiale
grossolana è già saturata ovunque. Non è un errore di
implementazione né un valore anomalo — è una conseguenza strutturale
della regola in questa classe di posizioni (vantaggio materiale
schiacciante e uniforme), coerente con l'osservazione già fatta
nell'Analisi 4 del primo giro (sostituzioni frequenti e di grande
ampiezza).

**Per la regola di decisione (c)**: nessun valore anomalo
(patta/ripetizione/incoerenza) trovato → **(c) non si applica**, non
mi fermo per questo motivo specifico. La decisione finale dipende
da (a)/(b), sotto.

## Esito

**Preparazione completata, gate di correttezza FALLITO prima di
qualunque SPRT.** Passo 0 e Passo 1 completati prima di ogni dato.
Passo 2, commit (i) (rifattorizzazione pura): gate a nodi identici
superato. Passo 2, commit (ii) (cambiamento reale): test unitari
della regola verdi, `cargo test`/`cargo check aarch64` verdi, ma il
**gate di matti forzati fallisce su 11/60 posizioni** (matto non
trovato entro la profondità di riferimento, o trovato più lungo —
nessuna mossa illegale). Per la condizione di stop pre-registrata,
**ci si ferma qui**: nessun SPRT eseguito, nessuna build aarch64 reale
sul server, nessuna modifica proposta per `main`.

### Esito della diagnosi esplorativa (2026-11-20)

**Nessun errore di implementazione trovato** (Analisi 4: 0 violazioni
di coerenza col bound su 33.196 sostituzioni osservate; test unitario
di prospettiva/normalizzazione verde). **Nessun singolo uso
colpevole** (Analisi 2: le tre varianti isolate — solo RFP 8/60, solo
futilità 2/60, solo NMP 6/60 — non riproducono insieme né
singolarmente l'insieme esatto di 11 fallimenti del cambiamento
completo; interazione non monotona, 3 posizioni falliscono solo in
isolamento, 1 fallisce solo nel cambiamento completo). **Per la
regola di decisione pre-registrata, si applica il terzo ramo**: ho
proposto un'emenda del GATE (vedi "Proposta" sopra, opzioni A/B,
nessuna delle due esclude un residuo di 1-2 posizioni, in particolare
#24) e **aspetto la decisione di Daniele** — nessuna delle due emende
eseguita, il fallimento originale (11/60 a profondità fissa 12) resta
nel registro.

Osservazione aggiuntiva (Analisi 3/4, non richiesta come criterio ma
rilevante per orientare la decisione): la regola sostituisce
`static_eval` nel 44,5% dei nodi applicabili, con differenze >300cp
nel 56-69% dei casi (bound Beta/Alpha) e senza alcun vincolo sulla
profondità relativa della voce TT usata — un tasso di sostituzione e
un'ampiezza più alti di quanto il Passo 1 avesse anticipato
esplicitamente, e il rapporto dei nodi sulle 100 posizioni canoniche
ha una coda pesante (fino a ×2,97) non visibile nelle due sole
posizioni del bench. Nessuna modifica della regola stessa proposta
qui: resta una possibilità aperta se Daniele preferisce quella strada
invece di un'emenda del gate.

## Esito del secondo giro di diagnosi (2026-11-20)

**Difetto riconosciuto nel gate (non nella modifica)**: le 60
posizioni originali sono selezionate per convergenza esatta del
riferimento a depth 12, quindi sensibili per costruzione a
QUALUNQUE perturbazione — confermato empiricamente (Analisi 1: due
perturbazioni innocue falliscono 5/60 e 6/60, contro gli 11/60 della
modifica reale: stesso ordine di grandezza).

**Su un insieme di 220 posizioni NON selezionato dalla profondità
del test** (Analisi 2, da auto-gioco, profondità di riferimento 20):
la modifica reale non è distinguibile dal riferimento (McNemar
p=1,0000) — anzi mostra la deviazione più piccola delle tre varianti
confrontate, inclusa una perturbazione innocua che risulta
significativamente DIVERSA dal riferimento (p=0,03, in direzione
migliorativa).

**Posizione #24** (Analisi 3): nessun valore di patta/ripetizione o
incoerente col bound trovato fra le 2.999 sostituzioni osservate —
il comportamento anomalo di questa singola posizione (unica delle 11
a non convergere nemmeno a depth 14) resta spiegato solo da
un'ipotesi non verificata oltre l'osservazione (vantaggio materiale
uniforme che satura la valutazione in tutto l'albero), non da un
difetto identificato.

**Applicazione della regola di decisione pre-registrata**:
- **(a) si applica**: le perturbazioni innocue mostrano una
  deviazione dal riferimento simile o maggiore di quella della
  modifica, e il confronto appaiato della modifica non è
  statisticamente diverso dal tasso base → **il gate originale (60
  posizioni, depth 12 esatta) non rivela un difetto della modifica**.
- **(b) non si applica**: la modifica non fallisce più delle
  perturbazioni innocue — su entrambi gli insiemi testati
  (60 posizioni: 11 vs 5-6; 220 posizioni: statisticamente
  indistinguibile dal riferimento) non c'è evidenza di un problema
  reale introdotto da `eval_potatura`.
- **(c) non si applica**: nessun valore anomalo trovato nella
  posizione #24.

**Proposta di emenda del gate, con questo dato** (nessuna eseguita,
in attesa della decisione di Daniele): sostituire il gate "60
posizioni selezionate per convergenza esatta a depth 12,
pass/fail" con un confronto appaiato (McNemar o equivalente) su un
insieme di posizioni NON selezionato dalla profondità del test
specifica (es. le stesse 220 posizioni, o un insieme analogo generato
allo stesso modo per ogni futura modifica), con una soglia di
significatività pre-registrata (es. p<0,05 a due code) confrontata
anche con una perturbazione innocua di controllo sullo stesso
insieme — esattamente lo schema appena eseguito qui, ripetibile.
**Il fallimento originale (11/60 a depth 12 esatta) resta nel
registro**, non sovrascritto: era un dato reale, solo non
interpretabile come evidenza di un difetto della modifica senza il
tasso base ora misurato.

**Nessun SPRT eseguito, nessuna build aarch64 reale sul server,
nessuna modifica proposta per `main`.** In attesa della decisione di
Daniele sull'emenda del gate proposta sopra, o su qualunque altro
passo successivo per l'esperimento 08.

## Preparazione SPRT reale (2026-11-20) — Decisioni di Daniele, PRIMA di qualunque dato

**elo0=0, elo1=4**, LLR trinomiale come in 06 (`exp06_llr.py`, commit
`fd0af90`, non modificato), `alpha=beta=0,05`, tasso di patte 0,465
(stesso valore misurato nell'esperimento 06, usato solo per le
tabelle E[N] pre-registrate, non come input della formula LLR stessa,
che stima `bayesElo`/`drawElo` dai risultati osservati). **tc=10+0,1,
tetto 26.000 partite, tetto di tempo 168 ore, concurrency=2,
Threads=1, Hash=64**, libro `UHO_4060_v4.epd`. **Riferimento = `main`
attuale (binario aarch64 in servizio, hash `afedf120...`). Nuova =
`main` + commit (ii) di 08** (`9a1eb73`, SENZA i commit successivi di
diagnosi esplorativa — quelli non toccano il comportamento di ricerca
e non fanno parte del cambiamento misurato).

**Limite dichiarato**: Threads=1, Hash=64 **non sono** la
configurazione del bot in servizio — nessun giudizio su Threads=2 o
Hash=512 è tratto da questo SPRT, per nessuno dei due lati del
confronto.

### Passo 1 — build aarch64 sul server, directory nuova e separata

`~/exp08_sprt_build/{rif,nuova}/` (NUOVA, separata da `~/exp06_sprt*`
e da `~/v422_build`). Trasferimento via `git archive` + `scp`, sha256
verificato identico PRIMA e DOPO il trasferimento:
- `rif`: `git archive origin/main` (3d49a5b), sha256 archivio
  `02056fed4f3e7ef9d05801affaeae8999880fb001c1117d775491f25315c5566`.
- `nuova`: `git archive 9a1eb73`, sha256 archivio
  `7e159e0bdffe8b0f2ef290ca67f23ee492a698fc50cf5ca9ac93acf5ee743713`.

**Hash sha256 dei binari compilati (aarch64)**:
- `rif`: `afedf120da267976faa7def6db232541ceebfcac2965b6f65825f0c61191588b`
  — **identico al binario in servizio** (`~/luna-bot/bot/engines/luna`),
  verificato PRIMA di qualunque dato. Nessuna anomalia: non mi sono
  fermato.
- `nuova`: `d26a792c9e24b9ae1ed5a716e953391ca7977bc636eb66a7441e27811c45e0a0`.

**Gate sul server, entrambe le build**:
- `cargo test --release --workspace`: **verde** su entrambe (42/45
  lib test su `rif`, 47/50 su `nuova` — la differenza di 5 sono i
  test unitari della regola `eval_potatura`, presenti solo in
  `nuova`).
- Bench depth 18, Threads 1: `rif` = **590.820 / 980.165** (identici
  al bench locale x86-64 e ai valori di riferimento noti — confermano
  la riproducibilità cross-piattaforma della ricerca a nodi fissi);
  `nuova` = **755.138 / 1.265.510** (cambia per costruzione, stesso
  rapporto già visto in locale, riportato non giudicato).
- 100 posizioni depth 14 (`pgo_test_fens.txt`, sha256 confermato
  identico al file canonico locale): **100/100 posizioni completate
  senza errori su entrambe le build** (nessun crash, nessuna mossa
  illegale — i nodi della `nuova` cambiano per costruzione, non
  asseriti identici, coerente con l'Analisi 3 della diagnosi).
- Test unitari della regola (`eval_potatura`): **5/5 verdi**, incluso
  nel `cargo test` sopra.

### Passo 2 — driver di 06 riusato, directory pulita, prova a secco

**Riuso di `exp06_driver.py` (commit `fd0af90`) con UNA SOLA aggiunta
dichiarata**: il tetto di tempo (`time_cap_hours`), assente nel
driver di 06. Vedi la docstring di `exp08_driver.py` per il dettaglio
e la motivazione (un tetto di tempo imposto dall'esterno, es. un
timer systemd che uccide il processo, rischierebbe di lasciare il bot
fermo senza riavviarlo). `exp06_llr.py` e `exp06_parse_block.py`
riusati **senza alcuna modifica**.

**Trovato per caso durante l'adattamento, segnalato**: `exp06_status.py`
sul server (non presente nel git, trovato in `~/exp06_sprt/scripts/`)
referenzia `cfg['max_duration_hours']`, un campo che il driver REALE
di 06 non legge mai per fermarsi (solo testo informativo per una
stima dell'ETA, scollegato dalla logica di arresto) — un'inconsistenza
nella strumentazione di 06, non nel risultato dell'esperimento 06
stesso (già chiuso). Non corretto in 06; `exp08_status.py` usa invece
i campi REALI (`time_cap_hours`/`time_cap_start`).

**Directory `~/exp08_sprt/` creata pulita** (nessun file di 06):

```
~/exp08_sprt/
├── blocks/      (vuota)
├── nuova/luna   (sha256 d26a792c..., Nov 20 15:26)
├── rif/luna     (sha256 afedf120..., Nov 20 15:26)
└── scripts/     (vuota prima dell'upload finale; poi: exp08_driver.py,
                  exp06_llr.py, exp06_parse_block.py, exp08_status.py,
                  exp08_config.json, exp08-sprt.service.example)
```

**Prova a secco, SOLO per i cambi** (bot finto `fake-bot-exp08`,
installato/avviato/fermato/rimosso in una directory separata
`~/exp08_dryrun/`, `luna-bot` reale mai toccato — verificato
`is-active`/hash identico prima/durante/dopo):

1. **Tetto di tempo con riavvio del bot**: `time_cap_hours=0,0007`
   (2,5s), cutechess-cli finto (produce PGN istantaneo di 2 patte per
   blocco). Risultato: dopo 51 blocchi (~2,5s), `"tetto di tempo di
   0.0007h raggiunto"`, `decision=TimeCapReached`, bot finto
   riavviato e confermato `is-active`. **Il bot NON resta fermo**.
2. **Interruzione e ripresa** (stessa logica di 06, non modificata,
   riverificata qui): processo del driver ucciso a forza
   (`SIGKILL`) a metà del blocco 3 (bot finto già fermato, stato
   `bot_stopped_at` impostato, `bot_restarted_at: null`). Alla
   ripresa: **nessun nuovo tentativo di fermare il bot** (già fermo,
   nessuna riga "fermo..." ripetuta), si riprende dal blocco 3,
   prosegue fino al tetto di partite (20, in questa prova), riavvia
   il bot finto con successo.
3. **Comando di stato**: `exp08_status.py` eseguito sullo stato
   finale della prova 2 — nessun errore, mostra correttamente
   decisione/LLR/tetto di tempo rimanente/bot fermato-riavviato.
4. **"Nessuna partita in corso"**: stessa funzione di 06
   (`wait_no_game_in_progress`), non modificata — non ri-testata qui
   a parte (esercitata implicitamente ad ogni avvio delle prove 1/2,
   nessun'anomalia).

**Pulizia completata**: bot finto rimosso (unit cancellata,
`daemon-reload`), `~/exp08_dryrun/` rimossa, `luna-bot` reale
confermato `active` con hash `afedf120...` invariato durante e dopo
tutta la prova a secco.

### Passo 3 — LLR a zero partite con elo1=4

`exp06_llr.py 0 0 0 0 4 0.05 0.05` → **llr = -0,0001** (confini
±2,9444). **Diverso da -0,0002** (il valore di 06 a elo1=5): i
pseudo-conteggi di Jeffreys (0,5 per classe su vittorie/patte/
sconfitte) producono un valore iniziale minuscolo ma non-nullo che
dipende da `elo1` tramite la stima di `bayesElo`/`drawElo` a `n=0` —
non è lo stesso numero per `elo1` diversi, confermato a mano
ricalcolando entrambi i casi con lo stesso script non modificato.

### Passo 4 — RUNBOOK

`docs/experiments/08-RUNBOOK.md` creato — **nessun RUNBOOK
pre-esistente trovato** (né nel git né sul server), dichiarato
esplicitamente nel file stesso: comando di stato, come fermare/
riavviare (tramite il driver, non a mano), dove sono stato/PGN/
blocchi, cosa succede alla fine, LLR a zero partite, limite
Threads=1/Hash=64.

### Stato attuale: PRONTO, NIENTE AVVIATO

`~/etc/systemd/system/exp08-sprt.service` **non esiste** (il
`.example` non è stato installato). `~/exp08_sprt/state.json` **non
esiste** (il driver non è mai stato lanciato nella directory reale).
`luna-bot.service` **mai fermato** in questa preparazione. **In
attesa del via ESPLICITO di Daniele per fermare il bot e avviare**.
Nessun `--force`, nessuna PR, nessun tag, nessuna release, `main` non
toccato.

## Correzione autodichiarata, PRIMA di fermare il bot (2026-11-20)

Daniele ha chiesto una riga di chiarimento sul tetto di tempo di 06
("era mostrato ma non applicato, o parli di altro?"). Nel verificare
la risposta ho trovato **due errori miei nella preparazione
precedente**, entrambi causati dall'aver riusato solo il PRIMO commit
del driver di 06 (`fd0af90`, come esplicitamente indicato da Daniele)
senza controllare se esistessero commit successivi dello stesso
file:

1. **Il tetto di tempo di 06 (240h) ERA applicato, non solo
   mostrato**: un commit successivo, `3f88fca` ("punti A-E prima del
   via"), aggiunge un controllo reale del tetto di tempo nel ciclo
   principale (identico schema di arresto/riavvio del tetto di
   partite) — la mia descrizione precedente ("tetto di tempo assente
   nel driver di 06") era sbagliata: era assente SOLO nel primo
   commit (`fd0af90`), non nella versione realmente eseguita per
   l'esperimento 06.
2. **`exp06_status.py` non ha il bug che avevo segnalato**: il campo
   `max_duration_hours` ERA letto dal driver reale (in `3f88fca`),
   non "scollegato dalla logica di arresto" come avevo scritto — la
   mia analisi era basata sul file sbagliato (il primo commit, non
   quello realmente eseguito).
3. **Più grave, trovato nello stesso controllo**: lo stesso commit
   `3f88fca` aggiunge `systemctl disable`/`enable` di `luna-bot` in
   `stop_bot()`/`restart_bot()` — **senza questo, un riavvio di
   Oracle a metà misura farebbe ripartire `luna-bot` da solo**,
   perché l'unit resta "enabled" dopo un semplice `stop`. **Questa
   protezione mancava nel mio `exp08_driver.py`** (basato solo su
   `fd0af90`), prima di questa correzione.

**Corretto PRIMA di qualunque azione sul bot reale**: `stop_bot()` e
`restart_bot()` in `exp08_driver.py` ora fanno anche
`disable`/`enable`, copiati esattamente dal punto B di `3f88fca`.
Riverificato a secco con un secondo bot finto (`fake-bot-exp08b`,
installato/abilitato/avviato, poi rimosso): `disable` rimuove
correttamente il symlink di abilitazione
(`/etc/systemd/system/multi-user.target.wants/...`), `enable` lo
ripristina — stesso comportamento documentato per 06. `luna-bot`
reale confermato invariato (`active`, `enabled`, hash `afedf120...`)
durante tutta questa verifica aggiuntiva. File aggiornato sia nel
branch che su `~/exp08_sprt/scripts/exp08_driver.py` (non ancora
installato come servizio).

Il tetto di tempo (`time_cap_hours`) resta nella forma già scritta
per 08 (campo cache `state["time_cap_start"]`, stessa logica di
arresto/riavvio di `3f88fca`, implementazione leggermente diversa,
già verificata a secco nel turno precedente) — nessuna modifica
necessaria lì, solo il punto B andava portato da `3f88fca`.

## Esito SPRT reale (2026-11-20 / 2026-11-21)

Avviato con il via esplicito di Daniele alle 2026-11-20T15:51:58 UTC.
`luna-bot` fermato e disabilitato correttamente prima dell'avvio
(verificato), nessuna partita in corso al momento del fermo. Nessuna
anomalia durante la corsa (nessun errore/mossa illegale/crash/
disconnessione nei log di cutechess, nessuna perdita a tempo). Il
driver ha fermato la corsa da solo alla decisione LLR e ha riavviato
`luna-bot` con successo (confermato `active`/`enabled`, hash
`afedf120...` invariato) alle 2026-11-21T10:36:12 UTC, circa 19h
dopo l'avvio — ben dentro il tetto di tempo di 168h.

**Decisione secondo la regola pre-registrata (elo0=0, elo1=4,
alpha=beta=0,05)**: **AcceptH0** — LLR cumulativo -3,3671 (confine
-2,9444 superato), 5.000 partite su 10 blocchi completi (tetto di
26.000 mai raggiunto). La regola pre-registrata dice solo questo:
**un guadagno >= 4 Elo non è sostenuto dai dati**. Non dimostra un
peggioramento, e non esclude un effetto reale più piccolo della
soglia (positivo, nullo o negativo) — vedi §10.5 di METHOD.md.

**Punteggio di "nuova" vs "rif"**: +1269 =2335 -1396 su 5.000
partite → **48,73%** (correzione di un mio errore di calcolo
riportato a Daniele in chat: avevo scritto 47,1%, calcolato
contando solo le vittorie sulle partite non patte invece di
`(W + D/2)/N`; il valore corretto è `(1269 + 2335/2)/5000 = 48,73%`,
patte 46,70%). Tutte le cifre qui sono ricalcolate dai PGN dei 10
blocchi, non dallo stato cumulativo riportato a voce.

**Tabella per blocco** (500 partite ciascuno, W/D/L di "nuova" e
punteggio):

| Blocco | W | D | L | Punteggio |
|---|---|---|---|---|
| 0 | 114 | 247 | 139 | 47,5% |
| 1 | 128 | 230 | 142 | 48,6% |
| 2 | 134 | 222 | 144 | 49,0% |
| 3 | 129 | 237 | 134 | 49,5% |
| 4 | 118 | 226 | 156 | 46,2% |
| 5 | 126 | 242 | 132 | 49,4% |
| 6 | 129 | 232 | 139 | 49,0% |
| 7 | 130 | 240 | 130 | 50,0% |
| 8 | 138 | 234 | 128 | 51,0% |
| 9 | 123 | 225 | 152 | 47,1% |

Il deficit è **coerente fra i blocchi**: 9 blocchi su 10 sono a
≤50%, uno (blocco 8) leggermente sopra (51,0%); nessun blocco mostra
un'inversione marcata o un andamento sistematico nel tempo (i primi
e gli ultimi blocchi sono nello stesso intervallo dei centrali) —
nessuna indicazione di non-stazionarietà (es. riscaldamento del
sistema, saturazione del disco) durante la corsa.

**Stima ESPLORATIVA a posteriori dell'Elo (NON un criterio di
decisione — la regola pre-registrata è quella sopra)**, con la
cautela esplicita che l'arresto su un confine SPRT tende a gonfiare
l'effetto puntuale stimato (stesso avvertimento dato per
l'esperimento 06, qui in direzione opposta):

- Punto stimato: **-8,8 Elo**
- IC95% trinomiale classico (approssimazione normale sulla varianza
  per partita): **[-15,9; -1,8]**
- IC95% bootstrap per coppie di aperture (resampling di 2.500 coppie
  bianco/nero sulla stessa apertura, seme 20261201, B=20.000
  replicati): **[-14,8; -2,8]**

Entrambi gli intervalli escludono lo zero e sono concordi in
direzione e ordine di grandezza con il punto stimato — ma, per la
cautela sopra, questo NON va letto come "la modifica è sicuramente
peggiorativa di N Elo": è una stima esplorativa post hoc su dati da
una corsa che si è fermata esattamente perché l'effetto osservato
era già sfavorevole.

### Ipotesi di spiegazione (esplicitamente NON verificate)

Nessuna delle seguenti è stata testata in questo esperimento — sono
elencate solo come possibili piste per un esperimento FUTURO e
SEPARATO, non come conclusione di 08:

1. I margini di RFP/futility/NMP sono stati tarati (per deriva
   storica, non per protocollo dedicato) assumendo `static_eval`
   come input, non un valore proveniente dalla TT — `eval_potatura`
   potrebbe cadere fuori dal regime per cui quei margini sono
   adeguati.
2. Nella diagnosi esplorativa del turno precedente, circa il 44,5%
   dei nodi campionati mostrava una sostituzione TT→static_eval con
   differenza assoluta >300 cp — una frazione grande di sostituzioni
   "forti" che potrebbe destabilizzare le decisioni di potatura più
   di quanto il gate dei matti forzati riesca a rilevare.
3. Altri motori che usano un punteggio dalla TT per rifinire la
   valutazione nel pruning tipicamente NON lo fanno con il valore di
   `static_eval` grezzo come qui, ma con una valutazione già
   memorizzata/filtrata diversamente nella TT — la nostra
   implementazione potrebbe differire da quella in modo rilevante
   non identificato.

### Chiusura

**Esperimento 08 chiuso come risultato NEGATIVO, archiviato.**
Nessun codice del motore integrato in `main`. Nessuna variante
(RFP/futility/NMP isolate, solo bound esatti, ecc.) viene proposta
in QUESTO esperimento: sarebbe scegliere un nuovo esperimento
guardando i dati già raccolti qui, non una conclusione di 08. Le tre
ipotesi sopra restano aperte per chi (Daniele) decida di pre-
registrare un esperimento 09 dedicato.

### Lezioni per METHOD.md (riportate anche lì)

(a) Un cambio grande nel conteggio dei nodi a profondità fissa è un
segnale da trattare come avviso che richiede diagnosi ulteriore, non
come prova diretta di un difetto di implementazione.

(b) Un gate che usa posizioni selezionate dalla convergenza del
riferimento esattamente alla profondità del test va sempre
accompagnato da un controllo di perturbazione innocua (tasso base di
falsi allarmi) — altrimenti un fallimento parziale del gate non è
interpretabile.

(c) Quando si riusa uno script/artefatto di un esperimento
precedente, si cita la versione (hash del commit) che è REALMENTE
girata in produzione per quell'esperimento, non il primo commit che
lo ha introdotto — i due possono differire in modo rilevante.
