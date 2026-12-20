# Rust host parity

Phase 8 moves `cmd/agentpack`, the gateway and the library loader from Go to the Rust host in
`rustlibs/host`. Exit: a five-target release (Linux amd64 and arm64, macOS amd64 and arm64,
Windows amd64) contains no Go binary, with the install layout, `release-manifest.json` and
`libs.lock` unchanged.

This page is the inventory of everything the Go host does and where its Rust counterpart stands.
Measured on origin/dev2 at 5917124b (December 17, 2026): the Go host is about 133K non-test lines
in 45 packages; `rustlibs/host/src` holds 16.3K lines, plus the vendored `tiny_http`.

## Keeping it honest

The cutover branch keeps the reviewed Go reference inventory in `testdata/parity/inventory.json`. Run `scripts/host-parity.py --cutover` to verify every row and recorded replay without a Go binary. The source commands below describe regeneration on the pre-cutover branch.

The tables below are generated. Keep their first column in sync with the reference inventory.

```sh
(cd rustlibs && AGENTPACK_UPDATE_HOST_INVENTORY=1 cargo t -p ap-host route_table_covers_mux)
scripts/host-parity.py --write   # regenerate the Go goldens and every table, keeping statuses
scripts/host-parity.py           # check (runs in make ci through scripts/check-host-smoke.sh)
python3 scripts/test_host_parity.py
```

| Kind | Source of truth | Pinned by |
| --- | --- | --- |
| commands | Cobra tree from `Runner.rootCommand`: every command, alias and local flag | `internal/cli/testdata/commands.txt`, `TestCommandInventory` |
| routes | the gateway mux built from `routeTable` | `internal/gateway/testdata/registered-routes.txt`, `TestRouteTableCoversMux` |
| side-routes | literal patterns of the MCP/OAuth handler, the launch presence listener, the session worker, the app worker and the Claude proxy | the script's regular expressions over those files |
| tasks | every `obs.Go` name and the gateway's background task list | the script's regular expressions over `internal/` |
| tools | MCP tools of the std, code-mode and Crew servers, by name | `internal/gateway/mcp/testdata/tools.txt`, `TestToolInventory` |
| harness | each non-test file in `internal/harness/<name>/` | the file system |
| packages | each Go package under `cmd/` and `internal/` | the file system |

The check fails when a Go item has no row, a row has no Go item, a status is unknown, a
`done` row lacks a Rust ref or a proof, a `partial` row lacks a Rust ref, a row that is not `done` names no defined work
package, or a ref is stale. A ref is a repository path, optionally with `#text` that must occur in
that file. Changing the Go host therefore fails `go test` until the goldens are regenerated, and
then fails the check until the new row has a status.

Status means:

- **done**: the Rust host serves it with Go's behaviour on loopback, and the proof compares both.
- **partial**: some of it is in Rust (the ref), the rest is in the named work package. The proof, when
  present, covers only the Rust part.
- **missing**: only Go does it.
- **drop**: Go-only machinery that the named work package deletes or replaces with something that is not a port.

Mesh forwarding (`?node=`, peer callers, routing a session to its owner) is one cross-cutting
behaviour of the gateway core, so it is tracked once in WP09 rather than making every route partial.
Rust-only routes (`POST /api/sessions/{id}/conversation/launch` and `/conversation/native-prompt` for
prepared Claude sessions on Linux) and Rust-only diagnostics commands (`claude-acp`, `pm …`,
`serve-ui`, `serve-browser`, `state init|inspect`, `verify-installed`, `verify-upgrade`) have no Go
row; WP15 decides which of them ship.

## Summary

<!-- inventory:summary -->
| Kind | Items | done | partial | missing | drop |
| --- | ---: | ---: | ---: | ---: | ---: |
| commands | 209 | 206 | 0 | 0 | 3 |
| routes | 238 | 237 | 0 | 0 | 1 |
| side-routes | 47 | 47 | 0 | 0 | 0 |
| tasks | 63 | 63 | 0 | 0 | 0 |
| tools | 53 | 53 | 0 | 0 | 0 |
| harness | 83 | 83 | 0 | 0 | 0 |
| packages | 45 | 41 | 0 | 0 | 4 |
<!-- /inventory:summary -->

## Work packages

Each package is one agent's work for a few days. It owns the files listed, adds its routes to the
route table from WP01 (one line each, the only shared file), and is done when its rows above read
`done` with a proof and `scripts/host-parity.py` passes. Every package keeps the library rules
(libraries never call each other; the host carries bytes), records failures through the WP02 obs
module, and proves parity with a `TestRust…GoParity` integration test against the Go host while Go
still exists. Startup budgets in `AGENTS.md` apply to WP04 and WP05.

Order: WP01 → WP02 → (WP03, WP05, WP09 in parallel) → WP04, WP06, WP10 → WP07, WP11 → WP08,
WP12, WP14 → WP13 → WP15.

### WP01 Gateway HTTP core and route table

Replace the hand-matched dispatch in `rustlibs/host/src/state/agent_defaults.rs` with a Rust route
table that carries Go's `route` fields (policy, peer access, timeout class, session routing, mesh-only,
ETag, worker forwarding) and the secured handler from `internal/gateway/gateway.go`: security
headers and CSP, caller kinds (browser, CLI bearer, peer, chat bearer), origin and Host checks, the
unclaimed gates, owner and CLI policies, conditional ETags, the JSON 404 for `/api/`, `gateway
whoami` local-account binding, `reset-owner`, `gateway status|restart`. Decide and document the
concurrency model (today one `server.recv()` loop; streams spawn threads). Move the gateway out of
`state/agent_defaults/` into `rustlibs/host/src/gateway/` so later packages each own a submodule.
A host test writes `rustlibs/host/tests/routes.txt` from the table; extend `host-parity.py` to
require every `done`/`partial` route to appear there.

The loopback gateway owns a single DB handle, login limiter and launch registry on the receiver
thread. It authorizes each request before handing it to a route. Buffered handlers return a reply
for conditional encoding. Streams and long worker calls take the socket and use bounded slots,
with separate lanes so a pending prompt can still receive an answer. Stream threads open their
own DB handles and recheck access. No transaction spans a worker round trip.

Register each method and path in `rustlibs/host/src/gateway/routes.rs`. Use `Serve(area::handler)`
for buffered replies or `Stream(area::handler)` for a handler that owns the request. The default
policy requires an account. `GET` also matches `HEAD`. A methodless subtree handles remaining
methods, including the authenticated `/api/` JSON fallback. The route test matches every row and
pins the shared patterns in `rustlibs/host/tests/routes.txt`. Regenerate it with the command above.

Accept: `TestRustGatewayHeadersGoParity` (new; headers, CSP, 404 body, 405 Allow, ETag/304 per
row), the existing `TestRustAgentDefaultsGoParity`, `TestRustBrowserClaimGoParity`,
`TestRustGatewayLifecycleGoParity` stay green, `TestRouteTableCoversMux` analogue in Rust.

### WP02 Diagnostics core (obs), logs routes and logs CLI

A Rust `obs` module with Go's event, trace and issue model, credential redaction, day files,
spool and issue state in `state.db`, plus `/api/logs/*`, `/api/telemetry`, `/api/ui-usage`,
`/api/debug/timings`, the `ap logs` command tree and `logs bundle`, the log spool, forwarding to
Main and peer trace reads. Replace `/api/debug/pprof` with a Rust profiling route (it stays CLI-only).
Owns `rustlibs/host/src/obs/` and `rustlibs/host/src/gateway/diagnostics.rs`.
Accept: `TestRustLogsGoParity` (new; same day files and issue rows from identical failures, read
by either CLI), redaction fixture shared with `internal/obs`, trace forwarding against a Go Main.

### WP03 CLI front end and definition commands

The Rust command tree with every command and flag in the commands table: help, version,
completion, exit codes, usage errors and the product-owned global option extractor (harness
arguments pass through unchanged, including after `--`). Implement `init`, `lock`, `add`,
`remove`, `update`, `list`, `sync` (all flags), `preflight`, `probe`, `config compare`,
`support export`, `mode *`, `env *`, `eject`, `extra sync-claude` and `mcp add|remove|list`
on the PM library ops (extend `ap_pm` where an op is missing; `github` ref/tag lookups and
`index.db` caching move with it). Owns `rustlibs/host/src/cli/` and new `rustlibs/pm` ops.
Accept: `TestRustCLIGoParity` (new; help text, exit codes and outputs over a fixture matrix),
`TestRustPMGoParity`, byte-identical `pack.lock` and `agentpack.toml` after each mutating command.

The front-end parity fixture compares bash, zsh, fish and PowerShell scripts byte for byte,
with and without descriptions. The preflight fixture checks portable source identities, contract parsing, generated-write
outcomes and stale targeted and full-mode materialization. On Linux, default-mode preflight
reads under the shared publication lock and leaves an interrupted publication for sync to recover.
The sync dry run validates the
effective mode, including workspace-authored selectors, before reporting counts. Its fixture
checks that an invalid selector leaves staging untouched. Plain sync reports replaced
staged files from the metadata check, and verify-only checks their content. The fixture edits a
staged skill and verifies that the replacement generation contains the cache bytes. Preflight also covers OpenCode file and environment
substitutions. Preflight checks Go-written receipt identities and retained native evidence before
evaluating observed requirements against the receipt's scope and coverage. For the supported
Claude layout, preflight plans generated package and authored skill records, native commands
and agents, and rules converted to skills from verified source files. The artifact contract fixture
checks the flattened agent path and reports when rule scope is lost. Probe refuses
unmaterialized or stale inputs before executing the native CLI. Eject
applies staged skills and direct command MCP for Claude, Cursor, Codex and Antigravity. Claude
eject writes always-on and path-scoped rules and retains optional rules as skills. Each host can
remove the other host’s eject. Rust probes the validated Claude, Codex, and OpenCode catalogs
with isolated homes for verified skill plans, then saves evidence-bound receipts readable by both
hosts. The Codex probe reports packaged commands and agents discovered as skills in their
original categories. Both hosts can observe a staged environment after a generated contract
mismatch, so native evidence remains available to the contract evaluator. Without `--target`,
preflight reports package source artifacts and the Claude and
Codex authored projections. The contract fixture checks that a workspace skill can shadow
a package source in that view. Preflight reports inherited configuration paths and unset secret
names without exposing values. For supported projections, the fixture compares readiness and exit
codes for local and CI policy, stale staging, and receipt-backed requirements. A verified empty
plan resolves generated absence and presence checks, while observed-only checks still require
evidence. The receipt fixture compares observation findings, including the remedy command,
evidence property, and related contract requirements. Strict launches
accept fresh receipts and refuse changed evidence before spawning the harness. Claude preflight
uses the pinned MCP renderer to report configuration and package asset digests before staging.
Claude's native probe parity includes version gates, malformed and absent plugin catalogs,
legacy details, and session listings for skills, commands, and agents. Go recordings replay
with the verified staged package and the simulated native CLI. Windows native probe dispatch
remains part of the shared `ap probe` work.
Broader effective artifact planning and contract evaluation remain open.
evidence. Strict launches accept fresh receipts and refuse changed evidence before spawning the
harness. The shared staging planner reports generated hooks, native and packaged MCP, and declared
language-server projections. A targetless fixture checks native precedence, package provenance,
unsupported fields, and credential redaction across the seven Unix harnesses.


### WP04 Launchers, staging publication and launch-side helpers

`ap claude|codex|opencode|agent|cursor-agent|omp|grok|agy` with the fast pre-sync, generation
publication (`modes/<mode>.current`, leases, `selectLaunchGeneration`, housekeeping beside the agent),
per-harness staging writers (MCP config, hooks renderer, artifacts, overlays, fake homes) as harness
library ops, `hook-exec`, `mcp-exec`, the launch presence listener and `/api/local/sessions/{id}/presence`,
and the `--proxy` Claude proxy. Builds on `rustlibs/host/src/pm/frozen/`. Owns
`rustlibs/host/src/launch/` and staging ops in `rustlibs/harness_*` (new modules per op).
Accept: `TestRustLaunchGoParity` (new; identical staged trees and `.staged.json` per harness),
`TestRustStageInventoryGoParity`, `TestRustFrozenSyncGoParity`, and the startup budgets
(`BenchmarkCodexSetup` cold < 20 ms, warm < 1 ms; `BenchmarkMaterializationHome` < 1 ms) on the
Linux ARM64 reference host.

Windows release workflow run `50377415679` passed on Windows AMD64 at `70dde88b` on
December 18, 2026. Go and Rust used temporary homes and a synthetic harness executable.
Every launch case checked cold and warm staging, the working directory, quoted and Unicode
arguments, a native skill in a Unicode path, and the child exit status. The Go observations
matched the eight committed recordings, and Rust replayed all eight scenarios with Go off PATH.
The confined staging and Cursor overlay unit tests and the PM warm allocation gate also passed.

| Windows entry point | Status | Evidence |
| --- | --- | --- |
| Frozen sync | Done | Restores an offline pinned package, retains its execute stream, detects staged drift, and preserves lock bytes. |
| Antigravity launch | Done | Hosted Go parity and Rust replay for `agy`. |
| Claude launch | Done | Hosted Go parity and Rust replay verify the staged fixture skill. |
| Codex launch | Done | Hosted Go parity and Rust replay cover the private short home with synthetic credentials. |
| Cursor launch | Done | Hosted Go parity and Rust replay through `ap agent`, plus overlay link replacement and cleanup. |
| Grok launch | Done | Hosted Go parity and Rust replay for `grok`. |
| OMP launch | Done | Hosted Go parity and Rust replay use an isolated home-relative OMP config root. |
| OpenCode launch | Done | Hosted Go parity and Rust replay cover native executable discovery and launcher dispatch. |

Windows release workflow run `50394341962` and the native Windows AMD64 run on `kyiv-win-1`
passed the process-control comparisons at `a8f43638` on December 18, 2026. Go and Rust ran the
synthetic OpenCode shim in isolated temporary homes. All eleven Go observations matched their
recordings in both runs. Rust replayed all three process cases with Go removed from PATH and met the
two-second budget on both machines.

| Windows process behavior | Status | Evidence |
| --- | --- | --- |
| Direct Ctrl+C | Done | Both wrappers return the agent's exit code 40 after Ctrl+C in a private console. Rust replay 0.40 s hosted, 0.21 s native. |
| Targeted Ctrl+Break | Done | Both wrappers return exit code 41 after `CTRL_BREAK_EVENT` targets the launcher process group. Rust replay 0.38 s hosted, 0.20 s native. |
| ACP worker job teardown | Done | Releasing a terminal kills both processes in its tree and preserves the other terminal. Stopping the worker kills both remaining processes. Rust replay 0.91 s hosted, 0.80 s native. |

Both runs passed the live seven-launch and frozen-sync comparisons and the frozen-sync replay.
The seven-launch replay also passed on the hosted MSVC build in 1.59 s. The hosted PM
warm-allocation, confined staging, and Cursor overlay gates passed.

The native Windows GNU build at `b167520a` passed all eleven live comparisons and all five
Rust replays in isolated homes on `kyiv-win-1`. The seven-launch replay passed in 1.64 s and
1.46 s on a separate run. The Codex launch stamp already matched on the failing build.
The staged auth symlink returned a DOS path with the filesystem's directory casing, while
the expected paths used either the environment spelling or the extended-length prefix.
Codex now compares the canonical parent and credential filename on both sides. The replay
forces different casing for the native home. A focused test also verifies dangling targets
and rejects relative links, unapproved parents, and other filenames.

All seven Unix launchers use harness-library writers for direct local command MCP. They apply
matching npm pins and stage locked npx tree specs without contacting the registry. Full-mode sync and
environment restore use the same writers and publish a single code-mode configuration with one
entry per harness. The CLI parity fixture checks staged inventory and code-mode bytes after sync,
verification and restore. The Codex launch fixture leases a Rust-published home from Go,
keeps that home through a rebuild, then observes reclamation after releasing the lease.
On macOS ARM64, the Codex artifact contract, native probe, and direct MCP Go/Rust cases
passed against the candidate at `384c3629` on December 18, 2026. The MCP cases include
named and default modes, local runners, HTTP/SSE, OAuth, and native definitions that
shadow pack entries. The native probe compares the receipt and its projected artifact
properties using a synthetic Codex executable and temporary homes.
The same candidate passed the Codex terminal lifecycle parity fixture. It chains a configured
user notification after the worker state hook, records the selected launch environment,
restores credentials after a failed execution, and persists logout and isolated login state.
The Codex harness ABI warm-call test passed serially with zero allocations across its
advertised operations. Seven Rust-only Codex replays passed, covering launcher, native
probe, and ACP behavior. All three Linux ARM64 setup medians met the startup budgets
for this candidate. See the [startup measurements](startup-performance.md#codex-rust-launcher-on-the-linux-arm64-reference-host).
The merged host at `1ed1816e` also passed the focused macOS ARM64 launcher, preflight,
and stage inventory comparisons in isolated homes.
Full sync records its selected generation and gives reclamation a bounded window.
A repeated sync reuses that generation after verifying its inputs, staged inventory,
and pinned cache contents. The lease regression covers full-mode generations and preserves legacy
Codex homes with their own runtime state.
The legacy lock fixture covers missing and v1 package hashes on cold, warm and fully verified
launches. Both hosts warn while staging the unchanged lock and honor `AGENTPACK_REQUIRE_VERIFIED`
even when the launch can reuse a generation.
The frozen-sync fixture verifies that Go reuses the Claude launch record from Rust's
Go-generation publisher. Ordinary Rust launches also fingerprint native artifact collisions.
Authored workspace
skills remain hard-linked to the checkout where Go expects links. Publication can prepare leased
candidates against proposed authored skill files and verify their identity after checkout changes.
All seven Unix launchers also stage direct HTTP and SSE servers, with the OAuth client settings each harness supports.
The Cursor and OMP fixtures cover remote arguments and environment settings and verify
that an explicit URL remains in the native configuration when a command is also present.
Cursor’s fake-home fixture checks the order of native JSONC hooks, packaged hooks and the
code-mode guard. Grok’s fixture checks synthetic sign-in propagation and verifies that a
warm launch rebuilds when the staged config stops enabling its bundle. Generation retirement
removes mirrored Grok homes under the exclusive lease and keeps unmirrored credentials
available for recovery. The OMP replay verifies that editing a native input invalidates the
warm launch. The live OpenCode check runs the 60-sample catalog probe with a synthetic
native executable and compares the receipt properties. The Rust replay checks those properties through
the same observer with the synthetic command output supplied in-process.
Claude terminal staging renders default plugin and bare skill hooks and manifest declarations.
The launch fixture covers declared paths and inline hooks in a JSONC plugin manifest.
It prefers a package’s Claude hooks, with Cursor and Codex fallbacks that preserve spec indices.
The pinned Claude library wraps command hooks, preserving their timeouts and options.
The parity fixture executes both hosts’ staged specs and checks support assets and
the native HTTP, prompt, and agent handlers. Antigravity and Cursor dispatch translated
package hooks. The Antigravity fixture checks matcher groups, timeouts, translated hook responses,
and warnings for degraded or omitted events. OpenCode and OMP stage their native JavaScript
extensions. Grok preserves its
raw plugin hook files. Full-mode sync stages those same hooks together and writes Codex wrappers
against the leased durable home. The Codex fixtures check flat and grouped native hook
inputs, normalized timeouts, and ordering when package hooks are also present. Workspace `.agents` hooks
use a verified snapshot for handlers and support files and keep their order after package hooks.
The full-mode fixture executes both layers, checks that authored helpers outside the hook directory
retain their execute bits, and excludes generated Antigravity overlay files from the support tree.
It also compares each harness’s generated hook configuration.
Hook support snapshots copy selected regular files with their execute bits. The Claude launch
comparison and Rust replay execute a staged hook that checks the selected manifest and script
and verifies that an in-package link was left out. Full-mode sync also excludes a manifest
disabled by the mode. Preflight omits the link from its planned support files.
Preflight exposes hook origin, event, handler type, support file digests and rendered spec and
config digests from the same package and workspace inputs. The fixture compares targeted and
full-mode output plans, covers a mode that excludes authored hooks, and checks the Claude settings
overlay when no MCP servers are present. The seeded Codex case compares hook records and every
rendered digest against a Go-published home, with native user hooks before authored
`.agents/codex/hooks.json` and package hooks. Targeted reports compare native, emulated, degraded,
and omitted diagnostics, summary counts, and skips for unsupported events and handler types.
The code-mode worker fixture and replay verify that pre-tool hooks use the requested
command directory and return their denial before showing a permission prompt.
The fixture also checks that truncated and structurally invalid package hook files produce
diagnostics while valid package and authored hooks still render in order. Disabling both files
preserves the discovery diagnostic for truncated JSON and suppresses hook shape validation.
The launch fixture also covers a mode that excludes every declared hook source.
Missing, absolute,
and parent-traversing manifest hook paths are skipped with their provenance. Cursor-only
events render on Cursor and appear as omissions on other targets.
Claude terminal workers append four state hooks from the pinned library plan to their own inline
settings. The launch fixture checks shell quoting and confirms that a subsequent launch has no
session hooks in its staged settings.
A malformed packaged hook declaration is skipped as a unit, preserving the valid files
and their execution order. Malformed authored hooks still fail staging.
ACP workers use the same source parser for staged hooks and the portable environment
digest. The worker fixture compares mixed-dialect package hooks, authored hooks and
guidance across all seven harnesses, then removes the package and checks Claude’s reload notice.
The same fixture checks that a scoped MCP credential changes the selected digest and item
list, and that an unavailable scoped credential disables only its server.
The full-mode fixture also executes Claude’s always-on guidance hook and compares command
and agent files, including Codex custom-agent TOML and command-to-skill conversion.
Command frontmatter preserves each target’s supported tool restrictions and argument metadata.
The full-mode fixture compares the rendered bytes, and preflight compares their digests
and dropped fields for all seven harnesses. The
contract fixture compares those records, native Codex skill discovery, and Claude authored
skill links with Go. Authored commands and agents retain their inodes in Claude
staging. Codex stages them as skills, and the launch and preflight fixtures check both
projections against Go. Preflight also records when two agents write the same native Codex TOML
path, even when their primary outputs differ. Claude flattens authored workspace rules into the bundle with
checkout inodes intact. Always-on rules follow package guidance, and the preflight
fixture checks the authored rule’s output path, digests and mode selection. Preflight
plans native Claude and Codex authored subtrees before common resources, preserving
mode exclusions and reporting where a common file replaces a native output. Claude
and Grok preflight compare ambient skill names, collision winners, and local and CI
policy findings with Go. The fixture checks that a contract can reject an ambient
skill without running either native agent. Targeted launches and full-mode staging
omit colliding package skills, commands, and agents in the affected Claude and Grok
roots. The launch fixture checks that removing a project skill invalidates Claude’s
warm launch record and restores the formerly shadowed package skill. Codex and OpenCode materialize the same ordered guidance in `AGENTS.md`. The full-mode fixture
compares both files byte for byte with Go. Authored `CLAUDE.md` and `AGENTS.md`
retain their checkout inodes when linked as-is. Both hosts write a separate Codex
file when adding generated guidance, preserving the authored source. Grok and OMP
receive the same rule guidance in their native locations. The mode fixture compares
the complete guidance files with attribution enabled and disabled. Antigravity uses the
same pinned rule renderer for staging and preflight, preserving scope and converting
only `.mdc` extensions. The Unix launch fixtures compare the private workspace overlay,
the selected mode, the native MCP configuration, and the pinned launch plan. They
verify that an existing user plugin survives staging and that explicit empty
and Unicode arguments reach the native process unchanged.
Package language servers merge default files, declared paths,
and inline settings from verified package snapshots. The mode fixture compares the
Claude, OMP and Grok files byte for byte after normalizing generation paths, and checks
OpenCode’s projected settings and the executable package asset. The OpenCode 2 fixture
also checks that a project-native server takes precedence over a package declaration.
Targeted Claude, Grok and OMP preflight report the language server file digest after substituting
plugin paths. The fixture checks that a malformed server is reported and the valid server
still appears in the projected file. Grok’s configuration digest includes the features table
and the projected MCP configuration.
Full-mode staging keeps executable package scripts in the layouts that support them.
Manifest-declared skill, command, agent, and rule paths and globs resolve within the
package. The frozen plugin fixture compares the rendered trees and executable skill
assets. Verified cached packages can contribute in-package file and directory links
under artifact roots. The fixture checks the resulting files and execute bits against
Go. Harness-prefixed skill, command and agent directories in a package feed the same
artifact pipeline in full-mode staging and targeted launches. The artifact contract fixture
checks the original native-prefixed source paths alongside rendered outputs.
Package rules, agents, and commands reserve converted skill names in source order.
Launch and full-sync fixtures compare the resulting paths and file digests with Go.
Two Codex agents with the same basename keep their distinct generated skills and
publish the final source to their shared TOML path. The seven-harness preflight
fixture checks retained rule and skill metadata, dropped fields, and recovery from
malformed YAML frontmatter. The launch and projection fixtures replay with Go absent.
Preflight and worker selection apply mode selectors to each reference’s actual package path. Package path selectors apply to the staged files, hook and server sources, and preflight
contracts. A selected file can override a broader package exclusion. The MCP catalogue
fixture checks OMP declarations, JSONC files, and inline precedence. Package MCP commands
resolve relative working directories and plugin root and data variables from verified
inputs. Targeted launches and full-mode sync share native MCP projection and scoped login
bindings. The launch fixture checks native configuration and code-mode metadata for a
synthetic scoped bridge and a JSONC workspace override. Full-mode sync and preflight
apply the same authored MCP file selector. Claude preflight exposes the effective
server sources and the fields its native configuration omits, using the launch
projection. Targeted Antigravity and OMP preflight use their pinned renderers to report the
merged configuration scope digest, server sources, and dropped OAuth fields. The fixtures
check that the reports and diagnostics omit the synthetic client secret. The full-mode fixture
checks the catalogue and its executable assets.
Cursor preflight reports both the packaged MCP configuration and the fake-home merge.
Its fixture verifies that a JSONC user definition wins, and that inherited settings expose
their shape and digest without exposing the synthetic values.
Grok preflight reports the merged MCP and plugin TOML section digests, the redacted user
seed, and the fields dropped by its native MCP writer. Its fixture checks that a user
server and previously enabled plugin survive the projection.
Codex preflight uses the terminal MCP merge to preserve user server names and report
the effective TOML section digest and dropped OAuth fields. Its fixture covers the
redacted settings seed and a workspace server shadowed by a user definition.
OpenCode preflight and staging both respect native server names after configuration
substitution. The OpenCode 2 fixtures compare merged MCP scope digests and verify that
a native definition removes the shadowed package server from the code-mode catalogue.
Language-server preflight reuses the OpenCode launcher merge. The same fixtures check
the classic staged config digest, unsupported restart settings, and OpenCode 2 native
server precedence.
Full-mode preflight prepares MCP pins and plugin paths once and reports effective records
for all seven harnesses. The fixture compares 28 server, configuration, and settings records
without an explicit target.
The Claude proxy handles HTTP, WebSocket, and pre-event transport fallback against a loopback fixture.
Its per-project JSONL trace reproduces transport selection, fallback and response byte counts.
The fixture checks the trace index and verifies that payloads and credentials stay out of it.
An explicit proxy launch can import the legacy encrypted Codex store or the native credential
store. The synthetic import test covers the legacy encodings, private persistence and logout
marker. The loopback fixture rotates a synthetic token after an upstream 401 and verifies
that the shutdown endpoint closes the listener before the launched process exits. Legacy
payload logging is intentionally omitted under the diagnostic redaction rule in `AGENTS.md`.

### WP05 Session worker and PTY runtime

`ap session-worker` and `session-signal` in Rust: PTY on Unix and ConPTY on Windows, process
groups, byte-bounded output buffers (thousands of tiny redraws; stalled viewer bound), the worker
HTTP protocol (`/attach`, `/output`, `/input`, `/state`, `/stop`, `/restart`, `/agent-state`),
detach and restart semantics, child shells, app workers and their routes, and the gateway routes
`/api/sessions/{id}/terminal|output|input|shells|detach-shell`. Owns `rustlibs/host/src/worker/`.
Accept: `TestRustWorkerTerminalGoParity` (new; a Go gateway drives a Rust worker and the reverse),
the two terminal-buffer regressions ported, Windows ConPTY smoke.

### WP06 ACP conversation runtime

`worker.record_environment` needs `acpAgent.recordInitialEnvironment` and `launchEnvironment.record`, and `worker.replace_lost_agent` needs `WorkerHTTP.reloadLostAgent` and `ConversationSession.Submit`.

The worker's conversation half for all seven harnesses: ACP client (consider the `agent-client-protocol`
crate), event persistence and replay tail, queue, steer, goal, revert, config, show, blobs and image
limits, permission and elicitation, background-wait tracking, resume after dead worker, network-drop
retries, adapter install and verification (generalising `rustlibs/host/src/claude_acp/`), per-harness
`acp.go` divergence as harness library ops, and the gateway conversation routes (live SSE included).
Owns `rustlibs/host/src/worker/conversation/` and `rustlibs/host/src/gateway/conversation.rs`.
Accept: `testdata/acp/full.jsonl` and `background-*.jsonl` reduce identically in Rust,
`TestRustWorkerPromptGoParity`, `TestRustWorkerCancellationGoParity`, `TestRustWorkerAnswerGoParity`,
`TestRustGatewayClaudeLaunch` extended to every harness with a fake adapter.

