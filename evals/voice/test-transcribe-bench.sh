#!/usr/bin/env bash
# Tests of the offline voice bench (bench.swift). The recogniser is a fake. Starts no speech, no app, no network.
set -euo pipefail
cd "$(dirname "$0")"
OUT=$(mktemp -d)
trap 'rm -rf "$OUT"' EXIT
swiftc -Onone -parse-as-library -swift-version 6 -suppress-warnings -o "$OUT/cli" bench.swift transcribe-bench.swift
swiftc -Onone -parse-as-library -swift-version 6 -suppress-warnings -o "$OUT/tests" bench.swift bench-tests.swift
BENCH_CLI="$OUT/cli" "$OUT/tests"
