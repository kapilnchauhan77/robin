#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
: "${CARGO_TARGET_DIR:?Set CARGO_TARGET_DIR to the assigned external Swift output directory}"
export SLOTS=2 SLOT_WAIT=43200
slot rtk proxy bash -s <<'SH'
set -euo pipefail
src=native/macos/Robin
sil=$(mktemp "$CARGO_TARGET_DIR/review-dictation-tap.XXXXXX")
trap 'rm -f -- "$sil"' EXIT
rtk proxy /usr/bin/swiftc -frontend -emit-silgen -module-name ReviewTapCheck \
    -primary-file "$src/Sources/ReviewDictationRecorder.swift" \
    -sdk "$(rtk proxy xcrun --sdk macosx --show-sdk-path)" \
    -swift-version 6 -parse-as-library -suppress-warnings \
    -module-cache-path "$CARGO_TARGET_DIR/swift-cache" \
    "$src"/Sources/{BarLogic,Contracts,Util,Tongues,VoiceLanguage,Vocabulary,Daemon,Ears,SpeechRefinement,LegacySpeech,ReviewDictation,ReviewDictationLegacyRecorder,ReviewDictationPanel}.swift \
    "$src/Tests/ReviewDictationTests.swift" -o "$sil"

rtk proxy python3 -I - "$sil" <<'PY'
import re
import sys
from pathlib import Path

sil = Path(sys.argv[1]).read_text()
functions = {
    symbol: (name, isolation, signature, body)
    for name, isolation, symbol, signature, body in re.findall(
        r"^// ([^\n]+)\n// Isolation: ([^\n]+)\n"
        r"^sil [^\n]*?@(\S+) : ([^\n]+) \{\n(.*?)^\} // end sil function",
        sil,
        re.MULTILINE | re.DOTALL,
    )
}


def one(label, candidates):
    if len(candidates) != 1:
        sys.exit(f"FAIL: expected one {label} SIL function, found {len(candidates)}")
    return candidates[0]


def references(function):
    return [
        functions[symbol]
        for symbol in dict.fromkeys(re.findall(r"= function_ref @(\S+) :", function[3]))
        if symbol in functions
    ]


caller = one("startMic", [
    f for f in functions.values() if f[0] == "ReviewDictationRecorder.startMic(format:continuation:)"
])
if caller[1] != "global_actor. type: MainActor" or "#AVAudioNode.installTap!foreign" not in caller[3]:
    sys.exit("FAIL: startMic must install the tap on the main actor")

direct = references(caller)
tap = one("audio tap", [
    f for f in dict.fromkeys(direct + [f for helper in direct for f in references(helper)])
    if "@guaranteed AVAudioPCMBuffer, @guaranteed AVAudioTime" in f[2]
    and "#AVAudioConverter.convert!foreign" in f[3]
])
input_block = one("converter input block", [
    f for f in references(tap)
    if "UnsafeMutablePointer<AVAudioConverterInputStatus>" in f[2]
    and "@guaranteed AVAudioPCMBuffer" in f[2]
])

failed = False
for label, (_, isolation, _, body) in [("audio tap", tap), ("converter input block", input_block)]:
    if isolation != "nonisolated" or re.search(r"MainActor|_checkExpectedExecutor|hop_to_executor", body):
        print(f"FAIL: {label} must be nonisolated with no actor or executor check")
        failed = True
if failed:
    sys.exit(1)
print("PASS: both audio callbacks are nonisolated and startMic remains on the main actor")
PY
SH
