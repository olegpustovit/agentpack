# agentpack

`agentpack` is a Rust CLI that pins **GitHub-hosted skills**, **plugin directories** (`.claude-plugin`, `.cursor-plugin`, and/or `.codex-plugin`), and single-plugin marketplace repositories for a project.

**Source of truth for what to install** is **`agentpack.toml`** at the repo root (direct dependencies, project-local modes, and MCP settings). **`pack.lock`** (v3; v2 still loads) lists every resolved **package** (direct and transitive from nested `agentpack.toml` files inside dependencies) with its pinned commit, `cache_key`, and a **`content_hash`** of its file tree, plus a record of what each staged **MCP server** runs. Both files live in the **project repo**.

All downloaded trees, the metadata index, and your **`local/`** mirror live under a **user-wide agentpack home** (see below)—not under a repo-local `.agentpack/` directory. Staging for harnesses still uses a **per-project temp** directory (on macOS `$AGENTPACK_HOME/staging/`, since macOS deletes temp files unused for three days; or **`AGENTPACK_STAGING_ROOT`**). Rebuilds publish a verified `modes/<mode>-g-<id>/` generation through `modes/<mode>.current`; running commands retain their original paths, so active launches do not block rebuilds. Every process that selects a generation holds a shared lease on it (`<generation>.lease`) until it exits; after publishing, `sync` removes fully built generations that no process leases and no launch or sync record names, so switching agents never rebuilds.

### Pre-release

**No backwards compatibility.** `agentpack` is pre-release: CLI behavior, lockfile shape, staging layout, env vars, and defaults may change without a migration period or deprecation window. Assume **breaking changes** between versions until a stable release is declared.

### Package and release requirements

The public repository owns the Rust library and the standalone `agentpack` CLI. Both `agentpack` and `ap` run the same package commands. Bare invocation prints help. Autocode consumes this library and owns the gateway, state replication, workers and apps. Keep package operations usable offline with Autocode absent.

Preserve both ICSE directories and all published tags, checksums and assets. Run `python3 evaluation/icse/run.py --binary /absolute/path/to/agentpack` against the packaged executable. Add `--trace` on Linux. Pure preflight reports outcomes without writing diagnostics to disk. Keep diagnostic redaction for other command failures.

Build locally. Never wait for GitHub to build. Use `make ci-full` for the package gate and `make release-check` for an isolated local archive. Test new behavior with the smallest relevant existing fixture. Keep each product's executable, library pins and installer independent.

Product GitHub releases (tags `v*`), when published, must begin with copyable, version-pinned install commands for every supported operating-system family: the shell installer for macOS/Linux and the PowerShell installer for Windows. Generate these commands in `scripts/rust-release.py` from the product tag so each release installs its own archives. Both installer scripts and `checksums.txt` must be attached to the same release, and release validation must fail if any command or asset declaration is removed.

Installer scripts must default to the user-owned `$HOME/.local/bin` directory on every platform. They may create that directory and replace the `agentpack` executable inside it, but must never edit shell startup files, change the current process environment, or persistently modify the user's `PATH`. `AGENTPACK_INSTALL_DIR` is the only supported destination override.

### Startup performance is a release requirement

Benchmark cold setup and verified warm launches before and after changing launch, staging, or fingerprint code. Keep reproducible benchmarks and measured results in the repository. On the Linux ARM64 reference host, `BenchmarkMaterializationHome` must stay below 1 ms, `BenchmarkCodexSetup/cold` below 20 ms, and `BenchmarkCodexSetup/warm` below 1 ms (medians of five repeated runs; 32 MiB history fixture). Investigate regressions before release; these are setup budgets, excluding harness startup and downloads.

Fingerprint only configuration and authored resources. Never recursively scan global chat histories, sessions, project runtime state, sockets, or logs merely because the launch workspace is the user's home. Preserve cache integrity checks, symlink validation, nonregular configuration rejection, and concurrent-launch validation when optimizing. See `docs/research/startup-performance.md` for the baseline and reproduction commands.