### WP07 Sessions, events and workspaces

Session lifecycle routes (`POST /api/sessions`, `PATCH`, stop, restart, resume, fork, harness,
tools, close and reopen), the live session list and detail beyond saved rows, `/api/agent-sessions`,
`/api/agent-snapshot`, the events hub (`/api/events` topics and table invalidation), reaper,
auto-resume, start bookkeeping, worktrees, folders and project discovery, recent folders, session
Git routes (status, commit, PR, merge) and GitHub repo, branch and checkout for clones.
Owns `rustlibs/host/src/gateway/sessions/`, `events.rs`, `worktrees.rs`.
Accept: `TestRustSessionLifecycleGoParity` and `TestRustEventsGoParity` (new),
`TestRustWorkerRestartGoParity`, the UI e2e suite against the Rust gateway.

### WP08 MCP server, OAuth, tools and code mode

`/mcp` with chat bearers and OAuth clients, the OAuth authorization server and metadata, every tool
in the tools table (consider the official `rmcp` crate), code mode on `ap_codemode` (`execute`,
`wait_cell`, `tool_search`, `POST /api/exec` and the worker `/exec*` protocol), agent tasks
(`run_helper`, `send_message`, `reply`, `tasks`, `wait`), the worker chat tools relay and `show`.
Owns `rustlibs/host/src/gateway/mcp/`; promotes `gateway/crew_tool_auth` from test-only.
Accept: `TestRustMCPGoParity` (new; tool list, schemas and results for a scripted session),
`TestToolInventory` names served by Rust, OAuth conformance fixture.

`TestRustMCPCodeGoParity` checks the dynamic catalogue and calls through Streamable HTTP, SSE
and stdio from a private chat snapshot. `TestRustMCPStagingGoParity` compares project and plugin
servers in the launch snapshot. `TestRustMCPPeerOAuthGoParity` checks renewal by Go Main and
reuse of its new access token before replication, then exercises Rust takeover of an overdue
credential under WP11’s node-order renewal policy. Native harness projections and pinned npm trees
remain in WP04.
`TestRustMCPGoParity` covers legacy batches and current stateless discovery, routing headers, and
subscription acknowledgments. `TestRustMCPWorkerExecGoParity` covers shell output caps,
script progress and stored images, and relay streaming after the gateway address changes.

### WP09 Mesh, tailnet, public access

Tailscale LocalAPI client (Unix socket, macOS app TCP plus token, Windows pipe; never the
`tailscale` command), discovery, policy, probes and pairing, enrollment and revocation, peer
listener and proxy, `?node=` forwarding for every route, `/api/machine`, `/api/nodes`,
`/api/topology`, `/api/settings` (public and sharing), `gateway sharing *`, `gateway join`,
public access with the nonce self-probe over verified TLS and `AGENTPACK_PUBLIC_URL`.
Owns `rustlibs/host/src/gateway/mesh/`.
Accept: `TestRustMeshGoParity` (new; a Go and a Rust gateway pair, proxy reads and writes both
ways), public-access probe fixture, older-peer 404 tolerance.

### WP10 Replication, Main, archive and moves

State sync (`/api/sync/log`, `/api/sync/events`, cursors per origin, relays) on `ap_db` replication
ops, replication effects, Main selection and epoch release (`gateway main set`, `archive-ready`,
`/api/sync/main/release`), the hourly archive mover and archived reads, content locations and
`/api/cache/{cache_key}`, session moves, Library replication peers, legacy history restore, and
Go's schema migrations for homes older than the bootstrap schema.
Owns `rustlibs/host/src/gateway/replication/`.
Accept: `TestRustReplicationGoParity` (new; mixed Go/Rust mesh converges), `TestRustCrewArchiveGoParity`,
`TestRustStateInspectionGoParity`, move handover fixture.

The live move fixtures exercise an accepted thin bundle after a local clone, a full-history retry
when prerequisites are absent, source acknowledgments before background bundling, and source
ownership after a failed transfer. The Git LFS case compares committed bytes in the destination
checkout with edited bytes in its linked worktree. The destination installs each validated object
through the repository’s configured LFS store and removes the private incoming ref after each attempt.
The GitHub and SSH cases compare Go and Rust clone preparation. GitHub moves use the forwarded
account’s session override, project binding, owner login, unique organization membership, or
default identity. The recorded move cases use a schema snapshot and enforce the two-second
wall-time limit from fixture setup through gateway shutdown.

### WP11 Credentials

Agent sign-ins (hidden login terminals, `/api/agents`, shared rows, renewal turns, lending,
reload after sign-in), MCP connections, logins, approvals, rotation and Vault sealing
(`/api/mcp/*`, `/mcp-oauth/callback`, `gateway vault-*`, `mcp login|logout|connections|approve`,
`mcp-bridge`), Git identities and GitHub device login (`/api/git-identit*`, `ap git *`), env
connections and `/api/sessions/{id}/agent-env`, all through `ap_secrets` ops.
Owns `rustlibs/host/src/gateway/credentials/` and per-harness login ops.
Accept: `TestRustCredentialsGoParity` (new; a sign-in made on Go is renewed by Rust and the reverse,
no double refresh), redaction fixtures, keychain rule (attributes only) on macOS.

### WP12 Projects, packages, Library and apps

`/api/projects*`, `/api/packages`, `/api/library/*` (catalog, packages, agentpacks, drafts),
project packs and origins, `ap pack *` and automatic folding on install, package reload,
project apps (definitions, env, bindings, start, stop,
logs) over WP05 app workers, `/api/settings` panes outside mesh, OMP settings and models.
Owns `rustlibs/host/src/gateway/projects/`.
Accept: `TestRustProjectsGoParity`, `TestRustLibraryGoParity`, the pack cases in
`TestRustCLIGoParity`, and a saved-package round trip against a Go peer.

`TestRustCLIGoParity/first_git_install` covers the first implicit install, origin promotion and reopening
a fresh checkout. The pack-move fixture compares app-only ejection and staged pack files. The CLI
status fixture checks a checkout edited after folding against the Library head.

`TestRustProjectsGoParity` covers account-bound MCP login settings, stale plugin selections and
publication of supported package stages before an idle restart. The scoped-plugin fixture runs
both bridges using the staged arguments and verifies that a sealed header reaches a loopback MCP
server. The staged configuration contains the credential ID and no header value.

`TestRustLibraryGoParity` compares exact version lookup and catalog entries through a loopback
upstream, draft review of changed pins and unavailable package bytes, and artifact previews for
multiple modes. `TestRustLibrarySavedPackageGoParity` compares the revision digest for equivalent and
independently edited heads and checks that Rust publishes a linked pack's stage before asking an
active worker to restart when idle. Artifact extract and put-back apply to tracked skill trees and
commands and agents with supported frontmatter, including projects with unrelated verified packages.
The round-trip fixture compares skill, command and agent output digests and authored provenance
across all seven harnesses. It exercises package-path, authored-file and MCP selectors in three
modes, including a mode with base none, and checks the Git index and a competing skill provider.
A process-kill test covers recovery of the selected index entries, definition files and mode pointers.
The artifact inventory verifies each installed pin before looking for duplicates, including files
projected by a plugin's declared paths. Both hosts report an incomplete inventory and refuse moves
when a competing installed pin lacks a verified digest. The move fixture also verifies authored
Claude and Codex instructions and rules survive publication. The move fixture also checks the
authored hook tree, Claude output styles, and selected native settings on both sides of the move,
including managed MCP fields and the unchanged authored configuration. Full-mode publication
merges the authored Codex hook seed with managed hooks in selected modes. The launch fixture
compares the workspace and user hooks on cold and warm targeted launches. Extract also refuses a
source projection when a harness
reports that it would lose tool or model settings. The Rust gateway opens the Library registry
through the required state database. The transitional Go gateway registers Library routes when it
has a Library store.

### WP13 Crew completion

Crew agents, memories, wakes and wake runs, thread blobs, continue, answer, progress, turn execution,
relay, Build start across the mesh, and the Crew-only MCP tools. Builds on
`rustlibs/host/src/gateway/crew_threads/`.
Accept: `TestRustCrewThreadsGoParity`, `TestRustCrewThreadWritesGoParity`, `TestRustCrewPostGoParity`,
`TestRustCrewWakeOutcomesGoParity` extended to scheduling, a full turn with a fake adapter.

`TestRustCrewToolsGoParity` runs a fake ACP adapter through Code Mode. It checks a follow-up posted
while the turn is active, verifies that Claude sees the saved skill on its next ACP launch, and
stops a live turn through ACP cancellation. `TestRustCrewTellWakeGoParity` retries pending Crew posts
when a wake is claimed and verifies one delivered post across both hosts. `TestRustCrewBuildGoParity`
claims a checkout through an SSH alias and a cached GitHub rename. `TestRustCrewBuildMeshGoParity`
verifies Build claims in both directions using authenticated Go and Rust peer handlers and a fake
Tailscale LocalAPI.

`TestRustCrewTellGoParity` admits an owner's browser prompt, resolves a Unicode Crew mention,
and checks that only the owner's mention authorizes one idempotent post through MCP.

### WP14 Usage, limits, push and updates

`/api/usage`, `/api/limits` and refresh, limits after turns, per-harness limits and account
readers as harness library ops, Web Push keys, subscriptions and delivery (VAPID, RFC 8291),
`/api/version/latest`, `/api/node/update`, `gateway restart-after-update`.
Owns `rustlibs/host/src/gateway/usage.rs`, `push.rs`, `update.rs`.
Accept: `TestRustUsageGoParity` and `TestRustPushGoParity` (new; encrypted payload decrypts with a
test subscription), limits fixtures per harness.

`TestRustLimitsGoParity` runs all seven native probes against isolated fixtures and compares their
stored hourly samples. The push fixture verifies the VAPID signature and decrypts deliveries from
both gateways. `TestRustUpdateGoParity` compares release lookup, observable update phases, and an
installer download failure. The detached restart is exercised by `TestRustGatewayEntrypointGoParity`.

### WP15 Release cutover

Build the four release targets from Cargo (cargo-zigbuild for Linux glibc 2.17) and drop Go from
GoReleaser, the installers, `scripts/local-release.sh`, the DMG and Sparkle scripts and the release
workflow (WAL and state-exchange checks run against the Rust host). Keep the install layout,
manifest and `libs.lock` unchanged; `verify-installed` already reads them. Convert every
`TestRust…GoParity` into Rust tests over recorded Go fixtures before deleting `cmd/agentpack`,
`internal/`, `integration/` Go parity harnesses and `gateway deploy` (replaced by a script).
Accept: the release workflow green on all four release targets with no Go toolchain, installed
`ap --version` and a state exchange on each, `scripts/host-parity.py` shows no `missing` rows.

#### Candidate builds and fixture replay

The owner-only `rust-release` dispatch builds and qualifies one archive on each target runner.
Supply the eleven published `lib/…/v…` tags in `rust_library_tags`. It consumes their SHA-256
manifests and the pinned standalone UI, then uploads a single candidate set with both installers
and `checksums.txt`. On macOS, `sign_snapshot` signs `ap` with the same Developer ID team as the
independently signed dylibs. Qualification verifies the signature, hardened runtime and timestamp
of each installed native binary. The lane produces workflow artifacts for review.

To build locally, supply the verified `ui.current` and `ui/<sha256>/` in the UI root. The library
input root has one directory per library with its independent release manifest and artifacts.
Code Mode also carries the published notices for each target.

```sh
make rust-release VERSION=0.0.0-dev.candidate RUST_RELEASE_ARGS='--target darwin/arm64 --ui /tmp/ui --libraries /tmp/libs --output /tmp/rust-candidate'
python3 scripts/qualify-rust-host.py --candidate /tmp/rust-candidate --version 0.0.0-dev.candidate
```

Repeat on the native runners and use `python3 scripts/rust-release.py assemble --version VERSION OUTPUT`
with all five archives in one directory. For a signed macOS candidate, pass `--sign-macos` to the
builder and `--signed` to the qualifier, using the release signing identity and team configuration.

##### Historical Go recorder

Run the recorder commands below from the pre-cutover checkout `cd114a0b`.
Record fixtures through its differential test. In the Go branch of a synthetic
scenario, pass the request inputs and the observed Go outputs to `recordGoParity`. It writes
only when `AGENTPACK_RECORD_PARITY` points to an absolute directory. Record the fields the
transitional test compares. Normalize generated origins, addresses and temporary paths at the
point of observation. Keep filesystem and SQLite setup synthetic. Never record a live home,
credentials, or traffic from a running account.

```sh
# Export absolute paths to the candidate host and each native library the selected tests use.
# The Crew cases use AGENTPACK_RUST_HOST, AGENTPACK_RUST_DB and, for memories, AGENTPACK_RUST_SECRETS.
scripts/record-host-parity.sh '^TestRustCrew(Agents|Answer|CIWake|Memories|Relay|Tell|Threads|WakeSchedule|Wakes)GoParity$' ./integration
(cd rustlibs && AGENTPACK_REQUIRE_PARITY_REPLAY=1 cargo t -p ap-host recorded_crew)
scripts/host-parity.py --replays
```

For the Cursor, Grok, OMP and OpenCode launch fixtures, pin the candidate in
`AGENTPACK_RUST_HOST`, set `AGENTPACK_RUST_PM` and `AGENTPACK_LIB_PM` to the same
PM library, and set `AGENTPACK_RUST_CURSOR`, `AGENTPACK_RUST_GROK`,
`AGENTPACK_RUST_OMP` and `AGENTPACK_RUST_OPENCODE` to the matching libraries.
`AGENTPACK_RUST_CLAUDE` also enables the Cursor overlay switch-away check.

```sh
harnesses='cursor|grok|omp|opencode'
pattern="^TestRustLaunchGoParity$/^((${harnesses})(_(direct_mcp|hooks))?|named_mode)$/^(${harnesses})$"
scripts/record-host-parity.sh "$pattern" ./integration
```

Use the `recorded_integration_launch_` filter in `parity_replay` for the launcher scenarios and
`recorded_launch_opencode_probe` in the `ap-host` unit test executable for the probe.

To replay a recording from the Rust checkout, add a Rust `recorded_` test under
`rustlibs/host/tests/parity_replay/`. Reuse the isolated host and fixture readers in
`parity_replay.rs`. Drive prerequisites in the Rust test and compare the host's live
responses with the recording. Keep tests under two seconds and make timeouts and process
cleanup part of any loopback server driver. To verify the replay runner itself is independent
of Go, build `cargo test --locked -p ap-host --test parity_replay --no-run` and run its printed
executable directly with a `PATH` that contains no Go toolchain and with
`AGENTPACK_REQUIRE_PARITY_REPLAY=1`. The host children also get a cleared environment, scratch
homes and a `PATH` without Go.
For the Windows scheduler replay, add `--features windows-scheduler-replay` and run the Windows gateway
filter with `--test-threads=1`. The historical recording job uses the default build to exercise PowerShell.

To record the gateway group, set `AGENTPACK_RUST_HOST_TEST` to the `ap-host` unit-test executable
from `cargo test -p ap-host --bin ap-host --no-run` for the diagnostic sender, then run
`scripts/record-host-parity.sh '^TestRust.*GoParity$' ./internal/gateway`. The gateway replays use
local peer recordings on both sides of mixed-host exchanges. Run `recorded_gateway_` to include
the log-forwarding case in the unit-test executable. For the linked-pack idle reload set
`AGENTPACK_RUST_{AGY,CLAUDE,CODEX,CURSOR,GROK,OMP,OPENCODE}` to the seven harness libraries. The
checkout cases need Git on `PATH`, and the Move LFS recorder and replay also need Git LFS.
For the rolling-upgrade proof, pin DB and PM and run
`scripts/record-host-parity.sh '^TestRustRollingUpgradeGoParity$' ./internal/gateway`. Replay
with `recorded_gateway_rolling_upgrade` and run `bun run test src/lib/api.test.ts` from `ui/`
for the recorded older-peer 404. The Crew Tools recorder and replay need Python 3 and the
pinned DB, PM, Secrets, Claude and executable Code Mode libraries. Record them with
`scripts/record-host-parity.sh '^TestRustCrewToolsGoParity$'`, then run `recorded_crew_tools_`.

The recorded suites cover static HTTP, gateway headers and account reset, worker signaling and
state hooks, hook dispatch, Main and archive readiness, mesh commands, PM digests and pin
precedence, staged inventory, state inspection and cutover status across SQLite transactions, WAL
self-check, the version-58 state upgrade, Crew agent edits, answers, thread reads, memories, wake
schedules, replies, turn chat reuse with attachments, archive writes and worker guards, offline
delivery retries and Build results,
worker conversations, answer races, prompt capacity and queue
controls, cancellation, restarts and app logs, chat start, stop, resume, agent switching and
private forks, shell launches, POSIX terminal attachment and restart, startup and manual worktree
cleanup, browser claims and startup, gateway event streams and disconnects, Library invalidation, session reaping and automatic resume, fresh
state bootstrap, usage scope, and diagnostics
queries, routes, redacted bundles and the graceful shutdown trace. The Crew recorder captures the
synthetic SQL setup, HTTP sequence and durable state. The seven Crew wake-outcome cases run in the host unit test binary
against Go's recorded outcomes. Build it with `cargo test --locked -p ap-host --bin ap-host --no-run`,
then run the printed binary with `--ignored recorded_crew_wake_`, the native DB pin, and Go absent
from `PATH`. The worker recorder hashes large payloads after observing Go's tail eviction and SQLite replay.
Keep the version-58 migration input and diagnostic redaction cases when moving the remaining parity
assets out of the Go tree. `scripts/host-parity.py --replays` checks the Go test names against fixture
directories and Rust test references. It reports incomplete coverage until every scenario is
recorded and has a replay.

#### Cutover checklist

The staged cutover uses `testdata/parity/inventory.json` for the Go reference and historical
proof links. While the final Go source is available, regenerate the inventory and run
`scripts/host-parity.py --freeze`. After source removal, `scripts/host-parity.py --cutover` gates
the product release on closed inventory rows and complete replay coverage. It also checks
that the Windows launcher dispatch no longer reports frozen staging as unavailable. For the
notarized snapshot, dispatch `host-snapshot` with `sign_snapshot=true` and the successful
Rust candidate run ID in `rust_candidate_run_id`. The snapshot reuses the already qualified
archives and starts the ARM64 bundled host in a temporary home.

1. Close every `missing` and `partial` command, route, side-listener, task, tool, harness and
   package row. Keep proof for all `done` rows. Review every `drop` row and confirm its replacement
   or intentional retirement. Replace the three `ap deploy` forms with the local release and
   gateway deployment scripts and exercise them against a scratch target.
2. Require `scripts/host-parity.py --replays` to report full coverage of the live
   `TestRust…GoParity` inventory. Port the remaining installer and release checks to run without Go.
   While the inventory can still run against Go, regenerate both route goldens and save the reviewed
   final inventory with its proof links. Switch the
   checker to the frozen inventory and recorded coverage before deleting their Go sources.
3. Qualify the Go-free candidate on all four target runners. Verify the signed macOS app and DMG,
   Sparkle feed and local deployment path with the same library and UI pins. Switch shipping to
   the Rust archives and a Cargo-based macOS bundle. Verify install, upgrade, WAL, state exchange,
   and a rolling release against supported running peers while the Go reference is available.
4. Remove the Go `integration/` parity harnesses first, after their replay and remaining installer
   and release checks pass with Go absent from `PATH`. Remove `cmd/agentpack` next after the command
   table and Rust release prove all entrypoints. Remove `internal/` last, after all package and
   side-listener rows have proofs or approved drops. Move shared assets first (SQL migrations,
   Code Mode prelude, conversation renderer, OMP settings and test goldens) and verify that no
   Cargo source or release script refers to a removed Go directory.
5. Remove the Go setup, GoReleaser, Go release smokes and associated build assets after the
   five-target Rust workflow passes end to end with the Go toolchain absent. Verify the macOS and
   Linux shell installer and Windows PowerShell installer with the final version-pinned archives.
   Keep both version-pinned install commands in the release header and attach both installers and
   `checksums.txt` to the same release.

## Commands

