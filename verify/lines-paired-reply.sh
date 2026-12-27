#!/bin/bash
set -euo pipefail

: "${CARGO_TARGET_DIR:?Set CARGO_TARGET_DIR to the assigned external Rust target directory}"

case "${1:-}" in
    paired_reply_*) filter=$1 ;;
    *) exit 2 ;;
esac

reply_home=$(mktemp -d "$CARGO_TARGET_DIR/robin-paired-reply.XXXXXX")
trap 'rm -rf -- "$reply_home"' EXIT

export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export SLOT_DIR="${SLOT_DIR:-$HOME/.cache/slots}"
export HOME="$reply_home" CFFIXED_USER_HOME="$reply_home" TMPDIR="$reply_home"
export ROBIN_SOCKET="$reply_home/none.sock" ROBIN_SECURITY="$reply_home/no-security"
export CARGO_INCREMENTAL=0 CARGO_NET_OFFLINE=true
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0
SLOTS=2 SLOT_WAIT=43200 slot rtk bypass cargo test --locked --offline -q -p robind --lib "$filter"
