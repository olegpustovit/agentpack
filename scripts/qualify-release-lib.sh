#!/usr/bin/env bash
set -euo pipefail

if [[ $# < 1 || $# > 2 ]]; then
    echo "usage: $0 LIBRARY_TAG [REPORT_DIRECTORY]" >&2
    exit 2
fi
selection=$(python3 scripts/release-native.py select "$1")
library=$(awk -F= '$1 == "library" { print $2 }' <<< "$selection")
reports=${2:-.release-assets/qualification}
mkdir -p "$reports"
reports=$(cd "$reports" && pwd)
printf '%s
' "$selection" "revision=$(git rev-parse HEAD)" "target=$(go env GOHOSTOS)/$(go env GOHOSTARCH)" | tee "$reports/context.txt"

cargo_path=$(cd rustlibs && rustup which cargo)
export PATH="$(dirname "$cargo_path"):$PATH"
(cd rustlibs && cargo fetch --locked)
export CGO_ENABLED=0

require_tests() {
    local label=$1 package=$2 pattern test
    shift 2
    pattern=$(IFS='|'; echo "$*")
    go test -count=1 -json -run "^($pattern)$" "$package" | tee "$reports/$label.jsonl"
    for test in "$@"; do
        if ! jq -es --arg name "$test" 'any(.[]; .Test == $name and .Action == "pass")' "$reports/$label.jsonl" >/dev/null; then
            echo "Required parity case did not pass: $package/$test" >&2
            return 1
        fi
    done
}

case "$library" in
    pm)
        require_tests pm-abi ./internal/native TestPMCargoLibrary
        require_tests pm-cache ./internal/cache TestTreeDigestOfNormalizedPluginIsPinned
        ;;
    db)
        ./scripts/check-db-backends.sh "$reports"
        ;;
    secrets)
        (cd rustlibs && cargo build --locked -p ap_secrets --target-dir target)
        case $(go env GOHOSTOS) in
            linux) filename=libap_secrets.so ;;
            darwin) filename=libap_secrets.dylib ;;
            windows) filename=ap_secrets.dll ;;
        esac
        AGENTPACK_TEST_SECRETS_LIBRARY="$PWD/rustlibs/target/debug/$filename" require_tests secrets ./internal/native TestSecretCodecNativeInterop
        ;;
    harness_*)
        agent=${library#harness_}
        tests=(TestNativePlansMatchGo)
        if [[ $agent == omp ]]; then
            tests+=(TestNativeSteeringMetaRewriteMatchesGo TestNativeTypedSteeringParity)
        fi
        require_tests "$library" "./internal/harness/$agent" "${tests[@]}"
        ;;
esac
