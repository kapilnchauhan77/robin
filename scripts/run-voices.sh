#!/usr/bin/env bash
# Runs every voice wav in <wavdir> (Daniel Samantha Karen Moira Rishi Tessa) through run-file-test.sh and prints
# the recognised final texts plus action timings. usage: scripts/run-voices.sh <wavdir> <outdir>
set -uo pipefail
cd "$(dirname "$0")/.."
for v in Daniel Samantha Karen Moira Rishi Tessa; do
  echo "== $v"
  scripts/run-file-test.sh "$1/$v.wav" 56 "$2/mv_$v" 2>&1 | grep -E "actions|speech end -> done"
  grep "trace u=[0-9]* final=true" "$2/mv_$v/app.log" | sed 's/.*text=//' | tr '\n' '|'; echo
done
