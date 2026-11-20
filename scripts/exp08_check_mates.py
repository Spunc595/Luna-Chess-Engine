#!/usr/bin/env python3
"""Esperimento 08, Passo 2: verifica la build MODIFICATA (ii) sulle
posizioni generate da exp08_gen_mates.py -- deve trovare matto, con
lunghezza uguale o piu' breve di quella del riferimento, e la PV
giocata deve essere composta solo da mosse legali (verificato
riproducendo la partita con python-chess)."""
import chess
import subprocess
import sys

CANDIDATE = sys.argv[1]
DEPTH = 12


def engine_mate(engine, fen, depth):
    p = subprocess.Popen([engine], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          text=True, bufsize=1, encoding="utf-8", errors="replace")

    def send(s):
        p.stdin.write(s + "\n")
        p.stdin.flush()
    send("uci")
    while not p.stdout.readline().startswith("uciok"):
        pass
    send("setoption name Threads value 1")
    send("setoption name Hash value 64")
    send("isready")
    while not p.stdout.readline().startswith("readyok"):
        pass
    send("position fen " + fen)
    send("go depth %d movetime 4000" % depth)
    last_mate_line = None
    while True:
        l = p.stdout.readline()
        if not l:
            break
        if "score mate" in l:
            last_mate_line = l
        if l.startswith("bestmove"):
            break
    send("quit")
    p.wait()
    if last_mate_line is None:
        return None, None
    parts = last_mate_line.split()
    mate_idx = parts.index("mate")
    mate_n = int(parts[mate_idx + 1])
    pv_idx = parts.index("pv")
    pv = parts[pv_idx + 1:]
    return mate_n, pv


def pv_is_legal_and_mates(fen, pv):
    board = chess.Board(fen)
    for i, uci in enumerate(pv):
        try:
            move = chess.Move.from_uci(uci)
        except ValueError:
            return False, f"mossa non parsabile: {uci}"
        if move not in board.legal_moves:
            return False, f"mossa illegale alla ply {i+1}: {uci} in {board.fen()}"
        board.push(move)
        if board.is_checkmate():
            return True, f"matto confermato alla ply {i+1}"
    return False, "PV terminata senza matto (ma le mosse erano tutte legali)"


def main():
    rows = []
    with open("exp08_mate_positions.epd") as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            fen_part, rest = line.split(" ;mate_rif=")
            mate_rif_str, pv_rif = rest.split(";pv_rif=")
            rows.append((fen_part, int(mate_rif_str)))

    ok, fail = 0, 0
    for i, (fen, mate_rif) in enumerate(rows, 1):
        mate_n, pv = engine_mate(CANDIDATE, fen, DEPTH)
        if mate_n is None:
            print(f"[{i}] FALLITO: nessun matto trovato -- fen={fen} (riferimento={mate_rif})")
            fail += 1
            continue
        if mate_n > mate_rif:
            print(f"[{i}] FALLITO: matto piu' lungo del riferimento ({mate_n} > {mate_rif}) -- fen={fen}")
            fail += 1
            continue
        legal, detail = pv_is_legal_and_mates(fen, pv)
        if not legal:
            print(f"[{i}] FALLITO: PV non valida ({detail}) -- fen={fen}")
            fail += 1
            continue
        ok += 1
    print(f"\nTOTALE: {ok}/{len(rows)} OK, {fail}/{len(rows)} FALLITI")
    sys.exit(1 if fail else 0)


if __name__ == "__main__":
    main()
