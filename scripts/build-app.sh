#!/bin/bash
set -euo pipefail
unset CDPATH

cd "$(dirname "$0")/.."
configuration="${1:-release}"
case "$configuration" in
    debug) product=Debug ;;
    release) product=Release ;;
    *) echo "Usage: $0 [debug|release]" >&2; exit 2 ;;
esac
target="${FASTWAY_APP_PATH:-$PWD/dist/Fastway.app}"
[[ "$target" == *.app && ! -L "$target" ]] || { echo "Expected a .app destination" >&2; exit 2; }
./Client/scripts/build-client.sh "$configuration"
source_app="$PWD/Client/.build/xcode/Build/Products/$product/Fastway.app"
mkdir -p "$(dirname "$target")"
stage="$(mktemp -d "$(dirname "$target")/.fastway.XXXXXXXX")"
trap 'rm -rf "$stage"' EXIT
ditto "$source_app" "$stage/Fastway.app"
codesign --verify --strict --deep "$stage/Fastway.app"
if [[ -e "$target" ]]; then
    identifier="$(plutil -extract CFBundleIdentifier raw "$target/Contents/Info.plist")"
    [[ "$identifier" == com.aiomni.fastway || "$identifier" == com.aiomni.fastway.client ]] || exit 1
    mv "$target" "$stage/previous.app"
fi
if ! mv "$stage/Fastway.app" "$target"; then
    if [[ -d "$stage/previous.app" ]]; then mv "$stage/previous.app" "$target"; fi
    exit 1
fi
printf '%s\n' "$target"
