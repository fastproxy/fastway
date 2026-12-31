#!/bin/bash
set -euo pipefail

cd "$(dirname "$0")/../.."
separator=$'\x1f'
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=/build${separator}--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo${separator}--remap-path-prefix=$PWD=/fastway"
for crate in Core Tunnel; do
    (cd "$crate" && env -u CARGO_TARGET_DIR cargo build --locked --release)
done
