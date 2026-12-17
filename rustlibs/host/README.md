# ap-host

From `rustlibs/`, build the dynamic libraries and run the probe against their output directory on Linux, macOS, or Windows.

```sh
cargo build -p ap_pm -p ap_db -p ap_secrets -p ap_harness_agy -p ap_codemode
cargo run -q -p ap-host -- target/debug
```

```text
libap_pm abi_major=1
libap_db abi_major=1
libap_secrets abi_major=1
libap_harness_agy abi_major=1
libap_codemode abi_major=1
```

A failed probe prints `abi_major=-` and the error. The probe checks all five libraries before exiting with a nonzero status if any check failed.

## Qualify an unsigned Rust archive

Run the following from a clean checkout on the target machine. Supply a staged
product payload with the pinned PM and UI and the downloaded DB release
directory containing its manifest and target library. Linux uses cargo-zigbuild
with the glibc 2.17 target.

    python3 scripts/qualify-rust-host.py .release-assets/payload DB_RELEASE_DIR OUTPUT_DIR

The script packages the Cargo-built host as `ap` or `ap.exe`. It extracts the
archive, compares the executable bytes and revision, checks PM verification,
runs a state exchange with a scratch DB pin, and serves the pinned UI through
the standalone listener. With a DB pin supporting bootstrap op 39, add
`--require-bootstrap` to serve the UI through a fresh managed gateway and
reopen its state read-only after shutdown. Signing requires a separate check.

## Install and verify native libraries

Run `ap-host lib upgrade LIBRARY VERSION` to install a pinned native-library
release for subsequent processes. It accepts the same PM, DB, secrets, and
harness names as `ap lib upgrade`. It downloads the manifest and target binary
over HTTPS, checks the requested version, SHA-256, ABI, and required exports,
then publishes the immutable content-addressed directory and atomically updates
`libs.lock` under the same guard used by Go. Existing processes retain their
loaded libraries. The Go launcher remains the shipping entrypoint.

Run `ap-host verify-installed [release-root]` to check every target pin in
`release-manifest.json`. With no root argument, the host checks next to its
resolved executable and in the parent directory. Libraries use the Go release
layout `agentpack-libs/<name>/<version>/<library>`. The host checks a regular
file's SHA-256 before opening it, then checks the ABI record and required
symbols. Missing or invalid manifests fail verification. Entries for other
versions and unlisted libraries do not enter the loader.

Run `ap-host verify-upgrade <agentpack-home>` to check the active `libs.lock`
entries against `agentpack-libs/<name>/<version>/<sha256>/<library>`. It reads
legacy PM pins and the per-library `pins` map. This command checks the lock
independently of the product manifest. Verification does not activate or
rewrite pins. Keep the installation directories immutable while loading.

JSON, hashing, HTTPS, semver, and scratch-file dependencies for this command
are scoped to the host. The leaf library rules continue to apply independently.
The differential test uses a local TLS proxy and built PM and DB libraries to
exercise both clients, including redirects and concurrent activation. Set
`AGENTPACK_RUST_AGY` to include the harness-release tag and ABI case. A fresh
Linux x64 offline debug build of `ap-host` took 10.15 s with this feature.
The Rust transport uses system TLS roots and Go's `HTTPS_PROXY` and `NO_PROXY`
selection rules on each redirect. The 45-second per-asset deadline includes
redirects and the response body. The 64 KiB manifest and 32 MiB library caps
apply to the decoded bytes. Release requests require HTTPS and reject redirect
URLs containing user information.

## Serve a standalone UI build locally

From the repository root, build `ui/dist` with `bun run build` in `ui/` and run:

```sh
cd rustlibs
AGENTPACK_UI=../ui/dist cargo run -q -p ap-host -- serve-ui
```

