<h1><img src="ui/public/icon.svg" width="36" height="36" alt=""> Agentpack</h1>

Pin skills, plugins, and MCP servers for your coding agents. Agentpack stages the same packages for your team from `pack.lock`. Its gateway lets you manage projects and run agent sessions across your machines.

[![Agentpack control plane showing a pinned skill in the library](docs/demo/control-plane-poster.png)](docs/demo/control-plane.png)

## Install

### macOS app

[Download Agentpack for macOS](https://github.com/olegpustovit/agentpack/releases/download/v0.14.18/agentpack_0.14.18_darwin_universal.dmg). The universal DMG supports Apple silicon and Intel Macs running macOS 13 or later. Drag **Agentpack** into **Applications**, open it, and click **Start Gateway**.

### Command line

**macOS and Linux**

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/olegpustovit/agentpack/releases/latest/download/agentpack-installer.sh | sh
```

**Windows PowerShell**

```powershell
irm https://github.com/olegpustovit/agentpack/releases/latest/download/agentpack-installer.ps1 | iex
```

**macOS Homebrew**

```sh
brew install --cask olegpustovit/tap/agentpack
```

The scripts install `ap` under `~/.local/bin`. Add that directory to your PATH to run `ap` by name. See the [installation guide](docs/src/getting-started/installation.md) for platform details and pinned releases.

## Get started

In your project, initialize a manifest and add a skill from GitHub:

```sh
ap init
ap add anthropics/skills/skills/canvas-design
ap sync
```

Commit `agentpack.toml` and `pack.lock` to share the same pins with your team. Install and sign in to your coding agent separately, then launch it from the project:

| Command | Agent |
| --- | --- |
| `ap claude` | Claude Code |
| `ap agent` | Cursor Agent |
| `ap opencode` | OpenCode |
| `ap codex` | Codex |
| `ap grok` | Grok |
| `ap omp` | Oh My Pi |
| `ap agy` | Antigravity |

Arguments after the launcher are passed to the agent. See the [quick start](docs/src/getting-started/quick-start.md) and [harness guides](docs/src/harnesses/claude.md) for details.

## Control plane

Agentpack's gateway lets you view and control sessions and manage your package library. Open the macOS app and click **Start Gateway**, or install the service from the CLI.

```sh
ap gateway install
```

With the CLI, open the URL it prints. Claim the gateway with your email and a password, or sign in to your existing account. See [gateway services](docs/src/guides/gateway-services.md) for startup and sharing, and [gateway deployment](docs/src/guides/gateway-deployment.md) for a public server.

## Learn more

- [Documentation](https://olegpustovit.github.io/agentpack/) · [Manifest](docs/src/getting-started/first-manifest.md) · [Modes](docs/src/concepts/modes.md) · [MCP](docs/src/concepts/mcp.md)
- [Staging and integrity](docs/src/concepts/staging.md) · [Local skill demo](docs/demo/README.md) · [DevFest walkthrough](docs/demo/devfest.md)
- [ICSE evaluation](docs/src/guides/icse-evaluation.md) and [recorded results](evaluation/icse2027/README.md)
- [Contributing guidance](AGENTS.md) · [MIT license](LICENSE)

Agentpack is pre-release software: CLI behavior, lockfiles and staging layouts may change between versions. The experimental proxy credits [raine/claude-code-proxy](https://github.com/raine/claude-code-proxy).
