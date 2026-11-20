#!/usr/bin/env python3
"""Esperimento 08, secondo giro di diagnosi, analisi 2: genera posizioni
DA AUTO-GIOCO (non selezionate dalla profondita' del test) in cui il
riferimento trova un matto forzato in <=5 a depth 20. Auto-gioco:
partite riferimento-contro-riferimento a profondita' fissa bassa (piu'
blunder, piu' partite che finiscono in scacco matto reale), aperture
variate dal libro UHO per diversita'; dalle partite finite in matto si
estraggono le posizioni fino a 10 ply prima della fine come candidate."""
import chess
import chess.pgn
import subprocess
import sys
import random
import io

REF = sys.argv[1]
N_WANTED = int(sys.argv[2]) if len(sys.argv) > 2 else 220
GAMES_PER_BATCH = 40
CUTECHESS = r"C:\Users\danie\Desktop\TEST\cutechess-cli.exe"
BOOK = r"C:\Users\danie\AppData\Local\Temp\claude\c--Users-danie-Desktop-rust-chess\5bc40136-fa4a-41eb-bd40-e5607c00387f\scratchpad\UHO_4060_v4.epd"
random.seed(20261201)


def play_batch(start_idx, out_pgn):
    cmd = [
        CUTECHESS,
        "-engine", "name=a", f"cmd={REF}", "option.Hash=16", "option.Threads=1",
        "-engine", "name=b", f"cmd={REF}", "option.Hash=16", "option.Threads=1",
        "-each", "proto=uci", "depth=6", "tc=40+0.4",
        "-openings", f"file={BOOK}", "format=epd", f"order=sequential", f"start={start_idx}", "policy=round",
        "-games", "2", "-rounds", str(GAMES_PER_BATCH // 2), "-repeat",
        "-concurrency", "2",
        "-resign", "movecount=100", "score=100000",  # effectively disabled: play to real mate/draw
        "-draw", "movenumber=60", "movecount=10", "score=10",
        "-recover", "-pgnout", out_pgn,
    ]
    subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=600)


def engine_mate(engine, fen, depth=20, movetime=4000):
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
    last_mate_line = None
    while True:
        l = p.stdout.readline()
        if not l: break
        if "score mate" in l: last_mate_line = l
        if l.startswith("bestmove"): break
    send("quit"); p.wait()
    if last_mate_line is None:
        return None, None
    parts = last_mate_line.split()
    mate_n = int(parts[parts.index("mate") + 1])
    pv = parts[parts.index("pv") + 1:]
    return mate_n, pv


def candidates_from_pgn(pgn_path):
    out = []
    with open(pgn_path, encoding="utf-8", errors="replace") as f:
        text = f.read()
    game_texts = text.split("\n\n[Event")
    games = [game_texts[0]] + ["[Event" + g for g in game_texts[1:]]
    for gt in games:
        pgn_io = io.StringIO(gt)
        game = chess.pgn.read_game(pgn_io)
        if game is None:
            continue
        result = game.headers.get("Result", "*")
        if result not in ("1-0", "0-1"):
            continue  # vogliamo solo partite decise (tipicamente scacco matto a questa profondita' bassa)
        board = game.board()
        moves = list(game.mainline_moves())
        if not moves:
            continue
        boards = []
        for mv in moves:
            board.push(mv)
            boards.append(board.copy())
        if not boards[-1].is_checkmate():
            continue  # scartiamo le partite finite per altro motivo (patta tecnica, ecc.)
        # posizioni da 1 a 10 ply prima della fine (indice -1 e' il matto stesso, lo saltiamo)
        for k in range(2, min(11, len(boards) + 1)):
            out.append(boards[-k].fen())
    return out


def main():
    found = {}
    start_idx = 1
    batch_id = 0
    while len(found) < N_WANTED and batch_id < 40:
        batch_id += 1
        pgn_path = f"exp08_selfplay_batch{batch_id}.pgn"
        play_batch(start_idx, pgn_path)
        start_idx += GAMES_PER_BATCH
        cands = candidates_from_pgn(pgn_path)
        random.shuffle(cands)
        for fen in cands:
            if fen in found:
                continue
            mate_n, pv = engine_mate(REF, fen)
            if mate_n is not None and 1 <= mate_n <= 5:
                found[fen] = (mate_n, " ".join(pv))
                print(f"[{len(found)}/{N_WANTED}] batch={batch_id} mate={mate_n} fen={fen}", file=sys.stderr)
            if len(found) >= N_WANTED:
                break
        print(f"-- dopo batch {batch_id}: {len(found)} trovate, {len(cands)} candidate in questo batch", file=sys.stderr)

    with open("exp08_selfplay_mate_positions.epd", "w") as f:
        for fen, (mate_n, pv) in found.items():
            f.write(f"{fen} ;mate_rif={mate_n};pv_rif={pv}\n")
    print(f"TOTALE: {len(found)} posizioni", file=sys.stderr)


if __name__ == "__main__":
    main()
