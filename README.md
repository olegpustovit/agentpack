# Agentpack

Agentpack is a package manager for coding agents. Add a skill, plugin, or MCP server to a project and commit the lockfile. A teammate who uses a different agent can check out the repo and get the same pinned packages.

[Install](#install) · [Demos](#demos) · [CLI reference](docs/src/reference/cli.md) · [Rust library](#rust-library) · [Downloads](#downloads) · [ICSE 2027](#icse-2027)

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="https://github.com/user-attachments/assets/debb6437-27b9-420f-ad8c-fb52ce9f92d8">
  <img src="https://github.com/user-attachments/assets/383bdb77-dd70-4ed1-af54-88d6d9bb6f03" width="100%" alt="Add the frontend-design skill, commit agentpack.toml and pack.lock, then sync and verify a fresh clone.">
</picture>

## Install

The standalone CLI is a [prerelease](https://github.com/olegpustovit/agentpack/releases/tag/v0.16.0-dev.1). Both installers verify the download and put `agentpack` and its short alias `ap` in `$HOME/.local/bin`. Add that directory to your `PATH` if needed.

**Upgrading a gateway?** If your service starts `ap`, set `AGENTPACK_INSTALL_DIR` to a separate directory before installing. Keep the old binary, its libraries, and a backup of the gateway home until the service runs under `autocode gateway`. [Installation guide](docs/src/getting-started/installation.md)

**macOS and Linux**

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/olegpustovit/agentpack/releases/download/v0.16.0-dev.1/agentpack-installer.sh | sh
```

**Windows PowerShell**

```powershell
irm https://github.com/olegpustovit/agentpack/releases/download/v0.16.0-dev.1/agentpack-installer.ps1 | iex
```

## Share a skill with your team

Say you use Claude Code and a teammate uses Codex. You both want the same version of Anthropic’s `frontend-design` skill. Start in a project without an Agentpack manifest.

```sh
agentpack init
agentpack add anthropics/skills/skills/frontend-design
git add agentpack.toml pack.lock
git commit -m "Pin frontend-design"
```

`agentpack.toml` records what you asked for. `pack.lock` records the exact Git commit and a hash of the package contents. When you update the skill, your team can review the change in a lockfile diff.

After pulling the commit, your teammate can prepare the files for all seven supported agents and check them against the recorded hashes.

```sh
agentpack sync
agentpack sync --verify-only
```

In this run, both checkouts resolved to `719bc4d77075`.

![Terminal showing the frontend-design commit in pack.lock and a successful staging check.](https://github.com/user-attachments/assets/445fcedb-8df7-4211-a643-9969316feaf0)

### Launch your agent

Install and sign in to your preferred CLI separately. Each launcher prepares just that agent’s files on demand, so you can skip the full sync when you only need one. Arguments after the agent name go to the underlying CLI.

| Agent | Launch command |
| --- | --- |
| [Claude Code](docs/src/harnesses/claude.md) | `agentpack claude` |
| [Codex](docs/src/harnesses/codex.md) | `agentpack codex` |
| [Cursor Agent](docs/src/harnesses/cursor.md) | `agentpack agent` |
| [OpenCode](docs/src/harnesses/opencode.md) | `agentpack opencode` |
| [Grok](docs/src/harnesses/grok.md) | `agentpack grok` |
| [Oh My Pi](docs/src/harnesses/omp.md) | `agentpack omp` |
| [Antigravity](docs/src/harnesses/antigravity.md) | `agentpack agy` |

## Demos

### Use Playwright for development and leave it out of reviews

Add the Playwright MCP server to the project. Agentpack resolves the npm version and records its integrity in `pack.lock`. A [mode](docs/src/concepts/modes.md) lets you leave the server out of a review session while keeping it available for other work.

```sh
agentpack mcp add playwright --command npx -- -y @playwright/mcp
agentpack mode create review
agentpack mode disable review mcp:playwright
agentpack --mode review sync
agentpack --mode review codex
```

![The terminal shows the pinned Playwright version, the review mode exclusion, and the staging check.](https://github.com/user-attachments/assets/2a11631b-ac46-4d31-b1ef-e46d5fb8a616)

<details>
<summary>Install Playwright from a plugin instead</summary>

In a separate initialized project, try the plugin from the [ICSE demo](https://youtu.be/pB4OXBaNdCU). The plugin requests `@latest`. Run `mcp list` to see the version Agentpack actually pinned.

```sh
agentpack add anthropics/claude-plugins-official/external_plugins/playwright@f359d43
agentpack mcp list
agentpack sync
agentpack sync --verify-only
```

[How MCP pinning works](docs/src/concepts/mcp.md)

</details>

<details>
<summary>Open the project from an IDE</summary>

If your editor starts Claude Code directly, write the staged configuration into the project with `agentpack eject claude`. Run it again after changing the manifest. To undo the last export, run `agentpack eject --remove`. [CLI reference](docs/src/reference/cli.md)

</details>

<details>
<summary>Find a changed file</summary>

In the demo, adding one newline to the staged OpenCode copy of `SKILL.md` made `agentpack sync --verify-only` exit with status 1 and print the file path. A plain `agentpack sync` replaced the edited copy from the verified cache. The next check passed.

If the cached package itself has changed, inspect the mismatch first. `agentpack sync --repair` fetches the pinned revision again and verifies it before replacing the cache entry. [Integrity checks](docs/src/concepts/integrity.md)

</details>

[Local skill demo and transcript](docs/demo/README.md) · [DevFest walkthrough](docs/demo/devfest.md) · [Portable environments](evaluation/icse/environments/README.md)

## Rust library

Embed the package manager in a Rust project with Rust 1.99 or newer. Cargo builds the library from the tagged source.

```toml
[dependencies]
agentpack = { package = "ap-host", git = "https://github.com/olegpustovit/agentpack.git", tag = "lib/agentpack/v0.16.0-rc.1" }
```

Commit `Cargo.lock`. Extract the matching native libraries beside your executable so it can find `release-manifest.json` and `agentpack-libs/`. This program checks all nine libraries.

```rust
fn main() -> Result<(), String> {
    agentpack::libraries::verify_installed(None)
}
```

Use `agentpack::cli::definition` for package edits under the definition lock. To prepare a launch, call `agentpack::launch::prepare_for_worker` and hold the returned lease until the process exits.

## Downloads

The [CLI prerelease](https://github.com/olegpustovit/agentpack/releases/tag/v0.16.0-dev.1) includes the native libraries. The [library prerelease](https://github.com/olegpustovit/agentpack/releases/tag/lib/agentpack/v0.16.0-rc.1) packages the same runtime for Rust applications.

| Platform | CLI 0.16.0-dev.1 | Runtime 0.16.0-rc.1 |
| --- | --- | --- |
| macOS · Apple Silicon | [CLI](https://github.com/olegpustovit/agentpack/releases/download/v0.16.0-dev.1/agentpack_0.16.0-dev.1_darwin_arm64.tar.gz) | [Libraries](https://github.com/olegpustovit/agentpack/releases/download/lib/agentpack/v0.16.0-rc.1/agentpack-libs_0.16.0-rc.1_darwin_arm64.tar.gz) |
| Linux · x86-64 | [CLI](https://github.com/olegpustovit/agentpack/releases/download/v0.16.0-dev.1/agentpack_0.16.0-dev.1_linux_amd64.tar.gz) | [Libraries](https://github.com/olegpustovit/agentpack/releases/download/lib/agentpack/v0.16.0-rc.1/agentpack-libs_0.16.0-rc.1_linux_amd64.tar.gz) |
| Linux · ARM64 | [CLI](https://github.com/olegpustovit/agentpack/releases/download/v0.16.0-dev.1/agentpack_0.16.0-dev.1_linux_arm64.tar.gz) | [Libraries](https://github.com/olegpustovit/agentpack/releases/download/lib/agentpack/v0.16.0-rc.1/agentpack-libs_0.16.0-rc.1_linux_arm64.tar.gz) |
| Windows · x86-64 | [CLI](https://github.com/olegpustovit/agentpack/releases/download/v0.16.0-dev.1/agentpack_0.16.0-dev.1_windows_amd64.zip) | [Libraries](https://github.com/olegpustovit/agentpack/releases/download/lib/agentpack/v0.16.0-rc.1/agentpack-libs_0.16.0-rc.1_windows_amd64.zip) |
| SHA-256 | [CLI checksums](https://github.com/olegpustovit/agentpack/releases/download/v0.16.0-dev.1/checksums.txt) | [Library checksums](https://github.com/olegpustovit/agentpack/releases/download/lib/agentpack/v0.16.0-rc.1/checksums.txt) |

## ICSE 2027

The [demonstration video](https://youtu.be/pB4OXBaNdCU), [archived evaluation](https://github.com/olegpustovit/agentpack/tree/icse2027-artifact/evaluation/icse2027), and [0.7.6 release](https://github.com/olegpustovit/agentpack/releases/tag/v0.7.6) accompany the accepted paper. The [recorded results](evaluation/icse2027/README.md) identify experiments that used earlier versions.

Run the current [offline checks](docs/src/guides/icse-evaluation.md) from this repository with an installed CLI.

```sh
python3 evaluation/icse/run.py --binary "$(command -v agentpack)"
```

On Linux, add `--trace` with `strace` installed to check process and network activity during preflight.

## Documentation and development

- [Quick start](docs/src/getting-started/quick-start.md) · [Manifest](docs/src/getting-started/first-manifest.md) · [Lockfile](docs/src/concepts/lockfile.md) · [Staging](docs/src/concepts/staging.md)
- [Package publishing](docs/src/guides/publishing.md) · [Team workflows](docs/src/guides/team-workflows.md) · [Documentation index](docs/src/SUMMARY.md)
- [Build from source](docs/src/getting-started/installation.md#from-source) · [Contributing](AGENTS.md) · [MIT license](LICENSE)
