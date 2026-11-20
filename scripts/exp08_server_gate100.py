#!/usr/bin/env python3
import subprocess, re, sys

REF, MOD, FENS_FILE = sys.argv[1], sys.argv[2], sys.argv[3]
DEPTH = 14

def run_one(exe, fen):
    p = subprocess.Popen([exe], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                         text=True, bufsize=1, encoding="utf-8", errors="replace")
    def send(s): p.stdin.write(s + "\n"); p.stdin.flush()
    send("uci")
    while not p.stdout.readline().startswith("uciok"): pass
    send("setoption name Threads value 1"); send("setoption name Hash value 64")
    send("isready")
    while not p.stdout.readline().startswith("readyok"): pass
    send("ucinewgame")
    send(f"position fen {fen}")
    send(f"go depth {DEPTH} movetime 600000")
    last = ""
    while True:
        l = p.stdout.readline()
        if l.startswith(f"info depth {DEPTH} "): last = l
        if l.startswith("bestmove"): break
    send("quit")
    p.wait()
    m = re.search(r"nodes (\d+)", last)
    return int(m.group(1)) if m else None

fens = [l.strip() for l in open(FENS_FILE, encoding="utf-8") if l.strip()]
mismatches_rif = 0
nuova_differs = 0
for i, fen in enumerate(fens, 1):
    n_ref = run_one(REF, fen)
    n_mod = run_one(MOD, fen)
    print(f"pos{i}: rif={n_ref} nuova={n_mod}")
print(f"\nFatto: {len(fens)} posizioni, depth {DEPTH}. (la nuova cambia i nodi per costruzione, nessun confronto di identita' atteso)")
