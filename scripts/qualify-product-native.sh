#!/usr/bin/env bash
set -euo pipefail

hash=(shasum -a 256)
if command -v sha256sum >/dev/null; then
    hash=(sha256sum)
fi

require_harness_node() {
    if [[ $1 == harness_claude || $1 == harness_codex ]] && ! command -v node >/dev/null; then
        echo "${1#harness_} installed-pin qualification requires Node.js for the stdio parity fixtures." >&2
        exit 1
    fi
}

if [[ ${1:-} == --upgrade ]]; then
    if [[ $# != 4 ]]; then
        echo "usage: $0 --upgrade LIBRARY_TAG PRODUCT_BINARY REPORT_DIRECTORY" >&2
        exit 2
    fi
    selection=$(python3 scripts/release-native.py select "$2")
    read -r library version <<< "$(awk -F= '{print $2}' <<< "$selection" | paste -sd ' ' -)"
    if [[ -z $2 ]]; then
        echo 'Installed-pin qualification requires a published library tag.' >&2
        exit 2
    fi
    require_harness_node "$library"
    scratch=$(mktemp -d)
    trap 'rm -rf -- "$scratch"' EXIT
    home=$(python3 -c 'from pathlib import Path; import sys; print(Path(sys.argv[1]).resolve().as_posix())' "$scratch/home")
    mkdir -p "$home" "$4"
    "${hash[@]}" "$3" > "$4/product-before-upgrade.sha256"
    AGENTPACK_HOME="$home" "$3" lib upgrade "$library" "$version"
    "${hash[@]}" -c "$4/product-before-upgrade.sha256"
    set -- "$2" "$3" "$home" "$4"
    if [[ $library == harness_* ]]; then
        agent=${library#harness_}
        target=$(go env GOHOSTOS)_$(go env GOHOSTARCH)
        gh release download "lib/harness/$agent/v0.1.0" -R olegpustovit/agentpack \
            --pattern release-manifest.json --pattern "libap_$library-$target.*" --dir "$scratch/legacy"
        set -- "$@" "$scratch/legacy"
    fi
    unset GH_TOKEN
    "$0" "$@"
    exit
fi

if [[ $# < 4 || $# > 5 ]]; then
    echo "usage: $0 LIBRARY_TAG PRODUCT_BINARY SCRATCH_AGENTPACK_HOME REPORT_DIRECTORY [HARNESS_ABI_1_0_ASSETS]" >&2
    exit 2
fi

selection=$(python3 scripts/release-native.py select "$1")
library=$(awk -F= '$1 == "library" { print $2 }' <<< "$selection")
require_harness_node "$library"
target=$(go env GOHOSTOS)/$(go env GOHOSTARCH)
product=$(cd "$(dirname "$2")" && pwd)/$(basename "$2")
home=$(cd "$3" && pwd -P)
installed=$(python3 scripts/release-native.py installed-pin "$home" "$target" "$1")
revision=$(git rev-parse HEAD)
if ! git diff --quiet HEAD; then
    echo "Product qualification requires a clean source checkout" >&2
    exit 1
fi
build_info=$(go version -m "$product")
if ! printf '%s\n' "$build_info" | grep -Fx $'	build	vcs.revision='"$revision" >/dev/null ||
    ! printf '%s\n' "$build_info" | grep -Fx $'	build	vcs.modified=false' >/dev/null; then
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
    upper=$(tr '[:lower:]' '[:upper:]' <<< "$agent")
    export "AGENTPACK_TEST_${upper}_LEGACY_LIBRARY=$fallback"
fi

case "$library" in
    harness_claude) minors=(1 2); stdio=stdio ;;
    harness_codex) minors=(1 2 3 4); stdio=acp_stdio ;;
    harness_grok) minors=(1); stdio= ;;
    *) stdio= ;;
esac

reports=$4
mkdir -p "$reports"
export AGENTPACK_HOME="$home"
printf '%s
' "$build_info" > "$reports/product-build.txt"
snapshot_hashes() {
    "${hash[@]}" "$product" "$home/libs.lock" "$installed"
}
snapshot_hashes | tee "$reports/product-and-pin.sha256"
if [[ $library == harness_* ]]; then
    "${hash[@]}" "$fallback" "$5/release-manifest.json" | tee "$reports/legacy-pin.sha256"
fi
if [[ -n $stdio || $library == harness_grok ]]; then
    if [[ -n $stdio ]]; then
        node --version | tee "$reports/node-version.txt"
    fi
    bash scripts/prepare-harness-rollbacks.sh "$agent" "$reports"
    lanes=(release_facade legacy_facade go_rollback)
    for minor in "${minors[@]}"; do
        report="$reports/$agent-abi-1-$minor"
        "${hash[@]}" -c "$report/library.sha256"
        path=$(python3 -c 'from pathlib import Path; import sys; path, = Path(sys.argv[1]).glob("libap_harness_*-*"); print(path.resolve().as_posix())' "$report")
        export "AGENTPACK_TEST_${upper}_ABI_1_${minor}_LIBRARY=$path"
        lanes+=("abi_1_${minor}_facade")
    done
fi
python3 scripts/release-native.py smoke-installed-pin "$home" "$target" "$1" | tee "$reports/installed-abi.txt"
AGENTPACK_TEST_INSTALLED_LIBRARY="$library" AGENTPACK_TEST_INSTALLED_LIBRARY_PATH="$installed" \
    AGENTPACK_TEST_INSTALLED_LIBRARY_HOME="$home" CGO_ENABLED=0 \
    go test -count=1 -json -run '^TestInstalledReleaseNativePin$' ./integration | tee "$reports/installed-discovery.jsonl"
jq -es 'any(.[]; .Test == "TestInstalledReleaseNativePin" and .Action == "pass")' "$reports/installed-discovery.jsonl" >/dev/null

if [[ $library == pm ]]; then
    AGENTPACK_RELEASE_AP="$product" AGENTPACK_TEST_INSTALLED_PM_HOME="$home" CGO_ENABLED=0 \
        go test -count=1 -json -run '^TestInstalledReleasePMParity$' ./integration | tee "$reports/product-pm.jsonl"
    jq -es 'any(.[]; .Test == "TestInstalledReleasePMParity" and .Action == "pass")' "$reports/product-pm.jsonl" >/dev/null
    export AGENTPACK_TEST_PACKAGED_PM=1 AGENTPACK_TEST_PM_REQUIRE_CURRENT=1
fi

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

AGENTPACK_TEST_SECRETS_REQUIRE_CURRENT=1 ./scripts/qualify-release-lib.sh "$1" "$reports" "$installed"
required=()
if [[ -n $stdio ]]; then
    for lane in "${lanes[@]}"; do
        required+=("$lane/$stdio")
    done
elif [[ $library == harness_grok ]]; then
    required+=(release/code_mode)
    for lane in release published_abi_1_0 abi_1_1 forced_go; do
        required+=("$lane/plain")
    done
fi
for lane in ${required[@]+"${required[@]}"}; do
    test="TestNativePlansMatchGo/$lane"
    if ! jq -es --arg name "$test" 'any(.[]; .Test == $name and .Action == "pass")' "$reports/$library.jsonl" >/dev/null; then
        echo "Required parity case did not pass: $test" >&2
        exit 1
    fi
done
snapshot_hashes | diff -u "$reports/product-and-pin.sha256" -
