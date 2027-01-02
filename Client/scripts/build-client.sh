#!/bin/bash
set -euo pipefail
unset CDPATH

cd "$(dirname "$0")/.."
case "${1:-release}" in
    debug) configuration=Debug ;;
    release) configuration=Release ;;
    *) echo "Usage: $0 [debug|release]" >&2; exit 2 ;;
esac

version_options=()
if [[ -n "${FASTWAY_VERSION:-}" ]]; then
    [[ "$FASTWAY_VERSION" =~ ^[0-9]{8}-[1-9][0-9]*$ ]] || { echo "FASTWAY_VERSION must look like 20261231-1" >&2; exit 2; }
    version_options=("MARKETING_VERSION=$FASTWAY_VERSION" "CURRENT_PROJECT_VERSION=${FASTWAY_VERSION/-/.}")
fi

command -v xcodegen >/dev/null || { echo "xcodegen is required: brew install xcodegen" >&2; exit 1; }
./scripts/build-core.sh
xcodegen generate --quiet
app="$PWD/.build/xcode/Build/Products/$configuration/Fastway.app"
rm -rf "$app"
xcodebuild -project FastwayClient.xcodeproj -scheme Fastway -configuration "$configuration" \
    -destination 'generic/platform=macOS' -derivedDataPath .build/xcode ARCHS=arm64 \
    CODE_SIGN_IDENTITY="${SIGNING_IDENTITY:--}" ${version_options[@]+"${version_options[@]}"} -quiet build

extension="$app/Contents/PlugIns/FastwayControls.appex"
for item in "$app" "$extension"; do
    test "$(plutil -extract LSMinimumSystemVersion raw "$item/Contents/Info.plist")" = 26.0
done
for tool in "$app"/Contents/MacOS/{Fastway,FastwayRecovery,FastwayScript,fastway-core,fastway-tunnel} "$extension/Contents/MacOS/FastwayControls"; do
    test -x "$tool"
    test "$(lipo -archs "$tool")" = arm64
    vtool -show-build "$tool" | grep -Eq '^[[:space:]]*minos 26\.0$' || { echo "Unexpected target in $tool" >&2; exit 1; }
done
if [[ "$configuration" == Release || "${FASTWAY_BUNDLE_RULES:-0}" == 1 ]]; then
    for file in geoip.dat geosite.dat geoip-LICENSE domain-list-community-LICENSE NOTICE.txt; do
        test -s "$app/Contents/Resources/Rules/$file"
    done
fi
if [[ "$configuration" == Release ]]; then
    test -s "$app/Contents/Resources/ThirdParty.txt"
    status=0
    exposed="$(LC_ALL=C grep -rlaF -e "$HOME/" -e "${PWD%/Client}/" "$app")" || status=$?
    if [[ "$status" == 0 ]]; then
        printf 'error: these files contain local build paths:\n%s\n' "$exposed" >&2
        exit 1
    elif [[ "$status" != 1 ]]; then
        echo "error: the check for local build paths failed." >&2
        exit 1
    fi
fi
if [[ -n "${FASTWAY_VERSION:-}" ]]; then
    for bundle in "$app" "$app/Contents/PlugIns/FastwayControls.appex"; do
        test "$(plutil -extract CFBundleShortVersionString raw "$bundle/Contents/Info.plist")" = "$FASTWAY_VERSION"
    done
fi
codesign --verify --strict --deep "$app"
printf '%s\n' "$app"
