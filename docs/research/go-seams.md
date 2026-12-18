# Go gateway seams

Measured on December 14, 2026 on Linux amd64 in the gateway worktree based on e109c8ac.

| Phase 0 measure | Baseline | Worktree | Exit target |
| --- | ---: | ---: | ---: |
| Direct internal gateway import groups | 23 | 20 | ≤12 |
| Test binaries transitively depending on lockfile | 33 | 33 | ≤15 |

The gateway composes mesh cache serving and cache location scanning. The cache
route integration tests cover transport and enrollment checks. The location scan
test runs in the mesh package with a real state store. The Library catalog owns
its version lookup and deadline, which removes the gateway's direct GitHub
import. OMP owns its settings cache, routes, and overlay writer. The gateway
supplies the route registrar, database connections, and HTTP helpers.

The project artifact package owns inventory, install and saved-package routes,
transaction journals, and Git index checks. It calls back to the gateway for
account checks, the shared Git runner, and folded-pack revision publication
and reloads. The gateway integration test drives the transaction over HTTP for
both repository and folded packs. The gateway no longer imports staging or mode
directly. The mesh also owns cache downloads and checks whether enrolled peers
support saved packages. The environment package initializes missing definition
files, removing the remaining direct gateway import of lockfile.

The 33 test binaries still link lockfile. On this worktree, 12 production
packages outside lockfile import it directly, including cache, environment,
hooks, MCP, native, registry, resolve, staging, and sync. Reducing the fanout
requires changing these transitive dependencies as well as splitting gateway
handlers. These counts describe the gateway worktree before integration with
separately merged changes.

Run from the worktree root on Linux. Count each direct internal import of the
gateway root once, and each Go test binary that links lockfile once.

~~~sh
set -o pipefail
go list -f '{{range .Imports}}{{println .}}{{end}}' ./internal/gateway |
  awk 'index($0,"/internal/") {n++} END {print n+0}'
go list -test -deps -f '{{.ImportPath}} {{join .Deps " "}}' ./... |
  awk '$1 ~ /[.]test$/ && index($0,"/internal/lockfile ") {n++} END {print n+0}'
~~~

The five-run Linux amd64 startup sample at 3f172430 had medians of 0.467 ms for
home materialization, 10.513 ms for cold Codex setup, and 0.165 ms for warm
Codex setup. All three are below the numerical budgets of 1, 20, and 1 ms. The
release reference is Linux ARM64.

~~~sh
GOMAXPROCS=2 go test ./internal/sync -run '^$' \
  -bench '^(BenchmarkMaterializationHome|BenchmarkCodexSetup)$' \
  -cpu=2 -benchtime=20x -count=5
~~~

## Lockfile fanout on the integrated branch

Measured on December 14, 2026 on Linux amd64. The starting revision was
88ed5ff6, which included the gateway artifact and mesh extraction and the
separate Vault changes. The ending revision was e4efc1d0.

| Phase 0 measure | Integrated baseline | After | Exit target |
| --- | ---: | ---: | ---: |
| Direct internal gateway import groups | 21 | 20 | ≤12 |
| Test binaries transitively depending on lockfile | 34 | 15 | ≤15 |

The native PM validates encoded lock bytes. MCP owns its pin record types and
lockfile serializes them. Environment definition I/O lives apart from runtime
metadata, and staging resolves the hook sources named by the lock. The tests
for these operations still run in their owning packages. Gateway uses mesh's
cache paths and the artifact package's Library install policy, removing its
last direct cache import.

Five alternating baseline and branch runs used the startup command above,
building the test binaries first and running each with 20 iterations per sample
on the same Linux amd64 host. Medians in milliseconds follow.

| Benchmark | Integrated baseline | After | Budget |
| --- | ---: | ---: | ---: |
| Home materialization | 0.422 | 0.438 | 1 |
| Codex cold setup | 14.067 | 14.009 | 20 |
| Codex warm setup | 0.155 | 0.158 | 1 |

The ARM64 reference host was outside this comparison. The gateway import count
still includes the composition edges for agent launch, state, replication,
project packs, and authenticated routes.

## Gateway route and runtime ownership

Measured on Linux amd64 from integrated revision 240178e5 through bafdde8c.

| Phase 0 measure | Integrated baseline | After | Exit target |
| --- | ---: | ---: | ---: |
| Direct internal gateway import groups | 20 | 16 | ≤12 |
| Test binaries transitively depending on lockfile | 15 | 15 | ≤15 |

Crew owns linked chat execution, reply relay, and mention resolution. Network
owns ACP prompt handoff and transcript persistence. The gateway still authorizes
the HTTP requests and coordinates session launch and resume. Network also owns
managed checkout bindings and background project read policy. Paths owns the
macOS Git metadata checks that policy uses. Agent credential reconciliation
receives each harness's authentication capability without depending on its
registry entry, and the worker's harness selection resolves code-mode support.

Remaining direct dependencies include the app and project pack operations
(manifest and sync), the MCP configuration and Vault bridge (MCP and native),
and harness administration (harness and OMP). Any further cuts have to move the
relevant behavior and preserve those boundaries, including project definition
mutations and account policy.

## Phase 0 gateway exit measurement

The final registry extraction was measured against integrated revision
d88872ef on Linux amd64.

| Phase 0 measure | Integrated baseline | After | Exit target |
| --- | ---: | ---: | ---: |
| Direct internal gateway import groups | 13 | 12 | ≤12 |
| Test binaries transitively depending on lockfile | 15 | 15 | ≤15 |

Project artifacts owns the Library routes, draft revalidation, and the ordering
of pack materialization and Library conflict cleanup after replication. Mesh
owns peer enrollment and membership policy. MCP owns the server input shared
by catalog entries, CLI configuration, and project routes. The gateway route
table applies the existing HTTP access policy.

## Phase 4 Grok harness

The optional Grok library builds the launch and device-login commands and
adapts complete ACP frames in both directions. Go runs the processes, resolves
machine-local paths, and retains the credential filesystem lifecycle. ABI
major 1 and operations 1–5 remain compatible. Older libraries, unsupported
inputs and homes without a pin use the Go implementation where a compatibility path exists.

Linux amd64 ran the live-load fixtures for all seven harness libraries and
Grok's release-library and forced-Go smoke tests. The Grok release library
linked for Linux amd64 and arm64. The Go test binaries cross-built for macOS
arm64 and Windows amd64. Rust checks passed for macOS arm64 and Windows GNU
amd64. Those cross-target checks did not run the foreign binaries.

Five alternating Linux amd64 startup samples used the benchmark command above
with separately built test binaries and 20 iterations per sample. Medians in
milliseconds follow. The comparison is a1736fa2 through 70c11a3c.

| Benchmark | Base | Branch |
| --- | ---: | ---: |
| Home materialization | 0.424 | 0.432 |
| Codex cold setup | 17.214 | 17.807 |
| Codex warm setup | 0.162 | 0.163 |
| Codex warm setup with packages | 7.426 | 7.194 |
