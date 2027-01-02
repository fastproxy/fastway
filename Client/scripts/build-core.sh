#!/bin/bash
set -euo pipefail
unset CDPATH

cd "$(dirname "$0")/../.."
[[ "$(uname -m)" == arm64 && "${FASTWAY_ARCH:-arm64}" == arm64 ]] || {
    echo "Build Fastway on Apple silicon with FASTWAY_ARCH=arm64" >&2
    exit 2
}
export MACOSX_DEPLOYMENT_TARGET=26.0
export CARGO_TARGET_DIR="$PWD/Client/.build/engine"
separator=$'\x1f'
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=/build${separator}--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo${separator}--remap-path-prefix=$PWD=/fastway"
for crate in Core Tunnel; do
    (cd "$crate" && cargo build --locked --release)
done
