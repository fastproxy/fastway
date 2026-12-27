#!/bin/bash
set -euo pipefail

cd "$(dirname "$0")/.."
configuration="${1:-release}"
case "$configuration" in
    debug) cargo_options=() ;;
    release) cargo_options=(--release) ;;
    *) echo "Usage: $0 [debug|release]" >&2; exit 2 ;;
esac

(cd Core && cargo build --locked ${cargo_options[@]+"${cargo_options[@]}"})
(cd Tunnel && cargo build --locked ${cargo_options[@]+"${cargo_options[@]}"})
swift build --configuration "$configuration"
bin_path="$(swift build --configuration "$configuration" --show-bin-path)"
app_path="$PWD/dist/Fastway.app"
mkdir -p "$app_path/Contents/MacOS" "$app_path/Contents/Resources"
install -m 755 "$bin_path/Fastway" "$app_path/Contents/MacOS/Fastway"
install -m 755 "$bin_path/FastwayRecovery" "$app_path/Contents/MacOS/FastwayRecovery"
install -m 755 "Core/target/$configuration/fastway-core" "$app_path/Contents/MacOS/fastway-core"

install -m 755 "Tunnel/target/$configuration/fastway-tunnel" "$app_path/Contents/MacOS/fastway-tunnel"

iconset="$PWD/.build/Fastway.iconset"
swift scripts/make-app-icon.swift "$iconset"
iconutil -c icns "$iconset" -o "$app_path/Contents/Resources/Fastway.icns"
install -m 644 Resources/Info.plist "$app_path/Contents/Info.plist"
plutil -lint "$app_path/Contents/Info.plist"
codesign --force --sign "${SIGNING_IDENTITY:--}" "$app_path/Contents/MacOS/fastway-tunnel"
codesign --force --sign "${SIGNING_IDENTITY:--}" "$app_path/Contents/MacOS/fastway-core"
codesign --force --sign "${SIGNING_IDENTITY:--}" "$app_path/Contents/MacOS/FastwayRecovery"
codesign --force --sign "${SIGNING_IDENTITY:--}" "$app_path"
codesign --verify --strict --deep "$app_path"
printf '%s\n' "$app_path"
