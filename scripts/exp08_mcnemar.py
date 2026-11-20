#!/usr/bin/env python3
"""Esperimento 08, secondo giro, analisi 2: confronto appaiato a depth
12 fra riferimento e {modificata, perturbazione105, perturbazione115}
sull'insieme di posizioni NON selezionato dalla profondita' del test
(generato da auto-gioco, trovato mate<=5 dal riferimento a depth 20).
Successo = matto trovato a depth 12 con lunghezza <= quella del
riferimento a depth 20 (stesso criterio del gate originale).
McNemar esatto (binomiale, due code) su (b, c) per ciascun confronto."""
import subprocess
import sys
import math

DEPTH = 12


def run(engine, fen, depth=DEPTH, movetime=8000):
    p = subprocess.Popen([engine], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          text=True, bufsize=1, encoding="utf-8", errors="replace")
    def send(s): p.stdin.write(s + "\n"); p.stdin.flush()
    send("uci")
    while not p.stdout.readline().startswith("uciok"): pass
    send("setoption name Threads value 1"); send("setoption name Hash value 64")
    send("isready")
    while not p.stdout.readline().startswith("readyok"): pass
    send("position fen " + fen)
    send(f"go depth {depth} movetime {movetime}")
    last = None
    while True:
        l = p.stdout.readline()
        if not l: break
        if "score mate" in l: last = l
        if l.startswith("bestmove"): break
    send("quit"); p.wait()
    if last is None:
        return None
    parts = last.split()
    return int(parts[parts.index("mate") + 1])


def mcnemar_exact_p(b, c):
    n = b + c
    if n == 0:
        return 1.0
    k = min(b, c)
    tail = sum(math.comb(n, i) for i in range(0, k + 1)) * (0.5 ** n)
    p = 2 * tail
    return min(p, 1.0)


def main():
    positions_file, ref, *candidates = sys.argv[1:]
    rows = []
    with open(positions_file) as f:
        for line in f:
            line = line.strip()
            if not line: continue
            fen_part, rest = line.split(" ;mate_rif=")
            mate_rif_str = rest.split(";")[0]
            rows.append((fen_part, int(mate_rif_str)))

    print(f"insieme: {len(rows)} posizioni")
    ref_success = {}
    for i, (fen, mate_rif) in enumerate(rows, 1):
        m = run(ref, fen)
        ref_success[i] = (m is not None and m <= mate_rif)
    ref_rate = sum(ref_success.values()) / len(rows)
    print(f"RIFERIMENTO a depth {DEPTH}: {sum(ref_success.values())}/{len(rows)} = {ref_rate:.1%} trovato (soglia: stessa lunghezza o migliore della depth-20)")

    for cand in candidates:
        label = cand
        b = c = both_ok = both_fail = 0
        for i, (fen, mate_rif) in enumerate(rows, 1):
            m = run(cand, fen)
            cand_ok = (m is not None and m <= mate_rif)
            r_ok = ref_success[i]
            if r_ok and not cand_ok: b += 1
            elif not r_ok and cand_ok: c += 1
            elif r_ok and cand_ok: both_ok += 1
            else: both_fail += 1
        n_total = b + c + both_ok + both_fail
        cand_rate = (both_ok + c) / n_total
        p = mcnemar_exact_p(b, c)
        print(f"\n--- {label} ---")
        print(f"  trovato: {both_ok + c}/{n_total} = {cand_rate:.1%}  (rif: {ref_rate:.1%})")
        print(f"  b (rif ok, candidato no) = {b}   c (rif no, candidato ok) = {c}")
        print(f"  McNemar esatto, p (due code) = {p:.4f}")


if __name__ == "__main__":
    main()
