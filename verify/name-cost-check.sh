#!/bin/bash
set -euo pipefail

# Sample one public command-resolution test with a synthetic app index.
cd -- "$(dirname -- "$0")/.."
case "$#:${1:-}" in
    0:|1:all) ;;
    *) exit 2 ;;
esac

code=0
if [[ ${ROBIN_LINUX_RUNNER+x} ]]; then
    runner=$ROBIN_LINUX_RUNNER
    if [[ "$runner" != /* || ! -f "$runner" || ! -x "$runner" ]]; then
        echo 'ROBIN_LINUX_RUNNER must name an absolute executable file' >&2
        exit 2
    fi
    cargo_output=$("$runner" verify/name-cost-check.sh all 2>&1) || code=$?
else
    target=${CARGO_TARGET_DIR:?Set CARGO_TARGET_DIR to the dedicated test target}
    cargo_home=${CARGO_HOME:-$HOME/.cargo}
    rustup_home=${RUSTUP_HOME:-$HOME/.rustup}
    slot_dir=${SLOT_DIR:-$HOME/.cache/slots}
    for directory in "$target" "$cargo_home" "$rustup_home"; do
        if [[ "$directory" != /* || ! -d "$directory" || "$(cd -- "$directory" && pwd -P)" == / ]]; then
            echo 'Build directories must be existing absolute directories below the filesystem root' >&2
            exit 2
        fi
    done
    if [[ "$slot_dir" != /* ]]; then
        echo 'SLOT_DIR must be an absolute path' >&2
        exit 2
    fi

    tool_path="$HOME/.cargo/bin:$PATH:$HOME/.local/bin"
    umask 077
    private_home=$(mktemp -d "$target/name-cost-home.XXXXXXXX")
    trap 'rm -rf -- "$private_home"' EXIT
    cargo_output=$(env -i \
        PATH="$tool_path" LC_ALL=C \
        HOME="$private_home" CFFIXED_USER_HOME="$private_home" TMPDIR="$private_home" \
        ROBIN_SECURITY="$private_home/no-provider-store" ROBIN_SOCKET="$private_home/no-app.sock" \
        CARGO_HOME="$cargo_home" RUSTUP_HOME="$rustup_home" CARGO_TARGET_DIR="$target" \
        CARGO_INCREMENTAL=0 CARGO_NET_OFFLINE=true \
        CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 \
        SLOT_DIR="$slot_dir" SLOTS=2 SLOT_WAIT=43200 \
        slot rtk bypass cargo test --locked --offline --color never -p robind --lib -- \
        --exact grammar::tests::name_cost_preserves_fuzzy_winners_and_refusals 2>&1) || code=$?
fi

printf '%s\n' "$cargo_output"
if [[ "$code" -ne 0 ]]; then
    exit "$code"
fi
if ! awk '
    /^test result:/ {
        summaries++
        if ($0 ~ /^test result: ok[.] 1 passed; 0 failed; 0 ignored; 0 measured;/) matches++
    }
    END { exit !(summaries == 1 && matches == 1) }
' <<< "$cargo_output"; then
    echo 'Expected exactly one Cargo test summary with one passing test' >&2
    exit 1
fi
