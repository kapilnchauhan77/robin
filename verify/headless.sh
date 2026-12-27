#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."

case "${1:-}" in
rust)
    export PATH="$HOME/.cargo/bin:$PATH"
    export CARGO_INCREMENTAL=0 CARGO_NET_OFFLINE=true CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0
    : "${CARGO_TARGET_DIR:?set the assigned build target}"
    exec env SLOTS=2 SLOT_WAIT=43200 slot rtk bypass cargo test --locked --offline -p robind --test headless
    ;;
swift|bench) ;;
*) exit 2 ;;
esac

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
bundle="$tmp/Robin.app/Contents"
macos="$bundle/MacOS"
mkdir -p "$macos" "$tmp/home" "$tmp/cache" "$tmp/tmp"
cp native/macos/Robin/Info.plist "$bundle/Info.plist"
/usr/libexec/PlistBuddy -c 'Set :CFBundleShortVersionString 9.8.7' \
    -c 'Add :RobinRevision string fixture-rev' "$bundle/Info.plist"

# Use the real entry point with stand-ins for everything after the headless dispatch.
sed -n '/^@main$/,/^}$/p' native/macos/Robin/Sources/App.swift > "$tmp/Entry.swift"
sources=("$tmp/Entry.swift" native/macos/Robin/Tests/HeadlessFixture.swift)
if [[ -f native/macos/Robin/Sources/Headless.swift ]]; then
    sources+=(native/macos/Robin/Sources/Headless.swift)
fi
if [[ "$1" == bench ]]; then
    sources+=(-D ROBIN_PACKAGED_VOICE_BENCH evals/voice/bench.swift)
fi
SLOTS=2 SLOT_WAIT=43200 slot rtk proxy /usr/bin/swiftc -swift-version 6 -parse-as-library \
    -whole-module-optimization -Onone -module-cache-path "$tmp/cache" \
    "${sources[@]}" -o "$macos/Robin"

run() {
    local expected=$1
    shift
    local status=0
    env -i HOME="$tmp/home" CFFIXED_USER_HOME="$tmp/home" TMPDIR="$tmp/tmp" PATH=/usr/bin:/bin \
        ROBIN_FIXTURE_NO_SPEECH="${ROBIN_FIXTURE_NO_SPEECH:-}" \
        "$macos/Robin" "$@" > "$tmp/out" 2> "$tmp/err" || status=$?
    if [[ "$status" != "$expected" ]]; then
        printf 'expected exit %s, got %s\n' "$expected" "$status" >&2
        return 1
    fi
}

run 0 --version
test "$(cat "$tmp/out")" = 'Robin 9.8.7 (fixture-rev)' || { echo 'version did not come from the bundle'; exit 1; }
test ! -s "$tmp/err"
/usr/libexec/PlistBuddy -c 'Delete :RobinRevision' "$bundle/Info.plist"
run 0 --version
test "$(cat "$tmp/out")" = 'Robin 9.8.7'
run 2 --list-models --version
test ! -s "$tmp/out"
run 2 --version=fixture-secret
test ! -s "$tmp/out"
! grep -q fixture-secret "$tmp/err"
run 1 --list-models
test ! -s "$tmp/out"
grep -q 'companion' "$tmp/err"

cat > "$macos/robind" <<'COMPANION'
#!/bin/sh
case "$#:$1:${2:-}" in
    1:--list-models:) printf '%s\n' 'fixture built-in model';;
    2:--list-models:ollama/fixture-model) printf '%s\n' 'fixture-model';;
    2:--list-models:gemini) printf '%s\n' 'Robin: provider credentials are missing.' >&2; exit 1;;
    *) exit 99;;
esac
COMPANION
chmod +x "$macos/robind"
run 0 --list-models
test "$(cat "$tmp/out")" = 'fixture built-in model'
run 0 --list-models ollama/fixture-model
test "$(cat "$tmp/out")" = 'fixture-model'
run 1 --list-models gemini
test ! -s "$tmp/out"
grep -q 'credentials are missing' "$tmp/err"
run 0 --no-daemon
test "$(cat "$tmp/out")" = $'fixture log startup\nfixture GUI startup'

