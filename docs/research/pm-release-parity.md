# Package manager release parity

These records describe the Go-to-Rust transition. Reproduce Go measurements
from their recorded revisions. Use [the staged cutover checks](native-release-qualification.md#staged-cutover-gate)
for the Rust release.

## Phase 1 follow-up

PM ABI 1.28 reuses handle-owned scratch for writer-shaped project locks and
manifests. Unescaped strings borrow the input, and escaped strings and parsed
records use reusable storage. Replies remain independently owned through
free, including after the handle closes. Direct ABI tests measure zero Rust
allocations on repeat calls for both decoders. The Go facade retains one
concurrent handle for libraries advertising capability bit 34.

The host owns GitHub REST and smart HTTP requests, credential discovery,
request retries, freshness and SQLite access in `index.db`, gzip and tar
streaming, confined extraction, and cache promotion. Credential discovery
tries `GITHUB_TOKEN`, `GH_TOKEN`, and a time-bounded `gh auth token` in that
order. Ref precedence and peeled tag selection from decoded Git listings,
semver candidate selection, decoded archive header and link validation, and
GitHub package cache-key derivation belong to PM. Go still validates semver
constraints, coordinates REST, Git and stale-cache fallbacks, and supplies
platform-specific archive validation and diagnostics.

On Linux amd64/arm64 and macOS, PM copies ordinary user configuration seeds
into scratch and produces the canonical `.staged.json` bytes. The seed
operation preserves executable bits and enables owner writes. Both operations
can defer before writes. The Cursor harness produces the bundle marketplace
manifest, plugin manifest and README. The Codex harness renders custom-agent
TOML from parsed artifacts. The Go facade still owns generation transactions,
credential and history links, project overlays, hooks, and MCP configuration.
Full native staging and Rust-host launch parity for Cursor and Codex remain
open under the launch work in the Rust host inventory.

The strict warm fixture checks every advertised PM op on macOS ARM64 and in
the Linux ARM64 Colima VM. Both passed, including an actual linked provider.
The Windows x86-64 target passed `cargo check`. Windows runtime and its warm
filesystem cases remain unqualified.

## Phase 1 ownership after Claude publication recovery

PM ABI 1.23 adds standalone vendor normalization and peer archive entry
validation. Normalization uses the same Claude, Cursor and Codex source
precedence and generated manifest bytes as fetched-tree preparation. The Go
facade supplies validated project manifest metadata when requested. A plain
package directory needs no digest for standalone normalization. The peer
extractor asks PM to classify decoded members and reject unsafe relative
paths and links. Go supplies the tar stream, enforces duplicate and size
limits, and confines writes with `os.Root`. Windows uses Go path and volume
checks for peer archives.

| Go package | PM coverage | Work remaining before deleting the Go implementation |
| --- | --- | --- |
| `internal/sync` | PM verifies pinned bytes, decodes supported definitions and provides staging decisions. The Rust host can recover a verified Linux Claude publication. | Port definition selection and orchestration for all modes, frozen restore and repair, startup fingerprint and preflight evidence parity, and multi-harness generation publication. Keep transaction and network coordination in the host. |
| `internal/staging` | PM inventories and classifies package files and decides lock overlays. | Port the package plan, provider roots, collision and shadow rules, and common component layering. Cursor and Codex package metadata now normalize in PM. Their complete staged generations still depend on Go for seeding, runtime settings, project writes and hooks. Keep per-harness rendering in harness libraries. |
| `internal/cache` | PM hashes, verifies, validates pin identities, normalizes regular vendor trees and handles supported marketplace overlays and decoded archive entries. | Port unsupported marketplace and linked vendor shapes, source filtering and copy, verification stamps and promotion. Missing remote packages still require Go to fetch Library or peer bytes, fall back to GitHub and decode tar or gzip. Preserve the verified temporary-tree boundary in each host. |
| `internal/resolve` | PM selects candidates, orders waves and makes per-edge decisions. | Port source and constraint parsing, candidate eligibility, graph ownership and transitive lock assembly. The host still obtains GitHub refs, tags, and archives and handles authentication, retries and caching. |
| `internal/lockfile` | PM checks pins and decodes canonical writer forms. | Cover TOML syntax routed to fallback, stable error messages, and canonical sparse v2/v3 encoding. Keep guarded replacement and platform file ownership at the host boundary. |

The new warm ABI fixtures assert zero bytes for peer header validation and
Cursor and Codex layout normalization. The Linux fixture also checks the
combined prepare-and-digest operation on normalized vendor trees. Variable
length outputs and parser scratch, including the raw project lock and
manifest decoders, still require allocation work. The native fallback and
existing ABI's independently owned output buffers remain available for older
artifacts and larger inputs.

## Archive header parity baseline

The Phase 1 candidate based on `3f8ffb21` adds PM ABI 1.10, op 13. Rust selects
canonical tar headers within a package prefix and returns the position and action.
Go streams payloads, validates paths for the host OS, applies files and modes in
archive order, and checks descendants of links it actually created. Unusual path
spellings use the existing extraction path. The pin remains PM 0.1.1, ABI 1.8.

## Product and capability matrix

The five v0.14.33 package checksums matched the published checksum file. Each
package's embedded PM 0.1.1 also matched the architecture hash in its manifest.
The published universal DMG matched its outer checksum.

| Target | Published v0.14.33 with PM 0.1.1 and forced Go | Unpublished candidate |
| --- | --- | --- |
| Linux amd64 | Product smoke passed. Lockfiles matched byte for byte. | ABI tests and focused Go package suites passed. |
| Linux arm64 | Product smoke passed. Lockfiles matched byte for byte. | Archive tests passed with the candidate, PM 0.1.1, and forced Go. All reference startup budgets passed. |
| macOS amd64 | Package and embedded PM hashes verified. | Runtime pending. |
| macOS arm64 | Package and embedded PM hashes verified. | Runtime pending. |
| Windows amd64 | Package and embedded PM hashes verified. | Runtime pending. |

| Capability | With the released PM 0.1.1 | Candidate Linux amd64 evidence |
| --- | --- | --- |
| Digests, lock check, cache verification | Native | Pinned normalized digest and mismatch tests pass. The second live digest uses zero Rust allocations with an output slot available. |
| Resolver candidate (11) | Native | Prerelease precedence, tied maximum fallback, and no eligible candidate. |
| Archive package root (12) | Go fallback | Deepest marker, no marker, and bounded header batch tests. |
| Archive header (13) | Existing extraction path, including op 8 where supported | Prefix selection, symlinks, executable fallback, duplicate members, path canonicalization and payload cancellation. The second op 13 call uses zero Rust allocations with an output slot available. |
| Regular staging list (4), Windows bit 33 | Go fallback on Windows | Windows junction and execute-stream tests remain in the suite for native target runs. |
| Linux staging snapshot (10) | Native | Metadata and path ordering match Go. Symbolic links use the Go walk. |

Run the current Go test packages against the library extracted from the product
and the candidate, then repeat with `AGENTPACK_IMPL_PM=go`:

```sh
AGENTPACK_IMPL_PM=native AGENTPACK_TEST_PM_011="$published_pm" \
  AGENTPACK_LIB_PM="$tested_pm" CGO_ENABLED=0 go test -count=1 \
  ./internal/{native,resolve,github,cache,staging,sync}
```

The published binary smoke used a fresh home and staging directory and a local
path plugin with one skill and an executable support file. It ran `lock`,
`sync`, and `sync --verify-only` with the installed manifest and repeated them
with forced Go.

## Runtime measurements

Five alternating runs compared the Go host and PM library at `3f8ffb21`
with the candidate host and library on each Linux target. Both sides used
native PM, `GOMAXPROCS=2`, and `-test.cpu=2`. The startup fixture held 32 MiB
of history. The extraction fixture contained 2,200 archive entries and selected
2,000 files for publication. Times are medians in milliseconds per operation.

| Benchmark | amd64 base | amd64 candidate | ARM64 base | ARM64 candidate | ARM64 budget |
| --- | ---: | ---: | ---: | ---: | ---: |
| MaterializationHome | 0.326 | 0.384 | 0.628 | 0.619 | <1 |
| CodexSetup/cold | 14.047 | 13.163 | 18.813 | 19.399 | <20 |
| CodexSetup/warm | 0.182 | 0.153 | 0.350 | 0.378 | <1 |
| CodexSetup/warm-packages | 7.392 | 7.334 | 17.419 | 17.302 | |
| ExtractTarballWithPrefix | 72.622 | 73.590 | 99.292 | 100.734 | |

The candidate increased extraction Go allocations from 79,520 to 85,119
per archive on amd64 and from 79,539 to 85,139 on ARM64. Go bytes per
archive rose by 224 kB on both targets (0.33%).

Build each revision's PM library in release mode and compile the benchmarks with
`CGO_ENABLED=0 go test -c` for `./internal/sync` and `./internal/github`. Run five
alternating pairs with the respective library absolute path in `AGENTPACK_LIB_PM`.

```sh
GOMAXPROCS=2 "$sync_test" -test.run '^$' \
  -test.bench '^(BenchmarkMaterializationHome|BenchmarkCodexSetup)$' \
  -test.cpu 2 -test.benchtime 20x
GOMAXPROCS=2 "$github_test" -test.run '^$' \
  -test.bench '^BenchmarkExtractTarballWithPrefix$' -test.cpu 2 -test.benchtime 8x -test.benchmem
```

## Gate status

A clean debug build took 0.53 s on Linux amd64. The edit check took 0.10 s, a
no-change check took 0.03 s, and `cargo t -p ap_pm` completed in 0.70 s. Rust
uses std and the existing local ABI and allocation crates.

The candidate needs native macOS and Windows runtime qualification, including
the signed macOS bundle and Windows filesystem cases. Library publication and
a product release pinned to the qualified artifacts are subsequent gates. Keep
the Go rollback through a product release with no PM mismatches.

## Vendor manifest normalization

The candidate based on `89755489` adds PM ABI 1.11, op 14. It renders the
Claude/Codex and Cursor stubs from the selected source `plugin.json`. The host
selects the source, writes only missing manifests, preserves legacy MCP copy
permissions, and handles marketplace and `agentpack.toml` materialization.
Libraries without op 14 use Go normalization. Invalid, non-UTF-8, and deeply
nested inputs also go through Go so JSON decoding and error messages match.

The Go cache fixture compares generated files to forced Go and checks that
rejected manifests leave missing destinations untouched. It covers duplicate
keys, defaults, escaping, non-finite numeric values, and parser fallbacks. The
pinned normalized digest is asserted by both the Go cache and the Rust ABI
fixture. This path keeps the `sha256-tree-v2` digest format and bytes.

Set `AGENTPACK_TEST_PM_NORMALIZATION=native` for the new library and `fallback`
for an earlier library or a forced-Go run to assert which paths are exercised.

```sh
AGENTPACK_LIB_PM="$candidate_pm" AGENTPACK_TEST_PM_NORMALIZATION=native \
  CGO_ENABLED=0 go test -count=1 ./internal/{native,cache,registry,resolve,github,staging,sync}
AGENTPACK_LIB_PM="$older_pm" AGENTPACK_TEST_PM_NORMALIZATION=fallback \
  CGO_ENABLED=0 go test -count=1 ./internal/cache
```

A clean debug build took 0.95 s, a warm check took 0.02 s, and `cargo t -p ap_pm`
took 0.48 s on Linux amd64. For the plain manifest benchmark fixture, the second
direct Rust ABI call used two Rust allocations to return 164 bytes. The general
zero-allocation gate for this op is still open. Platform runtime qualification
for this ABI revision ran on Linux amd64 and ARM64.

Five alternating runs with two scheduler threads used the startup command
above and a 32 MiB history fixture. Startup medians in milliseconds:

| Benchmark | amd64 base | amd64 candidate | ARM64 base | ARM64 candidate | ARM64 budget |
| --- | ---: | ---: | ---: | ---: | ---: |
| MaterializationHome | 0.333 | 0.334 | 0.648 | 0.636 | <1 |
| CodexSetup/cold | 17.170 | 19.106 | 18.715 | 19.265 | <20 |
| CodexSetup/warm | 0.151 | 0.156 | 0.368 | 0.348 | <1 |
| CodexSetup/warm-packages | 6.691 | 6.881 | 17.514 | 17.391 | |

The amd64 cold samples ranged from 11.391 to 24.490 ms across both revisions.
The isolated manifest benchmark includes reading the source and generating
both stubs. Run five alternating samples using the candidate library, switching
`AGENTPACK_IMPL_PM` between `go` and `native`:

```sh
GOMAXPROCS=2 "$cache_test" -test.run '^$' -test.bench '^BenchmarkPluginManifestStubs$' \
  -test.cpu 2 -test.benchtime 200ms -test.benchmem
```

| Architecture | Go µs/op | Native µs/op | Go B/op | Native Go B/op |
| --- | ---: | ---: | ---: | ---: |
| Linux amd64 | 6.030 | 4.180 | 2354 | 1440 |
| Linux ARM64 | 16.384 | 11.217 | 2338 | 1424 |

## Project manifest materialization

The candidate based on `d512ec15` adds PM ABI 1.12, op 15. It projects
validated `agentpack.toml` metadata into the canonical Claude, Codex and
Cursor stubs. A caller supplies the name and version after applying project
defaults. Claude and Codex share one output and Cursor uses the project
name as its display name. The host validates TOML before dispatch, selects
the project-only package path and writes the generated files. The op saves a
reread of the generated Claude JSON for Codex.

The Go cache fixture verifies an omitted name and version, explicit metadata
and escapes, dependency validation before writes, and the fallback for a
non-UTF-8 Linux directory basename. It compares all three emitted manifests and
the canonical MCP copy with forced Go. With official PM 0.1.2 and the base ABI
1.11 library, the fixture requires op 15 to decline and checks the same bytes.

```sh
AGENTPACK_TEST_PM_PROJECT_STUBS=native AGENTPACK_LIB_PM="$candidate_pm" \
  go test -count=1 -v ./internal/cache -run '^TestNormalizeProjectManifestParity$'
AGENTPACK_TEST_PM_PROJECT_STUBS=fallback AGENTPACK_LIB_PM="$pm012_linux_amd64" \
  go test -count=1 -v ./internal/cache -run '^TestNormalizeProjectManifestParity$'
```

A clean debug build took 0.52 s, a cached check took 0.02 s, and `cargo t -p ap_pm`
took 1.16 s on Linux amd64. A direct warm ABI call for the benchmark metadata
used two Rust allocations to return 178 bytes. The general zero-allocation
gate remains open for this operation. TOML parsing and other materialization
inputs still need a native implementation before a Rust host can take over
the full cache flow.

Five alternating Linux amd64 samples with `GOMAXPROCS=2` and `-test.cpu=2`
measured the full projection through generated file writes. With the candidate
library, run `BenchmarkNormalizeProjectManifests` at `-test.benchtime 100x`
using `AGENTPACK_IMPL_PM=go` and `AGENTPACK_IMPL_PM=native`. The median fell
from 78.354 µs and 11,316 Go bytes per call to 66.936 µs and 7,755 Go bytes.

The earlier startup command, using both revisions' release libraries and
the 32 MiB fixture, measured the following Linux amd64 medians in milliseconds.

| Benchmark | Base | Candidate |
| --- | ---: | ---: |
| MaterializationHome | 0.333 | 0.343 |
| CodexSetup/cold | 11.375 | 11.308 |
| CodexSetup/warm | 0.157 | 0.151 |
| CodexSetup/warm-packages | 7.529 | 7.121 |

ARM64 reference startup and macOS and Windows runtime qualification remain open
for this revision.

## Package selection for staging overlays

The candidate based on `157f46f7` adds PM ABI 1.13, op 16. It determines which
locked packages are disabled and which skills are shadowed by a plugin in the
same repository at the same commit. A disabled plugin still shadows its
contained skills. Separate bits preserve the legacy 16-byte disable key used
by staging and verification and the exact-key check used by preflight.
The Go host applies these decisions in its existing cache-key order and
continues to check the cache, render artifacts, and write files. The Rust host
can call `overlay_decisions` directly with parsed lock records.

The offline fixture requires op 16 dispatch with a candidate and requires
fallback with the base ABI 1.12 library or official PM 0.1.2. It checks all
decision bytes, compares actual staged file bytes with forced Go, and verifies
that the later cache key wins when two staged plugins publish the same file.

```sh
AGENTPACK_TEST_PM_STAGE_OVERLAY=native AGENTPACK_LIB_PM="$candidate_pm" \
  go test -count=1 -v ./internal/staging -run '^TestPackOverlayParity$'
AGENTPACK_TEST_PM_STAGE_OVERLAY=fallback AGENTPACK_LIB_PM="$pm012_linux_amd64" \
  go test -count=1 -v ./internal/staging -run '^TestPackOverlayParity$'
```

The affected Go suites passed with candidate-native PM, forced Go, and
official PM 0.1.2. A clean debug build took 0.58 s, a cached check took 0.02 s,
and the 16-case `cargo t -p ap_pm` run took 2.10 s. The Linux release builds
had maximum glibc imports of 2.14 on amd64 and 2.17 on ARM64. The amd64
release build passed the op 16 fixture. ARM64 runtime and reference startup,
and macOS and Windows candidate qualification, remain open.

Five local Linux amd64 pairs with `GOMAXPROCS=2`, `-test.cpu=2`, and CPU affinity
`4,6` gave the following medians in milliseconds. Use each revision's release
library and `internal/sync` test binary with `-test.run '^$'`,
`-test.bench '^(BenchmarkMaterializationHome|BenchmarkCodexSetup)$'`, and
`-test.benchtime 40x`. The standard fixture includes 32 MiB of history.

| Benchmark | Base | Candidate |
| --- | ---: | ---: |
| MaterializationHome | 0.300 | 0.293 |
| CodexSetup/cold | 9.697 | 9.958 |
| CodexSetup/warm | 0.147 | 0.146 |
| CodexSetup/warm-packages | 6.611 | 6.380 |

The isolated Go facade is slower through the native ABI. Five pairs of
`BenchmarkPlanPackOverlay` at `-test.benchtime 150ms -test.benchmem` gave
0.834 µs forced Go and 3.181 µs native for eight packages, and 59.609 µs
forced Go and 81.427 µs native for 320. At 320 packages, Go allocation bytes
per call fell from 114,714 to 99,121. These measurements include Go wire
encoding and decoding and exclude the Rust allocator. The allocation result
does not qualify op 16 for a zero-allocation requirement.

## Decoded lock pin validation

The candidate based on `ee674f72` adds PM ABI 1.14, op 17. Native PM checks
GitHub and Library pin consistency from decoded package records before the
caller touches the cache. It returns the first rejected record and, for an
inconsistent pin, the expected cache key. The Go caller keeps its established
diagnostics and uses the legacy lock-check operation or Go validation when
the new capability is unavailable. Identities requiring Go's non-ASCII
canonicalization follow that same fallback. The tree digest is unchanged.

The Rust SDK exposes `project_hash` and `check_lock_pin`. A dynamic Rust host
can pass decoded project records to op 17 in project mode. That mode separates
absent hashes from malformed values, counts SHA-256 v1 hashes as legacy, and
checks the remaining effective pins. A rejection is returned in a successful
ABI exchange and carries its reason. Unsupported identity or malformed ABI
framing has a separate status. Raw TOML decoding and host-side integration
remain to be done.

```sh
AGENTPACK_TEST_PM_LOCK_PINS=native AGENTPACK_LIB_PM="$candidate_pm" \
  go test -count=1 -v ./internal/cache -run '^TestNativeLockPinsParity$'
AGENTPACK_TEST_PM_LOCK_PINS=fallback AGENTPACK_LIB_PM="$pm012_linux_amd64" \
  go test -count=1 -v ./internal/cache -run '^TestNativeLockPinsParity$'
```

The fixture checks success, first rejection order, unchanged diagnostics for
GitHub and Library pins, explicit Unicode fallback, and forced Go. The raw
project-mode probe checked the ABI's accepted, legacy, malformed hash,
missing pin, inconsistent pin, invalid kind, unsupported identity, and
malformed framing results. The affected Go suites passed with candidate-native
PM, forced Go, and official PM 0.1.2. The pinned normalized-plugin digest
passed in all three lanes. A clean debug build took 0.66 s, a cached check
took 0.02 s, and `cargo t -p ap_pm` took 0.93 s. Linux release builds had maximum
glibc imports of 2.14 on amd64 and 2.17 on ARM64. Runtime was tested on amd64.

Five local Linux amd64 pairs with `GOMAXPROCS=2`, `-test.cpu=2`, and CPU affinity
`4,6` measured `BenchmarkCheckLockEntries` at `-test.benchtime 150ms -test.benchmem`.
The same Go binary used the base ABI 1.13 library, the candidate library, and
`AGENTPACK_IMPL_PM=go`. The base uses its existing TOML encoding and native
lock check. Values are median microseconds and Go bytes per call.

| Packages | Base µs | Candidate µs | Forced Go µs | Base B | Candidate B | Forced Go B |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 4.721 | 1.866 | 0.440 | 1,313 | 904 | 385 |
| 128 | 347.699 | 93.810 | 43.874 | 92,289 | 57,840 | 45,095 |

## Fetched cache tree preparation

The candidate based on `bee392a1` adds PM ABI 1.15, op 18. The Rust SDK
`prepare_tree` accepts an exclusively held temporary tree and the expected
lock digest, when present. It fills missing vendor manifests, copies legacy
MCP configuration where required, checks the package layout, and returns the
canonical digest and package kind. Verification uses the existing
`sha256-tree-v2` algorithm. The caller owns fetch and atomic cache promotion.
A mismatch carries the actual digest. An invalid layout or I/O error prevents
promotion. The caller discards the temporary tree on those failures.

TOML-only and marketplace layouts, linked normalization paths, and vendor
JSON requiring the Go parser return unsupported before writes. The Go cache
installer uses its established path for those inputs and for older libraries.
It continues to use the current TOML decoder for project manifests and locks.

```sh
AGENTPACK_TEST_PM_PREPARE_TREE=native AGENTPACK_LIB_PM="$candidate_pm" \
  go test -count=1 -v ./internal/cache -run '^TestPrepareCacheTreeParity$'
AGENTPACK_TEST_PM_PREPARE_TREE=fallback AGENTPACK_LIB_PM="$pm012_linux_amd64" \
  go test -count=1 -v ./internal/cache -run '^TestPrepareCacheTreeParity$'
```

The offline fixture compares the complete prepared tree digest with forced Go.
It covers existing and generated stubs, executable legacy MCP data, skills,
OMP, authoritative host fallback, invalid layout diagnostics, and unchanged
cache contents after a fetched digest mismatch. The direct Rust SDK test
reproduces the pinned normalized-plugin digest and confirms that a linked
vendor directory is left untouched for fallback. The affected Go suites passed
with the Linux amd64 candidate, official PM 0.1.2, and forced Go. The op 18
fixture also passed with the base ABI 1.14 library.

A clean local debug build took 1.34 s, a cached check 0.02 s, and the 17-case
`cargo t -p ap_pm` run took 0.65 s. The dependency gate passed. Local type
checks passed for both macOS targets and Windows GNU. The Linux releases had
maximum glibc imports of 2.14 on amd64 and 2.17 on ARM64. Runtime qualification
here covers Linux amd64. ARM64, macOS, and Windows candidate runtime remain open.

The exported allocation counter recorded 34 Rust allocations on the first
call and 19 on each of four warm calls to op 18 for a two-file vendor fixture.
Each call regenerated two stubs and copied an MCP file. The warm allocation
gate remains open. Rust host integration, full TOML decoding, and marketplace
materialization remain open.

Five local Linux amd64 pairs with `GOMAXPROCS=2` and CPU affinity `4,6`
measured `BenchmarkPrepareCacheTree` with `-test.cpu 2 -test.benchtime 150ms`
and `-test.benchmem`. The same Go test binary used ABI 1.14, ABI 1.15, and
`AGENTPACK_IMPL_PM=go`. The benchmark includes filling the temporary tree
and ends before promotion. Its medians were 615 µs and 12,587 Go bytes for
the base, 606 µs and 4,505 Go bytes for the candidate, and 689 µs and 61,886
Go bytes when forced to Go.

The same five base and candidate pairs ran the standard 32 MiB history
fixture with `-test.benchtime 40x`. The cold startup fixture has an empty
package lock and never prepares a fetched tree.

| Benchmark | Base median ms | Candidate median ms |
| --- | ---: | ---: |
| MaterializationHome | 0.293 | 0.291 |
| CodexSetup/cold | 15.787 | 17.970 |
| CodexSetup/warm | 0.145 | 0.141 |
| CodexSetup/warm-packages | 6.752 | 6.782 |

A cold-only recheck that alternated run order gave 36.579 ms for the base
and 16.949 ms for the candidate, with individual runs from 13.516 to 84.081
ms. The local cold measurement is too variable to qualify the ARM64 startup
budget.

## TOML-backed fetched package preparation

The candidate based on `5696fd67` adds PM ABI 1.16, op 19. PM requests
validated project metadata only when the temporary tree has a regular
`agentpack.toml` and no vendor manifest. The request leaves the tree untouched.
The host validates the complete TOML and applies its defaults, then retries
with the effective name, version and description. Rust owns stub writes, legacy
MCP copying and digest verification. The Rust SDK exposes this contract as
`prepare_tree_with_project`. Older PM libraries keep their existing behavior.

```sh
AGENTPACK_TEST_PM_PROJECT_PREPARE=native AGENTPACK_LIB_PM="$candidate_pm" \
  go test -count=1 -v ./internal/cache -run '^TestNormalizeProjectManifestParity$'
AGENTPACK_TEST_PM_PROJECT_PREPARE=fallback AGENTPACK_LIB_PM="$pm012_linux_amd64" \
  go test -count=1 -v ./internal/cache -run '^TestNormalizeProjectManifestParity$'
```

Linux amd64 parity covered implicit directory defaults, escaped metadata,
invalid syntax and dependency diagnostics, non-UTF-8 basename fallback,
vendor precedence, and a lock mismatch leaving the cache intact. Native PM,
forced Go, and official PM 0.1.2 passed the affected Go suites. The fixtures
also passed with ABI 1.15. A clean debug build took 1.76 s, a cached check 0.03 s,
and the 18-case Rust suite 3.69 s. The dependency gate and local type checks
for both macOS targets and Windows GNU passed. The Linux releases used at most
glibc 2.14 on amd64 and 2.17 on ARM64.

Five local pairs of `BenchmarkPrepareCacheTree` used the same Go test binary,
alternating ABI 1.15 and ABI 1.16 on CPUs `4,6` with `GOMAXPROCS=2` and
`-test.cpu 2 -test.benchtime 150ms -test.benchmem`. The table gives medians
before cache promotion. The Go bytes exclude the Rust allocator.

| Fixture | ABI 1.15 µs | ABI 1.16 µs | Forced Go µs | ABI 1.15 B | ABI 1.16 B | Forced Go B |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Project | 681 | 657 | 768 | 16,137 | 5,962 | 70,046 |
| Vendor | 653 | 638 | 724 | 4,589 | 4,586 | 62,160 |

On a warm vendor-stub generation from TOML, the native request and retry
recorded 14 and 20 Rust allocations respectively. The warm allocation gate
remains open, along with raw TOML decoding in the Rust host, marketplace-only
materialization, and runtime qualification beyond Linux amd64.

## Marketplace provider overlays

The candidate based on `20b2cca0` adds PM ABI 1.17, op 20, and the Rust SDK
`materialize_marketplace`. The host supplies validated provider directories
in overlay order. Rust copies the tree into exclusive empty scratch outside
the catalogue, preserving provider precedence and executable bits. It plans
the copies before writing so links, reparse points, and special files can go
to the existing contained Go copier with untouched scratch. Go still validates
catalogues and provider manifests and replaces the temporary source after a
successful overlay. Package normalization and digest verification follow.

```sh
AGENTPACK_TEST_PM_MARKETPLACE=native AGENTPACK_LIB_PM="$candidate_pm" \
  go test -count=1 -v ./internal/cache -run '^TestMarketplace'
AGENTPACK_TEST_PM_MARKETPLACE=fallback AGENTPACK_LIB_PM="$pm012_linux_amd64" \
  go test -count=1 -v ./internal/cache -run '^TestMarketplace'
```

Linux amd64 fixtures compared the entire overlay digest against forced Go,
including an executable file overwritten by a plain file and an executable
file supplied only by the lowest-priority provider. A linked asset used the
Go copier after native PM declined the tree. The direct Rust fixture checks
order, source preservation, traversal refusal, and untouched scratch when
deferring. The affected Go suites passed with the candidate, official PM
0.1.2, and forced Go. The marketplace fixture also passed with ABI 1.16.

Five local pairs of `BenchmarkMarketplaceMaterialization` alternated the
candidate and ABI 1.16 using the same Go binary, CPUs `4,6`, `GOMAXPROCS=2`
and `-test.cpu 2 -test.benchtime 150ms -test.benchmem`. The fixture has 26
provider files, including 12 overlaps. The candidate took 1.428 ms and
24,625 Go bytes per call, against 1.817 ms and 89,358 bytes for ABI 1.16.
Forced Go took 1.804 ms and 89,268 bytes. The allocation counter reported
270 Rust allocations per warm op 20 call for the same provider file count.

A clean debug build took 2.06 s, a cached check 0.03 s, and the 19-case Rust
suite 3.21 s. The dependency gate and local type checks for both macOS
targets and Windows GNU passed. The Linux releases used at most glibc 2.14
on amd64 and 2.17 on ARM64. The warm allocation gate and native runtime
qualification beyond Linux amd64 remain open, along with Rust host catalogue
validation, raw TOML decoding, and linked-tree materialization.

## Linked marketplace providers

The candidate based on `57f5c0c8` adds Unix PM ABI op 21 in minor revision
1.18. The `materialize_linked_marketplace` SDK uses the same exclusive source
and destination contract as op 20. It follows contained relative links into
regular files and directories, skips dangling targets, and skips ancestor
directory cycles. It checks each component before opening it and defers
absolute links, root crossings, and walks outside its supported budget before
writing. Windows retains op 20 and the Go fallback for linked trees. The
host continues to validate the catalogs and promote the prepared tree.

```sh
AGENTPACK_TEST_PM_LINKED_MARKETPLACE=native AGENTPACK_LIB_PM="$candidate_pm" \
  go test -count=1 -v ./internal/cache -run '^TestMarketplace'
AGENTPACK_TEST_PM_LINKED_MARKETPLACE=fallback AGENTPACK_LIB_PM="$abi_117_pm" \
  go test -count=1 -v ./internal/cache -run '^TestMarketplace'
```

The Linux amd64 fixture compared native and Go overlay and prepared tree
digests. It covered executable file targets, two aliases of one directory,
terminal directory separators, nested links, dangling targets, an ancestor
cycle, and escape-and-return refusal. A Rust fixture checked the cumulative
link budget and unchanged source links. The affected Go suites passed with
candidate-native PM, official PM 0.1.2, and forced Go. ABI 1.17 passed the
marketplace fixtures with Go fallback for linked inputs.

Five local pairs of `BenchmarkMarketplaceMaterialization` used the same Go
binary and alternating order on CPUs `4,6` with `GOMAXPROCS=2` and
`-test.cpu 2 -test.benchtime 150ms -test.benchmem`. The linked case adds one
directory alias to the 26-file fixture. Values are medians, with Go allocation
bytes excluding the Rust allocator.

| Fixture | ABI 1.17 ms | ABI 1.18 ms | Forced Go ms | ABI 1.17 B | ABI 1.18 B | Forced Go B |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Linked | 2.136 | 1.834 | 2.249 | 124,826 | 24,552 | 124,253 |
| Ordinary | 1.386 | 1.311 | 1.856 | 24,953 | 24,940 | 91,203 |

The linked case recorded 382 Rust allocations per warm op 21 call. The clean
debug build took 1.59 s, a cached check 0.02 s, and the 21-case Rust suite 0.75 s.
The dependency gate and local type checks for both macOS targets and Windows
GNU passed. The Linux releases used at most glibc 2.14 on amd64 and 2.17 on
ARM64. The warm allocation gate and native runtime checks outside Linux amd64
remain open, along with Windows linked trees and host-side decoding.

## Windows linked marketplace providers

The candidate based on `c828ca04` adds Windows PM ABI op 22 in minor revision
1.19. The Rust SDK accepts contained relative file and directory symlinks with
ordinary Windows path components. The caller still owns catalogue validation,
exclusive scratch, normalization and promotion. Rust plans the entire overlay
before writes and defers junctions, other reparse points, and ambiguous path
forms to Go. The Go caller also tries op 20 for ordinary trees when op 22
returns unsupported. Older libraries retain their existing capability fallback.

The Windows AMD64 MSVC release suite passed 15 Rust tests. A cgo-free Go test
binary then ran the full cache suite with the candidate, plus strict marketplace
fixtures with the candidate, official PM 0.1.2, and forced Go. The direct
capability probe required op 22 to claim the linked fixture. The prepared
cache digest and executable markers matched forced Go across nested file and
directory links, directory aliases, a dangling target, and an ancestor cycle.
The direct ABI fixture rejected drive-relative and absolute provider paths,
escape-and-return links, and a real NTFS junction without writing scratch.
The Go fallback also refused the junction and preserved the catalogue. A
self-directory cycle hit a panic in Go 1.27.3's Windows root walk during
qualification, so digest parity for that case remains open.

On Windows, run the marketplace fixture with
`AGENTPACK_TEST_PM_LINKED_MARKETPLACE=native` and `AGENTPACK_LIB_PM` pointing to
the candidate DLL, then repeat with `AGENTPACK_TEST_PM_LINKED_MARKETPLACE=fallback`
and the official DLL. Repeat with `AGENTPACK_IMPL_PM=go` to force Go. Each lane
uses `go test -count=1 -v ./internal/cache -run "^TestMarketplace"`. The Windows
runner must be able to create file and directory symlinks for strict coverage.

The MSVC allocation probe called op 22 on a provider reaching twelve assets
through one directory alias and one file alias. The first call and all four
repeats used 501 Rust allocations each. The warm allocation gate remains open.
Linux amd64 also passed the affected Go suites with candidate-native PM,
official PM 0.1.2, and forced Go, plus the Rust PM suite and dependency gate.
The candidate's Windows linked runtime was qualified in unique D: scratch
with two MSVC build jobs. C: had 19.47 GiB free when the scratch was removed
and the runner was handed to Harness.

## Raw project lock decode

The candidate based on `e65e79cc` adds PM ABI 1.20, op 23. Rust decodes the
project lock writer's v2–v4 table format directly from raw bytes. The JSON
result carries project metadata, ordered packages, disabled plugin keys, and
MCP server records with their v4 npm dependency trees. It accepts both version
keys and counts v1 content hashes while removing them from the effective pins.
A present malformed hash, an invalid kind, and version errors are typed
refusals. Additional TOML syntax, including inline tables and multiline arrays,
returns unsupported. The Go caller retains the full TOML decoder and its
original diagnostics for deferred inputs and older PM libraries.

The Rust SDK exposes `decode_project_lock`. A dynamic host can use op 23 with
raw `pack.lock` bytes, preserve those bytes for the lock digest, and validate
effective pins with op 17 in mode 0 before access to the cache. Unsupported
pin identities and pin fields that cannot be represented in the op 17 wire
also require fallback before cache access. Op 19 still receives validated
manifest metadata from the caller. Full TOML syntax, raw manifest decoding,
and frozen-sync orchestration remain open for the Rust host.

```sh
AGENTPACK_TEST_PM_PROJECT_LOCK=native AGENTPACK_LIB_PM="$candidate_pm" \
  go test -count=1 -v ./internal/lockfile -run '^TestNativeProjectLockParity$'
AGENTPACK_TEST_PM_PROJECT_LOCK=fallback AGENTPACK_LIB_PM="$pm012_linux_amd64" \
  go test -count=1 -v ./internal/lockfile -run '^TestNativeProjectLockParity$'
AGENTPACK_LIB_PM="$candidate_pm" go test -run '^$' \
  -fuzz '^FuzzNativeProjectLockParity$' -fuzztime=15s -parallel 2 ./internal/lockfile
```

The fixtures compare complete decoded records and fallback diagnostics against
Go. The Go suites also exercise pre-cache pin checks and refusal of malformed
hashes. The direct Rust ABI test verifies independently owned results and
distinguishes malformed hashes from unsupported syntax. Its repeat call for a
one-package v3 fixture allocated five times and 632 bytes. The warm allocation
gate remains open.

Linux amd64 passed the 22-case PM suite, the dependency gate, and the affected
Go suites with candidate-native PM, official PM 0.1.2, and forced Go. The
15-second differential fuzz run executed 394,682 inputs. A clean debug build
took 1.55 s and a cached check 0.02 s. Type checks passed for Linux ARM64, both
macOS targets, and Windows GNU. The Linux amd64 release binary imports glibc
symbols through 2.14. Other platforms still need runtime qualification.

Five alternating local pairs used the same Go binaries and isolated scratch
on CPUs `4,6` with `GOMAXPROCS=2` and `-test.cpu 2`. Decode medians used
`BenchmarkParseProjectLock` with `-test.benchtime 120ms -test.benchmem`.
The base used the ABI 1.19 library and its Go decoder. Go bytes exclude the
Rust allocator.

| Packages | ABI 1.19 µs | ABI 1.20 µs | ABI 1.19 Go B | ABI 1.20 Go B |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 4.940 | 5.432 | 3,466 | 793 |
| 128 | 444.199 | 393.208 | 382,650 | 68,697 |

The 32 MiB history fixture used `BenchmarkMaterializationHome` and
`BenchmarkCodexSetup` with `-test.benchtime 40x -test.benchmem`. These
medians are local Linux amd64 measurements. The ARM64 reference run is pending.

| Setup | ABI 1.19 ms | ABI 1.20 ms |
| --- | ---: | ---: |
| Materialization home | 0.482 | 0.498 |
| Codex cold | 15.597 | 13.583 |
| Codex warm | 0.250 | 0.256 |
| Codex warm with packages | 8.461 | 8.746 |

## Raw project manifest decode

The candidate based on `a1c8b81c` adds PM ABI 1.21, op 24, and the Rust SDK
`decode_project_manifest`. It reads raw `agentpack.toml` and the project
directory basename. The native result includes effective metadata, presence of
the name key, dependency pins, modes, and MCP definitions with enable flags,
headers, and OAuth settings. It validates the full supported document before
returning metadata for op 19. The Go caller uses the same manifest loading
entry point for normal project reads and fetched-tree preparation.

The native parser accepts the writer's named tables, quoted keys, string
arrays, and inline tables. It defers dotted assignments, multiline values,
app and environment declarations, and other syntax outside that profile.
The Go fallback preserves the accepted forms and existing diagnostics.
Invalid mode bases produce a typed refusal at the ABI. A caller reads the
same raw bytes for its fingerprint and must retain the fallback when the
capability is missing or the library defers. For a fetched tree, op 19
requests validation before writes, then takes the effective name, version and
description. Treat the decoded MCP record as sensitive configuration.

```sh
AGENTPACK_TEST_PM_PROJECT_MANIFEST=native AGENTPACK_TEST_PM_PROJECT_PREPARE=native \
  AGENTPACK_LIB_PM="$candidate_pm" go test -count=1 -v ./internal/manifest ./internal/cache \
  -run '^(TestNativeProjectManifestParity|TestNormalizeProjectManifestParity)$'
AGENTPACK_TEST_PM_PROJECT_MANIFEST=fallback AGENTPACK_TEST_PM_PROJECT_PREPARE=fallback \
  AGENTPACK_LIB_PM="$pm012_linux_amd64" go test -count=1 -v ./internal/manifest ./internal/cache \
  -run '^(TestNativeProjectManifestParity|TestNormalizeProjectManifestParity)$'
```

The fixtures exercise the Go project writer, directory defaults, empty maps,
malformed manifests, and valid fallbacks. Fetched-tree coverage compares all
three generated vendor manifests, legacy MCP normalization, and the
prepared digest with forced Go. Invalid declarations failed before any
vendor manifests were written. The release ABI probe used 13 Rust allocations
and 4,462 bytes on each of two calls with one dependency and one mode.

Five alternating local pairs used the same Go binaries, isolated scratch,
CPUs `4,6`, `GOMAXPROCS=2`, and `-test.cpu 2`. Decode medians used
`BenchmarkParseProjectManifest` with `-test.benchtime 120ms -test.benchmem`.
ABI 1.20 uses the Go decoder. Go bytes exclude the Rust allocator.

| Dependencies | ABI 1.20 µs | ABI 1.21 µs | ABI 1.20 Go B | ABI 1.21 Go B |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 2.650 | 7.236 | 3,531 | 4,302 |
| 128 | 77.783 | 127.778 | 84,854 | 34,062 |

The 32 MiB history fixture used `BenchmarkMaterializationHome` and
`BenchmarkCodexSetup` with `-test.benchtime 40x -test.benchmem`.

| Setup | ABI 1.20 ms | ABI 1.21 ms |
| --- | ---: | ---: |
| Materialization home | 0.477 | 0.457 |
| Codex cold | 10.823 | 10.764 |
| Codex warm | 0.244 | 0.254 |
| Codex warm with packages | 8.115 | 7.804 |

Linux amd64 passed all 23 Rust PM cases, the dependency gate, and the affected
Go suites with candidate-native PM, official PM 0.1.2, and forced Go. The final
15-second differential fuzz run executed 358,041 inputs. A clean debug build
took 2.72 s. The release imports glibc symbols through 2.14. Linux ARM64 was
locally type-checked.

The warm allocation gate, ARM64 reference startup, full TOML decoding and
Rust frozen-sync orchestration remain open.