A launch stages only its own harness, so each harness returns to the generation its last launch built (`selectLaunchGeneration`); switching agents must not rebuild. Overlay harnesses (Cursor, Antigravity) keep the published path; so do launches after Cursor, whose workspace links the rebuild maintains.

A launch never waits for housekeeping whose cost depends on what else is on the machine: tidying the temp directory runs beside the agent.

Progress on a terminal is a spinner drawn with carriage returns and spaces only (no escape sequences, no color); anywhere else it stays plain timed lines. Anything written to the same stderr, including `log` output, clears the spinner line first.


### Code structure (contributor rule)

**Harness library operations live in `rustlibs/harness_<name>/`. Shared code lives in its subsystem. No forwarding aliases, no orphaned glue, and no tiny single-purpose packages.**

**Smallest complete change, and refactor as you go.** Solve the whole problem with the least new code. Delete or merge the duplicated, dead or wrongly placed code you find on the path of a change in that same change, behind a test that locks the behavior, rather than building beside it.

### Ecosystem-first implementation rule

Before adding custom parsing, matching, terminal, archive, retry, serialization, filesystem, or protocol machinery, check Rust's standard library and workspace dependencies, then focused maintained crates. Prefer a library when it removes meaningful code and preserves behavior. Lock that behavior with a test before replacing an implementation. The host uses gitoxide for Git protocol fallback. Its public CLI uses a product-owned global-option extractor to preserve arguments after the harness command and arguments protected by `--`.

All agentpack-owned terminal rendering is monochrome and terminal-agnostic: use the terminal's native foreground and transparent background instead of detecting or prescribing black/white. Do not add semantic ANSI colors, fixed foreground colors, or palettes that depend on a particular terminal theme; distinguish state with text, glyphs, borders, and emphasis.

- **Harness libraries** in `rustlibs/harness_<name>/` own native plans and format-specific renderers. The host launcher registry and process, filesystem and publication code live in `rustlibs/host/src/launch/`. Frozen staging and package verification live in `rustlibs/host/src/pm/frozen/`.
- **Library isolation.** The host loads pinned libraries by SHA-256 and ABI and carries bytes between them. Libraries never call each other. Keep each shared type at its canonical home and call the owner directly.

### Lockfile v2 and **`sync`**

- **The first implicit package install in a Git checkout creates a folded project pack** in `$AGENTPACK_HOME/environments/`. Use `ap pack eject` to write and stage the manifest and lock in the checkout.

