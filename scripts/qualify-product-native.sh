#!/usr/bin/env bash
set -euo pipefail

if [[ $# < 4 || $# > 5 ]]; then
    echo "usage: $0 LIBRARY_TAG PRODUCT_BINARY SCRATCH_AGENTPACK_HOME REPORT_DIRECTORY [HARNESS_ABI_1_0_ASSETS]" >&2
    exit 2
fi

selection=$(python3 scripts/release-native.py select "$1")
library=$(awk -F= '$1 == "library" { print $2 }' <<< "$selection")
target=$(go env GOHOSTOS)/$(go env GOHOSTARCH)
product=$(cd "$(dirname "$2")" && pwd)/$(basename "$2")
home=$(cd "$3" && pwd)
installed=$(python3 scripts/release-native.py installed-pin "$home" "$target" "$1")
revision=$(git rev-parse HEAD)
if ! git diff --quiet HEAD; then
    echo "Product qualification requires a clean source checkout" >&2
    exit 1
fi
build_info=$(go version -m "$product")
if ! grep -Fxq $'	build	vcs.revision='"$revision" <<< "$build_info" ||
    ! grep -Fxq $'	build	vcs.modified=false' <<< "$build_info"; then
    echo "Product binary must be built from clean qualification revision $revision" >&2
    exit 1
fi

if [[ $library == harness_* ]]; then
    agent=${library#harness_}
    if [[ $# != 5 ]]; then
        echo "Harness qualification requires the published ABI 1.0 rollback assets" >&2
        exit 1
    fi
    fallback=$(python3 scripts/release-native.py independent-asset "$5" "$target" "lib/harness/$agent/v0.1.0")
    export "AGENTPACK_TEST_$(tr '[:lower:]' '[:upper:]' <<< "$agent")_LEGACY_LIBRARY=$fallback"
fi

reports=$4
mkdir -p "$reports"
export AGENTPACK_HOME="$home"
printf '%s
' "$build_info" > "$reports/product-build.txt"
snapshot_hashes() {
    shasum -a 256 "$product" "$home/libs.lock" "$installed"
}
snapshot_hashes | tee "$reports/product-and-pin.sha256"
if [[ $library == harness_* ]]; then
    shasum -a 256 "$fallback" "$5/release-manifest.json" | tee "$reports/legacy-pin.sha256"
fi
python3 scripts/release-native.py smoke-installed-pin "$home" "$target" "$1" | tee "$reports/installed-abi.txt"
AGENTPACK_TEST_INSTALLED_LIBRARY="$library" AGENTPACK_TEST_INSTALLED_LIBRARY_PATH="$installed" CGO_ENABLED=0 \
    go test -count=1 -json -run '^TestInstalledReleaseNativePin$' ./integration | tee "$reports/installed-discovery.jsonl"
jq -es 'any(.[]; .Test == "TestInstalledReleaseNativePin" and .Action == "pass")' "$reports/installed-discovery.jsonl" >/dev/null

if [[ $library == db ]]; then
    unset AGENTPACK_LIB_DB
    for impl in native go; do
        backend=$impl
        [[ $impl != native ]] || backend=
        trace=
        if [[ $target == linux/* ]]; then
            trace=files
        fi
        AGENTPACK_IMPL_DB="$backend" AGENTPACK_IMPL_DB_APPLY=rust AGENTPACK_IMPL_DB_CAPTURE=rust LD_DEBUG="$trace" \
            "$product" state-selfcheck > "$reports/product-db-$impl.txt" 2> "$reports/product-db-$impl.stderr"
        grep -Fxq ok "$reports/product-db-$impl.txt"
    done
    if [[ $target == linux/* ]]; then
        if ! grep 'calling init:' "$reports/product-db-native.stderr" | grep -F -- "$installed" >/dev/null ||
            grep 'calling init:' "$reports/product-db-go.stderr" | grep -F -- "$installed" >/dev/null; then
            echo "Product DB loader trace disagrees with native/Go selection" >&2
            exit 1
        fi
    fi
fi

./scripts/qualify-release-lib.sh "$1" "$reports" "$installed"
snapshot_hashes | diff -u "$reports/product-and-pin.sha256" -
