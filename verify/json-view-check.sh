#!/bin/bash
set -euo pipefail

# Sampled Hands transitions with fake model replies and screens.
# An active JSON job can emit one look, or one display card followed by a look.
# Malformed replies and unattempted delivery claims emit neither effect.
# Attempt, capture and task ids gate progress. A matching capture permits the
# next plan, and cancellation, expiration and action limits stop the loop.
case "${1:-all}" in
    parser)
        expected=1
        filters=(hands::tests::json_view_prompt_and_strict_parser)
        ;;
    flow)
        expected=5
        filters=(
            hands::tests::json_view_look_requests_one_fresh_capture_with_the_configured_picture_policy
            hands::tests::json_view_look_respects_front_app_and_snapshot_checks
            hands::tests::json_view_say_displays_once_and_continues_from_a_fresh_screen
            hands::tests::json_view_refusals_do_not_dispatch_and_retries_are_bounded
            hands::tests::json_view_drops_stale_cancelled_and_expired_work_and_counts_each_request
        )
        ;;
    all)
        expected=6
        filters=(hands::tests::json_view_)
        ;;
    *)
        exit 2
        ;;
esac

if [[ ${ROBIN_LINUX_RUNNER+x} ]]; then
    if [[ "$ROBIN_LINUX_RUNNER" != /* || ! -f "$ROBIN_LINUX_RUNNER" || ! -x "$ROBIN_LINUX_RUNNER" ]]; then
        echo 'ROBIN_LINUX_RUNNER must name an absolute executable file' >&2
        exit 2
    fi

    code=0
    cargo_output=$("$ROBIN_LINUX_RUNNER" verify/json-view-check.sh "${1:-all}" 2>&1) || code=$?
    printf '%s\n' "$cargo_output"
    if [[ "$code" -ne 0 ]]; then
        exit "$code"
    fi

    if ! awk -v expected="test result: ok. $expected passed; 0 failed; 0 ignored; 0 measured;" '
        /^test result:/ {
            summaries++
            if (index($0, expected) == 1) matches++
        }
        END { exit !(summaries == 1 && matches == 1) }
    ' <<< "$cargo_output"; then
        echo "Expected exactly one Cargo test result with $expected passed" >&2
        exit 1
    fi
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
private_home=$(mktemp -d "$target/json-view-home.XXXXXXXX")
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
    slot rtk bypass cargo test --locked --offline -p robind --lib -- "${filters[@]}" \
    >"$private_home/cargo-test.log" 2>&1 || code=$?
cat "$private_home/cargo-test.log"
test "$code" -eq 0
PATH="$tool_path" rtk bypass rg -q "^test result: ok\. $expected passed; 0 failed; 0 ignored; 0 measured;" "$private_home/cargo-test.log"
