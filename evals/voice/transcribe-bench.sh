#!/usr/bin/env bash
# Offline voice bench. usage: evals/voice/transcribe-bench.sh --transcribe-bench <clipdir> --locale en-IN
# Builds the tool, then runs it. Set TRANSCRIBE_BENCH_BIN to a path to keep the build there and skip it next time.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
BIN="${TRANSCRIBE_BENCH_BIN:-}"
if [ -z "$BIN" ]; then
  OUT=$(mktemp -d)
  trap 'rm -rf "$OUT"' EXIT
  BIN="$OUT/transcribe-bench"
elif [[ "$BIN" != /* ]]; then
  BIN="$PWD/$BIN"
fi
[ -x "$BIN" ] || swiftc -O -parse-as-library -swift-version 6 -suppress-warnings -o "$BIN" "$here/bench.swift" "$here/transcribe-bench.swift"
"$BIN" "$@"