<!-- inventory:commands -->
| Go item | Rust | Rust ref | Proof | WP |
| --- | --- | --- | --- | --- |
| `ap` | done | `rustlibs/host/src/main.rs#entrypoint::open()` | `integration/rust_host_entrypoint_unix_test.go#TestRustGatewayEntrypointGoParity`; `rustlibs/host/tests/parity_replay/integration_entrypoint.rs#fn recorded_integration_gateway_entrypoint_concurrent_start` | — |
| `ap --debug` | done | `rustlibs/host/src/cli/parse.rs#fn launcher_options_keep_harness_arguments` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/src/cli/parse.rs#fn launcher_options_keep_harness_arguments` | WP03 |
| `ap --definition-root` | done | `rustlibs/host/src/cli/definition.rs#fn resolve` | `integration/rust_host_cli_test.go#split_roots`; `integration/rust_host_cli_test.go#TestRustCLIGoParity` | WP03 |
| `ap --env` | done | `rustlibs/host/src/cli/definition.rs#fn resolve` | `integration/rust_host_cli_test.go#split_roots`; `integration/rust_host_cli_test.go#TestRustCLIGoParity` | WP03 |
| `ap --mode` | done | `rustlibs/host/src/cli/definition.rs#fn resolve` | `integration/rust_host_cli_test.go#definition_bytes`; `integration/rust_host_cli_test.go#TestRustCLIGoParity` | WP03 |
| `ap --no-progress` | done | `rustlibs/host/src/cli/definition.rs#fn resolve` | `integration/rust_host_cli_test.go#definition_bytes`; `integration/rust_host_cli_test.go#TestRustCLIGoParity` | WP03 |
| `ap --project-root` | done | `rustlibs/host/src/cli/definition.rs#fn resolve` | `integration/rust_host_cli_test.go#split_roots`; `integration/rust_host_cli_test.go#TestRustCLIGoParity` | WP03 |
| `ap --proxy` | done | `rustlibs/host/src/launch/claude/proxy.rs#struct Proxy` | `integration/rust_host_claude_proxy_test.go#TestRustClaudeProxyGoParity` | WP04 |
| `ap --quiet` | done | `rustlibs/host/src/cli/definition.rs#fn resolve` | `integration/rust_host_cli_test.go#definition_bytes`; `integration/rust_host_cli_test.go#TestRustCLIGoParity` | WP03 |
| `ap --strict-external` | done | `rustlibs/host/src/cli/parse.rs#fn launcher_options_keep_harness_arguments`; `rustlibs/host/src/launch/mod.rs#fn strict_refusal` | `integration/rust_host_cli_test.go#split_roots`; `rustlibs/host/src/cli/parse.rs#fn launcher_options_keep_harness_arguments`; `integration/rust_host_launch_unix_test.go#strict_contract` | WP03 |
| `ap --version` | done | `rustlibs/host/src/main.rs#"--version"` | `integration/rust_host_entrypoint_unix_test.go#TestRustGatewayEntrypointGoParity`; `rustlibs/host/tests/parity_replay/integration_entrypoint.rs#fn recorded_integration_gateway_entrypoint_concurrent_start` | — |
| `ap --workspace` | done | `rustlibs/host/src/cli/definition.rs#fn resolve` | `integration/rust_host_cli_test.go#split_roots`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap --yolo` | done | `rustlibs/host/src/cli/parse.rs#fn launcher_options_keep_harness_arguments` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/src/cli/parse.rs#fn launcher_options_keep_harness_arguments` | WP03 |
| `ap add` | done | `rustlibs/host/src/cli/definition/package.rs#fn run` | `integration/rust_host_cli_test.go#definition_bytes`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap add --plugin` | done | `rustlibs/host/src/cli/definition/github.rs#fn catalog_plugin` | `integration/rust_host_marketplace_test.go#named_plugin_and_shared_refs`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap agent` | done | `rustlibs/host/src/launch/cursor.rs` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_cursor_named`; `integration/rust_host_launch_windows_test.go#TestRustLaunchGoParity` | — |
| `ap agy` | done | `rustlibs/host/src/launch/agy.rs` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_agy_unowned_overlay`; `rustlibs/host/tests/parity_replay/integration_launch.rs` | WP04 |
| `ap ap` | done | `rustlibs/host/src/cli/mod.rs#fn dispatch` | `integration/rust_host_cli_test.go#front_end`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap claude` | done | `rustlibs/host/src/launch/claude.rs`; `rustlibs/host/src/pm/frozen/unix/launch.rs#fn claude_bundle_only` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `integration/rust_host_launch_unix_test.go#claude_extra_bundle`; `rustlibs/host/tests/parity_replay/integration_launch.rs` | WP04 |
| `ap codex` | done | `rustlibs/host/src/launch/codex.rs` | `integration/rust_host_codex_launch_unix_test.go#testCodexTerminalLifecycle`; `rustlibs/host/tests/parity_replay/integration_launch.rs` | WP04 |
| `ap config` | done | `rustlibs/host/src/cli/catalog.rs` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap config compare` | done | `rustlibs/host/src/cli/definition/receipts.rs#fn compare` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap config compare --json` | done | `rustlibs/host/src/cli/definition/receipts.rs#fn compare` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap cursor-agent` | done | `rustlibs/host/src/launch/cursor.rs` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_cursor` | — |
| `ap deploy` | drop | — | — | WP15 |
| `ap deploy --binary` | drop | — | — | WP15 |
| `ap deploy --dry-run` | drop | — | — | WP15 |
| `ap eject` | done | `rustlibs/host/src/cli/definition/eject.rs#fn run` | `integration/rust_host_cli_test.go#full_frozen_staging`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap eject --remove` | done | `rustlibs/host/src/cli/definition/eject.rs#fn run` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap env` | done | `rustlibs/host/src/cli/catalog.rs` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap env bind` | done | `rustlibs/host/src/cli/definition/environment.rs#fn run` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap env bind --project` | done | `rustlibs/host/src/cli/definition/environment.rs#fn run` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap env export` | done | `rustlibs/host/src/cli/definition/environment/bundle.rs` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap env export --from` | done | `rustlibs/host/src/cli/definition/environment/bundle.rs` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap env import` | done | `rustlibs/host/src/cli/definition/environment/bundle.rs` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap env import --dir` | done | `rustlibs/host/src/cli/definition/environment/bundle.rs` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap env import --name` | done | `rustlibs/host/src/cli/definition/environment/bundle.rs` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap env init` | done | `rustlibs/host/src/cli/definition/environment.rs#fn init` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap env init --dir` | done | `rustlibs/host/src/cli/definition/environment.rs#fn init` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap env init --from` | done | `rustlibs/host/src/cli/definition/environment.rs#fn init` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap env init --name` | done | `rustlibs/host/src/cli/definition/environment.rs#fn init` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap env list` | done | `rustlibs/host/src/cli/definition/environment.rs#fn run` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap env restore` | done | `rustlibs/host/src/cli/definition/environment.rs` | `integration/rust_host_cli_test.go#full_frozen_staging`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap env status` | done | `rustlibs/host/src/cli/definition/environment.rs#fn run` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap env unuse` | done | `rustlibs/host/src/cli/definition/environment.rs#fn run` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap env use` | done | `rustlibs/host/src/cli/definition/environment.rs#fn run` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap env use --project` | done | `rustlibs/host/src/cli/definition/environment.rs#fn run` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap extra` | done | `rustlibs/host/src/cli/catalog.rs` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap extra sync-claude` | done | `rustlibs/host/src/cli/definition/extra.rs#fn run` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap extra sync-claude --dry-run` | done | `rustlibs/host/src/cli/definition/extra.rs#fn run` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap gateway` | done | `rustlibs/host/src/cli/catalog.rs` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap gateway desktop-enable` | done | `rustlibs/host/src/gateway/lifecycle.rs#fn desktop_enable` | `integration/rust_host_service_test.go#TestRustGatewayServiceGoParity`; `rustlibs/host/tests/parity_replay/integration_service.rs#fn recorded_integration_gateway_service_run` | — |
| `ap gateway desktop-url` | done | `rustlibs/host/src/main.rs#"desktop-url"`; `rustlibs/host/src/gateway/lifecycle.rs#fn desktop_url` | `integration/rust_host_service_test.go#TestRustGatewayServiceGoParity`; `rustlibs/host/tests/parity_replay/integration_service.rs#fn recorded_integration_gateway_service_run` | — |
| `ap gateway install` | done | `rustlibs/host/src/main.rs#action == "install"`; `rustlibs/host/src/gateway/service.rs`; `rustlibs/host/src/gateway/launchd.rs`; `rustlibs/host/src/gateway/scheduler.rs` | `integration/rust_host_registration_linux_test.go#TestRustGatewayRegistrationGoParity`; `rustlibs/host/tests/parity_replay/integration_systemd.rs`; `integration/rust_host_registration_darwin_test.go#TestRustGatewayLaunchAgentGoParity`; `rustlibs/host/tests/parity_replay/integration_launchd.rs#fn recorded_integration_launch_agent_install`; `integration/rust_host_scheduler_windows_test.go#TestRustGatewayTaskSchedulerGoParity`; `rustlibs/host/tests/parity_replay/integration_windows_scheduler.rs` | — |
| `ap gateway join` | done | `rustlibs/host/src/gateway/mesh/cli.rs#fn command` | `integration/rust_host_mesh_test.go#TestRustMeshCommandsGoParity` | — |
| `ap gateway main` | done | `rustlibs/host/src/gateway/replication/main.rs#fn command` | `integration/rust_host_replication_test.go#TestRustMainGoParity` | — |
| `ap gateway main archive-ready` | done | `rustlibs/host/src/gateway/replication/main.rs#fn command` | `integration/rust_host_replication_test.go#TestRustMainGoParity` | — |
| `ap gateway main archive-ready --empty` | done | `rustlibs/host/src/gateway/replication/main.rs#fn command` | `integration/rust_host_replication_test.go#TestRustMainGoParity` | — |
| `ap gateway main set` | done | `rustlibs/host/src/gateway/replication/main.rs#fn command` | `integration/rust_host_replication_test.go#TestRustMainGoParity` | — |
| `ap gateway passwd` | done | `rustlibs/host/src/main.rs#action == "passwd"`; `rustlibs/host/src/state/accounts.rs` | `integration/rust_host_accounts_unix_test.go#TestRustGatewayUsersGoParity`; `rustlibs/host/tests/parity_replay/integration_accounts.rs#fn recorded_integration_gateway_users_setup_required` | — |
| `ap gateway reset-owner` | done | `rustlibs/host/src/state/accounts.rs#fn reset_owner` | `integration/rust_host_gateway_test.go#TestRustGatewayAccountsGoParity` | — |
| `ap gateway restart` | done | `rustlibs/host/src/gateway/entrypoint.rs#fn schedule_restart` | `integration/rust_host_entrypoint_unix_test.go#TestRustGatewayEntrypointGoParity`; `rustlibs/host/tests/parity_replay/integration_entrypoint.rs#fn recorded_integration_gateway_entrypoint_concurrent_start` | — |
| `ap gateway restart-after-update` | done | `rustlibs/host/src/main.rs#"restart-after-update"` | `integration/rust_host_entrypoint_unix_test.go#TestRustGatewayEntrypointGoParity`; `rustlibs/host/tests/parity_replay/integration_entrypoint.rs#fn recorded_integration_gateway_entrypoint_concurrent_start` | — |
| `ap gateway serve` | done | `rustlibs/host/src/main.rs#action == "serve"` | `integration/rust_host_lifecycle_test.go#TestRustGatewayLifecycleGoParity`; `rustlibs/host/tests/parity_replay/integration_service.rs#fn recorded_integration_gateway_lifecycle_identity` | — |
| `ap gateway serve --listen` | done | `rustlibs/host/src/main.rs#"--listen"` | `integration/rust_host_lifecycle_test.go#TestRustGatewayLifecycleGoParity`; `rustlibs/host/tests/parity_replay/integration_service.rs#fn recorded_integration_gateway_lifecycle_identity` | — |
| `ap gateway sharing` | done | `rustlibs/host/src/gateway/mesh/cli.rs#fn command` | `integration/rust_host_mesh_test.go#TestRustMeshCommandsGoParity` | — |
| `ap gateway sharing allow` | done | `rustlibs/host/src/gateway/mesh/cli.rs#fn command` | `integration/rust_host_mesh_test.go#TestRustMeshCommandsGoParity` | — |
| `ap gateway sharing off` | done | `rustlibs/host/src/gateway/mesh/cli.rs#fn command` | `integration/rust_host_mesh_test.go#TestRustMeshCommandsGoParity` | — |
| `ap gateway sharing on` | done | `rustlibs/host/src/gateway/mesh/cli.rs#fn command` | `integration/rust_host_mesh_test.go#TestRustMeshCommandsGoParity` | — |
| `ap gateway sharing revoke` | done | `rustlibs/host/src/gateway/mesh/cli.rs#fn command` | `integration/rust_host_mesh_test.go#TestRustMeshCommandsGoParity` | — |
| `ap gateway sharing status` | done | `rustlibs/host/src/gateway/mesh/cli.rs#fn command` | `integration/rust_host_mesh_test.go#TestRustMeshCommandsGoParity` | — |
| `ap gateway start` | done | `rustlibs/host/src/main.rs#action == "start"`; `rustlibs/host/src/gateway/entrypoint.rs` | `integration/rust_host_entrypoint_unix_test.go#TestRustGatewayEntrypointGoParity`; `rustlibs/host/tests/parity_replay/integration_entrypoint.rs#fn recorded_integration_gateway_entrypoint_concurrent_start` | — |
| `ap gateway status` | done | `rustlibs/host/src/gateway/lifecycle.rs#fn status` | `integration/rust_host_entrypoint_unix_test.go#TestRustGatewayEntrypointGoParity`; `rustlibs/host/tests/parity_replay/integration_entrypoint.rs#fn recorded_integration_gateway_entrypoint_concurrent_start` | — |
| `ap gateway stop` | done | `rustlibs/host/src/main.rs#action == "stop"`; `rustlibs/host/src/gateway/lifecycle.rs` | `integration/rust_host_lifecycle_test.go#TestRustGatewayLifecycleGoParity`; `rustlibs/host/tests/parity_replay/integration_service.rs#fn recorded_integration_gateway_lifecycle_identity` | — |
| `ap gateway stop-agents` | done | `rustlibs/host/src/gateway/lifecycle.rs#fn stop_agents` | `integration/rust_host_sessions_test.go#TestRustSessionLifecycleGoParity` | — |
| `ap gateway uninstall` | done | `rustlibs/host/src/main.rs#action == "uninstall"`; `rustlibs/host/src/gateway/service.rs`; `rustlibs/host/src/gateway/launchd.rs`; `rustlibs/host/src/gateway/scheduler.rs` | `integration/rust_host_registration_linux_test.go#TestRustGatewayRegistrationGoParity`; `integration/rust_host_registration_darwin_test.go#TestRustGatewayLaunchAgentGoParity`; `rustlibs/host/tests/parity_replay/integration_launchd.rs#fn recorded_integration_launch_agent_install`; `integration/rust_host_scheduler_windows_test.go#TestRustGatewayTaskSchedulerGoParity`; `rustlibs/host/tests/parity_replay/integration_systemd.rs`; `rustlibs/host/tests/parity_replay/integration_windows_scheduler.rs` | — |
| `ap gateway user` | done | `rustlibs/host/src/state/accounts.rs#USER_HELP` | `integration/rust_host_gateway_test.go#TestRustGatewayAccountsGoParity` | — |
| `ap gateway user add` | done | `rustlibs/host/src/main.rs#action == "add"`; `rustlibs/host/src/state/accounts.rs` | `integration/rust_host_accounts_unix_test.go#TestRustGatewayUsersGoParity`; `rustlibs/host/tests/parity_replay/integration_accounts.rs#fn recorded_integration_gateway_users_setup_required` | — |
| `ap gateway user disable` | done | `rustlibs/host/src/main.rs#action == "disable"`; `rustlibs/host/src/state/accounts.rs` | `integration/rust_host_accounts_unix_test.go#TestRustGatewayUsersGoParity`; `rustlibs/host/tests/parity_replay/integration_accounts.rs#fn recorded_integration_gateway_users_setup_required` | — |
| `ap gateway user list` | done | `rustlibs/host/src/main.rs#action == "list"`; `rustlibs/host/src/state/accounts.rs` | `integration/rust_host_accounts_unix_test.go#TestRustGatewayUsersGoParity`; `rustlibs/host/tests/parity_replay/integration_accounts.rs#fn recorded_integration_gateway_users_setup_required` | — |
| `ap gateway vault-finish-login` | done | `rustlibs/host/src/gateway/credentials/vault_fence.rs#cli_vault_finish_login` | `rustlibs/host/src/gateway/credentials/tests.rs`; `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `ap gateway vault-finish-rotation` | done | `rustlibs/host/src/gateway/credentials/vault_fence.rs#cli_vault_credential_action` | `rustlibs/host/src/gateway/credentials/tests.rs`; `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `ap gateway vault-init` | done | `rustlibs/host/src/gateway/credentials/vault_fence.rs#cli_vault_init` | `rustlibs/host/src/gateway/credentials/tests.rs`; `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `ap gateway vault-seal-mcp` | done | `rustlibs/host/src/gateway/credentials/vault_fence.rs#cli_vault_credential_action` | `rustlibs/host/src/gateway/credentials/tests.rs`; `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `ap gateway whoami` | done | `rustlibs/host/src/state/accounts.rs#Command::Bind` | `integration/rust_host_gateway_test.go#TestRustGatewayAccountsGoParity` | — |
| `ap git` | done | `rustlibs/host/src/gateway/credentials/git_cli.rs#run` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `ap git bind` | done | `rustlibs/host/src/gateway/credentials/git_cli.rs#run` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `ap git identity` | done | `rustlibs/host/src/gateway/credentials/git_cli.rs#run` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `ap git identity add` | done | `rustlibs/host/src/gateway/credentials/git_cli.rs#run` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `ap git identity add --email` | done | `rustlibs/host/src/gateway/credentials/git_cli.rs#run` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `ap git identity add --key` | done | `rustlibs/host/src/gateway/credentials/git_cli.rs#run` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `ap git identity add --name` | done | `rustlibs/host/src/gateway/credentials/git_cli.rs#run` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `ap git identity add --no-key` | done | `rustlibs/host/src/gateway/credentials/git_cli.rs#run` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `ap git identity default` | done | `rustlibs/host/src/gateway/credentials/git_cli.rs#run` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `ap git identity delete` | done | `rustlibs/host/src/gateway/credentials/git_cli.rs#run` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `ap git identity delete --yes` | done | `rustlibs/host/src/gateway/credentials/git_cli.rs#run` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `ap git identity list` | done | `rustlibs/host/src/gateway/credentials/git_cli.rs#run` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `ap git unbind` | done | `rustlibs/host/src/gateway/credentials/git_cli.rs#run` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `ap git which` | done | `rustlibs/host/src/gateway/credentials/git_cli.rs#run` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `ap grok` | done | `rustlibs/host/src/launch/grok.rs` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_grok` | — |
| `ap hook-exec` | done | `rustlibs/host/src/launch/hook.rs` | `integration/rust_host_hook_test.go#TestRustHookExecGoParity` | — |
| `ap hook-exec --event` | done | `rustlibs/host/src/launch/hook.rs` | `integration/rust_host_hook_test.go#TestRustHookExecGoParity` | — |
| `ap hook-exec --file` | done | `rustlibs/host/src/launch/hook.rs` | `integration/rust_host_hook_test.go#TestRustHookExecGoParity` | — |
| `ap hook-exec --session` | done | `rustlibs/host/src/launch/hook.rs` | `integration/rust_host_hook_test.go#TestRustHookSessionStateGoParity` | — |
| `ap hook-exec --spec` | done | `rustlibs/host/src/launch/hook.rs` | `integration/rust_host_hook_test.go#TestRustHookExecGoParity` | — |
| `ap hook-exec --specs-dir` | done | `rustlibs/host/src/launch/hook.rs` | `integration/rust_host_hook_test.go#TestRustHookExecGoParity` | — |
| `ap hook-exec --state` | done | `rustlibs/host/src/launch/hook.rs` | `integration/rust_host_hook_test.go#TestRustHookSessionStateGoParity` | — |
| `ap hook-exec --target` | done | `rustlibs/host/src/launch/hook.rs` | `integration/rust_host_hook_test.go#TestRustHookExecGoParity` | — |
| `ap init` | done | `rustlibs/host/src/cli/definition.rs#fn init` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap init --name` | done | `rustlibs/host/src/cli/definition.rs#fn init` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap init --version` | done | `rustlibs/host/src/cli/definition.rs#fn init` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap lib` | done | `rustlibs/host/src/cli/catalog.rs` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap lib upgrade` | done | `rustlibs/host/src/libraries/upgrade.rs` | `integration/rust_host_lib_test.go#TestRustLibraryUpgradeGoParity` | — |
| `ap list` | done | `rustlibs/host/src/cli/definition/package.rs#fn list` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap lock` | done | `rustlibs/host/src/cli/definition/package.rs#fn run` | `integration/rust_host_cli_test.go#definition_bytes`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap lock --allow-unpinned-mcp` | done | `rustlibs/host/src/cli/definition/package.rs#fn run` | `integration/rust_host_cli_test.go#definition_bytes`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap lock --update` | done | `rustlibs/host/src/cli/definition/package.rs#fn run` | `integration/rust_host_cli_test.go#definition_bytes`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap logs` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsGoParity` | — |
| `ap logs --json` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsGoParity` | — |
| `ap logs bundle` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsChangeGoParity` | — |
| `ap logs bundle --output` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsChangeGoParity` | — |
| `ap logs ignore` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsChangeGoParity` | — |
| `ap logs issues` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsGoParity` | — |
| `ap logs issues --status` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsGoParity` | — |
| `ap logs query` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsGoParity` | — |
| `ap logs query --grep` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsGoParity` | — |
| `ap logs query --kind` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsGoParity` | — |
| `ap logs query --level` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsGoParity` | — |
| `ap logs query --limit` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsGoParity` | — |
| `ap logs query --node` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsGoParity` | — |
| `ap logs query --session` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsGoParity` | — |
| `ap logs query --since` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsGoParity` | — |
| `ap logs query --trace` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsGoParity` | — |
| `ap logs reopen` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsChangeGoParity` | — |
| `ap logs resolve` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsChangeGoParity` | — |
| `ap logs resolve --note` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsChangeGoParity` | — |
| `ap logs resolve --version` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsChangeGoParity` | — |
| `ap logs show` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsGoParity` | — |
| `ap logs trace` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsGoParity` | — |
| `ap logs trace --all-nodes` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsGoParity` | — |
| `ap logs ui-usage` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsUsageGoParity` | — |
| `ap logs ui-usage --all-nodes` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsUsageGoParity` | — |
| `ap logs ui-usage --days` | done | `rustlibs/host/src/obs/cli.rs#fn run` | `integration/rust_host_logs_test.go#TestRustLogsUsageGoParity` | — |
| `ap mcp` | done | `rustlibs/host/src/cli/catalog.rs` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap mcp add` | done | `rustlibs/host/src/cli/definition/mcp.rs#fn run` | `integration/rust_host_cli_test.go#definition_bytes`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap mcp add --allow-unpinned` | done | `rustlibs/host/src/cli/definition/mcp.rs#fn cli_server` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap mcp add --command` | done | `rustlibs/host/src/cli/definition/mcp.rs#fn cli_server` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap mcp add --env` | done | `rustlibs/host/src/cli/definition/mcp.rs#fn cli_server` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap mcp add --header` | done | `rustlibs/host/src/cli/definition/mcp.rs#fn cli_server` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap mcp add --type` | done | `rustlibs/host/src/cli/definition/mcp.rs#fn cli_server` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap mcp add --url` | done | `rustlibs/host/src/cli/definition/mcp.rs#fn cli_server` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap mcp approve` | done | `rustlibs/host/src/gateway/credentials/mcp_cli.rs#run_mcp` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `ap mcp connections` | done | `rustlibs/host/src/gateway/credentials/mcp_cli.rs#run_mcp` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `ap mcp list` | done | `rustlibs/host/src/cli/definition/mcp.rs#fn run` | `integration/rust_host_cli_test.go#definition_bytes`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap mcp login` | done | `rustlibs/host/src/gateway/credentials/mcp_cli.rs#run_mcp` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `ap mcp login --client-id` | done | `rustlibs/host/src/gateway/credentials/mcp_cli.rs#run_mcp` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `ap mcp login --header` | done | `rustlibs/host/src/gateway/credentials/mcp_cli.rs#run_mcp` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `ap mcp login --label` | done | `rustlibs/host/src/gateway/credentials/mcp_cli.rs#run_mcp` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `ap mcp login --var` | done | `rustlibs/host/src/gateway/credentials/mcp_cli.rs#run_mcp` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `ap mcp logout` | done | `rustlibs/host/src/gateway/credentials/mcp_cli.rs#run_mcp` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `ap mcp remove` | done | `rustlibs/host/src/cli/definition/mcp.rs#fn run` | `integration/rust_host_cli_test.go#definition_bytes`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap mcp-bridge` | done | `rustlibs/host/src/gateway/credentials/mcp_cli.rs#run_mcp_bridge` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `ap mcp-bridge --header` | done | `rustlibs/host/src/gateway/credentials/mcp_cli.rs#run_mcp_bridge` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `ap mcp-bridge --sse` | done | `rustlibs/host/src/gateway/credentials/mcp_cli.rs#run_mcp_bridge` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `ap mcp-bridge --url` | done | `rustlibs/host/src/gateway/credentials/mcp_cli.rs#run_mcp_bridge` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `ap mcp-exec` | done | `rustlibs/host/src/launch/mcp.rs` | `integration/rust_host_mcp_exec_test.go#TestRustMCPExecGoParity`; `rustlibs/host/tests/parity_replay/integration_mcp_exec.rs#fn recorded_integration_mcp_exec` | — |
| `ap mcp-exec --spec` | done | `rustlibs/host/src/launch/mcp.rs` | `integration/rust_host_mcp_exec_test.go#TestRustMCPExecGoParity`; `rustlibs/host/tests/parity_replay/integration_mcp_exec.rs#fn recorded_integration_mcp_exec` | — |
| `ap mode` | done | `rustlibs/host/src/cli/catalog.rs` | `integration/rust_host_cli_test.go#TestRustCLIGoParity` | — |
| `ap mode base` | done | `rustlibs/host/src/cli/definition/mode.rs#fn run` | `integration/rust_host_cli_test.go#TestRustCLIGoParity` | — |
| `ap mode create` | done | `rustlibs/host/src/cli/definition/mode.rs#fn run` | `integration/rust_host_cli_test.go#TestRustCLIGoParity` | — |
| `ap mode delete` | done | `rustlibs/host/src/cli/definition/mode.rs#fn run` | `integration/rust_host_cli_test.go#TestRustCLIGoParity` | — |
| `ap mode disable` | done | `rustlibs/host/src/cli/definition/mode.rs#fn run` | `integration/rust_host_cli_test.go#TestRustCLIGoParity` | — |
| `ap mode enable` | done | `rustlibs/host/src/cli/definition/mode.rs#fn run` | `integration/rust_host_cli_test.go#TestRustCLIGoParity` | — |
| `ap mode list` | done | `rustlibs/host/src/cli/definition/mode.rs#fn run` | `integration/rust_host_cli_test.go#TestRustCLIGoParity` | — |
| `ap mode show` | done | `rustlibs/host/src/cli/definition/mode.rs#fn run` | `integration/rust_host_cli_test.go#TestRustCLIGoParity` | — |
| `ap omp` | done | `rustlibs/host/src/launch/omp.rs` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_omp` | — |
| `ap opencode` | done | `rustlibs/host/src/launch/opencode.rs` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_opencode` | — |
| `ap pack` | done | `rustlibs/host/src/gateway/projects/pack.rs#fn print_status` | `integration/rust_host_cli_test.go#TestRustCLIGoParity` | WP12 |
| `ap pack eject` | done | `rustlibs/host/src/gateway/projects/pack/eject.rs#fn eject` | `integration/rust_host_cli_test.go#TestRustCLIGoParity` | — |
| `ap pack fold` | done | `rustlibs/host/src/gateway/projects/pack/moves.rs#fn fold` | `integration/rust_host_cli_test.go#TestRustCLIGoParity` | — |
| `ap preflight` | done | `rustlibs/host/src/cli/definition/preflight.rs#fn run` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `integration/rust_host_cli_test.go#targetless_packages`; `integration/rust_host_cli_test.go#ambient_preflight`; `integration/rust_host_cli_test.go#authored_preflight`; `integration/rust_host_cli_test.go#preflight_settings`; `integration/rust_host_cli_test.go#preflight_claude_mcp`; `integration/rust_host_cli_test.go#projected_hooks`; `integration/rust_host_cli_test.go#native_mcp_and_lsp` | WP03 |
| `ap preflight --agent` | done | `rustlibs/host/src/cli/definition/preflight.rs#fn inputs` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `integration/rust_host_cli_test.go#projected_hooks`; `integration/rust_host_cli_test.go#target_and_policy` | WP03 |
| `ap preflight --contract` | done | `rustlibs/host/src/cli/definition/preflight.rs#fn inspect` | `integration/rust_host_cli_test.go#projected_artifact_contract`; `integration/rust_host_cli_test.go#TestRustCLIGoParity` | WP03 |
| `ap preflight --json` | done | `rustlibs/host/src/cli/definition/preflight.rs#fn run` | `integration/rust_host_cli_test.go#preflight_inputs`; `integration/rust_host_cli_test.go#TestRustCLIGoParity` | WP03 |
| `ap preflight --policy` | done | `rustlibs/host/src/cli/definition/preflight.rs#fn inputs` | `integration/rust_host_cli_test.go#target_and_policy`; `integration/rust_host_cli_test.go#TestRustCLIGoParity` | WP03 |
| `ap preflight --receipt` | done | `rustlibs/host/src/cli/definition/preflight/freshness.rs#fn apply_receipt` | `integration/rust_host_cli_test.go#receipt_freshness`; `rustlibs/host/tests/parity_replay/integration_cli.rs#recorded_cli_preflight_receipt_freshness` | WP03 |
| `ap preflight --target` | done | `rustlibs/host/src/cli/definition/preflight.rs#fn inputs` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs`; `integration/rust_host_cli_test.go#projected_hooks`; `integration/rust_host_cli_test.go#target_and_policy` | WP03 |
| `ap probe` | done | `rustlibs/host/src/cli/definition/preflight/probe.rs#fn observe` | `integration/rust_host_cli_test.go#native_probe`; `integration/rust_host_cli_test.go#codex_native_probe`; `integration/rust_host_cli_test.go#opencode_native_inputs`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap probe --agent` | done | `rustlibs/host/src/cli/definition/preflight.rs#fn inputs` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs`; `integration/rust_host_cli_test.go#native_probe` | WP03 |
| `ap probe --json` | done | `rustlibs/host/src/cli/definition/preflight.rs#fn run` | `integration/rust_host_cli_test.go#native_probe`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap probe --policy` | done | `rustlibs/host/src/cli/definition/preflight.rs#fn inputs` | `integration/rust_host_cli_test.go#codex_native_probe`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap probe --target` | done | `rustlibs/host/src/cli/definition/preflight.rs#fn inputs` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs`; `integration/rust_host_cli_test.go#codex_native_probe` | WP03 |
| `ap remove` | done | `rustlibs/host/src/cli/definition/package.rs#fn run` | `integration/rust_host_cli_test.go#definition_bytes`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap service` | done | `rustlibs/host/src/cli/catalog.rs` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap service run` | done | `rustlibs/host/src/main.rs#action == "run"`; `rustlibs/host/src/gateway/mod.rs#fn serve_service` | `integration/rust_host_service_test.go#TestRustGatewayServiceGoParity`; `rustlibs/host/tests/parity_replay/integration_service.rs#fn recorded_integration_gateway_service_run` | — |
| `ap session-signal` | done | `rustlibs/host/src/worker/mod.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerSignalGoParity` | — |
| `ap session-worker` | done | `rustlibs/host/src/worker/mod.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerTerminalGoParity` | — |
| `ap state-cutover-status` | done | `rustlibs/host/src/state.rs#fn cutover_status` | `integration/rust_host_state_test.go#TestRustStateCutoverStatusGoParity` | — |
| `ap state-selfcheck` | done | `rustlibs/host/src/state/selfcheck.rs` | `integration/rust_host_state_test.go#TestRustStateSelfcheckGoParity` | — |
| `ap support` | done | `rustlibs/host/src/cli/catalog.rs` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `ap support export` | done | `rustlibs/host/src/cli/definition/receipts.rs#fn capsule` | `integration/rust_host_cli_test.go#receipts`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap support export --json` | done | `rustlibs/host/src/cli/definition/receipts.rs#fn capsule` | `integration/rust_host_cli_test.go#receipts`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap support export --output` | done | `rustlibs/host/src/cli/definition/receipts.rs#fn capsule` | `integration/rust_host_cli_test.go#receipts`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap sync` | done | `rustlibs/host/src/cli/definition/package.rs#fn sync` | `integration/rust_host_cli_test.go#full_frozen_staging`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap sync --dry-run` | done | `rustlibs/host/src/cli/definition/package.rs#fn sync` | `integration/rust_host_cli_test.go#split_roots`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap sync --repair` | done | `rustlibs/host/src/cli/definition/package.rs#fn sync` | `integration/rust_host_cli_test.go#full_frozen_staging`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap sync --update-lock` | done | `rustlibs/host/src/cli/definition/package.rs#fn sync` | `integration/rust_host_cli_test.go#full_frozen_staging`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap sync --verify-only` | done | `rustlibs/host/src/cli/definition/package.rs#fn sync` | `integration/rust_host_cli_test.go#verify_new_dependency`; `integration/rust_host_cli_test.go#staged_drift`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `ap update` | done | `rustlibs/host/src/cli/definition/package.rs#fn run` | `integration/rust_host_cli_test.go#definition_bytes`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
<!-- /inventory:commands -->

