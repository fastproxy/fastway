#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
out="${1:?expected Gradle output directory}"
ndk="${ANDROID_NDK_HOME:-${ANDROID_HOME:?set ANDROID_HOME}/ndk/28.2.13676358}"
case "$(uname -s)" in
  Darwin) host=darwin-x86_64 ;;
  Linux) host=linux-x86_64 ;;
  *) echo 'Build on macOS or Linux' >&2; exit 1 ;;
esac
bin="$ndk/toolchains/llvm/prebuilt/$host/bin"
export CC_aarch64_linux_android="$bin/aarch64-linux-android33-clang"
export AR_aarch64_linux_android="$bin/llvm-ar"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CC_aarch64_linux_android"

mkdir -p "$out/jniLibs/arm64-v8a" "$out/assets"
out="$(cd "$out" && pwd)"
cp ../LICENSE "$out/assets/LICENSE"
(cd .. && python3 -B scripts/bundle-rules.py "$out/assets/rules")
python3 -B - "$out/assets/rules" <<'PYTHON'
import hashlib
from pathlib import Path
import sys
for asset in Path(sys.argv[1]).glob("*.dat"):
    asset.with_suffix(".dat.sha256").write_bytes(hashlib.sha256(asset.read_bytes()).digest())
PYTHON
python3 -B ../scripts/distribution-notices.py --android --target aarch64-linux-android \
    --output "$out/assets/THIRD-PARTY.txt"
# Rust includes source locations in panic messages even after symbol stripping.
# Encode flags separately so checkout and home paths may contain spaces.
sep=$'\x1f'
RUSTFLAGS="${RUSTFLAGS:-}"
flags="${CARGO_ENCODED_RUSTFLAGS:-${RUSTFLAGS// /$sep}}"
for prefix in "$HOME" "${CARGO_HOME:-$HOME/.cargo}" "$out" "$(cd .. && pwd -P)"; do
    flags="${flags:+$flags$sep}--remap-path-prefix=$prefix=/fastway"
done
export CARGO_ENCODED_RUSTFLAGS="$flags"
cd native
cargo build --locked --release --target aarch64-linux-android
cp "${CARGO_TARGET_DIR:-target}/aarch64-linux-android/release/libfastway_android.so" "$out/jniLibs/arm64-v8a/"