Open the printed loopback URL. To choose the port, pass an explicit loopback
address such as `serve-ui 127.0.0.1:8080`. Without an override, the host selects
`ui/<digest>/` via `ui.current` next to the executable or in its parent. Without a
pointer, it uses an unambiguous single build. An invalid override or an absent
build shows the placeholder. Restart the preview to pick up a newly activated
build. Use immutable bundle directories while the preview is running.

The preview serves GET and HEAD, SPA routes, compressed siblings, cache headers,
and the selected build's `/api/config`. `tiny_http` is a host-only dependency.
This listener is for local static verification. Gateway RPC, session and worker
lifecycle, ACP, authentication, mesh and replication, package mutation, hooks,
diagnostics, and library-operation orchestration still use the Go host. Byte ranges and conditional
requests use the same representation rules as the Go static handler. The broader
gateway HTTP middleware is outside this preview. The
five-target product build and release smokes still use the Go shipping entrypoint.

Linux amd64, Rust 1.99.1, clean offline debug build in a fresh target directory:
0.58 s for the original probe, 2.26 s with pin verification, and 2.60 s with
the static server. Warm `cargo check -p ap-host` was 0.02 s. On the staged
Vite bundle, 50 sequential loopback `/api/config` requests took 7.3 ms total
in one smoke run.

## Verify package integrity locally

Use an installed release manifest pin or an activated PM pin in the Agentpack
home. These commands do not fetch dependencies or modify the package or cache.

```sh
ap-host pm digest /path/to/expanded-package
ap-host pm verify /path/to/expanded-package sha256-tree-v2:<64-lowercase-hex-digits>
```

Both commands print the digest on success. A mismatch fails and reports the
expected and observed digests. An active PM pin takes precedence; a corrupt pin
fails closed. The Go product can fall back to its own implementation.

To qualify the candidate against the Go asset handler, tree digest, and cache
verification, run from the repository root on Linux after building the host and
PM library:

```sh
AGENTPACK_RUST_HOST="$PWD/rustlibs/target/debug/ap-host" \
AGENTPACK_RUST_PM="$PWD/rustlibs/target/debug/libap_pm.so" \
  go test ./integration -run '^TestRust.*GoParity$'
```

## Prepare a frozen package overlay

On Linux, run `ap-host pm frozen-sync PROJECT DESTINATION` with the candidate PM
pinned. Pass the directory that holds `pack.lock` and an output path whose parent
already exists. The command checks all lock pins and verifies cached package
trees before creating scratch. It restores a missing local package into scratch,
verifies its digest, and publishes the selected bare skills and Claude plugin
contents with an atomic rename that refuses an existing destination.
The JSON receipt includes the raw lock digest, the overlay digest, and counts of
staged skills, staged plugins, and privately restored packages. The lock and shared cache are
read-only throughout.

The profile covers canonical TOML, regular files, simple `name` and `description`
skill, command, and agent frontmatter, and a default mode with no selectors.
Plugins with metadata-only vendor manifests contribute canonical `skills/`,
`commands/`, and `agents/` with verbatim support files. A command or agent with
only a description takes its name from its filename. Nested agents follow the
Claude projection in Go, including which file owns a shared basename and which
copies retain their nested paths. Plugins also contribute verbatim contents from
`core/`, `examples/`, `matchers/`, and `utils/`. The lock's disabled and shadowed
package decisions apply. Each output skill directory and first-level command or
agent file or subtree has a single package owner.

Canonical `rules/` files remain verbatim and also become Claude skills. The Rust
profile accepts plain descriptions and names, boolean scope fields, and one
unquoted glob. Converted skills use Go's collision suffixes within a package.

Exit 2 tells a caller to use Go for older libraries, overlapping output ownership,
or inputs outside the profile, including linked trees, remote misses, local Git
ignore rules, declared or harness-prefixed plugin components, hooks,
rich rule frontmatter, MCP, LSP, and workspace `.agents`. Exit 1 is a refusal or operational error.
Go still owns the product commands and publication of active harness generations.

