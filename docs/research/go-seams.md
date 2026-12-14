# Go gateway seams

Measured on December 14, 2026 on Linux amd64 in the gateway worktree based on e109c8ac.

| Phase 0 measure | Baseline | Worktree | Exit target |
| --- | ---: | ---: | ---: |
| Direct internal gateway import groups | 23 | 22 | ≤12 |
| Test binaries transitively depending on lockfile | 33 | 33 | ≤15 |

The gateway composes mesh cache serving and cache location scanning. The cache
route integration tests cover transport and enrollment checks. The location scan
test runs in the mesh package with a real state store. The Library catalog owns
its version lookup and deadline, which removes the gateway's direct GitHub
import. OMP owns its settings cache, routes, and overlay writer. The gateway
supplies the route registrar, database connections, and HTTP helpers.

Project artifact handlers are the sole gateway-root consumers of staging and
mode. The artifact move transaction uses folded-pack revision and reload
operations and the shared Git runner. That boundary must preserve the definition
lock, journal recovery, and Git index checks. Lockfile is also reachable through
registry, cache, manifest, and harness registration, so moving handlers alone
leaves the test binaries' transitive dependencies intact.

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
