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

Both installers write only the executable to `$HOME/.local/bin` by default and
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

Source builds need the Go version in `go.mod` (currently 1.27.3), Python 3.11+, curl, Make, and a C compiler (Xcode command-line tools on macOS, GCC on Linux). The pinned SQLite extension is downloaded and checksum-verified; Rust is not needed for a normal build.

Then:

```sh
git clone https://github.com/olegpustovit/agentpack.git
cd agentpack
make ui-stage        # needs Bun 1.4.4; builds the gateway web UI
CGO_ENABLED=0 go install ./cmd/agentpack
```

Run `make ui-stage` before building: without it the gateway serves a placeholder page instead of the UI. `make build` and `make install` warn when the placeholder is still in place.

This installs `agentpack` under `GOBIN` (or the default Go bin directory); make sure that directory is on your `PATH`. The repo's `Makefile` also offers `make install`, which builds a stripped binary and copies it to `~/.local/bin` (override with `make install INSTALL_DIR=/usr/local/bin`).

On Windows, run the source build in Git Bash.

## Local release snapshot

Before pushing the first product tag, the independently tagged PM release selected by `scripts/release-pm-version` must provide `release-manifest.json` and all five PM library assets. Product tag builds fetch those files and verify every library against the manifest.

The product snapshot packages a pinned PM library from each of the five targets. On Linux, the cgo-free Go host uses the system GNU dynamic loader for native libraries and imports unversioned glibc symbols. Both Linux hosts passed the state smoke on glibc 2.17. The PM libraries separately target glibc 2.17, with the highest imported versions verified as 2.14 on amd64 and 2.17 on arm64.

To reuse an independent PM release, run these commands from the repository root with GitHub CLI, GoReleaser, Go, Python 3.12 or newer, and Bun available.

```sh
assets=.release-assets/pm-input
gh release download "lib/pm/v$(cat scripts/release-pm-version)" \
  --pattern 'libap_pm-*' --pattern release-manifest.json --dir "$assets"
make release-check
```

To check unpublished PM changes, run `scripts/build-release-lib.sh pm GOOS GOARCH OUTPUT` on each target using the toolchain pinned in `rustlibs/rust-toolchain.toml`. Use `linux amd64`, `linux arm64`, `darwin amd64`, `darwin arm64`, and `windows amd64`. Linux requires `cargo-zigbuild` and Zig for the glibc 2.17 build. Collect the five resulting files in one directory and run `python3 scripts/release-native.py pin OUTPUT` there by passing that directory as `OUTPUT`. Run `AGENTPACK_RELEASE_PM_ASSETS=OUTPUT make release-check` with the same directory.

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

To qualify a pinned host snapshot in GitHub Actions, dispatch the Release workflow in
UI-only mode on the intended source ref. Wait for the standalone browser and unit
checks and record the successful run ID, `ui_sha256`, and `maps_sha256` from its
summary. Dispatch the same workflow in `host-snapshot` mode with those three
values. It fetches the published PM pin and checks both UI digests before staging
the bundle. This qualification snapshot builds with `agentpack_external_ui`
and serves the pinned tree without rebuilding Vite. If the external bundle is
unavailable, browser routes return HTTP 503 while the gateway API stays active.
A product tag with no `scripts/release-ui-pin.json` keeps the embedded fallback.
To stage a host-only product release after qualifying the platform matrix, commit
that file with the same successful UI-only run and digests used by the snapshot.
All three fields are strings.

```json
{
  "run_id": "<UI-only workflow run ID>",
  "ui_sha256": "<UI tree SHA-256>",
  "maps_sha256": "<source-map tree SHA-256>"
}
```

The product tag fetches the pinned artifacts and builds the host with
`agentpack_external_ui`. The archive smoke checks the active pointer against
the pin. The publish job reuses the already-staged UI and map files and
verifies them against the same committed pin. Keep the upstream artifacts
available until staging completes.

To reproduce the pinned product build locally, download both artifacts from
that run and pass the same external-UI build tag used by the hosted workflow.
Run this after fetching the pinned PM assets above.

```sh
read -r run_id ui_sha256 maps_sha256 <<EOF
$(python3 scripts/release-native.py ui-release-pin scripts/release-ui-pin.json)
EOF
gh run download "$run_id" -n standalone-ui -D .release-assets/ui-input
gh run download "$run_id" -n standalone-ui-maps -D .release-assets/ui-maps
AGENTPACK_RELEASE_UI_ROOT=.release-assets/ui-input \
AGENTPACK_RELEASE_UI_MAPS=.release-assets/ui-maps \
AGENTPACK_RELEASE_UI_SHA256="$ui_sha256" \
AGENTPACK_RELEASE_UI_MAPS_SHA256="$maps_sha256" \
AGENTPACK_EXTERNAL_UI=1 GOFLAGS=-tags=agentpack_external_ui make release-check
```

The hosted snapshot uses an unsigned DMG by default. The repository owner can
dispatch `host-snapshot` on a trusted branch with `sign_snapshot` enabled to
download a notarized DMG from the run's `signed-macos-snapshot` artifact. The
owner also initiates any reruns. This dispatch skips GitHub release publication
and Sparkle appcast generation.

An authorized signer can also qualify an external-only snapshot using both
verified Darwin archives on a signing Mac. Run the following with the existing
Developer ID and Apple notarization configuration. Use the GoReleaser version
string from `dist/metadata.json`.

```sh
./scripts/build-macos-dmg.sh --signed-snapshot VERSION dist .release-assets/macos
```

This produces a separate notarized snapshot with the production feed removed.
The builder mounts the result read-only and compares the gateway's index and
entry assets with the sealed resource tree. The ordinary signed release keeps
the same hardened runtime, Team ID checks, notarization and Sparkle policy.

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
