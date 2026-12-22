#!/usr/bin/env bash
# Runs one release command with the Agentpack Vault secret "Apple" (macos/RELEASING.md):
#   scripts/with-apple.sh make dmg VERSION=1.2.3
# Name the secret in the release chat first ("use Apple for release") so its variables are set.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
(( $# )) || { echo "Usage: $0 COMMAND [ARG...]" >&2; exit 2; }
for name in APPLE_TEAM_ID ASC_KEY_ID ASC_ISSUER_ID ASC_KEY_P8 APPLE_DEVELOPER_ID_P12 APPLE_DEVELOPER_ID_P12_PASSWORD; do
    [[ -n ${!name:-} ]] || { echo "$name is not set: name the Vault secret \"Apple\" in this chat first." >&2; exit 1; }
done
[[ $APPLE_TEAM_ID =~ ^[A-Z0-9]{10}$ ]] || { echo 'APPLE_TEAM_ID must be the 10-character Team ID.' >&2; exit 1; }
export MACOS_NOTARY_TEAM_ID=$APPLE_TEAM_ID
export MACOS_SIGNING_CERTIFICATE=$APPLE_DEVELOPER_ID_P12 MACOS_SIGNING_PASSWORD=$APPLE_DEVELOPER_ID_P12_PASSWORD
if [[ -n ${APPLE_DISTRIBUTION_P12:-} ]]; then
    export MACOS_DISTRIBUTION_CERTIFICATE=$APPLE_DISTRIBUTION_P12 MACOS_DISTRIBUTION_PASSWORD=${APPLE_DISTRIBUTION_P12_PASSWORD:-}
fi
unset APPLE_DEVELOPER_ID_P12 APPLE_DEVELOPER_ID_P12_PASSWORD APPLE_DISTRIBUTION_P12 APPLE_DISTRIBUTION_P12_PASSWORD
# shellcheck source=setup-macos-signing.sh
source "$root/scripts/setup-macos-signing.sh"
# notarytool, xcodebuild and ios/asc.py read the App Store Connect key from this file; the signing cleanup removes it.
export ASC_KEY_PATH="$signing_private/AuthKey_$ASC_KEY_ID.p8"
(umask 077; printf '%s' "$ASC_KEY_P8" | base64 --decode > "$ASC_KEY_PATH")
unset ASC_KEY_P8
if [[ -n ${SPARKLE_ED_PRIVATE_KEY:-} ]]; then export MACOS_SPARKLE_PRIVATE_KEY=$SPARKLE_ED_PRIVATE_KEY; fi
unset SPARKLE_ED_PRIVATE_KEY
# Not exec: the EXIT trap must remove the temporary keychain and key files.
status=0
"$@" || status=$?
exit "$status"
