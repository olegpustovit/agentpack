# Implementation reference

This page holds the implementation reference that used to sit in `AGENTS.md`. The contributor rules stay there.

### User data layout (`AGENTPACK_HOME`)

| Path | Purpose |
| --- | --- |
| **`$AGENTPACK_HOME/cache/<cache_key>/`** | Package trees (GitHub tarball, or **copies** from filesystem / `local/`). The key is the SHA-256 of the package identity (`github:<owner>/<repo>`, path, commit), **not** of the files; the lock's `content_hash` is what verifies them. |
| **`$AGENTPACK_HOME/cache/index.db`** | Metadata + alias map for fast repeat **`add`**, plus cached GitHub ref/tag lookups to reduce API calls. |
| **`$AGENTPACK_HOME/state.db`** | Gateway/worker SQLite state, including accounts, hashed app bearer and OAuth browser sessions, session metadata/names/recents, conversation events/progress, issue metadata/counts, settings, limits, Library records and OAuth. Raw Library credential bindings and peer approvals stay local. Native-stdio presence registers through the local gateway; foreground launchers never open this database. |
| **`$AGENTPACK_HOME/archive.db`** | Main gateway only: private plain SQLite conversation archive (WAL, FULL). Back it up with its archived attachment directories; its contents are not replicated. |
| **`$AGENTPACK_HOME/network/sessions/<id>/worker.json`** | Private running-process endpoint: ID, PID, loopback address and secret. Session metadata lives in the `sessions` table in state.db. `closed_at` records the Close timestamp and is zero when open. Endpoint files disappear when workers exit. |
| **`$AGENTPACK_HOME/logs/YYYY-MM-DD.db`** | Private plain SQLite diagnostic events and deduplicated stacks, retained for five days. Ordinary events have a 256 MiB daily budget; error samples are preserved. |
| **`$AGENTPACK_HOME/logs/spool/*.ndjson`** | Private CLI/worker diagnostics awaiting gateway ingestion; 16 MiB oldest-first budget. Successful foreground launches write no diagnostics. |
| **`$AGENTPACK_HOME/mcp-credentials.json`** | Gateway-written list (ID, label, URL, approved plugins; never secrets) of the MCP connections of the account bound to this machine. Staging routes matching servers through `agentpack mcp-bridge`; the launch fingerprint includes it. |
| **`$AGENTPACK_HOME/global-packages.json`** | Gateway-written list of the global packages of the account bound to this machine, which launches and `mcp list` read. It names this machine's node ID (a `local:` or `dir:` target matches only that node), and each entry holds its scopes, pins and the ID of its Vault login, never a secret. The source is the replicated `mesh_settings` table: `global_package/<email>/<id>` is the item (JSON), and `global_scope/<email>/<id>/<target>` is `1` or `0` for `*`, an owner such as `github.com/acme`, or a project key. |
| **`$AGENTPACK_HOME/mcp-skills/<hash>.json`** | Gateway-written list of the skills a folder's MCP servers publish, with their cache keys and content hashes. Launches stage them below global packages. Safe to delete; the next chat reads them again. |
| **`$AGENTPACK_HOME/global-skips/<hash>`** | One note per global item a launch had to leave out (reason, missing cache keys); it expires after ten minutes or when the missing entries arrive. Safe to delete. |
| **`$AGENTPACK_HOME/staging/agentpack-<hash>/`** | macOS only: staged generations of a project, which macOS would delete from its temp directory. Rebuilt when missing. |
| **`$AGENTPACK_HOME/projects/<hash>/environment.toml`** | Checkout-to-definition binding used by launchers. |
| **`$AGENTPACK_HOME/environments/pack-<project-slug>-<hash>/`** | Local manifest, lock, and materialized revision stamp for a project pack. The Library holds its replicated history, and `project_packs` records the authoritative location. |
| **`$AGENTPACK_HOME/projects/<hash>/mcp-logins.json`** | The login each remote MCP server uses in this project (canonical URL to connection ID); written by the gateway, read by staging, included in the launch fingerprint. Without a pick a server uses its first login. |
| **`$AGENTPACK_HOME/projects/<hash>/mcp-plugin-logins.json`** | Project settings permission for a plugin's exact MCP server, module, and URL to use a selected login. The local file carries connection IDs and participates in the launch fingerprint. |
| **`$AGENTPACK_HOME/omp/settings.yml`** | Gateway-written OMP `--config` overlay rendered from the replicated `omp_settings` table (network-wide OMP settings); every OMP launch adds it when present and never writes `~/.omp`. |
| **`$AGENTPACK_HOME/verified/<cache_key>.json`** | Proof that an entry matched its content hash while its files had this metadata. Launches reuse it instead of reading the package again. Losing it costs one full check. |
| **`$AGENTPACK_HOME/local/<owner>/<repo>/…`** | Optional offline mirror; same slash layout as **`owner/repo/…`** specs. |
| **`$AGENTPACK_HOME/projects/<hash>/cursor-overlay.manifest`** | Per-project Cursor overlay bookkeeping (not stored in the repo). |
| **`$AGENTPACK_HOME/projects/<hash>/agy-overlay.manifest`** | Per-project record of the Antigravity workspace plugin copy (not stored in the repo). |
| **`$AGENTPACK_HOME/projects/<hash>/codex-mcp-oauth/`** | Durable, project-scoped Codex MCP OAuth credentials and shared lock files. All modes for the project use this store. |
| **`$AGENTPACK_HOME/shared/codex/auth.json`** | Shared Codex auth cache used by staged **`CODEX_HOME`** trees when the real user config stores credentials in the OS keychain or encrypted **`~/.codex/secrets/codex_auth.age`** instead of **`~/.codex/auth.json`**. |
| **`$AGENTPACK_HOME/shared/codex/logged-out`** | Prevents a stale OS keychain entry from restoring credentials after an explicit **`agentpack codex logout`**. |
| **`$AGENTPACK_HOME/shared/grok/`** | Shared Grok login and MCP OAuth credentials, synchronized with each project home before and after Grok launches. |
| **`$AGENTPACK_HOME/projects/<hash>/grok-homes/<mode>/<generation>/`** | Durable Grok configuration home for a project; refreshed for the selected mode while credentials and sessions survive rebuilds. |
| **`<staged Claude bundle>/agentpack-settings.json`** | Per-project/mode attribution and MCP overlay, passed as inline JSON via **`--settings`**. **`CLAUDE_CONFIG_DIR`** stays unset for native keychain continuity. |

