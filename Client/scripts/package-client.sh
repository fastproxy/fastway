#!/bin/bash
set -euo pipefail

cd "$(dirname "$0")/.."
app="$PWD/.build/xcode/Build/Products/Release/Fastway.app"
test -d "$app" || { echo "Run Client/scripts/build-client.sh release first." >&2; exit 1; }
version="$(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist")"
minimum="$(plutil -extract LSMinimumSystemVersion raw "$app/Contents/Info.plist")"
output="$PWD/.build/dist"
name="Fastway-macos-$version-arm64.zip"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT

ditto -c -k --norsrc --keepParent "$app" "$scratch/$name"
ditto -x -k "$scratch/$name" "$scratch/expanded"
codesign --verify --strict --deep "$scratch/expanded/Fastway.app"
test "$(lipo -archs "$scratch/expanded/Fastway.app/Contents/MacOS/Fastway")" = arm64
(cd "$scratch" && shasum -a 256 "$name" > "$name.sha256")

cat > "$scratch/release.json" <<JSON
{
  "platform": "macos",
  "version": "$version",
  "minimumSystemVersion": "$minimum",
  "requirements": "Requires macOS $minimum or later on Apple silicon. This build is not notarized. After the first launch is blocked, allow Fastway in System Settings > Privacy & Security.",
  "assets": [
    { "file": "$name", "architecture": "arm64", "kind": "zip" }
  ]
}
JSON
plutil -convert json -o /dev/null "$scratch/release.json"

rm -rf "$output"
mkdir -p "$output"
mv "$scratch/$name" "$scratch/$name.sha256" "$scratch/release.json" "$output/"
printf '%s\n' "$output/$name"
