#!/usr/bin/env bash
# Builds Ontology Anything at the commit pinned in OA_COMMIT into ~/Library/Application Support/Robin/bin/oa.
# robin-history (docs/HISTORY.md) runs it for the notes. Safe to run again: an up-to-date binary is left alone.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
commit="$(tr -d '[:space:]' < "$here/OA_COMMIT")"
src="$HOME/Library/Caches/Robin/oa-src"
bin_dir="$HOME/Library/Application Support/Robin/bin"
stamp="$bin_dir/oa.commit"
if [ -x "$bin_dir/oa" ] && [ "$(cat "$stamp" 2>/dev/null)" = "$commit" ]; then
  echo "oa $commit already installed"
  exit 0
fi
command -v cargo >/dev/null || { echo "cargo not found (install Rust from rustup.rs)" >&2; exit 1; }
if [ ! -d "$src/.git" ]; then
  mkdir -p "$(dirname "$src")"
  git clone --quiet https://github.com/gogoymh/ontology-anything "$src"
fi
git -C "$src" fetch --quiet origin
git -C "$src" -c advice.detachedHead=false checkout --quiet "$commit"
# Builds outside the repo's own target folder only when CARGO_TARGET_DIR says so.
(cd "$src" && cargo build --release --locked --quiet)
target="${CARGO_TARGET_DIR:-$src/target}"
built="$(find "$target/release" -maxdepth 1 -type f -perm -u+x \( -name oa -o -name ontology-anything \) | head -1)"
[ -n "$built" ] || { echo "no oa binary in $target/release" >&2; exit 1; }
mkdir -p "$bin_dir"
chmod 700 "$bin_dir"
install -m 0755 "$built" "$bin_dir/oa.tmp"
mv "$bin_dir/oa.tmp" "$bin_dir/oa"
echo "$commit" > "$stamp"
"$bin_dir/oa" --version
