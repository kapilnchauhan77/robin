#!/bin/bash
set -euo pipefail

: "${CARGO_TARGET_DIR:?Set CARGO_TARGET_DIR to the assigned external build directory}"
: "${ROBIN_HEAR_FLUID_CHECKOUT:?Set ROBIN_HEAR_FLUID_CHECKOUT to the pinned local FluidAudio checkout}"
: "${ROBIN_HEAR_FLUID_BUILD:?Set ROBIN_HEAR_FLUID_BUILD to the local debug Swift modules and objects}"
: "${ROBIN_HEAR_SDK:?Set ROBIN_HEAR_SDK to the SDK used to build the local Swift module}"
cd "$(dirname "$0")/.."

mkdir -p "$CARGO_TARGET_DIR/tmp" "$CARGO_TARGET_DIR/swift-module-cache"
build=$(mktemp -d "$CARGO_TARGET_DIR/tmp/robin-hear.XXXXXXXX")
trap 'rm -rf "$build"' EXIT
mkdir "$build/home"
export CLANG_MODULE_CACHE_PATH="$CARGO_TARGET_DIR/swift-module-cache"
export TMPDIR="$build"

src=native/macos/RobinHear/Sources/RobinHear
compiler=(
    /usr/bin/swiftc -parse-as-library -swift-version 6 -target arm64-apple-macosx14.0
    -sdk "$ROBIN_HEAR_SDK" -enable-upcoming-feature NonisolatedNonsendingByDefault
    -module-cache-path "$CLANG_MODULE_CACHE_PATH"
    -I "$ROBIN_HEAR_FLUID_BUILD"
    -I "$ROBIN_HEAR_FLUID_CHECKOUT/Sources/FastClusterWrapper/include"
    -I "$ROBIN_HEAR_FLUID_CHECKOUT/Sources/MachTaskSelfWrapper/include"
    "$ROBIN_HEAR_FLUID_BUILD/FluidAudio.o"
    "$ROBIN_HEAR_FLUID_BUILD/FastClusterWrapper.o"
    "$ROBIN_HEAR_FLUID_BUILD/MachTaskSelfWrapper.o"
    -lc++
    "$src/Session.swift"
)

"${compiler[@]}" "$src/RobinHear.swift" -o "$build/RobinHear"
"${compiler[@]}" verify/robin-hear/Stub.swift -o "$build/Stub"
python3 -I -B verify/robin-hear/stream.py "$build/Stub" "$build/RobinHear" "$build/home"

package=native/macos/RobinHear
HOME="$build/home" /usr/bin/swift package --package-path "$package" \
    --scratch-path "$build/swiftpm" --cache-path "$build/swiftpm-cache" \
    --config-path "$build/swiftpm-config" --security-path "$build/swiftpm-security" \
    dump-package > "$build/manifest.json"
python3 -I -B - "$build/manifest.json" "$package/Package.resolved" <<'PY'
import json
from pathlib import Path
import sys

manifest, lock = [json.loads(Path(path).read_text()) for path in sys.argv[1:]]
dependency, = manifest["dependencies"]
source, = dependency["sourceControl"]
remote, = source["location"]["remote"]
pin, = lock["pins"]
revision = "e2097ea7cca9e1457c927d16e3aea97053f0e3b0"
url = "https://github.com/FluidInference/FluidAudio.git"
assert source["traits"] == [], "FluidAudio must have no enabled traits"
assert remote["urlString"] == url, "FluidAudio repository changed"
assert source["requirement"] == {"revision": [revision]}, "FluidAudio manifest revision changed"
assert pin == {
    "identity": "fluidaudio",
    "kind": "remoteSourceControl",
    "location": url,
    "state": {"revision": revision},
}, "FluidAudio lock pin does not match the manifest"
assert manifest["products"][0]["type"] == {"executable": None}, "RobinHear must build an executable"
PY
