#!/usr/bin/env bash
# Runs a CLI release command with the owner's Apple Vault connection.
#   scripts/with-apple.sh make publish-release RUST_RELEASE_OUTPUT=dist/1.2.3
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
(( $# )) || { echo "Usage: $0 COMMAND [ARG...]" >&2; exit 2; }
for name in APPLE_TEAM_ID ASC_KEY_ID ASC_ISSUER_ID ASC_KEY_P8 APPLE_DEVELOPER_ID_P12 APPLE_DEVELOPER_ID_P12_PASSWORD; do
    [[ -n ${!name:-} ]] || { echo "The Apple Vault connection did not supply $name to this release process." >&2; exit 1; }
done
[[ $APPLE_TEAM_ID =~ ^[A-Z0-9]{10}$ ]] || { echo 'APPLE_TEAM_ID must be the 10-character Team ID.' >&2; exit 1; }
export MACOS_NOTARY_TEAM_ID=$APPLE_TEAM_ID
export MACOS_SIGNING_CERTIFICATE=$APPLE_DEVELOPER_ID_P12 MACOS_SIGNING_PASSWORD=$APPLE_DEVELOPER_ID_P12_PASSWORD
unset APPLE_DEVELOPER_ID_P12 APPLE_DEVELOPER_ID_P12_PASSWORD
# shellcheck source=scripts/setup-macos-signing.sh
source "$root/scripts/setup-macos-signing.sh"
# notarytool reads the App Store Connect key from this file; the signing cleanup removes it.
export ASC_KEY_PATH="$signing_private/AuthKey_$ASC_KEY_ID.p8"
(umask 077; printf '%s' "$ASC_KEY_P8" | base64 --decode > "$ASC_KEY_PATH")
unset ASC_KEY_P8
# Not exec: the EXIT trap must remove the temporary keychain and key files.
status=0
"$@" || status=$?
exit "$status"
