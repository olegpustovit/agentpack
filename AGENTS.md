# agentpack

`agentpack` is a Rust CLI that pins **GitHub-hosted skills**, **plugin directories** (`.claude-plugin`, `.cursor-plugin`, and/or `.codex-plugin`), and single-plugin marketplace repositories for a project.

**Source of truth for what to install** is **`agentpack.toml`** at the repo root (direct dependencies, project-local modes, and MCP settings). **`pack.lock`** (v3; v2 still loads) lists every resolved **package** (direct and transitive from nested `agentpack.toml` files inside dependencies) with its pinned commit, `cache_key`, and a **`content_hash`** of its file tree, plus a record of what each staged **MCP server** runs. Both files live in the **project repo**.

All downloaded trees, the metadata index, and your **`local/`** mirror live under a **user-wide agentpack home** (see below)—not under a repo-local `.agentpack/` directory. Staging for harnesses still uses a **per-project temp** directory (on macOS `$AGENTPACK_HOME/staging/`, since macOS deletes temp files unused for three days; or **`AGENTPACK_STAGING_ROOT`**). Rebuilds publish a verified `modes/<mode>-g-<id>/` generation through `modes/<mode>.current`; running commands retain their original paths, so active launches do not block rebuilds. Every process that selects a generation holds a shared lease on it (`<generation>.lease`) until it exits; after publishing, `sync` removes fully built generations that no process leases and no launch or sync record names, so switching agents never rebuilds.

### Pre-release

**No backwards compatibility.** `agentpack` is pre-release: CLI behavior, lockfile shape, staging layout, env vars, and defaults may change without a migration period or deprecation window. Assume **breaking changes** between versions until a stable release is declared.

### Release requirements

A state migration or a wire-format change can break mesh compatibility. Publish it as a stable release or a development release with `make ship-dev` before deploying it to another machine. The pre-push hook warns about migrations pushed without a new product tag. A change to `ap-host` only goes through the hotfix lane below.

Use the owner's Apple Vault connection for every Apple signing and notarization task. A rollout request already carries that standing choice. Check for access on the build Mac and use it when available. Skip requests to repeat approval, enter prescribed wording, or paste credentials. If Vault has not supplied access, prepare what you can and report the signing blocker plainly. Use another authorized Mac if the usual build machine is offline.

**Never wait for GitHub to build (owner requirement).** GitHub only hosts release files. The fastest route to people comes first:

1. **App on the Macs, 1–2 minutes:** focused tests, then `scripts/with-apple.sh make app-hotfix` on the Mac mini. `make app-hotfix` does the same on Linux.
2. **Gateways:** `scripts/with-apple.sh make hotfix-rollout` in the foreground. It swaps every machine as soon as its build lands, then gates, tags and pushes in a detached job.
3. **Release:** `scripts/with-apple.sh make publish-release` on the Mac mini, once the tag is pushed. It builds all targets on our own machines, signs, notarizes, checks and uploads them through the GitHub API, updates the Homebrew cask, then cancels the workflow the tag started. `scripts/publish-release.sh --rehearse` runs the same steps unsigned and publishes nothing; run it only after changing a release script (3 min 37 s on 2026-12-23, against 22–30 minutes on GitHub, whose Mac runners are often not available; signing and notarization come on top).

The tag's workflow in `.github/workflows/release.yml` is the fallback for when the Mac mini cannot build or the chat lacks the Apple secret. Never start work that waits for it otherwise.

**Ship to machines locally, not through GitHub.** Updating the owner's machines never waits for GitHub Actions or a published release:

1. Commit, then `make ship-patch` (or `ship-dev`) for the version tag; a GitHub release is optional and never blocks the rollout.
2. `make dev-deploy` updates this machine and the public gateway on oracle-vm.
3. `make local-release HOSTS="olegs-mac-mini olegs-macbook-air"` cross-builds Rust archives for all four targets locally (Linux amd64 and arm64, macOS arm64, Windows amd64). It replaces `ap` on each SSH host and restarts its gateway. Windows hosts are updated through PowerShell over OpenSSH.
4. Confirm in System → Machines that no peer is named as offline or behind and none shows a `schema` mismatch (the list is silent when healthy). For a scripted check, `GET /api/library/replication/peers` shows each contact with a `schema_version` and no error. Pairing is implicit: allowed tailnet gateways pair within 30 seconds of discovery or on first contact. To re-enroll a peer removed in Machines, use `POST /api/library/replication/peers {"peer": NODE_ID}` with the local gateway secret from `network/node.json`.