The parity command above includes the frozen skill and plugin fixtures. Set
`AGENTPACK_RUST_PM_LEGACY` to the official Linux PM 0.1.2 library to exercise the
older capability exit in the same fixture.

Run `ap-host pm frozen-sync --claude-bundle PROJECT DESTINATION` to add the
canonical Claude plugin manifest and finalized settings overlay to the package
output. The empty-MCP profile emits an empty server allowlist and honors
`AGENTPACK_KEEP_ATTRIBUTION`. The receipt adds `bundleDigest` over the package
overlay and its companion files. `stageDigest` still covers the package overlay
alone. The renamed output is caller-owned and outside active publication.

## Check an unpublished frozen generation

On Linux, `ap-host pm frozen-sync --check-generation PROJECT` uses an existing
Go staging layout for the default mode. It takes the Go definition and publisher
locks, reserves a generation and shared lease under the pointer guard, then
builds the verified Claude package overlay and companion files in that generation.
It writes and verifies a canonical staging inventory. The JSON receipt includes
the checked generation name and both digests. The check discards its generation
and lease before returning.

A busy Go lock refuses the check. A pending definition journal needs Go
recovery. The check leaves the active pointer, durable sync records, project lock
and package cache intact. It covers the same package inputs as offline frozen
sync. Production publication still needs the complete harness and workspace
outputs and their durable records.

## Record or verify a Claude staging generation

On Linux, `ap pm stage-materialization PROJECT WORKSPACE GENERATION` writes
`materialized-default-claude.json` inside a caller-owned inactive generation.
Pass the generation's `default-g-…` name. The command holds the Go definition and
publisher locks, borrows the active generation, and takes the inactive generation's
exclusive lease. It requires verified warm package pins, a current Go Claude
materialization for the same workspace, valid canonical Claude inventories,
and equal bundle content including the manifest and empty-MCP settings. The
profile accepts owned regular staging files from the supported layout.

The private record uses Go's canonical JSON and binds the inactive path and
workspace. The writer flushes the file and directory and refuses to replace an
existing record. The command writes only inside the inactive generation.

Run `ap pm stage-launch-state PROJECT WORKSPACE GENERATION GO_EXECUTABLE` after
preparing the private materialization. It rechecks the leases, warm pins, bundle
and materialization, then writes the canonical Claude launch state inside the
inactive generation. Pass the Go Agentpack executable that will read the record.
Its path, size and modification time are part of the digest, along with cache
metadata; updating the executable or cache invalidates the record.

The launch-state writer requires procfs and filesystem support for anonymous
temporary files. It flushes and links the record without replacement, then
flushes the generation directory. An interrupted write before linking leaves no
partial file. A retry accepts identical bytes after reverifying the inputs.

On Linux, `ap pm publish-claude PROJECT WORKSPACE GENERATION GO_EXECUTABLE` uses
both private records to publish a verified default-mode Claude-only generation.
Use matching Go and Rust builds with publication recovery support for this
project. The writer holds the definition lock, publisher and pointer guard, the
old generation's shared lease and the candidate's exclusive lease. It flushes
the candidate and persists the previous and next record bytes in
`staging-default.publish` under project state before replacing either live
record. The durable `default.current` rename commits the publication. Other
harness records and leases stay in force.

A pending publication blocks read-only Go preflight while running sessions
retain their leased tree. A Go sync or launch, a Rust staging command, or the
Rust Claude launch reader can recover under the definition lock. Recovery uses
the journal's staging root even after an override changes. It restores the
previous records while the pointer still selects the old generation, and
completes the new records once the pointer selects the candidate. A pending
Library or artifact definition journal takes precedence.