The Rust host uses SQLite through the pinned DB library. State and archive writers use WAL with FULL synchronization. The release smoke test opens a disposable database in WAL mode and exchanges an origin log on all four release targets.

**Default `AGENTPACK_HOME`:** if unset, **Windows** uses **`%LOCALAPPDATA%\agentpack`**; **Unix** uses **`$XDG_DATA_HOME/agentpack`** when **`XDG_DATA_HOME`** is set, otherwise **`$HOME/.local/share/agentpack`**.

Saved package metadata, payloads, and Save operation receipts replicate through `registry_objects` and `registry_names`. Project artifact Move and Put back journals stay local under `$AGENTPACK_HOME/registry/transactions/artifacts/`. The enrolled gateways must advertise decoder support before Save can publish these objects.

### Module IDs

Dependency keys and lockfile **`module`** fields use a **repository path** (lowercase):

- **`github.com/<owner>/<repo>`** — repository root (`path` empty).
- **`github.com/<owner>/<repo>/<p1>/<p2>/...`** — subdirectory package inside the repo.

- **`library/<id>`** is a saved package with a 32-hex ID. Its pin is the 64-hex payload object digest in the Registry. The cache key uses the full `agentpack-library:<id>@<commit>` URL.

Optional **`@ref`** may appear in human input; identity and `cache_key` always use the **resolved commit SHA**, not branch or tag names.

### `agentpack.toml`

| Section | Role |
| --- | --- |
| **`[dependencies]`** | Direct dependencies only. Each key is a **module id**; values are **`""`**, a **short string** (branch/tag/ref), or a **table** (`branch`, `tag`, `commit`, `version` for semver against tags, etc.). |
| **`[modes.<name>]`** | Project-local staging presets. Use **`base = "all" | "none"`** plus **`enable = [...]`** / **`disable = [...]`** selectors such as **`package:...`**, **`package-path:...:...`**, **`mcp:...`**, and **`.agents:...`**. |
| **`[mcp.servers.<name>]`** | Project-level MCP server definitions. Each key under **`[mcp.servers]`** is a server name; values are tables with **`command`**, **`args`** (string array), **`env`** (string map) for a local server, or **`url`**, **`type`** (`http`, `sse`), **`headers`** (string map) for a remote one (`agentpack mcp add --url/--type/--header`), plus optional **`cwd`** and **`disabled`** (bool). Merged with plugin `mcp.json` files and **`.agents/mcp.json`** during **`sync`**, then written to every harness staging directory. |

Transitive dependencies come **only** from a **`agentpack.toml`** (dependencies table) **inside** an fetched package cache root. There is no implicit scratchpad: **`add`** edits the project manifest; **`lock`** / **`sync`** (when dependencies are non-empty) recompute **`pack.lock`**.

### Golden rules for **`add <spec>`**

Resolution order (network/local):

1. **`https://github.com/…`** — tree or blob URL; the **directory** containing **`SKILL.md`**, a plugin manifest, or a marketplace manifest is fetched; the module id is derived from **owner / repo / in-repo path**.
2. **`owner/repo`** — tries **`$AGENTPACK_HOME/local/<owner>/<repo>`** first (copy); else **GitHub** at **repo root**.
3. **`owner/repo/p1/p2/...`** — tries **`local/…/full/slash/spec`** first; else **GitHub** with in-repo path **`p1/p2/...`**.
4. **Single segment** **`name`** — **`local/<name>`** only, or a cached **alias** to reuse a **`cache_key`** without network.

For a GitHub module without a lock entry, `add` resolves the ref afresh unless the spec supplies a full commit. Marketplace entries sharing a branch use the same head within that edit. If both GitHub API and Git transport fail, a fresh lookup fails even when the shared index holds an older commit.

5. **Filesystem path** (`./rel/dir`, `/abs/dir`) — the directory is copied to cache; an entry like **`name = { path = "rel/path" }`** is written to **`agentpack.toml`** where **`name`** is the directory basename and the path is relative to the project root. On **`lock`** / **`sync`**, path deps are always re-copied from source (content hash detects changes). **`sync`** will error on other machines if the path is missing and the cache slot is empty.

Duplicate content for the same **`owner` / `repo` / in-repo `path` / commit** hits the same **`cache_key`**. Plugins may expose **`.claude-plugin`**, **`.cursor-plugin`**, **`.codex-plugin`**, or any combination; layouts are normalized after fetch.

A repository root with **`.claude-plugin/marketplace.json`**, **`.cursor-plugin/marketplace.json`**, and/or **`.agents/plugins/marketplace.json`** is accepted when every catalog describes the same logical plugin name and at least one entry points to a local plugin directory inside the repository. Agentpack merges those per-harness source directories into one canonical cache package before classification. A marketplace containing multiple plugin names is not flattened; add the intended plugin source directory instead. Parent traversal and local sources that escape the marketplace root are rejected.

## Harness launch research summary