### Hotfix lane

A fix to `ap-host` alone (no migration, no library change) reaches this machine in minutes and the mesh right after. Work in the live checkout on `dev`, the Rust product branch.

0. **Unblock first.** When a chat is stuck because its old `session-worker` predates a fix, `scripts/restart-worker-when-idle.sh SESSION` restarts that worker on the current binary as soon as its turn is idle, often with no code change at all.
1. **Test only what you touched:** `cd rustlibs && cargo t -p ap-host NAME...`. `cargo t` builds the replay libraries from this workspace and sets every missing `AGENTPACK_RUST_*`, so a replay runs instead of passing early (`AP_T_ALLOW_SKIP=1` restores skipping). Its 60 s limit counts test time, not compilation, and it holds a `scripts/build-slot.py` slot while it compiles. `make test` runs the host suite in shards of 20 cases and requires every replay on Linux. On macOS it keeps replays optional, because all of them take about 8 minutes more on the Mac mini and load pushes some past their 2 s budget (run them with `AP_T_ALLOW_SKIP= make test`). For the same reason, name unit tests rather than replays in the `TEST` of a rollout from the Mac mini, or the budget stops it. A push gated on a Mac therefore also needs a `make test` pass on Linux.
2. **`scripts/with-apple.sh make hotfix TEST="NAME..."`** builds this host with the `hotfix` profile (release without LTO, incremental) while those tests run and, once they pass, swaps `~/.local/bin/ap` and restarts the gateway. It rolls back to `ap.prev` unless the gateway is healthy within 90 s.
3. Commit, then **`scripts/with-apple.sh make hotfix-rollout TEST="NAME..."`**. Both sign the macOS `ap` with the release's identity, because macOS forgets its folder permissions when the signature changes and asks the person again. It builds each target in its own directory while those tests run (a failure stops the builds and swaps nothing), then swaps every `HOTFIX_HOSTS` machine (macOS, Linux and Windows swap scripts in `scripts/hotfix/`) as its build lands, each with the same health check and rollback: machines never wait for the full gate (owner requirement). `make gate` runs after that as the detached job `hotfix-gate` and decides only whether the commit is tagged and pushed. When it fails, the machines already run the change, so fix it and roll out again right away.

**The app has its own lane:** `scripts/with-apple.sh make app-hotfix` on the Mac mini builds the desktop app incrementally (under a minute warm), signs it and swaps it in there and on `APP_HOTFIX_HOSTS`; `make app-hotfix` on Linux swaps it in there. Only the app changes, not its gateway. People reopen the app to get it. Run `scripts/with-apple.sh` in the foreground, never under `scripts/detach.sh`: launchd starts detached jobs without the Vault variables. For a fix that touches both, `scripts/with-apple.sh make ship-fix TEST="NAME..." [FROM=host:path]` runs this lane beside the rollout, after the tests pass, first fast-forwarding from that remote's `dev` when given.

Once per machine, and after a toolchain change, `sh scripts/hotfix.sh prime` builds every target so later hotfixes rebuild incrementally (about 9 minutes cold on the Mac mini).

**Keep the gate small (owner requirement): iteration must be fast.** `ci-full` checks only what this repository changes. pxui is a pinned dependency with its own repository, so its gate (documentation tests, ABI, benchmarks) runs there before its pin moves here, never in an Agentpack gate, hook, rollout or release. Before adding a check to the gate, name the Agentpack bug it catches that no existing test does, and measure its time. A test that fails at random is a defect: fix or delete it in the change that meets it. Never hold a rollout or a report to the owner for the gate.

Each step prints one timed line. A gate can outlast an agent shell's 10-minute command limit, so start it with `scripts/detach.sh start NAME make gate` (a rollout starts its own, `hotfix-gate`) and block on `scripts/detach.sh wait NAME` (repeat while it exits 124) instead of polling a log. `make gate` is `ci-full` recorded by Git tree (`scripts/gate.sh`): a clean tree that already passed is not gated again, and the pre-push hook skips such a commit too. `scripts/ship.sh` (behind `make ship-patch`) stops at the first failure and never leaves a tag on the wrong commit. Heavy targets take one of `AP_BUILD_SLOTS` (default 2) machine-wide build slots. The pre-commit hook fixes trailing whitespace in fully staged files instead of rejecting the commit. GitHub is reached over HTTPS with `gh auth git-credential`; SSH to GitHub is refused on the Mac mini.

