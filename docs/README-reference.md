# Installation and reference

See the [entry README](../README.md) for a local example and current limits.

## Install

See the [installation guide](src/getting-started/installation.md) for the Agentpack app on macOS, iOS and Linux, CLI installers, Homebrew and version-pinned archives. On Windows, Agentpack ships the CLI and gateway.

### From source

Use the Rust toolchain pinned in [rust-toolchain.toml](../rustlibs/rust-toolchain.toml). From the repository root, `make build` builds the host as `bin/ap`. See the [local release snapshot instructions](src/getting-started/installation.md#local-release-snapshot) to stage its pinned libraries and build a CLI archive for `make install`.

On macOS and Linux, `make app-build` builds the native app and shared pxui library. `make app-run` starts the app. For the signed macOS bundle, see the [DMG release guide](../macos/RELEASING.md).

## Browser compatibility API

`ap serve-browser [loopback-address]` starts the loopback API preview for existing clients and test fixtures. It requires a verified DB pin and defaults to `127.0.0.1:0`. It serves the gateway API and OAuth pages. `GET /healthz` checks the listener, and the root returns a plain-text 404.

- `POST /api/telemetry` accepts legacy browser error and usage batches from signed-in clients. `GET /api/ui-usage?days=30` reads the recorded usage totals.
- `POST /api/debug/timings` accepts legacy chat timing samples from a signed-in loopback client. `GET /api/debug/timings` reads them with local CLI authentication.

## Experimental Claude proxy mode

`agentpack --proxy claude` starts Claude Code through an experimental, supervised
Anthropic-compatible proxy backed by OpenAI/Codex credentials. The proxy is started for that Claude
session, `ANTHROPIC_BASE_URL` and `ANTHROPIC_AUTH_TOKEN` are injected into the child process, and the
proxy is shut down when Claude exits.

```bash
agentpack --proxy claude
```

Authentication is resolved from `OPENAI_API_KEY` first, then from Codex auth (`~/.codex/auth.json`,
the Codex keychain entry, or agentpack's shared Codex auth file). The proxy follows
the Codex/OpenAI path in [raine/claude-code-proxy](https://github.com/raine/claude-code-proxy);
thanks to [@raine](https://github.com/raine) for the original project and reference behavior.

Proxy diagnostics are written as JSONL under
`$AGENTPACK_HOME/projects/<project-hash>/proxy-logs/` by default. Set
`AGENTPACK_PROXY_LOG_DIR` to override the directory. Logs omit request payloads unless
`AGENTPACK_PROXY_LOG_PAYLOADS=1` is set.

## Cross-harness artifact conversion

agentpack does not just copy files — it **parses** each artifact and **re-renders** it in the target format:

| Kind | Native form for | Converted to |
|---|---|---|
| **Skills** | all six agents | |
| **Slash commands** | Claude Code, OpenCode, Cursor, Grok | Codex: skill; Antigravity: loaded as a skill |
| **Subagents** | all six agents (Codex: custom agent file `agents/<name>.toml`) | Codex: also a skill |
| **Rules** | Cursor, Antigravity; Codex, OpenCode (`AGENTS.md` and a skill) | Claude Code, Grok: skill |
| **Hooks** | Claude Code, Codex, Cursor, Grok, Antigravity | OpenCode: generated plugin |
| **MCP servers** | all six agents, each in its own MCP configuration file | |
| **Language servers** | Claude Code, OpenCode, Grok | none (warning: no setting) |

Conversions are reported as warnings. Subagents a package keeps in subdirectories of `agents/` are staged at the top of `agents/` for agents that read only that level. See the [conversion guide](https://github.com/olegpustovit/agentpack/blob/dev/docs/src/harnesses/conversion.md) for the full matrix.

## Manifest example

```toml
name = "my-project"
version = "0.1.0"

[dependencies]
"github.com/anthropics/skills/skills/canvas-design" = { branch = "main" }
"github.com/anthropics/claude-plugins-official/plugins/hookify" = { branch = "main" }
"github.com/my-org/internal-tools/skills/deploy" = { tag = "v2.1.0" }

[modes.default]
base = "all"
disable = ["package-path:github.com/my-org/internal-tools/skills/deploy:commands/noise.md"]

[modes.design]
base = "all"
disable = ["mcp:filesystem"]
```

## Commands

| Command | Description |
|---|---|
| `init` | Create `agentpack.toml` and `pack.lock` in the current project |
| `add <spec>` | Add a dependency, resolve, lock, and sync |
| `remove <spec>` | Remove a dependency and re-sync |
| `lock` | Resolve manifest and regenerate `pack.lock` (`--update` advances floating pins) |
| `sync` | Download, cache, and rebuild staging for all harnesses |
| `mode ...` | Create, inspect, edit, and manage project-local modes |
| `mcp ...` | Add, remove, and list MCP servers |
| `extra sync-claude` | Reconcile local skills between `.claude/skills` and `.agents/skills` |
| `eject [AGENT...]` | Write staged content into the project for IDEs and agents started without agentpack (`--remove` undoes it) |
| `claude` | Sync + launch Claude Code with `--plugin-dir` |
| `agent` | Sync + launch Cursor Agent with staged `HOME` (alias: `cursor-agent`) |
| `opencode` | Sync + launch OpenCode with `OPENCODE_CONFIG_DIR` |
| `codex` | Sync + launch Codex with `CODEX_HOME` |
| `grok` | Sync + launch Grok with `GROK_HOME` |
| `agy` | Sync + launch Antigravity with the project as a workspace dir |
| `completion <shell>` | Generate Bash, Zsh, Fish, or PowerShell completions |

Redirected harness homes do not make resume history temporary: Codex history is shared with `~/.codex` and Grok sessions with `~/.grok/sessions`.

## Releasing (maintainers)

The [Release workflow](../.github/workflows/release.yml) validates the Rust host archives and pinned libraries, builds the native macOS and Linux app assets, and publishes versioned installers and checksums for product tags. The macOS DMG is signed and notarized, and stable releases publish its Sparkle appcast. The workflow updates the Homebrew cask in the shared tap.

The native cutover requires [parity sign-off](app/parity.md). See the [contributor release requirements](../AGENTS.md#release-requirements) for local deployment and validation.

| Goal | Command |
|---|---|
| Bump minor + tag + push (→ CI release) | `make ship-minor` |
| Bump patch + tag + push (→ CI release) | `make ship-patch` |
| Hotfix `ap-host` on this machine (test, build, swap) | `scripts/with-apple.sh make hotfix TEST="name ..."` |
| Swap every machine, then gate, tag and push | `scripts/with-apple.sh make hotfix-rollout` |
| `ci-full`, skipped for a tree that already passed | `make gate` |
| Bump version only (no release) | `make minor` / `make patch` |

Requires a repo secret **`HOMEBREW_TAP_TOKEN`** (a PAT with write access to `olegpustovit/homebrew-tap`) so
CI can push the cask across repos.

