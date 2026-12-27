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
swift) ;;
*) exit 2 ;;
esac

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
bundle="$tmp/Robin.app/Contents"
macos="$bundle/MacOS"
mkdir -p "$macos" "$tmp/home"
cp native/macos/Robin/Info.plist "$bundle/Info.plist"
/usr/libexec/PlistBuddy -c 'Set :CFBundleShortVersionString 9.8.7' \
    -c 'Add :RobinRevision string fixture-rev' "$bundle/Info.plist"

# Use the real entry point with stand-ins for everything after the headless dispatch.
sed -n '/^@main$/,/^}$/p' native/macos/Robin/Sources/App.swift > "$tmp/Entry.swift"
sources=("$tmp/Entry.swift" native/macos/Robin/Tests/HeadlessFixture.swift)
if [[ -f native/macos/Robin/Sources/Headless.swift ]]; then
    sources+=(native/macos/Robin/Sources/Headless.swift)
fi
SLOTS=2 SLOT_WAIT=43200 slot /usr/bin/swiftc -swift-version 6 -parse-as-library \
    "${sources[@]}" -o "$macos/Robin"

run() {
    local expected=$1
    shift
    local status=0
    env -i HOME="$tmp/home" PATH=/usr/bin:/bin "$macos/Robin" "$@" > "$tmp/out" 2> "$tmp/err" || status=$?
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
test -z "$(ls -A "$tmp/home")"
printf '%s\n' 'Headless Swift entry fixture passed.'