Product GitHub releases (tags `v*`), when published, must begin with copyable, version-pinned install commands for every supported operating-system family: the shell installer for macOS/Linux and the PowerShell installer for Windows. Generate these commands in `scripts/rust-release.py` from the product tag so each release installs its own archives. Both installer scripts and `checksums.txt` must be attached to the same release, and release validation must fail if any command or asset declaration is removed.

The pinned DB library bundles SQLite. The Rust host and native libraries build with Cargo. Linux release builds use the glibc 2.17 target through cargo-zigbuild. Publishing checks WAL and a real state exchange on macOS and both Linux targets first; Windows runs only in the release workflow, because no Windows machine is left in the mesh.

Before a Rust host release, run `python3 -u scripts/soak-rust-host.py --binary /path/to/candidate/ap` on the Mac mini. Use a candidate extracted with its published library pins. The script runs a gateway for 15 minutes in a loopback-only home and checks the first HTTPS requests against a fixture CA. The hosted release runs the short TLS gate against the packaged macOS ARM64 host.

Installer scripts must default to the user-owned `$HOME/.local/bin` directory on every platform. They may create that directory and replace the `agentpack` executable inside it, but must never edit shell startup files, change the current process environment, or persistently modify the user's `PATH`. `AGENTPACK_INSTALL_DIR` is the only supported destination override.

Headless model prompts and exact-response launch checks are optional local checks; account quotas or expired credentials must not block a release. `make publish-release` is the required validation for the package, installers and published assets; the release workflow repeats it as the fallback. Everything else runs locally through `make ci` and the Git hooks. Docs are not auto-published.

The Agentpack app is the interactive client for the gateway. Modes are edited with `ap mode list|show|create|delete|enable|disable|base`.

### Performance is a release requirement

- **Local first.** A screen draws saved data in its first frame and never waits for a network, disk or Git read. Loading and failure show only in the section they affect.
- **Nothing slow on the gateway thread.** No step over 50 ms. Reads that touch disk, Git or another machine run off it.
- **Idle costs nothing.** An idle agent sleeps. 150 idle chats use under 1 GB. The app stays within 50 MiB of physical footprint with 1,000 sessions. An unchanged frame allocates nothing.
- **Every stored byte has an owner and an end.** New data states who reads it and when it is deleted. Tool output over 2 KB never enters `state.db`.
- **Lists never do work per row.** No request, Git command or query for each item. A burst of 100 session changes takes at most four list requests.
- **Builds and tests stay fast.** A one-function gateway fix builds in 10 s, one test run takes under 60 s, one app frame test under 1 s.
- A change that breaks a limit is fixed or reverted. The limit is never raised to pass.

### Startup performance is a release requirement

Benchmark cold setup and verified warm launches before and after changing launch, staging, or fingerprint code. Keep reproducible benchmarks and measured results in the repository. On the Linux ARM64 reference host, `BenchmarkMaterializationHome` must stay below 1 ms, `BenchmarkCodexSetup/cold` below 20 ms, and `BenchmarkCodexSetup/warm` below 1 ms (medians of five repeated runs; 32 MiB history fixture). Investigate regressions before release; these are setup budgets, excluding harness startup and downloads.

Fingerprint only configuration and authored resources. Never recursively scan global chat histories, sessions, project runtime state, sockets, or logs merely because the launch workspace is the user's home. Preserve cache integrity checks, symlink validation, nonregular configuration rejection, and concurrent-launch validation when optimizing. See `docs/research/startup-performance.md` for the baseline and reproduction commands. Gateway idle cost (< 1% CPU, < 1 MB/s reads with no connected client) and streaming latency budgets are in `docs/research/web-performance.md`; profile with the local-only `/api/debug/pprof/` route before changing event, registry or persistence loops.

A launch stages only its own harness, so each harness returns to the generation its last launch built (`selectLaunchGeneration`); switching agents must not rebuild. Overlay harnesses (Cursor, Antigravity) keep the published path; so do launches after Cursor, whose workspace links the rebuild maintains. Registry objects are content-addressed: `registry.memoized` validates each once per process while its replicated conflict position holds, because index reads run on every Library request and a peer's proxied read must finish well inside the gateway's limits.

A launch never waits for housekeeping whose cost depends on what else is on the machine: tidying the temp directory runs beside the agent.

Progress on a terminal is a spinner drawn with carriage returns and spaces only (no escape sequences, no color); anywhere else it stays plain timed lines. Anything written to the same stderr, including `log` output, clears the spinner line first.

