#!/bin/sh
set -eu

# linux-process-identity (sampled): Restart cleanup acts only on the group
# whose current leader matches the recorded Linux boot ID and start ticks.
cd "$(dirname "$0")/.."
umask 077
scratch=$(mktemp -d "${TMPDIR:-/tmp}/robin-linux-process.XXXXXXXX")
trap 'rm -rf "$scratch"' EXIT
status=0
case "$(uname -s)" in
    Darwin)
        : "${ROBIN_LINUX_RUNNER:?Set ROBIN_LINUX_RUNNER to the trusted Linux runner for this worktree}"
        "$ROBIN_LINUX_RUNNER" verify/linux-process-identity.sh >"$scratch/result" 2>&1 || status=$?
        ;;
    Linux)
        # Use a protected Linux isolate with a matching /proc and an init
        # that reaps the fake agent's orphaned child.
        : "${CARGO_TARGET_DIR:?Set CARGO_TARGET_DIR to an existing dedicated Linux test target}"
        case "$CARGO_TARGET_DIR" in
            /*) ;;
            *) echo "CARGO_TARGET_DIR must be absolute." >&2; exit 1 ;;
        esac
        if [ ! -d "$CARGO_TARGET_DIR" ]; then
            echo "CARGO_TARGET_DIR must be an existing directory." >&2
            exit 1
        fi
        mkdir "$scratch/tmp"
        env -i \
            HOME="$scratch" TMPDIR="$scratch/tmp" PATH="$HOME/.cargo/bin:$PATH" LC_ALL=C \
            CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" \
            CARGO_TARGET_DIR="$CARGO_TARGET_DIR" CARGO_INCREMENTAL=0 CARGO_NET_OFFLINE=true \
            CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 \
            cargo test --offline --locked -p robind --lib -- \
            agents::tests::linux_process_identity_ \
            agents::tests::a_process_group_that_may_be_someone_elses_is_left_alone \
            >"$scratch/result" 2>&1 || status=$?
        ;;
    *)
        echo "Process identity verification requires Linux." >&2
        exit 1
        ;;
esac
cat "$scratch/result"
[ "$status" -eq 0 ] || exit "$status"
if ! awk '/^test result: ok\. 3 passed; 0 failed; 0 ignored; 0 measured;/ {found++} END {exit (found != 1)}' "$scratch/result"; then
    echo "Expected three passing Linux tests, including the process group ownership test." >&2
    exit 1
fi
