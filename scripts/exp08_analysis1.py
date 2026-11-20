#!/usr/bin/env python3
"""Esperimento 08, diagnosi esplorativa, analisi 1: per le 11 posizioni
fallite, riferimento vs modificata a profondita' fissa (12): punteggio,
mossa, lunghezza del matto trovata (se trovata), nodi. Poi le stesse 11
a profondita' +2 (14) e con un budget di nodi = 2x i nodi del
riferimento a depth 12: il matto viene trovato (piu' tardi) o no."""
import subprocess
import sys

FAILED_IDX = [17, 19, 21, 24, 35, 36, 37, 40, 43, 44, 60]


def run(engine, fen, depth=None, nodes=None):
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
    if nodes is not None:
        send(f"go nodes {nodes} movetime 20000")
    else:
        send(f"go depth {depth} movetime 20000")
    last = None
    bestmove = None
    while True:
        l = p.stdout.readline()
        if not l:
            break
        if l.startswith("info depth"):
            last = l
        if l.startswith("bestmove"):
            bestmove = l.split()[1]
            break
    send("quit")
    p.wait()
    if last is None:
        return dict(mate=None, cp=None, nodes=None, bestmove=bestmove, depth_reached=None)
    parts = last.split()
    d = dict(bestmove=bestmove)
    d["depth_reached"] = int(parts[2])
    if "mate" in parts:
        d["mate"] = int(parts[parts.index("mate") + 1])
        d["cp"] = None
    else:
        d["mate"] = None
        d["cp"] = int(parts[parts.index("cp") + 1])
    d["nodes"] = int(parts[parts.index("nodes") + 1])
    return d


def main():
    ref, mod = sys.argv[1], sys.argv[2]
    rows = {}
    with open("exp08_mate_positions.epd") as f:
        for i, line in enumerate(f, 1):
            if i in FAILED_IDX:
                fen = line.split(" ;mate_rif=")[0]
                rows[i] = fen

    print("=== Depth fissa 12 (gia' noto dal gate, qui ri-misurato con anche nodi/mossa) ===")
    base_nodes = {}
    for i in FAILED_IDX:
        fen = rows[i]
        r_ref = run(ref, fen, depth=12)
        r_mod = run(mod, fen, depth=12)
        base_nodes[i] = r_ref["nodes"]
        print(f"[{i}] fen={fen}")
        print(f"     RIF : mate={r_ref['mate']} cp={r_ref['cp']} mossa={r_ref['bestmove']} nodi={r_ref['nodes']}")
        print(f"     MOD : mate={r_mod['mate']} cp={r_mod['cp']} mossa={r_mod['bestmove']} nodi={r_mod['nodes']}")

    print("\n=== Depth +2 (14) ===")
    for i in FAILED_IDX:
        fen = rows[i]
        r_ref = run(ref, fen, depth=14)
        r_mod = run(mod, fen, depth=14)
        print(f"[{i}] RIF mate={r_ref['mate']} cp={r_ref['cp']} nodi={r_ref['nodes']}  |  MOD mate={r_mod['mate']} cp={r_mod['cp']} nodi={r_mod['nodes']}")

    print("\n=== Budget di nodi = 2x nodi del riferimento a depth 12 ===")
    for i in FAILED_IDX:
        fen = rows[i]
        budget = base_nodes[i] * 2
        r_ref = run(ref, fen, nodes=budget)
        r_mod = run(mod, fen, nodes=budget)
        print(f"[{i}] budget={budget}  RIF mate={r_ref['mate']} cp={r_ref['cp']} depth_raggiunta={r_ref['depth_reached']} nodi={r_ref['nodes']}  |  "
              f"MOD mate={r_mod['mate']} cp={r_mod['cp']} depth_raggiunta={r_mod['depth_reached']} nodi={r_mod['nodes']}")


if __name__ == "__main__":
    main()
