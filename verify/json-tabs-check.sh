#!/bin/bash
set -euo pipefail

# Sampled transitions through Hands with synthetic snapshots, model replies and act results.
# Only the matching in-flight result and a new safe focus can release the next Tab.
if [[ ${1:-all} != all || $# -gt 1 ]]; then
    exit 2
fi
expected=8
filter=json_tabs_

check_summary() {
    if ! awk -v expected="test result: ok. $expected passed; 0 failed; 0 ignored; 0 measured;" '
        /^test result:/ {
            summaries++
            if (index($0, expected) == 1) matches++
        }
        END { exit !(summaries == 1 && matches == 1) }
    '; then
        echo "Expected exactly one Cargo test result with $expected passed" >&2
        exit 1
    fi
}

if [[ ${ROBIN_LINUX_RUNNER+x} ]]; then
    if [[ "$ROBIN_LINUX_RUNNER" != /* || ! -f "$ROBIN_LINUX_RUNNER" || ! -x "$ROBIN_LINUX_RUNNER" ]]; then
        echo 'ROBIN_LINUX_RUNNER must name an absolute executable file' >&2
        exit 2
    fi

    code=0
    cargo_output=$("$ROBIN_LINUX_RUNNER" verify/json-tabs-check.sh "${1:-all}" 2>&1) || code=$?
    printf '%s\n' "$cargo_output"
    if [[ "$code" -ne 0 ]]; then
        exit "$code"
    fi

    check_summary <<< "$cargo_output"
    exit 0
fi

if [[ ${CARGO_TARGET_DIR:-} != /* || ! -d "$CARGO_TARGET_DIR" ]]; then
    echo 'CARGO_TARGET_DIR must name an existing absolute directory' >&2
    exit 2
fi
target=$(cd -- "$CARGO_TARGET_DIR" && pwd -P)
if [[ "$target" == / ]]; then
    echo 'CARGO_TARGET_DIR must be a directory below the filesystem root' >&2
    exit 2
fi

cargo_home=${CARGO_HOME:-$HOME/.cargo}
rustup_home=${RUSTUP_HOME:-$HOME/.rustup}
slot_dir=${SLOT_DIR:-$HOME/.cache/slots}
if [[ "$cargo_home" != /* || "$rustup_home" != /* || "$slot_dir" != /* ]]; then
    echo 'CARGO_HOME, RUSTUP_HOME, and SLOT_DIR must be absolute paths' >&2
    exit 2
fi
tool_path="$HOME/.cargo/bin:$PATH:$HOME/.local/bin"
private_home=$(mktemp -d "$target/json-tabs-home.XXXXXXXX")
trap 'rm -rf -- "$private_home"' EXIT

code=0
env -i \
    PATH="$tool_path" \
    HOME="$private_home" CFFIXED_USER_HOME="$private_home" \
    ROBIN_SECURITY="$private_home/no-provider-store" ROBIN_SOCKET="$private_home/no-app.sock" \
    CARGO_HOME="$cargo_home" RUSTUP_HOME="$rustup_home" \
    CARGO_TARGET_DIR="$target" CARGO_INCREMENTAL=0 CARGO_NET_OFFLINE=true \
    CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 \
    SLOT_DIR="$slot_dir" SLOTS=2 SLOT_WAIT=43200 \
    slot rtk bypass cargo test --locked --offline -p robind --lib -- "$filter" \
    >"$private_home/cargo-test.log" 2>&1 || code=$?
cat "$private_home/cargo-test.log"
test "$code" -eq 0
check_summary <"$private_home/cargo-test.log"