## Gateway routes

<!-- inventory:routes -->
| Go item | Rust | Rust ref | Proof | WP |
| --- | --- | --- | --- | --- |
| `/` | done | `rustlibs/host/src/ui.rs` | `integration/rust_host_test.go#TestRustStaticGoParity` | — |
| `/api/` | done | `rustlibs/host/src/gateway/routes.rs#/api/` | `integration/rust_host_gateway_test.go#TestRustGatewayHeadersGoParity` | — |
| `/api/library/` | drop | — | — | WP12 |
| `DELETE /api/agents/{harness}/login/{id}` | done | `rustlibs/host/src/gateway/credentials/agent_login.rs#serve_agent_login_cancel` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `DELETE /api/crew/agents/{id}` | done | `rustlibs/host/src/gateway/routes.rs#DELETE /api/crew/agents/{id}` | `integration/rust_host_crew_agents_test.go#TestRustCrewAgentsGoParity` | — |
| `DELETE /api/crew/threads/{id}` | done | `rustlibs/host/src/gateway/routes.rs#DELETE /api/crew/threads/{id}`; `rustlibs/host/src/gateway/crew_threads/write.rs` | `integration/rust_host_crew_writes_test.go#TestRustCrewThreadWritesGoParity` | — |
| `DELETE /api/crew/wakes/{id}` | done | `rustlibs/host/src/gateway/routes.rs#DELETE /api/crew/wakes/{id}` | `integration/rust_host_crew_wakes_test.go#TestRustCrewWakesGoParity` | — |
| `DELETE /api/git-identities/github/login/{step}` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_delete_github_login` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `DELETE /api/git-identities/{id}` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_delete_git_identity` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `DELETE /api/git-identities/{id}/github` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_disconnect_github_identity` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `DELETE /api/git-identity-bindings` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_delete_git_identity_bindings` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `DELETE /api/git-identity-bindings/target` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_change_git_identity_target_binding` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `DELETE /api/library/agentpacks/{id}` | done | `rustlibs/host/src/gateway/projects/library/delete.rs#fn delete_library_item` | `integration/rust_host_projects_test.go#TestRustLibraryGoParity`; `rustlibs/host/tests/parity_replay/integration_library.rs#fn recorded_integration_library_rename_and_delete` | — |
| `DELETE /api/library/drafts/{id}` | done | `rustlibs/host/src/gateway/routes.rs#DELETE /api/library/drafts/{id}`; `rustlibs/host/src/gateway/projects/library.rs` | `integration/rust_host_projects_test.go#TestRustLibraryGoParity`; `rustlibs/host/tests/parity_replay/integration_library.rs#fn recorded_integration_library_drafts` | — |
| `DELETE /api/library/packages/{id}` | done | `rustlibs/host/src/gateway/projects/library/delete.rs#fn delete_library_item` | `internal/gateway/rust_library_parity_test.go#TestRustLibrarySavedPackageGoParity`; `rustlibs/host/tests/parity_replay/gateway_library.rs#fn recorded_gateway_saved_package`; `rustlibs/host/tests/parity_replay/gateway_library.rs#fn recorded_gateway_linked_library_merge` | — |
| `DELETE /api/library/replication/peers/{peer}` | done | `rustlibs/host/src/gateway/replication/mod.rs#fn peers` | `internal/gateway/rust_replication_test.go#TestRustReplicationGoParity`; `rustlibs/host/tests/parity_replay/gateway_replication.rs#fn recorded_gateway_replication` | — |
| `DELETE /api/local/sessions/{id}/presence` | done | `rustlibs/host/src/gateway/presence.rs#fn set` | `integration/rust_host_presence_unix_test.go#TestRustLaunchPresenceGoParity`; `rustlibs/host/tests/parity_replay/integration_presence.rs#fn recorded_integration_launch_presence_stop` | WP04 |
| `DELETE /api/mcp/credentials/{id}` | done | `rustlibs/host/src/gateway/credentials/mcp.rs#serve_delete_mcp_credential` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `DELETE /api/mcp/credentials/{id}/approvals` | done | `rustlibs/host/src/gateway/credentials/mcp.rs#serve_mcp_approval` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `DELETE /api/omp/settings/{key}` | done | `rustlibs/host/src/gateway/routes.rs#DELETE /api/omp/settings/{key}`; `rustlibs/host/src/gateway/projects/omp.rs` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity` | — |
| `DELETE /api/packages` | done | `rustlibs/host/src/gateway/projects/package_edit.rs#fn remove` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity` | — |
| `DELETE /api/projects/checkouts` | done | `rustlibs/host/src/gateway/projects/remove.rs#fn remove_checkouts` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity` | — |
| `DELETE /api/push/subscription` | done | `rustlibs/host/src/gateway/push.rs#fn subscribe` | `integration/rust_host_usage_push_test.go#TestRustPushGoParity`; `rustlibs/host/tests/parity_replay/integration_push.rs#fn recorded_integration_push` | — |
| `DELETE /api/recent` | done | `rustlibs/host/src/gateway/sessions/recent.rs#fn forget` | `integration/rust_host_sessions_test.go#TestRustSessionLifecycleGoParity` | — |
| `DELETE /api/sessions/{id}/conversation/goal` | done | `rustlibs/host/src/gateway/routes.rs#DELETE /api/sessions/{id}/conversation/goal` | `integration/rust_host_conversation_test.go#TestRustGatewayConversationGoParity` | — |
| `DELETE /api/sessions/{id}/conversation/queue/{queueId}` | done | `rustlibs/host/src/gateway/worker_conversation.rs#Action::Dequeue` | `integration/rust_host_worker_cancel_test.go#TestRustWorkerCancellationGoParity` | — |
| `GET /api/agent-sessions` | done | `rustlibs/host/src/gateway/sessions/agents.rs#fn sessions` | `integration/rust_host_native_fork_unix_test.go#TestRustNativeForkGoParity`; `integration/rust_host_sessions_test.go#TestRustSessionLifecycleGoParity` | — |
| `GET /api/agent-snapshot` | done | `rustlibs/host/src/gateway/sessions/agents.rs#fn snapshot` | `integration/rust_host_sessions_test.go#TestRustSessionLifecycleGoParity` | — |
| `GET /api/agents` | done | `rustlibs/host/src/gateway/credentials/agent_login.rs#serve_agents` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `GET /api/agents/defaults` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/agents/defaults` | `integration/rust_host_agent_defaults_test.go#TestRustAgentDefaultsGoParity` | — |
| `GET /api/agents/shared` | done | `rustlibs/host/src/gateway/credentials/agent_login.rs#serve_agents_shared` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `GET /api/agents/{harness}/login/{id}` | done | `rustlibs/host/src/gateway/credentials/agent_login.rs#serve_agent_login_status` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `GET /api/cache/{cache_key}` | done | `rustlibs/host/src/gateway/replication/cache.rs#fn serve` | `internal/gateway/rust_replication_test.go#TestRustContentLocationsGoParity`; `rustlibs/host/tests/parity_replay/gateway.rs#fn recorded_gateway_content_locations` | — |
| `GET /api/config` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/config` | `integration/rust_host_agent_defaults_test.go#TestRustAgentDefaultsGoParity` | — |
| `GET /api/crew/agents` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/crew/agents` | `integration/rust_host_crew_agents_test.go#TestRustCrewAgentsGoParity` | — |
| `GET /api/crew/memories` | done | `rustlibs/host/src/gateway/crew_threads/memory.rs#serve` | `integration/rust_host_crew_memories_test.go#TestRustCrewMemoriesGoParity` | WP13 |
| `GET /api/crew/threads` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/crew/threads` | `integration/rust_host_crew_threads_test.go#TestRustCrewThreadsGoParity` | — |
| `GET /api/crew/threads/{id}` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/crew/threads/{id}` | `integration/rust_host_crew_threads_test.go#TestRustCrewThreadsGoParity` | — |
| `GET /api/crew/threads/{id}/blobs/{sha}` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/crew/threads/{id}/blobs/{sha}` | `integration/rust_host_crew_wakes_test.go#TestRustCrewWakesGoParity` | — |
| `GET /api/crew/threads/{id}/items` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/crew/threads/{id}/items` | `integration/rust_host_crew_threads_test.go#TestRustCrewThreadsGoParity` | — |
| `GET /api/crew/threads/{id}/progress` | done | `rustlibs/host/src/gateway/crew_threads/turns.rs#fn progress` | `integration/rust_host_crew_tools_test.go#TestRustCrewToolsGoParity`; `rustlibs/host/tests/parity_replay/crew_tools.rs#fn recorded_crew_tools_progress_and_steer` | — |
| `GET /api/crew/threads/{id}/turns/{turn}/receipt` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/crew/threads/{id}/turns/{turn}/receipt` | `integration/rust_host_crew_turn_test.go#TestRustCrewTurnGoParity` | — |
| `GET /api/crew/wakes` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/crew/wakes` | `integration/rust_host_crew_wakes_test.go#TestRustCrewWakesGoParity` | — |
| `GET /api/crew/wakes/{id}/runs` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/crew/wakes/{id}/runs` | `integration/rust_host_crew_wakes_test.go#TestRustCrewWakesGoParity` | — |
| `GET /api/debug/pprof/{name...}` | done | `rustlibs/host/src/gateway/diagnostics.rs#fn profile` | `integration/rust_host_logs_test.go#TestRustLogsRoutesGoParity`; `integration/rust_host_logs_test.go#TestRustLogsProfileGoParity` | — |
| `GET /api/debug/timings` | done | `rustlibs/host/src/gateway/diagnostics.rs#fn timings` | `integration/rust_host_logs_test.go#TestRustLogsRoutesGoParity`; `integration/rust_host_logs_test.go#TestRustLogsProfileGoParity` | — |
| `GET /api/events` | done | `rustlibs/host/src/gateway/events.rs#fn serve` | `integration/rust_host_events_test.go#TestRustEventsGoParity`; `internal/gateway/rust_events_parity_test.go#TestRustEventRelayGoParity`; `integration/rust_host_claude_launch_linux_test.go#TestRustGatewayClaudeLaunch` | — |
| `GET /api/folders` | done | `rustlibs/host/src/gateway/sessions/folders.rs#fn list` | `integration/rust_host_sessions_test.go#TestRustSessionLifecycleGoParity` | — |
| `GET /api/folders/found` | done | `rustlibs/host/src/gateway/sessions/folders.rs#fn found` | `integration/rust_host_sessions_test.go#TestRustSessionLifecycleGoParity` | — |
| `GET /api/git-identities` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_list_git_identities` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `GET /api/git-identities/github/login/{step}` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_get_github_login` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `GET /api/git-identities/github/login/{step}/profile` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_get_github_profile` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `GET /api/git-identities/scan` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_scan_git_identities` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `GET /api/git-identities/scan/key` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_git_identity_scan_key` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `GET /api/git-identity` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_git_identity_resolve` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `GET /api/github/accounts` | done | `rustlibs/host/src/gateway/sessions/github.rs#fn serve` | `internal/gateway/rust_github_parity_test.go#TestRustGitHubDiscoveryGoParity`; `rustlibs/host/tests/parity_replay/gateway_github.rs#fn recorded_gateway_github_discovery` | — |
| `GET /api/github/branches` | done | `rustlibs/host/src/gateway/sessions/github.rs#fn serve` | `internal/gateway/rust_github_parity_test.go#TestRustGitHubDiscoveryGoParity`; `rustlibs/host/tests/parity_replay/gateway_github.rs#fn recorded_gateway_github_discovery` | — |
| `GET /api/github/checkout` | done | `rustlibs/host/src/gateway/sessions/folders.rs#fn github_checkout` | `integration/rust_host_sessions_test.go#TestRustSessionLifecycleGoParity`; `integration/rust_host_github_checkout_test.go#TestRustGitHubCheckoutGoParity`; `rustlibs/host/tests/parity_replay/integration_checkout.rs#fn recorded_integration_github_checkout` | — |
| `GET /api/github/repos` | done | `rustlibs/host/src/gateway/sessions/github.rs#fn serve` | `internal/gateway/rust_github_parity_test.go#TestRustGitHubDiscoveryGoParity`; `rustlibs/host/tests/parity_replay/gateway_github.rs#fn recorded_gateway_github_discovery` | — |
| `GET /api/identity` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/identity` | `integration/rust_host_lifecycle_test.go#TestRustGatewayLifecycleGoParity`; `rustlibs/host/tests/parity_replay/integration_service.rs#fn recorded_integration_gateway_lifecycle_identity` | — |
| `GET /api/library/agentpacks` | done | `rustlibs/host/src/gateway/projects/library/details.rs#fn agentpacks` | `integration/rust_host_library_bootstrap_test.go#TestRustLibraryBootstrapGoParity`; `integration/rust_host_projects_test.go#TestRustLibraryGoParity`; `rustlibs/host/tests/parity_replay/integration_project_cutover.rs#fn recorded_integration_library_bootstrap` | — |
| `GET /api/library/agentpacks/{id}` | done | `rustlibs/host/src/gateway/projects/library/details.rs#fn agentpack` | `integration/rust_host_projects_test.go#TestRustLibraryGoParity` | WP12 |
| `GET /api/library/agentpacks/{id}/conflict` | done | `rustlibs/host/src/gateway/projects/library/merge.rs#fn conflict` | `integration/rust_host_projects_test.go#TestRustLibraryGoParity` | — |
| `GET /api/library/agentpacks/{id}/revisions/{revision}/restore-preview` | done | `rustlibs/host/src/gateway/projects/library/preview.rs#fn restore_preview` | `integration/rust_host_library_restore_test.go#TestRustLibraryRestoreGoParity`; `integration/rust_host_projects_test.go#TestRustLibraryGoParity`; `rustlibs/host/tests/parity_replay/integration_project_cutover.rs#fn recorded_integration_library_restore_with_settings_capture` | — |
| `GET /api/library/catalog` | done | `rustlibs/host/src/gateway/projects/library/catalog.rs#fn catalog` | `integration/rust_host_projects_test.go#TestRustLibraryGoParity` | — |
| `GET /api/library/drafts` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/library/drafts`; `rustlibs/host/src/gateway/projects/library.rs` | `integration/rust_host_projects_test.go#TestRustLibraryGoParity` | — |
| `GET /api/library/packages` | done | `rustlibs/host/src/gateway/projects/library/packages.rs#fn library_packages` | `integration/rust_host_library_bootstrap_test.go#TestRustLibraryBootstrapGoParity`; `integration/rust_host_projects_test.go#TestRustLibraryGoParity`; `rustlibs/host/tests/parity_replay/integration_project_cutover.rs#fn recorded_integration_library_bootstrap` | — |
| `GET /api/library/replication/peers` | done | `rustlibs/host/src/gateway/replication/mod.rs#fn peers` | `internal/gateway/rust_replication_test.go#TestRustReplicationGoParity`; `rustlibs/host/tests/parity_replay/gateway_replication.rs#fn recorded_gateway_replication` | — |
| `GET /api/library/replication/vault-readiness` | done | `rustlibs/host/src/gateway/credentials/vault_fence.rs#serve_vault_readiness` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `GET /api/limits` | done | `rustlibs/host/src/gateway/usage.rs#fn limits` | `integration/rust_host_usage_push_test.go#TestRustUsageGoParity` | — |
| `GET /api/local/app-runs/{run}/env` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/local/app-runs/{run}/env`; `rustlibs/host/src/gateway/projects/apps/vault.rs` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity`; `rustlibs/host/tests/parity_replay/integration_projects.rs#recorded_integration_project_sealed_app_delivery` | WP12 |
| `GET /api/logs/issues` | done | `rustlibs/host/src/gateway/diagnostics.rs#fn issues` | `integration/rust_host_logs_test.go#TestRustLogsRoutesGoParity` | — |
| `GET /api/logs/issues/{fingerprint}` | done | `rustlibs/host/src/gateway/diagnostics.rs#fn issues` | `integration/rust_host_logs_test.go#TestRustLogsRoutesGoParity` | — |
| `GET /api/logs/trace/{trace}` | done | `rustlibs/host/src/gateway/diagnostics.rs#fn peer` | `integration/rust_host_logs_test.go#TestRustLogsRoutesGoParity` | — |
| `GET /api/logs/traces/{trace}` | done | `rustlibs/host/src/gateway/diagnostics.rs#fn traces` | `integration/rust_host_logs_test.go#TestRustLogsRoutesGoParity` | — |
| `GET /api/machine` | done | `rustlibs/host/src/gateway/mesh/machine.rs#fn machine` | `integration/rust_host_mesh_test.go#TestRustMeshSettingsGoParity`; `rustlibs/host/tests/parity_replay/integration_mesh_settings.rs#fn recorded_integration_mesh_settings_public` | — |
| `GET /api/mcp/credentials` | done | `rustlibs/host/src/gateway/credentials/mcp.rs#serve_list_mcp_credentials` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `GET /api/mcp/credentials/{id}/secret` | done | `rustlibs/host/src/gateway/credentials/mcp.rs#serve_mcp_credential_secret` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `GET /api/mcp/logins/{login}` | done | `rustlibs/host/src/gateway/credentials/mcp.rs#serve_get_mcp_login` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `GET /api/mesh/moves/{id}/bundle` | done | `rustlibs/host/src/gateway/replication/moves.rs#fn bundle` | `internal/gateway/rust_replication_test.go#TestRustMoveSourceGoParity`; `rustlibs/host/tests/parity_replay/gateway_moves.rs#fn recorded_gateway_move_source` | — |
| `GET /api/node/update` | done | `rustlibs/host/src/gateway/update.rs#fn status` | `integration/rust_host_usage_push_test.go#TestRustUpdateGoParity`; `rustlibs/host/tests/parity_replay/integration_update.rs#fn recorded_integration_update` | — |
| `GET /api/nodes` | done | `rustlibs/host/src/gateway/mesh/nodes.rs#fn nodes` | `internal/gateway/rust_mesh_test.go#TestRustMeshGoParity`; `rustlibs/host/tests/parity_replay/gateway_mesh_cases.rs#fn recorded_gateway_mesh` | — |
| `GET /api/omp/models` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/omp/models`; `rustlibs/host/src/gateway/projects/omp.rs` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity` | — |
| `GET /api/omp/settings` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/omp/settings`; `rustlibs/host/src/gateway/projects/omp.rs` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity` | — |
| `GET /api/packages` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/packages`; `rustlibs/host/src/gateway/projects/packages.rs` | `integration/rust_host_project_contents_test.go#TestRustProjectContentsGoParity`; `integration/rust_host_projects_test.go#TestRustProjectsGoParity`; `rustlibs/host/tests/parity_replay/integration_project_cutover.rs#fn recorded_integration_project_contents_linked_worktree` | — |
| `GET /api/projects` | done | `rustlibs/host/src/gateway/projects/rows.rs`; `rustlibs/host/src/gateway/routes.rs#GET /api/projects` | `integration/rust_host_project_contents_test.go#TestRustProjectContentsGoParity`; `integration/rust_host_projects_test.go#TestRustProjectsGoParity`; `rustlibs/host/tests/parity_replay/integration_project_cutover.rs#fn recorded_integration_project_contents_and_cached_origin` | — |
| `GET /api/projects/apps` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/projects/apps`; `rustlibs/host/src/gateway/projects/apps.rs` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity`; `integration/rust_host_project_apps_test.go#TestRustProjectAppWorkersGoParity`; `rustlibs/host/tests/parity_replay/integration_project_cutover.rs` | — |
| `GET /api/projects/apps/{name}/instance` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/projects/apps/{name}/instance`; `rustlibs/host/src/gateway/projects/apps.rs` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity`; `integration/rust_host_project_apps_test.go#TestRustProjectAppWorkersGoParity`; `rustlibs/host/tests/parity_replay/integration_project_cutover.rs` | — |
| `GET /api/projects/apps/{name}/logs` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/projects/apps/{name}/logs`; `rustlibs/host/src/gateway/projects/apps/worker.rs` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity`; `integration/rust_host_project_apps_test.go#TestRustProjectAppWorkersGoParity`; `rustlibs/host/tests/parity_replay/integration_project_cutover.rs` | — |
| `GET /api/projects/artifacts` | done | `rustlibs/host/src/gateway/projects/artifacts/mod.rs#fn list` | `integration/rust_host_projects_test.go#TestRustLibraryGoParity` | — |
| `GET /api/projects/files` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/projects/files`; `rustlibs/host/src/gateway/projects/files.rs` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity` | — |
| `GET /api/projects/mcp-command` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/projects/mcp-command`; `rustlibs/host/src/gateway/projects/packages.rs#mcp_command` | `integration/rust_host_project_contents_test.go#TestRustProjectContentsGoParity`; `integration/rust_host_projects_test.go#TestRustProjectsGoParity`; `rustlibs/host/tests/parity_replay/integration_project_cutover.rs#fn recorded_integration_project_contents_linked_worktree` | — |
| `GET /api/push/key` | done | `rustlibs/host/src/gateway/push.rs#fn key` | `integration/rust_host_usage_push_test.go#TestRustPushGoParity`; `rustlibs/host/tests/parity_replay/integration_push.rs#fn recorded_integration_push` | — |
| `GET /api/recent` | done | `rustlibs/host/src/gateway/sessions/recent.rs#fn read` | `integration/rust_host_sessions_test.go#TestRustSessionLifecycleGoParity` | — |
| `GET /api/sessions` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/sessions` | `integration/rust_host_agent_defaults_test.go#TestRustAgentDefaultsGoParity`; `integration/rust_host_shell_start_test.go#TestRustShellStartGoParity` | — |
| `GET /api/sessions/{id}` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/sessions/{id}` | `integration/rust_host_agent_defaults_test.go#TestRustAgentDefaultsGoParity` | — |
| `GET /api/sessions/{id}/agent-env` | done | `rustlibs/host/src/gateway/credentials/mcp.rs#serve_session_agent_env` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `GET /api/sessions/{id}/blobs/{sha}` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/sessions/{id}/blobs/{sha}` | `integration/rust_host_conversation_test.go#TestRustGatewayConversationGoParity` | — |
| `GET /api/sessions/{id}/blobs/{sha}/held` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/sessions/{id}/blobs/{sha}/held` | `integration/rust_host_conversation_test.go#TestRustGatewayConversationGoParity` | — |
| `GET /api/sessions/{id}/conversation` | done | `rustlibs/host/src/gateway/conversation.rs`; `rustlibs/host/src/gateway/claude_launch.rs#fn follow` | `integration/rust_host_agent_defaults_test.go#TestRustAgentDefaultsGoParity`; `integration/rust_host_claude_launch_linux_test.go#TestRustGatewayClaudeLaunch`; `integration/rust_host_conversation_test.go#TestRustGatewayConversationGoParity` | — |
| `GET /api/sessions/{id}/conversation/file` | done | `rustlibs/host/src/gateway/routes.rs#GET /api/sessions/{id}/conversation/file` | `integration/rust_host_conversation_test.go#TestRustGatewayConversationGoParity` | — |
| `GET /api/sessions/{id}/git` | done | `rustlibs/host/src/gateway/worktrees/session.rs#fn status` | `integration/rust_host_worktrees_test.go#TestRustWorktreesGoParity`; `rustlibs/host/tests/parity_replay/integration_worktrees.rs` | — |
| `GET /api/sessions/{id}/git-identity` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_session_git_identity` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `GET /api/sessions/{id}/output` | done | `rustlibs/host/src/worker/routes.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerTerminalGoParity` | — |
| `GET /api/sessions/{id}/shells` | done | `rustlibs/host/src/worker/routes.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerTerminalGoParity` | — |
| `GET /api/sessions/{id}/terminal` | done | `rustlibs/host/src/worker/routes.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerTerminalGoParity` | — |
| `GET /api/settings` | done | `rustlibs/host/src/gateway/mesh/mod.rs#fn settings` | `integration/rust_host_mesh_test.go#TestRustMeshSettingsGoParity`; `rustlibs/host/tests/parity_replay/integration_mesh_settings.rs#fn recorded_integration_mesh_settings_public` | — |
| `GET /api/status` | done | `rustlibs/host/src/gateway/browser_auth.rs#fn status` | `integration/rust_host_mesh_test.go#TestRustMeshSettingsGoParity`; `rustlibs/host/tests/parity_replay/integration_mesh_settings.rs#fn recorded_integration_mesh_settings_public` | — |
| `GET /api/sync/events` | done | `rustlibs/host/src/gateway/replication/mod.rs#fn events` | `internal/gateway/rust_replication_test.go#TestRustReplicationGoParity`; `rustlibs/host/tests/parity_replay/gateway_replication.rs#fn recorded_gateway_replication` | — |
| `GET /api/sync/log` | done | `rustlibs/host/src/gateway/replication/log.rs#fn serve` | `internal/gateway/rust_replication_test.go#TestRustReplicationGoParity`; `rustlibs/host/tests/parity_replay/gateway_replication.rs#fn recorded_gateway_replication` | — |
| `GET /api/topology` | done | `rustlibs/host/src/gateway/mesh/nodes.rs#fn topology` | `internal/gateway/rust_mesh_test.go#TestRustMeshGoParity`; `rustlibs/host/tests/parity_replay/gateway_mesh_cases.rs#fn recorded_gateway_mesh` | — |
| `GET /api/ui-usage` | done | `rustlibs/host/src/gateway/diagnostics.rs#fn usage` | `integration/rust_host_logs_test.go#TestRustLogsRoutesGoParity` | — |
| `GET /api/usage` | done | `rustlibs/host/src/gateway/usage.rs#fn report` | `integration/rust_host_usage_push_test.go#TestRustUsageGoParity` | — |
| `GET /api/version/latest` | done | `rustlibs/host/src/gateway/update.rs#fn version` | `integration/rust_host_usage_push_test.go#TestRustUpdateGoParity`; `rustlibs/host/tests/parity_replay/integration_update.rs#fn recorded_integration_update` | — |
| `GET /api/worktrees` | done | `rustlibs/host/src/gateway/worktrees/mod.rs#fn list` | `integration/rust_host_worktrees_test.go#TestRustWorktreesGoParity`; `rustlibs/host/tests/parity_replay/integration_worktrees.rs` | — |
| `GET /api/worktrees/settings` | done | `rustlibs/host/src/gateway/worktrees/mod.rs#fn settings` | `integration/rust_host_sessions_test.go#TestRustSessionLifecycleGoParity` | — |
| `GET /healthz` | done | `rustlibs/host/src/gateway/routes.rs#GET /healthz` | `integration/rust_host_agent_defaults_test.go#TestRustBrowserStartupGoParity` | — |
| `GET /mcp-oauth/callback` | done | `rustlibs/host/src/gateway/credentials/mcp.rs#serve_mcp_oauth_callback` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `PATCH /api/crew/agents/{id}` | done | `rustlibs/host/src/gateway/routes.rs#PATCH /api/crew/agents/{id}` | `integration/rust_host_crew_agents_test.go#TestRustCrewAgentsGoParity` | — |
| `PATCH /api/crew/memories/{id}` | done | `rustlibs/host/src/gateway/crew_threads/memory.rs#serve` | `integration/rust_host_crew_memories_test.go#TestRustCrewMemoriesGoParity` | WP13 |
| `PATCH /api/crew/threads/{id}` | done | `rustlibs/host/src/gateway/routes.rs#PATCH /api/crew/threads/{id}`; `rustlibs/host/src/gateway/crew_threads/write.rs` | `integration/rust_host_crew_writes_test.go#TestRustCrewThreadWritesGoParity` | — |
| `PATCH /api/crew/wakes/{id}` | done | `rustlibs/host/src/gateway/routes.rs#PATCH /api/crew/wakes/{id}` | `integration/rust_host_crew_wakes_test.go#TestRustCrewWakesGoParity` | — |
| `PATCH /api/git-identities/{id}` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_update_git_identity` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `PATCH /api/library/agentpacks/{id}` | done | `rustlibs/host/src/gateway/projects/library/rename.rs#fn rename_agentpack` | `integration/rust_host_projects_test.go#TestRustLibraryGoParity`; `rustlibs/host/tests/parity_replay/integration_library.rs#fn recorded_integration_library_rename_and_delete` | — |
| `PATCH /api/sessions/{id}` | done | `rustlibs/host/src/gateway/sessions/mod.rs#fn update` | `integration/rust_host_sessions_test.go#TestRustSessionLifecycleGoParity` | — |
| `PATCH /api/sessions/{id}/conversation/goal` | done | `rustlibs/host/src/gateway/routes.rs#PATCH /api/sessions/{id}/conversation/goal` | `integration/rust_host_conversation_test.go#TestRustGatewayConversationGoParity` | — |
| `PATCH /api/sessions/{id}/conversation/queue/{queueId}` | done | `rustlibs/host/src/gateway/routes.rs#PATCH /api/sessions/{id}/conversation/queue/{queueId}` | `integration/rust_host_conversation_test.go#TestRustGatewayConversationGoParity` | — |
| `POST /api/agents/{harness}/login` | done | `rustlibs/host/src/gateway/credentials/agent_login.rs#serve_agent_login_start` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `POST /api/agents/{harness}/login/{id}` | done | `rustlibs/host/src/gateway/credentials/agent_login.rs#serve_agent_login_input` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `POST /api/agents/{harness}/logout` | done | `rustlibs/host/src/gateway/credentials/agent_login.rs#serve_agent_logout` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `POST /api/claim` | done | `rustlibs/host/src/gateway/browser_auth/claim.rs` | `integration/rust_host_agent_defaults_test.go#TestRustBrowserClaimGoParity` | — |
| `POST /api/crew/agents` | done | `rustlibs/host/src/gateway/routes.rs#POST /api/crew/agents` | `integration/rust_host_crew_agents_test.go#TestRustCrewAgentsGoParity` | — |
| `POST /api/crew/memories` | done | `rustlibs/host/src/gateway/crew_threads/memory.rs#serve` | `integration/rust_host_crew_memories_test.go#TestRustCrewMemoriesGoParity` | WP13 |
| `POST /api/crew/threads` | done | `rustlibs/host/src/gateway/routes.rs#POST /api/crew/threads`; `rustlibs/host/src/gateway/crew_threads/write.rs` | `integration/rust_host_crew_writes_test.go#TestRustCrewThreadWritesGoParity` | — |
| `POST /api/crew/threads/{id}/blobs` | done | `rustlibs/host/src/gateway/routes.rs#POST /api/crew/threads/{id}/blobs` | `integration/rust_host_crew_wakes_test.go#TestRustCrewWakesGoParity` | — |
| `POST /api/crew/threads/{id}/continue` | done | `rustlibs/host/src/gateway/routes.rs#POST /api/crew/threads/{id}/continue` | `integration/rust_host_crew_answer_test.go#TestRustCrewAnswerGoParity` | — |
| `POST /api/crew/threads/{id}/items` | done | `rustlibs/host/src/gateway/crew_threads/steer.rs#fn post` | `integration/rust_host_crew_post_test.go#TestRustCrewPostGoParity`; `integration/rust_host_crew_turn_test.go#TestRustCrewTurnGoParity`; `integration/rust_host_crew_tools_test.go#TestRustCrewToolsGoParity`; `rustlibs/host/tests/parity_replay/crew_tools.rs#fn recorded_crew_tools_progress_and_steer` | — |
| `POST /api/crew/threads/{id}/items/{seq}/answer` | done | `rustlibs/host/src/gateway/crew_threads/write/answer.rs#fn answer` | `integration/rust_host_crew_answer_test.go#TestRustCrewAnswerGoParity`; `integration/rust_host_crew_build_test.go#TestRustCrewBuildGoParity`; `internal/gateway/rust_crew_build_test.go#TestRustCrewBuildMeshGoParity`; `rustlibs/host/tests/parity_replay/gateway_build.rs#fn recorded_gateway_crew_build_claim`; `rustlibs/host/tests/parity_replay/gateway_build.rs#fn recorded_gateway_crew_build_approval` | — |
| `POST /api/crew/threads/{id}/stop` | done | `rustlibs/host/src/gateway/routes.rs#POST /api/crew/threads/{id}/stop` | `integration/rust_host_crew_archive_test.go#TestRustCrewArchiveGoParity`; `integration/rust_host_crew_tools_test.go#TestRustCrewToolsGoParity`; `rustlibs/host/tests/parity_replay/crew_tools.rs#fn recorded_crew_tools_stop` | — |
| `POST /api/crew/wakes` | done | `rustlibs/host/src/gateway/routes.rs#POST /api/crew/wakes` | `integration/rust_host_crew_wakes_test.go#TestRustCrewWakesGoParity` | — |
| `POST /api/crew/wakes/{id}/run` | done | `rustlibs/host/src/gateway/routes.rs#POST /api/crew/wakes/{id}/run` | `integration/rust_host_crew_wakes_test.go#TestRustCrewWakesGoParity` | — |
| `POST /api/debug/timings` | done | `rustlibs/host/src/gateway/diagnostics.rs#fn timings` | `integration/rust_host_logs_test.go#TestRustLogsRoutesGoParity` | — |
| `POST /api/exec` | done | `rustlibs/host/src/gateway/mcp/code/remote.rs#fn serve` | `internal/gateway/rust_mcp_exec_test.go#TestRustMCPPeerExecGoParity`; `rustlibs/host/tests/parity_replay/gateway.rs#fn recorded_gateway_mcp_peer_exec` | — |
| `POST /api/folders` | done | `rustlibs/host/src/gateway/sessions/folders.rs#fn create` | `integration/rust_host_sessions_test.go#TestRustSessionLifecycleGoParity` | — |
| `POST /api/git-identities` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_create_git_identity` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `POST /api/git-identities/github/login` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_start_github_login` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `POST /api/git-identities/import` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_import_git_identities` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `POST /api/git-identities/{id}/github/keys` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_upload_git_identity_keys` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `POST /api/git-identities/{id}/key` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_replace_git_identity_key` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `POST /api/library/agentpacks` | done | `rustlibs/host/src/gateway/projects/library/capture.rs#fn save_agentpack` | `integration/rust_host_library_restore_test.go#TestRustLibraryRestoreGoParity`; `integration/rust_host_projects_test.go#TestRustLibraryGoParity`; `rustlibs/host/tests/parity_replay/integration_project_cutover.rs#fn recorded_integration_library_restore_with_settings_capture` | — |
| `POST /api/library/agentpacks/{id}/resolve` | done | `rustlibs/host/src/gateway/projects/library/merge.rs#fn resolve` | `integration/rust_host_projects_test.go#TestRustLibraryGoParity` | — |
| `POST /api/library/agentpacks/{id}/revisions/{revision}/restore` | done | `rustlibs/host/src/gateway/projects/library/restore.rs#fn restore` | `integration/rust_host_library_restore_test.go#TestRustLibraryRestoreGoParity`; `integration/rust_host_projects_test.go#TestRustLibraryGoParity`; `rustlibs/host/tests/parity_replay/integration_project_cutover.rs#fn recorded_integration_library_restore_with_settings_capture` | — |
| `POST /api/library/draft-state` | done | `rustlibs/host/src/gateway/projects/library/draft_review.rs#fn draft_state` | `integration/rust_host_projects_test.go#TestRustLibraryGoParity`; `internal/gateway/rust_library_parity_test.go#TestRustLibrarySavedPackageGoParity` | — |
| `POST /api/library/drafts` | done | `rustlibs/host/src/gateway/routes.rs#POST /api/library/drafts`; `rustlibs/host/src/gateway/projects/library.rs` | `integration/rust_host_projects_test.go#TestRustLibraryGoParity` | — |
| `POST /api/library/drafts/{id}/review` | done | `rustlibs/host/src/gateway/projects/library/draft_review.rs#fn review` | `integration/rust_host_projects_test.go#TestRustLibraryGoParity`; `internal/gateway/rust_library_parity_test.go#TestRustLibrarySavedPackageGoParity` | — |
| `POST /api/library/latest` | done | `rustlibs/host/src/gateway/projects/library/catalog.rs#fn latest` | `integration/rust_host_projects_test.go#TestRustLibraryGoParity` | — |
| `POST /api/library/packages` | done | `rustlibs/host/src/gateway/projects/library/saved.rs#fn save` | `integration/rust_host_projects_test.go#TestRustLibraryGoParity`; `internal/gateway/rust_library_parity_test.go#TestRustLibrarySavedPackageGoParity`; `rustlibs/host/tests/parity_replay/gateway_library.rs#fn recorded_gateway_saved_package`; `rustlibs/host/tests/parity_replay/gateway_library.rs#fn recorded_gateway_linked_library_merge` | WP12 |
| `POST /api/library/replication/peers` | done | `rustlibs/host/src/gateway/replication/mod.rs#fn peers` | `internal/gateway/rust_replication_test.go#TestRustReplicationGoParity`; `rustlibs/host/tests/parity_replay/gateway_replication.rs#fn recorded_gateway_replication` | — |
| `POST /api/library/replication/sync` | done | `rustlibs/host/src/gateway/replication/mod.rs#fn peers` | `internal/gateway/rust_replication_test.go#TestRustReplicationGoParity`; `rustlibs/host/tests/parity_replay/gateway_replication.rs#fn recorded_gateway_replication` | — |
| `POST /api/limits/refresh` | done | `rustlibs/host/src/gateway/usage_limits.rs#fn refresh` | `integration/rust_host_usage_push_test.go#TestRustLimitsGoParity`; `rustlibs/host/tests/parity_replay/integration_update.rs#fn recorded_integration_limits` | — |
| `POST /api/local/sessions/{id}/presence` | done | `rustlibs/host/src/gateway/presence.rs#fn set` | `integration/rust_host_presence_unix_test.go#TestRustLaunchPresenceGoParity`; `rustlibs/host/tests/parity_replay/integration_presence.rs#fn recorded_integration_launch_presence_stop` | WP04 |
| `POST /api/login` | done | `rustlibs/host/src/gateway/browser_auth.rs#fn login` | `integration/rust_host_agent_defaults_test.go#TestRustAgentDefaultsGoParity` | — |
| `POST /api/logout` | done | `rustlibs/host/src/gateway/browser_auth.rs#fn logout` | `integration/rust_host_agent_defaults_test.go#TestRustAgentDefaultsGoParity` | — |
| `POST /api/logout-all` | done | `rustlibs/host/src/gateway/browser_auth.rs#fn logout` | `integration/rust_host_agent_defaults_test.go#TestRustAgentDefaultsGoParity` | — |
| `POST /api/logs/ingest` | done | `rustlibs/host/src/gateway/diagnostics.rs#fn peer` | `integration/rust_host_logs_test.go#TestRustLogsRoutesGoParity` | — |
| `POST /api/logs/issues/{fingerprint}/ignore` | done | `rustlibs/host/src/gateway/diagnostics.rs#fn issues` | `integration/rust_host_logs_test.go#TestRustLogsRoutesGoParity` | — |
| `POST /api/logs/issues/{fingerprint}/reopen` | done | `rustlibs/host/src/gateway/diagnostics.rs#fn issues` | `integration/rust_host_logs_test.go#TestRustLogsRoutesGoParity` | — |
| `POST /api/logs/issues/{fingerprint}/resolve` | done | `rustlibs/host/src/gateway/diagnostics.rs#fn issues` | `integration/rust_host_logs_test.go#TestRustLogsRoutesGoParity` | — |
| `POST /api/mcp/credentials` | done | `rustlibs/host/src/gateway/credentials/mcp.rs#serve_create_mcp_credential` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `POST /api/mcp/credentials/revoke-all` | done | `rustlibs/host/src/gateway/credentials/mcp.rs#serve_revoke_all_mcp_credentials` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `POST /api/mcp/credentials/{id}/approvals` | done | `rustlibs/host/src/gateway/credentials/mcp.rs#serve_mcp_approval` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `POST /api/mcp/credentials/{id}/finish-rotation` | done | `rustlibs/host/src/gateway/credentials/vault_fence.rs#serve_finish_committed_mcp_rotation` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `POST /api/mcp/credentials/{id}/refresh` | done | `rustlibs/host/src/gateway/credentials/mcp.rs#serve_refresh_mcp_credential` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `POST /api/mcp/credentials/{id}/seal` | done | `rustlibs/host/src/gateway/credentials/vault_fence.rs#serve_convert_legacy_mcp` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `POST /api/mcp/logins` | done | `rustlibs/host/src/gateway/credentials/mcp.rs#serve_start_mcp_login` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `POST /api/mcp/logins/{login}/finish` | done | `rustlibs/host/src/gateway/credentials/vault_fence.rs#serve_finish_committed_mcp_login` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `POST /api/mcp/servers` | done | `rustlibs/host/src/gateway/credentials/mcp.rs#serve_add_mcp_server` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `POST /api/mesh/crew-builds` | done | `rustlibs/host/src/gateway/crew_threads/builds.rs#fn serve` | `internal/gateway/rust_crew_build_test.go#TestRustCrewBuildMeshGoParity`; `rustlibs/host/tests/parity_replay/gateway_build.rs#fn recorded_gateway_crew_build_claim`; `rustlibs/host/tests/parity_replay/gateway_build.rs#fn recorded_gateway_crew_build_approval` | — |
| `POST /api/mesh/moves` | done | `rustlibs/host/src/gateway/replication/moves.rs#fn receive` | `internal/gateway/rust_replication_test.go#TestRustMoveGoParity`; `rustlibs/host/tests/parity_replay/gateway_moves.rs#fn recorded_gateway_move_destination` | WP10 |
| `POST /api/mesh/moves/{id}/failed` | done | `rustlibs/host/src/gateway/replication/moves.rs#fn finish` | `internal/gateway/rust_replication_test.go#TestRustMoveFailureGoParity`; `rustlibs/host/tests/parity_replay/gateway_moves.rs#fn recorded_gateway_move_failure` | — |
| `POST /api/mesh/moves/{id}/ready` | done | `rustlibs/host/src/gateway/replication/moves.rs#fn finish` | `internal/gateway/rust_replication_test.go#TestRustMoveSourceGoParity`; `rustlibs/host/tests/parity_replay/gateway_moves.rs#fn recorded_gateway_move_source` | — |
| `POST /api/node/stop` | done | `rustlibs/host/src/gateway/lifecycle.rs#STOP` | `integration/rust_host_lifecycle_test.go#TestRustGatewayLifecycleGoParity`; `rustlibs/host/tests/parity_replay/integration_service.rs#fn recorded_integration_gateway_lifecycle_identity` | — |
| `POST /api/node/stop-agents` | done | `rustlibs/host/src/gateway/sessions/mod.rs#fn stop_agents` | `integration/rust_host_sessions_test.go#TestRustSessionLifecycleGoParity` | — |
| `POST /api/node/update` | done | `rustlibs/host/src/gateway/update.rs#fn start` | `integration/rust_host_usage_push_test.go#TestRustUpdateGoParity`; `rustlibs/host/tests/parity_replay/integration_update.rs#fn recorded_integration_update` | — |
| `POST /api/packages` | done | `rustlibs/host/src/gateway/projects/package_edit.rs#fn install` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity`; `integration/rust_host_projects_test.go#TestRustLibraryGoParity` | — |
| `POST /api/projects/apps/{name}/start` | done | `rustlibs/host/src/gateway/routes.rs#POST /api/projects/apps/{name}/start`; `rustlibs/host/src/gateway/projects/apps/worker.rs` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity`; `integration/rust_host_project_apps_test.go#TestRustProjectAppWorkersGoParity`; `rustlibs/host/tests/parity_replay/integration_project_cutover.rs` | — |
| `POST /api/projects/apps/{name}/stop` | done | `rustlibs/host/src/gateway/routes.rs#POST /api/projects/apps/{name}/stop`; `rustlibs/host/src/gateway/projects/apps/worker.rs` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity`; `integration/rust_host_project_apps_test.go#TestRustProjectAppWorkersGoParity`; `rustlibs/host/tests/parity_replay/integration_project_cutover.rs` | — |
| `POST /api/projects/artifacts/extract` | done | `rustlibs/host/src/gateway/projects/artifacts/moves.rs#fn extract` | `integration/rust_host_projects_test.go#TestRustLibraryGoParity` | WP12 |
| `POST /api/projects/artifacts/put-back` | done | `rustlibs/host/src/gateway/projects/artifacts/moves.rs#fn put_back` | `integration/rust_host_projects_test.go#TestRustLibraryGoParity` | WP12 |
| `POST /api/projects/pack` | done | `rustlibs/host/src/gateway/projects/pack/moves.rs#fn serve` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity`; `integration/rust_host_cli_test.go#TestRustCLIGoParity` | — |
| `POST /api/push/subscription` | done | `rustlibs/host/src/gateway/push.rs#fn subscribe` | `integration/rust_host_usage_push_test.go#TestRustPushGoParity`; `rustlibs/host/tests/parity_replay/integration_push.rs#fn recorded_integration_push` | — |
| `POST /api/push/test` | done | `rustlibs/host/src/gateway/push.rs#fn test` | `integration/rust_host_usage_push_test.go#TestRustPushGoParity`; `rustlibs/host/tests/parity_replay/integration_push.rs#fn recorded_integration_push` | — |
| `POST /api/sessions` | done | `rustlibs/host/src/gateway/sessions/start.rs#fn start` | `integration/rust_host_start_test.go#TestRustSessionStartGoParity`; `integration/rust_host_shell_start_test.go#TestRustShellStartGoParity`; `integration/rust_host_terminal_start_unix_test.go#TestRustTerminalStartGoParity`; `integration/rust_host_worktree_start_test.go#TestRustWorktreeStartGoParity`; `integration/rust_host_github_start_test.go#TestRustGitHubStartGoParity` | — |
| `POST /api/sessions/{id}/conversation/blobs` | done | `rustlibs/host/src/gateway/routes.rs#POST /api/sessions/{id}/conversation/blobs` | `integration/rust_host_conversation_test.go#TestRustGatewayConversationGoParity` | — |
| `POST /api/sessions/{id}/conversation/cancel` | done | `rustlibs/host/src/gateway/routes.rs#POST /api/sessions/{id}/conversation/cancel` | `integration/rust_host_worker_cancel_test.go#TestRustWorkerCancellationGoParity` | — |
| `POST /api/sessions/{id}/conversation/config` | done | `rustlibs/host/src/gateway/routes.rs#POST /api/sessions/{id}/conversation/config` | `integration/rust_host_conversation_test.go#TestRustGatewayConversationGoParity` | — |
| `POST /api/sessions/{id}/conversation/elicitation` | done | `rustlibs/host/src/gateway/routes.rs#POST /api/sessions/{id}/conversation/elicitation` | `integration/rust_host_worker_answer_test.go#TestRustWorkerAnswerGoParity` | — |
| `POST /api/sessions/{id}/conversation/goal` | done | `rustlibs/host/src/gateway/routes.rs#POST /api/sessions/{id}/conversation/goal` | `integration/rust_host_conversation_test.go#TestRustGatewayConversationGoParity` | — |
| `POST /api/sessions/{id}/conversation/message` | done | `rustlibs/host/src/gateway/routes.rs#POST /api/sessions/{id}/conversation/message` | `integration/rust_host_conversation_test.go#TestRustGatewayConversationGoParity`; `integration/rust_host_conversation_test.go#TestRustGatewayConversationSecretsGoParity`; `integration/rust_host_conversation_test.go#TestRustGatewayConversationResumeGoParity` | — |
| `POST /api/sessions/{id}/conversation/permission` | done | `rustlibs/host/src/gateway/routes.rs#POST /api/sessions/{id}/conversation/permission` | `integration/rust_host_worker_answer_test.go#TestRustWorkerAnswerGoParity` | — |
| `POST /api/sessions/{id}/conversation/prompt` | done | `rustlibs/host/src/gateway/worker_conversation.rs#Action::Prompt` | `integration/rust_host_worker_prompt_test.go#TestRustWorkerPromptGoParity`; `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_agy`; `integration/rust_host_conversation_test.go#TestRustGatewayConversationSecretsGoParity`; `integration/rust_host_conversation_test.go#TestRustGatewayConversationResumeGoParity` | — |
| `POST /api/sessions/{id}/conversation/prompt/images` | done | `rustlibs/host/src/gateway/worker_conversation.rs#Action::PromptImages` | `integration/rust_host_worker_prompt_test.go#TestRustWorkerPromptGoParity`; `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_agy`; `integration/rust_host_conversation_test.go#TestRustGatewayConversationSecretsGoParity`; `integration/rust_host_conversation_test.go#TestRustGatewayConversationResumeGoParity` | — |
| `POST /api/sessions/{id}/conversation/queue/{queueId}/steer` | done | `rustlibs/host/src/gateway/routes.rs#POST /api/sessions/{id}/conversation/queue/{queueId}/steer` | `integration/rust_host_conversation_test.go#TestRustGatewayConversationGoParity` | — |
| `POST /api/sessions/{id}/conversation/revert` | done | `rustlibs/host/src/gateway/routes.rs#POST /api/sessions/{id}/conversation/revert` | `integration/rust_host_conversation_test.go#TestRustGatewayConversationGoParity` | — |
| `POST /api/sessions/{id}/conversation/show` | done | `rustlibs/host/src/gateway/routes.rs#conversation/show` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity`; `rustlibs/host/tests/parity_replay/integration_mcp.rs#recorded_integration_mcp_cards` | — |
| `POST /api/sessions/{id}/detach-shell` | done | `rustlibs/host/src/worker/routes.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerTerminalGoParity` | — |
| `POST /api/sessions/{id}/fork` | done | `rustlibs/host/src/gateway/sessions/resume.rs#fn fork` | `integration/rust_host_start_test.go#TestRustSessionStartGoParity`; `integration/rust_host_native_fork_unix_test.go#TestRustNativeForkGoParity`; `rustlibs/host/tests/parity_replay/integration_staging.rs#fn recorded_integration_native_fork` | — |
| `POST /api/sessions/{id}/git/commit` | done | `rustlibs/host/src/gateway/worktrees/session.rs#fn commit` | `integration/rust_host_worktrees_test.go#TestRustWorktreesGoParity`; `rustlibs/host/tests/parity_replay/integration_worktrees.rs` | — |
| `POST /api/sessions/{id}/git/merge` | done | `rustlibs/host/src/gateway/worktrees/session.rs#fn merge` | `integration/rust_host_worktrees_test.go#TestRustWorktreesGoParity`; `rustlibs/host/tests/parity_replay/integration_worktrees.rs` | — |
| `POST /api/sessions/{id}/git/pr` | done | `rustlibs/host/src/gateway/worktrees/session.rs#fn pull_request` | `integration/rust_host_worktrees_test.go#TestRustWorktreesGoParity`; `rustlibs/host/tests/parity_replay/integration_worktrees.rs` | — |
| `POST /api/sessions/{id}/harness` | done | `rustlibs/host/src/gateway/sessions/resume.rs#fn harness` | `integration/rust_host_start_test.go#TestRustSessionStartGoParity` | — |
| `POST /api/sessions/{id}/input` | done | `rustlibs/host/src/worker/routes.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerTerminalGoParity` | — |
| `POST /api/sessions/{id}/move` | done | `rustlibs/host/src/gateway/replication/moves.rs#fn start` | `internal/gateway/rust_replication_test.go#TestRustMoveSourceGoParity`; `rustlibs/host/tests/parity_replay/gateway_moves.rs#fn recorded_gateway_move_source`; `internal/gateway/rust_replication_test.go#TestRustMoveFailureGoParity`; `rustlibs/host/tests/parity_replay/gateway_moves.rs#fn recorded_gateway_move_failure` | WP10 |
| `POST /api/sessions/{id}/restart` | done | `rustlibs/host/src/gateway/worker_conversation.rs#Action::Restart` | `integration/rust_host_worker_restart_test.go#TestRustWorkerRestartGoParity`; `rustlibs/host/tests/parity_replay/worker_restart.rs#fn recorded_worker_restart_authority`; `rustlibs/host/tests/parity_replay/worker_restart.rs#fn recorded_worker_restart_recovery` | — |
| `POST /api/sessions/{id}/resume` | done | `rustlibs/host/src/gateway/sessions/resume.rs#fn resume` | `integration/rust_host_start_test.go#TestRustSessionStartGoParity`; `integration/rust_host_worktree_start_test.go#TestRustWorktreeStartGoParity` | — |
| `POST /api/sessions/{id}/stop` | done | `rustlibs/host/src/gateway/sessions/mod.rs#fn stop` | `integration/rust_host_sessions_test.go#TestRustSessionLifecycleGoParity` | — |
| `POST /api/sessions/{id}/tools` | done | `rustlibs/host/src/gateway/sessions/resume.rs#fn tools` | `integration/rust_host_start_test.go#TestRustSessionStartGoParity` | — |
| `POST /api/settings/public` | done | `rustlibs/host/src/gateway/mesh/public.rs#fn set_public` | `integration/rust_host_mesh_test.go#TestRustMeshSettingsGoParity`; `rustlibs/host/tests/parity_replay/integration_mesh_settings.rs#fn recorded_integration_mesh_settings_public` | — |
| `POST /api/settings/sharing` | done | `rustlibs/host/src/gateway/mesh/mod.rs#fn sharing` | `integration/rust_host_mesh_test.go#TestRustMeshSettingsGoParity`; `rustlibs/host/tests/parity_replay/integration_mesh_settings.rs#fn recorded_integration_mesh_settings_public` | — |
| `POST /api/sync/main/release` | done | `rustlibs/host/src/gateway/replication/main.rs#fn release` | `internal/gateway/rust_replication_test.go#TestRustReplicationGoParity`; `rustlibs/host/tests/parity_replay/gateway_replication.rs#fn recorded_gateway_replication` | — |
| `POST /api/sync/vault/mcp-proof` | done | `rustlibs/host/src/gateway/credentials/vault_fence.rs#serve_mcp_conversion_proof` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `POST /api/telemetry` | done | `rustlibs/host/src/gateway/diagnostics.rs#fn telemetry` | `integration/rust_host_logs_test.go#TestRustLogsRoutesGoParity` | — |
| `POST /api/worktrees/clean` | done | `rustlibs/host/src/gateway/worktrees/clean.rs#fn serve` | `integration/rust_host_worktree_cleanup_test.go#TestRustWorktreeCleanupGoParity` | — |
| `POST /api/worktrees/push` | done | `rustlibs/host/src/gateway/worktrees/mod.rs#fn push` | `integration/rust_host_worktrees_test.go#TestRustWorktreesGoParity`; `rustlibs/host/tests/parity_replay/integration_worktrees.rs` | — |
| `POST /api/worktrees/remove` | done | `rustlibs/host/src/gateway/worktrees/mod.rs#fn remove` | `integration/rust_host_worktrees_test.go#TestRustWorktreesGoParity`; `rustlibs/host/tests/parity_replay/integration_worktrees.rs` | — |
| `PUT /api/agents/defaults` | done | `rustlibs/host/src/gateway/routes.rs#PUT /api/agents/defaults` | `integration/rust_host_agent_defaults_test.go#TestRustAgentDefaultsGoParity` | — |
| `PUT /api/git-identities/default` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_set_git_identity_default` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `PUT /api/git-identities/{id}/github` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_attach_github_login` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `PUT /api/git-identities/{id}/github/aliases` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_set_github_ssh_aliases` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `PUT /api/git-identity-bindings` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_set_git_identity_binding` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `PUT /api/git-identity-bindings/target` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_change_git_identity_target_binding` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `PUT /api/omp/settings/{key}` | done | `rustlibs/host/src/gateway/routes.rs#PUT /api/omp/settings/{key}`; `rustlibs/host/src/gateway/projects/omp.rs` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity` | — |
| `PUT /api/projects/app-env/{name}` | done | `rustlibs/host/src/gateway/routes.rs#PUT /api/projects/app-env/{name}`; `rustlibs/host/src/gateway/projects/apps_config.rs` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity`; `integration/rust_host_project_apps_test.go#TestRustProjectAppWorkersGoParity` | — |
| `PUT /api/projects/app-env/{name}/binding` | done | `rustlibs/host/src/gateway/routes.rs#PUT /api/projects/app-env/{name}/binding`; `rustlibs/host/src/gateway/projects/apps/vault.rs` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity` | WP12 |
| `PUT /api/projects/apps/{name}` | done | `rustlibs/host/src/gateway/routes.rs#PUT /api/projects/apps/{name}`; `rustlibs/host/src/gateway/projects/apps_config.rs` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity`; `integration/rust_host_project_apps_test.go#TestRustProjectAppWorkersGoParity`; `rustlibs/host/tests/parity_replay/integration_project_cutover.rs` | — |
| `PUT /api/projects/mcp-login` | done | `rustlibs/host/src/gateway/credentials/mcp.rs#serve_project_mcp_login` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/routes.rs#route_table_covers_mux` | WP11 |
| `PUT /api/projects/settings` | done | `rustlibs/host/src/gateway/projects/package_edit.rs#fn settings` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity`; `integration/rust_host_library_restore_test.go#TestRustLibraryRestoreGoParity`; `rustlibs/host/tests/parity_replay/integration_project_cutover.rs#fn recorded_integration_library_restore_with_settings_capture` | — |
| `PUT /api/worktrees/settings` | done | `rustlibs/host/src/gateway/worktrees/mod.rs#fn settings` | `integration/rust_host_sessions_test.go#TestRustSessionLifecycleGoParity` | — |
<!-- /inventory:routes -->

