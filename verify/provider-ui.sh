#!/usr/bin/env bash
# Use the same test sources and temporary home as the full Swift suite.
set -euo pipefail
cd "$(dirname "$0")/.."
exec ./scripts/test-swift.sh --providers
