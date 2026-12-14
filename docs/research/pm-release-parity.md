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
