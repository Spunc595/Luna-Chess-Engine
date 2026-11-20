# RUNBOOK — Esperimento 08 (SPRT eval_potatura, Oracle)

**Nota preliminare, dichiarata qui**: non ho trovato nessun file
`RUNBOOK.md` pre-esistente, né in questo repository (storia git
inclusa) né sul server Oracle (`find` su entrambi, nessun risultato).
Una vecchia memoria fa riferimento a un `RUNBOOK.md` nel contesto
della rotazione della chiave SSH (probabilmente nel repository
pubblico `luna-nnue`, separato da questo, o rimosso da allora) — non
verificato qui. Questo file è quindi **nuovo**, specifico per
l'esperimento 08, non l'aggiornamento di un documento esistente.
Segnalato per trasparenza, non deciso da solo quale debba essere la
sede definitiva di un eventuale RUNBOOK generale del progetto.

## Dove sono le cose

- **Build + codice sorgente** (per rifare il build, non per girare):
  `~/exp08_sprt_build/rif/` (da `origin/main`, commit `3d49a5b`) e
  `~/exp08_sprt_build/nuova/` (da commit `9a1eb73`, main + commit (i)
  + commit (ii) di Esperimento 08).
- **Binari in esecuzione durante l'SPRT**: `~/exp08_sprt/rif/luna` e
  `~/exp08_sprt/nuova/luna` (copie piatte, stessa convenzione
  dell'esperimento 06).
- **Script del driver**: `~/exp08_sprt/scripts/` — `exp08_driver.py`
  (copia di `exp06_driver.py`, commit `fd0af90`, con l'unica aggiunta
  dichiarata del tetto di tempo — vedi la sua docstring),
  `exp06_llr.py` e `exp06_parse_block.py` (riusati SENZA modifiche),
  `exp08_status.py` (adattato da un `exp06_status.py` trovato sul
  server, non nel git — vedi nota nella sua docstring su un campo di
  configurazione (`max_duration_hours`) mai letto dal driver reale di
  06, corretto qui con `time_cap_hours`/`time_cap_start`, i campi
  realmente usati).
- **Configurazione**: `~/exp08_sprt/scripts/exp08_config.json` —
  `tc=10+0,1`, `elo0=0`, `elo1=4`, `alpha=beta=0,05`, tetto partite
  26.000, tetto di tempo 168h, concurrency 2, Threads=1, Hash=64,
  libro `UHO_4060_v4.epd`.
- **Stato persistito** (letto/scritto SOLO dal driver, mai a mano):
  `~/exp08_sprt/state.json` — non esiste ancora finché il driver non
  viene avviato per la prima volta.
- **Blocchi/PGN**: `~/exp08_sprt/blocks/block_NNNN/block.pgn` (e
  `cutechess.log` per lo stesso blocco) — un blocco per ogni 250
  turni (`rounds_per_block`) di aperture, cioè fino a 500 partite.
- **Unit systemd**: `~/exp08_sprt/scripts/exp08-sprt.service.example`
  — SCRITTA, NON installata. Da installare solo dopo il via esplicito
  (vedi comandi nel file stesso).

## Comando di stato (sola lettura, nessun effetto)

```
ssh -i ~/.ssh/luna_oracle ubuntu@84.8.254.146 \
  "cd ~/exp08_sprt && python3 scripts/exp08_status.py scripts/exp08_config.json"
```

Mostra: concluso/decisione/anomalia, blocco attuale, partite
giocate, W/D/L di "nuova", LLR cumulativo e confini, se il bot è
fermo da quanto tempo, tetto di tempo rimanente, passo misurato e
stima del tempo rimanente al tetto di partite.

## Come interrompere e riavviare il bot (SOLO con via esplicito)

**Non fare questo a mano**: il driver (`exp08_driver.py`) gestisce da
solo l'arresto (con attesa "nessuna partita in corso" prima di
fermare) e il riavvio (alla decisione LLR, al tetto di partite, o al
tetto di tempo). Un intervento manuale nel mezzo rischia di
confondere lo stato persistito. Se serve fermare l'esperimento PRIMA
che arrivi a una decisione:

```
sudo systemctl stop exp08-sprt.service   # ferma il DRIVER, non il bot
```

Il bot resta nello stato in cui si trovava (fermo, se il driver
l'aveva già fermato con successo — verificabile con
`systemctl is-active luna-bot.service` e confrontando con
`state.json`'s `bot_stopped_at`/`bot_restarted_at`). Per far
riavviare il bot in quel caso: **non farlo a mano** — rilanciare il
driver (`sudo systemctl start exp08-sprt.service` o manualmente,
leggere `state.json` e decidere con Daniele) così che segua il suo
stesso percorso di riavvio verificato (conferma `is-active`, poi
verifica Lichess).

## Cosa succede alla fine

Alla decisione LLR (`AcceptH0`/`AcceptH1`), al tetto di 26.000
partite (`CapReached`), al tetto di 168 ore (`TimeCapReached`), o a
un'anomalia (crash/mossa illegale/uscita anomala di cutechess-cli):
il driver salva la decisione in `state.json`, **riavvia il bot**
(`systemctl start luna-bot.service`, poi conferma `is-active` e lo
stato Lichess), marca `finished: true` SOLO dopo quella conferma, e
disabilita la propria unit systemd (`exp08-sprt.service`) così non
riparte da sola. Se il riavvio del bot fallisce, `finished` resta
`false` e lo script esce con codice 1 — un riavvio successivo del
servizio ritenterà SOLO il riavvio del bot (non ripete blocchi già
giocati).

## LLR a zero partite con elo1=4 (richiesto da Daniele)

`exp06_llr.py 0 0 0 0 4 0.05 0.05` → **llr = -0,0001** (confini
±2,9444) — diverso da -0,0002 (il valore a elo1=5 usato in
Esperimento 06, dove lo stesso calcolo dà esattamente -0,0002):
i pseudo-conteggi di Jeffreys (0,5 per classe) producono un valore
iniziale leggermente diverso da zero che scala con `elo1` tramite la
stima di `bayesElo`/`drawElo` a `n=0`, quindi NON è lo stesso numero
di 06 per un `elo1` diverso.

## Limite dichiarato

**Threads=1, Hash=64 NON sono la configurazione del bot** (che usa
Threads/Hash diversi in servizio) — nessun giudizio su Threads=2 o
Hash=512 è tratto da questo SPRT, per nessuno dei due lati del
confronto.