if [[ "$1" == bench ]]; then
    clips="$tmp/clips"
    mkdir "$clips"
    printf '%s\n' 'fixture-private one' > "$clips/fixture-clip.txt"
    # Two silent samples, PCM, mono, 16 kHz, 16 bits.
    printf '%b' 'RIFF\x28\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00\x80\x3e\x00\x00\x00\x7d\x00\x00\x02\x00\x10\x00data\x04\x00\x00\x00\x00\x00\x00\x00' > "$clips/fixture-clip.wav"

    bench_refusal() {
        local reason=$1
        shift
        run 2 "$@"
        test ! -s "$tmp/out"
        grep -Fq -- "$reason" "$tmp/err"
        if grep -Fq -e "$tmp" -e fixture-clip -e fixture-private "$tmp/err"; then
            echo 'benchmark refusal exposed input'
            return 1
        fi
    }

    # Argument errors win even when the platform has no speech support.
    ROBIN_FIXTURE_NO_SPEECH=1 bench_refusal 'usage:' --transcribe-bench
    ROBIN_FIXTURE_NO_SPEECH=1 bench_refusal 'usage:' --transcribe-bench=fixture-private
    ROBIN_FIXTURE_NO_SPEECH=1 bench_refusal 'usage:' --version --transcribe-bench "$clips"
    ROBIN_FIXTURE_NO_SPEECH=1 bench_refusal 'usage:' --transcribe-bench "$clips" --live
    ROBIN_FIXTURE_NO_SPEECH=1 bench_refusal 'usage:' --transcribe-bench --locale en-US
    ROBIN_FIXTURE_NO_SPEECH=1 bench_refusal 'usage:' --transcribe-bench "$clips" --locale
    ROBIN_FIXTURE_NO_SPEECH=1 bench_refusal 'usage:' --transcribe-bench "$clips" --locale ''
    ROBIN_FIXTURE_NO_SPEECH=1 bench_refusal 'usage:' --transcribe-bench "$clips" --locale 'en-US/fixture-private'
    ROBIN_FIXTURE_NO_SPEECH=1 bench_refusal 'given twice' --transcribe-bench "$clips" --locale en-US --locale de-DE
    ROBIN_FIXTURE_NO_SPEECH=1 bench_refusal 'macOS 26' --transcribe-bench "$tmp/fixture-private"
    bench_refusal 'not installed' --transcribe-bench "$clips" --locale en-GB

    run 0 --transcribe-bench "$clips"
    test ! -s "$tmp/err"
    cp "$tmp/out" "$tmp/default.json"
    run 0 --transcribe-bench "$clips" --locale de-de
    test ! -s "$tmp/err"
    python3 -IB - "$tmp/default.json" "$tmp/out" <<'PY'
import json
import sys

for path, locale, deletions, wer in zip(sys.argv[1:], ("en-US", "de-DE"), (2, 0), (0.6667, 0.0)):
    with open(path) as stream:
        report = json.load(stream)
    timing = report["clips"][0]["ms"]
    assert type(timing) is int and timing >= 0
    counts = dict(words=3, errors=deletions, substitutions=0, insertions=0,
                  deletions=deletions, exact=int(deletions == 0))
    assert report == {
        "locale": locale,
        "clips": [dict(counts, id=1, ms=timing)],
        "summary": dict(counts, clips=1, wer=wer, median_ms=timing, p95_ms=timing),
    }, "benchmark emitted an unexpected report"
PY
else
    run 2 --transcribe-bench
    test ! -s "$tmp/out"
    grep -Fq 'packaged Robin build' "$tmp/err"
fi

test -z "$(ls -A "$tmp/home")"
printf '%s\n' 'Headless Swift entry fixture passed.'