Claude Code layers configuration by **scope** (see [settings docs](https://code.claude.com/docs/en/settings)):

| Scope | Typical locations |
| --- | --- |
| **User** | **`~/.claude/settings.json`**, **`~/.claude.json`** (plus preferences, OAuth, MCP entries, and per-project UI state in the latter) |
| **Project** | **`.claude/settings.json`**, `.claude/settings.local.json`, **`CLAUDE.md`**, **`.mcp.json`** (MCP in project) |

Filesystem assets from the user profile (still loaded by Claude from **`$HOME`**):

- **`~/.claude/commands/`**, **`agents/`**, **`skills/`**, **`hooks/`**, etc.

Claude reads those directories **from home** for normal user scope. **`agentpack` does not copy** those trees into the staging bundle, so you do not get duplicate slash commands (e.g. `/code-tutor` and `/agentpack-bundle:code-tutor` for the same skill).

**`--plugin-dir`** is **additive** (see [plugins](https://code.claude.com/docs/en/plugins)).

**Precedence** for **settings** scopes: managed and CLI beat **local → project → user**. Copying user JSON into the bundle may affect how Claude treats **project-scoped** files **inside** that plugin path; your originals under **`~`** still exist.

OpenCode uses **`OPENCODE_CONFIG_DIR`**. Version 1 searches it in addition to native global and project scopes; version 2 uses it as its global config root. Agentpack preserves that setting, detects the selected major version and composes pack assets with native config and plugins. See the [OpenCode guide](../harnesses/opencode.md) for tested behavior.

Codex uses a **home root override** instead of an additive plugin dir. Official docs and source use **`CODEX_HOME`** for the user config root (default **`~/.codex`**) and still auto-discover user skills from **`$CODEX_HOME/skills`**. Codex plugin marketplaces are repo- or home-rooted **`.agents/plugins/marketplace.json`** files, so this is **not** equivalent to Claude’s additive **`--plugin-dir`** model.

OMP (`agentpack omp`, validated with Oh My Pi 18.14.0) uses additive **`--plugin-dir`**. Its staged plugin contains converted skills, commands, agents, native rules, MCP/LSP files and a generated hook extension. Leave `HOME`, `PI_CONFIG_DIR`, `PI_CODING_AGENT_DIR` and profile selection untouched: native credentials, settings and sessions stay owned by OMP. The normal launcher must retain native project discovery without copying `.agents/skills`. See [the OMP guide](../harnesses/omp.md) for hook timing, native device tools and conversion limits. Network-wide OMP settings live in the replicated `omp_settings` state.db table (sparse JSON rows); the gateway renders them to `$AGENTPACK_HOME/omp/settings.yml`, which launches pass as `--config` before the caller's own arguments. The schema is `rustlibs/harness_omp/settings-ui.json`.

Grok uses a **home root override** via **`GROK_HOME`**. The installed `grok 0.2.14` rejects **`--plugin-dir`** and **`--settings`**, even after login, so agentpack uses a durable per-project **`$AGENTPACK_HOME/projects/<hash>/grok-homes/<mode>/<generation>`**, writes pack plugin paths into its **`config.toml`** under **`[plugins].paths`**, and launches with **`GROK_HOME`** pointed there. Credentials are synchronized through **`$AGENTPACK_HOME/shared/grok/`** across projects. Grok still reads Claude-compatible user sources from the real **`~/.claude`**, so duplicate handling must account for both **`~/.grok`** and **`~/.claude`**.

**`agentpack agent`** runs the Cursor CLI with **`HOME=$STAGING/cursor-home`**. **`$HOME/.cursor/commands`** (etc.) symlink into the staged **`pack.lock`** tree. **`agentpack`** also sets **`CURSOR_CONFIG_DIR=$HOME/.cursor`** on the child process. Cursor workspace trust still uses **`CURSOR_DATA_DIR`**; when it is unset, **`agentpack`** points it at real **`~/.cursor`** so trust state survives staging rebuilds. To keep shell tools working inside the staged HOME, agentpack also bridges **`CARGO_HOME=~/.cargo`**, **`RUSTUP_HOME=~/.rustup`**, and **`DOCKER_CONFIG=~/.docker`** unless the user already set them.

The Cursor CLI also reads workspace **`.cursor/`** for some features; behavior may combine configured **`CURSOR_CONFIG_DIR`**, **`--workspace`**, and **`CURSOR_DATA_DIR`** (workspace trust / projects).

Antigravity (`agy`) has no config-root override in the installed CLI and shares auth/settings with the desktop app under the user's real profile. agentpack therefore leaves **`HOME`** and **`~/.gemini`** untouched and exposes pack content as a workspace plugin: **`./.agents/plugins/agentpack-bundle`** is a copy of **`$STAGING/agy/agentpack-bundle`** (`agy` ignores symlinks). The copy carries its own **`.gitignore`**.

## What agentpack does

**Package storage.** Pin resolution uses `$AGENTPACK_HOME` and `$STAGING`. `sync` keeps materialized package trees outside the workspace. The Cursor launcher may add the workspace link and the Antigravity launcher the workspace copy described below; `eject` deliberately materializes content in the project. Pack agents are not installed into the user-global `~/.cursor` or `~/.claude` directories.

**Cursor `agent` subagents —** The bundled **`agent`** CLI resolves [subagents](https://cursor.com/docs/subagents) from **`resolve(--workspace)/.cursor/agents`** only (not from fake **`$HOME/.cursor/agents`** for that list). **Only `agentpack agent`** creates **`./.cursor/agents`** as a **symlink** into **`$STAGING/cursor/agentpack-bundle/agents`** (when the pack exposes agent markdown) and records the path in **`cursor-overlay.manifest`** under **`$AGENTPACK_HOME/projects/<hash>/`**. Bare **`agentpack sync`** and other launchers (**`claude`**, **`opencode`**, **`codex`**, **`grok`**, **`agy`**) leave the workspace alone and clean up any prior **`./.cursor/agents`** symlink from a previous **`agent`** run. If **`./.cursor/agents`** already exists as a **directory** or **file**, **`agentpack agent`** leaves it alone and logs a warning. Add **`./.cursor/agents`** (or **`.cursor/agents`**) to **`.gitignore`** if you do not want the symlink in version control.

**Project `./.agents/` ([dot-agents](https://github.com/dot-agents/dot-agents)-style)** — Optional. After pack content is staged, **`sync`** merges shared content into harness trees under **`$STAGING`** only where native discovery is unavailable. Claude receives shared **`skills/`**, **`agents/`**, **`commands/`**, **`rules/**/*.mdc`**, **`hooks/`**, and **`CLAUDE.md`** in its bundle. Codex natively scans **`.agents/skills`** from the launch CWD through the repository root, so agentpack **must not copy shared project skills into staged `CODEX_HOME/skills`**; doing so creates duplicate skill entries. Codex still receives converted **`agents/`** / **`commands/`**, top-level **`AGENTS.md`**, and the optional **`codex/`** subtree. **Cursor, OpenCode, and Antigravity are excluded** — they natively discover workspace-scoped customization, and merging into their staging would duplicate content. The workspace entries agentpack may add are **`./.cursor/agents`** (only when launching via **`agentpack agent`**) for Cursor subagents and **`./.agents/plugins/agentpack-bundle`** (only when launching via **`agentpack agy`**) for Antigravity pack content. Bare **`agentpack sync`** and the other harness launchers write neither; they remove a stale Cursor link and leave the Antigravity copy in place. Set **`AGENTPACK_DOT_AGENTS=0`** to skip agentpack's dot-agents merging; this does not disable a harness's own native project discovery.

1. **Cache** — **`add`**, **`lock`**, and **`sync`** populate **`$AGENTPACK_HOME/cache/<cache_key>/`**.  
2. **Index** — **`$AGENTPACK_HOME/cache/index.db`** stores metadata (`kind`: `skill` | `plugin`) and shorthand **aliases** → `cache_key`.
3. **Artifact conversion** — **`sync`** parses supported markdown artifacts from cached pack content and re-renders them per target harness instead of copying frontmatter blindly:
   - **Commands**: Cursor plain markdown, OpenCode markdown frontmatter, Claude command/skill frontmatter, Codex skill fallback.
   - **Agents**: Claude / OpenCode / Cursor agent markdown frontmatter, Codex skill fallback.
   - **Skills**: skill frontmatter normalized and rendered as target skills.
   - **Rules**: Cursor and Antigravity rules are preserved as rules; other harnesses get a best-effort skill fallback with original rule scope noted when the target lacks first-class rule files.
   - **Sources**: the default component directories plus the `skills` / `commands` / `agents` / `rules` paths the plugin manifests declare (`staging.PackageFiles`); declared paths and links under component directories are followed only inside the package. A converted item whose skill name is taken becomes `<name>-command` / `-agent` / `-rule` (`staging.ConvertedNames`); `sync` and `preflight` share both. Frontmatter that is not valid YAML is read key by key.
   - **Hooks**: read from `hooks/hooks.json` and each manifest's `hooks` field, in Claude Code's or Cursor's format; each harness gets the dialect published for it (`hooks.Bundle.ForTarget`). An unknown event, an event the target lacks, an unsupported handler type or an unreadable hook file is skipped with a warning and never fails the package.
   - **Fail soft**: one item of a package that cannot be staged is skipped with a warning that names it; the rest of the package is staged.
4. **Claude bundle** — **`sync`** rebuilds **`$STAGING/plugins/agentpack-bundle/`** with **`.claude-plugin/plugin.json`** and:
   - **Packages:** target-specific converted markdown artifacts plus raw Claude support dirs (`hooks`, `matchers`, `core`, `examples`, `utils`), filtered through the selected **mode**.
   - **MCP:** merged `mcp.json` written to bundle root (see MCP merge below).
4a. **Claude attribution overlay** — **`agentpack` does not redirect `CLAUDE_CONFIG_DIR`**. Claude Code (verified against the v2.1.119 bundle) namespaces both the macOS keychain service name (`Claude Code-credentials-<sha256(CLAUDE_CONFIG_DIR)[:8]>`) and the file fallback (`$CLAUDE_CONFIG_DIR/.credentials.json`) by `CLAUDE_CONFIG_DIR`. Pointing it at per-project staging would forget login on every project switch, mode switch, and macOS reboot. Instead, **`sync`** writes **`agentpack-settings.json`** inside the selected staged bundle with attribution and MCP settings, and the launcher passes inline **`claude --settings JSON`** which loads as **`flagSettings`** scope (precedence above `user` / `project` / `local`). Claude continues to read the user's real **`~/.claude.json`**, **`~/.claude/settings.json`**, and the user-global keychain entry.
5. **OpenCode root** — **`sync`** rebuilds **`$STAGING/opencode/`**:
   - **Native sources:** OpenCode 1 and 2 read their global, project and custom files directly. User credentials are not copied into generated settings.
   - **Overlay:** converted pack commands / agents / skills / rules written into OpenCode’s supported markdown locations.
   - **MCP and LSP:** generated config contains pack definitions that do not replace native names; a separate config is supplied as launch content when user files occupy the config root.
6. **Codex home** — **`sync`** builds a verified, private home generation per project and mode, then atomically publishes its path under **`$AGENTPACK_HOME/projects/<hash>/codex-generations/`**:
   - On Windows, the first publish establishes the mode's short temp directory. Later launches use that directory even if the gateway and the interactive shell inherit different temp paths.
   - **Optional:** seeds from **`~/.codex/`** (`config.toml`, `skills`, `themes`) so user config still works when **`CODEX_HOME`** is redirected. The Codex CLI stores OAuth/API material in **`auth.json`**, a direct OS keyring entry, or an age-encrypted **`secrets/codex_auth.age`** file with its passphrase in the OS keyring; both keyring account names depend on the canonical **`CODEX_HOME`** path. On Windows, Codex's Rust keyring stores UTF-16LE passwords under **`<account>.<service>`** credential targets. Agentpack links each staged **`$STAGING/codex-home/auth.json`** to a shared source: it uses **`~/.codex/auth.json`** when present, otherwise materializes the native encrypted or direct keyring credential into **`$AGENTPACK_HOME/shared/codex/auth.json`**. The staged **`config.toml`** forces **`cli_auth_credentials_store = "file"`** so every project shares refresh-token updates through the same file.
   - **MCP OAuth:** staged **`.credentials.json`** is a hardlink to the project-scoped durable store when possible, or a regular copy when staging crosses filesystems. Codex rejects symlinks for this file. Agentpack records a baseline and reconciles additions, refreshes, and deletions under the shared **`mcp-oauth-locks/`** file lock after launch and before staging reset. Staged config forces **`mcp_oauth_credentials_store = "file"`** so authenticated MCP servers survive `add`, `sync`, staging rebuilds, and temp-directory cleanup without sharing credentials across projects.
   - **History:** staged **`sessions/`**, **`archived_sessions/`**, and **`history.jsonl`** link to the native **`~/.codex/`** paths; staged config defaults **`sqlite_home`** to **`~/.codex`** unless the user configured it explicitly.
   - **Overlay:** portable pack content is rendered into Codex **skills** under **`$STAGING/codex-home/skills/`**. Full Claude plugins are **not** translated into Codex plugin marketplaces.
   - **MCP:** merged `mcp.json` written to Codex home (see MCP merge below).
7. **Cursor staging** — **`sync`** rebuilds **`$STAGING/cursor/`** as a [Cursor plugins](https://cursor.com/docs/reference/plugins) layout, then builds **`$STAGING/cursor-home/`** as a **fake `HOME`** for the CLI:
   - **Plugin / pack tree:** **`$STAGING/cursor/.cursor-plugin/marketplace.json`**, **`$STAGING/cursor/agentpack-bundle/.cursor-plugin/plugin.json`**, plus **`commands/`**, **`agents/`**, **`skills/`**, **`rules/`**, **`hooks/`**, **`assets/`**, **`scripts/`**, **`mcp.json`** when present.
   - **Fake `HOME`:** **`$STAGING/cursor-home/.cursor/`** symlinks pack dirs and (when present on disk) **`cli-config.json`**, **`machineid`**, **`agent-cli-state.json`**, **`argv.json`**, **`ide_state.json`**, **`mcp.json`**, **`User/globalStorage`**. **macOS:** symlink **`~/Library/Application Support/Cursor`** → **`$HOME/Library/.../Cursor`**. **Linux:** **`~/.config/Cursor`** and **`~/.local/share/Cursor`**. **Windows:** **`%USERPROFILE%\\AppData\\Roaming\\Cursor`**.
   - **Optional:** copies **`cli-config.json`** and **`mcp.json`** from **`~/.cursor/`** into **`$STAGING/cursor/`** when user-settings seeding is enabled. User **`agents/`**, **`commands`**, and similar are not merged from **`~/.cursor`** into the pack tree.
   - **Workspace subagents symlink:** **`./.cursor/agents`** → staged pack **`agents/`** (created **only by `agentpack agent`**; other launchers and bare **`sync`** clean up any stale symlink). **`cursor-overlay.manifest`** tracks agentpack-owned overlay paths for safe cleanup (symlinks/files only — never deletes a real directory).
   - **Migration:** older **`cursor-overlay.manifest`** entries under **`$AGENTPACK_HOME/projects/<hash>/`** are still removed at the start of **`sync`** when present.
8. **Grok home** — **`sync`** refreshes **`$AGENTPACK_HOME/projects/<hash>/grok-homes/<mode>/<generation>/`** and rebuilds **`$STAGING/grok/agentpack-bundle/`**:
   - **Optional:** seeds from **`~/.grok/`** (`config.toml`, `skills`, `agents`, `commands`, `plugins`) so user Grok config still works when **`GROK_HOME`** is redirected.
   - **Auth:** imports existing real **`~/.grok/auth.json`** and **`mcp_credentials.json`** or credentials from another project home on first use. Before and after each launch, it synchronizes credentials with **`$AGENTPACK_HOME/shared/grok/`** so logins and token refreshes work across projects and restarts.
   - **History:** staged **`sessions/`** links to native **`~/.grok/sessions/`** so agentpack and direct Grok launches share durable resume history.
   - **Overlay:** converted pack content is rendered into **`$STAGING/grok/agentpack-bundle`** with root **`plugin.json`**. Staged **`plugins/agentpack-bundle`** is a symlink to that bundle, and staged **`config.toml`** lists **`agentpack-bundle`** in **`[plugins].enabled`**. Grok trusts plugins under **`GROK_HOME/plugins/`**, but it only registers their skills when the plugin is named in **`[plugins].enabled`**. A **`[plugins].paths`** entry stays disabled and does not register skills.
   - **MCP:** merged MCP is written as Grok-native **`[mcp_servers]`** TOML in staged **`config.toml`**.
   - **Hooks:** not staged — and empirically *cannot* be, in isolation. Grok 0.2.14's `hooks.json` is Claude-compatible (native tool-name matcher), but `grok inspect --json` confirms it reads global hooks from the **real `~/.grok/hooks`** (hardcoded — a redirected **`GROK_HOME`** is honored for `config.toml`/MCP but **not** for hook discovery); `[plugins].paths` bundle hooks load `enabled: false` (need interactive trust), and the only alternative — `grok plugin install --trust` — writes into the user's real `~/.grok/installed-plugins`, which **agentpack never runs**. Since agentpack only writes to its staging dir and never touches the real `~/.grok`, no isolated, headless path to load grok hooks exists; `hook_support` stays `Unsupported`.
9. **Antigravity staging** — **`sync`** rebuilds **`$STAGING/agy/agentpack-bundle/`** with root **`plugin.json`**, plus **`skills/`** (pack commands are staged here too, since `agy` never loads a plugin's `commands/`), **`agents/`**, **`rules/`**, **`hooks/`**, and **`mcp_config.json`** when present.
   - **Workspace plugin copy:** **`./.agents/plugins/agentpack-bundle`**, written **only by `agentpack agy`** and left in place by other launchers and bare **`sync`**. It is built in a **`.agents/.agentpack-bundle-*`** directory (not a project input) and renamed into place, with **`.gitignore`** (`*`) and the **`.agentpack-overlay`** marker naming the staged bundle it came from; the fast launch path requires that marker to name the current bundle. Agentpack replaces a marked copy, a link (what older versions wrote) or an unmarked copy recorded in **`agy-overlay.manifest`**; anything else is left alone with a warning. **`eject`** replaces the copy with a plain one and forgets the record.
   - **Hooks:** rendered by `rustlibs/harness_agy/` as **`hooks.json` at the plugin root** in Antigravity's own shape (`{"agentpack": {"PreToolUse": [{"matcher": "*", "hooks": [...]}], "SessionStart": [...]}}`), every entry an `agentpack hook-exec dispatch --target agy` call. Antigravity reads a native plugin's hooks only from `<plugin>/hooks.json`; the raw `hooks/` directory is not copied for agy. Events: SessionStart, PreToolUse (also PermissionRequest), PostToolUse, Stop, and UserPromptSubmit as PreInvocation (degraded); others are skipped with a warning. `agy plugin validate` reports them as processed (1.3.4). Nothing is written to `~/.gemini`; whether a session fires a workspace plugin's hooks is only observable in a session.
10. **Launchers**
   - **`agentpack claude`** runs **`claude`** with **`--plugin-dir`** pointing at **`agentpack-bundle`** and **`--settings`** containing inline JSON from the selected bundle's **`agentpack-settings.json`**. **`CLAUDE_CONFIG_DIR`** is **never** set so the user's keychain login (`Claude Code-credentials`) is reused as-is across all projects.
   - **`agentpack opencode`** preserves the native config root for OpenCode 1 and 2.
   - **`agentpack codex`** runs **`codex`** with **`CODEX_HOME`** set to the published generation. It preserves the user's daemon setting and does not inject **`--no-daemon`**. Running launches hold a lease on their original generation; retired daemons with loaded threads remain available. Unused retired daemons are stopped and their homes removed during later syncs or launches. Explicit **`agentpack codex login`** uses an isolated temporary home so an interrupted login cannot revoke the current staged credential; successful credentials are installed into the durable source. CLI **`logout`** and interactive **`/logout`** remove the durable credential and record a logout marker.
   - **`agentpack grok`** runs **`grok`** with **`GROK_HOME=$AGENTPACK_HOME/projects/<hash>/grok-homes/<mode>/<generation>`** and injects **`--cwd <workspace-root>`** when absent. It does **not** pass **`--plugin-dir`** or **`--settings`** for `grok 0.2.14`.
   - **`agentpack agent`** runs Cursor Agent with **`HOME=$STAGING/cursor-home`**. **`--workspace`** defaults to the **current working directory** (where you invoked `agentpack`) — *not* the pack root (`project_root`), which in a monorepo may be a parent where `agentpack.toml` lives above the subproject you `cd`'d into. The workspace **`./.cursor/agents`** subagent overlay and Cursor's workspace-trust follow this same CWD; pass **`--workspace <path>`** to override. **`CURSOR_CONFIG_DIR`** is **`$HOME/.cursor`** under the fake home. **Workspace trust** uses **`$CURSOR_DATA_DIR/projects/<slug>/.workspace-trusted`**; **`agentpack`** sets **`CURSOR_DATA_DIR`** to **real `~/.cursor`** when unset so trust state is not lost when **`$STAGING`** is recreated. **`agentpack` itself writes nothing to `~/.cursor`** — Cursor manages its own workspace trust *and* MCP approvals there (MCP servers are auto-allowed under **`--trust`** / **`--force`** headless, or approved once interactively and persisted by Cursor). It also preserves **`CARGO_HOME`**, **`RUSTUP_HOME`**, and **`DOCKER_CONFIG`** from the real home unless those env vars are already set. For a **stable** staging path when your OS rotates temp dirs, set **`AGENTPACK_STAGING_ROOT`**. The Cursor Agent CLI binary is **`cursor-agent`** (default; override with **`CURSOR_AGENT_PATH`**) — not `agent`, which collides with other tools (e.g. Grok ships an `agent` binary). Cursor’s **`cursor-agent`** only accepts **`--trust`** with **`--print`** / headless; **`agentpack`** prepends **`--trust`** automatically in that case.
   - **`agentpack agy`** runs **`agy`** with **`--add-dir <cwd>`** when absent (the current working dir where you invoked `agentpack`, **not** the pack root — same CWD rule as Cursor `--workspace`; the **`./.agents/plugins/agentpack-bundle`** copy follows it) and leaves **`HOME`** / **`~/.gemini`** untouched.

**MCP merge pipeline** — after pack content and **`.agents/`** overlay are staged, **`sync`** collects MCP server definitions from three sources (merge order; later wins on same server name): **(1)** plugin definitions (plugins sorted by `cache_key`, filtered through the selected **mode**; per plugin: root **`mcp.json`**, root **`.mcp.json`**, then **`mcpServers`** of `.codex-plugin/plugin.json`, `.cursor-plugin/plugin.json`, `.claude-plugin/plugin.json` as a path, an inline map or an array; a file may wrap its servers in `mcpServers` or be the bare map), **(2)** manifest **`[mcp.servers]`**, **(3)** **`.agents/mcp.json`**. The merged result is written in each harness's native format: Claude/Cursor JSON **`mcpServers`**, OpenCode **`opencode.json`**, Codex/Grok **`[mcp_servers]`** TOML, and Antigravity plugin **`mcp_config.json`** using **`serverUrl`** for remote servers. A plugin server that names **`${CLAUDE_PLUGIN_ROOT}`**, **`${CURSOR_PLUGIN_ROOT}`** or **`${PLUGIN_ROOT}`** gets one whole, mode-filtered copy of its package under **`$STAGING/plugin-roots/<cache_key[:16]>/`**, and every harness's config names that copy; the cache entry is never handed to a server, and `pack.lock` keeps the definition as published. For the **Cursor fake HOME**, the merged pack `mcp.json` is further merged with the user’s real **`~/.cursor/mcp.json`** (user entries win on conflict) so agentpack-managed servers coexist with user-defined ones.

After staging, **`sync`** verifies that **skill directory names** under **`bundle/skills/`** and **`.md` file stems** under **`bundle/commands/`** and **`bundle/agents/`** do not **also** appear under **`~/.claude`** or **`~/.grok`** user roots. If they do, the staged pack copy is removed so the user install wins.

Overlay order for staged roots: user config copies first, then **plugins** (by `cache_key`), then **bare skills**, then **project `./.agents/`** — **later layers win** on the same relative path inside `agents`, `commands`, `skills`, etc.

**`~/.claude.json`**, **`~/.config/opencode/opencode.json`**, **`~/.codex/config.toml`**, **`~/.codex/auth.json`**, **`~/.grok/config.toml`**, **`~/.grok/auth.json`**, and files under **`~/.cursor`** may contain sensitive settings or session state. These are copied or linked into staging and durable agentpack homes to preserve user config when harness roots are redirected; Codex keychain bridging can materialize a shared **`$AGENTPACK_HOME/shared/codex/auth.json`** file, Grok credentials are synchronized through **`$AGENTPACK_HOME/shared/grok/`**, and project-scoped Codex MCP OAuth tokens are stored under **`$AGENTPACK_HOME/projects/<hash>/codex-mcp-oauth/`**.

### Skill shadowing

A full plugin at repo path **`P`** (same **`owner` / `repo` / `commit`**) shadows **skills** whose path is **`P`** or under **`P/`**. Empty **`P`** shadows all skills for that repo at that commit.

### Attribution defaults

**`sync`** force-disables AI attribution (Co-Authored-By trailers, "Generated with X" footers) in every staged harness so projects do not pick up agent credit lines unintentionally. The user's real **`~/.claude`**, **`~/.codex`**, **`~/.cursor`**, and **`~/.config/opencode`** are never modified — only the staged copies under **`$STAGING`** and the selected staged Claude bundle's **`agentpack-settings.json`** (loaded inline via **`--settings`**). Set **`AGENTPACK_KEEP_ATTRIBUTION=1`** to preserve the user's existing values.

| Harness | Staged file | Forced setting |
| --- | --- | --- |
| Claude Code | **`<selected bundle>/agentpack-settings.json`** (passed via inline **`claude --settings JSON`**) | **`attribution.commit = ""`**, **`attribution.pr = ""`**, **`includeCoAuthoredBy = false`** ([docs](https://code.claude.com/docs/en/settings)). Loads as **`flagSettings`** scope so it overrides user/project/local. **`CLAUDE_CONFIG_DIR`** is intentionally **not** set — that env var hashes into the keychain service name, so any per-project value would forget login on every project switch. |
| Codex | **`<published generation>/config.toml`** | Legacy **`commit_attribution`** stripped (removed in modern Codex versions; avoids unrecognized setting errors). |
| Cursor | **`$STAGING/cursor/cli-config.json`**, **`$STAGING/cursor-home/.cursor/cli-config.json`** | **`attribution.attributeCommitsToAgent = false`**, **`attribution.attributePRsToAgent = false`** ([docs](https://cursor.com/docs/cli/reference/configuration)) |
| OpenCode | **`$STAGING/opencode/opencode.json`** + **`agentpack-no-attribution.md`** | OpenCode has no first-class attribution setting (sst/opencode#919, sst/opencode#1135 — both auto-closed inactive). agentpack writes a system-prompt file and adds it to **`instructions[]`** as a best-effort prompt-level instruction. |
| Grok | **`$STAGING/grok-home/AGENTS.md`** | No verified first-class attribution-off setting in `grok 0.2.14`; agentpack stages prompt-level guidance only and does not modify real **`~/.grok`**. |
| Antigravity | **`$STAGING/agy/agentpack-bundle/rules/agentpack-no-attribution.md`** | No verified first-class attribution-off setting; agentpack stages an always-apply plugin rule as prompt-level guidance only. |

For Cursor specifically, **`$STAGING/cursor-home/.cursor/cli-config.json`** is materialized as a **real file** (not a symlink to **`~/.cursor/cli-config.json`**) so writes from agentpack do not bleed back into the user's real Cursor profile.

### Environment

| Variable | Meaning |
| --- | --- |
| **`AGENTPACK_HOME`** | User agentpack root (`cache/`, `local/`, `projects/`, `index.db`). Overrides XDG / OS defaults. |
| **`AGENTPACK_STAGING_ROOT`** | Staging root override (default: `temp_dir()/agentpack-<hash>`; on macOS `$AGENTPACK_HOME/staging/agentpack-<hash>`). |
| **`AGENTPACK_REQUIRE_VERIFIED`** | Set to **`1`** / **`true`** / **`yes`** to make **`sync`** and launchers refuse a lock that has packages without a `content_hash`. Default: stage them with a warning. |
| **`AGENTPACK_FULL_VERIFY`** | Set to **`1`** / **`true`** / **`yes`** to hash every cache entry on every launch, including launches that skip the sync. |
| **`AGENTPACK_KEEP_ATTRIBUTION`** | Set to **`1`** / **`true`** / **`yes`** to keep AI attribution settings (Co-Authored-By trailers, "Generated with X" footers) in staged harness configs. Default: drop attribution (see below). |
| **`CLAUDE_CODE_PATH`** | Path to the **`claude`** binary. |
| **`OPENCODE_PATH`** | Path to the **`opencode`** binary. |
| **`CODEX_PATH`** | Path to the **`codex`** binary. |
| **`CURSOR_AGENT_PATH`** | Path to the **`cursor-agent`** binary. |
| **`GROK_PATH`** | Path to the **`grok`** binary. |
| **`AGY_PATH`** | Path to the **`agy`** binary. |

### Portable environments

**DefinitionRoot** holds **`agentpack.toml`** / **`pack.lock`**. **WorkspaceRoot** is the checkout (`.agents/`, overlays). Legacy **`--project-root`** alone keeps them equal. Prefer **`--env <name|path>`** or **`--definition-root`** + **`--workspace`**, or **`agentpack env use|bind <ref> --project <checkout>`** (binding under **`$AGENTPACK_HOME/projects/<hash>/environment.toml`**). Invalid **`--env`** fails (no fallthrough). Environments may live under **`$AGENTPACK_HOME/environments/<name>/`**. **`agentpack preflight`** is the pure offline check (no lock/cache/staging/repo writes); optional **`contract.json`**, ambient skill shadow findings, exit codes **`0/2/3/4/5`**. **`agentpack probe`** writes native observation receipts (Claude plugin/skill presence and Codex 0.159.2 static skill discovery; explicit controlled_projection scope, other supported Codex versions runtime-only). **`agentpack support export`** writes a redacted capsule. **`env restore`** is frozen (cache + staging, no lock rewrite); it publishes a new generation while a running launch keeps its original one. **`--strict-external`** refuses Cursor/Agy workspace overlays; Claude and OpenCode are the validated no-checkout-write adapters. See **`docs/src/concepts/environments.md`**.

### Project package routes

The gateway reads the project definition for the requested `directory`. Package writes use the same definition lock and mirror as installs, and reload affected agents when idle.

| Request | Result |
| --- | --- |
| `POST /api/packages/latest` with `{directory, refresh}` | `{packages: [{module, state, pin}]}` for eligible direct GitHub dependencies. A check compares the installed commit with the last change to the package folder. Both `current` and `behind` report the branch head as `pin`. Only a failed lookup or an expired deadline yields `unknown` without a pin. Diverged or ahead commits are omitted unless ancestry confirms that the package is current. Explicit tags, version ranges, Library packages and local paths are omitted. The gateway stops starting requests after 20 seconds. It caches successful lookups in memory for 15 minutes, so another check can reuse completed work even after a timeout. Set `refresh` to bypass the cache. |
| `PATCH /api/packages` with `{directory, modules: [{module, pin}]}` | Applies the selected 40-hex commits together. Exact commits change in the manifest and lock. Branch entries keep following their branch. Returns `{installed: true, updated: [{module, commit}]}` from the saved lock. |
| `DELETE /api/packages` with `{directory, module}` | Returns `{undo}` after removing the dependency and its mode selectors. |
| `PUT /api/projects/settings` with `{directory, remove_mcp: [name, ...]}` | Returns one `{undo}` for the removed servers and their sign-in bindings. A binding remains active while another server uses its URL. |
| `POST /api/packages/undo` with `{directory, undo}` | Restores the removed entries and their pins. Returns `{installed: true}`. A missing or used ID, or an entry already back in the project, gives HTTP 409. |

The gateway keeps the last 20 removals per project in memory. Restarting it clears Undo. After a successful write, the app reads the selected project row again. With an in-repo pack, commit the edited files yourself.

### Global CLI flags

**`--project-root`**, **`--definition-root`**, **`--workspace`**, **`--strict-external`**, **`-q` / `--quiet`**, **`--no-progress`**.

### Commands (short)

- **`git identity list|add|default|delete`** and **`git bind|unbind|which`** — manage [Git identities](../concepts/git-identities.md) for agent sessions.
- **`init`** — write stub **`agentpack.toml`**, **v2** **`pack.lock`**, and ensure **`AGENTPACK_HOME`**. Fails if **`agentpack.toml`** already exists.
- **`env`** — **`init`**, **`use`**, **`unuse`**, **`list`**, **`status`**, **`export`**, **`import`**, **`restore`** for external definitions.
- **`preflight`** — pure offline environment report (`--agent`, `--json`, `--policy local|ci`, `--strict-external`).
- **`lock [--update] [--allow-unpinned-mcp]`** — resolve **`agentpack.toml`** and overwrite **`pack.lock`** with all packages (direct + transitive), a content hash for each, and the MCP server records.
- **`add <spec>`** — append module to **`[dependencies]`**, resolve, and save **`pack.lock`** (requires manifest; see golden rules). Staging is lazy: each launcher stages its own harness when the lock changed, running sessions affected by the change reload (a chat once idle with nothing queued or waiting, a terminal once its agent is idle; see `docs/src/guides/acp-sessions.md`), and **`sync`** stages every harness on request.
- **`remove <spec>`** — remove matching **`[dependencies]`** key, prune any mode selectors that target that module, resolve, and save **`pack.lock`**; staging is lazy, as for **`add`**. Accepts the same shapes as **`add`** where sensible (module id, **`owner/repo/path`**, GitHub **`tree`/`blob`** URL); picks the **`[dependencies]`** entry by walking parent paths for blob file URLs, like **`add`**.
- **`sync [--verify-only] [--repair]`** — verify the cache against **`pack.lock`**, fetch what is missing, and rebuild staging; recomputes **`pack.lock`** from the manifest when **`[dependencies]`** is non-empty. **`--repair`** re-fetches entries that fail verification.
- **`mcp add <name> --command <cmd> [--env K=V]... [--allow-unpinned] [-- <args>...]`** — add an MCP server to **`[mcp.servers]`** in **`agentpack.toml`**, and record it in **`pack.lock`**; staging is lazy, as for **`add`**.
- **`mcp remove <name>`** — remove an MCP server from **`[mcp.servers]`**; staging is lazy, as for **`add`**.
- Launches add global packages and servers below the project's own, in memory: **`pack.lock`** is never written. Each is checked (pins, download, content hash, staging) on the cold path only; see **`launch::global`** and the **[behavior](../concepts/mcp.md#global-servers-and-packages)**.
- **`mcp list`** — show all MCP servers (from manifest, plugins, **`.agents/mcp.json`** and global packages) with provenance.
- **`add <spec> --global [--owner <owner>]...`**, **`mcp add <name> ... --global [--owner <owner>]...`**, **`remove <name> --global`**, **`mcp remove <name> --global`**, **`update --global [<name>]`** — edit the [global packages](../concepts/mcp.md#global-servers-and-packages) through the local gateway; no project is read or written.
- **`extra sync-claude [--dry-run]`** — reconcile a project's **`.claude/skills`** and **`.agents/skills`** directories so a *local* skill authored under either one reaches both. Claude Code only discovers project-local skills under **`.claude/skills`**, while the dot-agents convention shares project-local content across every harness under **`.agents/skills`**; this command is unrelated to fetched pack content or **`$STAGING`**. A skill present on only one side is copied to the other; a skill present on both sides with differing content is reconciled toward whichever copy has the newer file modification time. **`--dry-run`** reports what would change without touching the filesystem.
- **`claude`**, **`opencode`**, **`codex`**, **`grok`**, **`agent`**, **`agy`** — refresh staging via **`sync`** (fast path when nothing changed) then exec with the staged harness roots (see Launchers).

### `agentpack.toml` sketch

```toml
name = "myproj"
version = "0.0.1"

[dependencies]
"github.com/anthropics/skills/skills/canvas-design" = { branch = "main" }
"github.com/anthropics/claude-plugins-official/plugins/hookify" = { branch = "main" }
mcp-retrieval = { path = "../mcp-retrieval" }

[modes.default]
base = "all"
disable = [ "package-path:github.com/someorg/heavy-pack:commands/noise.md" ]

[modes.design]
base = "all"
disable = [ "mcp:filesystem" ]

[mcp.servers.filesystem]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem"]

[mcp.servers.retrieval]
command = "uvx"
args = ["mcp-retrieval"]
env = { API_KEY = "sk-..." }
```

### `pack.lock` sketch (v3)

```toml
lockfile_version = 3

[meta]
name = "myproj"
version = "0.0.1"

[config]
disabled_plugins = []

[[packages]]
module = "github.com/anthropics/skills/skills/canvas-design"
direct = true
kind = "skill"
url = "https://github.com/anthropics/skills/tree/<40-hex>/skills/canvas-design"
owner = "anthropics"
repo = "skills"
path = "skills/canvas-design"
commit = "<40 hex>"
cache_key = "<64 hex>"
content_hash = "sha256-tree-v2:<64 hex>"

[[packages]]
module = "github.com/anthropics/claude-plugins-official/plugins/hookify"
direct = true
kind = "plugin"
url = "https://github.com/anthropics/claude-plugins-official/tree/<40-hex>/plugins/hookify"
owner = "anthropics"
repo = "claude-plugins-official"
path = "plugins/hookify"
commit = "<40 hex>"
cache_key = "<64 hex>"
content_hash = "sha256-tree-v2:<64 hex>"
name = "hookify"

[[mcp_servers]]
name = "filesystem"
source = "manifest"
launcher = "npm"
status = "pinned"
definition = "sha256:<64 hex>"
requested = "@modelcontextprotocol/server-filesystem"
package = "@modelcontextprotocol/server-filesystem"
version = "<exact version>"
integrity = "sha512-<base64>"
registry = "https://registry.npmjs.org"

[[mcp_servers]]
name = "retrieval"
source = "manifest"
launcher = "pypi"
status = "unpinned"
definition = "sha256:<64 hex>"
requested = "mcp-retrieval"
package = "mcp-retrieval"
reason = "PyPI version and hash resolution is not implemented"
```

### Limits

OpenCode is launched by replacing its config root, not by adding a plugin dir. **`agentpack agent`** rewrites **`HOME`** to **`$STAGING/cursor-home`** so **`$HOME/.cursor`** blends staged **`pack.lock`** symlinks with symlinks to your real Cursor credential/session files, while preserving **`CARGO_HOME`**, **`RUSTUP_HOME`**, and **`DOCKER_CONFIG`** for toolchain commands. Some auth may live in OS keychains or paths outside **`~/.cursor`**; those are not redirected. Codex is launched by replacing **`CODEX_HOME`** and currently only gets the **portable skill** subset of pack content; agentpack does **not** synthesize Codex plugin marketplaces from cached Claude plugins. Grok is launched by replacing **`GROK_HOME`** because the installed CLI does not accept additive **`--plugin-dir`**. Antigravity is launched without config redirection; pack content reaches it through **`./.agents/plugins/agentpack-bundle`**.