The `TestRustClaudePublicationRecovery` variants exercise Go and Rust recovery at
the Linux SIGKILL checkpoints. `publication_recovers_after_each_power_cut` drops pending
file or directory writes at each publication step. Set
`AGENTPACK_RUST_PM_PUBLICATION_TEST` to the host unit
test executable from `cargo test -p ap-host --bin ap-host --no-run` to enable
the checkpoint cases, along with `AGENTPACK_RUST_HOST` and `AGENTPACK_RUST_PM`.

On Linux, `ap-host pm stage-inventory write GENERATION` creates the canonical
Go `.staged.json` for a caller-owned, unpublished Claude-only generation. The
writer stages the record beside its destination and publishes it atomically
with no replacement. `ap-host pm stage-inventory verify GENERATION` checks the
record under the caller's existing generation lease. It hashes regular files,
compares executable bits and link target text, and reports added, missing, and
modified paths using Go's full drift diagnostics. History and credentials are
outside the inventory scope.

Exit 2 covers unsupported records or inputs, including project-linked entries
and non-Claude inventories. The writer also delegates hard-link provenance to
Go. Exit 1 covers drift and operational failures. The generation publisher
continues to own the lease, harness and workspace records, and active pointer.

Run `go test ./integration -run '^TestRustStageInventoryGoParity$'` with
`AGENTPACK_RUST_HOST` set to the Linux host binary to compare both implementations.

## Inspect local state

Run `ap-host state inspect [agentpack-home]` to print one JSON snapshot with the
SQLite schema version, site ID, local ingestion version, and ordered origin
positions. Site and origin IDs are lowercase hexadecimal. Without an explicit
path the host uses the usual Agentpack home selection.

This command requires an existing regular `state.db` and an active DB pin in
`libs.lock`. It fails if the pin, SHA-256, ABI, or required DB capabilities do
not match. It accepts schema 75. SQLite opens the file read-only and the host
runs no migrations. SQLite can use WAL and shared-memory sidecars for a live
snapshot. The Windows SQLite interface requires a Unicode path.

Build `ap_db` alongside the host and set `AGENTPACK_RUST_DB` to the full path of
the target dynamic library to include the state comparison in the integration
command above.

## Check for legacy state

Run `ap-host state-cutover-status` to read the same cutover marker as the hidden
Go command. A committed table named `crsql_site_id` prints `legacy`. An absent
database or a database without that table prints `current`. The command
recognizes the marker independently of the schema version. An existing database
requires a verified `libap_db` with read-only open support. Errors produce no
status and exit with code 2.

The native PM lock-check ABI validates the writer's canonical format and
returns only pass or fail. Go's `list` also accepts the full lockfile TOML
syntax, reads the manifest for selectors, and resolves implicit and external
pack locations. Rust's staging ABI can snapshot a selected generation, while
`sync --verify-only` also needs Go's dependency, cache, mode, harness, and
staging orchestration. The Go commands remain the entrypoints for those flows.

## Smoke-test pinned SQLite state

Run `ap-host state-selfcheck` with a verified DB pin. It opens two temporary
SQLite databases, checks WAL on a separate reader, captures one mesh setting
in the source origin log, and applies the page to the peer. It reopens the peer
to check the replicated value and persisted origin position, removes the scratch
databases, and prints `ok`. The fixture uses the replication schema and a
single insert policy. Production migration and replication policy stay in Go.

The Linux x64 release smoke builds the Rust candidate and DB library from
source and runs `TestRustStateSelfcheckGoParity` alongside the shipped Go
binary’s existing smoke.

## Start the loopback browser host

Run `ap-host serve-browser [loopback-address]` with a verified DB pin. The
original `serve-agent-defaults` command starts the same listener. After opening
current state, the host serves the installed UI and `GET /api/config` on the
same origin as browser authentication. `GET /healthz` checks the listener.

`ap-host state init` opens and validates current state without starting HTTP.
On an empty home both entrypoints require the fresh-bootstrap capability
(DB operation 39, capability bit 12). Pins without this capability open current
state and refuse fresh initialization before creating the home. The bootstrap
operation owns the schema, site identity, capture triggers and Crew FTS
indexes. Existing older schemas still require the Go migration path. On Windows
the host protects the state and gateway directories with current-user-only
DACLs and verifies ownership and permissions before opening the database.

