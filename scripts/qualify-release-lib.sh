#!/usr/bin/env bash
set -euo pipefail

selection=$(python3 scripts/release-native.py select "$1")
library=$(awk -F= '$1 == "library" { print $2 }' <<< "$selection")
case "$library" in
    db) exec make db-qualification ;;
    harness_*) agent=${library#harness_} ;;
    *) echo "No qualification suite for $library" >&2; exit 2 ;;
esac

cargo_path=$(cd rustlibs && rustup which cargo)
export PATH="$(dirname "$cargo_path"):$PATH"
# The per-harness parity tests intentionally invoke Cargo offline.
(cd rustlibs && cargo fetch --locked)
tests=(TestNativePlansMatchGo)
if [[ $agent == omp ]]; then
    tests+=(TestNativeSteeringMetaRewriteMatchesGo TestNativeTypedSteeringParity)
fi
pattern=$(IFS='|'; echo "${tests[*]}")
report=$(mktemp)
trap 'rm -f "$report"' EXIT
go test -count=1 -json -run "^($pattern)$" "./internal/harness/$agent" | tee "$report"
for test in "${tests[@]}"; do
    jq -es --arg name "$test" 'any(.[]; .Test == $name and .Action == "pass")' "$report" >/dev/null
done
