# Installation

Install the native app on macOS or use the standalone CLI on macOS, Linux and Windows.

## macOS desktop app

1. Download the universal macOS DMG from [GitHub Releases](https://github.com/olegpustovit/agentpack/releases). It supports Apple silicon and Intel Macs running macOS 13 or later.
2. Open the DMG, drag **Agentpack** to **Applications**, eject the image, and open the installed app.
3. Click **Start Gateway** if the app asks. If prompted, allow Agentpack to run in the background in System Settings. Claim the gateway with your email and a password, or sign in to your existing account.

The app bundles the same gateway and uses the same default state directory as the CLI. The gateway runs in your macOS user session and stays available after you quit the window. The desktop app checks for stable updates while it runs. You can also use **Agentpack → Check for Updates** to check immediately. Installing an update replaces the signed app and its bundled gateway together and relaunches the app. See [Gateway user services](../guides/gateway-services.md) for background service controls.

## Installer scripts

On macOS or Linux, download, checksum-verify, and install the latest binary with:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/olegpustovit/agentpack/releases/latest/download/agentpack-installer.sh | sh
```

On Windows PowerShell:

```powershell
irm https://github.com/olegpustovit/agentpack/releases/latest/download/agentpack-installer.ps1 | iex
```

Both installers write the executable, pinned libraries, and UI to `$HOME/.local/bin` by default and
accept `AGENTPACK_INSTALL_DIR` to choose another userspace destination. They do
not edit shell profiles or the user `PATH`. Downloads are verified against the
release's `checksums.txt` before installation.
The release command is `ap`. Use it in place of `agentpack` in examples if you installed from a release.

For a persistent gateway after installing the CLI, run `~/.local/bin/ap gateway install` on macOS or Linux. Open the URL printed for the initial claim. On Windows, use `& "$HOME/.local/bin/ap.exe" gateway install`. See [Gateway user services](../guides/gateway-services.md) for boot behavior and removal.

If this machine already runs an Agentpack gateway from that same install
directory, you can also update its existing `agentpack` executable and restart
the gateway after verification:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/olegpustovit/agentpack/releases/latest/download/agentpack-installer.sh | AGENTPACK_RESTART_SERVICE=1 sh
```

On Windows, opt into the restart like this:

```powershell
$env:AGENTPACK_RESTART_SERVICE = '1'
irm https://github.com/olegpustovit/agentpack/releases/latest/download/agentpack-installer.ps1 | iex
Remove-Item Env:AGENTPACK_RESTART_SERVICE
```

Use `AGENTPACK_INSTALL_DIR` when the service executable is outside
`$HOME/.local/bin`. The restart keeps the existing service
definition and environment. If you only installed a CLI and want the service
to switch to it, run `ap gateway start`; it updates the service definition and
restarts it automatically.

## Homebrew (macOS and Linux)

```sh
brew install --cask olegpustovit/tap/agentpack
```

That one line taps `olegpustovit/homebrew-tap` and installs the cask. The two-step form works too:

```sh
brew tap olegpustovit/tap
brew install --cask agentpack
```

Upgrade later with:

```sh
brew upgrade --cask agentpack
```

## Prebuilt binaries

Each release publishes the macOS universal DMG, CLI archives for macOS (arm64, x86_64), Linux (x86_64, arm64), and Windows (x86_64), and a SHA-256 `checksums.txt` file.

Pick a specific version from the [releases page](https://github.com/olegpustovit/agentpack/releases) if you don't want `latest`.

## From source

Use the Rust toolchain pinned in `rustlibs/rust-toolchain.toml` and Python 3.13 or newer.
Linux release builds also use Zig and `cargo-zigbuild` to target glibc 2.17.

```sh
git clone https://github.com/olegpustovit/agentpack.git
cd agentpack
make build
```

This builds the host in `bin/`. To install it with the published library pins and UI, stage the
release inputs below, then run `make install` with the same input paths. On Windows, run Make in Git Bash.

## Local release snapshot

The release workflow pins eleven independent libraries in `scripts/release-library-tags.txt`
and the standalone UI and source maps in `scripts/release-ui-pin.json`. Use GitHub CLI to
stage those assets locally, then build and test your native archive.

```sh
export RUST_LIBRARY_TAGS="$(cat scripts/release-library-tags.txt)"
python3 scripts/rust-release.py fetch-libraries .release-assets/libraries
read -r run_id ui_sha256 maps_sha256 <<EOF
$(python3 scripts/release-native.py ui-release-pin scripts/release-ui-pin.json)
EOF
gh run download "$run_id" -n standalone-ui -D .release-assets/ui-input
gh run download "$run_id" -n standalone-ui-maps -D .release-assets/ui-maps
python3 scripts/release-native.py ui-stage .release-assets/ui-input .release-assets/ui-maps "$ui_sha256" "$maps_sha256"
make release-check RUST_RELEASE_UI=.release-assets/ui-input RUST_RELEASE_LIBRARIES=.release-assets/libraries
```

To build the UI alone, run `make ui-bundle UI_BUNDLE_DIR=OUTPUT` or download the
`standalone-ui` artifact from a successful UI-only workflow run. Use a UI
bundle qualified for the installed host. Record the current hash from
`INSTALL_DIR/ui.current` before upgrading. With Python 3.12 or later, run
these commands from the Agentpack checkout with the verified artifact hash
and the previously recorded hash.

```sh
python3 scripts/release-native.py ui-install INSTALL_DIR OUTPUT NEW_UI_SHA256
python3 scripts/release-native.py ui-rollback INSTALL_DIR PRIOR_UI_SHA256
```

The updater verifies the complete tree, stores it under `ui/<hash>/` and
atomically replaces `ui.current`. Rollback re-verifies the retained prior
bundle and changes the same pointer. Restart the gateway after either command
to select the active hash. The running process continues to serve the bundle
it selected at startup.

The macOS DMG seals the UI under `Agentpack.app/Contents/Resources`. Use the
signed app update path for that installation. In-place changes would invalidate
the app's resource seal, so the standalone updater rejects destinations inside
an app bundle.

To qualify a hosted snapshot, dispatch the Release workflow in `rust-release` mode on the
intended branch. The workflow qualifies all five native archives, installers, library
pins, WAL exchange and gateway UI. Enable `sign_snapshot` to verify signatures on both
macOS archives.

Dispatch `host-snapshot` with the successful candidate run ID in `rust_candidate_run_id` and
`sign_snapshot` enabled to sign, notarize and smoke-test a universal DMG from those archives.
Download it from the `signed-macos-snapshot` artifact. Snapshot dispatches leave the production
Sparkle update feed untouched. See [macOS release signing](../../../macos/RELEASING.md).

## Optional native library upgrades

Use `ap lib upgrade LIBRARY VERSION` when that version has an independent
release. Library names are `pm`, `db`, `secrets`, `codemode`, and `harness_<agent>`, such as
`harness_codex`. Supply the version without the leading `v`. The command
checks the library's SHA-256 and ABI before pinning it in
`$AGENTPACK_HOME/libs.lock`. New processes use the pin. Upgrade each library
with the current host binary to preserve all pins in that file.

After `ap lib upgrade codemode VERSION`, restart the gateway to use the verified
native QuickJS-NG guest. Set `AGENTPACK_CODEMODE=off` before starting the gateway
to force wazero. An absent pin selects wazero automatically. Verification,
loading and guest initialization failures also select wazero and emit a
`gateway.code_cell` diagnostic for `load_native`.

## Independent native library releases

For the first independent release, use `lib/pm/v0.1.0`, `lib/db/v0.1.0`,
`lib/secrets/v0.1.0`, `lib/codemode/v0.1.0`, and `lib/harness/<agent>/v0.1.0` for each of `agy`,
`claude`, `codex`, `cursor`, `grok`, `omp`, and `opencode`. Each tag runs the
selected crate's tests on the five targets and its scoped Go qualification on
Linux. The Darwin jobs sign and verify each library before CI records its hash.

Each independent release contains a `release-manifest.json` and one `libap_<library>-<os>_<arch>` file per target with the platform's shared-library extension. The product archives continue to select the independently pinned PM release.

For unpublished builds, use the library name in `scripts/build-release-lib.sh LIBRARY GOOS GOARCH OUTPUT`. Collect the five files in `OUTPUT` and run `python3 scripts/release-native.py pin OUTPUT TAG` with the intended tag.

For hosted qualification before tagging, dispatch Release with
`mode=native-qualification` and the intended `native_tag`, such as
`lib/db/v0.1.1` or `lib/harness/opencode/v0.1.0`. The workflow builds the
selected library and requires Rust tests and ABI smoke on all five targets.
Linux amd64 and Intel macOS compare native and Go behavior using each job's
built library. Code Mode runs the broker fixtures on every target. PM also runs parity on Apple Silicon and linked marketplace
parity on Windows. Each target uploads its evidence independently. Download the unsigned
libraries from `native-*` and the Go reports from `qualification-evidence-*`.
The dispatch uses read-only repository access. Signing and release publication
require a native-library tag push.

Before tagging the product, verify that the PM release exists with its five target
assets and manifest. The product tag builds the five CLI archives and source-map
archive, runs the platform smoke and Windows suite, and builds the notarized
universal macOS DMG. Stable tags also need the signed Sparkle appcast. Confirm
that every gate passed and the release has both version-pinned installers and
`checksums.txt`. Repository Actions needs the Developer ID, Apple notarization,
Sparkle signing, and Homebrew tap credentials.

## Verify

```sh
agentpack --version
```

## Where agentpack keeps its state

All cached content, the metadata index, and per-project bookkeeping live under a single user-wide directory, **not** inside your repo. When `AGENTPACK_HOME` is unset, the default is:

- **Linux/macOS** — `$XDG_DATA_HOME/agentpack` if `XDG_DATA_HOME` is set, otherwise `$HOME/.local/share/agentpack`
- **Windows** — `%LOCALAPPDATA%\agentpack`

Override it by exporting the variable in your shell profile:

```sh
export AGENTPACK_HOME="$HOME/.local/share/agentpack"
```

A custom `AGENTPACK_HOME` is useful for a shared cache on a network mount, or for isolating a project's state. See [Environment Variables](../reference/env-vars.md) for the complete list.
