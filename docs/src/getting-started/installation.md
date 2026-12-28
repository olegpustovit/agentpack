# Installation

Install the standalone Agentpack CLI on macOS, Linux or Windows.

## Installer scripts

These commands install the standalone 0.16.0-dev.1 candidate. If your gateway service still runs `ap`, use a separate `AGENTPACK_INSTALL_DIR` until you move the service to Autocode. Keep the combined executable, its libraries and a backup of the gateway home for rollback.

On Apple Silicon Macs or Linux, download, checksum-verify, and install the standalone candidate with this command.

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/olegpustovit/agentpack/releases/download/v0.16.0-dev.1/agentpack-installer.sh | sh
```

On Windows PowerShell:

```powershell
irm https://github.com/olegpustovit/agentpack/releases/download/v0.16.0-dev.1/agentpack-installer.ps1 | iex
```

Both installers write the executable and pinned libraries to `$HOME/.local/bin` by default and
accept `AGENTPACK_INSTALL_DIR` to choose another userspace destination. They do
not edit shell profiles or the user `PATH`. Downloads are verified against the
release's `checksums.txt` before installation.
The canonical command is `agentpack`. `ap` is its short alias.

## Prebuilt binaries

Product releases ship CLI archives for Linux amd64, Linux arm64, macOS arm64, and Windows amd64. SHA-256 digests are in `checksums.txt`.

Pick a specific version from the [releases page](https://github.com/olegpustovit/agentpack/releases) for earlier versions.

## From source

Use the Rust toolchain pinned in `rustlibs/rust-toolchain.toml` and Python 3.13 or newer.
Linux release builds also use Zig and `cargo-zigbuild` to target glibc 2.17.

```sh
git clone https://github.com/olegpustovit/agentpack.git
cd agentpack
make release-check
make install
```

This verifies a local archive and installs both commands with their pinned libraries. On Windows, run Make in Git Bash.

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
