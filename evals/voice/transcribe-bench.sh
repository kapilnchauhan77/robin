#!/usr/bin/env bash
# Offline voice bench. usage: evals/voice/transcribe-bench.sh --transcribe-bench <clipdir> --locale en-IN
# Builds the tool, then runs it. Set TRANSCRIBE_BENCH_BIN to a path to keep the build there and skip it next time.
set -euo pipefail
cd "$(dirname "$0")"
BIN="${TRANSCRIBE_BENCH_BIN:-}"
if [ -z "$BIN" ]; then OUT=$(mktemp -d); trap 'rm -rf "$OUT"' EXIT; BIN="$OUT/transcribe-bench"; fi
[ -x "$BIN" ] || swiftc -O -parse-as-library -swift-version 6 -suppress-warnings -o "$BIN" bench.swift transcribe-bench.swift
"$BIN" "$@"