## Side listeners

<!-- inventory:side-routes -->
| Go item | Rust | Rust ref | Proof | WP |
| --- | --- | --- | --- | --- |
| `app-worker: GET /logs` | done | `rustlibs/host/src/worker/logs.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerAppGoParity` | — |
| `app-worker: GET /state` | done | `rustlibs/host/src/worker/app.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerAppGoParity` | — |
| `app-worker: POST /stop` | done | `rustlibs/host/src/worker/app.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerAppGoParity` | — |
| `mcp: /mcp` | done | `rustlibs/host/src/gateway/mcp/transport.rs#fn transport` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `mcp: GET /.well-known/oauth-authorization-server` | done | `rustlibs/host/src/gateway/mcp/oauth.rs#fn metadata` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `mcp: GET /.well-known/oauth-authorization-server/mcp` | done | `rustlibs/host/src/gateway/mcp/oauth.rs#fn metadata` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `mcp: GET /.well-known/oauth-protected-resource` | done | `rustlibs/host/src/gateway/mcp/oauth.rs#fn metadata` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `mcp: GET /.well-known/oauth-protected-resource/mcp` | done | `rustlibs/host/src/gateway/mcp/oauth.rs#fn metadata` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `mcp: GET /oauth/authorize` | done | `rustlibs/host/src/gateway/mcp/oauth.rs#fn authorize_request` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `mcp: POST /oauth/authorize` | done | `rustlibs/host/src/gateway/mcp/oauth.rs#fn authorize_request` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `mcp: POST /oauth/register` | done | `rustlibs/host/src/gateway/mcp/oauth.rs#fn register` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `mcp: POST /oauth/revoke` | done | `rustlibs/host/src/gateway/mcp/oauth.rs#fn revoke` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `mcp: POST /oauth/token` | done | `rustlibs/host/src/gateway/mcp/oauth.rs#fn token_request` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `presence: GET /attach` | done | `rustlibs/host/src/launch/presence.rs#fn handle` | `integration/rust_host_presence_unix_test.go#TestRustLaunchPresenceGoParity` | — |
| `presence: GET /state` | done | `rustlibs/host/src/launch/presence.rs#fn handle` | `integration/rust_host_presence_unix_test.go#TestRustLaunchPresenceGoParity` | — |
| `presence: POST /stop` | done | `rustlibs/host/src/launch/presence.rs#fn handle` | `integration/rust_host_presence_unix_test.go#TestRustLaunchPresenceGoParity` | — |
| `proxy: /` | done | `rustlibs/host/src/launch/claude/proxy.rs#fn handle` | `integration/rust_host_claude_proxy_test.go#TestRustClaudeProxyGoParity` | WP04 |
| `worker: DELETE /conversation/crew-attempts/{attempt}` | done | `rustlibs/host/src/worker/conversation/controls.rs#fn action` | `integration/rust_host_conversation_test.go#TestRustWorkerConversationGoParity` | — |
| `worker: DELETE /conversation/goal` | done | `rustlibs/host/src/worker/conversation/goal.rs#fn goal` | `integration/rust_host_conversation_test.go#TestRustWorkerConversationGoParity`; `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_agy` | — |
| `worker: DELETE /conversation/queue/{queueId}` | done | `rustlibs/host/src/worker/conversation/prompt.rs#fn queue` | `integration/rust_host_conversation_test.go#TestRustWorkerConversationGoParity` | — |
| `worker: GET /attach` | done | `rustlibs/host/src/worker/socket.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerTerminalGoParity` | — |
| `worker: GET /blobs/{sha}` | done | `rustlibs/host/src/worker/conversation/blobs.rs` | `integration/rust_host_conversation_test.go#TestRustWorkerConversationGoParity` | — |
| `worker: GET /conversation` | done | `rustlibs/host/src/worker/conversation/store.rs#fn serve` | `integration/rust_host_conversation_test.go#TestRustWorkerConversationGoParity` | — |
| `worker: GET /output` | done | `rustlibs/host/src/worker/terminal.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerTerminalGoParity` | — |
| `worker: GET /state` | done | `rustlibs/host/src/worker/terminal.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerTerminalGoParity` | — |
| `worker: PATCH /conversation/goal` | done | `rustlibs/host/src/worker/conversation/goal.rs#fn goal` | `integration/rust_host_conversation_test.go#TestRustWorkerConversationGoParity`; `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_agy` | — |
| `worker: PATCH /conversation/queue/{queueId}` | done | `rustlibs/host/src/worker/conversation/prompt.rs#fn queue` | `integration/rust_host_conversation_test.go#TestRustWorkerConversationGoParity` | — |
| `worker: POST /agent-state` | done | `rustlibs/host/src/worker/terminal.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerTerminalGoParity` | — |
| `worker: POST /conversation/blobs` | done | `rustlibs/host/src/worker/conversation/blobs.rs` | `integration/rust_host_conversation_test.go#TestRustWorkerConversationGoParity` | — |
| `worker: POST /conversation/cancel` | done | `rustlibs/host/src/worker/conversation/controls.rs#fn action` | `integration/rust_host_conversation_test.go#TestRustWorkerConversationGoParity`; `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_agy` | — |
| `worker: POST /conversation/config` | done | `rustlibs/host/src/worker/conversation/controls.rs#fn save_config` | `integration/rust_host_conversation_test.go#TestRustWorkerConversationGoParity`; `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_agy` | — |
| `worker: POST /conversation/elicitation` | done | `rustlibs/host/src/worker/conversation/questions.rs#fn answer` | `integration/rust_host_conversation_test.go#TestRustWorkerConversationGoParity`; `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_opencode_replay` | — |
| `worker: POST /conversation/goal` | done | `rustlibs/host/src/worker/conversation/goal.rs#fn goal` | `integration/rust_host_conversation_test.go#TestRustWorkerConversationGoParity`; `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_agy` | — |
| `worker: POST /conversation/permission` | done | `rustlibs/host/src/worker/conversation/questions.rs#fn answer` | `integration/rust_host_conversation_test.go#TestRustWorkerConversationGoParity`; `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_opencode_replay` | — |
| `worker: POST /conversation/prompt` | done | `rustlibs/host/src/worker/conversation/prompt.rs#fn submit` | `integration/rust_host_conversation_test.go#TestRustWorkerConversationGoParity`; `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_agy` | — |
| `worker: POST /conversation/prompt/images` | done | `rustlibs/host/src/worker/conversation/prompt.rs#fn submit` | `integration/rust_host_conversation_test.go#TestRustWorkerConversationGoParity`; `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_agy` | — |
| `worker: POST /conversation/queue/{queueId}/steer` | done | `rustlibs/host/src/worker/conversation/prompt.rs#fn queue` | `integration/rust_host_conversation_test.go#TestRustWorkerConversationGoParity`; `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_claude` | — |
| `worker: POST /conversation/revert` | done | `rustlibs/host/src/worker/conversation/controls.rs#fn revert` | `integration/rust_host_conversation_test.go#TestRustWorkerConversationGoParity`; `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_agy` | — |
| `worker: POST /conversation/show` | done | `rustlibs/host/src/worker/conversation/controls.rs#fn show` | `integration/rust_host_conversation_test.go#TestRustWorkerConversationGoParity` | — |
| `worker: POST /exec` | done | `rustlibs/host/src/worker/conversation/exec.rs#fn exec_command` | `integration/rust_host_mcp_test.go#TestRustMCPWorkerExecGoParity`; `rustlibs/host/tests/parity_replay/integration_mcp_worker.rs`; `rustlibs/host/src/worker/conversation/exec/tests/shell_replay.rs#fn recorded_integration_mcp_worker_bounds` | — |
| `worker: POST /exec/ask` | done | `rustlibs/host/src/worker/conversation/exec.rs#fn exec_command` | `integration/rust_host_mcp_test.go#TestRustMCPWorkerExecGoParity`; `rustlibs/host/tests/parity_replay/integration_mcp_worker.rs#fn recorded_integration_mcp_worker_exec` | WP08 |
| `worker: POST /exec/done` | done | `rustlibs/host/src/worker/conversation/exec.rs#fn exec_log` | `integration/rust_host_mcp_test.go#TestRustMCPWorkerExecGoParity`; `rustlibs/host/tests/parity_replay/integration_mcp_worker.rs#fn recorded_integration_mcp_worker_exec` | WP08 |
| `worker: POST /exec/script` | done | `rustlibs/host/src/worker/conversation/exec.rs#fn script_row` | `integration/rust_host_mcp_test.go#TestRustMCPWorkerExecGoParity`; `rustlibs/host/tests/parity_replay/integration_mcp_worker.rs`; `rustlibs/host/src/worker/conversation/exec/tests/shell_replay.rs#fn recorded_integration_mcp_worker_bounds` | — |
| `worker: POST /exec/start` | done | `rustlibs/host/src/worker/conversation/exec.rs#fn exec_log` | `integration/rust_host_mcp_test.go#TestRustMCPWorkerExecGoParity`; `rustlibs/host/tests/parity_replay/integration_mcp_worker.rs#fn recorded_integration_mcp_worker_exec` | WP08 |
| `worker: POST /input` | done | `rustlibs/host/src/worker/terminal.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerTerminalGoParity` | — |
| `worker: POST /restart` | done | `rustlibs/host/src/worker/terminal.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerTerminalGoParity` | — |
| `worker: POST /stop` | done | `rustlibs/host/src/worker/terminal.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerTerminalGoParity` | — |
<!-- /inventory:side-routes -->

