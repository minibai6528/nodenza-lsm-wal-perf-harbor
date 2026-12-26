#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
WORKSPACE="${1:-/workspace}"

if [ ! -d "$WORKSPACE/src" ]; then
    echo "ERROR: workspace directory not found at $WORKSPACE" >&2
    exit 1
fi

cd "$WORKSPACE"
git apply --check "$SCRIPT_DIR/reference.patch"
git apply "$SCRIPT_DIR/reference.patch"
cargo fmt --check
cargo clippy --all-targets --offline -- -D warnings
cargo build --release --offline
echo "Reference solution applied and verified in $WORKSPACE"
