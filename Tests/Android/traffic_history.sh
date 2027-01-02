#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/../.."
classes="$(mktemp -d)"
trap 'rm -rf "$classes"' EXIT
javac --release 17 -d "$classes" \
    Android/app/src/main/java/org/fastway/android/TrafficHistory.java \
    Tests/Android/TrafficHistoryTest.java
java -cp "$classes" org.fastway.android.TrafficHistoryTest
