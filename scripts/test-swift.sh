#!/usr/bin/env bash
# All unit tests of the Swift app. First the pure parts (native/macos/Robin/Tests/Tests.swift, compiled with every
# source but App.swift, the app's entry point), then scripts/test-app.sh. Starts no app.
set -euo pipefail
CALLER=$PWD
cd "$(dirname "$0")/.."
# --panel-snapshot <folder>: pictures of the real command bar in its states, written to that existing folder and nowhere else
# (native/macos/Robin/Tests/PanelSnapshot.swift). A bad argument ends here, before anything is compiled.
if [ "${1:-}" = --panel-snapshot ]; then
  if [ $# -ne 2 ] || [ -z "$2" ] || [ "${2#-}" != "$2" ]; then echo "usage: scripts/test-swift.sh --panel-snapshot <existing folder>" >&2; exit 2; fi
  case "$2" in /*) PANEL_DIR=$2 ;; *) PANEL_DIR=$CALLER/$2 ;; esac
fi
OUT=$(mktemp -d)
trap 'rm -rf "$OUT"' EXIT
SRC=()
for f in native/macos/Robin/Sources/*.swift; do [ "$(basename "$f")" = App.swift ] || SRC+=("$f"); done
SWIFT_FLAGS=()
if [ "${1:-}" = --planner ]; then SWIFT_FLAGS=(-module-cache-path "$OUT/modules"); fi
swiftc -Onone -parse-as-library -swift-version 6 -suppress-warnings "${SWIFT_FLAGS[@]}" -o "$OUT/tests" "${SRC[@]}" \
  native/macos/Robin/Tests/Tests.swift native/macos/Robin/Tests/SettingsFileTests.swift native/macos/Robin/Tests/SettingsTests.swift native/macos/Robin/Tests/TasksTests.swift native/macos/Robin/Tests/ProviderTests.swift \
  native/macos/Robin/Tests/ContractTests.swift native/macos/Robin/Tests/DotTests.swift native/macos/Robin/Tests/HandsTests.swift \
  native/macos/Robin/Tests/ReadingTests.swift native/macos/Robin/Tests/SettleTests.swift native/macos/Robin/Tests/OpenerTests.swift native/macos/Robin/Tests/InkTests.swift native/macos/Robin/Tests/PauseTests.swift \
  native/macos/Robin/Tests/BarLogicTests.swift native/macos/Robin/Tests/BarTests.swift native/macos/Robin/Tests/BarPlaceTests.swift native/macos/Robin/Tests/StatusSetupTests.swift native/macos/Robin/Tests/PanelSnapshot.swift native/macos/Robin/Tests/PanelSnapshotTests.swift
# A home and a socket of their own: no test may reach the files or the robind of whoever runs this.
mkdir "$OUT/home"
unset ROBIN_ONLY
case "${1:-}" in
  --bar|--dot|--drag|--settle|--status|--tasks|--planner|--providers|--mark|--choice|--panelshots) export ROBIN_ONLY="${1#--}" ;;
  --panel-snapshot) export ROBIN_ONLY=panel-snapshot ROBIN_PANEL_SNAPSHOT_DIR="$PANEL_DIR" ;;
esac
if [ -n "${ROBIN_ONLY:-}" ] && [ -n "${ROBIN_KEEP_BIN:-}" ]; then
  cp "$OUT/tests" "$ROBIN_KEEP_BIN"
fi
HOME="$OUT/home" CFFIXED_USER_HOME="$OUT/home" ROBIN_SOCKET="$OUT/none.sock" ROBIN_SETTINGS="$OUT/home/settings.json" "$OUT/tests"
if [ -z "${ROBIN_ONLY:-}" ]; then scripts/test-app.sh; fi
