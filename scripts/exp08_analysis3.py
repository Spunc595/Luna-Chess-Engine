#!/usr/bin/env python3
"""Esperimento 08, diagnosi esplorativa, analisi 3: rapporto dei nodi
(modificata/riferimento) sulle 100 posizioni depth 14 del gate
canonico del progetto -- distribuzione, e i 5 casi peggiori."""
import subprocess
import sys

REF = sys.argv[1]
MOD = sys.argv[2]
FENS_FILE = r"C:\Users\danie\Desktop\rilascio-4.1.1\lavoro\pgo\pgo_test_fens.txt"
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
    import re
    m = re.search(r"nodes (\d+)", last)
    return int(m.group(1)) if m else None


def main():
    fens = [l.strip() for l in open(FENS_FILE, encoding="utf-8") if l.strip()]
    rows = []
    for i, fen in enumerate(fens, 1):
        n_ref = run_one(REF, fen)
        n_mod = run_one(MOD, fen)
        ratio = n_mod / n_ref if n_ref else None
        rows.append((i, fen, n_ref, n_mod, ratio))
        print(f"pos{i}: rif={n_ref} mod={n_mod} rapporto={ratio:.3f}")

    ratios = [r[4] for r in rows]
    import statistics
    print(f"\nmedia rapporto: {statistics.mean(ratios):.3f}")
    print(f"mediana rapporto: {statistics.median(ratios):.3f}")
    print(f"min: {min(ratios):.3f}  max: {max(ratios):.3f}")
    worst = sorted(rows, key=lambda r: abs(r[4] - 1.0), reverse=True)[:5]
    print("\n5 casi con rapporto piu' lontano da 1,0:")
    for i, fen, nr, nm, ratio in worst:
        print(f"  pos{i}: rif={nr} mod={nm} rapporto={ratio:.3f} fen={fen}")


if __name__ == "__main__":
    main()
