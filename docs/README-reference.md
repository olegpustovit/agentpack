# Installation and reference

See the [entry README](../README.md) for a local example and current limits.

## Cross-harness artifact conversion

agentpack does not just copy files — it **parses** each artifact and **re-renders** it in the target format:

| Kind | Native form for | Converted to |
|---|---|---|
| **Skills** | all seven agents | |
| **Slash commands** | Claude Code, OpenCode, Cursor, Grok | Codex: skill; Antigravity: loaded as a skill |
| **Subagents** | all seven agents (Codex: custom agent file `agents/<name>.toml`) | Codex: also a skill |
| **Rules** | Cursor, Antigravity; Codex, OpenCode (`AGENTS.md` and a skill) | Claude Code, Grok: skill |
| **Hooks** | Claude Code, Codex, Cursor, Grok, Antigravity | OpenCode: generated plugin |
| **MCP servers** | all seven agents, each in its own MCP configuration file | |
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
| `add <spec>` | Add a dependency, resolve and lock |
| `remove <spec>` | Remove a dependency and update the lock |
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
| `omp` | Sync + launch Oh My Pi with `--plugin-dir` |
| `agy` | Sync + launch Antigravity with the project as a workspace dir |
| `completion <shell>` | Generate Bash, Zsh, Fish, or PowerShell completions |

Redirected harness homes do not make resume history temporary: Codex history is shared with `~/.codex` and Grok sessions with `~/.grok/sessions`.