- `GET /api/status` reports local account and cookie status.
- `POST /api/claim` creates the first owner on a direct same-origin loopback
  request and issues a browser cookie. It refuses to claim a gateway with
  accounts or a pending mesh join. A legacy password record requires the
  current password and is retained as the owner's password hash.
- `POST /api/login` verifies existing passwords, applies the login limiter,
  and issues a local browser cookie with a randomly generated, hashed token.
- `POST /api/logout` revokes the current session.
- `POST /api/logout-all` revokes the account's sessions and records the new
  account session epoch for replication.
- `GET`, `HEAD`, and `PUT /api/agents/defaults` use those same browser sessions.
  A same-origin owner can change defaults in one transaction.

The listener requires the exact bound Host and same-origin writes. It refreshes
eligible cookie sessions and enforces expiry, account disablement, and epoch
revocation on authenticated requests. The Go gateway owns live mesh join
progress, auth event streaming, public TLS, CLI bearer authentication, and
peer forwarding.

## Run a managed loopback gateway

Run the installed `ap` executable on a terminal to start the gateway, print its
loopback URL, and open the web UI. Without a terminal, bare `ap` prints usage.
`ap gateway start` starts the gateway without opening a browser. It uses Linux
systemd when the user manager shares its network namespace, macOS launchd when
a GUI session is available, and Windows Task Scheduler when it is running.
The detached path launches the same executable
with an ephemeral loopback port and writes to `$AGENTPACK_HOME/network/gateway.log`.
Package builds can set `AGENTPACK_VERSION` for
`ap --version` and the gateway identity response.

`ap-host gateway serve [--listen ADDRESS]` defaults to `127.0.0.1:7420` and
requires the IPv4 loopback host used by Go's local gateway clients. It holds the
home's gateway lock, publishes a private node record after opening state, and
cleans up the record on shutdown. The local bearer token rotates on restart.

`ap-host gateway stop` uses the node record to request an owner-authorized
stop, records the disabled marker through the gateway, and waits for the
lock to be released. A same-origin browser owner can also stop the gateway.
`GET /api/identity` reads the persistent node ID from state and requires a
browser session or local bearer token.

The existing desktop shell can discover this listener with
`ap-host gateway desktop-url`. It prints the healthy loopback origin, exits
with status 3 when startup is disabled, and exits with status 1 when the
gateway is unavailable. The supervisor entry point `ap-host service run`
opens an ephemeral loopback listener or exits successfully when disabled.
`ap-host gateway desktop-enable` clears the disabled marker for the next run.

`ap-host gateway install` registers a Linux systemd user service, macOS CLI
LaunchAgent, or Windows scheduled task for the current user. `gateway stop`
disables startup and `gateway uninstall` removes
the registration. Both leave independent workers running. The registration is
bound to the home used at install time. When Agentpack for macOS manages login
startup, use the app menu to change that registration. The CLI can start its
gateway for the standard home or remove a separate CLI LaunchAgent for the
selected home. Native registration leaves deployed public units under the
shipping host's control.

`serve-browser` remains the preview command for the same UI and browser APIs.
Tailnet identity binding and public access remain with the Go host.

## Manage local gateway users

Use `ap-host gateway user list`, `gateway user add EMAIL`,
`gateway user disable EMAIL`, or `gateway passwd EMAIL` with a verified DB pin
and current local state. Adding a member requires a claimed gateway. The
password commands prompt twice on an interactive terminal. Changing a
password or disabling an account revokes that account's sessions in the same
transaction as the user update. Listing opens the state database read-only.

## Read saved sessions on loopback

