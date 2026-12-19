#!/usr/bin/env bash
# Feeds a wav through an isolated Robin.app + robind pair (never touches the mic or the running copy).
# usage: scripts/run-file-test.sh <wav> <seconds> <outdir>   -> <outdir>/audit.jsonl, app.log
set -euo pipefail
cd "$(dirname "$0")/.."
WAV=$1; SECS=$2; OUT=$3
mkdir -p "$OUT"; rm -f "$OUT"/robind.sock "$OUT"/audit.jsonl "$OUT"/robind.lock
target/release/robind --socket "$OUT/robind.sock" --audit "$OUT/audit.jsonl" 2>"$OUT/robind.log" &
DPID=$!
sleep 1
ROBIN_TRACE=1 ROBIN_SOCKET="$OUT/robind.sock" build/Robin.app/Contents/MacOS/Robin --no-daemon --audio-file "$WAV" --exit-after "$SECS" 2>"$OUT/app.log" || true
sleep 1; kill $DPID 2>/dev/null || true; wait $DPID 2>/dev/null || true
python3 scripts/exit-test-report.py "$OUT/audit.jsonl"
