#!/bin/bash
set -euo pipefail
unset CDPATH
cd "$(dirname "$0")/.."
output="${FASTWAY_PACKAGE_DIR:-dist}"
mkdir -p "$output" .build
output="$(cd "$output" && pwd)"
staging="$(mktemp -d "$PWD/.build/installer.XXXXXXXX")"
trap 'rm -rf "$staging"' EXIT
app="$staging/Fastway.app"
FASTWAY_APP_PATH="$app" ./scripts/build-app.sh release
plist="$app/Contents/Info.plist"
version="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$plist")"
build="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' "$plist")"
identifier="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$plist")"
arch=arm64
name="Fastway-macos-$version-$arch.pkg"
options=()
if [[ -n "${INSTALLER_IDENTITY:-}" ]]; then
    options=(--sign "$INSTALLER_IDENTITY")
fi
pkgbuild --component "$app" --install-location /Applications \
    --identifier "$identifier.pkg" --version "$build" \
    ${options[@]+"${options[@]}"} "$staging/$name"
pkgutil --expand-full "$staging/$name" "$staging/check"
installed="$staging/check/Payload/Fastway.app"
codesign --verify --strict --deep "$installed"
diff -qr "$app" "$installed"
python3 -B scripts/verify-package.py "$installed"
mv "$staging/$name" "$output/$name"
(cd "$output" && shasum -a 256 "$name" >"$name.sha256" && shasum -a 256 -c "$name.sha256")
if [[ -z "${INSTALLER_IDENTITY:-}" ]]; then
    echo "Local package only. No Installer identity or notarization." >&2
fi
printf '%s\n' "$output/$name"
