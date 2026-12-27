#!/usr/bin/env bash
# Run the choice-card destination tests (A14/B12) with the same sources and temporary home as the full Swift suite.
set -euo pipefail
cd "$(dirname "$0")/.."
exec ./scripts/test-swift.sh --choice
