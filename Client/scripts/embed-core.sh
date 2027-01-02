#!/bin/bash
set -euo pipefail
unset CDPATH

repository="$(cd "$SRCROOT/.." && pwd)"
destination="$TARGET_BUILD_DIR/$EXECUTABLE_FOLDER_PATH"

embed() {
    local crate="$1" binary="$2"
    local product="$SRCROOT/.build/engine/release/$binary"
    if [ ! -x "$product" ]; then
        echo "error: $binary is missing. Run Client/scripts/build-core.sh first." >&2
        exit 1
    fi
    if [ -n "$(find "$repository/$crate/src" "$repository/Shared" "$repository/$crate/Cargo.lock" -newer "$product" -type f -print -quit)" ]; then
        echo "warning: $binary is older than its sources. Run Client/scripts/build-core.sh." >&2
    fi
    install -m 755 "$product" "$destination/$binary"
    codesign --force --options runtime --timestamp=none --sign "${EXPANDED_CODE_SIGN_IDENTITY:--}" "$destination/$binary"
}

embed Core fastway-core
embed Tunnel fastway-tunnel

resources="$TARGET_BUILD_DIR/$UNLOCALIZED_RESOURCES_FOLDER_PATH"
mkdir -p "$resources"
cd "$repository"
install -m 644 LICENSE THIRD_PARTY.md "$resources/"
if [[ "$CONFIGURATION" == Release ]]; then
    export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
    command -v cargo >/dev/null || { echo "error: cargo is required to list third-party notices. Install rustup first." >&2; exit 1; }
    python3 -B scripts/distribution-notices.py --target aarch64-apple-darwin --output "$resources/ThirdParty.txt"
fi
if [[ "$CONFIGURATION" == Release || "${FASTWAY_BUNDLE_RULES:-0}" == 1 ]]; then
    python3 -B scripts/bundle-rules.py "$resources/Rules"
fi
