#!/bin/bash
cd "$(dirname "$0")"
rm -f exp08_sanity_log.txt
export LUNA_EXP08_INSTRUMENT=1
{
  echo "uci"
  echo "isready"
  echo "ucinewgame"
  echo "position fen 8/5K2/8/6k1/8/8/1RR5/8 w - - 0 1"
  echo "go depth 14 movetime 20000"
  sleep 10
  echo "quit"
} | ./target/release/luna.exe > /tmp/exp08_instr24_run.txt 2>&1
wc -l exp08_sanity_log.txt