## Background tasks

<!-- inventory:tasks -->
| Go item | Rust | Rust ref | Proof | WP |
| --- | --- | --- | --- | --- |
| `acp.adapt_later` | done | `rustlibs/host/src/worker/conversation/agent.rs#fn adapt` | `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_agy` | — |
| `acp.deliver` | done | `rustlibs/host/src/worker/conversation/prompt.rs#fn deliver` | `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_agy` | — |
| `acp.goal_pause` | done | `rustlibs/host/src/worker/conversation/goal.rs#fn pause_goal` | `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_claude` | — |
| `acp.goal_publish` | done | `rustlibs/host/src/worker/conversation/goal.rs#fn finish_goal` | `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_agy` | — |
| `acp.persist` | done | `rustlibs/host/src/worker/conversation/store.rs#fn record` | `integration/rust_host_conversation_test.go#TestRustWorkerConversationGoParity`; `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_agy`; `integration/rust_host_conversation_test.go#TestRustWorkerConversationStoreGoParity` | — |
| `acp.steer_prompt` | done | `rustlibs/host/src/worker/conversation/prompt.rs#fn inject` | `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_claude` | — |
| `acp.turns` | done | `rustlibs/host/src/worker/conversation/prompt.rs#fn finish` | `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_agy` | — |
| `app.read_output` | done | `rustlibs/host/src/worker/app.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerAppGoParity` | — |
| `app.reap_child` | done | `rustlibs/host/src/worker/app.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerAppGoParity` | — |
| `app.worker_http` | done | `rustlibs/host/src/worker/app.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerAppGoParity` | — |
| `crew.turn` | done | `rustlibs/host/src/gateway/crew_threads/turns.rs#fn execute` | `integration/rust_host_crew_turn_test.go#TestRustCrewTurnGoParity`; `integration/rust_host_crew_tools_test.go#TestRustCrewToolsGoParity`; `rustlibs/host/tests/parity_replay/crew_tools.rs#fn recorded_crew_tools_handoff` | — |
| `gateway.agent_credentials` | done | `rustlibs/host/src/gateway/credentials/agent_sync.rs#spawn_agent_credentials_loop` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `gateway.agent_login` | done | `rustlibs/host/src/gateway/credentials/agent_login.rs#LoginAttempt` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `gateway.agent_tasks` | done | `rustlibs/host/src/gateway/mcp/tasks.rs#fn task_pass` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `gateway.archive` | done | `rustlibs/host/src/gateway/replication/archive.rs#fn run` | `internal/gateway/rust_replication_test.go#TestRustArchiveGoParity`; `rustlibs/host/tests/parity_replay/gateway.rs#fn recorded_gateway_archive`; `integration/rust_host_crew_archive_test.go#TestRustCrewArchiveGoParity` | — |
| `gateway.auto_resume` | done | `rustlibs/host/src/gateway/sessions/reaper.rs#fn resume_when_caught_up` | `integration/rust_host_reaper_test.go#TestRustAutoResumeGoParity`; `internal/gateway/rust_replication_test.go#TestRustAutoResumeFromMainGoParity`; `rustlibs/host/tests/parity_replay/gateway_replication.rs#fn recorded_gateway_auto_resume_after_main`; `rustlibs/host/tests/parity_replay/gateway_replication.rs#fn recorded_gateway_auto_resume_waits_for_main` | — |
| `gateway.close_stop` | done | `rustlibs/host/src/gateway/sessions/mod.rs#fn finish_closed` | `integration/rust_host_sessions_test.go#TestRustSessionLifecycleGoParity` | — |
| `gateway.content_locations` | done | `rustlibs/host/src/gateway/replication/cache.rs#fn advertise` | `internal/gateway/rust_replication_test.go#TestRustContentLocationsGoParity`; `rustlibs/host/tests/parity_replay/gateway.rs#fn recorded_gateway_content_locations` | — |
| `gateway.crew` | done | `rustlibs/host/src/gateway/crew_threads/turns.rs#fn spawn` | `integration/rust_host_crew_turn_test.go#TestRustCrewTurnGoParity`; `integration/rust_host_crew_build_test.go#TestRustCrewBuildGoParity`; `integration/rust_host_crew_tools_test.go#TestRustCrewToolsGoParity`; `internal/gateway/rust_crew_build_test.go#TestRustCrewBuildMeshGoParity`; `rustlibs/host/tests/parity_replay/gateway_build.rs#fn recorded_gateway_crew_build_claim`; `rustlibs/host/tests/parity_replay/gateway_build.rs#fn recorded_gateway_crew_build_approval`; `rustlibs/host/tests/parity_replay/crew_tools.rs#fn recorded_crew_tools_build_approval` | — |
| `gateway.crew_relay` | done | `rustlibs/host/src/gateway/crew_threads/relay.rs#fn spawn` | `integration/rust_host_crew_relay_test.go#TestRustCrewRelayGoParity`; `integration/rust_host_crew_relay_test.go#TestRustCrewTellGoParity`; `integration/rust_host_crew_tell_wake_test.go#TestRustCrewTellWakeGoParity` | — |
| `gateway.crew_wakes` | done | `rustlibs/host/src/gateway/crew_threads/wakes.rs#fn spawn_scheduler` | `integration/rust_host_crew_wakes_test.go#TestRustCrewWakeScheduleGoParity`; `integration/rust_host_crew_ci_test.go#TestRustCrewCIWakeGoParity` | — |
| `gateway.events.*` | done | `rustlibs/host/src/gateway/events.rs#fn poll` | `integration/rust_host_events_test.go#TestRustEventsGoParity`; `integration/rust_host_events_test.go#TestRustLibraryEventsGoParity` | — |
| `gateway.events.nodes` | done | `rustlibs/host/src/gateway/events/peers.rs#fn poll` | `internal/gateway/rust_events_parity_test.go#TestRustEventRelayGoParity`; `rustlibs/host/tests/parity_replay/gateway_events.rs#fn recorded_gateway_event_relay` | — |
| `gateway.events.peer` | done | `rustlibs/host/src/gateway/events/peers.rs#fn relay` | `internal/gateway/rust_events_parity_test.go#TestRustEventRelayGoParity`; `rustlibs/host/tests/parity_replay/gateway_events.rs#fn recorded_gateway_event_relay` | — |
| `gateway.folders` | done | `rustlibs/host/src/gateway/sessions/folders.rs#gateway.folders` | `integration/rust_host_sessions_test.go#TestRustSessionLifecycleGoParity` | — |
| `gateway.follow_conversation` | done | `rustlibs/host/src/gateway/sessions/follow.rs#fn start` | `integration/rust_host_events_test.go#TestRustEventsGoParity` | — |
| `gateway.github_login` | done | `rustlibs/host/src/gateway/credentials/git_identities.rs#serve_start_github_login` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/credentials/tests.rs`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `gateway.limits_after_turn` | done | `rustlibs/host/src/gateway/usage_limits.rs#fn after_turns` | `integration/rust_host_usage_push_test.go#TestRustLimitsGoParity`; `rustlibs/host/tests/parity_replay/integration_update.rs#fn recorded_integration_limits`; `rustlibs/host/src/gateway/usage_limits.rs#limits_after_turn_keeps_changes_during_the_probe_gate` | — |
| `gateway.limits_refresh` | done | `rustlibs/host/src/gateway/usage_limits.rs#fn collect` | `integration/rust_host_usage_push_test.go#TestRustLimitsGoParity`; `rustlibs/host/tests/parity_replay/integration_update.rs#fn recorded_integration_limits` | — |
| `gateway.log_forwarding` | done | `rustlibs/host/src/obs/store.rs#fn forward_main` | `internal/gateway/rust_logs_test.go#TestRustLogsForwardGoParity`; `rustlibs/host/tests/parity_replay/gateway_logs.rs#fn recorded_gateway_logs_forward` | — |
| `gateway.log_spool` | done | `rustlibs/host/src/obs/store.rs#fn maintain` | `integration/rust_host_logs_test.go#TestRustLogsGoParity` | — |
| `gateway.mcp_credentials` | done | `rustlibs/host/src/gateway/credentials/mcp.rs#spawn_mcp_credentials_loop` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `gateway.mcp_login` | done | `rustlibs/host/src/gateway/credentials/mcp.rs#serve_start_mcp_login` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `gateway.mcp_revoke` | done | `rustlibs/host/src/gateway/credentials/mcp.rs#serve_revoke_all_mcp_credentials` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `gateway.mcp_staged_login` | done | `rustlibs/host/src/gateway/credentials/mcp.rs#serve_start_mcp_login` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `gateway.move_in` | done | `rustlibs/host/src/gateway/replication/moves.rs#fn receive` | `internal/gateway/rust_replication_test.go#TestRustMoveGoParity`; `rustlibs/host/tests/parity_replay/gateway_moves.rs#fn recorded_gateway_move_destination` | WP10 |
| `gateway.omp_settings` | done | `rustlibs/host/src/gateway/projects/omp.rs#impl Overlay` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity` | — |
| `gateway.package_reload` | done | `rustlibs/host/src/gateway/projects/package_edit.rs#fn reload` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity`; `internal/gateway/rust_library_parity_test.go#TestRustLibrarySavedPackageGoParity` | — |
| `gateway.peer_listener` | done | `rustlibs/host/src/gateway/mesh/mod.rs#fn admit` | `internal/gateway/rust_mesh_test.go#TestRustMeshGoParity`; `rustlibs/host/tests/parity_replay/gateway_mesh_cases.rs#fn recorded_gateway_mesh` | — |
| `gateway.project_origins` | done | `rustlibs/host/src/gateway/projects/rows.rs` | `integration/rust_host_project_contents_test.go#TestRustProjectContentsGoParity`; `integration/rust_host_projects_test.go#TestRustProjectsGoParity`; `rustlibs/host/tests/parity_replay/integration_project_cutover.rs#fn recorded_integration_project_contents_and_cached_origin` | — |
| `gateway.project_packs` | done | `rustlibs/host/src/gateway/replication/mod.rs#fn reconcile_projects` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity`; `internal/gateway/rust_library_parity_test.go#TestRustLibrarySavedPackageGoParity` | — |
| `gateway.push` | done | `rustlibs/host/src/gateway/push.rs#fn spawn` | `integration/rust_host_usage_push_test.go#TestRustPushGoParity`; `rustlibs/host/tests/parity_replay/integration_push.rs#fn recorded_integration_push`; `rustlibs/host/src/gateway/push.rs#push_watch_matches_go_transition_and_main_fixtures` | — |
| `gateway.reaper` | done | `rustlibs/host/src/gateway/sessions/reaper.rs#fn reap` | `integration/rust_host_reaper_test.go#TestRustReaperGoParity`; `integration/rust_host_reaper_test.go#TestRustAutoResumeGoParity` | — |
| `gateway.reload_sessions` | done | `rustlibs/host/src/gateway/credentials/agent_sync.rs#reload_sessions_for_credential` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `gateway.reload_signed_out_chats` | done | `rustlibs/host/src/gateway/credentials/agent_sync.rs#reload_signed_out_chats` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `gateway.replication_effects` | done | `rustlibs/host/src/gateway/replication/mod.rs#fn background` | `internal/gateway/rust_replication_test.go#TestRustReplicationGoParity`; `rustlibs/host/tests/parity_replay/gateway_replication.rs#fn recorded_gateway_replication` | WP10 |
| `gateway.restore_legacy_history` | done | `rustlibs/host/src/gateway/replication/migrations.rs#fn restore_history` | `internal/gateway/rust_replication_test.go#TestRustLegacyHistoryGoParity`; `rustlibs/host/tests/parity_replay/gateway.rs#fn recorded_gateway_legacy_history` | — |
| `gateway.start_session` | done | `rustlibs/host/src/gateway/sessions/start.rs#fn spawn` | `integration/rust_host_start_test.go#TestRustSessionStartGoParity`; `integration/rust_host_worktree_start_test.go#TestRustWorktreeStartGoParity`; `integration/rust_host_github_start_test.go#TestRustGitHubStartGoParity`; `integration/rust_host_native_fork_unix_test.go#stop before worker ready` | — |
| `gateway.state_peer` | done | `rustlibs/host/src/gateway/replication/mod.rs#fn state_peer` | `internal/gateway/rust_replication_test.go#TestRustReplicationGoParity`; `rustlibs/host/tests/parity_replay/gateway_replication.rs#fn recorded_gateway_replication` | — |
| `gateway.state_sync` | done | `rustlibs/host/src/gateway/replication/mod.rs#fn background`; `rustlibs/host/src/gateway/replication/log.rs#fn pull` | `internal/gateway/rust_replication_test.go#TestRustReplicationGoParity`; `rustlibs/host/tests/parity_replay/gateway_replication.rs#fn recorded_gateway_replication` | — |
| `gateway.tailnet_sharing` | done | `rustlibs/host/src/gateway/mesh/mod.rs#fn listen` | `internal/gateway/rust_mesh_test.go#TestRustMeshGoParity`; `rustlibs/host/tests/parity_replay/gateway_mesh_cases.rs#fn recorded_gateway_mesh` | — |
| `gateway.trace_peer` | done | `rustlibs/host/src/obs/trace.rs#fn page` | `internal/gateway/rust_logs_test.go#TestRustLogsForwardGoParity`; `rustlibs/host/tests/parity_replay/gateway_logs.rs#fn recorded_gateway_logs_forward` | — |
| `gateway.ui_usage` | done | `rustlibs/host/src/obs/store.rs#fn maintain` | `integration/rust_host_logs_test.go#TestRustLogsRoutesGoParity` | — |
| `gateway.update` | done | `rustlibs/host/src/gateway/update.rs#fn install` | `integration/rust_host_usage_push_test.go#TestRustUpdateGoParity`; `rustlibs/host/tests/parity_replay/integration_update.rs#fn recorded_integration_update` | — |
| `gateway.worktrees` | done | `rustlibs/host/src/gateway/worktrees/clean.rs#fn spawn` | `integration/rust_host_worktree_cleanup_test.go#TestRustWorktreeCleanupGoParity` | — |
| `mcp.first_prompt` | done | `rustlibs/host/src/gateway/mcp/chats.rs#fn first_prompt` | `integration/rust_host_mcp_test.go#TestRustMCPSessionStartGoParity`; `rustlibs/host/tests/parity_replay/integration_mcp_start.rs#fn replay` | WP08 |
| `worker.acp_agent` | done | `rustlibs/host/src/worker/conversation/mod.rs#fn serve` | `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_agy`; `integration/rust_host_conversation_test.go#TestRustWorkerSelectedEnvironmentGoParity`; `rustlibs/host/tests/parity_replay/integration_staging.rs#fn recorded_integration_worker_selected_environment_claude` | — |
| `worker.chat_tools_relay` | done | `rustlibs/host/src/worker/conversation/relay.rs#fn serve` | `integration/rust_host_mcp_test.go#TestRustMCPWorkerExecGoParity`; `rustlibs/host/tests/parity_replay/integration_mcp_worker.rs`; `rustlibs/host/src/worker/conversation/exec/tests/shell_replay.rs#fn recorded_integration_mcp_worker_bounds` | — |
| `worker.http` | done | `rustlibs/host/src/worker/terminal.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerTerminalGoParity` | — |
| `worker.record_environment` | done | `rustlibs/host/src/worker/conversation/mod.rs#fn record_environment` | `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_agy`; `integration/rust_host_conversation_test.go#TestRustWorkerSelectedEnvironmentGoParity`; `rustlibs/host/tests/parity_replay/integration_staging.rs#fn recorded_integration_worker_selected_environment_claude` | — |
| `worker.replace_lost_agent` | done | `rustlibs/host/src/worker/conversation/mod.rs#fn connect` | `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_opencode_restart` | — |
| `worker.restart_when_idle` | done | `rustlibs/host/src/worker/terminal.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerTerminalGoParity` | — |
| `worker.watch` | done | `rustlibs/host/src/worker/terminal.rs` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerTerminalGoParity` | — |
<!-- /inventory:tasks -->

## MCP tools

<!-- inventory:tools -->
| Go item | Rust | Rust ref | Proof | WP |
| --- | --- | --- | --- | --- |
| `answer_question` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"answer_question" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `ask_agent` | done | `rustlibs/host/src/gateway/crew_threads/tools.rs#"ask_agent"` | `integration/rust_host_crew_tools_test.go#TestRustCrewToolsGoParity`; `rustlibs/host/tests/parity_replay/crew_tools.rs#fn recorded_crew_tools_ask`; `rustlibs/host/tests/parity_replay/crew_tools.rs#fn recorded_crew_tools_ask_reply` | — |
| `ask_owner` | done | `rustlibs/host/src/gateway/crew_threads/tools.rs#"ask_owner"` | `integration/rust_host_crew_tools_test.go#TestRustCrewToolsGoParity`; `rustlibs/host/tests/parity_replay/crew_tools.rs#fn recorded_crew_tools_question` | — |
| `cancel` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"cancel" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `define_app` | done | `rustlibs/host/src/gateway/mcp/apps.rs#"define_app"` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `execute` | done | `rustlibs/host/src/gateway/mcp/code.rs#fn call` | `integration/rust_host_mcp_test.go#TestRustMCPCodeGoParity`; `integration/rust_host_launch_unix_test.go#TestRustMCPStagingGoParity`; `rustlibs/host/tests/parity_replay/integration_staging.rs#fn recorded_integration_mcp_staging`; `internal/gateway/rust_mcp_exec_test.go#TestRustMCPPeerOAuthGoParity`; `rustlibs/host/tests/parity_replay/gateway_oauth.rs#fn recorded_gateway_mcp_peer_oauth` | — |
| `forget` | done | `rustlibs/host/src/gateway/crew_threads/tools.rs#"forget"` | `integration/rust_host_crew_tools_test.go#TestRustCrewToolsGoParity`; `rustlibs/host/tests/parity_replay/crew_tools.rs#fn recorded_crew_tools_memory` | — |
| `fork_session` | done | `rustlibs/host/src/gateway/mcp/chats.rs#fn fork` | `integration/rust_host_mcp_test.go#TestRustMCPSessionStartGoParity`; `rustlibs/host/tests/parity_replay/integration_mcp_start.rs#fn replay` | WP08 |
| `get_attention` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"get_attention" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `get_issue` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"get_issue" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `get_limits` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"get_limits" =>` | `integration/rust_host_mcp_test.go#TestRustMCPCodeGoParity` | — |
| `get_trace` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"get_trace" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `get_usage` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"get_usage" =>` | `integration/rust_host_mcp_test.go#TestRustMCPCodeGoParity` | — |
| `handoff` | done | `rustlibs/host/src/gateway/crew_threads/tools.rs#"handoff"` | `integration/rust_host_crew_tools_test.go#TestRustCrewToolsGoParity`; `rustlibs/host/tests/parity_replay/crew_tools.rs#fn recorded_crew_tools_handoff` | — |
| `install_package` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"install_package" =>` | `integration/rust_host_mcp_test.go#TestRustMCPCodeGoParity` | — |
| `list_apps` | done | `rustlibs/host/src/gateway/mcp/apps.rs#"list_apps"` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `list_chat_options` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"list_chat_options" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `list_issues` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"list_issues" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `list_nodes` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"list_nodes" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `list_packages` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"list_packages" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `list_project_artifacts` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"list_project_artifacts" =>` | `integration/rust_host_mcp_test.go#TestRustMCPCodeGoParity` | — |
| `list_recent_folders` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"list_recent_folders" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `list_secrets` | done | `rustlibs/host/src/gateway/mcp/tools.rs#fn list_secrets` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `list_sessions` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"list_sessions" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `post_update` | done | `rustlibs/host/src/gateway/crew_threads/tools.rs#"post_update"` | `integration/rust_host_crew_tools_test.go#TestRustCrewToolsGoParity`; `rustlibs/host/tests/parity_replay/crew_tools.rs#fn recorded_crew_tools_update_charter_and_never_build` | — |
| `read_app_logs` | done | `rustlibs/host/src/gateway/mcp/apps.rs#"read_app_logs"` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `read_conversation` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"read_conversation" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `read_terminal` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"read_terminal" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `recall` | done | `rustlibs/host/src/gateway/crew_threads/tools.rs#"recall"` | `integration/rust_host_crew_tools_test.go#TestRustCrewToolsGoParity`; `rustlibs/host/tests/parity_replay/crew_tools.rs#fn recorded_crew_tools_memory` | — |
| `remember` | done | `rustlibs/host/src/gateway/crew_threads/tools.rs#"remember"` | `integration/rust_host_crew_tools_test.go#TestRustCrewToolsGoParity`; `rustlibs/host/tests/parity_replay/crew_tools.rs#fn recorded_crew_tools_memory` | — |
| `reply` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"reply" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `report_progress` | done | `rustlibs/host/src/gateway/crew_threads/tools.rs#"report_progress"` | `integration/rust_host_crew_tools_test.go#TestRustCrewToolsGoParity`; `rustlibs/host/tests/parity_replay/crew_tools.rs#fn recorded_crew_tools_progress_and_steer` | — |
| `resolve_issue` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"resolve_issue" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `respond_permission` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"respond_permission" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `restart_session` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"restart_session" =>` | `integration/rust_host_mcp_test.go#TestRustMCPSessionStartGoParity`; `rustlibs/host/tests/parity_replay/integration_mcp_start.rs#fn replay` | WP08 |
| `run_helper` | done | `rustlibs/host/src/gateway/mcp/chats.rs#fn helper` | `integration/rust_host_mcp_test.go#TestRustMCPSessionStartGoParity`; `rustlibs/host/tests/parity_replay/integration_mcp_start.rs#fn replay` | WP08 |
| `save_project_package` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"save_project_package" =>` | `integration/rust_host_mcp_test.go#TestRustMCPCodeGoParity` | — |
| `save_skill` | done | `rustlibs/host/src/gateway/crew_threads/tools.rs#"save_skill"` | `integration/rust_host_crew_tools_test.go#TestRustCrewToolsGoParity`; `rustlibs/host/tests/parity_replay/crew_tools.rs#fn recorded_crew_tools_save_skill` | — |
| `send_message` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"send_message" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `set_project_env` | done | `rustlibs/host/src/gateway/mcp/apps.rs#"set_project_env"` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `show` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"show" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `start_app` | done | `rustlibs/host/src/gateway/mcp/apps.rs#"start_app"` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `start_build` | done | `rustlibs/host/src/gateway/crew_threads/tools.rs#fn mcp_build` | `integration/rust_host_crew_tools_test.go#TestRustCrewToolsGoParity`; `integration/rust_host_crew_build_test.go#TestRustCrewBuildGoParity`; `internal/gateway/rust_crew_build_test.go#TestRustCrewBuildMeshGoParity`; `rustlibs/host/tests/parity_replay/gateway_build.rs#fn recorded_gateway_crew_build_claim`; `rustlibs/host/tests/parity_replay/gateway_build.rs#fn recorded_gateway_crew_build_approval`; `rustlibs/host/tests/parity_replay/crew_tools.rs#fn recorded_crew_tools_build_approval` | — |
| `start_session` | done | `rustlibs/host/src/gateway/mcp/chats.rs#fn start_session` | `integration/rust_host_mcp_test.go#TestRustMCPSessionStartGoParity`; `rustlibs/host/tests/parity_replay/integration_mcp_start.rs#fn replay`; `integration/rust_host_terminal_start_unix_test.go#TestRustTerminalStartGoParity` | — |
| `stop_app` | done | `rustlibs/host/src/gateway/mcp/apps.rs#"stop_app"` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity`; `rustlibs/host/tests/parity_replay/integration_mcp.rs#recorded_integration_mcp_apps` | — |
| `stop_session` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"stop_session" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity`; `rustlibs/host/tests/parity_replay/integration_mcp.rs#recorded_integration_mcp_transport` | — |
| `tasks` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"tasks" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity`; `rustlibs/host/tests/parity_replay/integration_mcp.rs#recorded_integration_mcp_tasks` | — |
| `tell_agent` | done | `rustlibs/host/src/gateway/crew_threads/tell.rs#fn mcp_tell` | `integration/rust_host_crew_relay_test.go#TestRustCrewTellGoParity` | — |
| `tool_search` | done | `rustlibs/host/src/gateway/mcp/code.rs#fn search` | `integration/rust_host_mcp_test.go#TestRustMCPCodeGoParity` | — |
| `update_charter` | done | `rustlibs/host/src/gateway/crew_threads/tools.rs#"update_charter"` | `integration/rust_host_crew_tools_test.go#TestRustCrewToolsGoParity`; `rustlibs/host/tests/parity_replay/crew_tools.rs#fn recorded_crew_tools_update_charter_and_never_build` | — |
| `wait` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"wait" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `wait_cell` | done | `rustlibs/host/src/gateway/mcp/code.rs#fn wait` | `integration/rust_host_mcp_test.go#TestRustMCPCodeGoParity` | — |
| `write_terminal` | done | `rustlibs/host/src/gateway/mcp/tools.rs#"write_terminal" =>` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
<!-- /inventory:tools -->

