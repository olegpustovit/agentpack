# ACP conformance

Run the local check on macOS or Linux.

```bash
./scripts/acp-conformance/run
```

The script builds the native database library, replays the shared `testdata/acp/full.jsonl` and permission answers through the Rust worker, and runs the UI reducer tests. It reports missing per-harness transcripts.

## Archived live probe results

The historical Go probe is available at `cd114a0b`. A live probe uses the selected agent’s sign-in and may incur provider usage. Committed transcripts under `testdata/acp/<harness>.jsonl` retain only staged test commands.

Image prompt (a solid red 32×32 PNG, "What single colour fills this image?"): claude, codex, cursor, agy, omp and grok all answered "Red".

Live run, 2026-11-04, Linux ARM64, a project with one staged skill (`gws-drive-upload`), prompt "Reply with exactly the word: ok":

| Harness | Result | Staged skill seen |
|---|---|---|
| claude | ok | yes (after fixing adapter exec bit and plugin shape) |
| codex | ok | yes |
| cursor | ok | yes |
| agy | ok | yes, once `agentpack agy` or a chat start has created the workspace overlay |
| omp | ok | yes |
| opencode | ok after `session/set_config_option` model `anthropic/claude-fable-5` | its default ACP model `opencode/crouton-alpha-free` needs an OpenCode sign-in and refuses with "Authentication required"; the chat notice now says to pick a signed-in model |
| grok | ok (after the owner signed in) | yes |

Workspace overlay check, 2026-11-26, Linux amd64, `agy` 1.5.18, after the overlay became a copy: `agy acp` `session/new` listed the pack's skill and command (no model call). One `agy -p "run: echo ok"` with `gemini-3.8-flash-medium` ran the command, applied the pack's `alwaysApply` rule, fired its SessionStart, PreToolUse and Stop hooks and started its stdio MCP server, with no hook denial and no MCP startup error.

Verified harness ACP surface (2026-11-02, j7 §1):

| Harness | ACP | Images | resume | Notes |
|---|---|---|---|---|
| claude | `@agentclientprotocol/claude-agent-acp@0.100.0` | yes | yes | plugins via `_meta.claudeCode.options` |
| codex | `@agentclientprotocol/codex-acp@2.5.0` | yes | yes | `CODEX_HOME` staged |
| opencode | `opencode acp` | yes | yes | `OPENCODE_CONFIG_DIR` |
| cursor | `cursor-agent acp` | yes | no resume in probe | five `cursor/*` extensions |
| grok | `grok agent stdio` | yes | yes | needs `authenticate` when logged out |
| agy | `agy acp` | not advertised | yes | workspace plugin copy (agy ignores symlinks) |
| omp | `omp acp` | yes | yes | `--plugin-dir` staging |

Gaps discovered in-repo only (not re-probed each run): see artifact [j7 PLAN.md](https://artifacts.microapps.space/a/j7t4c503fsmt) WP0 for live staging checks.
