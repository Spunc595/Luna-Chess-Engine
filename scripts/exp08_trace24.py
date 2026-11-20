#!/usr/bin/env python3
"""Esperimento 08, secondo giro, analisi 3: traccia individuale della
posizione #24 (8/5K2/8/6k1/8/8/1RR5/8 w - - 0 1), riferimento vs
modificata, depth 8..14: punteggio/mossa/nodi per profondita'."""
import subprocess
import sys

FEN = "8/5K2/8/6k1/8/8/1RR5/8 w - - 0 1"
REF = sys.argv[1]
MOD = sys.argv[2]


def run(engine, depth):
    p = subprocess.Popen([engine], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          text=True, bufsize=1, encoding="utf-8", errors="replace")
    def send(s): p.stdin.write(s + "\n"); p.stdin.flush()
    send("uci")
    while not p.stdout.readline().startswith("uciok"): pass
    send("setoption name Threads value 1"); send("setoption name Hash value 64")
    send("isready")
    while not p.stdout.readline().startswith("readyok"): pass
    send("position fen " + FEN)
    send(f"go depth {depth} movetime 20000")
    last, bestmove = None, None
    while True:
        l = p.stdout.readline()
        if not l: break
        if l.startswith(f"info depth {depth} "):
            last = l
        if l.startswith("bestmove"):
            bestmove = l.split()[1]
            break
    send("quit"); p.wait()
    if last is None:
        return dict(mate=None, cp=None, nodes=None, bestmove=bestmove)
    parts = last.split()
    d = dict(bestmove=bestmove, nodes=int(parts[parts.index("nodes") + 1]))
    if "mate" in parts:
        d["mate"] = int(parts[parts.index("mate") + 1]); d["cp"] = None
    else:
        d["mate"] = None; d["cp"] = int(parts[parts.index("cp") + 1])
    return d


for depth in range(8, 15):
    r = run(REF, depth)
    m = run(MOD, depth)
    print(f"depth={depth:2d}  RIF mate={r['mate']} cp={r['cp']} mossa={r['bestmove']} nodi={r['nodes']}  |  "
          f"MOD mate={m['mate']} cp={m['cp']} mossa={m['bestmove']} nodi={m['nodes']}")
