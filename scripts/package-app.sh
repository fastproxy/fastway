#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p dist .build
staging="$(mktemp -d "$PWD/.build/installer.XXXXXXXX")"
trap 'rm -rf "$staging"' EXIT
app="$staging/Fastway.app"
FASTWAY_APP_PATH="$app" ./scripts/build-app.sh release
plist="$app/Contents/Info.plist"
version="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$plist")"
build="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' "$plist")"
identifier="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$plist")"
arch="${FASTWAY_ARCH:-$(uname -m)}"
name="Fastway-$version-$build-$arch.pkg"
options=()
if [[ -n "${INSTALLER_IDENTITY:-}" ]]; then
    options=(--sign "$INSTALLER_IDENTITY")
fi
pkgbuild --component "$app" --install-location /Applications \
    --identifier "$identifier.pkg" --version "$version.$build" \
    ${options[@]+"${options[@]}"} "$staging/$name"
pkgutil --expand-full "$staging/$name" "$staging/check"
installed="$staging/check/Payload/Fastway.app"
codesign --verify --strict --deep "$installed"
diff -qr "$app" "$installed"
python3 -B scripts/verify-package.py "$installed" "$arch"
mv "$staging/$name" "dist/$name"
(cd dist && shasum -a 256 "$name" >"$name.sha256" && shasum -a 256 -c "$name.sha256")
if [[ -z "${INSTALLER_IDENTITY:-}" ]]; then
    echo "Local package only. No Installer identity or notarization." >&2
fi
printf '%s\n' "$PWD/dist/$name"
