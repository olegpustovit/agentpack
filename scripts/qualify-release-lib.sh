#!/usr/bin/env bash
set -euo pipefail

if [[ $# < 1 || $# > 3 ]]; then
    echo "usage: $0 LIBRARY_TAG [REPORT_DIRECTORY] [BUILT_LIBRARY]" >&2
    exit 2
fi
selection=$(python3 scripts/release-native.py select "$1")
library=$(awk -F= '$1 == "library" { print $2 }' <<< "$selection")
built_library=${3:-}
if [[ $library == pm || $library == codemode || -n $built_library ]]; then
    if [[ ! -f $built_library || ! -s $built_library ]]; then
        echo "$(tr '[:lower:]' '[:upper:]' <<< "$library") qualification requires the built release library: ${built_library:-missing path}" >&2
        exit 1
    fi
    built_library=$(cd "$(dirname "$built_library")" && pwd)/$(basename "$built_library")
fi
reports=${2:-.release-assets/qualification}
mkdir -p "$reports"
reports=$(cd "$reports" && pwd)
host_os=$(go env GOHOSTOS)
printf '%s
' "$selection" "revision=$(git rev-parse HEAD)" "target=$host_os/$(go env GOHOSTARCH)" | tee "$reports/context.txt"

if [[ $library == pm && $host_os != windows && ${AGENTPACK_TEST_PACKAGED_PM:-} == '' || -z $built_library ]]; then
    cargo_path=$(cd rustlibs && rustup which cargo)
    export PATH="$(dirname "$cargo_path"):$PATH"
    (cd rustlibs && cargo fetch --locked)
fi
export CGO_ENABLED=0

if [[ -n $built_library ]]; then
    if command -v sha256sum >/dev/null; then
        sha256sum "$built_library"
    else
        shasum -a 256 "$built_library"
    fi | tee "$reports/$library-artifact.sha256"
fi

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
        linked_tests=(TestMarketplaceLinkedAssetsParity TestMarketplaceRefusesLinksLeavingCatalog)
        if [[ $host_os == windows ]]; then
            built_library=$(cygpath -am "$built_library")
            linked_tests+=(TestMarketplaceWindowsRejectsReparse)
        fi
        if [[ $host_os != windows && ${AGENTPACK_TEST_PACKAGED_PM:-} == '' ]]; then
            require_tests pm-abi ./internal/native TestPMCargoLibrary
            AGENTPACK_LIB_PM="$built_library" require_tests pm-cache ./internal/cache TestTreeDigestOfNormalizedPluginIsPinned
        fi
        export AGENTPACK_LIB_PM="$built_library"
        if [[ ${AGENTPACK_TEST_PM_REQUIRE_CURRENT:-0} == 1 ]]; then
            AGENTPACK_TEST_PM_GIT=native require_tests pm-git ./internal/github TestNativeGitRefsAndCacheKeyParity
            if [[ $host_os != windows ]]; then
                AGENTPACK_TEST_PM_NORMALIZE_TREE=native require_tests pm-normalize ./internal/cache TestTreeDigestOfNormalizedPluginIsPinned
            fi
            AGENTPACK_TEST_PM_STAGE_SNAPSHOT=native require_tests pm-stage-snapshot ./internal/native TestNativeStageSnapshotParity
            require_tests pm-staged-manifest ./internal/staging TestNativeStagedManifestHardLinksAndSymlinks
            require_tests pm-seed ./internal/harness TestNativeCopyStageSeed
            require_tests pm-package-inventory ./internal/staging TestNativePackageInventory
        fi
        if [[ $host_os == windows ]]; then
            AGENTPACK_TEST_PM_LINKED_MARKETPLACE=native require_tests pm-windows-abi ./internal/native TestPMWindowsLinkedMarketplaceABI
        fi
        AGENTPACK_TEST_PM_LINKED_MARKETPLACE=native require_tests pm-linked-marketplace-native ./internal/cache "${linked_tests[@]}"
        if [[ $host_os != windows ]]; then
            require_tests pm-overlay-native ./internal/staging TestPackOverlayParity
            require_tests pm-lock-pins-native ./internal/cache TestNativeLockPinsParity
            require_tests pm-prepare-tree-native ./internal/cache TestPrepareCacheTreeParity
            require_tests pm-normalize-json-native ./internal/cache TestNormalizePluginManifestParity
            require_tests pm-prepare-project-native ./internal/cache TestNormalizeProjectManifestParity
            require_tests pm-marketplace-native ./internal/cache TestMarketplaceMergesProvidersInDeterministicPriority
            AGENTPACK_TEST_PM_PROJECT_LOCK=native require_tests pm-project-lock-native ./internal/lockfile TestNativeProjectLockParity
            AGENTPACK_TEST_PM_PROJECT_MANIFEST=native require_tests pm-project-manifest-native ./internal/manifest TestNativeProjectManifestParity
        fi
        ;;
    db)
        ./scripts/check-db-backends.sh "$reports" "$built_library"
        ;;
    codemode)
        if [[ $host_os == windows ]]; then
            built_library=$(cygpath -am "$built_library")
        fi
        python3 -B rustlibs/codemode/bench/release.py broker "$built_library" "$reports/codemode.log"
        ;;
    secrets)
        if [[ -z $built_library ]]; then
            (cd rustlibs && cargo build --locked -p ap_secrets --target-dir target)
            case $(go env GOHOSTOS) in
                linux) filename=libap_secrets.so ;;
                darwin) filename=libap_secrets.dylib ;;
                windows) filename=ap_secrets.dll ;;
            esac
            built_library="$PWD/rustlibs/target/debug/$filename"
            AGENTPACK_TEST_SECRETS_REQUIRE_CURRENT=1
        fi
        if [[ ${AGENTPACK_TEST_SECRETS_REQUIRE_CURRENT:-} == 1 ]]; then
            export AGENTPACK_TEST_SECRETS_REQUIRE_OP6=1 AGENTPACK_TEST_SECRETS_REQUIRE_OP7=1 AGENTPACK_TEST_SECRETS_REQUIRE_OP8=1
            export AGENTPACK_TEST_SECRETS_REQUIRE_OP9=1 AGENTPACK_TEST_SECRETS_REQUIRE_OP10=1 AGENTPACK_TEST_SECRETS_REQUIRE_OP11=1 AGENTPACK_TEST_SECRETS_REQUIRE_OP12=1
            export AGENTPACK_TEST_SECRETS_REQUIRE_OP13=1 AGENTPACK_TEST_SECRETS_REQUIRE_OP14=1 AGENTPACK_TEST_SECRETS_REQUIRE_OP15=1
        fi
        AGENTPACK_TEST_SECRETS_LIBRARY="$built_library" require_tests secrets ./internal/native TestSecretCodecNativeInterop TestCredentialRulePin
        ;;
    harness_*)
        agent=${library#harness_}
        tests=(TestNativePlansMatchGo)
        if [[ $agent == omp ]]; then
            tests+=(TestRewriteClientLine TestNativeTypedSteering)
        fi
        if [[ -n $built_library ]]; then
            export "AGENTPACK_TEST_$(tr '[:lower:]' '[:upper:]' <<< "$agent")_LIBRARY=$built_library"
        fi
        require_tests "$library" "./internal/harness/$agent" "${tests[@]}"
        ;;
esac
