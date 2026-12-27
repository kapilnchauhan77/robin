#!/bin/bash
set -euo pipefail

target=${CARGO_TARGET_DIR:?set the assigned absolute Cargo target}
cargo_home=${CARGO_HOME:?set an isolated offline Cargo home}
rustup_home=${RUSTUP_HOME:?set an isolated offline rustup home}
slots=${SLOT_DIR:?set the isolated slot directory}
for dir in "$target" "$cargo_home" "$rustup_home" "$slots"; do
    case "$dir" in
        /*) ;;
        *) printf '%s\n' 'Build directories must be absolute.' >&2; exit 2 ;;
    esac
done
path="$HOME/.cargo/bin:$PATH"
run_home=$(mktemp -d "$target/intent-cost.XXXXXX")
trap 'rm -rf "$run_home"' EXIT

if ! env -i PATH="$path" LC_ALL=C HOME="$run_home" CFFIXED_USER_HOME="$run_home" TMPDIR="$run_home" \
    CARGO_HOME="$cargo_home" RUSTUP_HOME="$rustup_home" RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-stable}" \
    CARGO_TARGET_DIR="$target" CARGO_INCREMENTAL=0 CARGO_NET_OFFLINE=true \
    CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 \
    SLOTS=2 SLOT_WAIT=43200 SLOT_DIR="$slots" \
    slot rtk bypass cargo test -q --locked --offline --color never -p robind --lib intent_cost_ \
    >"$run_home/cargo.log" 2>&1; then
    cat "$run_home/cargo.log" >&2
    exit 1
fi
cat "$run_home/cargo.log"
awk '/^test result: ok[.] 4 passed; 0 failed; 0 ignored;/ { count++ } END { exit(count != 1) }' "$run_home/cargo.log"
