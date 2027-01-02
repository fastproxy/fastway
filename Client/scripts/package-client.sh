#!/bin/bash
set -euo pipefail
unset CDPATH

cd "$(dirname "$0")/.."
app="$PWD/.build/xcode/Build/Products/Release/Fastway.app"
test -d "$app" || { echo "Run Client/scripts/build-client.sh release first." >&2; exit 1; }
version="$(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist")"
minimum="$(plutil -extract LSMinimumSystemVersion raw "$app/Contents/Info.plist")"
output="$PWD/.build/dist"
name="Fastway-macos-$version-arm64.dmg"
scratch="$(mktemp -d)"
volume="$scratch/volume"
cleanup() {
    if mount | grep -qF "$volume "; then hdiutil detach "$volume" -force -quiet || true; fi
    rm -rf "$scratch"
}
trap cleanup EXIT

mkdir "$scratch/contents" "$volume"
ditto --norsrc "$app" "$scratch/contents/Fastway.app"
ln -s /Applications "$scratch/contents/Applications"
size="$(( $(du -sm "$scratch/contents" | cut -f 1) + 32 ))"
for attempt in 1 2 3; do
    if hdiutil create -quiet -ov -volname Fastway -fs HFS+ -format UDRW -size "${size}m" \
        -srcfolder "$scratch/contents" "$scratch/draft.dmg"; then break; fi
    test "$attempt" -lt 3
    sleep 5
done
hdiutil attach -quiet -nobrowse -noautoopen -mountpoint "$volume" "$scratch/draft.dmg"
swift scripts/disk-image-window.swift "$volume" \
    "$PWD/Packages/FastwayKit/Sources/DesignSystem/Resources/Assets.xcassets/Colors"
rm -rf "$volume/.fseventsd" "$volume/.Trashes"
sync
hdiutil detach "$volume" -quiet || hdiutil detach "$volume" -force -quiet
hdiutil convert -quiet "$scratch/draft.dmg" -format ULFO -o "$scratch/$name"

hdiutil verify -quiet "$scratch/$name"
hdiutil attach -quiet -readonly -nobrowse -noautoopen -mountpoint "$volume" "$scratch/$name"
codesign --verify --strict --deep "$volume/Fastway.app"
test "$(lipo -archs "$volume/Fastway.app/Contents/MacOS/Fastway")" = arm64
test "$(plutil -extract CFBundleShortVersionString raw "$volume/Fastway.app/Contents/Info.plist")" = "$version"
test "$(readlink "$volume/Applications")" = /Applications
test -s "$volume/.DS_Store" -a -s "$volume/.background/background.tiff" -a -s "$volume/.VolumeIcon.icns"
hdiutil detach "$volume" -quiet || hdiutil detach "$volume" -force -quiet
(cd "$scratch" && shasum -a 256 "$name" > "$name.sha256")

cat > "$scratch/release.json" <<JSON
{
  "platform": "macos",
  "version": "$version",
  "minimumSystemVersion": "$minimum",
  "requirements": "Requires macOS $minimum or later on Apple silicon. To update, choose Quit Fastway from its menu bar icon first. Open the disk image and drag Fastway to Applications. This build is not notarized. After the first launch is blocked, allow Fastway in System Settings > Privacy & Security.",
  "assets": [
    { "file": "$name", "architecture": "arm64", "kind": "dmg" }
  ]
}
JSON
plutil -convert json -o /dev/null "$scratch/release.json"

rm -rf "$output"
mkdir -p "$output"
mv "$scratch/$name" "$scratch/$name.sha256" "$scratch/release.json" "$output/"
printf '%s\n' "$output/$name"
