#!/usr/bin/env bash
# `scripts/test-swift.sh --panel-snapshot` refuses a bad argument before anything is compiled, with exit 2 and no file written.
set -uo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
fail=0
refused() {
  local out code
  out=$(cd "$tmp" && "$OLDPWD/scripts/test-swift.sh" "$@" 2>&1 >/dev/null); code=$?
  if [ "$code" != 2 ] || [ "${out#usage:}" = "$out" ]; then echo "FAILED: [$*] exit $code: $out"; fail=1; fi
}
refused --panel-snapshot
refused --panel-snapshot ""
refused --panel-snapshot "$tmp" extra
refused --panel-snapshot --bar
refused --panel-snapshot -x
if [ -n "$(ls -A "$tmp")" ]; then echo "FAILED: a refused run wrote files"; fail=1; fi
[ "$fail" = 0 ] && echo ok
exit "$fail"
