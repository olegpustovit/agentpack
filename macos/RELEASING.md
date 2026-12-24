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

The tag workflow uses the qualified Apple Silicon CLI archive and builds the native app with the Rust `app` profile and Sparkle. It preserves the signatures and SHA-256 pins of the archived host and its libraries. It signs Sparkle, the shared pxui library, the app executable and the bundle, then signs and notarizes the DMG and staples the ticket. Publishing waits for that job and the platform smoke jobs. A stable release also publishes a signed Sparkle appcast pointing to that exact DMG. The DMG, CLI archives, installers, and checksums ship in one release.

Sparkle's signing key is backed by the local Keychain account `space.microapps.agentpack`. The release job uses the matching GitHub secret. The public verification key is in [Info.plist](Info.plist).

## Build and verify locally

On an Apple Silicon Mac with Xcode, CMake, the pinned Rust toolchain, and Python 3.10 or later, put the qualified Apple Silicon Rust archive for one version in `dist/`. Run the disk image build with that version. Set `PYTHON` if the required interpreter is available under a different name. The script uses the pinned Sparkle download, or a verified local extraction supplied through `SPARKLE_DIR`.

```sh
version=VERSION
./scripts/build-macos-dmg.sh --unsigned "$version" dist .release-assets/macos
```

The script mounts the DMG, verifies ARM64 binaries, shared-library dependencies and signatures, and runs the bundled CLI's state and loopback gateway checks in an isolated home. For a window and first-install test, use a fresh macOS account and follow the [desktop smoke test](README.md).

Use the same archive for a local development bundle or install:

```sh
make app-bundle VERSION="$version"
make app-install VERSION="$version"
```

The bundle goes to `rustlibs/target/bundle/Agentpack.app`, or under the supplied `CARGO_TARGET_DIR`. The install defaults to `/Applications/Agentpack.app` and requires `FORCE=1` to replace an existing bundle. Set `MACOS_APP_INSTALL_DIR` to use a separate applications folder. Set `MACOS_ARCHIVES` if the archives are outside `dist/`.

For a local signed build, keep every Apple credential in one Agentpack Vault secret labelled `Apple` and reuse it for every app. Leave it off "Give to agents on every machine". Each value is one line; files are base64 (`base64 -i FILE | pbcopy`):

| Variable | Value |
| --- | --- |
| `APPLE_TEAM_ID` | Apple Developer Team ID |
| `ASC_KEY_ID`, `ASC_ISSUER_ID`, `ASC_KEY_P8` | App Store Connect API team key (Admin role) and base64 of its `.p8`: notarization, TestFlight upload and provisioning profiles |
| `APPLE_DEVELOPER_ID_P12`, `APPLE_DEVELOPER_ID_P12_PASSWORD` | Base64 `.p12` with the Developer ID Application certificate and key, and its password |
| `APPLE_DISTRIBUTION_P12`, `APPLE_DISTRIBUTION_P12_PASSWORD` | Optional: the same for Apple Distribution (App Store and TestFlight) |
| `APNS_KEY_ID`, `APNS_KEY_P8` | APNs auth key ID and base64 of its `.p8` |
| `SPARKLE_ED_PRIVATE_KEY` | Sparkle EdDSA private key export (`generate_keys --account space.microapps.agentpack -x FILE`) |

Use the owner's Apple Vault connection for a requested release or hotfix. Run the signing command directly when the release process has access. If Vault has not supplied the variables, prepare and verify the build and report the signing blocker without asking the owner to repeat approval or type a specific phrase.

Run the command for the requested rollout.

```sh
scripts/with-apple.sh make publish-release   # the whole release: every platform, the disk image, the appcast and the cask
scripts/with-apple.sh make dmg VERSION="$version"   # only the disk image
scripts/with-apple.sh make testflight VERSION="$version" BUILD=N
make apns-key   # on the Main gateway's machine
```

`scripts/with-apple.sh` imports the identities into a temporary keychain placed ahead of your own keychains, decodes the API key to a private temporary file, notarizes with the API key, and on exit restores your keychain search list and deletes both. The GitHub workflow keeps its `MACOS_*` repository secrets; a notarytool keychain profile (`MACOS_NOTARY_PROFILE`) still works when no API key is set.

Use `make dmg VERSION="$version" MACOS_DMG_MODE=--unsigned` to run the disk image checks without signing credentials.

For a signed SSH hotfix, run `scripts/with-apple.sh make app-hotfix VERSION="$version"`. Choose a three-part version above the installed build when Sparkle must see it as newer. Sparkle treats a hotfix and a published DMG with the same bundle version as equal, so a DMG that must replace the hotfix through Sparkle needs a higher patch version.

## Verify a Sparkle update in isolation

Use a fresh macOS account or an isolated test bundle identifier and keep both versions outside `/Applications`. Sign both with the same Developer ID identity, keep the same Sparkle public key in both bundles, notarize both images, and confirm `spctl -a -vv` accepts each mounted app.

Generate the test appcast with the pinned Sparkle tooling and the loopback download URL in the enclosure before signing the feed. Use the matching EdDSA key through Keychain or standard input. Set `SUFeedURL` only in the isolated account or test bundle's defaults domain, preserving its old value. Check that the update installs and relaunches the newer bundle, that its gateway reports the newer version, and that chat state, drafts, and queued actions survive. Restore the prior feed preference when the test ends.

Apple documents the [bundled LaunchAgent layout](https://developer.apple.com/documentation/servicemanagement/updating-helper-executables-from-earlier-versions-of-macos) and [disk image signing and notarization](https://developer.apple.com/documentation/xcode/packaging-mac-software-for-distribution).
