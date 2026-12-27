# CLI Commands

`agentpack <command> [args]`. Global flags may appear before or after the subcommand. Launcher arguments are forwarded unchanged; use `--` when an underlying agent flag overlaps an agentpack flag.

## Global flags

| Flag | Description |
|---|---|
| `--project-root <path>` | Legacy single root for `agentpack.toml`/`pack.lock` (default: search upward from cwd) |
| `--definition-root <path>` | External directory holding `agentpack.toml`/`pack.lock` (portable definition) |
| `--workspace <path>` | Checkout / agent cwd for `.agents` and overlays (default: cwd) |
| `--strict-external` | Refuse Cursor/Agy workspace overlay writes; prefer Claude/OpenCode |
| `--mode <name>` | Select a mode from `[modes]` (default: the reserved `default` mode) |
| `--yolo` | Forward each harness's "skip permission prompts" / full-access flag |
| `-q`, `--quiet` | Only print warnings and errors |
| `--no-progress` | Disable package progress and elapsed-time updates on stderr |
| `--debug` | Print launcher diagnostics (workspace paths, env overrides, fast-sync skip reason) |
| `--proxy` | Run `agentpack claude` through the supervised Anthropic-compatible Codex proxy |
| `-h`, `--help` | Print help |
| `-V`, `--version` | Print the agentpack version |

Global options may appear before or after a command. `--yolo` is agentpack's wherever it appears. After a launcher (`claude`, `codex`, `opencode`, `agent`, `grok`, `agy`, `omp`), `--debug` belongs to the harness; put it before the launcher name to mean agentpack's. Everything after `--` always goes to the harness unchanged.

When `--env`, `--definition-root`, or an `env use`/`env bind` binding is set, lock/manifest operations use the definition root while `.agents` and overlays use the workspace. See [Portable Environments](../concepts/environments.md).

Help and errors use the terminal's native foreground and transparent background, with no semantic colors or theme detection. Contextual help is available at every level, for example `agentpack mcp add --help`.

On a TTY, bare `agentpack` and the installed `ap` symlink print the gateway URL and open the Agentpack app when installed. Non-interactive invocations still print help. Chat workers use `transport: "acp"` on the gateway; see [ACP Chat Sessions](../guides/acp-sessions.md).

## Shell completion

Generate a completion script using the built-in `completion` command:

```sh
agentpack completion bash
agentpack completion zsh
agentpack completion fish
agentpack completion powershell
```

The command prints the script to stdout so you can source it directly or save it in your shell's completion directory.

## Lifecycle commands

### `agentpack init`

Create `agentpack.toml` and an empty `pack.lock` in the project root, and ensure `AGENTPACK_HOME` exists. Fails if `agentpack.toml` already exists.

```sh
agentpack init
agentpack init --name my-project --version 0.1.0
```

### `agentpack add <spec>`

Resolve a package spec, append it under `[dependencies]`, and refresh `pack.lock`. For a new GitHub dependency without an exact commit, `add` asks GitHub for the current ref even when another project recently installed it. This also applies to marketplace plugins and global installs. If the ref cannot be resolved, the install fails.

```sh
agentpack add anthropics/skills/skills/canvas-design
agentpack add github.com/acme/monorepo/packages/rules@v1.2.0
agentpack add ./local-rules
```

A spec may be a module ID, `owner/repo[/path]` shorthand, a GitHub tree/blob URL, a single-segment local/alias name, or a filesystem path. An optional `@ref` pins a branch, tag, or commit. `add` stages nothing: each launcher stages its own agent when `pack.lock` changed, and `agentpack sync` stages every agent now. (Requires a manifest.)

`--plugin <name>` adds one plugin of a marketplace catalog; the spec then names the marketplace repository:

```sh
agentpack add anthropics/claude-plugins-official --plugin stripe
agentpack add anthropics/claude-plugins-official@f359d43 --plugin hookify
```

The catalog entry says where the plugin lives, and agentpack adds that: a directory of the marketplace repository (a relative path or `{"source": "local"}`), or another GitHub repository (`{"source": "github"}`, `{"source": "url"}`, `{"source": "git-subdir"}`, with its `path`). An entry's `sha` is used as the pin, otherwise its `ref`; a plugin inside the marketplace repository follows the `@ref` you gave. The manifest records the plugin's own repository and path, and `pack.lock` pins its commit, so later commands do not need the catalog. A name in the catalog's `renames` map is followed. An entry that is not a git repository on github.com (`npm`, another host) is refused with a message that says so.