- **`pack.lock`** with **`lockfile_version = 2`** stores **`[[packages]]`** only. Legacy **`[[skills]]`** / **`[[plugins]]`** sections are rejected. In-memory **`skills`** / **`plugins`** are derived views rebuilt from canonical packages after load.
- Lockfile output is canonical and sparse: optional fields such as package **`name`** are omitted when empty. Do not serialize placeholder values such as **`name = ""`**.
- **Rust v2 compatibility is mandatory.** `lockfile_version` and `disabled_plugins` are the canonical underscore keys emitted by Rust `v0.3.12`. The reader also accepts the erroneous `lockfile-version` spelling emitted briefly by an early build, but the writer always emits the canonical underscore spelling. Decoder implementation terms such as “strict mode” must never leak into CLI errors; unsupported fields are reported by name with a regeneration command.
- **`sync`** refreshes **`pack.lock`** from **`agentpack.toml`** only when **`[dependencies]`** is **non-empty**. With an **empty** dependency table, **`sync`** treats the existing lock as authoritative (manual edits, tests, or hybrid workflows).
- Run **`agentpack lock`** to force a full resolve from the manifest (requires **`agentpack.toml`**).
- **Lockfile v3 = v2 + `content_hash` per package + `[[mcp_servers]]`.** The reader accepts 2 and 3. The writer emits 3 as soon as a lock holds either addition and 2 otherwise, so a lock that was never re-locked stays byte-compatible with older binaries. `content_hash` carries an algorithm prefix (**`sha256-tree-v2:`**); an unknown prefix is rejected. A **`sha256-tree-v1:`** hash (a tree extracted without execute bits) in a project `pack.lock` is treated exactly like an absent `content_hash`: sync and launchers stage with the one-line warning "pack.lock has v1 content hashes; run `agentpack lock` to record v2", never rewrite the lock for it, and `AGENTPACK_REQUIRE_VERIFIED=1` refuses; `lock`/`add`/`remove`/`update` record v2 under the same pins. Library snapshots and older peers may still carry v1 and are read as they are.
- **Extraction keeps in-package links and execute bits.** A symbolic link in a GitHub archive whose target is a clean relative path inside the extracted tree is created as a link; any other link becomes an empty file. A file with any execute bit in the archive (or a path dependency's source) is cached `0755`, everything else `0644`, and staging keeps the bit, so hook and MCP scripts run by path.
- **`sha256-tree-v2`** hashes the materialized cache entry (after extraction and `NormalizePluginLayout`): every regular file and symlink, sorted bytewise by slash-separated relative path, each written as `kind 0x00 path 0x00 decimal-length 0x00 payload` with kind `f` (regular), `x` (any execute bit), or `l` (symlink; payload is the target, never followed). Directories, other permission bits, owners, and times are ignored. `docs/src/concepts/integrity.md` is the normative description. **Changing extraction or layout normalization changes the digest of existing packages and requires a new prefix**; `TestTreeDigestOfNormalizedPluginIsPinned` guards this.
- **A content hash is only recorded from bytes fetched in the same command**, never read off an existing cache entry. `lock`, `add`, `remove`, and `update` record one for every package and re-download any package that has none; `sync` and launchers record one only for packages they must download. A hash already in the lock for a `cache_key` always wins.
- **Every read of the cache for resolving or staging verifies it first.** `sync`, `lock` and the other explicit commands hash the content. A launch that rebuilds uses `cache.VerifyPackageIncremental`, which reuses a stamp from an earlier full check while the entry's metadata is unchanged; `AGENTPACK_FULL_VERIFY=1` turns that off. A stamp is never written for an entry modified within `racyMetadataWindow` of the check. A mismatch is a `cache.IntegrityError`: the command exits non-zero, nothing is staged, the entry is left as found, and the CLI prints expected/actual digests and the cache path as plain lines. Nothing heals silently. **`agentpack sync --repair`** re-fetches the pinned commit into a temporary directory, verifies it against the lock, replaces the entry, and reports it. Freshly downloaded content is verified before it enters the cache; a download that contradicts the lock is discarded.
- **"No content hash" means the key is absent.** A `content_hash` that is present but malformed, empty, or of an unknown algorithm is `lockfile.ErrContentHash`: every command refuses the lock and none rewrites it, `lock` included. `cache.CheckLockEntries` additionally refuses a content-hashed GitHub entry whose `cache_key` is not the key of its own owner/repo/path/commit (a hand-edited `commit`). All commands load the lock through `loadCheckedLock`.
- **`sync` and launchers never change the pins of an existing entry** (`commit`, `cache_key`, `content_hash`, `url`) and do not rewrite an unchanged lock. They still follow manifest edits (added or removed dependencies, a changed exact commit, changed path-dependency files) and print one `pack.lock: …` line per change. Only `lock` / `add` / `remove` / `update` / `sync --update-lock` re-resolve on purpose, and they report every pin they move. Only `lock` regenerates a lock it cannot parse, with a warning. A lock load error is never swallowed.
- **Staged content is recorded and checked.** Each rebuild writes `.staged.json` inside its selected staging generation with a SHA-256 per file of every harness root's `skills/`, `commands/`, `agents/`, `rules/`, `hooks/` and MCP config file. **`sync --verify-only`** hashes staging against it and fails naming each modified, added, or missing file; a plain **`sync`** reports the changed files it replaces (by type, size, and mtime). Hard links to the project's `./.agents/` are exempt. The launch fast path does not run this check.
- **Locks without content hashes still stage**, with a one-line warning on every `sync` and launch. **`AGENTPACK_REQUIRE_VERIFIED=1`** turns the warning into a refusal.
- **MCP records.** `lock`, `add` and `mcp add` write one `[[mcp_servers]]` record per merged server with `launcher` (`npm` / `pypi` / `docker` / `remote` / `command`) and `status` (`pinned` / `unpinned` / `unpinnable`). npm servers (`npx`, `bunx`, `pnpm dlx`, `yarn dlx`, `bun x`) are resolved to an exact version plus registry integrity, and staging rewrites the package argument to `pkg@<version>` for every harness. An unreachable registry fails the lock unless **`--allow-unpinned-mcp`** records `status = "unpinned"` with `allow_unpinned = true`; `add` keeps the package and leaves that server unrecorded with a warning. `sync` and launchers never contact a registry; a record applies only while its `definition` digest (command, args, URL — never env) matches. Supported `npx` servers can also carry a locked dependency tree. Other runners and unresolved npx trees pin only the top-level package or remain explicitly unpinned; see `docs/src/concepts/mcp.md`.
- Harness launchers (**`agentpack claude`**, **`opencode`**, **`codex`**, **`agent`**) stage and verify **only the selected harness**, suppress routine hook-rendering messages, and run a **fast pre-sync** when **`agentpack.toml`**, **`pack.lock`**, and **`./.agents/`** are unchanged since the last successful launch sync: they check staging and the cache layout and **skip** full lock resolve, re-download, and staging rebuild. Nothing is staged on that path, so the cache content is not hashed there: the launch digest includes a fingerprint of the cache entries' file metadata (path, type, permission bits, size, mtime, and on Unix inode and ctime, as in Git's index), and any visible change forces the full sync, which hashes. Every input identity (launch, materialized, synced, preflight's lock digest) is a digest of one `sync.Inputs`; a harness whose native configuration changes what is staged declares it in its `Harness.LaunchInputs` field. **`AGENTPACK_FULL_VERIFY=1`** hashes on every launch. Floating pins (branch / floating semver) therefore **do not advance** on launch alone — run **`agentpack sync`** or **`agentpack lock`** when you need **`pack.lock`** refreshed from the manifest.
- GitHub ref and tag lookups use **`index.db`**. Ordinary lookups reuse fresh entries, including exact tag names from the cached tag list. If REST fails, the embedded gitoxide client tries **`https://github.com/<owner>/<repo>.git`**. If both fail, `lock` (including `--update`), `sync` (including `--update-lock`) and `--plugin` catalog discovery may use stale metadata.
- `ap update` and `add` of a GitHub package with no lock entry require fresh resolution of floating refs, including for selected marketplace plugins and global installs. A full commit ID needs no ref lookup.
- **GitHub credentials** come from `GITHUB_TOKEN`, then `GH_TOKEN`, then `gh auth token --hostname github.com` (only when `gh` is on `PATH`; run once per process with a 5 s timeout; failure means anonymous, silently). The token is sent on REST requests and authenticated codeload; the Git-protocol fallbacks try anonymously first and retry with HTTP basic auth (`x-access-token`). When every source answers 401/403/404 the error says the repository may be private and suggests `gh auth login`, or, if a token was used, that the account may lack access. The token is never printed or logged.

## Test budgets

A slow test is a defect, and a test that repeats another costs every future run. These limits are requirements, enforced where the table says.

| Suite | Budget | Enforced by |
|---|---|---|
| One Rust host test | fails at 5 s; native contract under 2 s | `cargo t` and the native contract harness |
| One Rust test run | fails at 60 s of test time (compilation excluded) | `cargo t` |


- **Test each behaviour once at the cheapest level that can see it.** Use Rust tests for logic.
- **Use injectable time.** Advance the test clock for long waits. Point registries and upstreams at local fakes.
- **Use synthetic sign-ins.** Run each CLI and harness test with a temporary home, XDG directories, harness homes and Agentpack home.
- **Shard host tests.** Run `cd rustlibs && bash ../scripts/test-host.sh` or target a changed behavior with `cargo t -p ap-host NAME`.

## Reference

Behaviour reference that is not a contributor rule lives in [docs/src/reference/internals.md](docs/src/reference/internals.md): the `AGENTPACK_HOME` path table, module IDs, the `agentpack.toml` sections, `add` resolution, harness launch research, what each staging step and launcher does, attribution defaults, environment variables, commands, and the manifest and lockfile sketches. Read the matching section before changing that behaviour.
