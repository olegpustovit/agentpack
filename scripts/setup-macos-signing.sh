# Sourced by the macOS release signing steps.
: "${MACOS_SIGNING_CERTIFICATE:?Missing MACOS_SIGNING_CERTIFICATE secret}" "${MACOS_SIGNING_PASSWORD:?Missing MACOS_SIGNING_PASSWORD secret}" "${MACOS_SIGNING_IDENTITY:?Missing MACOS_SIGNING_IDENTITY secret}"
signing_umask=$(umask)
umask 077
signing_private=$(mktemp -d "$RUNNER_TEMP/agentpack-signing.XXXXXX")
export MACOS_SIGNING_KEYCHAIN="$signing_private/signing.keychain-db"
trap 'security delete-keychain "$MACOS_SIGNING_KEYCHAIN" 2>/dev/null || true; rm -rf "$signing_private"' EXIT
printf '%s' "$MACOS_SIGNING_CERTIFICATE" | base64 --decode > "$signing_private/signing.p12"
keychain_password=$(openssl rand -hex 32)
security create-keychain -p "$keychain_password" "$MACOS_SIGNING_KEYCHAIN"
security set-keychain-settings -l -u -t 2700 "$MACOS_SIGNING_KEYCHAIN"
security unlock-keychain -p "$keychain_password" "$MACOS_SIGNING_KEYCHAIN"
security import "$signing_private/signing.p12" -f pkcs12 -k "$MACOS_SIGNING_KEYCHAIN" -P "$MACOS_SIGNING_PASSWORD" -T /usr/bin/codesign
# The Developer ID Application certificate chains to Apple's G2 intermediate.
curl --proto '=https' --tlsv1.2 --retry 3 --retry-all-errors --connect-timeout 10 -fsSLo \
    "$signing_private/DeveloperIDG2CA.cer" https://www.apple.com/certificateauthority/DeveloperIDG2CA.cer
printf '%s  %s\n' f16cd3c54c7f83cea4bf1a3e6a0819c8aaa8e4a1528fd144715f350643d2df3a "$signing_private/DeveloperIDG2CA.cer" | shasum -a 256 -c -
if ! security find-certificate -a -Z "$MACOS_SIGNING_KEYCHAIN" | grep -F 'SHA-256 hash: F16CD3C54C7F83CEA4BF1A3E6A0819C8AAA8E4A1528FD144715F350643D2DF3A' >/dev/null; then
  security import "$signing_private/DeveloperIDG2CA.cer" -k "$MACOS_SIGNING_KEYCHAIN"
fi
security list-keychains -d user -s "$MACOS_SIGNING_KEYCHAIN"
identities=$(security find-identity -v -p codesigning "$MACOS_SIGNING_KEYCHAIN")
grep -Eq '^[[:space:]]*[1-9][0-9]*\)' <<< "$identities"
security set-key-partition-list -S apple-tool:,apple: -s -k "$keychain_password" "$MACOS_SIGNING_KEYCHAIN"
unset MACOS_SIGNING_CERTIFICATE MACOS_SIGNING_PASSWORD keychain_password identities
umask "$signing_umask"