If `add` fails at any step, including the sync, `agentpack.toml` and `pack.lock` are left exactly as they were.

### `agentpack remove <spec>`

Drop a matching `[dependencies]` entry, prune mode selectors that targeted it, and refresh `pack.lock`. Like `add`, it stages nothing until the next launch or `sync`.

```sh
agentpack remove github.com/acme/monorepo/packages/rules
```

### `agentpack lock`

Resolve `agentpack.toml` and rewrite `pack.lock` (direct + transitive). Network calls for ref/tag resolution; no content download.

```sh
agentpack lock                        # keep commits and MCP versions already pinned
agentpack lock --update               # re-resolve floating pins from GitHub and npm dist-tags
agentpack lock --allow-unpinned-mcp   # record an MCP server as unpinned if its registry is unreachable
```

`lock` records a `content_hash` for every package (downloading any package it has no hash for) and a record for every MCP server. See [Integrity and Verification](../concepts/integrity.md).

### `agentpack sync`

Ensure the cache and rebuild staging for every harness. Recomputes `pack.lock` from the manifest when `[dependencies]` is non-empty.

```sh
agentpack sync
agentpack --mode writing sync
agentpack sync --dry-run        # report actions without writing
agentpack sync --verify-only    # check cache + staging integrity only
agentpack sync --update-lock    # re-resolve floating pins while syncing
agentpack sync --repair         # re-fetch cache entries that do not match pack.lock
```

