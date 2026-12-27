#!/bin/bash
set -euo pipefail

case "${1:-all}" in
    parser)
        expected=1
        filters=(hands::tests::json_ink_refuses_mixed_and_malformed_replies)
        ;;
    flow)
        expected=3
        filters=(
            hands::tests::json_ink_journey_renders_each_mark_and_relooks_before_completion
            hands::tests::json_ink_refuses_invalid_targets_and_respects_the_action_budget
            hands::tests::json_ink_requires_a_matching_picture_and_drops_stale_or_cancelled_replies
        )
        ;;
    all)
        expected=4
        filters=(hands::tests::json_ink_)
        ;;
    *)
        exit 2
        ;;
esac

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
private_home=$(mktemp -d "$target/json-ink-home.XXXXXXXX")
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
