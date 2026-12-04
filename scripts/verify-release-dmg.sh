#!/usr/bin/env bash
set -euo pipefail

if [[ $1 == true || ${AGENTPACK_STAGE_ONLY:-} == 1 ]]; then
    exit 0
fi

verify() {
    local path=$1 expected=$2 actual
    test -s "$path" || { echo "Missing macOS release asset: $path" >&2; exit 1; }
    actual=$(shasum -a 256 "$path")
    if [[ ${actual%% *} != "$expected" ]]; then
        echo "macOS release asset differs from the verified artifact: $path" >&2
        exit 1
    fi
}

# The macOS job emits these digests after checking the signatures and notarization ticket.
verify ".release-assets/macos/agentpack_${2}_darwin_universal.dmg" "${AGENTPACK_MACOS_DMG_SHA256:?Missing SHA-256 from the macOS DMG verification job}"
if [[ $3 =~ ^v[0-9]+[.][0-9]+[.][0-9]+$ ]]; then
    verify .release-assets/macos/appcast.xml "${AGENTPACK_MACOS_APPCAST_SHA256:?Missing SHA-256 from the Sparkle appcast verification job}"
fi