## Harness files

<!-- inventory:harness -->
| Go item | Rust | Rust ref | Proof | WP |
| --- | --- | --- | --- | --- |
| `agy/acp.go` | done | `rustlibs/host/src/worker/conversation/agent.rs#fn spawn` | `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `integration/rust_host_conversation_test.go#TestRustWorkerSelectedEnvironmentGoParity`; `rustlibs/host/tests/parity_replay/integration_staging.rs#fn recorded_integration_worker_selected_environment_claude` | — |
| `agy/artifacts.go` | done | `rustlibs/harness_agy/src/staging.rs#fn rule`; `rustlibs/host/src/pm/frozen/unix/plugin/named.rs#fn render` | `integration/rust_host_mode_hooks_unix_test.go#testRustFullModeHooksGoParity`; `integration/rust_host_cli_test.go#projected_artifact_contract`; `rustlibs/host/tests/parity_replay/integration_cli.rs#recorded_cli_projected_contract_agy` | WP04 |
| `agy/harness.go` | done | `rustlibs/host/src/launch/agy.rs` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_agy_unowned_overlay` | WP04 |
| `agy/hooks.go` | done | `rustlibs/harness_agy/src/staging.rs#fn hook` | `integration/rust_host_launch_unix_test.go#agy_hooks` | WP04 |
| `agy/limits.go` | done | `rustlibs/harness_agy/src/limits.rs#fn project` | `integration/rust_host_usage_push_test.go#TestRustLimitsGoParity`; `rustlibs/harness_agy/src/limits.rs#limit_window_matches_fixture` | — |
| `agy/login.go` | done | `rustlibs/harness_agy/src/lib.rs`; `rustlibs/host/src/gateway/credentials/harnesses.rs#HarnessKind` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `agy/mcp.go` | done | `rustlibs/host/src/launch/agy.rs#fn stage_mcp` | `integration/rust_host_launch_unix_test.go#agy_direct_mcp` | WP04 |
| `agy/native.go` | done | `rustlibs/harness_agy/src/lib.rs` | `internal/harness/agy/native_test.go#TestNativePlansMatchGo`; `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_agy_unowned_overlay` | WP04 |
| `claude/acp.go` | done | `rustlibs/host/src/worker/conversation/agent.rs#fn spawn`; `rustlibs/host/src/claude_acp.rs`; `rustlibs/host/src/gateway/claude_launch.rs` | `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `integration/rust_host_claude_launch_linux_test.go#TestRustGatewayClaudeLaunch`; `rustlibs/host/tests/host.rs#claude_acp_dispatches_pinned_library_and_verified_adapter`; `integration/rust_host_conversation_test.go#TestRustWorkerSelectedEnvironmentGoParity` | — |
| `claude/guidance.go` | done | `rustlibs/host/src/pm/frozen/unix/plugin/rules.rs#struct Guidance`; `rustlibs/harness_claude/src/staging.rs#fn hook_command` | `integration/rust_host_mode_hooks_unix_test.go#testRustFullModeHooksGoParity` | — |
| `claude/harness.go` | done | `rustlibs/host/src/launch/claude.rs`; `rustlibs/host/src/pm/frozen/unix/preflight/mcp_plan.rs#fn record_claude_settings` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `integration/rust_host_cli_test.go#projected_hooks` | WP04 |
| `claude/hooks.go` | done | `rustlibs/host/src/pm/frozen/unix/hooks.rs` | `integration/rust_host_launch_unix_test.go#claude_hooks` | WP04 |
| `claude/limits.go` | done | `rustlibs/harness_claude/src/limits.rs#fn project` | `integration/rust_host_usage_push_test.go#TestRustLimitsGoParity`; `rustlibs/harness_claude/src/limits.rs#limit_window_matches_fixture` | — |
| `claude/login.go` | done | `rustlibs/harness_claude/src/lib.rs`; `rustlibs/host/src/gateway/credentials/harnesses.rs#claude_shell_env` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `claude/lsp.go` | done | `rustlibs/host/src/pm/frozen/unix/lsp.rs#struct LanguageServers` | `integration/rust_host_mode_hooks_unix_test.go#testRustFullModeHooksGoParity` | WP04 |
| `claude/mcp.go` | done | `rustlibs/host/src/launch/claude.rs#fn project_mcp`; `rustlibs/harness_claude/src/staging.rs#mcp_companions` | `integration/rust_host_launch_unix_test.go#claude_direct_mcp`; `integration/rust_host_launch_unix_test.go#TestRustMCPStagingGoParity`; `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs` | WP04 |
| `claude/native.go` | done | `rustlibs/harness_claude/src/lib.rs#OP_TERMINAL_SESSION`; `rustlibs/host/src/launch/claude.rs#fn terminal_settings` | `integration/rust_host_launch_unix_test.go#claude_worker_state`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_claude_worker_state`; `rustlibs/harness_claude/src/lib.rs#warm_calls_do_not_allocate`; `rustlibs/harness_claude/src/lib.rs#[test]`; `internal/harness/claude/native_test.go` | WP04 |
| `claude/probe.go` | done | `rustlibs/host/src/cli/definition/preflight/probe/claude.rs` | `integration/rust_host_cli_test.go#native_probe`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `integration/rust_host_cli_test.go#claude_native_cases`; `rustlibs/host/tests/parity_replay/integration_cli.rs#fn claude_native_case` | WP03 |
| `claude/settings.go` | done | `rustlibs/harness_claude/src/staging.rs#fn empty_companions`; `rustlibs/harness_claude/src/staging.rs#fn mcp_companions` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `integration/rust_host_mode_hooks_unix_test.go#testRustFullModeHooksProfile` | WP04 |
| `codex/acp.go` | done | `rustlibs/host/src/worker/conversation/agent.rs#fn spawn` | `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `integration/rust_host_conversation_test.go#TestRustWorkerSelectedEnvironmentGoParity` | — |
| `codex/artifacts.go` | done | `rustlibs/host/src/pm/frozen/unix/plugin/named.rs#fn render` | `integration/rust_host_codex_launch_unix_test.go#testRustCodexLaunchGoParity`; `integration/rust_host_cli_test.go#codex_agent_output_collisions`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_codex`; `integration/rust_host_cli_test.go#projected_artifact_contract` | WP04 |
| `codex/auth.go` | done | `rustlibs/host/src/gateway/credentials/harnesses.rs#refresh_codex` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `codex/auth_keyring_other.go` | done | `rustlibs/host/src/gateway/credentials/harnesses.rs#HarnessKind` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `codex/auth_keyring_windows.go` | done | `rustlibs/host/src/gateway/credentials/harnesses.rs#HarnessKind` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `codex/daemon.go` | done | `rustlibs/host/src/worker/conversation/mod.rs#fn can_retire_codex` | `rustlibs/host/src/worker/conversation/daemon.rs#fn retire_only_after_empty_loaded_thread_list` | — |
| `codex/generation.go` | done | `rustlibs/host/src/launch/codex/generation.rs` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity` | WP04 |
| `codex/harness.go` | done | `rustlibs/host/src/launch/codex.rs` | `integration/rust_host_codex_launch_unix_test.go#testCodexTerminalLifecycle` | WP04 |
| `codex/history.go` | done | `rustlibs/host/src/launch/codex.rs#fn prepare_home` | `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity` | — |
| `codex/hooks.go` | done | `rustlibs/harness_codex/src/staging.rs#fn hook` | `integration/rust_host_mode_hooks_unix_test.go#testRustFullModeHooksGoParity` | WP04 |
| `codex/limits.go` | done | `rustlibs/harness_codex/src/limits.rs#fn project` | `integration/rust_host_usage_push_test.go#TestRustLimitsGoParity`; `rustlibs/harness_codex/src/limits.rs#limit_window_matches_fixture` | — |
| `codex/login.go` | done | `rustlibs/harness_codex/src/lib.rs`; `rustlibs/host/src/gateway/credentials/harnesses.rs#HarnessKind` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `codex/mcp.go` | done | `rustlibs/harness_codex/src/staging.rs#fn local_mcp` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_codex_named_mcp` | WP04 |
| `codex/mcp_auth.go` | done | `rustlibs/host/src/gateway/credentials/harnesses.rs#codex_reconcile_mcp_credentials` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `codex/native.go` | done | `rustlibs/harness_codex/src/lib.rs` | `rustlibs/harness_codex/src/lib.rs#[test]`; `internal/harness/codex/native_plan_test.go` | WP04 |
| `codex/probe.go` | done | `rustlibs/host/src/cli/definition/preflight/probe/codex.rs` | `integration/rust_host_cli_test.go#codex_native_probe`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `codex/probe_prompt.go` | done | `rustlibs/host/src/cli/definition/preflight/probe/codex.rs#fn prompt_skills` | `integration/rust_host_cli_test.go#codex_native_probe`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `codex/retry.go` | done | `rustlibs/host/src/worker/conversation/history.rs#fn retry_wait` | `rustlibs/host/src/worker/conversation/history.rs#fn codex_retry_durations`; `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_codex` | — |
| `codex/rollout.go` | done | `rustlibs/host/src/worker/conversation/rollout.rs#fn indexed` | `rustlibs/host/src/worker/conversation/rollout.rs#fn enforce_native_root_and_writer_lock`; `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_codex_recovery` | — |
| `codex/rollout_repair.go` | done | `rustlibs/host/src/worker/conversation/rollout.rs#fn repair_line` | `rustlibs/host/src/worker/conversation/rollout.rs#fn enforce_native_root_and_writer_lock`; `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_codex_recovery` | — |
| `cursor/acp.go` | done | `rustlibs/host/src/worker/conversation/agent.rs#fn spawn` | `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_cursor`; `integration/rust_host_conversation_test.go#TestRustWorkerSelectedEnvironmentGoParity`; `rustlibs/host/tests/parity_replay/integration_staging.rs#fn recorded_integration_worker_selected_environment_claude` | — |
| `cursor/artifacts.go` | done | `rustlibs/host/src/pm/frozen/unix/plugin.rs` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_cursor_hooks` | — |
| `cursor/fake_home.go` | done | `rustlibs/host/src/launch/cursor.rs#fn stage` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_cursor_hooks` | — |
| `cursor/harness.go` | done | `rustlibs/host/src/launch/cursor.rs#fn run` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_cursor` | — |
| `cursor/hooks.go` | done | `rustlibs/host/src/launch/cursor.rs#preToolUse` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_cursor_hooks` | — |
| `cursor/limits.go` | done | `rustlibs/harness_cursor/src/limits.rs#fn project` | `integration/rust_host_usage_push_test.go#TestRustLimitsGoParity`; `rustlibs/host/tests/parity_replay/integration_update.rs#fn recorded_integration_limits`; `rustlibs/harness_cursor/src/limits.rs#limit_window_matches_fixture` | — |
| `cursor/login.go` | done | `rustlibs/harness_cursor/src/lib.rs`; `rustlibs/host/src/gateway/credentials/harnesses.rs#HarnessKind` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/credentials/tests.rs`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `cursor/manifests.go` | done | `rustlibs/harness_cursor/src/lib.rs#OP_STAGE_BUNDLE` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs` | WP04 |
| `cursor/mcp.go` | done | `rustlibs/host/src/launch/cursor.rs#fn stage_mcp`; `rustlibs/harness_cursor/src/staging.rs#fn mcp` | `integration/rust_host_launch_unix_test.go#cursor_direct_mcp`; `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs` | WP04 |
| `cursor/overlay.go` | done | `rustlibs/host/src/launch/cursor.rs#fn install` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_cursor_switch` | — |
| `grok/acp.go` | done | `rustlibs/host/src/worker/conversation/agent.rs#fn spawn` | `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `integration/rust_host_conversation_test.go#TestRustWorkerSelectedEnvironmentGoParity`; `rustlibs/host/tests/parity_replay/integration_staging.rs#fn recorded_integration_worker_selected_environment_claude`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_grok` | — |
| `grok/auth.go` | done | `rustlibs/harness_grok/src/lib.rs`; `rustlibs/host/src/gateway/credentials/harnesses.rs#sync_local_grok_sign_in` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/credentials/tests.rs`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `grok/harness.go` | done | `rustlibs/host/src/launch/grok.rs#fn run` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_grok` | — |
| `grok/history.go` | done | `rustlibs/host/src/launch/grok.rs#fn setup` | `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_grok` | — |
| `grok/home.go` | done | `rustlibs/host/src/launch/grok.rs#fn retire_home` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_grok_disabled_bundle`; `internal/harness/grok/home_test.go#TestGrokHomeRetirementSharesStagingLeaseAndPreservesUnmirroredCredentials`; `rustlibs/host/src/pm/frozen/unix/generation.rs#reclaimer_keeps_current_recorded_and_leased_generations` | — |
| `grok/limits.go` | done | `rustlibs/harness_grok/src/limits.rs#fn project` | `integration/rust_host_usage_push_test.go#TestRustLimitsGoParity`; `rustlibs/host/tests/parity_replay/integration_update.rs#fn recorded_integration_limits`; `rustlibs/harness_grok/src/limits.rs#limit_window_matches_fixture` | — |
| `grok/login.go` | done | `rustlibs/harness_grok/src/lib.rs`; `rustlibs/host/src/gateway/credentials/harnesses.rs#HarnessKind` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/credentials/tests.rs`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `grok/lsp.go` | done | `rustlibs/host/src/launch/grok.rs#lsp_tools` | `integration/rust_host_mode_hooks_unix_test.go#testRustFullModeHooksGoParity` | WP04 |
| `grok/mcp.go` | done | `rustlibs/harness_grok/src/staging.rs#fn mcp` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_grok_mcp` | — |
| `grok/refresh.go` | done | `rustlibs/host/src/gateway/credentials/harnesses.rs#refresh_grok` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `omp/acp.go` | done | `rustlibs/host/src/worker/conversation/agent.rs#fn spawn` | `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `integration/rust_host_conversation_test.go#TestRustWorkerSelectedEnvironmentGoParity` | — |
| `omp/artifacts.go` | done | `rustlibs/host/src/pm/frozen/unix/plugin/named.rs#fn render` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_omp_hooks`; `integration/rust_host_cli_test.go#projected_artifact_contract` | — |
| `omp/borrow.go` | done | `rustlibs/harness_omp/src/lib.rs`; `rustlibs/host/src/gateway/credentials/harnesses.rs#borrow_omp` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `omp/config.go` | done | `rustlibs/host/src/launch/omp.rs` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_omp_config_change`; `internal/harness/omp/config_test.go#TestConfigInputsHonorProfileAndExcludeCredentials` | — |
| `omp/harness.go` | done | `rustlibs/host/src/launch/omp.rs` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_omp` | — |
| `omp/hooks.go` | done | `rustlibs/harness_omp/src/staging.rs#fn hook` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_omp_hooks`; `integration/rust_host_launch_unix_test.go#omp_hooks` | — |
| `omp/limits.go` | done | `rustlibs/harness_omp/src/limits.rs#fn project` | `integration/rust_host_usage_push_test.go#TestRustLimitsGoParity`; `rustlibs/harness_omp/src/limits.rs#limit_window_matches_fixture` | — |
| `omp/login.go` | done | `rustlibs/harness_omp/src/lib.rs`; `rustlibs/host/src/gateway/credentials/harnesses.rs#HarnessKind` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `omp/lsp.go` | done | `rustlibs/host/src/pm/frozen/unix/lsp.rs#struct LanguageServers` | `integration/rust_host_mode_hooks_unix_test.go#testRustFullModeHooksGoParity` | WP04 |
| `omp/mcp.go` | done | `rustlibs/harness_omp/src/staging.rs#fn mcp` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_omp_mcp` | — |
| `omp/network_settings.go` | done | `rustlibs/host/src/gateway/projects/omp.rs#pub(in crate::gateway) fn settings` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity` | — |
| `omp/settings.go` | done | `rustlibs/host/src/gateway/projects/omp.rs#fn native_settings` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity` | — |
| `opencode/acp.go` | done | `rustlibs/host/src/worker/conversation/agent.rs#fn spawn` | `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `integration/rust_host_conversation_test.go#TestRustWorkerSelectedEnvironmentGoParity` | — |
| `opencode/artifacts.go` | done | `rustlibs/host/src/pm/frozen/unix/plugin/named.rs#fn render` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_opencode_hooks`; `integration/rust_host_cli_test.go#projected_artifact_contract` | — |
| `opencode/harness.go` | done | `rustlibs/host/src/launch/opencode.rs#fn run` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_opencode` | — |
| `opencode/hooks.go` | done | `rustlibs/harness_opencode/src/staging.rs#fn hook` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_opencode_hooks`; `integration/rust_host_launch_unix_test.go#opencode_hooks` | — |
| `opencode/limits.go` | done | `rustlibs/harness_opencode/src/limits.rs#fn project` | `integration/rust_host_usage_push_test.go#TestRustLimitsGoParity`; `rustlibs/harness_opencode/src/limits.rs#limit_window_matches_fixture` | — |
| `opencode/login.go` | done | `rustlibs/harness_opencode/src/lib.rs`; `rustlibs/host/src/gateway/credentials/harnesses.rs#borrow_opencode` | `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/src/gateway/credentials/tests.rs` | WP11 |
| `opencode/lsp.go` | done | `rustlibs/host/src/launch/opencode.rs#fn write_lsp` | `integration/rust_host_mode_hooks_unix_test.go#testRustFullModeHooksGoParity` | WP04 |
| `opencode/mcp.go` | done | `rustlibs/harness_opencode/src/staging.rs#fn mcp` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_opencode_mcp`; `rustlibs/host/tests/parity_replay/integration_launch.rs` | — |
| `opencode/native_config.go` | done | `rustlibs/host/src/launch/opencode.rs#fn configure` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_opencode`; `integration/rust_host_mode_hooks_unix_test.go#native_opencode`; `rustlibs/host/tests/parity_replay/integration_launch.rs` | — |
| `opencode/pack_content.go` | done | `rustlibs/host/src/launch/opencode.rs#fn setup` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_opencode`; `rustlibs/host/tests/parity_replay/integration_launch.rs` | — |
| `opencode/probe.go` | done | `rustlibs/host/src/cli/definition/preflight/probe/opencode.rs` | `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/src/cli/definition/preflight/probe/opencode.rs#fn recorded_launch_opencode_probe`; `integration/rust_host_cli_test.go#opencode_native_inputs`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | — |
| `registry/registry.go` | done | `rustlibs/host/src/launch/registry.rs`; `rustlibs/host/src/gateway/credentials/harnesses.rs#impl HarnessKind` | `integration/rust_host_mode_hooks_unix_test.go#testRustFullModeHooksGoParity`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `integration/rust_host_conversation_test.go#TestRustWorkerSelectedEnvironmentGoParity` | WP04 |
<!-- /inventory:harness -->

