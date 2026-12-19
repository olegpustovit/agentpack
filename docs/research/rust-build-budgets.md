# Rust library build budgets

Measured on December 17, 2026 on a Mac mini (Macmini9,1, Apple M1, eight cores) with Rust 1.99.1 and the workspace development profile. Run `scripts/rust-budgets.sh` from the repository root. The measurements used the coordinator’s shared build lock.

Each entry is the median of three trials. Each trial builds a single crate with `cargo build --locked --offline -p <crate>` in a fresh target directory, primes `cargo check` in that directory, touches the crate's `src/lib.rs`, and times `cargo check --locked --offline -p <crate>` again. The script requires clean builds under 10 seconds and warm checks under one second. Dependencies must already be in the local Cargo cache.

| Crate | Clean debug (s) | Warm check (s) |
| --- | ---: | ---: |
| ap_pm | 1.574 | 0.121 |
| ap_db | 3.689 | 0.124 |
| ap_secrets | 2.823 | 0.121 |
| ap_codemode | 0.435 | 0.158 |
| ap_harness_agy | 0.607 | 0.113 |
| ap_harness_claude | 0.837 | 0.099 |
| ap_harness_codex | 0.870 | 0.108 |
| ap_harness_cursor | 1.219 | 0.157 |
| ap_harness_grok | 0.667 | 0.112 |
| ap_harness_omp | 0.590 | 0.091 |
| ap_harness_opencode | 0.426 | 0.098 |

A focused three-trial rerun of PM after the final scratch changes measured 4.461 seconds clean and 0.193 seconds warm. The shared machine was running other builds during that rerun.

On December 18, 2026, all eleven crates passed `scripts/rust-budgets.sh` with Rust 1.99.1 on the same Mac mini. The CI checkout was based on `dev2` at `b6172ca4`. The 1-, 5-, and 15-minute load averages were 8.37, 15.28, and 21.40 before the run, then 10.78, 14.62, and 20.58 at completion.

| Crate | Clean debug (s) | Warm check (s) |
| --- | ---: | ---: |
| ap_secrets | 5.129 | 0.170 |
| ap_codemode | 0.388 | 0.131 |

Before the change, a cold `cargo check --offline -p ap_db` took 17.64 seconds, including compilation of the vendored SQLite amalgamation. The debug C build now uses optimization level 0. Release builds retain the profile's SQLite optimization setting.

`scripts/rust-budgets.sh --deps-only` checks the resolved Cargo trees for all targets and features. It rejects dependencies among product libraries, a library pulling in the host, and host path dependencies outside `ap_abi` and the existing vendored third-party `tiny_http` fork. Cargo still resolves Secrets' existing pinned RustCrypto dependency under its separate dependency policy.

## Warm ABI allocation results

Each test calls the ABI with a valid fixture, returns its output, and measures the second call and free. DB measures SQLite's heap separately. Its typed field fixture uses the replication page so the first call populates its schema cache. Code mode on this base advertises zero capabilities. Its test requires allocation fixtures once a capability is advertised.

DB, Secrets, and all seven harness libraries pass their advertised-operation fixtures. PM's strict test still fails on this Mac. These are the latest warm measurements for its failing operations, reported as allocator calls and requested bytes.

| PM operation | Allocations | Bytes |
| --- | ---: | ---: |
| 1 Tree digest | 9 | 508 |
| 3 Cache verification | 9 | 508 |
| 4 Stage files | 9 | 508 |
| 16 Stage overlay | 3 | 696 |
| 18 Prepare tree | 22 | 2,493 |
| 19 Prepare project tree | 48 | 4,219 |
| 20 Materialize marketplace | 19 | 2,057 |
| 21 Materialize linked marketplace | 20 | 2,121 |
| 23 Decode project lock | 2 | 288 |
| 24 Decode project manifest | 6 | 3,792 |

The remaining macOS filesystem paths still allocate in directory iteration and path construction. Stage overlay and the two project decoders still build heap-backed structures. The gate retains zero as its limit for all operations. Linux-only stage snapshots and Windows-only paths have fixtures and require runs on those platforms.

## Local startup comparison

On the same shared Mac, five 20-iteration runs of the startup benchmarks used release PM libraries built from the base revision and this change. The machine was running other builds. The materialization fixture without packages also moved between runs, and these macOS samples do not qualify the Linux ARM64 startup budget.

| Benchmark | Base median (ms) | Changed median (ms) |
| --- | ---: | ---: |
| MaterializationHome | 1.537 | 2.094 |
| CodexSetup warm | 1.030 | 1.260 |
| CodexSetup cold | 85.371 | 107.315 |
| CodexSetup warm-packages | 49.935 | 42.916 |

Reproduce with a base and a changed `cargo build --locked --offline --release -p ap_pm`. For each matching absolute library path run `AGENTPACK_LIB_PM="$library" go test ./internal/sync -run '^$' -bench '^(BenchmarkMaterializationHome|BenchmarkCodexSetup)$' -benchtime=20x -count=5`.