Terminal output buffers must be bounded by bytes rather than PTY read count. Keep a regression for thousands of tiny redraw chunks without loss or disconnection, plus a stalled-viewer test that enforces the memory bound.

### Code structure (contributor rule)

**Harness library operations live in `rustlibs/harness_<name>/`. Shared code lives in its subsystem. No forwarding aliases, no orphaned glue, and no tiny single-purpose packages.**

**Smallest complete change, and refactor as you go.** Solve the whole problem with the least new code. Delete or merge the duplicated, dead or wrongly placed code you find on the path of a change in that same change, behind a test that locks the behavior, rather than building beside it.

### Ecosystem-first implementation rule

Before adding custom parsing, matching, terminal, archive, retry, serialization, filesystem, or protocol machinery, check Rust's standard library and workspace dependencies, then focused maintained crates. Prefer a library when it removes meaningful code and preserves behavior. Lock that behavior with a test before replacing an implementation. The host uses gitoxide for Git protocol fallback and connects directly to the Tailscale LocalAPI. Its public CLI uses Clap and a product-owned global-option extractor to preserve arguments after the harness command and arguments protected by `--`.

All agentpack-owned terminal rendering is monochrome and terminal-agnostic: use the terminal's native foreground and transparent background instead of detecting or prescribing black/white. Do not add semantic ANSI colors, fixed foreground colors, or palettes that depend on a particular terminal theme; distinguish state with text, glyphs, borders, and emphasis.

- **Harness libraries** in `rustlibs/harness_<name>/` own native plans and format-specific renderers. The host launcher registry and process, filesystem and publication code live in `rustlibs/host/src/launch/`. Frozen staging and package verification live in `rustlibs/host/src/pm/frozen/`.
- **Gateway and worker** live in `rustlibs/host/src/gateway/` and `rustlibs/host/src/worker/`. Mesh and MCP stay in their gateway submodules.
- **Library isolation.** The host loads pinned libraries by SHA-256 and ABI and carries bytes between them. Libraries never call each other. Keep each shared type at its canonical home and call the owner directly.

### User data layout (`AGENTPACK_HOME`)

