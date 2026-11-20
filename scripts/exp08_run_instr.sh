#!/bin/bash
# Lanciato dalla RADICE del repo (il binario e il log usano percorsi
# relativi alla directory di lavoro, non alla posizione di questo script).
rm -f exp08_sanity_log.txt
export LUNA_EXP08_INSTRUMENT=1
MOVES="b1c3 d7d5 d2d4 g8f6 c1f4 c8f5 e2e3 e7e6 f1d3 f8b4 g1e2 f5d3 d1d3 c7c5 a2a3 c5c4 d3d1 b4a5 e1g1 e8g8 b2b3 d8c8 c3b5 c8c6 b3c4 d5c4 a3a4 a7a6 b5c3 b8d7 a1b1 f8e8 f2f3 a8d8 e3e4 e6e5 f4e3 e5d4 e2d4 c6c8 d4e2 h7h6 f1d1 e5c6 e3f2 d8d7 e3d4 f6h5 c1a3 e5c6 d4c3 c7d8 c3a5 d8a5 f5e3 c6e5 a3c3 a5c5 g1f1 e5c6 b1a1 h5f6 e2g3 b7b5 g3f5 c6e7 a4b5 e7f5 e3f5 a6b5 f5h6 g8h7 h6f5 b5b4 c3e3 c5e5 a1b1 e5h2 e3g5 f6h5"
{
  echo "uci"
  echo "isready"
  echo "ucinewgame"
  echo "position startpos moves $MOVES"
  echo "go depth 18 movetime 600000"
  sleep 15
  echo "ucinewgame"
  echo "position fen 8/5pk1/6p1/8/1P6/P4PKP/8/8 w - - 0 40"
  echo "go depth 18 movetime 600000"
  sleep 15
  echo "quit"
} | ./target/release/luna.exe > /tmp/exp08_instr_run.txt 2>&1
wc -l exp08_sanity_log.txt
