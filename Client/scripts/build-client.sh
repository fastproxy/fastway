#!/bin/bash
set -euo pipefail

cd "$(dirname "$0")/.."
case "${1:-release}" in
    debug) configuration=Debug ;;
    release) configuration=Release ;;
    *) echo "Usage: $0 [debug|release]" >&2; exit 2 ;;
esac

command -v xcodegen >/dev/null || { echo "xcodegen is required: brew install xcodegen" >&2; exit 1; }
./scripts/build-core.sh
xcodegen generate --quiet
app="$PWD/.build/xcode/Build/Products/$configuration/Fastway.app"
rm -rf "$app"
xcodebuild -project FastwayClient.xcodeproj -scheme Fastway -configuration "$configuration" \
    -destination 'generic/platform=macOS' -derivedDataPath .build/xcode \
    CODE_SIGN_IDENTITY="${SIGNING_IDENTITY:--}" -quiet build

for binary in Fastway FastwayRecovery FastwayScript fastway-core fastway-tunnel; do
    test -x "$app/Contents/MacOS/$binary"
done
test -d "$app/Contents/PlugIns/FastwayControls.appex"
if [[ "$configuration" == release || "${FASTWAY_BUNDLE_RULES:-0}" == 1 ]]; then
    for file in geoip.dat geosite.dat geoip-LICENSE domain-list-community-LICENSE NOTICE.txt; do
        test -s "$app/Contents/Resources/Rules/$file"
    done
fi
if [[ "$configuration" == release ]]; then
    test -s "$app/Contents/Resources/ThirdParty.txt"
    if exposed="$(LC_ALL=C grep -rlaF -e "$HOME/" -e "${PWD%/Client}/" "$app")"; then
        printf 'error: these files contain local build paths:\n%s\n' "$exposed" >&2
        exit 1
    fi
fi
codesign --verify --strict --deep "$app"
printf '%s\n' "$app"