## Go packages

<!-- inventory:packages -->
| Go item | Rust | Rust ref | Proof | WP |
| --- | --- | --- | --- | --- |
| `cmd/agentpack` | drop | `scripts/rust-release.py` | `scripts/qualify-rust-host.py#qualify_candidate` | WP15 |
| `internal/acp` | done | `rustlibs/host/src/worker/conversation/reduce.rs`; `rustlibs/host/src/worker/conversation/agent.rs` | `rustlibs/host/src/worker/conversation/reduce.rs#fn go_reducer_fixtures`; `integration/rust_host_conversation_test.go#TestRustWorkerConversationGoParity`; `integration/rust_host_conversation_test.go#TestRustGatewayClaudeLaunchHarnessesGoParity`; `rustlibs/host/tests/parity_replay/integration_harness_controls.rs#recorded_integration_harness_controls_agy` | — |
| `internal/acp/acptest` | drop | — | — | WP06 |
| `internal/artifacts` | done | `rustlibs/host/src/pm/frozen/unix/plugin.rs#fn project_artifacts`; `rustlibs/host/src/launch/staging/rule.rs#fn split_frontmatter`; `rustlibs/host/src/gateway/projects/artifacts/inventory.rs#fn references` | `integration/rust_host_cli_test.go#projected_artifact_contract`; `integration/rust_host_cli_test.go#full_frozen_staging`; `rustlibs/host/tests/parity_replay/integration_cli.rs#fn projected_contract`; `rustlibs/host/tests/parity_replay/integration_cli_frozen.rs#recorded_cli_frozen_sync_inventory`; `integration/rust_host_projects_test.go#TestRustLibraryGoParity` | WP04 |
| `internal/cache` | done | `rustlibs/host/src/cli/definition/package.rs` | `integration/rust_host_cli_test.go#cache_integrity`; `integration/rust_host_cli_test.go#full_frozen_staging`; `integration/rust_host_cli_test.go#TestRustCLIGoParity` | WP03 |
| `internal/cache/indexdb` | done | `rustlibs/host/src/cli/definition/github.rs#fn index` | `integration/rust_host_marketplace_test.go#named_plugin_and_shared_refs` | WP03 |
| `internal/cli` | done | `rustlibs/host/src/cli/mod.rs#fn dispatch` | `integration/rust_host_cli_test.go#front_end`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `internal/crew` | done | `rustlibs/host/src/gateway/crew_threads/tell.rs#fn prompt_mentions`; `rustlibs/host/src/gateway/crew_threads/prompt.rs#fn build` | `integration/rust_host_crew_relay_test.go#TestRustCrewTellGoParity`; `integration/rust_host_crew_turn_test.go#TestRustCrewTurnGoParity` | — |
| `internal/eject` | done | `rustlibs/host/src/cli/definition/eject.rs#fn run` | `integration/rust_host_cli_test.go#full_frozen_staging`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `internal/environment` | done | `rustlibs/host/src/cli/definition/environment.rs` | `integration/rust_host_projects_test.go#TestRustEnvironmentBindingGoParity`; `integration/rust_host_cli_test.go#external_environments`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `internal/environment/definitions` | done | `rustlibs/host/src/cli/definition/environment/bundle.rs` | `integration/rust_host_cli_test.go#external_environments`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `internal/gateway` | done | `rustlibs/host/src/gateway/mod.rs` | `integration/rust_host_gateway_test.go#TestRustGatewayHeadersGoParity`; `integration/rust_host_agent_defaults_test.go#TestRustAgentDefaultsGoParity`; `integration/rust_host_lifecycle_test.go#TestRustGatewayLifecycleGoParity`; `rustlibs/host/tests/parity_replay/integration_service.rs#fn recorded_integration_gateway_lifecycle_identity` | — |
| `internal/gateway/crew` | done | `rustlibs/host/src/gateway/crew_threads.rs` | `integration/rust_host_crew_threads_test.go#TestRustCrewThreadsGoParity`; `integration/rust_host_crew_writes_test.go#TestRustCrewThreadWritesGoParity`; `integration/rust_host_crew_tools_test.go#TestRustCrewToolsGoParity`; `integration/rust_host_crew_wakes_test.go#TestRustCrewWakeScheduleGoParity`; `internal/gateway/rust_crew_build_test.go#TestRustCrewBuildMeshGoParity`; `rustlibs/host/tests/parity_replay/crew_tools.rs#fn recorded_crew_tools_handoff` | — |
| `internal/gateway/mcp` | done | `rustlibs/host/src/gateway/mcp/mod.rs` | `integration/rust_host_mcp_test.go#TestRustMCPGoParity` | — |
| `internal/gateway/mesh` | done | `rustlibs/host/src/gateway/mesh/` | `internal/gateway/rust_mesh_test.go#TestRustMeshGoParity`; `rustlibs/host/tests/parity_replay/gateway_mesh_cases.rs#fn recorded_gateway_mesh` | — |
| `internal/gateway/projectartifacts` | done | `rustlibs/host/src/gateway/projects/artifacts/moves.rs`; `rustlibs/host/src/gateway/projects/library/merge.rs`; `rustlibs/host/src/gateway/projects/apps.rs` | `integration/rust_host_projects_test.go#TestRustProjectsGoParity`; `integration/rust_host_projects_test.go#TestRustLibraryGoParity`; `internal/gateway/rust_library_parity_test.go#TestRustLibrarySavedPackageGoParity`; `rustlibs/host/tests/parity_replay/integration_projects.rs#recorded_integration_project_app_configuration` | WP12 |
| `internal/github` | done | `rustlibs/host/src/cli/definition/github.rs` | `integration/rust_host_marketplace_test.go#git_archive_fallback`; `integration/rust_host_marketplace_test.go#archive_retries`; `integration/rust_host_marketplace_test.go#archive_authentication` | WP03 |
| `internal/harness` | done | `rustlibs/host/src/launch/registry.rs`; `rustlibs/host/src/launch/mod.rs` | `integration/rust_host_cli_test.go#harness_registry`; `rustlibs/host/tests/parity_replay/integration_cli.rs#recorded_cli_harness_registry`; `integration/rust_host_mode_hooks_unix_test.go#testRustFullModeHooksGoParity`; `integration/rust_host_conversation_test.go#TestRustWorkerSelectedEnvironmentGoParity`; `rustlibs/host/tests/parity_replay/integration_staging.rs#recorded_integration_worker_selected_environment_cursor` | — |
| `internal/harness/agy` | done | `rustlibs/harness_agy/src/lib.rs` | `internal/harness/agy/native_test.go#TestNativePlansMatchGo`; `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_agy_unowned_overlay` | WP04 |
| `internal/harness/claude` | done | `rustlibs/harness_claude/src/lib.rs`; `rustlibs/host/src/launch/claude.rs` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `integration/rust_host_launch_unix_test.go#TestRustMCPStagingGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_claude`; `rustlibs/harness_claude/src/lib.rs#warm_calls_do_not_allocate` | — |
| `internal/harness/codex` | done | `rustlibs/harness_codex/src/lib.rs` | `rustlibs/harness_codex/src/lib.rs#[test]` | WP04 |
| `internal/harness/cursor` | done | `rustlibs/harness_cursor/src/lib.rs` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_cursor`; `rustlibs/harness_cursor/src/lib.rs#[test]` | — |
| `internal/harness/grok` | done | `rustlibs/harness_grok/src/lib.rs` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_grok`; `rustlibs/harness_grok/src/lib.rs#[test]` | — |
| `internal/harness/omp` | done | `rustlibs/harness_omp/src/lib.rs` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_omp`; `rustlibs/harness_omp/src/lib.rs#[test]` | — |
| `internal/harness/opencode` | done | `rustlibs/harness_opencode/src/lib.rs` | `integration/rust_host_launch_unix_test.go#TestRustLaunchGoParity`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_opencode`; `rustlibs/harness_opencode/src/lib.rs#[test]` | — |
| `internal/harness/registry` | done | `rustlibs/host/src/launch/registry.rs`; `rustlibs/host/src/gateway/credentials/harnesses.rs#impl HarnessKind` | `integration/rust_host_mode_hooks_unix_test.go#testRustFullModeHooksGoParity`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `integration/rust_host_conversation_test.go#TestRustWorkerSelectedEnvironmentGoParity` | WP04 |
| `internal/hooks` | done | `rustlibs/host/src/launch/hook.rs`; `rustlibs/host/src/pm/frozen/unix/hooks.rs#fn add_origin` | `integration/rust_host_hook_test.go#TestRustHookExecGoParity`; `integration/rust_host_launch_unix_test.go#claude_hooks`; `integration/rust_host_cli_test.go#projected_hooks`; `integration/rust_host_mcp_test.go#TestRustMCPWorkerExecGoParity`; `rustlibs/host/tests/parity_replay/worker.rs#recorded_hook_exec`; `rustlibs/host/tests/parity_replay/integration_launch.rs#recorded_integration_launch_claude_hooks_execute`; `rustlibs/host/tests/parity_replay/integration_mcp_worker.rs#recorded_integration_mcp_worker_exec` | WP04 |
| `internal/lockfile` | done | `rustlibs/host/src/cli/definition/lock.rs` | `integration/rust_host_cli_test.go#lockfile_compatibility`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `internal/manifest` | done | `rustlibs/host/src/cli/definition/document.rs` | `integration/rust_host_cli_test.go#manifest_compatibility`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `internal/mcp` | done | `rustlibs/host/src/cli/definition/mcp.rs` | `integration/rust_host_cli_test.go#mcp_file_warnings`; `integration/rust_host_cli_test.go#_mcp_mode_gate`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `internal/mode` | done | `rustlibs/host/src/cli/definition/mode.rs` | `integration/rust_host_cli_test.go#package-path-enable`; `integration/rust_host_cli_test.go#_mcp_mode_gate`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_cli.rs` | WP03 |
| `internal/native` | done | `rustlibs/host/src/libraries.rs`; `rustlibs/host/src/libraries/upgrade.rs`; `rustlibs/host/src/gateway/credentials/secrets.rs#SecretsCodec` | `rustlibs/host/tests/host.rs#verified_product_and_local_layouts`; `integration/rust_host_lib_test.go#TestRustLibraryUpgradeGoParity`; `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
| `internal/network` | done | `rustlibs/host/src/worker/` | `integration/rust_host_worker_terminal_test.go#TestRustWorkerTerminalGoParity` | — |
| `internal/obs` | done | `rustlibs/host/src/obs/mod.rs#struct Event` | `integration/rust_host_logs_test.go#TestRustLogsGoParity` | — |
| `internal/paths` | done | `rustlibs/host/src/cli/definition.rs#fn selected_workspace` | `integration/rust_host_cli_test.go#split_roots` | WP03 |
| `internal/proxy` | done | `rustlibs/host/src/launch/claude/proxy.rs` | `integration/rust_host_claude_proxy_test.go#TestRustClaudeProxyGoParity` | WP04 |
| `internal/registry` | done | `rustlibs/host/src/gateway/projects/library.rs` | `integration/rust_host_projects_test.go#TestRustLibraryGoParity`; `internal/gateway/rust_library_parity_test.go#TestRustLibrarySavedPackageGoParity` | — |
| `internal/resolve` | done | `rustlibs/host/src/cli/definition/package.rs#fn resolve` | `integration/rust_host_marketplace_test.go#resolve_graph`; `integration/rust_host_cli_test.go#TestRustCLIGoParity` | WP03 |
| `internal/session` | done | `rustlibs/host/src/gateway/saved_sessions.rs` | `integration/rust_host_agent_defaults_test.go#TestRustAgentDefaultsGoParity`; `integration/rust_host_sessions_test.go#TestRustSessionLifecycleGoParity`; `integration/rust_host_start_test.go#TestRustSessionStartGoParity` | — |
| `internal/sqlite` | drop | `rustlibs/host/src/state.rs` | `integration/rust_host_state_test.go#TestRustStateSelfcheckGoParity` | WP15 |
| `internal/staging` | done | `rustlibs/pm/src/staging.rs`; `rustlibs/host/src/pm/frozen/unix.rs`; `rustlibs/host/src/pm/frozen/unix/leftovers.rs#fn sweep_parent` | `integration/rust_host_frozen_sync_unix_test.go#TestRustFrozenSyncGoParity`; `integration/rust_stage_inventory_unix_test.go#TestRustStageInventoryGoParity`; `integration/rust_host_frozen_sync_unix_test.go#TestRustStagingOrphansGoParity`; `rustlibs/host/tests/parity_replay/integration_frozen_sync.rs#recorded_integration_staging_orphans` | WP04 |
| `internal/state` | done | `rustlibs/host/src/gateway/replication/migrations.rs#fn upgrade`; `rustlibs/host/src/gateway/replication/apply.rs`; `rustlibs/host/src/state.rs`; `rustlibs/host/src/state/bootstrap.rs` | `integration/rust_host_replication_test.go#TestRustStateUpgradeGoParity`; `integration/rust_host_bootstrap_test.go#TestRustFreshBootstrapGoParity`; `integration/rust_host_state_test.go#TestRustStateInspectionGoParity` | WP10 |
| `internal/state/statetest` | drop | `rustlibs/host/tests/parity_replay.rs` | `integration/rust_host_state_test.go#TestRustStateCutoverStatusGoParity` | WP15 |
| `internal/sync` | done | `rustlibs/host/src/cli/definition/package.rs#fn sync`; `rustlibs/host/src/pm/frozen/unix/sync.rs#fn synchronize` | `integration/rust_host_frozen_sync_unix_test.go#TestRustFrozenSyncGoParity`; `integration/rust_host_cli_test.go#TestRustCLIGoParity`; `rustlibs/host/tests/parity_replay/integration_frozen_sync.rs`; `rustlibs/host/tests/parity_replay/integration_cli.rs#recorded_integration_cli_definition_bytes`; `rustlibs/host/tests/parity_replay/integration_cli_frozen.rs#recorded_cli_frozen_verify_refresh`; `rustlibs/host/tests/parity_replay/integration_windows_launch.rs#recorded_integration_windows_frozen_sync` | WP04 |
| `internal/vaultfence` | done | `rustlibs/host/src/gateway/credentials/vault_fence.rs#Authority` | `rustlibs/host/src/gateway/credentials/tests.rs`; `integration/rust_host_credentials_test.go#TestRustCredentialsGoParity`; `rustlibs/host/tests/parity_replay/integration_credentials.rs` | WP11 |
<!-- /inventory:packages -->
