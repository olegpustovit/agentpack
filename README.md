<h1><img src="assets/icon.svg" width="36" height="36" alt=""> Agentpack</h1>

Pin skills, plugins, and MCP servers for your coding agents. Agentpack stages the same packages for your team from `pack.lock`.

## Install

### Command line

These commands install the standalone 0.16.0-dev.1 candidate. If your gateway service still runs `ap`, use a separate `AGENTPACK_INSTALL_DIR` until you move the service to Autocode. Keep the combined executable, its libraries and a backup of the gateway home for rollback.

**macOS and Linux**

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/olegpustovit/agentpack/releases/download/v0.16.0-dev.1/agentpack-installer.sh | sh
```

**Windows PowerShell**

```powershell
irm https://github.com/olegpustovit/agentpack/releases/download/v0.16.0-dev.1/agentpack-installer.ps1 | iex
```

The scripts install the CLI under `~/.local/bin`. Add that directory to your PATH. `agentpack` is the canonical command and `ap` is its short alias. See the [installation guide](docs/src/getting-started/installation.md) for platform details and pinned releases.

## Get started

In your project, initialize a manifest and add a skill from GitHub:

```sh
agentpack init
agentpack add anthropics/skills/skills/canvas-design
agentpack sync
```

Commit `agentpack.toml` and `pack.lock` to share the same pins with your team. Install and sign in to your coding agent separately, then launch it from the project:

| Command | Agent |
| --- | --- |
| `agentpack claude` | Claude Code |
| `agentpack agent` | Cursor Agent |
| `agentpack opencode` | OpenCode |
| `agentpack codex` | Codex |
| `agentpack grok` | Grok |
| `agentpack omp` | Oh My Pi |
| `agentpack agy` | Antigravity |

Arguments after the launcher are passed to the agent. See the [quick start](docs/src/getting-started/quick-start.md) and [harness guides](docs/src/harnesses/claude.md) for details.

## Build and embed Agentpack

From a clean checkout, run `make release-check` and `make install`. To keep an existing installation, use `make install AGENTPACK_INSTALL_DIR="$PWD/bin"`. Run the [offline ICSE checks](docs/src/guides/icse-evaluation.md) against that installation with `python3 evaluation/icse/run.py --binary "$PWD/bin/agentpack"`. On Linux, add `--trace` with `strace` installed.

Rust callers can pin the same package operations as the CLI in Cargo.toml.

```toml
[dependencies]
agentpack = { package = "ap-host", git = "https://github.com/olegpustovit/agentpack.git", tag = "lib/agentpack/v0.16.0-rc.1" }
```

Commit the resolved revision in Cargo.lock. Ship the matching release manifest and native libraries beside the executable. Use `agentpack::cli::definition` for package edits under the definition lock and `agentpack::launch::prepare_for_worker` for staging. Hold the returned lease for the lifetime of the process. The CLI and library share lock validation, content verification and generation selection.

Agentpack and Autocode share history through `5ba149a45dc6cf2e286cbdb755096832ff2a7f6e`. Autocode owns the gateway, sessions and apps. Use `autocode gateway` for service commands.

## Learn more

- [Documentation](https://olegpustovit.github.io/agentpack/) · [Manifest](docs/src/getting-started/first-manifest.md) · [Modes](docs/src/concepts/modes.md) · [MCP](docs/src/concepts/mcp.md)
- [Staging and integrity](docs/src/concepts/staging.md) · [Local skill demo](docs/demo/README.md) · [DevFest walkthrough](docs/demo/devfest.md)
- [ICSE evaluation](docs/src/guides/icse-evaluation.md) and [recorded results](evaluation/icse2027/README.md)
- [Contributing guidance](AGENTS.md) · [MIT license](LICENSE)

Agentpack is pre-release software: CLI behavior, lockfiles and staging layouts may change between versions.

## ICSE 2027 artifact

The [evaluation artifact](https://github.com/olegpustovit/agentpack/tree/icse2027-artifact/evaluation/icse2027), [Agentpack 0.7.6 release](https://github.com/olegpustovit/agentpack/releases/tag/v0.7.6), and [demonstration video](https://youtu.be/pB4OXBaNdCU) accompany the paper. The artifact records which results use earlier versions.
