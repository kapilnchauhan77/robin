#!/bin/bash
set -euo pipefail

export PATH="$HOME/.cargo/bin:$PATH" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" CARGO_INCREMENTAL=0 CARGO_NET_OFFLINE=true
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0
export SLOTS=2 SLOT_WAIT=43200 SLOT_DIR="${SLOT_DIR:-$HOME/.cache/slots}"
exec slot rtk proxy bash -ec '
    run_home=$(mktemp -d "${CARGO_TARGET_DIR:?}/tab-focus-rust.XXXXXX")
    trap '\''rm -rf "$run_home"'\'' EXIT
    export HOME="$run_home" CFFIXED_USER_HOME="$run_home" ROBIN_SOCKET="$run_home/none.sock" ROBIN_SECURITY="$run_home/no-security"
    rtk bypass cargo test --locked --offline -p robind --lib -- tab_focus_ instant_keys_on_a_canvas a_phrase_for_one_app the_app_gets_every_new_message_as_the_contract_says
'
