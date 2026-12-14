# Package manager release parity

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
