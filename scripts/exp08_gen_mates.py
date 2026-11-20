#!/usr/bin/env python3
"""Esperimento 08, Passo 2: genera >=50 posizioni di matto forzato in
<=5 mosse, usando la build di RIFERIMENTO (non modificata, 3d49a5b)
come classificatore -- non una fonte esterna di puzzle, per evitare
errori di trascrizione da memoria. Posizionamento casuale legale via
python-chess (KQvK, KRvK, KQRvK), filtrato per "bianco al tratto,
nessuno dei due re sotto scacco incoerente", poi interrogata al
riferimento a profondita' fissa: tenute solo le posizioni con
`score mate N`, 1<=N<=5 (matto per il bianco).
"""
import chess
import random
import subprocess
import sys

REF = sys.argv[1]
N_WANTED = int(sys.argv[2]) if len(sys.argv) > 2 else 60
DEPTH = 12
random.seed(20261201)


def random_position(pieces):
    """pieces: list of (color, piece_type) for pieces besides the two kings."""
    while True:
        squares = random.sample(range(64), 2 + len(pieces))
        board = chess.Board.empty()
        board.set_piece_at(squares[0], chess.Piece(chess.KING, chess.WHITE))
        board.set_piece_at(squares[1], chess.Piece(chess.KING, chess.BLACK))
        for sq, (color, pt) in zip(squares[2:], pieces):
            board.set_piece_at(sq, chess.Piece(pt, color))
        board.turn = chess.WHITE
        board.ep_square = None
        board.castling_rights = 0
        if not board.is_valid():
            continue
        if board.is_check() or board.is_checkmate() or board.is_stalemate():
            continue
        return board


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
            bestmove = l.split()[1]
            break
    send("quit")
    p.wait()
    if last_mate_line is None:
        return None, None, None
    parts = last_mate_line.split()
    mate_idx = parts.index("mate")
    mate_n = int(parts[mate_idx + 1])
    pv_idx = parts.index("pv")
    pv = parts[pv_idx + 1:]
    return mate_n, pv, bestmove


def main():
    piece_sets = [
        [(chess.WHITE, chess.QUEEN)],
        [(chess.WHITE, chess.ROOK)],
        [(chess.WHITE, chess.QUEEN), (chess.WHITE, chess.ROOK)],
        [(chess.WHITE, chess.ROOK), (chess.WHITE, chess.ROOK)],
    ]
    found = []
    tries = 0
    while len(found) < N_WANTED and tries < 20000:
        tries += 1
        pieces = random.choice(piece_sets)
        board = random_position(pieces)
        fen = board.fen()
        mate_n, pv, bestmove = engine_mate(REF, fen, DEPTH)
        if mate_n is not None and 1 <= mate_n <= 5:
            found.append((fen, mate_n, " ".join(pv)))
            print(f"[{len(found)}/{N_WANTED}] tries={tries} mate={mate_n} fen={fen}", file=sys.stderr)
    with open("exp08_mate_positions.epd", "w") as f:
        for fen, mate_n, pv in found:
            f.write(f"{fen} ;mate_rif={mate_n};pv_rif={pv}\n")
    print(f"TOTALE: {len(found)} posizioni su {tries} tentativi", file=sys.stderr)


if __name__ == "__main__":
    main()