Every sync compares each cache entry with the `content_hash` in `pack.lock` and exits non-zero on a mismatch without staging anything. A lock whose entries are malformed or inconsistent is refused the same way, and `sync` never changes the pins of entries that are already locked; see [what `sync` may write](../concepts/integrity.md#what-sync-may-write-to-packlock).

`--verify-only` runs the lock and cache checks without rebuilding, then hashes the staged files and fails, naming each file, if any was modified, added or removed since the last sync. A plain `sync` rebuilds staging and prints which changed files it replaced. `--repair` downloads the pinned commit again, verifies it, replaces the cache entry, and reports what it replaced. For a check that must not mutate lock, cache, staging, or the checkout, use `preflight` instead.

### `agentpack preflight`

Pure offline inspection of a locked environment. Does not download, repair, rewrite `pack.lock`, rebuild staging, or write workspace overlays. Prints a human summary or `--json` report with stable finding codes, severity, source, target, and remedy. Optional `--contract` / `contract.json` and `--receipt ID|PATH|latest` for observed coverage / freshness. `--mode` selects the same mode as restore and launch. Receipt policy and strictness must match the preflight invocation; stale or incomplete receipts fail closed. Strict external launches evaluate the default contract under their staging lease.

```sh
agentpack preflight --agent claude
agentpack preflight --agent opencode --json --policy ci
agentpack --env team --workspace . --strict-external preflight --agent claude
agentpack preflight --agent claude --receipt RECEIPT_ID --json
```

### `agentpack probe`

Explicit native observation (never inside preflight). Claude: `plugin list --json` + `plugin details` against the staged bundle. Codex: version, plus validated 0.159.2 and 0.159.3 skill discovery from native prompt input with a disposable home. Claude Code 2.1.296 and both Codex versions also record the `workspace_session` catalog of a session started in the checkout, including which copy holds each packaged skill's name. `--agent opencode` (1.17.11) samples 60 `debug skill` listings, because OpenCode's choice between same-named skills varies between runs. Observations carry an explicit scope; they do not prove user-level configuration or model use. Writes a receipt under `$AGENTPACK_HOME/projects/<hash>/probe-receipts/`.

```sh
agentpack sync
agentpack probe --agent claude
agentpack --mode review probe --agent codex --json
agentpack --strict-external probe --agent claude --policy ci
agentpack --strict-external preflight --agent claude --policy ci --receipt latest
```

### `agentpack env`

Manage portable external definitions under `$AGENTPACK_HOME/environments` (or an explicit `--dir`). `env bind` is an alias for `env use`. `env restore` is frozen: exact locked cache + staging rebuild, no `pack.lock` rewrite.

```sh
agentpack env init team --from .
agentpack env use team --project /path/to/checkout
agentpack env status
agentpack env export team.bundle --from team
agentpack env import team.bundle --name team
agentpack --env team --workspace /path/to/checkout --mode review env restore
agentpack env unuse
agentpack env list
```

### `agentpack support export`

Write a redacted diagnostic capsule from a probe receipt (`--output` required). Paths, free-form native messages, arbitrary values and secret-bearing digests are omitted; preview notes are printed before sharing.

```sh
agentpack support export RECEIPT_ID --output ./support-capsule.json
```

## Launchers

Each launcher runs a fast pre-sync, stages for its harness, and execs the binary. Trailing arguments are forwarded. Launches convert artifacts and hooks only for the selected harness and omit routine hook-rendering messages. Bare `agentpack sync` builds every harness.

| Command | Launches | Mechanism |
|---|---|---|
| `agentpack claude` | Claude Code | `--plugin-dir` + `--settings` |
| `agentpack agent` (alias `cursor-agent`) | Cursor Agent | synthetic `HOME` |
| `agentpack opencode` | OpenCode | native config + `OPENCODE_CONFIG_CONTENT` |
| `agentpack codex` | Codex | `CODEX_HOME` |
| `agentpack grok` | Grok | `GROK_HOME` (+ injected `--cwd`) |
| `agentpack omp` | Oh My Pi | Additive `--plugin-dir`; native settings and profile |
| `agentpack agy` | Antigravity | injected `--add-dir` |

```sh
agentpack claude --model opus
agentpack --proxy claude
agentpack --yolo codex
agentpack --mode writing claude
```

See the [harness guides](../harnesses/claude.md) for what each one stages.

## `agentpack eject`

IDE extensions and desktop apps (Claude Code in VS Code, the Cursor editor, the Codex extension, the
Antigravity editor) do not start through a launcher. `eject` syncs, copies the staged tree to
`.agentpack/eject/` in the project, points its paths at that copy, and registers it where each agent
reads project configuration:

| Agent | Written |
|---|---|
| Claude Code | `.claude/skills`, `commands`, `agents`; rules in `.claude/rules` (always-on as they are, file-scoped with `paths`); servers in `.mcp.json`, approved by name in `.claude/settings.json`; hooks in `.claude/settings.json`. Language servers can only come in a plugin and are not ejected |
| Cursor | `.cursor/skills`, `commands`, `agents`, `rules`; servers merged into `.cursor/mcp.json`, hooks into `.cursor/hooks.json` |
| Codex | skills in `.agents/skills`, subagents in `.codex/agents`, servers in `.codex/config.toml`, hooks in `.codex/hooks.json`, always-on rules in a marked block of `AGENTS.md` |
| Antigravity | the bundle copied to `.agents/plugins/agentpack-bundle` |

Claude Code is given plain project files rather than a plugin: a project-declared marketplace is
installed only after a person accepts it in an interactive session. OpenCode and Grok run in a
terminal; use their launchers. Cursor does not run hooks in non-interactive (`-p`) runs. Eject refuses, before writing anything, to
replace a file or a setting it did not write. Every file and key it adds is recorded in
`.agentpack/eject/manifest.json`; `--remove` takes out exactly those, keeping the rest of each file.
Run it again after changing `agentpack.toml`.

```sh
agentpack eject                 # every supported agent
agentpack eject claude cursor   # only these
agentpack eject --remove
```

## `agentpack mcp`

Manage `[mcp.servers]` in the manifest. `add`/`remove` update the server records in `pack.lock`; agents pick the change up on their next launch, or run `agentpack sync`.

```sh
agentpack mcp add retrieval --command uvx --env API_KEY=sk-... -- mcp-retrieval
agentpack mcp add playwright --command npx --allow-unpinned -- @playwright/mcp@latest
agentpack mcp add research-foundry --url https://researcher.microapps.space/mcp
agentpack mcp add internal --url https://mcp.example.com/mcp --type sse --header "Authorization=Bearer ${TOKEN}"
agentpack mcp remove retrieval
agentpack mcp list      # all servers with provenance and lock status
```

`login`, `logout`, `connections` and `approve` manage logins shared by every agent and mesh machine; see [Shared logins](../concepts/mcp.md#shared-logins-mcp-connections). They talk to the running gateway and need no project.

```sh
agentpack mcp login https://mcp.linear.app/mcp          # OAuth sign-in in the browser
agentpack mcp login github --header Authorization       # token read from hidden input
agentpack mcp connections
agentpack mcp logout linear
```

`add` takes either `--command COMMAND [--env KEY=VALUE]... [-- ARGS...]` for a local server or `--url URL [--type TYPE] [--header KEY=VALUE...]` for a remote one (`--type` defaults to `http`); giving both, or neither, is an error. Headers may hold credentials and are never written to `pack.lock`.

`add` resolves an npm server to an exact version and fails if the registry is unreachable; `--allow-unpinned` records it as unpinned instead. See [MCP Servers](../concepts/mcp.md#what-packlock-records).

## `agentpack mode`

Manage `[modes]` in the manifest.

```sh
agentpack mode list
agentpack mode show writing
agentpack mode create review
agentpack mode base review none
agentpack mode enable review package:github.com/acme/shared-rules
agentpack mode disable review mcp:filesystem
agentpack mode delete review        # `default` is reserved
```

See [Modes](../concepts/modes.md) for selector syntax.

## `agentpack extra sync-claude`

Reconciles a project's `.claude/skills` and `.agents/skills` directories so a *local* skill
authored under either one reaches both. Claude Code only discovers project-local skills under
`.claude/skills`, while the dot-agents convention shares project-local content across every
harness under `.agents/skills`. This is unrelated to fetched pack content or `$STAGING` — it only
touches the two real directories in your project.

A skill present on only one side is copied to the other. A skill present on both sides with
differing content is reconciled toward whichever copy has the newer file modification time.

```sh
agentpack extra sync-claude             # reconcile in place
agentpack extra sync-claude --dry-run   # show what would change
```


## Gateway accounts

`agentpack gateway install|uninstall|start|stop|status|serve` controls the gateway.
Install registers and starts the login service. Stop disables it and uninstall
also removes the service definition. Before claiming, install, start and status
print `UNCLAIMED: run ap gateway claim EMAIL or open the Agentpack app`. Use
`ap gateway claim EMAIL` or choose Claim gateway in the app. A legacy gateway
requires its current password, which claiming preserves.

| Command | Action |
|---|---|
| `ap gateway claim EMAIL` | Claim the gateway, reading the owner password twice from the terminal |
| `ap gateway push apns-key KEY_ID TEAM_ID BUNDLE_ID < AuthKey_KEYID.p8` | Replace the APNs signing key from stdin |
| `agentpack gateway user add EMAIL` | Add a member, reading its password twice from the terminal |
| `agentpack gateway user list` | List emails, roles and disabled state |
| `agentpack gateway user disable EMAIL` | Disable an account and revoke its logins |
| `agentpack gateway passwd EMAIL` | Change a password and revoke existing logins |
| `agentpack gateway join NODE` | Close a new gateway's claim window so it inherits mesh accounts; type `trust`, then start it |
| `agentpack gateway whoami EMAIL` | Bind local gateway actions to an enabled mesh account |
| `agentpack gateway reset-owner` | Type `reset` to delete accounts and revoke all logins, then claim again |

These account commands work with the gateway stopped. Passwords are never accepted
in flags. See [Gateway deployment](../guides/gateway-deployment.md).

## Gateway storage

| Command | Action |
|---|---|
| `ap gateway storage` | Show file sizes, the largest tables and how fast the state database grows |
| `ap gateway compact` | Stop the gateway, write and verify a smaller copy of `state.db`, swap it in and restart |
| `ap gateway compact --confirm` | Delete `state.db.before-compact`, the file kept from the last compaction |

Compaction needs free disk space of about one and a quarter times the data, and no
other process with the database open: stop chats and terminals first
(`ap gateway stop-agents`). A failure at any step leaves the original in use. To go
back before confirming, stop the gateway and rename `state.db.before-compact` to
`state.db`; anything written since the compaction is lost.

## Main gateway

| Command | Action |
|---|---|
| `ap gateway main` | Show the Main machine and archive readiness |
| `ap gateway main set` | Select this machine; a switch requires typing `switch` and pauses the archive handover |
| `ap gateway main archive-ready` | Validate the copied archive on Main and resume archived reads and archiving |
| `ap gateway main archive-ready --empty` | Create a fresh archive only if missing; older chats are not recovered |

Follow the [three-step handover](../concepts/state.md#main-gateway-and-archive)
and back up `archive.db` separately. These commands also work while the gateway
is stopped.

### Library package specs

Use `ap add library/<id>` to follow a saved package or `ap add library/<id>@<commit>` for an exact copy. `ap remove library/<id>` removes the project dependency. `ap update library/<id>` advances a following dependency when a newer revision has arrived. See [Library Packages](../concepts/library.md).
