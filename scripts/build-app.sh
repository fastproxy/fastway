#!/bin/bash
set -euo pipefail

cd "$(dirname "$0")/.."
configuration="${1:-release}"
case "$configuration" in
    debug) cargo_options=() ;;
    release) cargo_options=(--release) ;;
    *) echo "Usage: $0 [debug|release]" >&2; exit 2 ;;
esac

host="$(uname -m)"
arch="${FASTWAY_ARCH:-$host}"
case "$host/$arch" in
    arm64/arm64|arm64/x86_64|x86_64/x86_64) slices=("$arch") ;;
    arm64/universal) slices=(arm64 x86_64) ;;
    *) echo "Unsupported Fastway build architecture" >&2; exit 2 ;;
esac
app_path="${FASTWAY_APP_PATH:-$PWD/dist/Fastway.app}"
executables="$app_path/Contents/MacOS"
resources="$app_path/Contents/Resources"
mkdir -p "$executables" "$resources"

fastway_stage_binary() {
    local destination="$executables/${1##*/}"
    if [[ "$merge" == yes ]]; then
        xcrun lipo -create "$destination" "$1" -output "$destination.universal"
        chmod 755 "$destination.universal"
        mv "$destination.universal" "$destination"
    else
        install -m 755 "$1" "$destination"
    fi
}

merge=no
notices=()
for slice in "${slices[@]}"; do
    swift_options=(--configuration "$configuration")
    rust_options=(--locked ${cargo_options[@]+"${cargo_options[@]}"})
    core_dir="Core/target/$configuration"
    tunnel_dir="Tunnel/target/$configuration"
    target="$slice-apple-darwin"
    if [[ "$slice" == arm64 ]]; then target=aarch64-apple-darwin; fi
    if [[ "$host" != "$slice" ]]; then
        scratch="$PWD/.build/cargo-$slice"
        rust_options+=(--target "$target" --target-dir "$scratch")
        swift_options+=(--scratch-path .build/Intel --arch "$slice")
        core_dir="$scratch/$target/$configuration"
        tunnel_dir="$core_dir"
    else
        rust_options+=(--target-dir target)
    fi
    notices+=(--target "$target")
    (cd Core && cargo build "${rust_options[@]}")
    (cd Tunnel && cargo build "${rust_options[@]}")
    swift build "${swift_options[@]}"
    bin_path="$(swift build "${swift_options[@]}" --show-bin-path)"
    for program in Fastway FastwayRecovery FastwayScript; do
        fastway_stage_binary "$bin_path/$program"
    done
    fastway_stage_binary "$core_dir/fastway-core"
    fastway_stage_binary "$tunnel_dir/fastway-tunnel"
    merge=yes
done

install -m 644 LICENSE THIRD_PARTY.md "$resources/"
if [[ "$configuration" == release ]]; then
    python3 -B scripts/distribution-notices.py "${notices[@]}" --output "$resources/ThirdParty.txt"
fi
if [[ "$configuration" == release || "${FASTWAY_BUNDLE_RULES:-0}" == 1 ]]; then
    python3 -B scripts/bundle-rules.py "$resources/Rules"
fi

iconset="$PWD/.build/Fastway.iconset"
swift scripts/make-app-icon.swift "$iconset"
iconutil -c icns "$iconset" -o "$resources/Fastway.icns"
install -m 644 Resources/Info.plist "$app_path/Contents/Info.plist"
plutil -lint "$app_path/Contents/Info.plist"
for helper in fastway-tunnel fastway-core FastwayRecovery FastwayScript; do
    codesign --force --sign "${SIGNING_IDENTITY:--}" "$executables/$helper"
done
codesign --force --sign "${SIGNING_IDENTITY:--}" "$app_path"
codesign --verify --strict --deep "$app_path"
printf '%s\n' "$app_path"