The full path table lives in [docs/src/reference/internals.md](docs/src/reference/internals.md#user-data-layout-agentpack_home). The rules below still apply.


State sync shares password hashes and chat history with mesh peers. Every
gateway on the tailnet sharing allow list pairs automatically, with no approval:
each gateway probes allowed peers every 30 seconds and pairs a verified, allowed
peer on its first request, so starting `ap` is enough. A peer the owner removed
stays removed. An unclaimed gateway joins only a peer that has accounts. Session and limits reads use local replicated rows; live actions
route to their owning node. Keep offline history readable and all live controls
disabled. Replicated tables use plain SQLite migrations and the field policies
in `rustlibs/db`. The same SQLite transaction records writes in the
author's log. Any enrolled peer can relay an origin's log, and each receiver
keeps one cursor per origin. Owned fields require the recorded owner. A Move
writes the handoff on the old owner before the new owner starts writing. Shared
fields resolve independently by hybrid logical clock and stable node ID.
Credential revisions take priority over clocks.

Git identities replicate their SSH keys and GitHub tokens like agent sign-ins.
Only the owning account's agent processes receive Git identity environment
variables. The GitHub token is passed in the environment, and the SSH command
points to a private key file under `$AGENTPACK_HOME/git-identities/`.

MCP connections (`mcp_credentials`, `mcp_credential_approvals`) deliberately
replicate their secrets so one login serves every node; Library bindings stay
local. A bridge reads a secret only through the local gateway for the bound
account. Main (or the creating node) renews each rotating refresh token; other
nodes ask it over the mesh, and take over in node order when it is late, like
agent sign-ins. See `docs/src/concepts/mcp.md`.

Global packages (`ap add|mcp add --global`, Settings → Global packages) are
replicated `mesh_settings` rows, one per item and one per item and scope. The
gateway writes the bound account's items to `global-packages.json`, which
launches and `mcp list` read through `launch::global`, the one selection rule.
A project's own entry wins over a global one, nothing global is written into a
repository, and literal secrets are refused. **Nothing about a global item may
stop or noticeably delay a chat** (project packages stay strict): an item with a
bad entry is left out with one warning; one that fails its pins, download (five
seconds for all of them), verification or staging is left out and noted under
`global-skips/` for ten minutes, and is in no launch digest meanwhile. A new
way for staging to fail must run inside `global::isolate`. There is no CI check:
a machine without a gateway has no file.

A secret variable a project declares (`set_project_env`) resolves to its binding or, unbound, to
the owner's one connected Vault env connection providing that name; new agent sessions in the
project receive it, masked like other agent secrets. Other accounts and ambiguous names need a binding.

An env connection approved for `agentpack:agents` is a shared secret: it is never
returned by MCP and reaches only agent processes (never shells), as environment
variables, in sessions started by its owning account. A person's own message
that names an env connection gives it to that one chat's code mode commands
(`noteNamedSecrets`); messages from agents never do, and output redacts it.

APNs keys and subscriptions use the replicated push tables. Main notifies every
device, and without a Main each node notifies its own subscriptions. The current
APNs signing key serves every iOS subscription. Only top-level ACP chats notify
for Needs you and Finished, including Builds and Crew turn chats. Helpers with
`parent_id` never notify. A turn ending with background work or a wake-up pending
counts as Waiting. The macOS app posts local notifications while running.

`gateway main set` selects the Main gateway and raises the replicated Main epoch; once committed it asks the old Main over the mesh to release its epoch, so that machine stops MCP refreshes and push before the switch replicates (unreachable: a warning, and the old Main stops when the row arrives). Switching machines requires typing
`switch`, cleanly stopping the old gateway and copying its `archive.db` and
archived attachment directories, then running `gateway main archive-ready` on
the new Main. Missing attachments can also be fetched with both gateways running.
Until readiness validates the archive and its attachments, archiving and
archived reads are paused. The hourly mover rechecks both replicated roles for
every session, commits and verifies the archive before replicated pruning, and
never archives an incomplete tail, active turn or pending approval. Main fetches
and verifies attachments first. Other nodes remove archived images only after
verifying Main still has them; a paused handover keeps the local copies.
Archived sessions are permanently read-only,
including native resumes through another folder or a harness alias. No restore
route. Back up `archive.db` and archived `network/sessions/<id>/blobs/` directories.
Archive event clocks and blob references replicate as metadata. A replicated
immutable edit journal preserves late changes through intermediate peers until
Main durably commits and acknowledges them. Keep late body edits and coalescing
deletions safe before applying replicated prune entries, including across a Main
handover; stale gossip must never overwrite a newer archived body.

Non-main gateways forward retained failed traces to Main through mesh-only
diagnostic routes, preserving original machine identity and retry cursors. Healthy
traces stay local. Trace reads merge Main; `logs trace --all-nodes` additionally
queries approved peers. Raw diagnostic day files never enter state replication.

Every new handler, background loop and command must record its failures through
`rustlibs/host/src/obs`, preserving request/session tracing and credential redaction. A
successful foreground launcher must not open `state.db` or diagnostic files.
Never record prompts, replies, tool arguments/results, request bodies, raw
environment values or terminal transcripts. See `docs/src/guides/diagnostics.md`.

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

### Personal agents (Crew)

Crew agents, threads, memory, builds and wakes follow `docs/src/concepts/personal-agents.md`. Crew is owner-only in v1: `/api/crew/*` answers 404 to other accounts, so the UI hides Agents as it does for old peers. Any gateway can write agent settings, owner memory changes and wake settings. Each thread’s creating gateway owns its history, turns and wake runs. Other gateways serve replicated reads and forward thread writes to the owner. Each turn is a prompt in an ordinary owner-bound ACP chat with code mode. The agent workspace provides its packages and the session link scopes Crew tools. Never log prompts, replies or memory text.

### ACP chat sessions

To point at an existing chat, an agent looks it up with `list_sessions` (only chats its account may open) and writes `[name](/sessions/<node_id>/<id>)` on a line of its own. Agent replies draw that line as the chat's card (`SessionCard`, the same card as a Crew Build) and an inline reference as a link; both open the chat in the app and never message it. One card per session per message; a Build's start and state items share one card. The guidance lives in `codeInstructions` and the Crew charter.

Workers can run **`transport: "acp"`** agents (Claude, Codex, OpenCode, Cursor, Grok, OMP, Antigravity) with the same restart and detach semantics as terminal sessions. Session metadata adds **`conversation_state`** (`working` / **`needs_you`** / **`idle`**), optional **`agent_session_id`**, and **`waiting`**: the background work an idle chat will wake for, from AIR `async_task_*` updates, `ScheduleWakeup` and `send_message` (`testdata/acp/background-*.jsonl`). It holds no command text. The `code_mode` agent default is snapshotted on `sessions` at chat start (with `replace_shell`, which records that the agent's own shell and file tools are hidden), like `keep_native_subagents`; `remote_commands` is read on every call. Only harnesses that set `Harness.CodeMode` get code mode (all of them; Cursor by refusing permission requests plus a `preToolUse` deny hook). The worker persists conversation events in state.db and keeps a byte-bounded replay tail; the gateway can read saved history without a live worker and proxies **`/api/sessions/{id}/conversation/*`**, **`GET /api/agent-sessions`**, and image **`/blobs/{sha}`** with the same auth and **`?node=`** routing as other session APIs. Shared reducers and fixtures: **`testdata/acp/full.jsonl`**, **`rustlibs/host/src/worker/conversation/`**, **`rustlibs/ap_thread/`**. Bare **`agentpack`** and the installed **`ap`** binary print the gateway URL and open the native app on a TTY when installed. Claude/Codex adapter specs and verified trees live under **`$AGENTPACK_HOME/adapters/`**; intact warm caches avoid registry lookups. See **`docs/src/guides/acp-sessions.md`**.
The New session sheet browses a machine with `GET /api/folders?path=` and lists discovered projects with `GET /api/folders/found`. Both require gateway session auth and use the same `?node=` proxy as projects. Listing is bounded to two seconds and 1,000 directories. Discovery runs on demand, is cached for ten minutes, and omits recents and agentpack worktrees. Signed-in accounts can start chat or terminal sessions in an existing absolute directory, including folders with no launch history. MCP starts still require a recent folder or a worktree the gateway already recognizes.

Agents sign in from Settings in the app: the gateway runs each agent's own login command in a hidden terminal on its machine, shows the link and code, and types back what the person pastes (owner-only `/api/agents` routes). A chat whose agent was not signed in records an `auth_required` notice and starts after the sign-in. Renewing a rotating sign-in revokes the access token every other machine's agents still hold until the renewal replicates, so a turn cut off by that refusal continues by itself on the agent reloaded for the newer sign-in (`continueAfterSignIn`). Sign out exists where the agent has a non-interactive logout. A chat cut off mid-turn by a dead worker resumes by itself once per ten minutes, after waiting at most 75 s for state to sync (`resume_pending` on the session row, never stored); a turn that ends on a network-drop error is retried after 30 s, 2 min and 8 min (the conversation retry loop). Never log login links, codes or pasted text. Sign-in files (Claude, Codex, Cursor, Grok, OpenCode, Antigravity) replicate through `agent_credentials`, secrets included; the latest revision wins, never a cross-machine file time (`rustlibs/host/src/gateway/credentials/`); a changed local file whose token age is older than the shared one is replaced instead of published (age only vetoes, never promotes), and a file `ValidCredential` rejects is never shared; a sign-out in Settings writes a newer empty row that stops sharing without deleting peers' files, until the next sign-in in Settings; on first sight the shared row wins and the local file is kept as `.bak`. Codex and Grok lend their access tokens (never refresh tokens) to OpenCode and OMP after each round (`LoginSpec.Lend`/`Borrow`); a borrower keeps its own working sign-in. A rotating sign-in (Claude, Codex, Grok) is renewed by Main when a Main exists, otherwise by the gateway that published it, ahead of the agent's own refresh, so no two gateways spend one refresh token; when that renewer is late, every other holder takes over in node order, one 5-minute step apart (`renewalTurn`), and the machine that renews becomes the renewer, so an offline or failing machine never leaves the token to the agents' own simultaneous refreshes. No gateway renews it, or an MCP token in the background, before catching up after a start or wake (`caughtUp`: a successful state pull, from Main when another machine is Main, or 3 minutes). A renewal already sent finishes through shutdown and reaches the file before the table. The gateway and background loops never read another program's macOS keychain item: macOS asks for the login password again after every agentpack update. The one exception reads attributes only, never the secret: before a macOS Claude chat uses the synced-file fallback (`CLAUDE_SECURESTORAGE_CONFIG_DIR=~/.claude/.`), the Keychain entry Claude keeps for that directory is deleted when it is older than the synced file, because a cleared sign-in written there by a failed refresh hides every later renewal. Account probes run each CLI's own status command; OMP's (`omp models`) refreshes its own model cache in `~/.omp`, and nothing else there is written.
ACP limits: all writes to an existing ACP session require the recorded user and stable peer node identity (or the same local user/host); other actors may read logs and blobs but cannot mutate the session. Client MIME is ignored in favor of stored image bytes; storage is capped at 20 MiB per image, with no per-session total (owner requirement), with serialized uploads and a 30-second body-read deadline. ACP terminal output is capped at 4 MiB, nested terminal process groups are force-killed on release and worker shutdown, and an oversized unterminated frame closes its stream after 10 seconds.

## Agentpack app

The native app uses the gateway's HTTP APIs and authenticated event streams. The
browser handles the gateway's OAuth sign-in, consent and MCP connection result
pages. The gateway root returns a plain-text 404. The native cutover ships in a
product release after the owner signs off the [Mac and iOS parity checklist](docs/app/parity.md).
The owner can mark a parity item CLI-only.

### Crates and reuse

- **`ap_thread`** shares the conversation reducer between the host and app. Keep the fixtures in `testdata/acp/`.
- **`app_core`** owns gateway clients, typed reads, events, the store, snapshots, durable intents, Markdown, attachments and terminal emulation. It has no pxui or host dependency.
- **`app_ui`** renders those models through public pxui. It has no filesystem or network I/O, JSON parsing, unsafe Rust or private pxui dependency.
- **`app_bin`** owns the window loop, worker startup, platform integration and wake signals. It must not depend on host, DB, gitoxide, reqwest, codemode, age, or private rendering crates. Run `scripts/check-app-deps.sh`.

Reuse pxui widgets, layout, drawing, accessibility, input, and platform APIs.
When something reusable is missing, record its evidence and blocked task in
[pxui gaps](docs/app/pxui-gaps.md) for SX. Keep additions to the public ABI
additive. macOS and Linux share the pxui dynamic library; iOS links pxui statically.

### Performance contract

Run `make app-perf` with the counting allocator in the app and pxui. Warm input,
build and draw frames allocate zero on both sides of the ABI; while one message
streams, pxui may double its glyph, paint and GPU buffers (at most 104 allocations in 30 s). Idle has zero
frames and allocations and uses under 0.2% CPU over 600 seconds. An idle window
waits for a host wake. Workers own I/O,
parsing, formatting and image decode. Prepare and cache data on change, use
virtual lists and prewarm text. Each new screen extends an allocation scenario.
Keep the measured worker allocation ceiling per 1,000 chat deltas and the
stripped binary size limits from rising.

| Budget on the reference Apple Silicon Mac mini | Limit |
|---|---|
| 10,000-item chat frame p99 | Build CPU < 1.5 ms (1,000-session list < 2.5 ms), frame CPU < 2.5 ms (1,000-session list < 3.5 ms), frame wall < 8 ms |
| Cold start | First snapshot frame ≤ 150 ms, live loopback data ≤ 300 ms |
| Memory | Idle and 10,000-item chat ≤ 50 MiB physical footprint each, decoded images ≤ 64 MiB |
| Terminal | 10,000 lines of scrollback, ≥ 50 MB/s worker parsing for a 10 MB burst, no tiny-chunk loss |
| Stripped executable | Platform limit in `scripts/app-size-budget.txt`, including fonts and excluding shared pxui |

### Packaging and links

The macOS DMG contains the app, gateway, and pinned libraries. Sparkle updates
the entire signed bundle and the LaunchAgent uses its bundled gateway. The iOS
client ships to internal TestFlight and uses APNs through the gateway. Linux
ships the app executable and `libpxui.so.2` as two files per architecture for
Wayland/Vulkan. Windows ships the gateway and CLI.

`rustlibs/app_ui/src/route.rs` owns route parsing. App links include
`agentpack://sessions/<node>/<id>`, `agentpack://agents/t/<thread>` and
`agentpack://system/vault`. Preserve existing in-chat relative session links.
Keep `node` reserved for gateway API proxying. Opening a link opens the screen
without sending a message. The list switches among Agents, Build, and System.
System contains Usage with limits, Machines, Memory when agents exist, and
Settings. A Crew 404 hides Agents and opens Build. A missing route on an older
peer reads “Needs update” and offline history remains readable.

### State, composer and alerts

Use the [Galley kit](docs/app/DESIGN.md) and [state registry](docs/app/STATES.md).
Register new visible states, labels and indicators in the same change. The seven
states are Ready, Pending, Working, Loading, Needs you, Failed and Unavailable.
Keep lime for Needs you. Navigation and input take effect in the same frame.
Refetch impacted readers from `/api/events` while connected. Opening a view never
waits for its request.

- **Composer.** Enter on an empty composer sends the oldest queued message now. Keep one composer through launch, sign-in, running and stopped. Keep drafts and attachments across chat switches, and retry persisted sends with the original idempotency key. A missing sign-in is a Needs you card and the message waits behind it. Enter resumes a stopped chat. Queue or steer within the active turn as supported, with ⌘↵ to interrupt and send.
- **Loading.** A new chat opens immediately. Its first message, images and sidebar row look final where they will stay. Pending and the single Working line cover clone, setup, startup, sign-in sync and reconnect. Keep controls available unless the action is Unavailable. Use a Loading skeleton only for missing first data or history.
- **Alerts.** Use one surface. Skip confirmation of a result already on screen. Show offscreen success in a four-second Hud. Show offscreen failure in a sticky Hud with Retry and a request trace. Copy feedback is the word Copied on the control. Use Banner for ongoing pane state, Confirm for irreversible actions, and inline feedback for form rejection. Keep the failure at its item when visible.
- **Optimistic actions.** A chosen close, dismiss, archive or remove takes effect immediately and finishes its prerequisites in the background. Close stops a running agent itself and keeps the chat in History; reopening clears `closed_at`. An archived chat is Read-only. Roll back a failed update and preserve the original Retry operation.
- **Terminal.** ⌘J (Ctrl+J on Linux) toggles the chat panel. Child shells share the PTY worker and stay out of the session list until opened as a session.

### Gateway accounts and origins

Gateway authentication uses email accounts. The first owner claims an unclaimed gateway; a legacy gateway requires its current password and preserves
that hash. Before claim, only the health/status and claim endpoints are available to the app. Start/status and bare `ap` show `UNCLAIMED: run ap gateway claim EMAIL or open the Agentpack app` until claimed. Keep first-time public access restricted until the owner is claimed.
The loopback origin is always served; Public access (node_settings `public`,
owner-only, enabled only after a nonce self-probe over verified TLS, or pinned by
`AGENTPACK_PUBLIC_URL`) adds one HTTPS origin. Origin, cookie name and limiter key
are resolved per request; X-Forwarded-* counts only from a loopback peer while on.
OAuth browser cookies survive restarts and slide for thirty days. HTTPS uses
`__Host-agentpack_session`, Secure, HttpOnly and SameSite=Strict. Disabling an
account, changing its password or signing out everywhere revokes its logins and
OAuth grants. The native app uses the same session rows and sends its token in an
Authorization header without cookies. ACP writes require the owning account email or verified peer actor.

Use `ap gateway claim EMAIL` to set up the first owner from the terminal.
Offline account administration is `gateway user add EMAIL`, `gateway user list`,
`gateway user disable EMAIL`, `gateway passwd EMAIL`, and `gateway reset-owner`.
`gateway join NODE` prepares an unclaimed gateway before it starts, closes its
claim window, and records explicit mesh approval after typing `trust`.
`gateway whoami EMAIL` binds local actions to an enabled account; default mapping
is the owner. Local bindings never replicate or fall back to owner when disabled.
Owner reset must preserve the replicated account epoch so app sessions, browser
OAuth sessions and grants stay revoked when an email is recreated on another node.
Password commands read hidden terminal input twice and accept no password flags.
Owner reset requires typing `reset`, then removes accounts and revokes logins.
The Account group in Settings shows the email and sign-out actions, without user/password
administration forms. See `docs/src/guides/gateway-deployment.md`.

## Test budgets

A slow test is a defect, and a test that repeats another costs every future run. These limits are requirements, enforced where the table says.

| Suite | Budget | Enforced by |
|---|---|---|
| One Rust host test | fails at 5 s; parity replay under 2 s | `cargo t` and the replay harness |
| One Rust test run | fails at 60 s of test time (compilation excluded) | `cargo t` |
| One app frame test | under 1 s | `cargo t` and review |
| Native app performance suite | under 60 s | `make app-perf` and review |

- **Test each behaviour once at the cheapest level that can see it.** Use Rust tests for logic and pxui frames for rendering, input and accessibility.
- **Use injectable time.** Advance the test clock for long waits. Point registries and upstreams at local fakes.
- **Use synthetic sign-ins.** Run each gateway, worker and harness test with a temporary home, XDG directories, harness homes and Agentpack home.
- **Shard host tests.** Run `cd rustlibs && bash ../scripts/test-host.sh` or target a changed behavior with `cargo t -p ap-host NAME`.

## Reference

Behaviour reference that is not a contributor rule lives in [docs/src/reference/internals.md](docs/src/reference/internals.md): the `AGENTPACK_HOME` path table, module IDs, the `agentpack.toml` sections, `add` resolution, harness launch research, what each staging step and launcher does, attribution defaults, environment variables, commands, and the manifest and lockfile sketches. Read the matching section before changing that behaviour.
