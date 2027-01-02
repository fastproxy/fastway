#!/bin/bash
# Run from the project root. Only temporary files and the mock model are changed.
set -euo pipefail
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
sed -e '/^import Security$/d' -e '/^import SystemConfiguration$/d' Sources/FastwayCore/SystemProxy.swift > "$scratch/SystemProxy.swift"
cp "$(dirname "$0")/mock_sc.swift" "$scratch/main.swift"
swiftc -swift-version 5 Sources/FastwayCore/FastwayError.swift Sources/FastwayCore/Profile.swift "$scratch/SystemProxy.swift" "$scratch/main.swift" -o "$scratch/test"
"$scratch/test"