The same listener serves `GET /api/sessions?history=1` and
`GET /api/sessions/{id}`, including HEAD and conditional reads. History uses
the Go filters, order and cursor. Private sessions and Crew chats are scoped
by the caller's browser account incarnation. An inaccessible detail returns
404. Both endpoints read saved rows in the same snapshot as the cookie's
account check.

The preview reads this database's local and replicated rows. The recent live
list, worker state, peer forwarding, runtime peer liveness, and pending resume
state are still provided by the Go gateway.

## Read saved conversation events on loopback

`GET /api/sessions/{id}/conversation` and HEAD serve NDJSON from the state
database for unarchived ACP chats. They use the saved session's account
visibility and check the cookie and session in the same read transaction.
`since` and `before` are exclusive sequence bounds. Responses carry
`X-Agentpack-Truncated` when older events were omitted or the tail records loss.
The preview preserves the Go page budgets, including a single large event as a
usable page cursor.

Archived chats are read from the existing `archive.db` on the local gateway
when it holds both the Main and archive roles. The same endpoint offers NDJSON
and finite SSE replay, including `Last-Event-ID`. Archive reads require a
complete tail and return 503 for a missing archive, an incomplete handover,
or pending edits or late events that need reconciliation. The Go gateway owns
reconciliation and proxying to a remote Main. Live SSE for unarchived chats
remains with Go.

## Next gateway read candidate

The inventory branch of `GET /api/sync/log?schema=<wire-version>` uses the site
ID and origin positions from state inspection. Match Go's wire schema check,
HTTP statuses, JSON field names, base64 IDs, and omission of empty positions.
The wire version is separate from the SQLite migration version. Origin replay
and transfer continuations remain on the Go gateway.

Serve the inventory only through the verified tailnet peer listener. Apply
allowed-peer checks, the existing first-contact enrollment policy, revocation,
and validation of any forwarded account before reading state. A browser or
local CLI bearer cannot supply a peer identity. Exercise those checks and the
response contract against Go before adding a Rust HTTP route. The standalone
UI listener returns 404 for this path.

## Dispatch a prepared Claude ACP session

From the desired workspace, run the standalone dispatcher with the Claude
executable and the staged generation's plugins directory.

```sh
ap-host claude-acp /path/to/claude /path/to/staged/plugins --code-mode --replace-subagents
```

The dispatcher loads Claude ABI 1.3 through the ordinary verified library
pins. It reads the exact npm package pin from operation 11, checks the warm
Go-compatible adapter cache under the per-tree install lock, and starts the
adapter with Node on PATH. It verifies the installed file digest, including
executable bits, before spawning. A missing or changed cache is an error.
Use the Go launcher to prepare the staged generation and adapter cache.
Keep the staged generation available for the life of the session.

The dispatcher accepts ACP frames on stdin and returns the adapter's output
on stdout. It applies the native method, plugin, and tool plans to session
new, load, resume, and fork frames. The existing settings in the client frame
are preserved where the staged configuration does not override them. The
child inherits the invoking process's account environment. Gateway worker
launch, managed sign-in selection, adapter installation, and generation leases
remain separate from this standalone path. Published Claude ABI 1.0 remains
usable through the existing Go launcher.

Set `AGENTPACK_RUST_CLAUDE` to an exact ABI 1.3 build and
`AGENTPACK_RUST_CLAUDE_LEGACY` to an older verified library to exercise the Linux
Node fixture. The fixture checks pinned library selection, both launch flag
settings, resume-frame settings and plugin merge, unchanged steering frames,
child exit with idle input, cache tampering, and older ABI rejection.

```sh
cd rustlibs
cargo test --locked --offline -p ap-host --test host claude_acp_dispatches_pinned_library_and_verified_adapter
```

On Linux AMD64, the full host suite and dependency gate passed. An independent
smoke built the synthetic cache with Go's npm installer and dispatched through
the Rust release binary. The pinned Claude library had SHA-256
371af23313b739eb08c4886bf8bfd633ff7d0d2063bf7a49d47f1ffcfee61770.
Five runs took 37.72, 33.36, 27.52, 28.00 and 26.78 ms including Node startup.
The median was 28.00 ms on this small fixture.

