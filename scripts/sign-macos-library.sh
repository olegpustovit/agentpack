#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 1 || ( $1 != *.dylib && "/$1" != */agentpack ) || ! -f $1 ]]; then
    echo "usage: $0 LIBRARY.dylib|agentpack" >&2
    exit 2
fi
: "${MACOS_SIGNING_IDENTITY:?Developer ID Application identity required}"
: "${MACOS_NOTARY_TEAM_ID:?Developer ID team required}"
[[ $MACOS_NOTARY_TEAM_ID =~ ^[A-Z0-9]{10}$ ]]
signing=(--sign "$MACOS_SIGNING_IDENTITY" --timestamp --options runtime --force)
if [[ -n ${MACOS_SIGNING_KEYCHAIN:-} ]]; then
    signing+=(--keychain "$MACOS_SIGNING_KEYCHAIN")
fi
# Apple's timestamp server drops a request now and then.
sign() {
    local wait
    for wait in 5 15 45; do
        codesign "${signing[@]}" "$@" && return
        sleep "$wait"
    done
    codesign "${signing[@]}" "$@"
}
sign "$1"
requirement="=anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"$MACOS_NOTARY_TEAM_ID\""
codesign --verify --strict --all-architectures -R "$requirement" "$1"
