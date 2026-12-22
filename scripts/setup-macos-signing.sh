# Sourced by the macOS release signing steps (and scripts/with-apple.sh for local releases).
: "${MACOS_SIGNING_CERTIFICATE:?Missing MACOS_SIGNING_CERTIFICATE secret}" "${MACOS_SIGNING_PASSWORD:?Missing MACOS_SIGNING_PASSWORD secret}"
signing_umask=$(umask)
umask 077
signing_private=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/agentpack-signing.XXXXXX")
export MACOS_SIGNING_KEYCHAIN="$signing_private/signing.keychain-db"
# The user's own keychains stay searchable during the run and the original list comes back on exit.
signing_search=()
while IFS= read -r line; do
  line=${line#"${line%%[![:space:]]*}"}; line=${line#\"}; line=${line%\"}
  if [[ -n $line ]]; then signing_search+=("$line"); fi
done < <(security list-keychains -d user)
signing_cleanup() {
  if (( ${#signing_search[@]} )); then security list-keychains -d user -s "${signing_search[@]}" 2>/dev/null || true; fi
  security delete-keychain "$MACOS_SIGNING_KEYCHAIN" 2>/dev/null || true
  rm -rf "$signing_private"
}
trap signing_cleanup EXIT
printf '%s' "$MACOS_SIGNING_CERTIFICATE" | base64 --decode > "$signing_private/signing.p12"
keychain_password=$(openssl rand -hex 32)
security create-keychain -p "$keychain_password" "$MACOS_SIGNING_KEYCHAIN"
security set-keychain-settings -l -u -t 2700 "$MACOS_SIGNING_KEYCHAIN"
security unlock-keychain -p "$keychain_password" "$MACOS_SIGNING_KEYCHAIN"
security import "$signing_private/signing.p12" -f pkcs12 -k "$MACOS_SIGNING_KEYCHAIN" -P "$MACOS_SIGNING_PASSWORD" -T /usr/bin/codesign
# Optional Apple Distribution identity for App Store builds; it chains to Apple's WWDR G3 intermediate.
if [[ -n ${MACOS_DISTRIBUTION_CERTIFICATE:-} ]]; then
  printf '%s' "$MACOS_DISTRIBUTION_CERTIFICATE" | base64 --decode > "$signing_private/distribution.p12"
  security import "$signing_private/distribution.p12" -f pkcs12 -k "$MACOS_SIGNING_KEYCHAIN" -P "${MACOS_DISTRIBUTION_PASSWORD:-}" -T /usr/bin/codesign
  curl --proto '=https' --tlsv1.2 --retry 3 --retry-all-errors --connect-timeout 10 -fsSLo \
      "$signing_private/AppleWWDRCAG3.cer" https://www.apple.com/certificateauthority/AppleWWDRCAG3.cer
  printf '%s  %s\n' dcf21878c77f4198e4b4614f03d696d89c66c66008d4244e1b99161aac91601f "$signing_private/AppleWWDRCAG3.cer" | shasum -a 256 -c -
  security import "$signing_private/AppleWWDRCAG3.cer" -k "$MACOS_SIGNING_KEYCHAIN" 2>/dev/null || true
fi
# The Developer ID Application certificate chains to Apple's G2 intermediate.
curl --proto '=https' --tlsv1.2 --retry 3 --retry-all-errors --connect-timeout 10 -fsSLo \
    "$signing_private/DeveloperIDG2CA.cer" https://www.apple.com/certificateauthority/DeveloperIDG2CA.cer
printf '%s  %s\n' f16cd3c54c7f83cea4bf1a3e6a0819c8aaa8e4a1528fd144715f350643d2df3a "$signing_private/DeveloperIDG2CA.cer" | shasum -a 256 -c -
if ! security find-certificate -a -Z "$MACOS_SIGNING_KEYCHAIN" | grep -F 'SHA-256 hash: F16CD3C54C7F83CEA4BF1A3E6A0819C8AAA8E4A1528FD144715F350643D2DF3A' >/dev/null; then
  security import "$signing_private/DeveloperIDG2CA.cer" -k "$MACOS_SIGNING_KEYCHAIN"
fi
security list-keychains -d user -s "$MACOS_SIGNING_KEYCHAIN" "${signing_search[@]}"
identities=$(security find-identity -v -p codesigning "$MACOS_SIGNING_KEYCHAIN")
grep -Eq '^[[:space:]]*[1-9][0-9]*\)' <<< "$identities"
if [[ -z ${MACOS_SIGNING_IDENTITY:-} ]]; then
  # The one Developer ID Application identity the imported .p12 holds, by SHA-1.
  MACOS_SIGNING_IDENTITY=$(sed -nE 's/^[[:space:]]*[0-9]+\) ([0-9A-F]{40}) "Developer ID Application: .*/\1/p' <<< "$identities")
  [[ $MACOS_SIGNING_IDENTITY =~ ^[0-9A-F]{40}$ ]] || { echo 'Expected one Developer ID Application identity in the signing certificate' >&2; return 1 2>/dev/null || exit 1; }
  export MACOS_SIGNING_IDENTITY
fi
security set-key-partition-list -S apple-tool:,apple: -s -k "$keychain_password" "$MACOS_SIGNING_KEYCHAIN"
unset MACOS_SIGNING_CERTIFICATE MACOS_SIGNING_PASSWORD MACOS_DISTRIBUTION_CERTIFICATE MACOS_DISTRIBUTION_PASSWORD keychain_password identities
umask "$signing_umask"