### Launch a prepared Claude session from the managed Linux gateway

The owner of a prepared local Claude ACP session can send an empty
same-origin `POST /api/sessions/{id}/conversation/launch` with its browser
session. The gateway takes the workspace, mode, native resume ID, and tool
settings from the saved session. It leases the current prepared Claude
staging generation before starting an adapter. For a Go Claude-target build it
recomputes the canonical materialization digest using the same workspace path
passed to the adapter. The digest covers the generation path, lock, manifest,
mode, authored workspace resources, inherited configuration and MCP staging
inputs. A matching record requires a valid Claude stage inventory. The legacy
path is available when the workspace is the definition root and no Go sync or
launch record exists for the mode. Malformed, unsafe or stale records require
preparation again.

Generations built by a full sync, project-linked inventories, and manifest
syntax outside the pinned PM decoder's coverage still use the Go launcher. The
verified Claude ABI and Node adapter cache use the same path as `claude-acp`.

The gateway performs ACP initialization and then opens a new native session
or loads the saved one. It commits the `agent_session_id` before returning it,
so a gateway restart before the first prompt can still load that session. A
successful reload settles any interrupted prepared turn with a saved error
outcome and preserves the earlier transcript. Repeated launch requests reuse
the running adapter. The gateway owns the child and releases the staging lease
when the child is reaped. Startup replies have a five-second deadline.

The Linux launch route uses prepared sessions without Git identity overrides.
It updates the existing session row. The prepared `/native-prompt` route saves
working, needs-you, and idle states with the transcript. The existing Stop,
permission, and elicitation routes check ownership before acting on the
prepared turn. Go-backed sessions continue through their worker endpoints.

Set `AGENTPACK_RUST_HOST`, `AGENTPACK_RUST_DB`, and `AGENTPACK_RUST_CLAUDE` to
run `go test ./integration -run '^TestRustGatewayClaudeLaunch$'` with a local
Node fixture and a generation produced by Go's `SyncForLaunchOptions`. Set
`AGENTPACK_RUST_PM` to a candidate library with raw manifest decoding to cover
manifest-backed preparation. The fixture also runs with an implicit mode and
no PM pin.

Five local Linux amd64 runs of that fixture before and after the inventory check
had median cold new-session times of 22.99 and 22.56 ms, and median repeated
launch requests of 0.51 and 0.46 ms. Resuming the saved session took 22.79 ms
before the check and 23.53 ms with a verified two-file inventory. These request
times include Node adapter startup where a process is started.

For the provenance check, five Linux amd64 runs of the gateway fixture had
baseline and candidate medians of 23.46 and 24.51 ms for a cold launch, 0.45
and 0.50 ms for an idempotent request, and 23.68 and 23.41 ms for saved-session
resume. The candidate's Go-recorded launch took a median 25.49 ms with manifest
decoding and Node startup included.

For the durable launch checkpoint, five alternating Linux amd64 pairs used
the same gateway fixture built from baseline `a942a267`, DB ABI 1.15, Claude
ABI 1.3, and published PM 0.1.3. Run the fixture with each release host binary
as `AGENTPACK_RUST_HOST`, changing only that binary. The fixture logs the HTTP
request durations. Medians in milliseconds were:

| Request | Baseline | Checkpoint `cb60fa83` |
| --- | ---: | ---: |
| Cold new session | 25.24 | 34.59 |
| Repeat while live | 0.40 | 0.50 |
| Saved-session resume | 24.68 | 30.20 |
| Go-recorded generation | 28.32 | 31.70 |

The cold and resume requests include synthetic Node startup and the candidate's
durable database write before the response. Both hosts used the same two CPUs
on a shared system with 244 GiB free throughout.
