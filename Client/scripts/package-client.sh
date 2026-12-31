#!/bin/bash
set -euo pipefail

cd "$(dirname "$0")/.."
app="$PWD/.build/xcode/Build/Products/Release/Fastway.app"
test -d "$app" || { echo "Run Client/scripts/build-client.sh release first." >&2; exit 1; }
version="$(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist")"
output="$PWD/.build/dist"
name="Fastway-$version-macos-arm64.zip"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT

ditto -c -k --norsrc --keepParent "$app" "$scratch/$name"
ditto -x -k "$scratch/$name" "$scratch/expanded"
codesign --verify --strict --deep "$scratch/expanded/Fastway.app"
test "$(lipo -archs "$scratch/expanded/Fastway.app/Contents/MacOS/Fastway")" = arm64
(cd "$scratch" && shasum -a 256 "$name" > "$name.sha256")

rm -rf "$output"
mkdir -p "$output"
mv "$scratch/$name" "$scratch/$name.sha256" "$output/"
printf '%s\n' "$output/$name"
