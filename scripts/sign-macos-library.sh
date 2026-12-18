#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 1 || ( $1 != *.dylib && "/$1" != */ap ) || ! -f $1 ]]; then
    echo "usage: $0 LIBRARY.dylib|ap" >&2
    exit 2
fi
: "${MACOS_SIGNING_IDENTITY:?Developer ID Application identity required}"
: "${MACOS_NOTARY_TEAM_ID:?Developer ID team required}"
[[ $MACOS_NOTARY_TEAM_ID =~ ^[A-Z0-9]{10}$ ]]
signing=(--sign "$MACOS_SIGNING_IDENTITY" --timestamp --options runtime --force)
if [[ -n ${MACOS_SIGNING_KEYCHAIN:-} ]]; then
    signing+=(--keychain "$MACOS_SIGNING_KEYCHAIN")
fi
codesign "${signing[@]}" "$1"
requirement="=anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"$MACOS_NOTARY_TEAM_ID\""
codesign --verify --strict --all-architectures -R "$requirement" "$1"
