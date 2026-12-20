# Release the macOS DMG

## Configure signing in GitHub

Set these repository Actions secrets before tagging a release. The macOS job imports the signing key and registers a `notarytool` profile in a temporary keychain.

| Secret | Value |
| --- | --- |
| `MACOS_SIGNING_CERTIFICATE` | Base64 of a `.p12` with the Developer ID Application certificate and private key |
| `MACOS_SIGNING_PASSWORD` | Password for the `.p12` export |
| `MACOS_SIGNING_IDENTITY` | Full Developer ID Application identity or its SHA-1 fingerprint from `security find-identity -v -p codesigning` |
| `MACOS_NOTARY_APPLE_ID` | Apple Account email for the Developer ID team |
| `MACOS_NOTARY_PASSWORD` | App-specific password for notarization |
| `MACOS_NOTARY_TEAM_ID` | Apple Developer Team ID |
| `MACOS_SPARKLE_PRIVATE_KEY` | Sparkle EdDSA private key export as base64 text |

The tag workflow uses the Apple Silicon CLI archive already built for that release. It preserves the gateway’s Developer ID signature and signs the app with hardened runtime, signs the DMG, submits the DMG to Apple, and staples and verifies the returned ticket. Publishing waits for that job and the existing platform smoke jobs. A stable release also publishes the signed Sparkle appcast pointing to that exact DMG. Pre-releases leave the stable update feed in place. The DMG, CLI archives, installers, and checksums are published in one release.

Sparkle's signing key is backed by the local Keychain account `space.microapps.agentpack`. The release job uses the matching GitHub secret. The public verification key is in [Info.plist](Info.plist).

## Build and verify locally

On a Mac with Xcode, put the qualified Apple Silicon Rust archive for one version in `dist/`. Build and smoke-test the disk image with its version.

```sh
version=VERSION
./scripts/build-macos-dmg.sh --unsigned "$version" dist .release-assets/macos
```

The script mounts the DMG, verifies the ARM64 binaries, and runs the bundled CLI's state self-check. For a first-install test, use a fresh macOS account and follow the [desktop smoke test](README.md).

For a local signed build, import the Developer ID Application identity and store Apple notarization credentials with `xcrun notarytool store-credentials agentpack`.

```sh
MACOS_SIGNING_IDENTITY='Developer ID Application: NAME (TEAMID)' \
MACOS_NOTARY_TEAM_ID=TEAMID \
MACOS_NOTARY_PROFILE=agentpack \
  ./scripts/build-macos-dmg.sh --release "$version" dist .release-assets/macos
```

Apple documents the [bundled LaunchAgent layout](https://developer.apple.com/documentation/servicemanagement/updating-helper-executables-from-earlier-versions-of-macos) and [disk image signing and notarization](https://developer.apple.com/documentation/xcode/packaging-mac-software-for-distribution).
